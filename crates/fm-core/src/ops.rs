//! File operations. Long ones (copy, move, delete) run on a worker thread
//! and report through a channel so any UI can show progress.

use crate::{is_within, same_path};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Copy,
    Move,
    Delete,
    Undo,
}

impl JobKind {
    pub fn verb(self) -> &'static str {
        match self {
            JobKind::Copy => "Copying",
            JobKind::Move => "Moving",
            JobKind::Delete => "Deleting",
            JobKind::Undo => "Undoing",
        }
    }
}

#[derive(Debug)]
pub enum JobEvent {
    /// A top-level item started.
    Progress { done: usize, total: usize, current: String },
    /// A file inside it is being copied.
    Current(String),
    /// `done` lists (source, result) for each item that went through:
    /// for copy and move the new path, for delete the deleted path twice.
    Finished { errors: Vec<String>, cancelled: bool, done: Vec<(PathBuf, PathBuf)> },
}

pub struct Job {
    pub kind: JobKind,
    /// False for jobs that run as one step (Recycle Bin calls).
    pub can_cancel: bool,
    pub rx: Receiver<JobEvent>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Copy or move `sources` into `dest_dir`. Never overwrites: a name that is
/// taken gets " - Copy" (copy) or " (2)" (move) appended.
pub fn start_transfer(sources: Vec<PathBuf>, dest_dir: PathBuf, mv: bool) -> Job {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    thread::spawn(move || {
        let mut errors = Vec::new();
        let mut done = Vec::new();
        let total = sources.len();
        for (i, src) in sources.iter().enumerate() {
            if flag.load(Ordering::Relaxed) {
                break;
            }
            let _ = tx.send(JobEvent::Progress {
                done: i,
                total,
                current: src.display().to_string(),
            });
            match transfer_one(src, &dest_dir, mv, &flag, &tx, &mut errors) {
                Ok(Some(dest)) => done.push((src.clone(), dest)),
                Ok(None) => {}
                Err(e) => errors.push(format!("{}: {e}", src.display())),
            }
        }
        let _ = tx.send(JobEvent::Finished {
            errors,
            cancelled: flag.load(Ordering::Relaxed),
            done,
        });
    });
    Job {
        kind: if mv { JobKind::Move } else { JobKind::Copy },
        can_cancel: true,
        rx,
        cancel,
    }
}

fn transfer_one(
    src: &Path,
    dest_dir: &Path,
    mv: bool,
    cancel: &AtomicBool,
    tx: &Sender<JobEvent>,
    errors: &mut Vec<String>,
) -> io::Result<Option<PathBuf>> {
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::other("cannot copy a drive or share root"))?;
    let src_is_dir = fs::symlink_metadata(src)?.is_dir();
    let same_parent = src.parent().is_some_and(|p| same_path(p, dest_dir));

    if mv && same_parent {
        return Ok(None); // moving into the folder it is already in
    }
    if src_is_dir && is_within(dest_dir, src) {
        return Err(io::Error::other("the destination is inside the source folder"));
    }

    place(src, dest_dir, &name.to_string_lossy(), !mv && same_parent, src_is_dir, mv, cancel, tx, errors)
}

/// Several jobs can run at once. Picking a free name and claiming it must be
/// one step, or two jobs writing to the same folder could choose the same
/// name and one would overwrite the other.
static NAME_LOCK: Mutex<()> = Mutex::new(());

/// Copy or move `src` into `dest_dir` under a free name based on `name`.
/// A move is a rename when possible; otherwise it is a copy followed by
/// removing the original (only if the copy fully succeeded).
#[allow(clippy::too_many_arguments)]
fn place(
    src: &Path,
    dest_dir: &Path,
    name: &str,
    as_copy: bool,
    is_dir: bool,
    mv: bool,
    cancel: &AtomicBool,
    tx: &Sender<JobEvent>,
    errors: &mut Vec<String>,
) -> io::Result<Option<PathBuf>> {
    let dest = {
        let _guard = NAME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dest = unique_dest(dest_dir, name, as_copy, is_dir);
        if mv && fs::rename(src, &dest).is_ok() {
            return Ok(Some(dest));
        }
        // Claim the name with an empty placeholder before letting go of the lock.
        if is_dir {
            fs::create_dir(&dest)?;
        } else {
            fs::OpenOptions::new().write(true).create_new(true).open(&dest)?;
        }
        dest
    };

    let before = errors.len();
    if let Err(e) = copy_recursive(src, &dest, cancel, tx, errors, true) {
        remove_created(&dest);
        return Err(e);
    }
    if cancel.load(Ordering::Relaxed) {
        // Cancelled part-way: the original is untouched, drop the half copy.
        remove_created(&dest);
        return Ok(None);
    }
    if fs::symlink_metadata(&dest).is_err() {
        return Ok(None); // nothing was made (a skipped folder link)
    }
    if !mv {
        // A copy with some failed files is still reported, so undo can remove it.
        return Ok(Some(dest));
    }
    if errors.len() == before {
        if is_dir {
            fs::remove_dir_all(src)?;
        } else {
            fs::remove_file(src)?;
        }
        Ok(Some(dest))
    } else {
        errors.push(format!(
            "{}: not everything could be copied, so the original was kept; the partial copy is at {}",
            src.display(),
            dest.display()
        ));
        Ok(None)
    }
}

