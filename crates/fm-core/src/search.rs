//! Recursive name search on a worker thread.

use crate::entry::Entry;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Case-insensitive substring match on names under `root`.
/// `*` and `?` in the query work as wildcards.
pub fn start(root: PathBuf, query: &str, include_hidden: bool) -> Search {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let pattern = query.trim().to_lowercase();
    thread::spawn(move || {
        let mut stack = vec![root];
        let mut batch = Vec::new();
        let mut scanned = 0usize;
        let mut found = 0usize;
        let mut truncated = false;
        'outer: while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for de in rd.flatten() {
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                scanned += 1;
                let Ok(md) = de.metadata() else { continue };
                let name = de.file_name().to_string_lossy().into_owned();
                let e = Entry::new(de.path(), name, &md);
                if e.hidden && !include_hidden {
                    continue;
                }
                // Do not descend into links/junctions (loops).
                if md.is_dir() && !md.file_type().is_symlink() {
                    stack.push(e.path.clone());
                }
                if matches(&e.name_lc, &pattern) {
                    batch.push(e);
                    found += 1;
                    if found >= MAX_RESULTS {
                        truncated = true;
                        break 'outer;
                    }
                }
                if batch.len() >= 64 {
                    if tx.send(SearchEvent::Found(std::mem::take(&mut batch))).is_err() {
                        return;
                    }
                }
            }
        }
        if !batch.is_empty() {
            let _ = tx.send(SearchEvent::Found(batch));
        }
        let _ = tx.send(SearchEvent::Done { scanned, truncated });
    });
    Search { rx, cancel }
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

    #[test]
    fn match_rules() {
        assert!(matches("report.pdf", "port"));
        assert!(matches("report.pdf", "*.pdf"));
        assert!(!matches("report.pdf", "*.doc"));
        assert!(matches("a1.txt", "a?.txt"));
    }
}
