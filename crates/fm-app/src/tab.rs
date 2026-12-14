//! One browser tab: where it is, its history, its listing and selection.

use fm_core::entry::{self, sort_entries, Entry, SortKey};
use fm_core::places;
use fm_core::search::{self, Search, SearchEvent};
use fm_core::settings::Settings;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::thread;

/// A folder's items as read on a worker thread, and the order they were sorted in.
type Listing = (io::Result<Vec<Entry>>, Option<(SortKey, bool)>);

#[derive(Clone, Debug, PartialEq)]
pub enum Location {
    Home,
    ThisPc,
    Recent,
    Dir(PathBuf),
    Search { root: PathBuf, query: String },
}

impl Location {
    pub fn title(&self) -> String {
        match self {
            Location::Home => "Home".into(),
            Location::ThisPc => "This PC".into(),
            Location::Recent => "Recent".into(),
            Location::Dir(p) => entry::display_name(p),
            Location::Search { query, .. } => format!("Search: {query}"),
        }
    }

    pub fn address(&self) -> String {
        match self {
            Location::Dir(p) => p.display().to_string(),
            Location::Search { root, .. } => root.display().to_string(),
            other => other.title(),
        }
    }

    /// The real folder behind this location, if any (paste target, search root).
    pub fn dir(&self) -> Option<&Path> {
        match self {
            Location::Dir(p) => Some(p),
            _ => None,
        }
    }
}

/// A closed tab, kept so it can be reopened (Ctrl+Shift+T).
#[derive(Clone, Debug)]
pub struct ClosedTab {
    pub loc: Location,
    back: Vec<Location>,
    fwd: Vec<Location>,
}

pub struct Tab {
    pub loc: Location,
    back: Vec<Location>,
    fwd: Vec<Location>,
    pub entries: Vec<Entry>,
    /// A listing being read, and the order it is sorted in (sorted on the
    /// reading thread, so big folders never hold up the window).
    loading: Option<Receiver<Listing>>,
    search: Option<Search>,
    pub search_note: Option<String>,
    pub error: Option<String>,
    pub address: String,
    pub filter: String,
    pub selected: HashSet<PathBuf>,
    pub anchor: Option<usize>,
    /// (item, edit buffer, needs focus)
    pub renaming: Option<(PathBuf, String, bool)>,
    pub sort: SortKey,
    pub ascending: bool,
    /// Select this path once the next listing arrives (e.g. a new folder).
    pub select_after_load: Option<PathBuf>,
    pub rename_after_load: bool,
    pub scroll_to: Option<PathBuf>,
    pub scroll_offset: f32,
    pub view_height: f32,
    /// Items per row in the current view (1 in details; more in the grid).
    pub per_row: usize,
}

impl Tab {
    pub fn new(loc: Location, settings: &Settings) -> Tab {
        let mut t = Tab {
            address: loc.address(),
            loc,
            back: Vec::new(),
            fwd: Vec::new(),
            entries: Vec::new(),
            loading: None,
            search: None,
            search_note: None,
            error: None,
            filter: String::new(),
            selected: HashSet::new(),
            anchor: None,
            renaming: None,
            sort: SortKey::Name,
            ascending: true,
            select_after_load: None,
            rename_after_load: false,
            scroll_to: None,
            scroll_offset: 0.0,
            view_height: 0.0,
            per_row: 1,
        };
        t.load(settings, false);
        t
    }

    /// What is needed to bring this tab back after it is closed.
    pub fn snapshot(&self) -> ClosedTab {
        ClosedTab { loc: self.loc.clone(), back: self.back.clone(), fwd: self.fwd.clone() }
    }

    /// Reopen a closed tab where it was, with its back and forward history.
    pub fn reopen(closed: ClosedTab, settings: &Settings) -> Tab {
        let mut t = Tab::new(closed.loc, settings);
        t.back = closed.back;
        t.fwd = closed.fwd;
        t
    }

    pub fn is_busy(&self) -> bool {
        self.loading.is_some() || self.search.is_some()
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.fwd.is_empty()
    }

