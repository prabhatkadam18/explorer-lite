//! Recursive name search on a worker thread.

use crate::entry::Entry;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::thread;

pub const MAX_RESULTS: usize = 5000;

pub enum SearchEvent {
    Found(Vec<Entry>),
    Done { scanned: usize, truncated: bool },
}

/// A running search. Dropping it stops the worker.
pub struct Search {
    pub rx: Receiver<SearchEvent>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Folders waiting to be read, shared by the search threads.
struct Queue {
    dirs: Vec<PathBuf>,
    /// Threads reading a folder right now (they may add more folders).
    busy: usize,
}

/// Case-insensitive substring match on names under `root`.
/// `*` and `?` in the query work as wildcards.
///
/// Several threads read folders at the same time (disks answer several
/// requests at once much faster than one after the other), and only matching
/// items are turned into full entries.
pub fn start(root: PathBuf, query: &str, include_hidden: bool) -> Search {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let pattern = Arc::new(Pattern::new(query));
    let queue = Arc::new((std::sync::Mutex::new(Queue { dirs: vec![root], busy: 0 }), std::sync::Condvar::new()));
    let scanned = Arc::new(AtomicUsize::new(0));
    let found = Arc::new(AtomicUsize::new(0));
    let threads = thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8));
    let flag = cancel.clone();
    thread::spawn(move || {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let (queue, tx, flag, pattern) = (queue.clone(), tx.clone(), flag.clone(), pattern.clone());
                let (scanned, found) = (scanned.clone(), found.clone());
                thread::spawn(move || walk(&queue, &tx, &flag, &pattern, include_hidden, &scanned, &found))
            })
            .collect();
        for w in workers {
            let _ = w.join();
        }
        if !flag.load(Ordering::Relaxed) {
            let truncated = found.load(Ordering::Relaxed) >= MAX_RESULTS;
            let _ = tx.send(SearchEvent::Done { scanned: scanned.load(Ordering::Relaxed), truncated });
        }
    });
    Search { rx, cancel }
}

