//! Core of Explorer Lite. Nothing in this crate depends on the UI toolkit,
//! so a different front end (for example native Win32) can reuse it as is.

pub mod address;
pub mod cli;
pub mod clipboard;
pub mod default_fm;
pub mod entry;
pub mod icons;
pub mod ops;
pub mod places;
pub mod preview;
pub mod props;
pub mod reset;
pub mod search;
pub mod settings;
pub mod shell;
pub mod shellmenu;
pub mod single;
pub mod thumbs;
mod transfer;

use std::path::Path;

/// Windows paths compare case-insensitively.
pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// A normalized, lowercase key for comparing and de-duplicating paths.
pub fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    // Keep "c:\" as is, but drop trailing separators elsewhere.
    if s.len() > 3 {
        s.trim_end_matches('\\').to_string()
    } else {
        s
    }
}

/// True when `child` is `parent` or lies inside it.
pub fn is_within(child: &Path, parent: &Path) -> bool {
    let c = path_key(child);
    let p = path_key(parent);
    if c == p {
        return true;
    }
    let p = if p.ends_with('\\') { p } else { format!("{p}\\") };
    c.starts_with(&p)
}

/// UNC paths (\\server\share\...) live on network shares.
pub fn is_network_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.starts_with("\\\\") && !s.starts_with("\\\\?\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within() {
        assert!(is_within(Path::new(r"C:\a\b"), Path::new(r"c:\A")));
        assert!(is_within(Path::new(r"C:\a"), Path::new(r"C:\a\")));
        assert!(!is_within(Path::new(r"C:\ab"), Path::new(r"C:\a")));
        assert!(is_within(Path::new(r"C:\x"), Path::new(r"C:\")));
    }
}