    pub fn navigate(&mut self, loc: Location, settings: &Settings) {
        if loc == self.loc {
            self.load(settings, false);
            return;
        }
        let old = std::mem::replace(&mut self.loc, loc);
        self.back.push(old);
        self.fwd.clear();
        self.reset_view();
        self.load(settings, false);
    }

    pub fn go_back(&mut self, settings: &Settings) {
        if let Some(loc) = self.back.pop() {
            let old = std::mem::replace(&mut self.loc, loc);
            self.fwd.push(old);
            self.reset_view();
            self.load(settings, false);
        }
    }

    pub fn go_forward(&mut self, settings: &Settings) {
        if let Some(loc) = self.fwd.pop() {
            let old = std::mem::replace(&mut self.loc, loc);
            self.back.push(old);
            self.reset_view();
            self.load(settings, false);
        }
    }

    pub fn go_up(&mut self, settings: &Settings) {
        let target = match &self.loc {
            Location::Dir(p) => match p.parent() {
                Some(parent) => Location::Dir(parent.to_path_buf()),
                None => Location::ThisPc,
            },
            Location::Search { root, .. } => Location::Dir(root.clone()),
            Location::Home | Location::Recent | Location::ThisPc => Location::Home,
        };
        if target != self.loc {
            let came_from = self.loc.dir().map(Path::to_path_buf);
            self.navigate(target, settings);
            // Highlight the folder we came out of, like Explorer.
            self.select_after_load = came_from;
        }
    }

    fn reset_view(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.renaming = None;
        self.filter.clear();
        self.scroll_offset = 0.0;
        self.scroll_to = None;
    }

    /// (Re)load the listing in the background. `keep_selection` is for refreshes.
    pub fn load(&mut self, settings: &Settings, keep_selection: bool) {
        self.address = self.loc.address();
        self.error = None;
        self.search = None;
        self.search_note = None;
        if !keep_selection {
            self.selected.clear();
            self.anchor = None;
        }

        if let Location::Search { root, query } = &self.loc {
            self.entries.clear();
            self.search = Some(search::start(root.clone(), query, settings.show_hidden));
            self.search_note = Some("Searching…".into());
            return;
        }

        let (tx, rx) = channel();
        let loc = self.loc.clone();
        let pinned = settings.pinned.clone();
        let recents = settings.recents.clone();
        // Home and Recent keep their own order.
        let order = matches!(self.loc, Location::Dir(_) | Location::ThisPc).then_some((self.sort, self.ascending));
        thread::spawn(move || {
            let mut result = match loc {
                Location::Dir(p) => entry::list_dir(&p),
                Location::ThisPc => Ok(places::drives()),
                Location::Recent => Ok(recents.iter().filter_map(|p| Entry::from_path(p).ok()).collect()),
                Location::Home => {
                    let mut v: Vec<Entry> = pinned.iter().filter_map(|p| Entry::from_path(p).ok()).collect();
                    for (_, p) in places::known_folders() {
                        if !v.iter().any(|e| fm_core::same_path(&e.path, &p)) {
                            if let Ok(e) = Entry::from_path(&p) {
                                v.push(e);
                            }
                        }
                    }
                    Ok(v)
                }
                Location::Search { .. } => unreachable!(),
            };
            if let (Ok(entries), Some((key, ascending))) = (&mut result, order) {
                sort_entries(entries, key, ascending);
            }
            let _ = tx.send((result, order));
        });
        self.loading = Some(rx);
    }

