//! Item details for the Properties dialog, and folder sizes counted in the background.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::SystemTime;

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

#[derive(Clone, Debug)]
pub struct Info {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub read_only: bool,
    pub hidden: bool,
    pub system: bool,
}

pub fn info(path: &Path) -> io::Result<Info> {
    let md = fs::metadata(path)?;
    let attrs = attributes(&md);
    Ok(Info {
        path: path.to_path_buf(),
        is_dir: md.is_dir(),
        size: if md.is_dir() { 0 } else { md.len() },
        created: md.created().ok(),
        modified: md.modified().ok(),
        accessed: md.accessed().ok(),
        read_only: attrs & FILE_ATTRIBUTE_READONLY != 0,
        hidden: attrs & FILE_ATTRIBUTE_HIDDEN != 0,
        system: attrs & FILE_ATTRIBUTE_SYSTEM != 0,
    })
}

#[cfg(windows)]
fn attributes(md: &fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes()
}

#[cfg(not(windows))]
fn attributes(_md: &fs::Metadata) -> u32 {
    0
}

/// Running totals while a size count is in progress.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// Folders that could not be read (access denied, etc.).
    pub unreadable: u64,
}

pub enum MeasureEvent {
    Progress(Totals),
    Done(Totals),
}

/// A background size count. Dropping it stops the worker.
pub struct Measure {
    pub rx: Receiver<MeasureEvent>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Measure {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Count files, folders and bytes under `paths` (folders are walked;
/// links/junctions are not followed).
pub fn measure(paths: Vec<PathBuf>) -> Measure {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    thread::spawn(move || {
        let mut t = Totals::default();
        let mut stack = Vec::new();
        for p in paths {
            match fs::symlink_metadata(&p) {
                Ok(md) if md.is_dir() => stack.push(p),
                Ok(md) => {
                    t.files += 1;
                    t.bytes += md.len();
                }
                Err(_) => t.unreadable += 1,
            }
        }
        let mut last = std::time::Instant::now();
        while let Some(dir) = stack.pop() {
            if flag.load(Ordering::Relaxed) {
                return;
            }
            let Ok(rd) = fs::read_dir(&dir) else {
                t.unreadable += 1;
                continue;
            };
            for de in rd.flatten() {
                let Ok(md) = de.metadata() else { continue };
                if md.is_dir() {
                    t.dirs += 1;
                    stack.push(de.path());
                } else {
                    t.files += 1;
                    t.bytes += md.len();
                }
            }
            if last.elapsed().as_millis() > 100 {
                last = std::time::Instant::now();
                if tx.send(MeasureEvent::Progress(t)).is_err() {
                    return;
                }
            }
        }
        let _ = tx.send(MeasureEvent::Done(t));
    });
    Measure { rx, cancel }
}

/// (free, total) bytes of the volume holding `path`.
#[cfg(windows)]
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut free, mut total, mut _total_free) = (0u64, 0u64, 0u64);
    // SAFETY: NUL-terminated path and valid out-pointers.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut _total_free) };
    (ok != 0).then_some((free, total))
}

#[cfg(not(windows))]
pub fn disk_space(_path: &Path) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_a_tree() {
        let root = std::env::temp_dir().join(format!("fmcore-props-{}", std::process::id()));
        fs::create_dir_all(root.join("a").join("b")).unwrap();
        fs::write(root.join("x.txt"), "12345").unwrap();
        fs::write(root.join("a").join("y.txt"), "123").unwrap();
        let m = measure(vec![root.clone()]);
        let total = loop {
            if let MeasureEvent::Done(t) = m.rx.recv().unwrap() {
                break t;
            }
        };
        assert_eq!(total, Totals { files: 2, dirs: 2, bytes: 8, unreadable: 0 });
        let i = info(&root.join("x.txt")).unwrap();
        assert!(!i.is_dir && i.size == 5 && i.modified.is_some());
        fs::remove_dir_all(&root).unwrap();
    }
}