/// One search thread: take a folder, read it, queue its subfolders, until none are left.
fn walk(
    queue: &(std::sync::Mutex<Queue>, std::sync::Condvar),
    tx: &std::sync::mpsc::Sender<SearchEvent>,
    cancel: &AtomicBool,
    pattern: &Pattern,
    include_hidden: bool,
    scanned: &AtomicUsize,
    found: &AtomicUsize,
) {
    let (lock, cvar) = queue;
    let mut batch = Vec::new();
    let mut name_lc = String::new();
    loop {
        // Next folder; wait while others are still reading (they may find more).
        let dir = {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if cancel.load(Ordering::Relaxed) || found.load(Ordering::Relaxed) >= MAX_RESULTS {
                    cvar.notify_all();
                    return;
                }
                if let Some(d) = q.dirs.pop() {
                    q.busy += 1;
                    break d;
                }
                if q.busy == 0 {
                    cvar.notify_all();
                    return;
                }
                q = cvar.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let mut subdirs = Vec::new();
        if let Ok(rd) = fs::read_dir(&dir) {
            for de in rd.flatten() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                scanned.fetch_add(1, Ordering::Relaxed);
                let Ok(md) = de.metadata() else { continue };
                if !include_hidden && is_hidden(&md) {
                    continue;
                }
                // Do not descend into links/junctions (loops).
                if md.is_dir() && !md.file_type().is_symlink() {
                    subdirs.push(de.path());
                }
                let name = de.file_name();
                let name = name.to_string_lossy();
                name_lc.clear();
                name_lc.extend(name.chars().flat_map(char::to_lowercase));
                if pattern.matches(&name_lc) {
                    // Count first, so threads together never send more than the limit.
                    if found.fetch_add(1, Ordering::Relaxed) >= MAX_RESULTS {
                        break;
                    }
                    batch.push(Entry::new(de.path(), name.into_owned(), &md));
                    if batch.len() >= 64 && tx.send(SearchEvent::Found(std::mem::take(&mut batch))).is_err() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.dirs.extend(subdirs);
        q.busy -= 1;
        cvar.notify_all();
        drop(q);
        if !batch.is_empty() && tx.send(SearchEvent::Found(std::mem::take(&mut batch))).is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(windows)]
fn is_hidden(md: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x2 != 0
}

#[cfg(not(windows))]
fn is_hidden(_: &fs::Metadata) -> bool {
    false
}

/// A search pattern, lowercase, with whether it has wildcards worked out once.
struct Pattern {
    text: String,
    wild: bool,
}

impl Pattern {
    fn new(query: &str) -> Pattern {
        let text = query.trim().to_lowercase();
        let wild = text.contains(['*', '?']);
        Pattern { text, wild }
    }

    fn matches(&self, name_lc: &str) -> bool {
        if self.wild {
            wildcard(name_lc.as_bytes(), self.text.as_bytes())
        } else {
            name_lc.contains(&self.text)
        }
    }
}

/// Substring match, or a wildcard match when the pattern has `*` or `?`.
pub fn matches(name_lc: &str, pattern_lc: &str) -> bool {
    if pattern_lc.contains('*') || pattern_lc.contains('?') {
        wildcard(name_lc.as_bytes(), pattern_lc.as_bytes())
    } else {
        name_lc.contains(pattern_lc)
    }
}

fn wildcard(s: &[u8], p: &[u8]) -> bool {
    let (mut si, mut pi) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            si += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Search speed on a big tree named by EXPLORER_LITE_SEARCH_TREE
    /// (run with --release --ignored --nocapture).
    #[test]
    #[ignore]
    fn search_speed() {
        let Some(root) = std::env::var_os("EXPLORER_LITE_SEARCH_TREE") else { return };
        for q in ["file 4", "*.pdf", "nothing-matches-this"] {
            let t = std::time::Instant::now();
            let s = start(PathBuf::from(&root), q, false);
            let mut found = 0;
            let mut first = None;
            loop {
                match s.rx.recv() {
                    Ok(SearchEvent::Found(b)) => {
                        first.get_or_insert(t.elapsed());
                        found += b.len();
                    }
                    Ok(SearchEvent::Done { scanned, truncated }) => {
                        println!("{q:<22} {:>8.1?} total, first results after {:?}, found {found}, scanned {scanned}, truncated {truncated}", t.elapsed(), first);
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
    }

    fn run(root: &std::path::Path, q: &str, hidden: bool) -> (Vec<String>, usize) {
        let s = start(root.to_path_buf(), q, hidden);
        let mut names = Vec::new();
        loop {
            match s.rx.recv().expect("search ends with Done") {
                SearchEvent::Found(b) => names.extend(b.into_iter().map(|e| e.name)),
                SearchEvent::Done { scanned, .. } => {
                    names.sort();
                    return (names, scanned);
                }
            }
        }
    }

    #[test]
    fn finds_matches_in_nested_folders() {
        let root = std::env::temp_dir().join(format!("fmcore-search-{}", std::process::id()));
        for d in ["a", "a/b", "a/b/c", "x", "x/Report dir"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["Report.pdf", "a/report2.PDF", "a/b/c/old report.txt", "x/notes.txt", "a/b/readme.md"] {
            fs::write(root.join(f), "x").unwrap();
        }
        let (names, scanned) = run(&root, "report", false);
        assert_eq!(names, ["Report dir", "Report.pdf", "old report.txt", "report2.PDF"]);
        assert_eq!(scanned, 10, "every file and folder looked at once");
        assert_eq!(run(&root, "*.pdf", false).0, ["Report.pdf", "report2.PDF"]);
        assert!(run(&root, "zzz", false).0.is_empty());

        #[cfg(windows)]
        {
            // Hidden folders are skipped, contents included, unless asked for.
            let hidden = root.join("hid");
            fs::create_dir_all(&hidden).unwrap();
            fs::write(hidden.join("report hidden.txt"), "x").unwrap();
            let st = std::process::Command::new("attrib").arg("+h").arg(&hidden).status().unwrap();
            assert!(st.success());
            assert!(!run(&root, "hidden", false).0.contains(&"report hidden.txt".to_string()));
            assert!(run(&root, "hidden", true).0.contains(&"report hidden.txt".to_string()));
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn match_rules() {
        assert!(matches("report.pdf", "port"));
        assert!(matches("report.pdf", "*.pdf"));
        assert!(!matches("report.pdf", "*.doc"));
        assert!(matches("a1.txt", "a?.txt"));
    }
}