    /// Pick up background results. Returns true if anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok((Ok(mut entries), order)) => {
                    // The sort order changed while it was being read: sort again here.
                    if order.is_some() && order != Some((self.sort, self.ascending)) {
                        sort_entries(&mut entries, self.sort, self.ascending);
                    }
                    if !self.selected.is_empty() {
                        let live: HashSet<&Path> = entries.iter().map(|e| e.path.as_path()).collect();
                        self.selected.retain(|p| live.contains(p.as_path()));
                    }
                    let old = std::mem::replace(&mut self.entries, entries);
                    // Freeing a big listing takes a few milliseconds: not on the window's thread.
                    if old.len() > 2_000 {
                        thread::spawn(move || drop(old));
                    }
                    self.loading = None;
                    if let Some(p) = self.select_after_load.take() {
                        if let Some(i) = self.entries.iter().position(|e| fm_core::same_path(&e.path, &p)) {
                            self.selected.clear();
                            self.selected.insert(self.entries[i].path.clone());
                            self.anchor = None;
                            self.scroll_to = Some(self.entries[i].path.clone());
                            if self.rename_after_load {
                                let name = self.entries[i].name.clone();
                                self.renaming = Some((self.entries[i].path.clone(), name, true));
                            }
                        }
                        self.rename_after_load = false;
                    }
                    changed = true;
                }
                Ok((Err(e), _)) => {
                    self.error = Some(e.to_string());
                    self.entries.clear();
                    self.loading = None;
                    changed = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.loading = None,
            }
        }
        if let Some(s) = &self.search {
            let mut done = None;
            loop {
                match s.rx.try_recv() {
                    Ok(SearchEvent::Found(mut batch)) => {
                        self.entries.append(&mut batch);
                        changed = true;
                    }
                    Ok(SearchEvent::Done { scanned, truncated }) => {
                        done = Some((scanned, truncated));
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        done = Some((0, false));
                        break;
                    }
                }
            }
            if let Some((scanned, truncated)) = done {
                self.search = None;
                sort_entries(&mut self.entries, self.sort, self.ascending);
                self.search_note = Some(if truncated {
                    format!("Stopped at {} results ({} items scanned)", search::MAX_RESULTS, scanned)
                } else {
                    format!("{} results ({} items scanned)", self.entries.len(), scanned)
                });
                changed = true;
            } else if self.search.is_some() {
                self.search_note = Some(format!("Searching… {} found", self.entries.len()));
            }
        }
        changed
    }

    pub fn set_sort(&mut self, key: SortKey) {
        if self.sort == key {
            self.ascending = !self.ascending;
        } else {
            self.sort = key;
            self.ascending = true;
        }
        sort_entries(&mut self.entries, self.sort, self.ascending);
        self.anchor = None;
    }

    /// Sort by `key` in the given direction (from the View menu).
    pub fn sort_exact(&mut self, key: SortKey, ascending: bool) {
        self.sort = key;
        self.ascending = ascending;
        sort_entries(&mut self.entries, self.sort, self.ascending);
        self.anchor = None;
    }

    /// Indices into `entries` that are shown, after the hidden toggle and filter.
    pub fn visible(&self, show_hidden: bool) -> Vec<usize> {
        let filter = self.filter.trim().to_lowercase();
        let use_filter = !filter.is_empty() && !matches!(self.loc, Location::Search { .. });
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| show_hidden || !e.hidden || e.is_drive)
            .filter(|(_, e)| !use_filter || search::matches(&e.name_lc, &filter))
            .map(|(i, _)| i)
            .collect()
    }

    /// Drop from the selection whatever the filter or the hidden toggle no
    /// longer shows, so no command acts on items that are out of sight.
    pub fn keep_selection_visible(&mut self, show_hidden: bool) {
        self.anchor = None;
        if self.selected.is_empty() {
            return;
        }
        let shown: HashSet<PathBuf> = self
            .visible(show_hidden)
            .into_iter()
            .map(|i| &self.entries[i].path)
            .filter(|p| self.selected.contains(*p))
            .cloned()
            .collect();
        self.selected = shown;
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        // Keep listing order, not hash order.
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopened_tab_keeps_its_history() {
        let settings = Settings::default();
        let dir = std::env::temp_dir();
        let mut t = Tab::new(Location::Home, &settings);
        t.navigate(Location::Dir(dir.clone()), &settings);
        t.navigate(Location::ThisPc, &settings);
        t.go_back(&settings);
        let closed = t.snapshot();
        let r = Tab::reopen(closed, &settings);
        assert_eq!(r.loc, Location::Dir(dir));
        assert!(r.can_back() && r.can_forward());
    }
}