/// Remove something this operation itself just created (a cancelled copy).
fn remove_created(dest: &Path) {
    match fs::symlink_metadata(dest) {
        Ok(md) if md.is_dir() => {
            let _ = fs::remove_dir_all(dest);
        }
        Ok(_) => {
            let _ = fs::remove_file(dest);
        }
        Err(_) => {}
    }
}

/// Undo of a move: put each `(now, original)` back at its original path.
/// If that path has been taken since, a " (2)" name next to it is used.
pub fn start_restore(pairs: Vec<(PathBuf, PathBuf)>) -> Job {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    thread::spawn(move || {
        let mut errors = Vec::new();
        let mut done = Vec::new();
        let total = pairs.len();
        for (i, (now, original)) in pairs.iter().enumerate() {
            if flag.load(Ordering::Relaxed) {
                break;
            }
            let _ = tx.send(JobEvent::Progress { done: i, total, current: now.display().to_string() });
            let result = (|| -> io::Result<Option<PathBuf>> {
                let is_dir = fs::symlink_metadata(now)?.is_dir();
                let parent = original.parent().ok_or_else(|| io::Error::other("no parent folder"))?;
                fs::create_dir_all(parent)?;
                let name = original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                place(now, parent, &name, false, is_dir, true, &flag, &tx, &mut errors)
            })();
            match result {
                Ok(Some(dest)) => done.push((now.clone(), dest)),
                Ok(None) => {}
                Err(e) => errors.push(format!("{}: {e}", now.display())),
            }
        }
        let _ = tx.send(JobEvent::Finished { errors, cancelled: flag.load(Ordering::Relaxed), done });
    });
    Job { kind: JobKind::Undo, can_cancel: true, rx, cancel }
}

/// Undo of a delete: restore these paths from the Recycle Bin, taking the
/// most recent entry for each path deleted at or after `since` (Unix seconds).
pub fn start_restore_from_trash(paths: Vec<PathBuf>, since: i64) -> Job {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    thread::spawn(move || {
        let _ = tx.send(JobEvent::Progress { done: 0, total: paths.len(), current: String::new() });
        let (errors, done) = restore_from_trash(&paths, since);
        let _ = tx.send(JobEvent::Finished { errors, cancelled: false, done });
    });
    Job { kind: JobKind::Undo, can_cancel: false, rx, cancel }
}

#[cfg(windows)]
fn restore_from_trash(paths: &[PathBuf], since: i64) -> (Vec<String>, Vec<(PathBuf, PathBuf)>) {
    let items = match trash::os_limited::list() {
        Ok(v) => v,
        Err(e) => return (vec![format!("could not read the Recycle Bin: {e}")], Vec::new()),
    };
    let mut chosen = Vec::new();
    let mut done = Vec::new();
    let mut errors = Vec::new();
    for p in paths {
        // A few seconds of slack for clock rounding.
        let best = items
            .iter()
            .filter(|it| it.time_deleted >= since - 5 && same_path(&it.original_path(), p))
            .max_by_key(|it| it.time_deleted);
        match best {
            Some(it) => {
                chosen.push(it.clone());
                done.push((p.clone(), p.clone()));
            }
            None => errors.push(format!("{}: not found in the Recycle Bin", p.display())),
        }
    }
    if !chosen.is_empty() {
        if let Err(e) = trash::os_limited::restore_all(chosen) {
            errors.push(match e {
                trash::Error::RestoreCollision { path, .. } => {
                    format!("{}: an item with that name already exists", path.display())
                }
                other => other.to_string(),
            });
            done.clear();
        }
    }
    (errors, done)
}

