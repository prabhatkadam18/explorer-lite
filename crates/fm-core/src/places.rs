//! Well-known folders and drives.

use crate::entry::Entry;
use std::path::PathBuf;

/// Standard user folders that exist on this machine.
pub fn known_folders() -> Vec<(&'static str, PathBuf)> {
    let candidates = [
        ("Desktop", dirs::desktop_dir()),
        ("Downloads", dirs::download_dir()),
        ("Documents", dirs::document_dir()),
        ("Pictures", dirs::picture_dir()),
        ("Music", dirs::audio_dir()),
        ("Videos", dirs::video_dir()),
        ("Home", dirs::home_dir()),
    ];
    candidates
        .into_iter()
        .filter_map(|(n, p)| p.filter(|p| p.is_dir()).map(|p| (n, p)))
        .collect()
}

/// Drive roots A:..Z: that respond. Can be slow for disconnected network
/// drives, so call it off the UI thread.
pub fn drives() -> Vec<Entry> {
    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let root = PathBuf::from(format!("{}:\\", letter as char));
        if let Ok(md) = std::fs::metadata(&root) {
            let mut e = Entry::new(root, format!("{}:", letter as char), &md);
            e.is_drive = true;
            e.is_dir = true;
            e.hidden = false;
            e.system = false;
            out.push(e);
        }
    }
    out
}
