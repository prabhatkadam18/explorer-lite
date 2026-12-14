//! Copy and move engine.
//!
//! * Counts the work first (files and bytes), then copies with the Windows
//!   copy call that reports bytes as they go, so the UI can show a real
//!   percentage, speed and time left.
//! * Can be paused and resumed, and cancelled part-way through a file.
//! * Asks what to do when a name is already taken: replace (merge, for
//!   folders), skip, or keep both, optionally for all remaining conflicts.
//! * Files another program holds open are skipped and listed.
//! * Moves on the same drive are renames; across drives each file is copied
//!   and then removed, so a stopped move never leaves a file in neither place.

use crate::ops::{unique_dest, Answer, Conflict, Job, JobEvent, JobKind, Resolution};
use crate::{is_within, same_path};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Several jobs can run at once. Picking a free name and claiming it must be
/// one step, or two jobs writing to the same folder could choose the same
/// name and one would overwrite the other.
static NAME_LOCK: Mutex<()> = Mutex::new(());

/// How often progress is reported while a file copies.
const EMIT_EVERY: Duration = Duration::from_millis(100);

/// Copy or move `sources` into `dest_dir`. When a name is taken the user is
/// asked (see `JobEvent::Conflict`); copying into the folder an item is
/// already in makes "name - Copy" without asking.
pub fn start_transfer(sources: Vec<PathBuf>, dest_dir: PathBuf, mv: bool) -> Job {
    let items = sources
        .into_iter()
        .map(|src| {
            let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let as_copy = !mv && src.parent().is_some_and(|p| same_path(p, &dest_dir));
            Request { src, dest_dir: dest_dir.clone(), name, as_copy }
        })
        .collect();
    spawn(items, mv, true, if mv { JobKind::Move } else { JobKind::Copy })
}

/// Undo of a move: put each `(now, original)` back at its original path.
/// Never asks: a folder that exists again is merged into, a file whose name
/// has been taken since gets a " (2)" name.
pub fn start_restore(pairs: Vec<(PathBuf, PathBuf)>) -> Job {
    let items = pairs
        .into_iter()
        .filter_map(|(now, original)| {
            let parent = original.parent()?.to_path_buf();
            let name = original.file_name()?.to_string_lossy().into_owned();
            let _ = fs::create_dir_all(&parent);
            Some(Request { src: now, dest_dir: parent, name, as_copy: false })
        })
        .collect();
    spawn(items, true, false, JobKind::Undo)
}

struct Request {
    src: PathBuf,
    dest_dir: PathBuf,
    name: String,
    /// Copy into its own folder: always a new " - Copy" name.
    as_copy: bool,
}

struct Item {
    req: Request,
    is_dir: bool,
    /// Counted in the totals (renames are not: they take no time).
    counted: Option<(u64, u64)>,
}

fn spawn(items: Vec<Request>, mv: bool, ask: bool, kind: JobKind) -> Job {
    let (tx, rx) = channel();
    let (answer_tx, answer_rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let (c, p) = (cancel.clone(), paused.clone());
    thread::spawn(move || {
        let mut ctx = Ctx::new(mv, ask, &c, &p, &tx, &answer_rx);
        ctx.run(items);
        let cancelled = ctx.cancelled();
        let _ = tx.send(JobEvent::Finished { errors: ctx.errors, cancelled, done: ctx.done });
    });
    Job::new(kind, true, rx, cancel).with_controls(paused, answer_tx)
}

struct Ctx<'a> {
    mv: bool,
    ask: bool,
    cancel: &'a AtomicBool,
    paused: &'a AtomicBool,
    tx: &'a Sender<JobEvent>,
    answers: &'a Receiver<Answer>,
    /// "Do this for all remaining conflicts".
    policy: Option<Resolution>,
    bytes_done: u64,
    bytes_total: u64,
    files_done: u64,
    files_total: u64,
    last_emit: Instant,
    errors: Vec<String>,
    /// (source, what it became), for undo.
    done: Vec<(PathBuf, PathBuf)>,
    /// Bytes copied of the file in progress (inside the copy call).
    file_progress: u64,
}