#[cfg(not(windows))]
fn restore_from_trash(_paths: &[PathBuf], _since: i64) -> (Vec<String>, Vec<(PathBuf, PathBuf)>) {
    (vec!["only supported on Windows".into()], Vec::new())
}

fn copy_recursive(
    src: &Path,
    dst: &Path,
    cancel: &AtomicBool,
    tx: &Sender<JobEvent>,
    errors: &mut Vec<String>,
    // `dst` already exists as an empty placeholder made by `place`.
    reserved: bool,
) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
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
                    errors.push(format!("{}: {e}", src.display()));
                    continue;
                }
            };
            let child = de.path();
            if let Err(e) = copy_recursive(&child, &dst.join(de.file_name()), cancel, tx, errors, false) {
                errors.push(format!("{}: {e}", child.display()));
            }
        }
        Ok(())
    } else if md.file_type().is_symlink() && fs::metadata(src).map(|m| m.is_dir()).unwrap_or(false) {
        // Following folder links/junctions risks loops and duplicates; skip them.
        errors.push(format!("{}: skipped folder link", src.display()));
        if reserved {
            let _ = fs::remove_file(dst);
        }
        Ok(())
    } else {
        let _ = tx.send(JobEvent::Current(src.display().to_string()));
        fs::copy(src, dst).map(|_| ())
    }
}

/// Send items to the Recycle Bin.
pub fn start_delete(paths: Vec<PathBuf>) -> Job {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    thread::spawn(move || {
        let total = paths.len();
        let _ = tx.send(JobEvent::Progress {
            done: 0,
            total,
            current: String::new(),
        });
        let (errors, done) = match trash::delete_all(&paths) {
            Ok(()) => (Vec::new(), paths.iter().map(|p| (p.clone(), p.clone())).collect()),
            // Some items may already be in the Recycle Bin: report those, so undo can restore them.
            Err(e) => (
                vec![e.to_string()],
                paths
                    .iter()
                    .filter(|p| fs::symlink_metadata(p).is_err())
                    .map(|p| (p.clone(), p.clone()))
                    .collect(),
            ),
        };
        let _ = tx.send(JobEvent::Finished { errors, cancelled: false, done });
    });
    Job {
        kind: JobKind::Delete,
        can_cancel: false,
        rx,
        cancel,
    }
}

/// A free name in `dir`. `as_copy` gives "name - Copy", "name - Copy (2)", ...
/// otherwise "name (2)", "name (3)", ...
pub fn unique_dest(dir: &Path, name: &str, as_copy: bool, is_dir: bool) -> PathBuf {
    let (stem, ext) = split_name(name, is_dir);
    let first = if as_copy { format!("{stem} - Copy{ext}") } else { name.to_string() };
    let candidate = dir.join(&first);
    if !candidate.exists() {
        return candidate;
    }
    for n in 2.. {
        let name = if as_copy {
            format!("{stem} - Copy ({n}){ext}")
        } else {
            format!("{stem} ({n}){ext}")
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// Windows file-name rules.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("The name cannot be empty".into());
    }
    if let Some(c) = name.chars().find(|c| "\\/:*?\"<>|".contains(*c) || (*c as u32) < 32) {
        return Err(format!("A name cannot contain \"{c}\""));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("A name cannot end with a dot or a space".into());
    }
    let base = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&base.as_str()) {
        return Err(format!("\"{base}\" is a reserved name"));
    }
    Ok(())
}

/// Rename in place. Returns the new path.
pub fn rename(path: &Path, new_name: &str) -> io::Result<PathBuf> {
    validate_name(new_name).map_err(io::Error::other)?;
    let parent = path.parent().ok_or_else(|| io::Error::other("cannot rename a root"))?;
    let dest = parent.join(new_name);
    // Allow changing only the letter case of the same item.
    if dest.exists() && !same_path(&dest, path) {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "an item with that name already exists"));
    }
    fs::rename(path, &dest)?;
    Ok(dest)
}

