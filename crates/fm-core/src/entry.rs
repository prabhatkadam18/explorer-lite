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
            // Case-insensitive, without making lowercase copies (this runs very often).
            SortKey::Type => match (a.extension(), b.extension()) {
                (Some(x), Some(y)) => x.bytes().map(|c| c.to_ascii_lowercase()).cmp(y.bytes().map(|c| c.to_ascii_lowercase())),
                (x, y) => x.is_some().cmp(&y.is_some()),
            },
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
///
/// Works on the UTF-8 bytes, which order the same way as the characters, and
/// copies nothing: sorting a big folder makes hundreds of thousands of calls.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (x, y) = (a[i], b[j]);
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (si, sj) = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let trim = |s: &[u8]| -> usize { s.iter().take_while(|&&c| c == b'0').count() };
            let (na, nb) = (&a[si..i], &b[sj..j]);
            let (na, nb) = (&na[trim(na)..], &nb[trim(nb)..]);
            // More digits is a bigger number; the same count compares digit by digit.
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            if x != y {
                return x.cmp(&y);
            }
            i += 1;
            j += 1;
        }
    }
    // The shorter one (nothing left) comes first.
    (i < a.len()).cmp(&(j < b.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sorting speed on a big folder (run with --release --ignored --nocapture).
    #[test]
    #[ignore]
    fn sort_speed() {
        let exts = ["txt", "PDF", "docx", "jpg", "Png", "mp4", "zip", "exe", "rs", "md", "json", "xlsx"];
        let make = || -> Vec<Entry> {
            // A fixed shuffle: real listings are not in a convenient order.
            (0..20_300usize)
                .map(|i| (i * 7_919) % 20_300)
                .map(|i| {
                    let is_dir = i < 300;
                    let name = if is_dir { format!("Folder {i}") } else { format!("file {i}.{}", exts[i % 12]) };
                    Entry {
                        name_lc: name.to_lowercase(),
                        path: PathBuf::from(format!(r"C:\x\{name}")),
                        name,
                        is_dir,
                        is_drive: false,
                        size: (i * 7919 % 100_000) as u64,
                        modified: Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs((i * 104_729 % 1_000_000) as u64)),
                        hidden: false,
                        system: false,
                    }
                })
                .collect()
        };
        for key in [SortKey::Name, SortKey::Modified, SortKey::Type, SortKey::Size] {
            let mut v = make();
            let t = std::time::Instant::now();
            sort_entries(&mut v, key, true);
            println!("sort by {key:?}: {:?}", t.elapsed());
        }
    }

    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("a", "b"), Ordering::Less);
        assert_eq!(natural_cmp("x01", "x1"), Ordering::Equal);
        assert_eq!(natural_cmp("file 9.txt", "file 10.txt"), Ordering::Less);
        assert_eq!(natural_cmp("a", "ab"), Ordering::Less);
        assert_eq!(natural_cmp("ab", "a"), Ordering::Greater);
        assert_eq!(natural_cmp("photo 2", "photo 2 copy"), Ordering::Less);
        assert_eq!(natural_cmp("v1.10", "v1.9"), Ordering::Greater);
        assert_eq!(natural_cmp("ä", "z"), Ordering::Greater, "same order as comparing characters");
        assert_eq!(natural_cmp("", ""), Ordering::Equal);
    }
}
