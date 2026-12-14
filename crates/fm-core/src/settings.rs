//! User settings, pinned folders and recents, saved as JSON under %APPDATA%.

use crate::same_path;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub show_extensions: bool,
    pub show_hidden: bool,
    pub show_recents: bool,
    pub dark_mode: bool,
    pub pinned: Vec<PathBuf>,
    pub recents: Vec<PathBuf>,
    pub recent_limit: usize,
    pub view: ViewMode,
    /// Picture size in the grid view, in points (48 to 256).
    pub grid_size: f32,
    pub preview_pane: bool,
    /// Preview pane width, in points.
    pub preview_width: f32,
    /// The sidebar (Home, pinned folders, drives) is shown.
    pub show_sidebar: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    Details,
    Grid,
}

pub const GRID_MIN: f32 = 48.0;
pub const GRID_MAX: f32 = 256.0;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            show_extensions: true,
            show_hidden: false,
            show_recents: true,
            dark_mode: false,
            pinned: Vec::new(),
            recents: Vec::new(),
            recent_limit: 30,
            view: ViewMode::Details,
            grid_size: 96.0,
            preview_pane: false,
            preview_width: 300.0,
            show_sidebar: true,
        }
    }
}

/// A settings file used instead of the real one (tests).
static TEST_FILE: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// Make settings load from and save to `path` instead of the user's own
/// settings file. For tests: they must never change the real settings.
#[doc(hidden)]
pub fn use_file_for_tests(path: PathBuf) {
    if let Ok(mut f) = TEST_FILE.write() {
        *f = Some(path);
    }
}

impl Settings {
    pub fn file_path() -> Option<PathBuf> {
        if let Some(p) = TEST_FILE.read().ok().and_then(|f| f.clone()) {
            return Some(p);
        }
        // Debug builds keep their own settings, so trying things out never
        // changes the settings of the installed app.
        let folder = if cfg!(debug_assertions) { "ExplorerLite-debug" } else { "ExplorerLite" };
        dirs::config_dir().map(|d| d.join(folder).join("settings.json"))
    }

    /// Load settings; missing or unreadable files give the defaults.
    pub fn load() -> Settings {
        Self::file_path()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Write atomically: to a temp file first, then rename over the old one.
    pub fn save(&self) -> io::Result<()> {
        let Some(path) = Self::file_path() else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no config folder"));
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(&tmp, json)?;
        fs::rename(&tmp, &path)
    }

    pub fn is_pinned(&self, p: &Path) -> bool {
        self.pinned.iter().any(|x| same_path(x, p))
    }

    pub fn pin(&mut self, p: &Path) {
        if !self.is_pinned(p) {
            self.pinned.push(p.to_path_buf());
        }
    }

    pub fn unpin(&mut self, p: &Path) {
        self.pinned.retain(|x| !same_path(x, p));
    }

    /// Move a pinned item up (-1) or down (+1).
    pub fn move_pin(&mut self, p: &Path, delta: isize) {
        let Some(i) = self.pinned.iter().position(|x| same_path(x, p)) else { return };
        let j = i as isize + delta;
        if j >= 0 && (j as usize) < self.pinned.len() {
            self.pinned.swap(i, j as usize);
        }
    }

    /// Record a file or folder opened in this app; newest first, no duplicates.
    pub fn add_recent(&mut self, p: &Path) {
        self.recents.retain(|x| !same_path(x, p));
        self.recents.insert(0, p.to_path_buf());
        self.recents.truncate(self.recent_limit.max(1));
    }

    pub fn remove_recent(&mut self, p: &Path) {
        self.recents.retain(|x| !same_path(x, p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_settings_files_still_load() {
        // A file written before views existed: the new fields get their defaults.
        let s: Settings = serde_json::from_str(r#"{"show_hidden": true}"#).unwrap();
        assert!(s.show_hidden);
        assert_eq!(s.view, ViewMode::Details);
        assert_eq!(s.grid_size, 96.0);
        let s: Settings = serde_json::from_str(r#"{"view": "grid"}"#).unwrap();
        assert_eq!(s.view, ViewMode::Grid);
    }

    #[test]
    fn pins_and_recents() {
        let mut s = Settings::default();
        s.pin(Path::new(r"C:\A"));
        s.pin(Path::new(r"c:\a"));
        s.pin(Path::new(r"C:\B"));
        assert_eq!(s.pinned.len(), 2);
        s.move_pin(Path::new(r"C:\B"), -1);
        assert_eq!(s.pinned[0], PathBuf::from(r"C:\B"));
        s.unpin(Path::new(r"c:\b"));
        assert_eq!(s.pinned, vec![PathBuf::from(r"C:\A")]);

        s.recent_limit = 2;
        s.add_recent(Path::new("1"));
        s.add_recent(Path::new("2"));
        s.add_recent(Path::new("1"));
        s.add_recent(Path::new("3"));
        assert_eq!(s.recents, vec![PathBuf::from("3"), PathBuf::from("1")]);
    }
}