/// Create "New folder", "New folder (2)", ...
pub fn new_folder(dir: &Path) -> io::Result<PathBuf> {
    let dest = unique_dest(dir, "New folder", false, true);
    fs::create_dir(&dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "fmcore-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn wait(job: Job) -> Vec<String> {
        loop {
            if let JobEvent::Finished { errors, .. } = job.rx.recv().unwrap() {
                return errors;
            }
        }
    }

    /// Uses the real Recycle Bin, so it only runs when asked:
    /// `cargo test -p fm-core -- --ignored recycle`
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn recycle_and_restore() {
        let root = tmp();
        let f = root.join("undo-me.txt");
        fs::write(&f, "x").unwrap();
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        assert!(wait(start_delete(vec![f.clone()])).is_empty());
        assert!(!f.exists());
        assert!(wait(start_restore_from_trash(vec![f.clone()], at)).is_empty());
        assert_eq!(fs::read_to_string(&f).unwrap(), "x");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn names() {
        assert!(validate_name("ok.txt").is_ok());
        assert!(validate_name("a:b").is_err());
        assert!(validate_name("con.txt").is_err());
        assert!(validate_name("x.").is_err());
        assert!(validate_name(" ").is_err());
    }

    #[test]
    fn copy_move_rename() {
        let root = tmp();
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("f.txt"), "hi").unwrap();
        fs::write(a.join("sub").join("g.txt"), "yo").unwrap();

        // Copy folder into b.
        assert!(wait(start_transfer(vec![a.clone()], b.clone(), false)).is_empty());
        assert_eq!(fs::read_to_string(b.join("a").join("sub").join("g.txt")).unwrap(), "yo");

        // Copy a file into its own folder -> " - Copy".
        assert!(wait(start_transfer(vec![a.join("f.txt")], a.clone(), false)).is_empty());
        assert!(a.join("f - Copy.txt").exists());
        assert!(wait(start_transfer(vec![a.join("f.txt")], a.clone(), false)).is_empty());
        assert!(a.join("f - Copy (2).txt").exists());

        // Copy a folder into itself is refused.
        assert_eq!(wait(start_transfer(vec![a.clone()], a.join("sub"), false)).len(), 1);

        // Move into b where "a" exists -> "a (2)".
        assert!(wait(start_transfer(vec![a.clone()], b.clone(), true)).is_empty());
        assert!(!a.exists());
        assert!(b.join("a (2)").join("f.txt").exists());

        // Rename and new folder.
        let r = rename(&b.join("a (2)"), "renamed").unwrap();
        assert!(r.join("f.txt").exists());
        assert!(rename(&r, "a").is_err()); // taken
        let n1 = new_folder(&b).unwrap();
        let n2 = new_folder(&b).unwrap();
        assert_eq!(n1.file_name().unwrap(), "New folder");
        assert_eq!(n2.file_name().unwrap(), "New folder (2)");

        // A copy cancelled before it starts leaves nothing behind.
        let big = root.join("big");
        fs::create_dir_all(&big).unwrap();
        fs::write(big.join("1.txt"), "1").unwrap();
        let flag = AtomicBool::new(true);
        let (tx, _rx) = channel();
        let mut errs = Vec::new();
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        // copy_recursive returns at once when cancelled; simulate a half copy.
        fs::create_dir_all(out.join("big")).unwrap();
        fs::write(out.join("big").join("1.txt"), "1").unwrap();
        remove_created(&out.join("big"));
        assert!(!out.join("big").exists());
        assert_eq!(transfer_one(&big, &out, false, &flag, &tx, &mut errs).unwrap(), None);
        assert!(!out.join("big").exists() && big.join("1.txt").exists());

        // Jobs running at the same time into one folder each get their own name.
        let shared = root.join("shared");
        fs::create_dir_all(&shared).unwrap();
        let mut jobs = Vec::new();
        for i in 0..8 {
            let d = root.join(format!("src{i}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("same.txt"), format!("{i}")).unwrap();
            jobs.push(start_transfer(vec![d.join("same.txt")], shared.clone(), i % 2 == 0));
        }
        for j in jobs {
            assert!(wait(j).is_empty());
        }
        let mut contents: Vec<String> = fs::read_dir(&shared)
            .unwrap()
            .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
            .collect();
        contents.sort();
        assert_eq!(contents, ["0", "1", "2", "3", "4", "5", "6", "7"]);

        // Undo of a move puts things back.
        let c = root.join("c");
        fs::create_dir_all(&c).unwrap();
        fs::write(root.join("m.txt"), "m").unwrap();
        let job = start_transfer(vec![root.join("m.txt")], c.clone(), true);
        let done = loop {
            if let JobEvent::Finished { done, .. } = job.rx.recv().unwrap() {
                break done;
            }
        };
        assert_eq!(done, vec![(root.join("m.txt"), c.join("m.txt"))]);
        let back: Vec<_> = done.into_iter().map(|(orig, now)| (now, orig)).collect();
        assert!(wait(start_restore(back)).is_empty());
        assert!(root.join("m.txt").exists() && !c.join("m.txt").exists());

        fs::remove_dir_all(&root).unwrap();
    }
}
