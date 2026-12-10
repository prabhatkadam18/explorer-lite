//! File operations. Long ones (copy, move, delete) run on a worker thread
//! and report through a channel so any UI can show progress.

use crate::same_path;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::SystemTime;

pub use crate::transfer::{start_restore, start_transfer};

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
    /// Counting the work before starting: totals found so far.
    Scanning { files: u64, bytes: u64 },
    /// How far along the copy is, in bytes and files.
    Bytes { done: u64, total: u64, files_done: u64, files_total: u64 },
    /// A name is already taken; the job waits for `Job::answer`.
    Conflict(Conflict),
    /// `done` lists (source, result) for each item that went through:
    /// for copy and move the new path, for delete the deleted path twice.
    Finished { errors: Vec<String>, cancelled: bool, done: Vec<(PathBuf, PathBuf)> },
}

/// An item that already exists where another is being copied or moved.
#[derive(Clone, Debug)]
pub struct Conflict {
    pub src: PathBuf,
    pub dest: PathBuf,
    /// Both are folders (so "replace" means merge them).
    pub is_dir: bool,
    pub src_size: u64,
    pub dest_size: u64,
    pub src_modified: Option<SystemTime>,
    pub dest_modified: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Files: replace the existing one (it goes to the Recycle Bin when
    /// possible). Folders: merge into the existing folder.
    Replace,
    Skip,
    /// Give the incoming item a new name: "name (2)".
    KeepBoth,
}

#[derive(Clone, Copy, Debug)]
pub struct Answer {
    pub resolution: Resolution,
    /// Use the same answer for every later conflict in this job.
    pub apply_to_all: bool,
}

pub struct Job {
    pub kind: JobKind,
    /// False for jobs that run as one step (Recycle Bin calls).
    pub can_cancel: bool,
    pub rx: Receiver<JobEvent>,
    cancel: Arc<AtomicBool>,
    paused: Option<Arc<AtomicBool>>,
    answers: Option<Sender<Answer>>,
}

impl Job {
    pub(crate) fn new(kind: JobKind, can_cancel: bool, rx: Receiver<JobEvent>, cancel: Arc<AtomicBool>) -> Job {
        Job { kind, can_cancel, rx, cancel, paused: None, answers: None }
    }

    pub(crate) fn with_controls(mut self, paused: Arc<AtomicBool>, answers: Sender<Answer>) -> Job {
        self.paused = Some(paused);
        self.answers = Some(answers);
        self
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Whether this job can be paused (copies and moves can).
    pub fn can_pause(&self) -> bool {
        self.paused.is_some()
    }

    pub fn pause(&self, on: bool) {
        if let Some(p) = &self.paused {
            p.store(on, Ordering::Relaxed);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.as_ref().is_some_and(|p| p.load(Ordering::Relaxed))
    }

    /// Answer the conflict the job is waiting on.
    pub fn answer(&self, a: Answer) {
        if let Some(tx) = &self.answers {
            let _ = tx.send(a);
        }
    }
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
    Job::new(JobKind::Undo, false, rx, cancel)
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
    Job::new(JobKind::Delete, false, rx, cancel)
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
    fn rename_and_new_folder() {
        let root = tmp();
        let b = root.join("b");
        fs::create_dir_all(b.join("a (2)")).unwrap();
        fs::create_dir_all(b.join("a")).unwrap();
        fs::write(b.join("a (2)").join("f.txt"), "hi").unwrap();
        let r = rename(&b.join("a (2)"), "renamed").unwrap();
        assert!(r.join("f.txt").exists());
        assert!(rename(&r, "a").is_err()); // taken
        let n1 = new_folder(&b).unwrap();
        let n2 = new_folder(&b).unwrap();
        assert_eq!(n1.file_name().unwrap(), "New folder");
        assert_eq!(n2.file_name().unwrap(), "New folder (2)");
        fs::remove_dir_all(&root).unwrap();
    }
}
