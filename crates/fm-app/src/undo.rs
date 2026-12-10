//! Undo and redo history for file operations.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ENTRIES: usize = 30;

pub enum UndoEntry {
    /// (source, copy made). Undo: send the copies to the Recycle Bin.
    Copy { pairs: Vec<(PathBuf, PathBuf)> },
    /// (original path, where it is now). Undo: move each back.
    Move { pairs: Vec<(PathBuf, PathBuf)> },
    /// Undo: restore from the Recycle Bin (items deleted at or after `at`).
    Delete { paths: Vec<PathBuf>, at: i64 },
    /// Undo: rename `to` back to `from`.
    Rename { from: PathBuf, to: PathBuf },
    /// Undo: remove the folder, if it is still empty.
    NewFolder { path: PathBuf },
}

/// How to do an undone operation again.
pub enum RedoEntry {
    Copy { sources: Vec<PathBuf>, dest_dir: PathBuf },
    /// Move each `from` to exactly `to`.
    Move { pairs: Vec<(PathBuf, PathBuf)> },
    Delete { paths: Vec<PathBuf> },
    /// Rename `from` to the name of `to`.
    Rename { from: PathBuf, to: PathBuf },
    NewFolder { path: PathBuf },
}

fn items(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

fn name(p: &std::path::Path) -> String {
    fm_core::entry::display_name(p)
}

impl UndoEntry {
    pub fn describe(&self) -> String {
        match self {
            UndoEntry::Copy { pairs } => format!("Undo copy of {}", items(pairs.len())),
            UndoEntry::Move { pairs } => format!("Undo move of {}", items(pairs.len())),
            UndoEntry::Delete { paths, .. } => format!("Undo delete of {}", items(paths.len())),
            UndoEntry::Rename { to, .. } => format!("Undo rename of \"{}\"", name(to)),
            UndoEntry::NewFolder { path } => format!("Undo new folder \"{}\"", name(path)),
        }
    }
}

impl RedoEntry {
    pub fn describe(&self) -> String {
        match self {
            RedoEntry::Copy { sources, .. } => format!("Redo copy of {}", items(sources.len())),
            RedoEntry::Move { pairs } => format!("Redo move of {}", items(pairs.len())),
            RedoEntry::Delete { paths } => format!("Redo delete of {}", items(paths.len())),
            RedoEntry::Rename { from, .. } => format!("Redo rename of \"{}\"", name(from)),
            RedoEntry::NewFolder { path } => format!("Redo new folder \"{}\"", name(path)),
        }
    }
}

#[derive(Default)]
pub struct UndoStack {
    undo: Vec<UndoEntry>,
    redo: Vec<RedoEntry>,
}

impl UndoStack {
    /// Record something that can be undone. A new action by the user
    /// (`keep_redo` false) makes the redo history meaningless, so it is dropped.
    pub fn push(&mut self, e: UndoEntry, keep_redo: bool) {
        if !keep_redo {
            self.redo.clear();
        }
        self.undo.push(e);
        if self.undo.len() > MAX_ENTRIES {
            self.undo.remove(0);
        }
    }

    pub fn pop(&mut self) -> Option<UndoEntry> {
        self.undo.pop()
    }

    pub fn peek(&self) -> Option<&UndoEntry> {
        self.undo.last()
    }

    pub fn peek_mut(&mut self) -> Option<&mut UndoEntry> {
        self.undo.last_mut()
    }

    pub fn push_redo(&mut self, e: RedoEntry) {
        self.redo.push(e);
        if self.redo.len() > MAX_ENTRIES {
            self.redo.remove(0);
        }
    }

    pub fn pop_redo(&mut self) -> Option<RedoEntry> {
        self.redo.pop()
    }

    pub fn peek_redo(&self) -> Option<&RedoEntry> {
        self.redo.last()
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_action_clears_redo() {
        let mut s = UndoStack::default();
        s.push_redo(RedoEntry::Delete { paths: vec![] });
        s.push(UndoEntry::NewFolder { path: "a".into() }, true);
        assert!(s.peek_redo().is_some());
        s.push(UndoEntry::NewFolder { path: "b".into() }, false);
        assert!(s.peek_redo().is_none());
        assert!(matches!(s.pop(), Some(UndoEntry::NewFolder { path }) if path == PathBuf::from("b")));
    }
}
