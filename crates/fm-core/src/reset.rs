//! Undo everything Explorer Lite has changed outside its own window, so
//! Windows behaves as before: Windows Explorer opens folders again, and
//! (optionally) the app's own settings go back to their defaults.
//!
//! Any new feature that changes something in Windows must add its undo here.

use crate::default_fm;
use std::fs;
use std::path::PathBuf;

/// What a reset did, in plain words, for showing to the user.
#[derive(Debug, Default)]
pub struct Report {
    pub done: Vec<String>,
    pub errors: Vec<String>,
}

/// Put Windows back to its defaults. `app_settings`: also delete Explorer
/// Lite's own settings (pinned folders, recent items, view options).
pub fn reset_to_windows_defaults(app_settings: bool) -> Report {
    reset(default_fm::CLASSES, app_settings, &settings_folders())
}

fn settings_folders() -> Vec<PathBuf> {
    let Some(config) = dirs::config_dir() else { return Vec::new() };
    vec![config.join("ExplorerLite"), config.join("ExplorerLite-debug")]
}

fn reset(classes: &str, app_settings: bool, folders: &[PathBuf]) -> Report {
    let mut r = Report::default();

    // 1. Folders, drives and Win+E open in Windows Explorer again.
    if default_fm::has_entries_in(classes) {
        match default_fm::unregister_in(classes) {
            Ok(()) => {
                default_fm::notify_shell();
                r.done.push("Windows Explorer opens folders, drives and Win+E again".into());
            }
            Err(e) => r.errors.push(format!("Could not remove the default file manager entries: {e}")),
        }
    }

    // 2. The app's own settings.
    if app_settings {
        let mut removed = false;
        for folder in folders {
            let file = folder.join("settings.json");
            if file.exists() {
                match fs::remove_file(&file) {
                    Ok(()) => removed = true,
                    Err(e) => r.errors.push(format!("{}: {e}", file.display())),
                }
            }
            let _ = fs::remove_file(folder.join("settings.json.tmp"));
            let _ = fs::remove_dir(folder); // only if now empty
        }
        if removed {
            r.done.push("Explorer Lite's settings (pinned folders, recent items, view options) are back to their defaults".into());
        }
    }

    // 3. Leftovers in the temp folder.
    let _ = fs::remove_file(std::env::temp_dir().join("explorer-lite-handoff.txt"));

    if r.done.is_empty() && r.errors.is_empty() {
        r.done.push("Nothing to undo: Explorer Lite had not changed anything in Windows".into());
    }
    r
}

/// Turn a report into lines of text.
impl Report {
    pub fn summary(&self) -> String {
        let mut lines: Vec<String> = self.done.iter().map(|d| format!("✓ {d}")).collect();
        lines.extend(self.errors.iter().map(|e| format!("✗ {e}")));
        lines.join("\n")
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn reset_undoes_registration_and_settings() {
        // A scratch registry key and scratch settings folders: nothing real is touched.
        let base = format!(r"Software\ExplorerLiteResetTest-{}", std::process::id());
        let tmp = std::env::temp_dir().join(format!("fmcore-reset-{}", std::process::id()));
        let (a, b) = (tmp.join("ExplorerLite"), tmp.join("ExplorerLite-debug"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("settings.json"), "{}").unwrap();
        fs::write(b.join("settings.json"), "{}").unwrap();

        default_fm::register_in(&base, Path::new(r"C:\x\explorer-lite.exe")).unwrap();
        assert!(default_fm::has_entries_in(&base));

        // Settings kept when not asked to reset them.
        let r = reset(&base, false, &[a.clone(), b.clone()]);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(!default_fm::has_entries_in(&base));
        assert!(a.join("settings.json").exists());

        let r = reset(&base, true, &[a.clone(), b.clone()]);
        assert!(r.errors.is_empty());
        assert!(!a.exists() && !b.exists(), "settings files and their empty folders removed");

        // Running it again is harmless.
        let r = reset(&base, true, &[a, b]);
        assert!(r.errors.is_empty());
        assert!(r.done[0].starts_with("Nothing to undo"));

        default_fm::delete_scratch(&base);
        fs::remove_dir_all(&tmp).ok();
    }
}