impl<'a> Ctx<'a> {
    fn new(
        mv: bool,
        ask: bool,
        cancel: &'a AtomicBool,
        paused: &'a AtomicBool,
        tx: &'a Sender<JobEvent>,
        answers: &'a Receiver<Answer>,
    ) -> Self {
        Ctx {
            mv,
            ask,
            cancel,
            paused,
            tx,
            answers,
            policy: None,
            bytes_done: 0,
            bytes_total: 0,
            files_done: 0,
            files_total: 0,
            last_emit: Instant::now() - EMIT_EVERY,
            errors: Vec::new(),
            done: Vec::new(),
            file_progress: 0,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Block while paused. Returns false if cancelled.
    fn wait_if_paused(&self) -> bool {
        while self.paused.load(Ordering::Relaxed) && !self.cancelled() {
            thread::sleep(Duration::from_millis(100));
        }
        !self.cancelled()
    }

    fn emit(&mut self, force: bool) {
        if force || self.last_emit.elapsed() >= EMIT_EVERY {
            self.last_emit = Instant::now();
            let _ = self.tx.send(JobEvent::Bytes {
                done: self.bytes_done + self.file_progress,
                total: self.bytes_total,
                files_done: self.files_done,
                files_total: self.files_total,
            });
        }
    }

    fn run(&mut self, requests: Vec<Request>) {
        // Phase 1: check each item and count the work.
        let mut items = Vec::new();
        for req in requests {
            if self.cancelled() {
                return;
            }
            let md = match fs::symlink_metadata(&req.src) {
                Ok(m) => m,
                Err(e) => {
                    self.errors.push(format!("{}: {e}", req.src.display()));
                    continue;
                }
            };
            let is_dir = md.is_dir();
            if req.src.file_name().is_none() {
                self.errors.push(format!("{}: cannot copy a drive or share root", req.src.display()));
                continue;
            }
            if self.mv && req.src.parent().is_some_and(|p| same_path(p, &req.dest_dir)) && !req.as_copy {
                continue; // moving into the folder it is already in
            }
            if is_dir && is_within(&req.dest_dir, &req.src) {
                self.errors.push(format!("{}: the destination is inside the source folder", req.src.display()));
                continue;
            }
            // A move within one drive is a rename: no copying, nothing to count.
            let counted = if self.mv && same_volume(&req.src, &req.dest_dir) {
                None
            } else {
                Some(self.count(&req.src))
            };
            items.push(Item { req, is_dir, counted });
        }
        self.emit(true);

        // Phase 2: do it.
        let total = items.len();
        for (i, item) in items.into_iter().enumerate() {
            if !self.wait_if_paused() {
                return;
            }
            let _ = self.tx.send(JobEvent::Progress { done: i, total, current: item.req.src.display().to_string() });
            if let Err(e) = self.place(item) {
                self.errors.push(e);
            }
        }
        self.emit(true);
    }

    /// Count files and bytes under `p`, add them to the totals, and return them.
    fn count(&mut self, p: &Path) -> (u64, u64) {
        let (mut files, mut bytes) = (0u64, 0u64);
        let mut stack = vec![p.to_path_buf()];
        let mut last = Instant::now();
        while let Some(path) = stack.pop() {
            if self.cancelled() {
                break;
            }
            let Ok(md) = fs::symlink_metadata(&path) else { continue };
            if md.is_dir() {
                if let Ok(rd) = fs::read_dir(&path) {
                    stack.extend(rd.flatten().map(|d| d.path()));
                }
            } else if !md.file_type().is_symlink() || fs::metadata(&path).is_ok_and(|m| !m.is_dir()) {
                files += 1;
                bytes += md.len();
            }
            if last.elapsed() >= EMIT_EVERY {
                last = Instant::now();
                let _ = self.tx.send(JobEvent::Scanning { files: self.files_total + files, bytes: self.bytes_total + bytes });
            }
        }
        self.files_total += files;
        self.bytes_total += bytes;
        (files, bytes)
    }

    /// Work that will not happen (skipped): take it out of the totals.
    fn uncount(&mut self, files: u64, bytes: u64) {
        self.files_total = self.files_total.saturating_sub(files);
        self.bytes_total = self.bytes_total.saturating_sub(bytes);
    }

    /// Ask what to do about a taken name (or use the answer given for all).
    fn resolve(&mut self, src: &Path, dest: &Path, is_dir: bool) -> Resolution {
        if let Some(p) = self.policy {
            return p;
        }
        if !self.ask {
            // Undo: put folders back together, never overwrite a file.
            return if is_dir { Resolution::Replace } else { Resolution::KeepBoth };
        }
        let meta = |p: &Path| fs::metadata(p).ok();
        let (sm, dm) = (meta(src), meta(dest));
        let conflict = Conflict {
            src: src.to_path_buf(),
            dest: dest.to_path_buf(),
            is_dir,
            src_size: sm.as_ref().map_or(0, |m| m.len()),
            dest_size: dm.as_ref().map_or(0, |m| m.len()),
            src_modified: sm.and_then(|m| m.modified().ok()),
            dest_modified: dm.and_then(|m| m.modified().ok()),
        };
        if self.tx.send(JobEvent::Conflict(conflict)).is_err() {
            return Resolution::Skip;
        }
        loop {
            match self.answers.recv_timeout(Duration::from_millis(200)) {
                Ok(a) => {
                    if a.apply_to_all {
                        self.policy = Some(a.resolution);
                    }
                    return a.resolution;
                }
                Err(RecvTimeoutError::Timeout) if !self.cancelled() => continue,
                _ => return Resolution::Skip,
            }
        }
    }

    /// Put one top-level item into its destination folder.
    fn place(&mut self, item: Item) -> Result<(), String> {
        let Item { req, is_dir, counted } = item;
        let src = req.src.as_path();
        let err = |e: io::Error| format!("{}: {e}", src.display());
        let target = req.dest_dir.join(&req.name);

        // Same-folder copy: always a fresh " - Copy" name, never a question.
        if req.as_copy {
            let dest = reserve(&req.dest_dir, &req.name, true, is_dir).map_err(err)?;
            return self.copy_new(src, &dest, counted);
        }

        // Free name: a rename (same-drive move) or a copy to a reserved name.
        let taken = {
            let _guard = lock();
            if fs::symlink_metadata(&target).is_err() {
                if self.mv && counted.is_none() && rename_new(src, &target).is_ok() {
                    self.done.push((src.to_path_buf(), target));
                    self.files_done += 1;
                    self.emit(false);
                    return Ok(());
                }
                make_placeholder(&target, is_dir).map_err(err)?;
                false
            } else {
                true
            }
        };
        if !taken {
            let counted = counted.or_else(|| Some(self.count(src)));
            return self.copy_new(src, &target, counted);
        }

        // Taken name: ask.
        let target_is_dir = fs::metadata(&target).is_ok_and(|m| m.is_dir());
        match self.resolve(src, &target, is_dir && target_is_dir) {
            Resolution::Skip => {
                if let Some((f, b)) = counted {
                    self.uncount(f, b);
                }
                Ok(())
            }
            Resolution::KeepBoth => {
                if self.mv && counted.is_none() {
                    // Same drive: rename straight to a free name, under the lock.
                    let _guard = lock();
                    let dest = unique_dest(&req.dest_dir, &req.name, false, is_dir);
                    if rename_new(src, &dest).is_ok() {
                        self.done.push((src.to_path_buf(), dest));
                        self.files_done += 1;
                        return Ok(());
                    }
                }
                let dest = reserve(&req.dest_dir, &req.name, false, is_dir).map_err(err)?;
                let counted = counted.or_else(|| Some(self.count(src)));
                self.copy_new(src, &dest, counted)
            }
            Resolution::Replace if is_dir && target_is_dir => {
                if counted.is_none() {
                    self.count(src);
                }
                self.merge(src, &target);
                Ok(())
            }
            Resolution::Replace if is_dir != target_is_dir => {
                if let Some((f, b)) = counted {
                    self.uncount(f, b);
                }
                Err(mismatch(&target, target_is_dir))
            }
            Resolution::Replace => {
                if self.mv && counted.is_none() {
                    // Same drive: the swap is a rename, with nothing to interrupt.
                    discard(&target).map_err(|e| format!("{}: could not replace it: {e}", target.display()))?;
                    if rename_new(src, &target).is_ok() {
                        self.done.push((src.to_path_buf(), target));
                        self.files_done += 1;
                        return Ok(());
                    }
                }
                // Write the new file under a spare name first, and swap only once
                // it is complete: a failed or cancelled copy leaves the old file alone.
                let spare = reserve(&req.dest_dir, &req.name, false, is_dir).map_err(err)?;
                let counted = counted.or_else(|| Some(self.count(src)));
                let made = self.done.len();
                self.copy_new(src, &spare, counted)?;
                if self.cancelled() || self.done.len() == made {
                    return Ok(());
                }
                match swap_in(&spare, &target) {
                    Ok(()) => {
                        if let Some(last) = self.done.last_mut() {
                            last.1 = target;
                        }
                        Ok(())
                    }
                    Err(e) => Err(format!(
                        "{}: could not replace it: {e}. The new copy was kept as {}",
                        target.display(),
                        spare.file_name().unwrap_or_default().to_string_lossy()
                    )),
                }
            }
        }
    }

    /// Copy (or move) `src` to `dest`, which is a placeholder this job made.
    fn copy_new(&mut self, src: &Path, dest: &Path, counted: Option<(u64, u64)>) -> Result<(), String> {
        let before = self.errors.len();
        let (files_before, bytes_before) = (self.files_done, self.bytes_done);
        let result = self.copy_tree(src, dest, true);
        if self.cancelled() {
            if self.mv {
                // Files already moved are only at the destination now: keep them,
                // and record the move so undo can put them back.
                if fs::symlink_metadata(dest).is_ok() && self.files_done > files_before {
                    self.done.push((src.to_path_buf(), dest.to_path_buf()));
                } else {
                    let _ = remove_created(dest);
                }
            } else {
                // A copy cancelled part-way: do not leave half a copy behind.
                let _ = remove_created(dest);
            }
            return Ok(());
        }
        if let Err(e) = result {
            let _ = remove_created(dest);
            // Keep the percentage honest about work that did not happen.
            if let Some((f, b)) = counted {
                let left_f = f.saturating_sub(self.files_done - files_before);
                let left_b = b.saturating_sub(self.bytes_done - bytes_before);
                self.uncount(left_f, left_b);
            }
            return Err(format!("{}: {e}", src.display()));
        }
        if fs::symlink_metadata(dest).is_ok() {
            // Also when some files inside failed: undo can still remove what was made.
            self.done.push((src.to_path_buf(), dest.to_path_buf()));
        }
        if self.mv && self.errors.len() > before {
            self.errors.push(format!("{}: not everything could be moved; what was left is still there", src.display()));
        }
        Ok(())
    }

    /// Copy `src` into an existing folder `dest`, asking about each name taken there.
    fn merge(&mut self, src: &Path, dest: &Path) {
        let entries = match fs::read_dir(src) {
            Ok(rd) => rd,
            Err(e) => {
                self.errors.push(format!("{}: {e}", src.display()));
                return;
            }
        };
        for de in entries.flatten() {
            if !self.wait_if_paused() {
                return;
            }
            let child = de.path();
            let name = de.file_name();
            let child_dest = dest.join(&name);
            let is_dir = fs::symlink_metadata(&child).is_ok_and(|m| m.is_dir());
            if fs::symlink_metadata(&child_dest).is_err() {
                // Moving within one drive: a rename, no copying.
                if self.mv && same_volume(&child, &child_dest) {
                    let (f, b) = quick_count(&child);
                    if rename_new(&child, &child_dest).is_ok() {
                        self.files_done += f;
                        self.bytes_done += b;
                        self.emit(false);
                        self.done.push((child.clone(), child_dest));
                        continue;
                    }
                }
                if is_dir {
                    if let Err(e) = fs::create_dir(&child_dest) {
                        self.errors.push(format!("{}: {e}", child_dest.display()));
                        continue;
                    }
                } else if let Err(e) = make_placeholder(&child_dest, false) {
                    self.errors.push(format!("{}: {e}", child_dest.display()));
                    continue;
                }
                match self.copy_tree(&child, &child_dest, true) {
                    Ok(()) if !self.cancelled() => self.done.push((child.clone(), child_dest)),
                    Ok(()) => {
                        if !self.mv {
                            let _ = remove_created(&child_dest);
                        }
                        return;
                    }
                    Err(e) => {
                        let _ = remove_created(&child_dest);
                        self.errors.push(format!("{}: {e}", child.display()));
                    }
                }
                continue;
            }
            let dest_is_dir = fs::metadata(&child_dest).is_ok_and(|m| m.is_dir());
            match self.resolve(&child, &child_dest, is_dir && dest_is_dir) {
                Resolution::Skip => {
                    let (f, b) = quick_count(&child);
                    self.uncount(f, b);
                }
                Resolution::Replace if is_dir && dest_is_dir => self.merge(&child, &child_dest),
                Resolution::Replace if is_dir != dest_is_dir => {
                    let (f, b) = quick_count(&child);
                    self.uncount(f, b);
                    self.errors.push(mismatch(&child_dest, dest_is_dir));
                }
                Resolution::Replace => {
                    // As above: the new file is complete before the old one goes.
                    let n = name.to_string_lossy();
                    let spare = match reserve(dest, &n, false, is_dir) {
                        Ok(s) => s,
                        Err(e) => {
                            self.errors.push(format!("{}: {e}", child_dest.display()));
                            continue;
                        }
                    };
                    match self.copy_tree(&child, &spare, true) {
                        Ok(()) if !self.cancelled() => match swap_in(&spare, &child_dest) {
                            Ok(()) => self.done.push((child.clone(), child_dest)),
                            Err(e) => {
                                self.errors.push(format!(
                                    "{}: could not replace it: {e}. The new copy was kept as {}",
                                    child_dest.display(),
                                    spare.file_name().unwrap_or_default().to_string_lossy()
                                ));
                                self.done.push((child.clone(), spare));
                            }
                        },
                        Ok(()) => {
                            let _ = remove_created(&spare);
                        }
                        Err(e) => {
                            let _ = remove_created(&spare);
                            self.errors.push(format!("{}: {e}", child.display()));
                        }
                    }
                }
                Resolution::KeepBoth => {
                    let n = name.to_string_lossy();
                    match reserve(dest, &n, false, is_dir) {
                        Ok(d) => match self.copy_tree(&child, &d, true) {
                            Ok(()) => self.done.push((child.clone(), d)),
                            Err(e) => {
                                let _ = remove_created(&d);
                                self.errors.push(format!("{}: {e}", child.display()));
                            }
                        },
                        Err(e) => self.errors.push(format!("{}: {e}", child.display())),
                    }
                }
            }
            if self.cancelled() {
                return;
            }
        }
        if self.mv {
            let _ = fs::remove_dir(src); // only if everything in it was moved
        }
    }

    /// Copy a file or folder tree to `dst`. `reserved`: `dst` already exists
    /// as an empty placeholder. In a move, each file is removed from the
    /// source right after it is copied.
    fn copy_tree(&mut self, src: &Path, dst: &Path, reserved: bool) -> io::Result<()> {
        if !self.wait_if_paused() {
            return Ok(());
        }
        let md = fs::symlink_metadata(src)?;
        if md.is_dir() {
            if !reserved {
                fs::create_dir(dst)?;
            }
            for de in fs::read_dir(src)? {
                let de = match de {
                    Ok(d) => d,
                    Err(e) => {
                        self.errors.push(format!("{}: {e}", src.display()));
                        continue;
                    }
                };
                let child = de.path();
                if let Err(e) = self.copy_tree(&child, &dst.join(de.file_name()), false) {
                    self.errors.push(format!("{}: {e}", child.display()));
                }
                if self.cancelled() {
                    return Ok(());
                }
            }
            if self.mv {
                let _ = fs::remove_dir(src); // fails, harmlessly, if anything was left behind
            }
            Ok(())
        } else if md.file_type().is_symlink() && fs::metadata(src).is_ok_and(|m| m.is_dir()) {
            // Following folder links/junctions risks loops and duplicates; skip them.
            self.errors.push(format!("{}: skipped folder link", src.display()));
            if reserved {
                let _ = remove_created(dst);
            }
            Ok(())
        } else {
            let _ = self.tx.send(JobEvent::Current(src.display().to_string()));
            let size = md.len();
            match copy_file(self, src, dst) {
                Ok(()) => {
                    self.bytes_done += size;
                    self.files_done += 1;
                    self.emit(false);
                    if self.mv {
                        if let Err(e) = fs::remove_file(src) {
                            self.errors.push(format!("{}: copied, but the original could not be removed: {e}", src.display()));
                        }
                    }
                    Ok(())
                }
                Err(_) if self.cancelled() => Ok(()),
                Err(e) => {
                    // The file was not copied: no partial file, and it is no longer "work to do".
                    let _ = fs::remove_file(dst);
                    self.uncount(1, size);
                    Err(if is_in_use(&e) { io::Error::other("in use by another program, so it was skipped") } else { e })
                }
            }
        }
    }
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    NAME_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pick a free name and claim it with an empty placeholder, in one step.
fn reserve(dir: &Path, name: &str, as_copy: bool, is_dir: bool) -> io::Result<PathBuf> {
    let _guard = lock();
    let dest = unique_dest(dir, name, as_copy, is_dir);
    make_placeholder(&dest, is_dir)?;
    Ok(dest)
}

fn make_placeholder(p: &Path, is_dir: bool) -> io::Result<()> {
    if is_dir {
        fs::create_dir(p)
    } else {
        fs::OpenOptions::new().write(true).create_new(true).open(p).map(|_| ())
    }
}

/// A path for the Windows calls below, NUL-terminated. Paths near the old
/// 260-character limit get the `\\?\` form, which has no such limit.
#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let raw: Vec<u16> = p.as_os_str().encode_wide().collect();
    let text = p.as_os_str().to_string_lossy();
    let plain = !text.contains('/') && !text.split('\\').any(|part| part == "." || part == "..");
    let prefix: Option<(&str, usize)> = if raw.len() < 240 || !plain || text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        None
    } else if text.starts_with(r"\\") {
        Some((r"\\?\UNC\", 2)) // \\server\share -> \\?\UNC\server\share
    } else if text.as_bytes().get(1) == Some(&b':') && text.as_bytes().get(2) == Some(&b'\\') {
        Some((r"\\?\", 0))
    } else {
        None
    };
    match prefix {
        Some((pre, skip)) => pre.encode_utf16().chain(raw[skip..].iter().copied()).chain(Some(0)).collect(),
        None => raw.into_iter().chain(Some(0)).collect(),
    }
}

/// Rename that fails if `dst` exists. (`fs::rename` replaces an existing
/// file on Windows, which could overwrite a name another job just claimed.)
#[cfg(windows)]
fn rename_new(src: &Path, dst: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (s, d) = (wide(src), wide(dst));
    // SAFETY: NUL-terminated paths. Flags 0: same volume only, never replace.
    if unsafe { MoveFileExW(s.as_ptr(), d.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
fn rename_new(src: &Path, dst: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dst).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "name taken"));
    }
    fs::rename(src, dst)
}

/// The finished new copy at `spare` takes the place of `target`: the old item
/// goes to the Recycle Bin (or is deleted where there is none) only now.
fn swap_in(spare: &Path, target: &Path) -> io::Result<()> {
    if fs::symlink_metadata(target).is_ok() {
        discard(target)?;
    }
    rename_new(spare, target)
}

/// A file cannot replace a folder of the same name, nor a folder a file.
fn mismatch(target: &Path, target_is_dir: bool) -> String {
    let (there, new) = if target_is_dir { ("folder", "file") } else { ("file", "folder") };
    format!("{}: a {there} with this name is already there; a {new} cannot replace it", target.display())
}

/// Remove something this job itself created.
pub(crate) fn remove_created(dest: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dest) {
        Ok(md) if md.is_dir() => fs::remove_dir_all(dest),
        Ok(_) => fs::remove_file(dest),
        Err(_) => Ok(()),
    }
}

/// Get a replaced item out of the way: to the Recycle Bin when possible
/// (network shares have none), otherwise deleted, which is what "replace" means.
fn discard(p: &Path) -> io::Result<()> {
    #[cfg(not(test))]
    if trash::delete(p).is_ok() && fs::symlink_metadata(p).is_err() {
        return Ok(());
    }
    remove_created(p)
}

fn quick_count(p: &Path) -> (u64, u64) {
    let (mut files, mut bytes) = (0, 0);
    let mut stack = vec![p.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(md) = fs::symlink_metadata(&path) else { continue };
        if md.is_dir() {
            if let Ok(rd) = fs::read_dir(&path) {
                stack.extend(rd.flatten().map(|d| d.path()));
            }
        } else {
            files += 1;
            bytes += md.len();
        }
    }
    (files, bytes)
}

/// The drive (or network share) a path is on, for "is this move a rename?".
fn volume(p: &Path) -> String {
    match p.components().next() {
        Some(Component::Prefix(pre)) => pre.as_os_str().to_string_lossy().to_lowercase(),
        _ => String::new(),
    }
}

fn same_volume(a: &Path, b: &Path) -> bool {
    let (va, vb) = (volume(a), volume(b));
    !va.is_empty() && va == vb
}

fn is_in_use(e: &io::Error) -> bool {
    // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    matches!(e.raw_os_error(), Some(32) | Some(33))
}

/// Copy one file, reporting bytes while it goes; honours pause and cancel.
#[cfg(windows)]
fn copy_file(ctx: &mut Ctx, src: &Path, dst: &Path) -> io::Result<()> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        CopyFileExW, COPYPROGRESSROUTINE_PROGRESS, LPPROGRESS_ROUTINE_CALLBACK_REASON, PROGRESS_CANCEL, PROGRESS_CONTINUE,
    };

    unsafe extern "system" fn progress(
        _total: i64,
        transferred: i64,
        _stream_size: i64,
        _stream_transferred: i64,
        _stream: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _src: HANDLE,
        _dst: HANDLE,
        data: *const c_void,
    ) -> COPYPROGRESSROUTINE_PROGRESS {
        // SAFETY: `data` is the `&mut Ctx` passed below; CopyFileExW calls
        // this on the same thread, during the call, and never concurrently.
        let ctx = unsafe { &mut *(data as *mut Ctx) };
        ctx.file_progress = transferred.max(0) as u64;
        ctx.emit(false);
        while ctx.paused.load(Ordering::Relaxed) && !ctx.cancelled() {
            std::thread::sleep(Duration::from_millis(100));
        }
        if ctx.cancelled() {
            PROGRESS_CANCEL
        } else {
            PROGRESS_CONTINUE
        }
    }

    let (s, d) = (wide(src), wide(dst));
    ctx.file_progress = 0;
    // SAFETY: NUL-terminated paths; the callback data outlives the call.
    let ok = unsafe { CopyFileExW(s.as_ptr(), d.as_ptr(), Some(progress), ctx as *mut Ctx as *const c_void, std::ptr::null_mut(), 0) };
    ctx.file_progress = 0;
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
fn copy_file(_ctx: &mut Ctx, src: &Path, dst: &Path) -> io::Result<()> {
    fs::copy(src, dst).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::JobEvent;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "fmcore-transfer-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    struct Outcome {
        errors: Vec<String>,
        done: Vec<(PathBuf, PathBuf)>,
        conflicts: Vec<Conflict>,
        last_bytes: Option<(u64, u64, u64, u64)>,
        cancelled: bool,
    }

    /// Run a job to the end, answering every conflict with `answer`.
    fn run(job: Job, answer: Resolution) -> Outcome {
        let mut o = Outcome { errors: vec![], done: vec![], conflicts: vec![], last_bytes: None, cancelled: false };
        loop {
            match job.rx.recv().unwrap() {
                JobEvent::Conflict(c) => {
                    o.conflicts.push(c);
                    job.answer(Answer { resolution: answer, apply_to_all: false });
                }
                JobEvent::Bytes { done, total, files_done, files_total } => o.last_bytes = Some((done, total, files_done, files_total)),
                JobEvent::Finished { errors, cancelled, done } => {
                    o.errors = errors;
                    o.done = done;
                    o.cancelled = cancelled;
                    return o;
                }
                _ => {}
            }
        }
    }

    #[test]
    fn copy_counts_bytes_and_files() {
        let root = tmp();
        let src = root.join("src");
        fs::create_dir_all(src.join("deep")).unwrap();
        fs::write(src.join("a.bin"), vec![1u8; 300_000]).unwrap();
        fs::write(src.join("deep").join("b.bin"), vec![2u8; 700_000]).unwrap();
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        let o = run(start_transfer(vec![src.clone()], out.clone(), false), Resolution::Skip);
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        assert_eq!(o.last_bytes, Some((1_000_000, 1_000_000, 2, 2)));
        assert_eq!(fs::read(out.join("src").join("deep").join("b.bin")).unwrap().len(), 700_000);
        assert_eq!(o.done, vec![(src.clone(), out.join("src"))]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn conflicts_skip_keep_both_replace() {
        let root = tmp();
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("f.txt"), "new").unwrap();
        fs::write(b.join("f.txt"), "old").unwrap();

        let o = run(start_transfer(vec![a.join("f.txt")], b.clone(), false), Resolution::Skip);
        assert_eq!(o.conflicts.len(), 1);
        assert!(!o.conflicts[0].is_dir);
        assert_eq!((o.conflicts[0].src_size, o.conflicts[0].dest_size), (3, 3));
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "old");
        assert!(o.done.is_empty());
        assert_eq!(o.last_bytes.map(|b| b.1), Some(0), "skipped work leaves the total");

        let o = run(start_transfer(vec![a.join("f.txt")], b.clone(), false), Resolution::KeepBoth);
        assert!(o.errors.is_empty());
        assert_eq!(fs::read_to_string(b.join("f (2).txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "old");

        let o = run(start_transfer(vec![a.join("f.txt")], b.clone(), false), Resolution::Replace);
        assert!(o.errors.is_empty());
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "new");
        assert_eq!(o.done, vec![(a.join("f.txt"), b.join("f.txt"))]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_replace_leaves_the_old_file() {
        let root = tmp();
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("f.txt"), "new").unwrap();
        fs::write(b.join("f.txt"), "old").unwrap();
        // The source cannot be read while another program holds it exclusively.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = fs::OpenOptions::new().read(true).share_mode(0).open(a.join("f.txt")).unwrap();
            let o = run(start_transfer(vec![a.join("f.txt")], b.clone(), false), Resolution::Replace);
            drop(held);
            assert_eq!(o.errors.len(), 1, "{:?}", o.errors);
            assert!(o.done.is_empty());
        }
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "old", "the old file is still there");
        let names: Vec<_> = fs::read_dir(&b).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1, "no half copy left: {names:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_does_not_replace_a_folder_of_the_same_name() {
        let root = tmp();
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(b.join("thing")).unwrap();
        fs::write(a.join("thing"), "file").unwrap();
        fs::write(b.join("thing").join("keep.txt"), "keep").unwrap();
        let o = run(start_transfer(vec![a.join("thing")], b.clone(), false), Resolution::Replace);
        assert_eq!(o.errors.len(), 1, "{:?}", o.errors);
        assert!(o.done.is_empty());
        assert_eq!(fs::read_to_string(b.join("thing").join("keep.txt")).unwrap(), "keep");
        assert!(a.join("thing").is_file(), "the source is untouched");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copy_and_move_work_on_paths_past_260_characters() {
        let root = tmp();
        let mut deep = root.join("in");
        while deep.as_os_str().len() < 300 {
            deep = deep.join("a-folder-name-of-some-length");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("f.txt"), "long").unwrap();
        let out = deep.join("out");
        fs::create_dir_all(&out).unwrap();

        let o = run(start_transfer(vec![deep.join("f.txt")], out.clone(), false), Resolution::Skip);
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        assert_eq!(fs::read_to_string(out.join("f.txt")).unwrap(), "long");

        fs::write(deep.join("g.txt"), "moved").unwrap();
        let o = run(start_transfer(vec![deep.join("g.txt")], out.clone(), true), Resolution::Skip);
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        assert_eq!(fs::read_to_string(out.join("g.txt")).unwrap(), "moved");
        assert!(!deep.join("g.txt").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn merge_folders_and_undo_data() {
        let root = tmp();
        let (src, out) = (root.join("pics"), root.join("out"));
        fs::create_dir_all(src.join("2026")).unwrap();
        fs::create_dir_all(out.join("pics").join("2026")).unwrap();
        fs::write(src.join("new.jpg"), "n").unwrap();
        fs::write(src.join("2026").join("same.jpg"), "src").unwrap();
        fs::write(out.join("pics").join("2026").join("same.jpg"), "dst").unwrap();
        fs::write(out.join("pics").join("mine.jpg"), "keep").unwrap();

        // Replace on folders merges; the file inside that clashes is then asked about (Replace).
        let o = run(start_transfer(vec![src.clone()], out.clone(), false), Resolution::Replace);
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        assert_eq!(o.conflicts.len(), 3, "pics, 2026, same.jpg");
        assert_eq!(fs::read_to_string(out.join("pics").join("new.jpg")).unwrap(), "n");
        assert_eq!(fs::read_to_string(out.join("pics").join("2026").join("same.jpg")).unwrap(), "src");
        assert_eq!(fs::read_to_string(out.join("pics").join("mine.jpg")).unwrap(), "keep");
        // Undo must only touch what this copy made, never the folder that was already there.
        assert!(o.done.iter().all(|(_, d)| d != &out.join("pics")));
        assert!(o.done.contains(&(src.join("new.jpg"), out.join("pics").join("new.jpg"))));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn move_across_and_back() {
        let root = tmp();
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("sub").join("x.txt"), "x").unwrap();
        // Same drive: a rename.
        let o = run(start_transfer(vec![a.clone()], b.clone(), true), Resolution::Skip);
        assert!(o.errors.is_empty());
        assert!(!a.exists() && b.join("a").join("sub").join("x.txt").exists());
        // Undo puts it back.
        let back: Vec<_> = o.done.into_iter().map(|(orig, now)| (now, orig)).collect();
        let o = run(start_restore(back), Resolution::Skip);
        assert!(o.errors.is_empty() && o.conflicts.is_empty());
        assert!(a.join("sub").join("x.txt").exists() && !b.join("a").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pause_then_resume_and_cancel() {
        let root = tmp();
        let src = root.join("big.bin");
        fs::write(&src, vec![7u8; 64 * 1024 * 1024]).unwrap();
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();

        // Paused before it starts: nothing is copied until resumed.
        let job = start_transfer(vec![src.clone()], out.clone(), false);
        job.pause(true);
        std::thread::sleep(Duration::from_millis(400));
        assert!(fs::metadata(out.join("big.bin")).map_or(0, |m| m.len()) == 0);
        job.pause(false);
        let o = run(job, Resolution::Skip);
        assert!(o.errors.is_empty());
        assert_eq!(fs::metadata(out.join("big.bin")).unwrap().len(), 64 * 1024 * 1024);

        // Cancelled: the half copy is removed.
        let job = start_transfer(vec![src.clone()], out.clone(), false);
        job.pause(true);
        std::thread::sleep(Duration::from_millis(200));
        job.cancel();
        let o = run(job, Resolution::Skip);
        assert!(o.cancelled);
        assert!(!out.join("big (2).bin").exists());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn same_folder_copy_and_concurrent_jobs() {
        let root = tmp();
        let a = root.join("a");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("f.txt"), "hi").unwrap();
        let o = run(start_transfer(vec![a.join("f.txt")], a.clone(), false), Resolution::Skip);
        assert!(o.conflicts.is_empty() && a.join("f - Copy.txt").exists());

        // Jobs at the same time into one folder, all answering "keep both": none overwrite another.
        let shared = root.join("shared");
        fs::create_dir_all(&shared).unwrap();
        let jobs: Vec<Job> = (0..8)
            .map(|i| {
                let d = root.join(format!("src{i}"));
                fs::create_dir_all(&d).unwrap();
                fs::write(d.join("same.txt"), format!("{i}")).unwrap();
                start_transfer(vec![d.join("same.txt")], shared.clone(), i % 2 == 0)
            })
            .collect();
        let handles: Vec<_> = jobs.into_iter().map(|j| std::thread::spawn(move || run(j, Resolution::KeepBoth).errors)).collect();
        for h in handles {
            assert!(h.join().unwrap().is_empty());
        }
        let mut contents: Vec<String> = fs::read_dir(&shared).unwrap().map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect();
        contents.sort();
        assert_eq!(contents, ["0", "1", "2", "3", "4", "5", "6", "7"]);
        fs::remove_dir_all(&root).unwrap();
    }
}
