use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

/// One row in a folder listing.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    /// Lowercase name, cached for filtering and sorting.
    pub name_lc: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_drive: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub system: bool,
}

impl Entry {
    pub fn new(path: PathBuf, name: String, md: &fs::Metadata) -> Entry {
        let attrs = attributes(md);
        Entry {
            name_lc: name.to_lowercase(),
            name,
            path,
            is_dir: md.is_dir(),
            is_drive: false,
            size: if md.is_dir() { 0 } else { md.len() },
            modified: md.modified().ok(),
            hidden: attrs & FILE_ATTRIBUTE_HIDDEN != 0,
            system: attrs & FILE_ATTRIBUTE_SYSTEM != 0,
        }
    }

    /// Stat a single path (follows links).
    pub fn from_path(path: &Path) -> io::Result<Entry> {
        let md = fs::metadata(path)?;
        Ok(Entry::new(path.to_path_buf(), display_name(path), &md))
    }

    /// File extension without the dot. Folders have none.
    pub fn extension(&self) -> Option<&str> {
        if self.is_dir {
            return None;
        }
        let dot = self.name.rfind('.')?;
        if dot == 0 || dot + 1 == self.name.len() {
            None
        } else {
            Some(&self.name[dot + 1..])
        }
    }

    /// The name as shown, with the extension hidden when asked.
    pub fn display(&self, show_extensions: bool) -> &str {
        if show_extensions || self.is_dir {
            return &self.name;
        }
        match self.extension() {
            Some(ext) => &self.name[..self.name.len() - ext.len() - 1],
            None => &self.name,
        }
    }

    pub fn type_label(&self) -> String {
        if self.is_drive {
            "Drive".into()
        } else if self.is_dir {
            "File folder".into()
        } else {
            match self.extension() {
                Some(ext) => format!("{} File", ext.to_uppercase()),
                None => "File".into(),
            }
        }
    }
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

/// Last path component, or the whole path for roots such as `C:\` or `\\host\share`.
pub fn display_name(path: &Path) -> String {
    match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    }
}

/// List a folder. Entries that cannot be read are skipped, not fatal.
pub fn list_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for de in fs::read_dir(dir)? {
        let Ok(de) = de else { continue };
        let path = de.path();
        let name = de.file_name().to_string_lossy().into_owned();
        // DirEntry::metadata is cheap on Windows (comes from the directory scan),
        // but does not follow links: resolve junctions and symlinks separately.
        let md = match de.metadata() {
            Ok(md) if md.file_type().is_symlink() => fs::metadata(&path).unwrap_or(md),
            Ok(md) => md,
            Err(_) => match fs::metadata(&path) {
                Ok(md) => md,
                Err(_) => continue,
            },
        };
        out.push(Entry::new(path, name, &md));
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Modified,
    Type,
    Size,
}

/// Folders first, then by the chosen column. Ties fall back to name.
pub fn sort_entries(v: &mut [Entry], key: SortKey, ascending: bool) {
    v.sort_by(|a, b| {
        match (a.is_dir, b.is_dir) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let ord = match key {
            SortKey::Name => Ordering::Equal,
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Type => a
                .extension()
                .map(str::to_lowercase)
                .cmp(&b.extension().map(str::to_lowercase)),
            SortKey::Size => a.size.cmp(&b.size),
        }
        .then_with(|| natural_cmp(&a.name_lc, &b.name_lc));
        if ascending {
            ord
        } else {
            ord.reverse()
        }
    });
}

/// Compare so that "file2" sorts before "file10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na: String = std::iter::from_fn(|| ai.next_if(|c| c.is_ascii_digit())).collect();
                let nb: String = std::iter::from_fn(|| bi.next_if(|c| c.is_ascii_digit())).collect();
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                ai.next();
                bi.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("a", "b"), Ordering::Less);
        assert_eq!(natural_cmp("x01", "x1"), Ordering::Equal);
    }
}
