//! Well-known folders and drives.

use crate::entry::Entry;
use std::path::PathBuf;

/// Standard user folders that exist on this machine.
pub fn known_folders() -> Vec<(String, PathBuf)> {
    let home = dirs::home_dir();
    // The user's own folder goes by its name (as in Explorer), not "Home",
    // which is the app's overview page.
    let home_name = home.as_deref().map(crate::entry::display_name).unwrap_or_else(|| "User folder".into());
    let candidates = [
        ("Desktop".to_string(), dirs::desktop_dir()),
        ("Downloads".to_string(), dirs::download_dir()),
        ("Documents".to_string(), dirs::document_dir()),
        ("Pictures".to_string(), dirs::picture_dir()),
        ("Music".to_string(), dirs::audio_dir()),
        ("Videos".to_string(), dirs::video_dir()),
        (home_name, home),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_folder_is_named_by_its_own_name_not_home() {
        let known = known_folders();
        assert!(known.iter().all(|(n, _)| n != "Home"), "\"Home\" is the app's overview page: {known:?}");
        if let Some(home) = dirs::home_dir() {
            let name = crate::entry::display_name(&home);
            assert!(known.iter().any(|(n, p)| *n == name && *p == home), "{known:?}");
        }
    }
}
