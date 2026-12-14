//! The egui front end. All file-system work goes through `fm_core`.

use crate::icons::{self, IconCache};
use crate::item_menu::{self, Glyph, ItemMenu, Ours, Pick, Quick};
use crate::address_bar::{AddrOut, AddressBar};
use crate::drag::{self, Drag};
use crate::props_view::{PropsOut, PropsView};
use crate::style;
use crate::thumbs::ThumbCache;
use fm_core::preview::{self, PreviewData};
use fm_core::entry::Entry as FsEntry;
use fm_core::settings::{ViewMode, GRID_MAX, GRID_MIN};
use crate::undo::{now_unix, RedoEntry, UndoEntry, UndoStack};
use crate::widgets::{self, BarIcon, NavIcon};
use crate::tab::{ClosedTab, Location, Tab};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Key, Modifiers, Rect, Response, Sense, TextEdit, Ui,
};
use fm_core::address::{self, Target};
use fm_core::entry::{Entry, SortKey};
use fm_core::ops::{self, Job, JobEvent};
use fm_core::settings::Settings;
use fm_core::{places, shell};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const ROW_H: f32 = 26.0;

/// What this app last put on the clipboard, to dim cut items.
struct Clip {
    paths: Vec<PathBuf>,
    cut: bool,
    /// Clipboard sequence number after we wrote it; None if only held in the app
    /// (writing to the Windows clipboard failed).
    seq: Option<u32>,
}

struct RunningJob {
    job: Job,
    done: usize,
    total: usize,
    current: String,
    /// Which undo entry finishing this job adds.
    record: Record,
    origin: Origin,
    /// Shown instead of the generic "Copying"/"Deleting" (undo and redo jobs).
    label: Option<String>,
    /// What the task is, for the tasks panel: "Copying 50 items to Documents".
    title: String,
    /// Counting before the copy starts: (files, bytes) found so far.
    scanning: Option<(u64, u64)>,
    /// (done, total) in bytes and in files, for copies and moves.
    bytes: (u64, u64),
    files: (u64, u64),
    /// Recent (time, bytes done) readings, for the speed.
    samples: std::collections::VecDeque<(f64, u64)>,
    /// A name clash the job is waiting on an answer for.
    conflict: Option<ops::Conflict>,
    /// "Do this for all remaining conflicts" ticked.
    apply_all: bool,
    started: Option<f64>,
    finished: Option<Finished>,
}

struct Finished {
    errors: Vec<String>,
    cancelled: bool,
    /// egui time when it ended, to clear successful tasks after a moment.
    at: f64,
}

/// What an open Windows menu was shown for, to act on its answer.
enum MenuCtx {
    Folder { dir: PathBuf },
    Items { p: PathBuf, paths: Vec<PathBuf>, single_dir: bool, virtual_loc: bool },
}

enum PreviewState {
    Loading(Receiver<PreviewData>),
    Ready(PreviewData),
}

/// How items are placed in the list: one per row (details) or tiles (grid).
struct ItemLayout {
    grid: bool,
    per_row: usize,
    item_w: f32,
    row_h: f32,
    pad_x: f32,
    /// Picture size in a tile.
    side: f32,
}

/// Drag-box selection in the file list.
struct Marquee {
    /// Start, relative to the list's left edge.
    start_x: f32,
    /// Start height in list content (scroll-independent).
    start_y: f32,
    /// Selection to keep (Ctrl held when the box was started).
    base: std::collections::HashSet<PathBuf>,
}

/// Rows (first, last) touched by a selection box between two heights in list
/// content, for a list of `n` rows. None when the box is entirely outside the rows.
fn rows_in_box(y0: f32, y1: f32, n: usize, row_h: f32) -> Option<(usize, usize)> {
    let (top, bottom) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
    if n == 0 || bottom < 0.0 {
        return None;
    }
    let first = (top.max(0.0) / row_h).floor() as usize;
    if first >= n {
        return None; // started and ended below the last row
    }
    let last = ((bottom / row_h).floor() as usize).min(n - 1);
    Some((first, last))
}

/// Items (visible indexes) a selection box between two points in list content touches.
fn items_in_box(lay: &ItemLayout, a: egui::Pos2, b: egui::Pos2, n: usize) -> Vec<usize> {
    let rows = n.div_ceil(lay.per_row);
    let Some((r0, r1)) = rows_in_box(a.y, b.y, rows, lay.row_h) else { return Vec::new() };
    if !lay.grid {
        return (r0..=r1).collect();
    }
    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
    let col = |x: f32| ((x - lay.pad_x) / lay.item_w).floor();
    if col(x0) >= lay.per_row as f32 || col(x1) < 0.0 {
        return Vec::new(); // entirely beside the tiles
    }
    let c0 = col(x0).max(0.0) as usize;
    let c1 = (col(x1).max(0.0) as usize).min(lay.per_row - 1);
    (r0..=r1)
        .flat_map(|r| (c0..=c1).map(move |c| r * lay.per_row + c))
        .filter(|&vi| vi < n)
        .collect()
}

/// "45% · 1.2 GB of 2.6 GB · 85 MB/s · about 20 s left · 120 of 900 files"
fn task_detail(rj: &RunningJob) -> String {
    if let Some((files, bytes)) = rj.scanning {
        return format!("Counting… {} files, {}", files, human_size(bytes));
    }
    let mut parts = Vec::new();
    if let Some(f) = rj.fraction() {
        parts.push(format!("{}%", (f * 100.0).floor() as u32));
    }
    let (done, total) = rj.bytes;
    if total > 0 {
        parts.push(format!("{} of {}", human_size(done), human_size(total)));
    }
    if rj.job.is_paused() {
        parts.push("paused".into());
    } else if let Some(speed) = rj.speed() {
        parts.push(format!("{}/s", human_size(speed as u64)));
        if total > done {
            parts.push(time_left((total - done) as f64 / speed));
        }
    }
    let (fd, ft) = rj.files;
    if ft > 0 {
        parts.push(format!("{} of {} file{}", fd.min(ft), ft, if ft == 1 { "" } else { "s" }));
    } else if rj.total > 1 {
        parts.push(format!("{} of {} items", (rj.done + 1).min(rj.total), rj.total));
    }
    parts.join("  ·  ")
}

fn time_left(secs: f64) -> String {
    let s = secs.ceil().max(1.0) as u64;
    match s {
        0..=59 => format!("{s} s left"),
        60..=3599 => format!("about {} min left", s.div_ceil(60)),
        _ => format!("about {} h {} min left", s / 3600, (s % 3600) / 60),
    }
}

/// The question shown inside a task when a name is taken. Returns the answer once given.
fn conflict_prompt(ui: &mut Ui, c: &ops::Conflict, apply_all: &mut bool) -> Option<ops::Resolution> {
    use ops::Resolution;
    let mut answer = None;
    let name = fm_core::entry::display_name(&c.dest);
    let place = c.dest.parent().map(fm_core::entry::display_name).unwrap_or_default();
    let warn = ui.visuals().warn_fg_color;
    egui::Frame::new()
        .fill(warn.gamma_multiply(0.12))
        .stroke(egui::Stroke::new(1.0, warn.gamma_multiply(0.6)))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let what = if c.is_dir { format!("The folder \u{201c}{name}\u{201d}") } else { format!("\u{201c}{name}\u{201d}") };
            ui.label(egui::RichText::new(format!("{what} already exists in {place}.")).strong());
            if !c.is_dir {
                let when = |t: Option<std::time::SystemTime>| {
                    t.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%m/%d/%Y %I:%M %p").to_string()).unwrap_or_default()
                };
                let newer = match (c.src_modified, c.dest_modified) {
                    (Some(s), Some(d)) if s > d => (" (newer)", ""),
                    (Some(s), Some(d)) if d > s => ("", " (newer)"),
                    _ => ("", ""),
                };
                egui::Grid::new(("conflict", &c.dest)).num_columns(2).spacing(vec2(12.0, 2.0)).show(ui, |ui| {
                    ui.weak("Existing");
                    ui.label(format!("{} · {}{}", human_size(c.dest_size), when(c.dest_modified), newer.1));
                    ui.end_row();
                    ui.weak("Incoming");
                    ui.label(format!("{} · {}{}", human_size(c.src_size), when(c.src_modified), newer.0));
                    ui.end_row();
                });
            }
            ui.horizontal(|ui| {
                let (replace, tip) = if c.is_dir {
                    ("Merge", "Copy into the existing folder; you are asked about any files in it with the same name")
                } else {
                    ("Replace", "The existing file goes to the Recycle Bin (if the drive has one)")
                };
                if ui.button(replace).on_hover_text(tip).clicked() {
                    answer = Some(Resolution::Replace);
                }
                if ui.button("Skip").clicked() {
                    answer = Some(Resolution::Skip);
                }
                if ui.button("Keep both").on_hover_text("Give the incoming one a new name, like \"name (2)\"").clicked() {
                    answer = Some(Resolution::KeepBoth);
                }
                ui.checkbox(apply_all, "Do this for all remaining conflicts");
            });
        });
    answer
}

fn count_items(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

fn transfer_title(mv: bool, n: usize, dest: &Path) -> String {
    format!("{} {} to {}", if mv { "Moving" } else { "Copying" }, count_items(n), fm_core::entry::display_name(dest))
}

#[derive(Clone, Copy, PartialEq)]
enum Record {
    None,
    /// A copy or move started by `start_transfer`.
    Transfer,
    /// A move to exact paths (`start_restore`), recorded as a move.
    Restore,
    /// Deleted at this Unix time.
    Delete(i64),
}

/// Who started a job; decides what happens to the redo history.
enum Origin {
    User,
    Redo,
    Undo(RedoSeed),
}

/// How to build the redo entry once an undo job has finished.
enum RedoSeed {
    Fixed(RedoEntry),
    /// Undo of a move: redo moves each item from where undo put it back to where it was.
    MoveBack,
}

impl RunningJob {
    fn new(job: Job, total: usize, record: Record) -> RunningJob {
        let title = format!("{} {}", job.kind.verb(), count_items(total));
        RunningJob {
            job,
            done: 0,
            total,
            current: String::new(),
            record,
            origin: Origin::User,
            label: None,
            title,
            scanning: None,
            bytes: (0, 0),
            files: (0, 0),
            samples: Default::default(),
            conflict: None,
            apply_all: false,
            started: None,
            finished: None,
        }
    }

    /// Bytes per second over the last few seconds, once there is enough to tell.
    fn speed(&self) -> Option<f64> {
        let (first, last) = (self.samples.front()?, self.samples.back()?);
        let span = last.0 - first.0;
        (span >= 1.0 && last.1 > first.1).then(|| (last.1 - first.1) as f64 / span)
    }

    fn fraction(&self) -> Option<f32> {
        if self.bytes.1 > 0 {
            Some((self.bytes.0 as f64 / self.bytes.1 as f64).min(1.0) as f32)
        } else if self.files.1 > 0 {
            Some((self.files.0 as f64 / self.files.1 as f64).min(1.0) as f32)
        } else if self.total > 1 {
            Some(self.done as f32 / self.total as f32)
        } else {
            None
        }
    }

    fn titled(mut self, title: String) -> RunningJob {
        self.title = title;
        self
    }

    fn with(mut self, origin: Origin, label: String) -> RunningJob {
        self.origin = origin;
        self.title = label.clone();
        self.label = Some(label);
        self
    }
}

/// Everything the UI can ask for. Collected while drawing, applied afterwards.
enum Action {
    Navigate(Location),
    NavigateNewTab(Location),
    Address(String),
    Open(PathBuf, bool),
    Back,
    Forward,
    Up,
    Refresh,
    NewTab,
    CloseTab(usize),
    CloseOtherTabs(usize),
    /// Reopen a closed tab: None = the most recent, Some(k) = that one in the list.
    ReopenTab(Option<usize>),
    SelectTab(usize),
    Copy,
    Cut,
    Paste(Option<PathBuf>),
    AskDelete,
    StartRename,
    CommitRename(PathBuf, String),
    NewFolder,
    Pin(PathBuf),
    Unpin(PathBuf),
    MovePin(PathBuf, isize),
    CopyPath(Vec<PathBuf>),
    CopyText(String),
    Undo,
    Redo,
    PropertiesOfSelection,
    Drop { paths: Vec<PathBuf>, dest: PathBuf, mv: bool },
    RemoveRecent(PathBuf),
    ClearRecents,
    SetSort(SortKey),
    RunSearch,
    SettingsChanged,
    SetDefault(bool),
    AskReset,
    SetView(ViewMode),
    GridSize(f32),
    TogglePreview,
    ToggleSidebar,
    QuickLook,
    /// Show the Windows right-click menu: for this item (and the rest of the
    /// selection), or for the open folder's empty space.
    ShellMenu(Option<PathBuf>),
    SortBy(SortKey, bool),
}

pub struct App {
    settings: Settings,
    tabs: Vec<Tab>,
    active: usize,
    clipboard: Option<Clip>,
    /// Tasks: running ones, and finished ones until they are cleared.
    jobs: Vec<RunningJob>,
    show_tasks: bool,
    marquee: Option<Marquee>,
    /// Floating windows shown last frame. Where one overlaps the tab strip,
    /// clicks belong to it, not to the title bar.
    overlay_rects: Vec<Rect>,
    /// Requests from later launches (single instance).
    ipc_rx: Option<Receiver<String>>,
    /// Registered as the default file manager (cached; the registry is not read every frame).
    is_default: bool,
    thumbs: ThumbCache,
    /// Recently closed tabs, newest last, for Ctrl+Shift+T.
    closed_tabs: Vec<(usize, ClosedTab)>,
    /// Text or folder details for the item shown in the preview pane / quick look.
    preview: Option<(PathBuf, PreviewState)>,
    quick_look: bool,
    /// Settings changed by dragging (pane width): saved when the mouse is released.
    settings_dirty: bool,
    /// Refresh the open folder at these times (after Windows ran a menu command
    /// that may have created or changed files).
    refresh_at: Vec<f64>,
    /// The helper thread that reads Windows' right-click menus and runs their commands.
    menus: fm_core::shellmenu::ShellMenus,
    /// The open right-click menu, and what it was opened for.
    menu: Option<(ItemMenu, MenuCtx)>,
    /// Windows' commands from earlier menus, by kind of item, so a menu opens at once.
    menu_cache: std::collections::HashMap<String, item_menu::Cached>,
    /// A Windows command picked from an earlier list, waiting for the fresh one
    /// (its reading, the pick, and when it was picked).
    pending_run: Option<(u64, item_menu::WinPick, f64)>,
    /// Menus being read ahead of time: their kind and the commands they leave out.
    prefetching: std::collections::HashMap<u64, (String, &'static [&'static str])>,
    /// The folder whose menus were last read ahead of time.
    prefetched_dir: Option<PathBuf>,
    status: String,
    confirm_delete: Option<Vec<PathBuf>>,
    /// The delete dialog is confirming an undo of a copy (on a network share).
    confirm_for_undo: bool,
    /// The reset dialog is open; the bool is "also reset Explorer Lite's settings".
    confirm_reset: Option<bool>,
    drives: Vec<Entry>,
    drives_rx: Option<Receiver<Vec<Entry>>>,
    known: Vec<(String, PathBuf)>,
    focus_address: bool,
    focus_filter: bool,
    last_title: String,
    icons: IconCache,
    /// Our window, as owner for clipboard writes.
    hwnd: isize,
    /// Redraws the window from background threads.
    waker: Waker,
    /// Tabs drawn in the title bar (native caption removed).
    custom_frame: bool,
    /// Windows' blur shows behind the window (Windows 11); else solid colours.
    glass: bool,
    look: style::Look,
    /// The Windows accent colour, read at start.
    accent: Option<[u8; 3]>,
    /// The Settings window is open.
    settings_open: bool,
    /// Cut, copy and paste go through the Windows clipboard. Off in tests,
    /// which must not touch the clipboard of the person running them.
    system_clipboard: bool,
    addr: AddressBar,
    undo: UndoStack,
    props: Option<PropsView>,
    drag: Option<Drag>,
}

/// Redraws the window once it exists. Background work started before the
/// window (to overlap with its creation) wakes the app through this.
#[derive(Clone, Default)]
struct Waker(std::sync::Arc<std::sync::OnceLock<egui::Context>>);

impl Waker {
    fn wake(&self) {
        if let Some(ctx) = self.0.get() {
            ctx.request_repaint();
        }
    }
}

impl App {
    /// Start everything that does not need the window: settings, the first
    /// folder listing, icon and menu helpers. Windows takes a while to create
    /// the window and its graphics; this runs before, so the work overlaps.
    pub fn early(requests: Vec<fm_core::cli::Request>, single_instance: bool) -> App {
        let settings = Settings::load();
        let known = places::known_folders();
        let waker = Waker::default();
        // Later launches send their requests here instead of opening a second window.
        let ipc_rx = single_instance
            .then(|| {
                let (tx, rx) = channel();
                let w = waker.clone();
                fm_core::single::listen(move |msg| {
                    let _ = tx.send(msg);
                    w.wake();
                })
                .then_some(rx)
            })
            .flatten();
        let mut icons = IconCache::new(known.iter().map(|(_, p)| p.as_path()));
        // The first icon Windows hands out is slow (it loads its icon code); get it over with now.
        icons.warm(known.iter().map(|(_, p)| p.as_path()).chain(settings.pinned.iter().map(PathBuf::as_path)));
        let mut app = App {
            hwnd: 0,
            custom_frame: false,
            glass: false,
            look: style::look(true, false, None),
            accent: shell::accent_color(),
            settings_open: false,
            system_clipboard: true,
            waker: waker.clone(),
            addr: AddressBar::default(),
            undo: UndoStack::default(),
            props: None,
            drag: None,
            tabs: Vec::new(),
            ipc_rx,
            is_default: fm_core::default_fm::is_registered(),
            thumbs: ThumbCache::new(),
            closed_tabs: Vec::new(),
            preview: None,
            quick_look: false,
            settings_dirty: false,
            refresh_at: Vec::new(),
            menus: {
                let w = waker.clone();
                fm_core::shellmenu::ShellMenus::new(move || w.wake())
            },
            menu: None,
            menu_cache: Default::default(),
            pending_run: None,
            prefetching: Default::default(),
            prefetched_dir: None,
            settings,
            active: 0,
            clipboard: None,
            jobs: Vec::new(),
            show_tasks: true,
            marquee: None,
            overlay_rects: Vec::new(),
            status: String::new(),
            confirm_delete: None,
            confirm_for_undo: false,
            confirm_reset: None,
            drives: Vec::new(),
            drives_rx: None,
            icons,
            known,
            focus_address: false,
            focus_filter: false,
            last_title: String::new(),
        };
        app.refresh_drives();
        app.open_requests(requests);
        if app.tabs.is_empty() {
            app.tabs.push(Tab::new(Location::Home, &app.settings));
        }
        app.active = app.tabs.len() - 1;
        app
    }

    /// Colours for the current theme, and Windows' blur behind the window to match.
    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = self.settings.dark_mode;
        // With Windows' transparency effects off, Windows draws the blur as a
        // solid colour: use the solid look then, not see-through tints over it.
        let blur = crate::chrome::set_glass(self.hwnd, dark);
        self.glass = blur && shell::transparency_enabled();
        self.look = style::look(dark, self.glass, self.accent);
        style::apply(ctx, dark, &self.look);
    }

    /// The window is ready: style it, take over its title bar, and let the
    /// background work started in `early` wake it.
    pub fn attach(&mut self, cc: &eframe::CreationContext<'_>) {
        style::install_fonts(&cc.egui_ctx);
        self.hwnd = window_handle(cc);
        self.custom_frame = crate::chrome::install(self.hwnd, &cc.egui_ctx);
        self.apply_theme(&cc.egui_ctx);
        let _ = self.waker.0.set(cc.egui_ctx.clone());
        cc.egui_ctx.request_repaint();
    }

    fn refresh_drives(&mut self) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(places::drives());
        });
        self.drives_rx = Some(rx);
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.status = format!("Could not save settings: {e}");
        }
    }

    // ---------------------------------------------------------------- polling

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.drives_rx {
            if let Ok(d) = rx.try_recv() {
                self.drives = d;
                self.drives_rx = None;
            }
        }

        let now = ctx.input(|i| i.time);
        let mut finished = Vec::new();
        let mut attention = false;
        for rj in &mut self.jobs {
            if rj.finished.is_some() {
                continue;
            }
            let started = *rj.started.get_or_insert(now);
            loop {
                let ev = match rj.job.rx.try_recv() {
                    Ok(ev) => ev,
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    // The worker died without reporting: do not leave the task spinning forever.
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => JobEvent::Finished {
                        errors: vec!["the task stopped unexpectedly".into()],
                        cancelled: false,
                        done: Vec::new(),
                    },
                };
                match ev {
                    JobEvent::Progress { done, total, current } => {
                        rj.done = done;
                        rj.total = total;
                        rj.current = current;
                    }
                    JobEvent::Current(c) => rj.current = c,
                    JobEvent::Scanning { files, bytes } => rj.scanning = Some((files, bytes)),
                    JobEvent::Bytes { done, total, files_done, files_total } => {
                        rj.scanning = None;
                        rj.bytes = (done, total);
                        rj.files = (files_done, files_total);
                        if rj.job.is_paused() {
                            rj.samples.clear();
                        } else {
                            rj.samples.push_back((now, done));
                            while rj.samples.front().is_some_and(|s| now - s.0 > 4.0) {
                                rj.samples.pop_front();
                            }
                        }
                    }
                    JobEvent::Conflict(c) => {
                        rj.conflict = Some(c);
                        rj.apply_all = false;
                        attention = true;
                    }
                    JobEvent::Finished { errors, cancelled, done } => {
                        let origin = std::mem::replace(&mut rj.origin, Origin::User);
                        let status = if cancelled {
                            format!("{}: cancelled", rj.title)
                        } else if errors.is_empty() {
                            format!("{}: done", rj.title)
                        } else {
                            let more = if errors.len() > 1 { format!(" (+{} more)", errors.len() - 1) } else { String::new() };
                            format!("{}: finished with errors: {}{more}", rj.title, errors[0])
                        };
                        // A long task ending while you are in another window: flash the taskbar.
                        attention |= now - started > 10.0;
                        finished.push((rj.job.kind, done, rj.record, origin, cancelled, errors.is_empty(), status));
                        rj.current.clear();
                        // Cancelled while its question was up: the question goes with it.
                        rj.conflict = None;
                        rj.finished = Some(Finished { errors, cancelled, at: now });
                        break;
                    }
                }
            }
        }
        if attention {
            self.show_tasks = true;
            if !shell::is_foreground(self.hwnd) {
                shell::flash_window(self.hwnd);
            }
        }
        let any_finished = !finished.is_empty();
        for (kind, done, record, origin, cancelled, clean, status) in finished {
            let keep_redo = !matches!(origin, Origin::User);
            if !done.is_empty() {
                match (record, kind) {
                    (Record::Transfer, ops::JobKind::Copy) => self.undo.push(UndoEntry::Copy { pairs: done.clone() }, keep_redo),
                    (Record::Transfer, _) | (Record::Restore, _) => self.undo.push(UndoEntry::Move { pairs: done.clone() }, keep_redo),
                    (Record::Delete(at), _) => self.undo.push(
                        UndoEntry::Delete { paths: done.iter().map(|(p, _)| p.clone()).collect(), at },
                        keep_redo,
                    ),
                    (Record::None, _) => {}
                }
            }
            if let Origin::Undo(seed) = origin {
                match seed {
                    RedoSeed::Fixed(e) if !cancelled && clean => self.undo.push_redo(e),
                    RedoSeed::MoveBack if !done.is_empty() => self.undo.push_redo(RedoEntry::Move {
                        pairs: done.iter().map(|(was, restored)| (restored.clone(), was.clone())).collect(),
                    }),
                    _ => {}
                }
            }
            self.status = status;
        }
        if any_finished {
            self.refresh_all();
        }
        // Successful tasks clear themselves after a few seconds; failed or
        // cancelled ones stay until dismissed, so the errors can be read.
        const LINGER: f64 = 6.0;
        self.jobs.retain(|j| !matches!(&j.finished, Some(f) if f.errors.is_empty() && !f.cancelled && now - f.at > LINGER));
        if self.jobs.iter().any(|j| matches!(&j.finished, Some(f) if f.errors.is_empty() && !f.cancelled)) {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        if let Some(Clip { seq: Some(seq), .. }) = &self.clipboard {
            if *seq != fm_core::clipboard::sequence() {
                self.clipboard = None; // replaced by another copy, here or in another app
            }
        }

        let mut busy = self.running() > 0 || self.drives_rx.is_some();
        busy |= self.icons.poll(ctx);
        busy |= self.thumbs.poll(ctx);
        while let Ok(event) = self.menus.rx.try_recv() {
            self.menu_event(ctx, event);
        }
        self.prefetch_menus();
        if let Some((_, pick, at)) = &self.pending_run {
            // The fresh list did not have it (a program removed the command, say).
            if ctx.input(|i| i.time) - at > 5.0 {
                self.status = format!("\"{}\" is not available any more", pick.path.last().map_or("", |s| s.as_str()));
                self.pending_run = None;
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if !self.refresh_at.is_empty() {
            let now = ctx.input(|i| i.time);
            if self.refresh_at.iter().any(|&t| t <= now) {
                self.refresh_at.retain(|&t| t > now);
                let s = &self.settings;
                self.tabs[self.active].load(s, true);
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if self.settings_dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.settings_dirty = false;
            self.save_settings();
        }
        for t in &mut self.tabs {
            t.poll();
            busy |= t.is_busy();
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }

    /// Show what was asked for on the command line (ours or a later launch's):
    /// each folder in a tab, reusing a tab that already shows it.
    fn open_requests(&mut self, requests: Vec<fm_core::cli::Request>) {
        use fm_core::cli::Request;
        for r in requests {
            let (text, select) = match r {
                Request::Open(s) => (s, false),
                Request::Select(s) => (s, true),
            };
            let (loc, select_path) = match address::parse(&text, None) {
                Ok(Target::Home) => (Location::Home, None),
                Ok(Target::ThisPc) => (Location::ThisPc, None),
                Ok(Target::Recent) => (Location::Recent, None),
                Ok(Target::Path(p)) if select => match p.parent() {
                    Some(parent) => (Location::Dir(parent.to_path_buf()), Some(p)),
                    None => (Location::Dir(p), None),
                },
                Ok(Target::Path(p)) if p.is_file() => {
                    // Given a file: open it with its program, as Explorer would.
                    if let Err(e) = shell::open(&p) {
                        self.status = format!("{}: {e}", p.display());
                    }
                    continue;
                }
                Ok(Target::Path(p)) => (Location::Dir(p), None),
                Err(e) => {
                    self.status = e;
                    continue;
                }
            };
            self.remember(&loc);
            let existing = self.tabs.iter().position(|t| match (&t.loc, &loc) {
                (Location::Dir(a), Location::Dir(b)) => fm_core::same_path(a, b),
                (a, b) => a == b,
            });
            let index = match existing {
                Some(i) => i,
                None => {
                    self.tabs.push(Tab::new(loc, &self.settings));
                    self.tabs.len() - 1
                }
            };
            if let Some(p) = select_path {
                self.tabs[index].select_after_load = Some(p);
                self.tabs[index].load(&self.settings, false);
            }
            self.active = index;
        }
    }

    /// Requests sent by later launches: open them and come to the front.
    fn poll_ipc(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.ipc_rx else { return };
        let messages: Vec<String> = rx.try_iter().collect();
        if messages.is_empty() {
            return;
        }
        for m in messages {
            let requests = fm_core::cli::decode(&m);
            if requests.is_empty() {
                // Started again with nothing to open: a fresh Home tab.
                self.tabs.push(Tab::new(Location::Home, &self.settings));
                self.active = self.tabs.len() - 1;
            } else {
                self.open_requests(requests);
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// The right-click menu: quick buttons and Explorer Lite's own commands at
    /// once, Windows' commands as soon as the helper thread has read them.
    fn shell_menu(&mut self, ctx: &egui::Context, item: Option<PathBuf>) {
        use fm_core::shellmenu::Target as MenuTarget;
        let extended = ctx.input(|i| i.modifiers.shift);
        let pos = ctx.input(|i| i.pointer.interact_pos()).unwrap_or_default();
        let active = self.active;
        let has_clip = (self.system_clipboard && fm_core::clipboard::has_files()) || self.clipboard.is_some();
        let quick = |icon: BarIcon, id: u32, tip: &'static str, enabled: bool| Quick { icon, id, tip, enabled };

        let Some(p) = item else {
            // The open folder's empty space.
            let Some(dir) = self.tabs[active].loc.dir().map(Path::to_path_buf) else { return };
            let quick = vec![
                quick(BarIcon::NewFolder, 10, "New folder (Ctrl+Shift+N)", true),
                quick(BarIcon::Paste, 11, "Paste (Ctrl+V)", has_clip),
                quick(BarIcon::Properties, 17, "Properties", true),
            ];
            let ours = vec![
                Ours::cmd(12, Glyph::Refresh, "Refresh", true),
                Ours::Separator,
                if self.settings.is_pinned(&dir) { Ours::cmd(14, Glyph::Unpin, "Unpin this folder", true) } else { Ours::cmd(13, Glyph::Pin, "Pin this folder", true) },
                Ours::cmd(15, Glyph::CopyPath, "Copy path", true),
                Ours::cmd(16, Glyph::Folder, "Open in Windows Explorer", true),
            ];
            let token = self.menus.list(MenuTarget::Folder(dir.clone()), extended);
            let key = item_menu::key_for_background(extended);
            let cached = self.menu_cache.get(&key).cloned();
            let menu = ItemMenu::new(token, key, pos, quick, ours, item_menu::HIDE_FOR_BACKGROUND, cached).show_all(extended);
            self.menu = Some((menu, MenuCtx::Folder { dir }));
            return;
        };

        // Items: the selection if the item is part of it, else just the item;
        // Windows' menu works on items in one folder.
        let t = &self.tabs[active];
        let mut paths = t.selected_paths();
        if !paths.contains(&p) {
            paths = vec![p.clone()];
        }
        let parent = p.parent().map(Path::to_path_buf);
        paths.retain(|x| x.parent().map(Path::to_path_buf) == parent);
        let is_dir = |x: &Path| t.entries.iter().find(|e| e.path == x).is_some_and(|e| e.is_dir);
        let single_dir = paths.len() == 1 && is_dir(&p);
        let in_recent = matches!(t.loc, Location::Recent) && self.settings.recents.contains(&p);
        let virtual_loc = matches!(t.loc, Location::Home | Location::ThisPc | Location::Recent);
        // Make the selection match what the menu acts on.
        self.tabs[active].selected = paths.iter().cloned().collect();

        let mut quick_row = vec![quick(BarIcon::Cut, 20, "Cut (Ctrl+X)", true), quick(BarIcon::Copy, 21, "Copy (Ctrl+C)", true)];
        if single_dir {
            quick_row.push(quick(BarIcon::Paste, 22, "Paste into this folder", has_clip));
        }
        quick_row.extend([
            quick(BarIcon::Rename, 23, "Rename (F2)", !virtual_loc),
            quick(BarIcon::Delete, 24, "Delete (Del)", !virtual_loc),
            quick(BarIcon::Properties, 25, "Properties (Alt+Enter)", true),
        ]);
        let mut ours = Vec::new();
        if single_dir {
            ours.push(Ours::cmd(1, Glyph::NewTab, "Open in new tab", true));
            if self.settings.is_pinned(&p) {
                ours.push(Ours::cmd(3, Glyph::Unpin, "Unpin from sidebar", true));
            } else {
                ours.push(Ours::cmd(2, Glyph::Pin, "Pin to sidebar", true));
            }
        }
        ours.push(Ours::cmd(4, Glyph::CopyPath, "Copy path", true));
        if in_recent {
            ours.push(Ours::cmd(5, Glyph::Remove, "Remove from Recent", true));
        }
        // Items of the same kind get the same Windows commands: folders, drives, or files by type.
        let t = &self.tabs[active];
        let key = item_menu::key_for_items(&paths, |x| t.entries.iter().find(|e| e.path == x).is_some_and(|e| e.is_dir), extended);
        let cached = self.menu_cache.get(&key).cloned();
        let token = self.menus.list(MenuTarget::Items(paths.clone()), extended);
        let menu = ItemMenu::new(token, key, pos, quick_row, ours, item_menu::HIDE_FOR_ITEMS, cached).show_all(extended);
        self.menu = Some((menu, MenuCtx::Items { p, paths, single_dir, virtual_loc }));
    }

    /// An answer from the helper thread: a menu's Windows commands, or a command that ran.
    fn menu_event(&mut self, ctx: &egui::Context, event: fm_core::shellmenu::Event) {
        use fm_core::shellmenu::Event;
        match event {
            Event::Listed { token, result } => {
                if let Some((key, hide)) = self.prefetching.remove(&token) {
                    if let Ok(entries) = result {
                        self.menu_cache.entry(key).or_insert_with(|| item_menu::Cached::new(ctx, entries, hide));
                    }
                    return;
                }
                // A command picked from last time's list: find it in this one and run it.
                if let (Some((t, pick, _)), Ok(entries)) = (&self.pending_run, &result) {
                    if *t == token {
                        if let Some(id) = item_menu::find(entries, pick.verb.as_deref(), &pick.path) {
                            self.menus.run(token, id);
                            self.pending_run = None;
                        }
                    }
                }
                if let Some((menu, _)) = &mut self.menu {
                    if menu.token == token {
                        menu.listed(ctx, result);
                        if let Some(c) = menu.to_cache() {
                            self.menu_cache.insert(menu.key.clone(), c);
                        }
                    }
                }
            }
            Event::Ran { result: Ok(()), .. } => {
                // Windows may have made or changed files ("New", "7-Zip", ...): show them.
                let now = ctx.input(|i| i.time);
                self.refresh_at.extend([now + 0.4, now + 2.0]);
            }
            Event::Ran { result: Err(e), .. } => self.status = format!("The command failed: {e}"),
        }
    }

    /// Draw the open right-click menu and act on what is picked.
    fn draw_menu(&mut self, ctx: &egui::Context) {
        let Some((menu, _)) = &mut self.menu else { return };
        let (open, pick) = menu.show(ctx);
        let token = menu.token;
        let Some((_, mctx)) = (if open { None } else { self.menu.take() }) else {
            return;
        };
        if let Some(pick) = pick {
            self.menu_pick(ctx, token, mctx, pick);
        }
    }

    fn menu_pick(&mut self, ctx: &egui::Context, token: u64, menu: MenuCtx, pick: Pick) {
        match menu {
            MenuCtx::Folder { dir } => match pick {
                Pick::Ours(10) => self.apply_one(ctx, Action::NewFolder),
                Pick::Ours(11) => self.apply_one(ctx, Action::Paste(None)),
                Pick::Ours(12) => self.apply_one(ctx, Action::Refresh),
                Pick::Ours(13) => self.apply_one(ctx, Action::Pin(dir)),
                Pick::Ours(14) => self.apply_one(ctx, Action::Unpin(dir)),
                Pick::Ours(15) => self.apply_one(ctx, Action::CopyPath(vec![dir])),
                Pick::Ours(16) => {
                    if let Err(e) = shell::open_in_explorer(&dir) {
                        self.status = e.to_string();
                    }
                }
                Pick::Ours(17) => self.props = Some(PropsView::new(vec![dir])),
                Pick::Ours(_) => {}
                // "New > Folder" makes the folder here, ready to be named.
                Pick::Windows(w) if w.verb.as_deref() == Some("newfolder") => self.apply_one(ctx, Action::NewFolder),
                Pick::Windows(w) => self.run_windows_command(ctx, token, w),
            },
            MenuCtx::Items { p, paths, single_dir, virtual_loc } => match pick {
                Pick::Ours(1) => self.apply_one(ctx, Action::NavigateNewTab(Location::Dir(p))),
                Pick::Ours(2) => self.apply_one(ctx, Action::Pin(p)),
                Pick::Ours(3) => self.apply_one(ctx, Action::Unpin(p)),
                Pick::Ours(4) => self.apply_one(ctx, Action::CopyPath(paths)),
                Pick::Ours(5) => self.apply_one(ctx, Action::RemoveRecent(p)),
                Pick::Ours(20) => self.apply_one(ctx, Action::Cut),
                Pick::Ours(21) => self.apply_one(ctx, Action::Copy),
                Pick::Ours(22) if single_dir => self.apply_one(ctx, Action::Paste(Some(p))),
                Pick::Ours(23) if !virtual_loc => self.apply_one(ctx, Action::StartRename),
                Pick::Ours(24) if !virtual_loc => self.apply_one(ctx, Action::AskDelete),
                Pick::Ours(25) => self.apply_one(ctx, Action::PropertiesOfSelection),
                Pick::Ours(_) => {}
                Pick::Windows(w) => {
                    let all_dirs = paths.iter().all(|x| self.tabs[self.active].entries.iter().any(|e| e.path == *x && e.is_dir));
                    let opens_folder = matches!(w.verb.as_deref(), Some("open" | "explore" | "explorerlite" | "opennewwindow"));
                    if all_dirs && opens_folder {
                        // Folders open here: one in this tab, several in new tabs.
                        if let [only] = paths.as_slice() {
                            self.apply_one(ctx, Action::Open(only.clone(), true));
                        } else {
                            for x in paths {
                                self.apply_one(ctx, Action::NavigateNewTab(Location::Dir(x)));
                            }
                        }
                    } else {
                        self.run_windows_command(ctx, token, w);
                    }
                }
            },
        }
    }

    /// When a folder has opened, read the right-click menus for its empty space
    /// and for each kind of item in it ahead of time, so the first right-click
    /// opens at once too. Kinds already known are skipped.
    fn prefetch_menus(&mut self) {
        use fm_core::shellmenu::Target as MenuTarget;
        const MOST: usize = 8;
        let t = &self.tabs[self.active];
        let Some(dir) = t.loc.dir() else { return };
        if t.is_busy() || self.prefetched_dir.as_deref().is_some_and(|d| fm_core::same_path(d, dir)) {
            return;
        }
        self.prefetched_dir = Some(dir.to_path_buf());
        let known = |key: &String| self.menu_cache.contains_key(key) || self.prefetching.values().any(|(k, _)| k == key);
        let mut wanted: Vec<(String, MenuTarget, &'static [&'static str])> = Vec::new();
        let bg = item_menu::key_for_background(false);
        if !known(&bg) {
            wanted.push((bg, MenuTarget::Folder(dir.to_path_buf()), item_menu::HIDE_FOR_BACKGROUND));
        }
        for e in &t.entries {
            if wanted.len() >= MOST {
                break;
            }
            let key = item_menu::key_for_items(std::slice::from_ref(&e.path), |_| e.is_dir, false);
            if !known(&key) && !wanted.iter().any(|(k, ..)| *k == key) {
                wanted.push((key, MenuTarget::Items(vec![e.path.clone()]), item_menu::HIDE_FOR_ITEMS));
            }
        }
        for (key, target, hide) in wanted {
            let token = self.menus.prefetch(target);
            self.prefetching.insert(token, (key, hide));
        }
    }

    /// Have Windows run a command. One picked from last time's list waits for
    /// the fresh list (a moment), where it is found again by name.
    fn run_windows_command(&mut self, ctx: &egui::Context, token: u64, w: item_menu::WinPick) {
        if w.from_cache {
            let now = ctx.input(|i| i.time);
            self.pending_run = Some((token, w, now));
        } else {
            self.menus.run(token, w.id);
        }
    }

    /// Keep a closed tab (and where it was) so Ctrl+Shift+T can bring it back.
    fn remember_closed(&mut self, index: usize, tab: &Tab) {
        const MAX_CLOSED: usize = 25;
        self.closed_tabs.push((index, tab.snapshot()));
        if self.closed_tabs.len() > MAX_CLOSED {
            self.closed_tabs.remove(0);
        }
    }

    /// Number of tasks still working.
    fn running(&self) -> usize {
        self.jobs.iter().filter(|j| j.finished.is_none()).count()
    }

    fn start_job(&mut self, job: RunningJob) {
        self.jobs.push(job);
        self.show_tasks = true;
    }

    fn refresh_all(&mut self) {
        for t in &mut self.tabs {
            if !matches!(t.loc, Location::Search { .. }) {
                t.load(&self.settings, true);
            }
        }
    }

    // ---------------------------------------------------------------- actions

    fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        for a in actions {
            self.apply_one(ctx, a);
        }
    }

    fn apply_one(&mut self, ctx: &egui::Context, action: Action) {
        let active = self.active;
        match action {
            Action::Navigate(loc) => {
                self.remember(&loc);
                let s = &self.settings;
                self.tabs[active].navigate(loc, s);
            }
            Action::NavigateNewTab(loc) => {
                self.remember(&loc);
                self.tabs.push(Tab::new(loc, &self.settings));
                self.active = self.tabs.len() - 1;
            }
            Action::Address(text) => {
                let base = self.tabs[active].loc.dir().map(Path::to_path_buf);
                match address::parse(&text, base.as_deref()) {
                    Ok(Target::Home) => self.apply_one(ctx, Action::Navigate(Location::Home)),
                    Ok(Target::ThisPc) => self.apply_one(ctx, Action::Navigate(Location::ThisPc)),
                    Ok(Target::Recent) => self.apply_one(ctx, Action::Navigate(Location::Recent)),
                    Ok(Target::Path(p)) => {
                        if p.is_file() {
                            self.apply_one(ctx, Action::Open(p, false));
                            self.tabs[active].address = self.tabs[active].loc.address();
                        } else {
                            self.apply_one(ctx, Action::Navigate(Location::Dir(p)));
                        }
                    }
                    Err(e) => self.status = e,
                }
            }
            Action::Open(path, is_dir) => {
                if is_dir {
                    self.apply_one(ctx, Action::Navigate(Location::Dir(path)));
                } else {
                    match shell::open(&path) {
                        Ok(()) => {
                            self.settings.add_recent(&path);
                            self.save_settings();
                        }
                        Err(e) => self.status = format!("{}: {e}", path.display()),
                    }
                }
            }
            Action::Back => {
                let s = &self.settings;
                self.tabs[active].go_back(s);
            }
            Action::Forward => {
                let s = &self.settings;
                self.tabs[active].go_forward(s);
            }
            Action::Up => {
                let s = &self.settings;
                self.tabs[active].go_up(s);
            }
            Action::Refresh => {
                self.icons.refresh();
                self.thumbs.clear();
                self.preview = None;
                let s = &self.settings;
                self.tabs[active].load(s, true);
                self.refresh_drives();
            }
            Action::NewTab => {
                self.tabs.push(Tab::new(Location::Home, &self.settings));
                self.active = self.tabs.len() - 1;
            }
            Action::CloseTab(i) => {
                if self.tabs.len() == 1 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else if i < self.tabs.len() {
                    let closed = self.tabs.remove(i);
                    self.remember_closed(i, &closed);
                    if self.active >= self.tabs.len() || self.active > i {
                        self.active = self.active.saturating_sub(1);
                    }
                }
            }
            Action::CloseOtherTabs(keep) => {
                if keep < self.tabs.len() {
                    let kept = self.tabs.remove(keep);
                    // Remembered from the right, so reopening brings them back left to right.
                    let others: Vec<Tab> = std::mem::take(&mut self.tabs);
                    for (i, t) in others.iter().enumerate().rev() {
                        let index = if i < keep { i } else { i + 1 };
                        self.remember_closed(index, t);
                    }
                    self.tabs.push(kept);
                    self.active = 0;
                }
            }
            Action::ReopenTab(which) => {
                let k = which.unwrap_or(self.closed_tabs.len().saturating_sub(1));
                if k < self.closed_tabs.len() {
                    let (index, closed) = self.closed_tabs.remove(k);
                    let at = index.min(self.tabs.len());
                    self.tabs.insert(at, Tab::reopen(closed, &self.settings));
                    self.active = at;
                } else {
                    self.status = "No closed tabs to reopen".into();
                }
            }
            Action::SelectTab(i) => self.active = i.min(self.tabs.len() - 1),
            Action::Copy | Action::Cut => {
                let paths = self.tabs[active].selected_paths();
                if !paths.is_empty() {
                    let cut = matches!(action, Action::Cut);
                    self.status = format!(
                        "{} {} item{}",
                        if cut { "Cut" } else { "Copied" },
                        paths.len(),
                        if paths.len() == 1 { "" } else { "s" }
                    );
                    let written = if self.system_clipboard { fm_core::clipboard::set_files(self.hwnd, &paths, cut) } else { Err(std::io::Error::other("off")) };
                    let seq = match written {
                        Ok(()) => Some(fm_core::clipboard::sequence()),
                        Err(e) => {
                            if self.system_clipboard {
                                self.status = format!("Windows clipboard unavailable ({e}); paste works only in this app");
                            }
                            None
                        }
                    };
                    self.clipboard = Some(Clip { paths, cut, seq });
                }
            }
            Action::Paste(into) => {
                let dest = into.or_else(|| self.tabs[active].loc.dir().map(Path::to_path_buf));
                let Some(dest) = dest else {
                    self.status = "Open a folder to paste into".into();
                    return;
                };
                // Files copied or cut here or in Windows Explorer; else our in-app fallback.
                let from_system = if self.system_clipboard { fm_core::clipboard::get_files(self.hwnd) } else { Ok(None) };
                let source = match from_system {
                    Ok(Some((paths, cut))) if !paths.is_empty() => Some((paths, cut, true)),
                    Ok(_) => self.clipboard.as_ref().filter(|c| c.seq.is_none()).map(|c| (c.paths.clone(), c.cut, false)),
                    Err(e) => {
                        self.status = format!("Could not read the clipboard: {e}");
                        return;
                    }
                };
                let Some((paths, cut, from_windows)) = source else {
                    self.status = "Nothing to paste".into();
                    return;
                };
                let (n, title) = (paths.len(), transfer_title(cut, paths.len(), &dest));
                let job = ops::start_transfer(paths, dest, cut);
                if cut {
                    // A cut is pasted once, as in Explorer.
                    self.clipboard = None;
                    if from_windows {
                        let _ = fm_core::clipboard::clear(self.hwnd);
                    }
                }
                self.start_job(RunningJob::new(job, n, Record::Transfer).titled(title));
            }
            Action::AskDelete => {
                let paths = self.tabs[active].selected_paths();
                let deletable = !matches!(self.tabs[active].loc, Location::Home | Location::ThisPc | Location::Recent);
                if !paths.is_empty() && deletable {
                    self.confirm_delete = Some(paths);
                } else if !deletable && !paths.is_empty() {
                    self.status = "Open the item's folder to delete it".into();
                }
            }
            Action::StartRename => {
                let t = &mut self.tabs[active];
                if t.loc.dir().is_none() && !matches!(t.loc, Location::Search { .. }) {
                    return;
                }
                if let Some(p) = t.selected_paths().into_iter().next() {
                    if let Some(e) = t.entries.iter().find(|e| e.path == p) {
                        let shown = e.display(self.settings.show_extensions).to_string();
                        t.renaming = Some((p, shown, true));
                    }
                }
            }
            Action::CommitRename(path, typed) => {
                // The rename may belong to a tab just switched away from.
                let active = self
                    .tabs
                    .iter()
                    .position(|t| t.renaming.as_ref().is_some_and(|r| r.0 == path))
                    .unwrap_or(active);
                let t = &mut self.tabs[active];
                t.renaming = None;
                let Some(e) = t.entries.iter().find(|e| e.path == path) else { return };
                // With extensions hidden the user edited only the stem: keep the extension.
                let new_name = match (self.settings.show_extensions, e.extension()) {
                    (false, Some(ext)) => format!("{}.{ext}", typed.trim()),
                    _ => typed.trim().to_string(),
                };
                if new_name == e.name {
                    return;
                }
                match ops::rename(&path, &new_name) {
                    Ok(newp) => {
                        // Naming a folder right after creating it is one step to undo, not two.
                        match self.undo.peek_mut() {
                            Some(UndoEntry::NewFolder { path: created }) if *created == path => *created = newp.clone(),
                            _ => self.undo.push(UndoEntry::Rename { from: path.clone(), to: newp.clone() }, false),
                        }
                        if self.settings.is_pinned(&path) {
                            self.settings.unpin(&path);
                            self.settings.pin(&newp);
                            self.save_settings();
                        }
                        let t = &mut self.tabs[active];
                        t.select_after_load = Some(newp);
                        self.refresh_all();
                    }
                    Err(e) => self.status = format!("Rename failed: {e}"),
                }
            }
            Action::NewFolder => {
                let Some(dir) = self.tabs[active].loc.dir().map(Path::to_path_buf) else {
                    self.status = "Open a folder first".into();
                    return;
                };
                match ops::new_folder(&dir) {
                    Ok(p) => {
                        self.undo.push(UndoEntry::NewFolder { path: p.clone() }, false);
                        let t = &mut self.tabs[active];
                        t.select_after_load = Some(p);
                        t.rename_after_load = true;
                        t.load(&self.settings, false);
                    }
                    Err(e) => self.status = format!("Could not create folder: {e}"),
                }
            }
            Action::Pin(p) => {
                self.settings.pin(&p);
                self.save_settings();
                self.refresh_home();
            }
            Action::Unpin(p) => {
                self.settings.unpin(&p);
                self.save_settings();
                self.refresh_home();
            }
            Action::MovePin(p, d) => {
                self.settings.move_pin(&p, d);
                self.save_settings();
                self.refresh_home();
            }
            Action::CopyPath(paths) => {
                let text = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\r\n");
                ctx.copy_text(text);
                self.status = "Path copied".into();
            }
            Action::Undo => self.do_undo(false),
            Action::Redo => self.do_redo(),
            Action::PropertiesOfSelection => {
                let t = &self.tabs[active];
                let mut paths = t.selected_paths();
                if paths.is_empty() {
                    if let Some(d) = t.loc.dir() {
                        paths.push(d.to_path_buf());
                    }
                }
                if !paths.is_empty() {
                    self.props = Some(PropsView::new(paths));
                }
            }
            Action::Drop { paths, dest, mv } => {
                if !paths.is_empty() {
                    let (total, title) = (paths.len(), transfer_title(mv, paths.len(), &dest));
                    self.start_job(RunningJob::new(ops::start_transfer(paths, dest, mv), total, Record::Transfer).titled(title));
                }
            }
            Action::CopyText(text) => {
                ctx.copy_text(text);
                self.status = "Address copied".into();
            }
            Action::RemoveRecent(p) => {
                self.settings.remove_recent(&p);
                self.save_settings();
                self.refresh_home();
            }
            Action::ClearRecents => {
                self.settings.recents.clear();
                self.save_settings();
                self.refresh_home();
            }
            Action::SetSort(k) => self.tabs[active].set_sort(k),
            Action::RunSearch => {
                let t = &self.tabs[active];
                let query = t.filter.trim().to_string();
                let root = match &t.loc {
                    Location::Dir(p) => Some(p.clone()),
                    Location::Search { root, .. } => Some(root.clone()),
                    _ => None,
                };
                match root {
                    Some(root) if !query.is_empty() => {
                        let s = &self.settings;
                        let t = &mut self.tabs[active];
                        let filter = t.filter.clone();
                        t.navigate(Location::Search { root, query }, s);
                        t.filter = filter;
                    }
                    Some(_) => {}
                    None => self.status = "Open a folder to search in it".into(),
                }
            }
            Action::AskReset => self.confirm_reset = Some(true),
            Action::SetDefault(on) => {
                let result = if on {
                    std::env::current_exe().and_then(|exe| fm_core::default_fm::register(&exe))
                } else {
                    fm_core::default_fm::unregister()
                };
                self.is_default = fm_core::default_fm::is_registered();
                self.status = match result {
                    Ok(()) if on => "Explorer Lite is now the default file manager".into(),
                    Ok(()) => "Windows Explorer is the default file manager again".into(),
                    Err(e) => format!("Could not change the default file manager: {e}"),
                };
            }
            Action::SetView(v) => {
                self.settings.view = v;
                self.save_settings();
                let t = &mut self.tabs[active];
                if let Some(p) = t.selected_paths().into_iter().next() {
                    t.scroll_to = Some(p);
                }
            }
            Action::GridSize(s) => {
                self.settings.grid_size = s.clamp(GRID_MIN, GRID_MAX).round();
                self.settings_dirty = true;
            }
            Action::TogglePreview => {
                self.settings.preview_pane = !self.settings.preview_pane;
                self.save_settings();
            }
            Action::ShellMenu(item) => self.shell_menu(ctx, item),
            Action::QuickLook => {
                if self.tabs[active].selected.len() == 1 {
                    self.quick_look = !self.quick_look;
                }
            }
            Action::ToggleSidebar => {
                self.settings.show_sidebar = !self.settings.show_sidebar;
                self.save_settings();
            }
            Action::SortBy(key, ascending) => self.tabs[active].sort_exact(key, ascending),
            Action::SettingsChanged => {
                self.save_settings();
                self.apply_theme(ctx);
                if !self.settings.show_recents && matches!(self.tabs[active].loc, Location::Recent) {
                    let s = &self.settings;
                    self.tabs[active].navigate(Location::Home, s);
                }
                let show_hidden = self.settings.show_hidden;
                for t in &mut self.tabs {
                    t.keep_selection_visible(show_hidden);
                }
                self.refresh_all();
            }
        }
    }

    /// Track folders opened, so Recent has something to show.
    fn remember(&mut self, loc: &Location) {
        if let Location::Dir(p) = loc {
            self.settings.add_recent(p);
            self.save_settings();
        }
    }

    fn refresh_home(&mut self) {
        for t in &mut self.tabs {
            if matches!(t.loc, Location::Home | Location::Recent) {
                t.load(&self.settings, true);
            }
        }
    }

    /// Undo the last operation. `confirmed` is set once the user has accepted
    /// the network-share warning.
    fn do_undo(&mut self, confirmed: bool) {
        if self.running() > 0 {
            self.status = "Wait for the running tasks to finish first".into();
            return;
        }
        // Undoing a copy deletes the copies. On a network share there is usually
        // no Recycle Bin, so ask first, exactly as Delete does.
        if let Some(UndoEntry::Copy { pairs }) = self.undo.peek() {
            if !confirmed && pairs.iter().any(|(_, c)| fm_core::is_network_path(c)) {
                self.confirm_delete = Some(pairs.iter().map(|(_, c)| c.clone()).collect());
                self.confirm_for_undo = true;
                return;
            }
        }
        let Some(entry) = self.undo.pop() else {
            self.status = "Nothing to undo".into();
            return;
        };
        let label = entry.describe();
        match entry {
            UndoEntry::Copy { pairs } => {
                // To the Recycle Bin, so even undoing a copy can be reversed.
                let created: Vec<PathBuf> = pairs.iter().map(|(_, c)| c.clone()).collect();
                let dest_dir = created.first().and_then(|c| c.parent()).map(Path::to_path_buf).unwrap_or_default();
                // A merged copy made items in several folders; redo could only put
                // them all into one, so there is no redo for that case.
                let one_folder = created.iter().all(|c| c.parent() == created[0].parent());
                let redo = RedoEntry::Copy { sources: pairs.into_iter().map(|(s, _)| s).collect(), dest_dir };
                let origin = if one_folder { Origin::Undo(RedoSeed::Fixed(redo)) } else { Origin::User };
                let n = created.len();
                self.start_job(RunningJob::new(ops::start_delete(created), n, Record::None).with(origin, label));
            }
            UndoEntry::Move { pairs } => {
                let back: Vec<(PathBuf, PathBuf)> = pairs.into_iter().map(|(orig, now)| (now, orig)).collect();
                let n = back.len();
                self.start_job(RunningJob::new(ops::start_restore(back), n, Record::None).with(Origin::Undo(RedoSeed::MoveBack), label));
            }
            UndoEntry::Delete { paths, at } => {
                let n = paths.len();
                let redo = RedoEntry::Delete { paths: paths.clone() };
                self.start_job(
                    RunningJob::new(ops::start_restore_from_trash(paths, at), n, Record::None)
                        .with(Origin::Undo(RedoSeed::Fixed(redo)), label),
                );
            }
            UndoEntry::Rename { from, to } => {
                let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match ops::rename(&to, &name) {
                    Ok(p) => {
                        self.undo.push_redo(RedoEntry::Rename { from: p.clone(), to });
                        self.tabs[self.active].select_after_load = Some(p);
                        self.status = format!("{label}: done");
                        self.refresh_all();
                    }
                    Err(e) => self.status = format!("{label} failed: {e}"),
                }
            }
            UndoEntry::NewFolder { path } => match std::fs::remove_dir(&path) {
                // remove_dir only removes an empty folder, so nothing put in it since can be lost.
                Ok(()) => {
                    self.undo.push_redo(RedoEntry::NewFolder { path });
                    self.status = format!("{label}: done");
                    self.refresh_all();
                }
                Err(_) => self.status = format!("\"{}\" is no longer empty (or is gone), so it was kept", fm_core::entry::display_name(&path)),
            },
        }
    }

    fn do_redo(&mut self) {
        if self.running() > 0 {
            self.status = "Wait for the running tasks to finish first".into();
            return;
        }
        let Some(entry) = self.undo.pop_redo() else {
            self.status = "Nothing to redo".into();
            return;
        };
        let label = entry.describe();
        match entry {
            RedoEntry::Copy { sources, dest_dir } => {
                let n = sources.len();
                self.start_job(RunningJob::new(ops::start_transfer(sources, dest_dir, false), n, Record::Transfer).with(Origin::Redo, label));
            }
            RedoEntry::Move { pairs } => {
                let n = pairs.len();
                self.start_job(RunningJob::new(ops::start_restore(pairs), n, Record::Restore).with(Origin::Redo, label));
            }
            RedoEntry::Delete { paths } => {
                if paths.iter().any(|p| fm_core::is_network_path(p)) {
                    // May be permanent there: go through the normal confirmation.
                    self.confirm_delete = Some(paths);
                    self.confirm_for_undo = false;
                } else {
                    let n = paths.len();
                    self.start_job(RunningJob::new(ops::start_delete(paths), n, Record::Delete(now_unix())).with(Origin::Redo, label));
                }
            }
            RedoEntry::Rename { from, to } => {
                let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match ops::rename(&from, &name) {
                    Ok(p) => {
                        self.undo.push(UndoEntry::Rename { from, to: p.clone() }, true);
                        self.tabs[self.active].select_after_load = Some(p);
                        self.status = format!("{label}: done");
                        self.refresh_all();
                    }
                    Err(e) => self.status = format!("{label} failed: {e}"),
                }
            }
            RedoEntry::NewFolder { path } => match std::fs::create_dir(&path) {
                Ok(()) => {
                    self.undo.push(UndoEntry::NewFolder { path: path.clone() }, true);
                    self.tabs[self.active].select_after_load = Some(path);
                    self.status = format!("{label}: done");
                    self.refresh_all();
                }
                Err(e) => self.status = format!("{label} failed: {e}"),
            },
        }
    }

    fn do_delete(&mut self, paths: Vec<PathBuf>) {
        let total = paths.len();
        self.start_job(RunningJob::new(ops::start_delete(paths), total, Record::Delete(now_unix())));
    }

    // ---------------------------------------------------------------- keyboard

    fn shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let typing = ctx.egui_wants_keyboard_input();
        // While renaming or with Properties open, keys must not act on the list behind.
        let renaming = self.tabs[self.active].renaming.is_some() || self.props.is_some();
        ctx.input_mut(|i| {
            // Work in text boxes too.
            if i.consume_key(Modifiers::CTRL, Key::L) || i.consume_key(Modifiers::ALT, Key::D) {
                self.focus_address = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::F) || i.consume_key(Modifiers::CTRL, Key::E) {
                self.focus_filter = true;
            }
            // Before Ctrl+T: that one also matches Ctrl+Shift+T.
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::T) {
                actions.push(Action::ReopenTab(None));
            }
            if i.consume_key(Modifiers::CTRL, Key::T) {
                actions.push(Action::NewTab);
            }
            if i.consume_key(Modifiers::CTRL, Key::W) {
                actions.push(Action::CloseTab(self.active));
            }
            // The more specific shortcut first: Ctrl+Tab also matches Ctrl+Shift+Tab.
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
                actions.push(Action::SelectTab((self.active + self.tabs.len() - 1) % self.tabs.len()));
            }
            if i.consume_key(Modifiers::CTRL, Key::Tab) {
                actions.push(Action::SelectTab((self.active + 1) % self.tabs.len()));
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowLeft) {
                actions.push(Action::Back);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowRight) {
                actions.push(Action::Forward);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowUp) {
                actions.push(Action::Up);
            }
            if i.consume_key(Modifiers::NONE, Key::F5) {
                actions.push(Action::Refresh);
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::N) {
                actions.push(Action::NewFolder);
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Num1) {
                actions.push(Action::SetView(ViewMode::Details));
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Num2) {
                actions.push(Action::SetView(ViewMode::Grid));
            }
            if i.consume_key(Modifiers::ALT, Key::P) {
                actions.push(Action::TogglePreview);
            }
            if typing || renaming {
                return;
            }
            // List-only keys.
            if i.consume_key(Modifiers::NONE, Key::Backspace) {
                actions.push(Action::Back);
            }
            if i.consume_key(Modifiers::NONE, Key::Delete) {
                actions.push(Action::AskDelete);
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::CTRL, Key::Y) {
                actions.push(Action::Redo);
            }
            if i.consume_key(Modifiers::CTRL, Key::Z) {
                actions.push(Action::Undo);
            }
            if i.consume_key(Modifiers::ALT, Key::Enter) {
                actions.push(Action::PropertiesOfSelection);
            }
            if i.consume_key(Modifiers::NONE, Key::F2) {
                actions.push(Action::StartRename);
            }
            if i.consume_key(Modifiers::NONE, Key::Space) {
                actions.push(Action::QuickLook);
            }
            // egui turns Ctrl+C/X/V into clipboard events; some builds also send the key.
            // Take either, once.
            let (mut copy, mut cut, mut paste) = (false, false, false);
            for ev in &i.events {
                match ev {
                    egui::Event::Copy => copy = true,
                    egui::Event::Cut => cut = true,
                    egui::Event::Paste(_) => paste = true,
                    _ => {}
                }
            }
            copy |= i.consume_key(Modifiers::CTRL, Key::C);
            cut |= i.consume_key(Modifiers::CTRL, Key::X);
            paste |= i.consume_key(Modifiers::CTRL, Key::V);
            if copy {
                actions.push(Action::Copy);
            }
            if cut {
                actions.push(Action::Cut);
            }
            if paste {
                actions.push(Action::Paste(None));
            }
        });
        if typing || renaming {
            return;
        }
        self.list_keys(ctx, actions);
    }

    /// Arrow keys, Enter, Ctrl+A in the file list.
    fn list_keys(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let show_hidden = self.settings.show_hidden;
        let t = &mut self.tabs[self.active];
        let visible = t.visible(show_hidden);
        if visible.is_empty() {
            return;
        }
        let per_row = t.per_row.max(1);
        let (down, up, home, end, enter, all, shift) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown) || i.consume_key(Modifiers::SHIFT, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp) || i.consume_key(Modifiers::SHIFT, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::Home),
                i.consume_key(Modifiers::NONE, Key::End),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::CTRL, Key::A),
                i.modifiers.shift,
            )
        });
        // In the grid, left and right move by one tile, up and down by a row.
        let (left, right) = if per_row > 1 {
            ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::ArrowLeft) || i.consume_key(Modifiers::SHIFT, Key::ArrowLeft),
                    i.consume_key(Modifiers::NONE, Key::ArrowRight) || i.consume_key(Modifiers::SHIFT, Key::ArrowRight),
                )
            })
        } else {
            (false, false)
        };
        if all {
            t.selected = visible.iter().map(|&i| t.entries[i].path.clone()).collect();
        }
        if enter {
            let sel = t.selected_paths();
            if let [p] = sel.as_slice() {
                if let Some(e) = t.entries.iter().find(|e| &e.path == p) {
                    actions.push(Action::Open(e.path.clone(), e.is_dir));
                }
            }
        }
        let current = t
            .anchor
            .filter(|&a| a < visible.len() && t.selected.contains(&t.entries[visible[a]].path))
            .or_else(|| visible.iter().position(|&i| t.selected.contains(&t.entries[i].path)));
        let last = visible.len() - 1;
        let target = if down {
            Some(current.map_or(0, |c| (c + per_row).min(last)))
        } else if up {
            Some(current.map_or(0, |c| c.saturating_sub(per_row)))
        } else if right {
            Some(current.map_or(0, |c| (c + 1).min(last)))
        } else if left {
            Some(current.map_or(0, |c| c.saturating_sub(1)))
        } else if home {
            Some(0)
        } else if end {
            Some(visible.len() - 1)
        } else {
            None
        };
        if let Some(row) = target {
            if shift {
                let from = current.unwrap_or(row);
                let (a, b) = if from <= row { (from, row) } else { (row, from) };
                for r in a..=b {
                    t.selected.insert(t.entries[visible[r]].path.clone());
                }
            } else {
                t.selected.clear();
                t.selected.insert(t.entries[visible[row]].path.clone());
            }
            t.anchor = Some(row);
            t.scroll_to = Some(t.entries[visible[row]].path.clone());
        }
    }

    // ---------------------------------------------------------------- panels

    fn tab_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let active_fill = self.look.tab;
        let strip_fill = self.look.strip;
        let custom = self.custom_frame;
        const TOP_PAD: f32 = 6.0;
        const BUTTON_W: f32 = 46.0;
        let strip_h = TOP_PAD + widgets::TAB_H;
        ui.set_min_height(strip_h);
        let full = Rect::from_min_size(ui.max_rect().min, vec2(ui.max_rect().width(), strip_h));
        // Leave room on the right for the window buttons and a bit of empty
        // strip to drag the window by, like Firefox.
        let reserved = if custom { BUTTON_W * 3.0 + 40.0 } else { 6.0 };
        // Sidebar on/off, left of the tabs.
        let toggle_rect = Rect::from_min_size(pos2(full.left() + 6.0, full.top() + TOP_PAD), vec2(widgets::TAB_H + 4.0, widgets::TAB_H));
        let tabs_rect = Rect::from_min_max(
            pos2(toggle_rect.right() + 4.0, full.top() + TOP_PAD),
            pos2(full.right() - reserved, full.bottom()),
        );
        let mut interactive: Vec<Rect> = vec![toggle_rect];
        let shown = self.settings.show_sidebar;
        let toggle = ui
            .scope_builder(egui::UiBuilder::new().max_rect(toggle_rect), |ui| widgets::sidebar_toggle(ui, toggle_rect.size(), shown))
            .inner;
        if toggle.on_hover_text(if shown { "Hide the sidebar" } else { "Show the sidebar" }).clicked() {
            actions.push(Action::ToggleSidebar);
        }

        let n = self.tabs.len();
        let spacing = 2.0;
        let room = tabs_rect.width() - widgets::TAB_H - 4.0;
        let width = ((room - spacing * n as f32) / n as f32).clamp(72.0, 220.0);
        let icons = &mut self.icons;
        let active = self.active;
        let tabs = &self.tabs;
        let drag = &mut self.drag;
        let has_closed = !self.closed_tabs.is_empty();
        // (index in the list, title, address), for the + button's menu.
        let closed: Vec<(usize, String, String)> = self
            .closed_tabs
            .iter()
            .enumerate()
            .map(|(k, (_, c))| (k, c.loc.title(), c.loc.address()))
            .collect();
        ui.scope_builder(egui::UiBuilder::new().max_rect(tabs_rect), |ui| {
            egui::ScrollArea::horizontal()
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = spacing;
                        for (i, t) in tabs.iter().enumerate() {
                            let (icon, glyph) = match &t.loc {
                                Location::Dir(p) => (icons.for_item(p, true, p.parent().is_none()), "📁"),
                                Location::Home => (None, "🏠"),
                                Location::ThisPc => (None, "💻"),
                                Location::Recent => (None, "🕓"),
                                Location::Search { .. } => (None, "🔍"),
                            };
                            let title = t.loc.title();
                            let tooltip = t.loc.address();
                            let look = widgets::TabLook {
                                title: &title,
                                tooltip: &tooltip,
                                icon,
                                glyph,
                                active: i == active,
                                divider: i != active && i + 1 != active && i + 1 < n,
                            };
                            let out = widgets::tab(ui, ui.scope_id().with(("tab", i)), width, look, active_fill, strip_fill);
                            if let Location::Dir(p) = &t.loc {
                                drag::target(drag, ui, out.rect, p, &title);
                            }
                            if drag::spring_tab(drag, ui, out.rect, i, i == active) {
                                actions.push(Action::SelectTab(i));
                            }
                            interactive.push(out.rect);
                            if out.close {
                                actions.push(Action::CloseTab(i));
                            } else if out.clicked {
                                actions.push(Action::SelectTab(i));
                            }
                            out.response.context_menu(|ui| {
                                if ui.button("New tab").clicked() {
                                    actions.push(Action::NewTab);
                                    ui.close();
                                }
                                if ui.add_enabled(has_closed, egui::Button::new("Reopen closed tab")).clicked() {
                                    actions.push(Action::ReopenTab(None));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Close tab").clicked() {
                                    actions.push(Action::CloseTab(i));
                                    ui.close();
                                }
                                if ui.add_enabled(n > 1, egui::Button::new("Close other tabs")).clicked() {
                                    actions.push(Action::CloseOtherTabs(i));
                                    ui.close();
                                }
                            });
                        }
                        let plus_tip = if has_closed {
                            "New tab (Ctrl+T)\nRight-click: recently closed tabs"
                        } else {
                            "New tab (Ctrl+T)"
                        };
                        let plus = widgets::new_tab_button(ui).on_hover_text(plus_tip);
                        interactive.push(plus.rect);
                        if plus.clicked() {
                            actions.push(Action::NewTab);
                        }
                        plus.context_menu(|ui| {
                            if closed.is_empty() {
                                ui.weak("No recently closed tabs");
                                return;
                            }
                            ui.label(egui::RichText::new("Recently closed").small().weak());
                            for (k, title, address) in closed.iter().rev() {
                                if ui.button(title).on_hover_text(address).clicked() {
                                    actions.push(Action::ReopenTab(Some(*k)));
                                    ui.close();
                                }
                            }
                        });
                    });
                });
        });

        if !custom {
            return;
        }
        let ctx = ui.ctx().clone();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let bh = 32.0_f32.min(strip_h);
        let close_r = Rect::from_min_size(pos2(full.right() - BUTTON_W, full.top()), vec2(BUTTON_W, bh));
        let max_r = close_r.translate(vec2(-BUTTON_W, 0.0));
        let min_r = max_r.translate(vec2(-BUTTON_W, 0.0));

        let min = ui.interact(min_r, ui.scope_id().with("win-min"), Sense::click());
        widgets::paint_window_button(ui, min_r, widgets::WindowButton::Minimize, min.hovered(), min.is_pointer_button_down_on());
        if min.clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        // Windows handles the mouse over this one (for the snap layouts flyout).
        let (hover, pressed) = crate::chrome::max_button_state();
        let kind = if maximized { widgets::WindowButton::Restore } else { widgets::WindowButton::Maximize };
        widgets::paint_window_button(ui, max_r, kind, hover, pressed);
        let close = ui.interact(close_r, ui.scope_id().with("win-close"), Sense::click());
        widgets::paint_window_button(ui, close_r, widgets::WindowButton::Close, close.hovered(), close.is_pointer_button_down_on());
        if close.clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        interactive.push(min_r);
        interactive.push(close_r);

        interactive.extend(self.overlay_rects.iter().copied());

        // Tell the window procedure where the caption and buttons are.
        let ppp = ctx.pixels_per_point();
        let px = |r: Rect| -> crate::chrome::PxRect {
            [
                (r.left() * ppp).round() as i32,
                (r.top() * ppp).round() as i32,
                (r.right() * ppp).round() as i32,
                (r.bottom() * ppp).round() as i32,
            ]
        };
        crate::chrome::set_layout(crate::chrome::Layout {
            strip: px(full),
            interactive: interactive.into_iter().map(|r| px(r.intersect(full))).collect(),
            max_button: px(max_r),
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let t = &mut self.tabs[self.active];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let can_up = !matches!(t.loc, Location::Home);
            let buttons = [
                (NavIcon::Back, t.can_back(), "Back (Alt+Left)", Action::Back),
                (NavIcon::Forward, t.can_forward(), "Forward (Alt+Right)", Action::Forward),
                (NavIcon::Up, can_up, "Up (Alt+Up)", Action::Up),
                (NavIcon::Refresh, true, "Refresh (F5)", Action::Refresh),
            ];
            for (icon, enabled, tip, action) in buttons {
                if widgets::nav_button(ui, icon, enabled).on_hover_text(tip).clicked() {
                    actions.push(action);
                }
            }
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_space(4.0);

            let filter_w = 220.0;
            let addr_w = (ui.available_width() - filter_w - 16.0).max(120.0);
            if std::mem::take(&mut self.focus_address) {
                self.addr.start_editing();
            }
            let mut out = Vec::new();
            self.addr.show(
                ui,
                addr_w,
                &t.loc,
                &mut t.address,
                &self.drives,
                self.settings.show_hidden,
                &mut self.icons,
                &mut out,
            );
            for o in out {
                actions.push(match o {
                    AddrOut::Navigate(l) => Action::Navigate(l),
                    AddrOut::NewTab(l) => Action::NavigateNewTab(l),
                    AddrOut::Typed(s) => Action::Address(s),
                    AddrOut::Copy(s) => Action::CopyText(s),
                });
            }

            let hint = if t.loc.dir().is_some() || matches!(t.loc, Location::Search { .. }) {
                "Filter · Enter searches subfolders"
            } else {
                "Filter"
            };
            let f = ui.add(TextEdit::singleline(&mut t.filter).desired_width(filter_w).hint_text(hint));
            if f.changed() {
                // Items the filter hides must not stay selected: Delete would take them too.
                t.keep_selection_visible(self.settings.show_hidden);
            }
            if std::mem::take(&mut self.focus_filter) {
                f.request_focus();
            }
            if f.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                actions.push(Action::RunSearch);
            }
        });
    }

    fn command_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let t = &self.tabs[self.active];
        let in_dir = t.loc.dir().is_some();
        let has_sel = !t.selected.is_empty();
        let real_items = has_sel && !matches!(t.loc, Location::Home | Location::ThisPc | Location::Recent);
        let can_paste = in_dir && ((self.system_clipboard && fm_core::clipboard::has_files()) || self.clipboard.is_some());
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if widgets::bar_button(ui, BarIcon::NewFolder, in_dir).on_hover_text("New folder (Ctrl+Shift+N)").on_disabled_hover_text("New folder (Ctrl+Shift+N)").clicked() {
                actions.push(Action::NewFolder);
            }
            ui.separator();
            if widgets::bar_button(ui, BarIcon::Cut, has_sel).on_hover_text("Cut (Ctrl+X)").on_disabled_hover_text("Cut (Ctrl+X)").clicked() {
                actions.push(Action::Cut);
            }
            if widgets::bar_button(ui, BarIcon::Copy, has_sel).on_hover_text("Copy (Ctrl+C)").on_disabled_hover_text("Copy (Ctrl+C)").clicked() {
                actions.push(Action::Copy);
            }
            if widgets::bar_button(ui, BarIcon::Paste, can_paste).on_hover_text("Paste (Ctrl+V)").on_disabled_hover_text("Paste (Ctrl+V)").clicked() {
                actions.push(Action::Paste(None));
            }
            if widgets::bar_button(ui, BarIcon::Rename, real_items).on_hover_text("Rename (F2)").on_disabled_hover_text("Rename (F2)").clicked() {
                actions.push(Action::StartRename);
            }
            if widgets::bar_button(ui, BarIcon::Delete, real_items).on_hover_text("Delete (Del)").on_disabled_hover_text("Delete (Del)").clicked() {
                actions.push(Action::AskDelete);
            }
            ui.separator();
            let undo_tip = self.undo.peek().map(|e| format!("{} (Ctrl+Z)", e.describe()));
            let can_undo = undo_tip.is_some() && self.running() == 0;
            if widgets::bar_button(ui, BarIcon::Undo, can_undo)
                .on_hover_text(undo_tip.unwrap_or_else(|| "Nothing to undo".into()))
                .on_disabled_hover_text("Undo (Ctrl+Z): nothing to undo")
                .clicked()
            {
                actions.push(Action::Undo);
            }
            let redo_tip = self.undo.peek_redo().map(|e| format!("{} (Ctrl+Y)", e.describe()));
            let can_redo = redo_tip.is_some() && self.running() == 0;
            if widgets::bar_button(ui, BarIcon::Redo, can_redo)
                .on_hover_text(redo_tip.unwrap_or_default())
                .on_disabled_hover_text("Redo (Ctrl+Y): nothing to redo")
                .clicked()
            {
                actions.push(Action::Redo);
            }
            if widgets::bar_button(ui, BarIcon::Properties, has_sel).on_hover_text("Properties (Alt+Enter)").on_disabled_hover_text("Properties (Alt+Enter)").clicked() {
                actions.push(Action::PropertiesOfSelection);
            }
            ui.separator();
            let grid = self.settings.view == ViewMode::Grid;
            if widgets::bar_toggle(ui, BarIcon::DetailsView, !grid).on_hover_text("Details (Ctrl+Shift+1)").clicked() {
                actions.push(Action::SetView(ViewMode::Details));
            }
            if widgets::bar_toggle(ui, BarIcon::GridView, grid).on_hover_text("Grid with pictures (Ctrl+Shift+2)\nCtrl + mouse wheel changes the size").clicked() {
                actions.push(Action::SetView(ViewMode::Grid));
            }
            if widgets::bar_toggle(ui, BarIcon::PreviewPane, self.settings.preview_pane).on_hover_text("Preview pane (Alt+P)\nSpace: quick look").clicked() {
                actions.push(Action::TogglePreview);
            }
            ui.separator();
            let t = &self.tabs[self.active];
            let (sort, ascending) = (t.sort, t.ascending);
            let view_resp = widgets::bar_button(ui, BarIcon::View, true);
            egui::Popup::menu(&view_resp).show(|ui| {
                ui.label(egui::RichText::new("Sort by").small().weak());
                for (key, label) in [
                    (SortKey::Name, "Name"),
                    (SortKey::Modified, "Date modified"),
                    (SortKey::Type, "Type"),
                    (SortKey::Size, "Size"),
                ] {
                    if ui.radio(sort == key, label).clicked() {
                        actions.push(Action::SortBy(key, ascending));
                    }
                }
                let mut desc = !ascending;
                if ui.checkbox(&mut desc, "Descending").changed() {
                    actions.push(Action::SortBy(sort, !desc));
                }
                if grid {
                    ui.separator();
                    let mut size = self.settings.grid_size;
                    if ui.add(egui::Slider::new(&mut size, GRID_MIN..=GRID_MAX).text("Picture size")).changed() {
                        actions.push(Action::GridSize(size));
                    }
                }
                ui.separator();
                changed |= ui.checkbox(&mut self.settings.show_extensions, "File name extensions").changed();
                changed |= ui.checkbox(&mut self.settings.show_hidden, "Hidden items").changed();
                changed |= ui.checkbox(&mut self.settings.show_recents, "Show Recent").changed();
                ui.separator();
                changed |= ui.checkbox(&mut self.settings.dark_mode, "Dark theme").changed();
                ui.separator();
                let mut is_default = self.is_default;
                if ui
                    .checkbox(&mut is_default, "Default file manager")
                    .on_hover_text("Open folders from the desktop, other programs and Win+E in Explorer Lite.\nFor your user account only; untick to go back to Windows Explorer.")
                    .changed()
                {
                    actions.push(Action::SetDefault(is_default));
                }
                ui.separator();
                if ui
                    .button("Reset to Windows defaults…")
                    .on_hover_text("Undo everything Explorer Lite changed in Windows")
                    .clicked()
                {
                    actions.push(Action::AskReset);
                    ui.close();
                }
            });
            view_resp.on_hover_text("View options");
        });
        if changed {
            actions.push(Action::SettingsChanged);
        }
    }

    /// One row per task: what it is, how far along, and a way to stop or dismiss it.
    fn tasks_panel(&mut self, ui: &mut Ui) {
        let mut dismiss: Option<usize> = None;
        let mut clear_finished = false;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Tasks").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Hide").clicked() {
                    self.show_tasks = false;
                }
                let any_done = self.jobs.iter().any(|j| j.finished.is_some());
                if ui.add_enabled(any_done, egui::Button::new("Clear finished").small()).clicked() {
                    clear_finished = true;
                }
            });
        });
        egui::ScrollArea::vertical().max_height(280.0).auto_shrink([false, true]).show(ui, |ui| {
            for (i, rj) in self.jobs.iter_mut().enumerate() {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(&rj.title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &rj.finished {
                        None => {
                            // Recycle Bin jobs run as one step and cannot be stopped part-way.
                            if rj.job.can_cancel && ui.small_button("Cancel").clicked() {
                                rj.job.pause(false);
                                rj.job.cancel();
                            }
                            if rj.job.can_pause() {
                                let paused = rj.job.is_paused();
                                if ui.small_button(if paused { "Resume" } else { "Pause" }).clicked() {
                                    rj.job.pause(!paused);
                                    rj.samples.clear();
                                }
                            }
                            if rj.conflict.is_some() {
                                ui.colored_label(ui.visuals().warn_fg_color, "Waiting for you");
                            } else if rj.job.is_paused() {
                                ui.weak("Paused");
                            }
                        }
                        Some(f) => {
                            if ui.small_button("✕").on_hover_text("Dismiss").clicked() {
                                dismiss = Some(i);
                            }
                            if f.cancelled {
                                ui.weak("Cancelled");
                            } else if f.errors.is_empty() {
                                ui.colored_label(Color32::from_rgb(16, 137, 62), "Done");
                            } else {
                                let n = f.errors.len();
                                let shown: Vec<&str> = f.errors.iter().take(12).map(String::as_str).collect();
                                let more = if n > 12 { format!("\n… and {} more", n - 12) } else { String::new() };
                                ui.colored_label(ui.visuals().error_fg_color, format!("{n} problem{}", if n == 1 { "" } else { "s" }))
                                    .on_hover_text(format!("{}{more}", shown.join("\n")));
                            }
                        }
                    });
                });
                if let Some(f) = &rj.finished {
                    if let Some(first) = f.errors.first() {
                        ui.add(egui::Label::new(egui::RichText::new(first).small().color(ui.visuals().error_fg_color)).truncate());
                    }
                    continue;
                }

                let bar = match (rj.scanning, rj.fraction()) {
                    (None, Some(f)) => egui::ProgressBar::new(f),
                    // Waiting for an answer (or paused) is not activity: no moving bar.
                    _ if rj.conflict.is_some() || rj.job.is_paused() => egui::ProgressBar::new(0.0),
                    _ => egui::ProgressBar::new(1.0).animate(true),
                };
                ui.add(bar.desired_height(8.0).desired_width(ui.available_width()));
                ui.label(egui::RichText::new(task_detail(rj)).small().weak());
                if !rj.current.is_empty() && rj.conflict.is_none() {
                    ui.add(egui::Label::new(egui::RichText::new(&rj.current).small().weak()).truncate());
                }
            }
        });
        if let Some(i) = dismiss {
            self.jobs.remove(i);
        }
        if clear_finished {
            self.jobs.retain(|j| j.finished.is_none());
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let show_hidden = self.settings.show_hidden;
        let t = &self.tabs[self.active];
        let shown = t.visible(show_hidden).len();
        ui.horizontal(|ui| {
            ui.label(format!("{shown} item{}", if shown == 1 { "" } else { "s" }));
            if !t.selected.is_empty() {
                let bytes: u64 = t
                    .entries
                    .iter()
                    .filter(|e| !e.is_dir && t.selected.contains(&e.path))
                    .map(|e| e.size)
                    .sum();
                let size = if bytes > 0 { format!(" · {}", human_size(bytes)) } else { String::new() };
                ui.label(format!("{} selected{size}", t.selected.len()));
            }
            if let Some(n) = &t.search_note {
                ui.separator();
                ui.label(n);
            }
            if let Some(clip) = &self.clipboard {
                ui.separator();
                ui.label(format!("{} on clipboard ({})", clip.paths.len(), if clip.cut { "cut" } else { "copy" }));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.jobs.is_empty() {
                    let running = self.jobs.iter().filter(|j| j.finished.is_none()).count();
                    let waiting = self.jobs.iter().filter(|j| j.conflict.is_some()).count();
                    let (done, total) = self
                        .jobs
                        .iter()
                        .filter(|j| j.finished.is_none())
                        .fold((0u64, 0u64), |acc, j| (acc.0 + j.bytes.0, acc.1 + j.bytes.1));
                    let text = if waiting > 0 {
                        format!("⚠ {waiting} task{} need{} an answer", if waiting == 1 { "" } else { "s" }, if waiting == 1 { "s" } else { "" })
                    } else if running > 0 {
                        let pct = if total > 0 { format!(" · {}%", done * 100 / total) } else { String::new() };
                        format!("⏳ {running} task{} running{pct}", if running == 1 { "" } else { "s" })
                    } else {
                        format!("Tasks ({})", self.jobs.len())
                    };
                    if ui.selectable_label(self.show_tasks, text).on_hover_text("Show or hide the tasks panel").clicked() {
                        self.show_tasks = !self.show_tasks;
                    }
                    if running > 0 {
                        ui.spinner();
                    }
                }
                if !self.status.is_empty() {
                    ui.add(egui::Label::new(&self.status).truncate());
                }
            });
        });
    }

    fn sidebar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        use widgets::SideIcon;
        let cur = self.tabs[self.active].loc.clone();
        let drag = &mut self.drag;
        let accent = self.look.accent;
        let is_dir = |p: &Path| matches!(&cur, Location::Dir(d) if fm_core::same_path(d, p));

        // Settings stays at the bottom; everything else scrolls above it.
        const SETTINGS_H: f32 = 36.0;
        let list_h = (ui.available_height() - SETTINGS_H).max(60.0);
        egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            if nav_row(ui, SideIcon::Home, accent, "Home", cur == Location::Home).clicked() {
                actions.push(Action::Navigate(Location::Home));
            }
            if self.settings.show_recents {
                let r = nav_row(ui, SideIcon::Recent, accent, "Recent", cur == Location::Recent);
                if r.clicked() {
                    actions.push(Action::Navigate(Location::Recent));
                }
                r.context_menu(|ui| {
                    if ui.button("Clear recent items").clicked() {
                        actions.push(Action::ClearRecents);
                        ui.close();
                    }
                });
            }

            if !self.settings.pinned.is_empty() {
                section(ui, "Pinned");
                let n = self.settings.pinned.len();
                for (i, p) in self.settings.pinned.iter().enumerate() {
                    let name = fm_core::entry::display_name(p);
                    let r = nav_row(ui, SideIcon::Folder, accent, &name, is_dir(p)).on_hover_text(p.display().to_string());
                    drag::target(drag, ui, r.rect, p, &name);
                    if r.clicked() {
                        actions.push(Action::Navigate(Location::Dir(p.clone())));
                    }
                    if r.middle_clicked() {
                        actions.push(Action::NavigateNewTab(Location::Dir(p.clone())));
                    }
                    r.context_menu(|ui| {
                        if ui.button("Open in new tab").clicked() {
                            actions.push(Action::NavigateNewTab(Location::Dir(p.clone())));
                            ui.close();
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("Move up")).clicked() {
                            actions.push(Action::MovePin(p.clone(), -1));
                            ui.close();
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("Move down")).clicked() {
                            actions.push(Action::MovePin(p.clone(), 1));
                            ui.close();
                        }
                        if ui.button("Unpin").clicked() {
                            actions.push(Action::Unpin(p.clone()));
                            ui.close();
                        }
                    });
                }
            }

            section(ui, "Folders");
            for (name, p) in &self.known {
                let r = nav_row(ui, SideIcon::Folder, accent, name, is_dir(p)).on_hover_text(p.display().to_string());
                drag::target(drag, ui, r.rect, p, name);
                if r.clicked() {
                    actions.push(Action::Navigate(Location::Dir(p.clone())));
                }
                if r.middle_clicked() {
                    actions.push(Action::NavigateNewTab(Location::Dir(p.clone())));
                }
                let pinned = self.settings.is_pinned(p);
                r.context_menu(|ui| {
                    if ui.button("Open in new tab").clicked() {
                        actions.push(Action::NavigateNewTab(Location::Dir(p.clone())));
                        ui.close();
                    }
                    if !pinned && ui.button("Pin to sidebar").clicked() {
                        actions.push(Action::Pin(p.clone()));
                        ui.close();
                    }
                });
            }

            section(ui, "This PC");
            if nav_row(ui, SideIcon::ThisPc, accent, "This PC", cur == Location::ThisPc).clicked() {
                actions.push(Action::Navigate(Location::ThisPc));
            }
            for d in &self.drives {
                let r = nav_row(ui, SideIcon::Drive, accent, &d.name, is_dir(&d.path));
                drag::target(drag, ui, r.rect, &d.path, &d.name);
                if r.clicked() {
                    actions.push(Action::Navigate(Location::Dir(d.path.clone())));
                }
                if r.middle_clicked() {
                    actions.push(Action::NavigateNewTab(Location::Dir(d.path.clone())));
                }
            }
        });
        ui.add_space((ui.available_height() - 30.0).max(0.0));
        if nav_row(ui, SideIcon::Settings, accent, "Settings", self.settings_open).clicked() {
            self.settings_open = !self.settings_open;
        }
    }

    /// Settings: what to show, theme, default file manager, reset.
    fn settings_window(&mut self, ctx: &egui::Context, esc_taken: bool, actions: &mut Vec<Action>) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let mut changed = false;
        egui::Window::new("Settings")
            // Our own header with a real close button, as in Properties
            // (egui's title bar has only a small icon to click).
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .anchor(egui::Align2::LEFT_BOTTOM, vec2(220.0, -48.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::close_button(ui).on_hover_text("Close (Esc)").clicked() {
                            open = false;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new("Settings").strong().size(15.0));
                        });
                    });
                });
                ui.separator();
                ui.label(egui::RichText::new("Show").small().weak());
                changed |= ui.checkbox(&mut self.settings.show_extensions, "File name extensions").changed();
                changed |= ui.checkbox(&mut self.settings.show_hidden, "Hidden items").changed();
                changed |= ui.checkbox(&mut self.settings.show_recents, "Recent in the sidebar").changed();
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Look").small().weak());
                ui.horizontal(|ui| {
                    let mut dark = self.settings.dark_mode;
                    changed |= ui.radio_value(&mut dark, true, "Dark").changed();
                    changed |= ui.radio_value(&mut dark, false, "Light").changed();
                    self.settings.dark_mode = dark;
                });
                if !self.glass {
                    let why = if shell::transparency_enabled() {
                        "The see-through glass needs Windows 11."
                    } else {
                        "The see-through glass is off because Windows' transparency effects are off (Settings > Personalization > Colors)."
                    };
                    ui.add(egui::Label::new(egui::RichText::new(why).small().weak()).wrap());
                }
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Windows").small().weak());
                let mut is_default = self.is_default;
                if ui
                    .checkbox(&mut is_default, "Default file manager")
                    .on_hover_text("Open folders from the desktop, other programs and Win+E in Explorer Lite.\nFor your user account only; untick to go back to Windows Explorer.")
                    .changed()
                {
                    actions.push(Action::SetDefault(is_default));
                }
                if ui.button("Reset to Windows defaults…").on_hover_text("Undo everything Explorer Lite changed in Windows").clicked() {
                    actions.push(Action::AskReset);
                }
            });
        if !esc_taken && ctx.input(|i| i.key_pressed(Key::Escape)) {
            open = false;
        }
        self.settings_open = open;
        if changed {
            actions.push(Action::SettingsChanged);
        }
    }

    fn file_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let settings = &self.settings;
        let icons = &mut self.icons;
        let drag = &mut self.drag;
        let marquee = &mut self.marquee;
        let cut_paths: Vec<PathBuf> = match &self.clipboard {
            Some(c) if c.cut => c.paths.clone(),
            _ => Vec::new(),
        };
        let thumbs = &mut self.thumbs;
        let t = &mut self.tabs[self.active];
        let visible = t.visible(settings.show_hidden);
        let in_dir = t.loc.dir().is_some();
        let ppp = ui.ctx().pixels_per_point();

        if let Some(err) = &t.error {
            ui.add_space(12.0);
            ui.colored_label(ui.visuals().error_fg_color, format!("⚠ {err}"));
            if fm_core::is_network_path(Path::new(&t.loc.address())) {
                ui.label("Check that the server is reachable and that you have signed in to it. To sign in, open the share once in Windows Explorer and save the credentials.");
            }
            return;
        }

        // Column layout.
        let full = ui.available_rect_before_wrap();
        let w = full.width();
        let (date_w, type_w, size_w) = if w > 760.0 {
            (150.0, 130.0, 90.0)
        } else if w > 520.0 {
            (140.0, 0.0, 80.0)
        } else {
            (0.0, 0.0, 0.0)
        };
        let name_w = w - date_w - type_w - size_w;
        let cols = Columns { name_w, date_w, type_w, size_w };
        let grid = settings.view == ViewMode::Grid;
        let lay = if grid {
            let side = settings.grid_size.clamp(GRID_MIN, GRID_MAX);
            let item_w = side + 28.0;
            ItemLayout {
                grid: true,
                per_row: ((w - 12.0) / item_w).floor().max(1.0) as usize,
                item_w,
                row_h: side + 54.0,
                pad_x: 6.0,
                side,
            }
        } else {
            ItemLayout { grid: false, per_row: 1, item_w: w, row_h: ROW_H, pad_x: 0.0, side: 0.0 }
        };
        t.per_row = lay.per_row;
        let rows = visible.len().div_ceil(lay.per_row);

        // Header (details only; the grid sorts from the View menu).
        let (hdr, _) = ui.allocate_exact_size(vec2(w, if grid { 4.0 } else { 24.0 }), Sense::hover());
        let headers = [
            (SortKey::Name, "Name", hdr.left(), name_w),
            (SortKey::Modified, "Date modified", hdr.left() + name_w, date_w),
            (SortKey::Type, "Type", hdr.left() + name_w + date_w, type_w),
            (SortKey::Size, "Size", hdr.left() + name_w + date_w + type_w, size_w),
        ];
        let sortable = !matches!(t.loc, Location::Home | Location::Recent);
        for (key, label, x, cw) in headers {
            if cw <= 0.0 || grid {
                continue;
            }
            let r = Rect::from_min_size(pos2(x, hdr.top()), vec2(cw, hdr.height()));
            let resp = ui.interact(r, ui.scope_id().with(("hdr", label)), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, sortable, format!("Sort by {label}")));
            if resp.hovered() && sortable {
                ui.painter().rect_filled(r, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            let arrow = if sortable && t.sort == key { if t.ascending { " ▲" } else { " ▼" } } else { "" };
            ui.painter().with_clip_rect(r).text(
                pos2(r.left() + if key == SortKey::Name { 30.0 } else { 6.0 }, r.center().y),
                Align2::LEFT_CENTER,
                format!("{label}{arrow}"),
                FontId::proportional(13.0),
                ui.visuals().weak_text_color(),
            );
            if resp.clicked() && sortable {
                actions.push(Action::SetSort(key));
            }
            // The column headers are always there, even in a full folder: the folder's menu.
            if resp.secondary_clicked() && in_dir {
                actions.push(Action::ShellMenu(None));
            }
        }
        if !grid {
            ui.painter().hline(hdr.x_range(), hdr.bottom(), ui.visuals().widgets.noninteractive.bg_stroke);
        }

        if visible.is_empty() {
            ui.add_space(20.0);
            let msg = if t.is_busy() {
                "Loading…"
            } else if !t.filter.trim().is_empty() {
                "No items match the filter."
            } else if matches!(t.loc, Location::Search { .. }) {
                "No results."
            } else {
                "This folder is empty."
            };
            ui.vertical_centered(|ui| ui.weak(msg));
        }

        // Clicks on empty space: registered first, so rows (added later) take priority.
        let list_rect = ui.available_rect_before_wrap();
        let bg = ui.interact(list_rect, ui.scope_id().with("list-bg"), Sense::click_and_drag());
        // Dragging from empty space draws a selection box.
        let mut start_marquee = bg.drag_started_by(egui::PointerButton::Primary);
        if bg.clicked() {
            t.selected.clear();
            t.anchor = None;
        }
        if in_dir && bg.secondary_clicked() {
            actions.push(Action::ShellMenu(None));
        }
        // Home, This PC, Recent: no folder to ask Windows about; a short menu of ours.
        if !in_dir {
            bg.context_menu(|ui| {
                if ui.button("Refresh").clicked() {
                    actions.push(Action::Refresh);
                    ui.close();
                }
            });
        }

        // Keep the keyboard-selected row in view.
        let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
        let target_row = t
            .scroll_to
            .take()
            .and_then(|p| visible.iter().position(|&i| t.entries[i].path == p))
            .map(|vi| vi / lay.per_row);
        if let Some(row) = target_row {
            let y = row as f32 * lay.row_h;
            let mut off = t.scroll_offset;
            if y < off {
                off = y;
            } else if y + lay.row_h > off + list_rect.height() {
                // This frame's height: the one saved from the last frame is 0 the
                // first time, which would scroll the row out of view instead.
                off = y + lay.row_h - list_rect.height();
            }
            scroll = scroll.vertical_scroll_offset(off.max(0.0));
        }

        // Selection box in progress: select the rows it covers, and scroll when
        // the pointer goes past the top or bottom of the list.
        let mut marquee_rect = None;
        if let Some(m) = marquee.as_ref() {
            let (down, pos, esc) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos(), i.key_pressed(Key::Escape)));
            match pos {
                Some(pos) if down && !esc => {
                    let mut off = t.scroll_offset;
                    let max_off = (rows as f32 * lay.row_h - t.view_height).max(0.0);
                    if pos.y < list_rect.top() {
                        off -= ((list_rect.top() - pos.y) * 0.5).clamp(4.0, 40.0);
                    } else if pos.y > list_rect.bottom() {
                        off += ((pos.y - list_rect.bottom()) * 0.5).clamp(4.0, 40.0);
                    }
                    let off = off.clamp(0.0, max_off);
                    if off != t.scroll_offset {
                        scroll = scroll.vertical_scroll_offset(off);
                    }
                    let y_in_view = pos.y.clamp(list_rect.top(), list_rect.bottom());
                    let cur_y = y_in_view - list_rect.top() + off;
                    let cur_x = (pos.x - list_rect.left()).clamp(0.0, list_rect.width());
                    let mut sel = m.base.clone();
                    for vi in items_in_box(&lay, pos2(m.start_x, m.start_y), pos2(cur_x, cur_y), visible.len()) {
                        sel.insert(t.entries[visible[vi]].path.clone());
                    }
                    t.selected = sel;
                    t.anchor = None;
                    marquee_rect = Some(Rect::from_two_pos(
                        pos2(list_rect.left() + m.start_x, list_rect.top() + m.start_y - off),
                        pos2(pos.x.clamp(list_rect.left(), list_rect.right()), y_in_view),
                    ));
                    ui.ctx().request_repaint();
                }
                _ => *marquee = None,
            }
        }

        // Ctrl + mouse wheel changes the picture size in the grid.
        if grid && ui.rect_contains_pointer(list_rect) {
            let zoom = ui.input(|i| i.zoom_delta());
            if zoom != 1.0 {
                actions.push(Action::GridSize(settings.grid_size * zoom));
            }
        }

        let modifiers = ui.input(|i| i.modifiers);
        let show_ext = settings.show_extensions;
        let press_x = ui.input(|i| i.pointer.press_origin()).map(|p| p.x);
        let Tab { entries, selected, anchor, renaming, .. } = t;
        // Rows have no gap. show_rows sizes the list from the spacing of this
        // ui, so it has to be zero here too, or the list gets taller than its
        // rows (4 px per row of blank space at the bottom).
        ui.spacing_mut().item_spacing.y = 0.0;
        let out = scroll.show_rows(ui, lay.row_h, rows, |ui, range| {
            for row in range {
            let (row_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), lay.row_h), Sense::hover());
            for col in 0..lay.per_row {
                let vi = row * lay.per_row + col;
                if vi >= visible.len() {
                    break;
                }
                let e = &entries[visible[vi]];
                let rect = if lay.grid {
                    Rect::from_min_size(
                        pos2(row_rect.left() + lay.pad_x + col as f32 * lay.item_w, row_rect.top() + 2.0),
                        vec2(lay.item_w - 4.0, lay.row_h - 4.0),
                    )
                } else {
                    row_rect
                };
                let resp = ui.interact(rect, ui.make_persistent_id(("item", &e.path)), Sense::click_and_drag());
                let is_sel = selected.contains(&e.path);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, is_sel, e.display(show_ext)));

                // A drag that starts on an item's icon or name (or anywhere on a
                // selected row) drags files; one that starts on the blank part of
                // a row draws a selection box. Left button only: a right-click
                // that moves a little must not move files.
                let drag_started = resp.drag_started_by(egui::PointerButton::Primary) && renaming.is_none();
                // Whether `x` is on the item's icon or name (not the blank rest of the row).
                let over_name = |x: Option<f32>| {
                    let text_w = ui
                        .painter()
                        .layout_no_wrap(e.display(show_ext).to_string(), FontId::proportional(14.0), Color32::WHITE)
                        .size()
                        .x;
                    let name_right = rect.left() + (30.0 + text_w + 8.0).min(cols.name_w);
                    x.is_some_and(|x| x <= name_right)
                };
                let on_name = drag_started && (lay.grid || over_name(press_x));
                // Right-click on the blank part of a row: the folder's own menu, as on
                // empty space (a full folder may have no empty space left to click).
                let blank_right_click = resp.secondary_clicked()
                    && !is_sel
                    && in_dir
                    && !lay.grid
                    && !over_name(resp.interact_pointer_pos().map(|p| p.x));
                if drag_started && !(is_sel || on_name) {
                    start_marquee = true;
                }
                if drag_started && (is_sel || on_name) && !e.is_drive {
                    let paths: Vec<PathBuf> = if is_sel {
                        entries.iter().filter(|x| selected.contains(&x.path)).map(|x| x.path.clone()).collect()
                    } else {
                        selected.clear();
                        selected.insert(e.path.clone());
                        vec![e.path.clone()]
                    };
                    let icon = icons.for_item(&e.path, e.is_dir, e.is_drive);
                    *drag = Some(Drag { paths, icon, is_dir: e.is_dir, hover_tab: None, over_tab: false, target: None });
                }
                let is_cut = cut_paths.iter().any(|p| p == &e.path);

                // Selection.
                if resp.clicked() || (resp.secondary_clicked() && !is_sel && !blank_right_click) {
                    if modifiers.command && resp.clicked() {
                        if !selected.remove(&e.path) {
                            selected.insert(e.path.clone());
                        }
                        *anchor = Some(vi);
                    } else if modifiers.shift && resp.clicked() {
                        // The list may have shrunk since the anchor was set.
                        let from = anchor.filter(|&a| a < visible.len()).unwrap_or(vi);
                        let (a, b) = if from <= vi { (from, vi) } else { (vi, from) };
                        selected.clear();
                        for r in a..=b {
                            selected.insert(entries[visible[r]].path.clone());
                        }
                    } else {
                        selected.clear();
                        selected.insert(e.path.clone());
                        *anchor = Some(vi);
                    }
                }
                if resp.double_clicked() {
                    actions.push(Action::Open(e.path.clone(), e.is_dir));
                }
                if resp.middle_clicked() && e.is_dir {
                    actions.push(Action::NavigateNewTab(Location::Dir(e.path.clone())));
                }

                let icon = icons.for_item(&e.path, e.is_dir, e.is_drive);
                if e.is_dir {
                    drag::target(drag, ui, rect, &e.path, &e.name);
                }
                let sel_now = is_sel || selected.contains(&e.path);
                if lay.grid {
                    let thumb = thumbs.get(&e.path, lay.side * ppp, e.modified);
                    paint_tile(ui, rect, e, thumb, icon, sel_now, resp.hovered(), is_cut, show_ext, lay.side);
                } else {
                    paint_row(ui, rect, e, icon, &cols, sel_now, resp.hovered(), is_cut, show_ext);
                }

                // Inline rename.
                if let Some((rp, buf, needs_focus)) = renaming.as_mut() {
                    if rp == &e.path {
                        let r = if lay.grid {
                            Rect::from_min_size(pos2(rect.left() + 2.0, rect.top() + lay.side + 10.0), vec2(rect.width() - 4.0, 24.0))
                        } else {
                            Rect::from_min_max(
                                pos2(rect.left() + 28.0, rect.top() + 1.0),
                                pos2(rect.left() + cols.name_w - 8.0, rect.bottom() - 1.0),
                            )
                        };
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
                        let te = child.add(TextEdit::singleline(buf).desired_width(r.width()));
                        if *needs_focus {
                            te.request_focus();
                            *needs_focus = false;
                        } else if te.lost_focus() {
                            if ui.input(|i| i.key_pressed(Key::Escape)) {
                                *renaming = None;
                            } else {
                                actions.push(Action::CommitRename(e.path.clone(), buf.clone()));
                            }
                        }
                    }
                }

                if blank_right_click {
                    selected.clear();
                    actions.push(Action::ShellMenu(None));
                } else if resp.secondary_clicked() {
                    actions.push(Action::ShellMenu(Some(e.path.clone())));
                }
            }
            }
        });
        if let Some(r) = marquee_rect {
            let p = ui.painter_at(list_rect);
            let c = ui.visuals().hyperlink_color;
            p.rect_filled(r, 0.0, c.gamma_multiply(0.18));
            p.rect_stroke(r, 0.0, egui::Stroke::new(1.0, c), egui::StrokeKind::Inside);
        }
        if start_marquee && marquee.is_none() && drag.is_none() {
            if let Some(o) = ui.input(|i| i.pointer.press_origin()) {
                let keep = modifiers.command || modifiers.shift;
                if !keep {
                    t.selected.clear();
                }
                *marquee = Some(Marquee {
                    start_x: (o.x - list_rect.left()).clamp(0.0, list_rect.width()),
                    start_y: o.y - list_rect.top() + out.state.clamped_offset().y,
                    base: if keep { t.selected.clone() } else { Default::default() },
                });
            }
        }
        // Not over a folder row: the drop goes into the open folder itself
        // (for example after switching tabs mid-drag).
        if let Location::Dir(p) = &t.loc {
            drag::target_area(drag, ui, list_rect, p);
        }
        t.scroll_offset = out.state.clamped_offset().y;
        t.view_height = out.inner_rect.height();
    }

    /// Drop on release (moves; Ctrl = copy), cancel on Esc, else show where it goes.
    fn finish_drag(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(d) = &self.drag else { return };
        let (released, esc, copy, lost) = ctx.input(|i| {
            (
                i.pointer.primary_released(),
                i.key_pressed(Key::Escape),
                i.modifiers.command,
                // The button came up somewhere we could not see (another window
                // took focus mid-drag): never drop in that case, just stop.
                !i.focused || !i.pointer.primary_down(),
            )
        });
        if esc || (lost && !released) {
            self.drag = None;
            return;
        }
        if released {
            let d = self.drag.take().expect("checked above");
            if let Some((dest, _)) = d.target {
                actions.push(Action::Drop { paths: d.paths, dest, mv: !copy });
            }
            return;
        }
        drag::overlay(ctx, d);
        if !d.over_tab {
            if let Some(d) = &mut self.drag {
                d.hover_tab = None; // left the tab before the delay ran out
            }
        }
        ctx.request_repaint();
    }

    /// Files dragged in from Windows Explorer or the desktop: copied into the open folder.
    fn external_drop(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let (hovering, dropped): (bool, Vec<PathBuf>) = ctx.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect(),
            )
        });
        let dest = self.tabs[self.active].loc.dir().map(Path::to_path_buf);
        if hovering {
            let text = match &dest {
                Some(d) => format!("Drop to copy into {}", fm_core::entry::display_name(d)),
                None => "Open a folder to drop files into it".into(),
            };
            egui::Area::new(egui::Id::unique("external-drop"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(egui::RichText::new(text).size(16.0)));
                });
        }
        if !dropped.is_empty() {
            match dest {
                Some(dest) => actions.push(Action::Drop { paths: dropped, dest, mv: false }),
                None => self.status = "Open a folder to drop files into it".into(),
            }
        }
    }

    /// The one selected item, if exactly one is selected.
    fn selected_entry(&self) -> Option<FsEntry> {
        let t = &self.tabs[self.active];
        if t.selected.len() != 1 {
            return None;
        }
        t.entries.iter().find(|e| t.selected.contains(&e.path)).cloned()
    }

    /// Text / folder details for `path`, read in the background. None while loading.
    fn preview_data(&mut self, ctx: &egui::Context, path: &Path) -> Option<PreviewData> {
        if !matches!(&self.preview, Some((p, _)) if p == path) {
            self.preview = Some((path.to_path_buf(), PreviewState::Loading(preview::load(path.to_path_buf()))));
        }
        let (_, state) = self.preview.as_mut()?;
        if let PreviewState::Loading(rx) = state {
            match rx.try_recv() {
                Ok(d) => *state = PreviewState::Ready(d),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                    return None;
                }
                Err(_) => *state = PreviewState::Ready(PreviewData::Nothing),
            }
        }
        match state {
            PreviewState::Ready(d) => Some(d.clone()),
            PreviewState::Loading(_) => None,
        }
    }

    fn preview_pane(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        let t = &self.tabs[self.active];
        let n = t.selected.len();
        if n > 1 {
            let bytes: u64 = t.entries.iter().filter(|e| t.selected.contains(&e.path) && !e.is_dir).map(|e| e.size).sum();
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.label(egui::RichText::new(format!("{n} items selected")).strong());
                if bytes > 0 {
                    ui.weak(human_size(bytes));
                }
            });
            return;
        }
        match self.selected_entry() {
            Some(e) => self.preview_item(ui, &e, false),
            None => {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.weak("Select a file to preview it here");
                });
            }
        }
    }

    /// Picture (or icon), then text or details. `large`: quick look.
    fn preview_item(&mut self, ui: &mut Ui, e: &FsEntry, large: bool) {
        let ctx = ui.ctx().clone();
        let data = self.preview_data(&ctx, &e.path);
        let ppp = ctx.pixels_per_point();
        let text_size = if large { 14.0 } else { 12.5 };

        if let Some(PreviewData::Text { text, truncated }) = &data {
            if !large {
                ui.horizontal(|ui| {
                    let icon = self.icons.for_item(&e.path, e.is_dir, e.is_drive);
                    let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                    icons::draw(ui.painter(), pos2(r.left(), r.center().y), icon, "📄", ui.visuals().text_color(), false);
                    ui.add(egui::Label::new(egui::RichText::new(&e.name).strong()).truncate());
                });
                ui.weak(format!("{} · {}", e.type_label(), human_size(e.size)));
                ui.separator();
            }
            egui::ScrollArea::both().auto_shrink([false, false]).id_salt(("preview-text", large)).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text.as_str()).monospace().size(text_size)).selectable(true).extend());
                if *truncated {
                    ui.add_space(6.0);
                    ui.weak(format!("Showing the first {} KB.", preview::TEXT_LIMIT / 1024));
                }
            });
            return;
        }

        // Picture: as wide as the space allows, square at most.
        let avail = ui.available_size();
        let side = if large { avail.x.min(avail.y - 20.0) } else { (avail.x - 12.0).min(avail.y * 0.55) }.max(64.0);
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
        let area = Rect::from_center_size(area.center(), vec2(side, side));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        match self.thumbs.get(&e.path, side * ppp, e.modified) {
            Some((tex, size)) => {
                ui.painter().image(tex, crate::thumbs::fit(area, size), uv, Color32::WHITE);
            }
            None => {
                let icon = self.icons.for_item(&e.path, e.is_dir, e.is_drive);
                icons::draw(ui.painter(), area.center() - vec2(16.0, 0.0), icon, "📄", ui.visuals().text_color(), false);
            }
        }
        if large {
            return;
        }

        ui.add_space(8.0);
        ui.add(egui::Label::new(egui::RichText::new(&e.name).strong().size(14.0)).wrap());
        ui.add_space(4.0);
        egui::Grid::new("preview-details").num_columns(2).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
            let weak = ui.visuals().weak_text_color();
            let row = |ui: &mut Ui, k: &str, v: String| {
                ui.label(egui::RichText::new(k).color(weak));
                ui.label(v);
                ui.end_row();
            };
            row(ui, "Type", e.type_label());
            if !e.is_dir {
                row(ui, "Size", human_size(e.size));
            }
            if let Some(PreviewData::Folder(Some(count))) = &data {
                row(ui, "Contains", format!("{count} item{}", if *count == 1 { "" } else { "s" }));
            }
            if let Some(m) = e.modified {
                let dt: chrono::DateTime<chrono::Local> = m.into();
                row(ui, "Modified", dt.format("%m/%d/%Y %I:%M %p").to_string());
            }
        });
    }

    /// Move the selection to the previous (-1) or next (+1) item, for quick look.
    fn step_selection(&mut self, delta: isize) {
        let show_hidden = self.settings.show_hidden;
        let t = &mut self.tabs[self.active];
        let visible = t.visible(show_hidden);
        let Some(cur) = visible.iter().position(|&i| t.selected.contains(&t.entries[i].path)) else { return };
        let next = (cur as isize + delta).clamp(0, visible.len() as isize - 1) as usize;
        let p = t.entries[visible[next]].path.clone();
        t.selected.clear();
        t.selected.insert(p.clone());
        t.anchor = Some(next);
        t.scroll_to = Some(p);
    }

    fn quick_look_keys(&mut self, ctx: &egui::Context) {
        let (close, prev, next) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Space) || i.consume_key(Modifiers::NONE, Key::Escape),
                i.consume_key(Modifiers::NONE, Key::ArrowLeft) || i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowRight) || i.consume_key(Modifiers::NONE, Key::ArrowDown),
            )
        });
        if close {
            self.quick_look = false;
        } else if prev {
            self.step_selection(-1);
        } else if next {
            self.step_selection(1);
        }
    }

    /// A large preview over the window: Space or Esc closes it, arrows move through the folder.
    fn quick_look_window(&mut self, ctx: &egui::Context) {
        if !self.quick_look {
            return;
        }
        let Some(e) = self.selected_entry() else {
            self.quick_look = false;
            return;
        };
        let show_hidden = self.settings.show_hidden;
        let t = &self.tabs[self.active];
        let visible = t.visible(show_hidden);
        let pos = visible.iter().position(|&i| t.entries[i].path == e.path).map_or(0, |p| p + 1);
        let total = visible.len();
        let screen = ctx.content_rect();
        let size = vec2(screen.width() * 0.82, screen.height() * 0.84);
        let mut close = false;
        let mut step = 0isize;
        let modal = egui::Modal::new(egui::Id::unique("quick-look")).show(ctx, |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            ui.horizontal(|ui| {
                let icon = self.icons.for_item(&e.path, e.is_dir, e.is_drive);
                let (r, _) = ui.allocate_exact_size(vec2(20.0, 28.0), Sense::hover());
                icons::draw(ui.painter(), pos2(r.left(), r.center().y), icon, "📄", ui.visuals().text_color(), false);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = widgets::close_button(ui).clicked();
                    if ui.add_enabled(pos < total, egui::Button::new("→")).on_hover_text("Next (→)").clicked() {
                        step = 1;
                    }
                    if ui.add_enabled(pos > 1, egui::Button::new("←")).on_hover_text("Previous (←)").clicked() {
                        step = -1;
                    }
                    ui.weak(format!("{pos} of {total}"));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let size = if e.is_dir { String::new() } else { format!("  ·  {}", human_size(e.size)) };
                        ui.add(egui::Label::new(egui::RichText::new(format!("{}{size}", e.name)).strong()).truncate());
                    });
                });
            });
            ui.separator();
            self.preview_item(ui, &e, true);
        });
        self.overlay_rects.push(modal.response.rect);
        if close || modal.should_close() {
            self.quick_look = false;
        } else if step != 0 {
            self.step_selection(step);
        }
    }

    /// "Reset to Windows defaults": says what it will undo, then does it.
    fn reset_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut also_settings) = self.confirm_reset else { return };
        let mut decision = None;
        egui::Window::new("Reset to Windows defaults")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label("This undoes what Explorer Lite has changed in Windows:");
                ui.add_space(4.0);
                ui.label("• Folders, drives and Win+E open in Windows Explorer again (if Explorer Lite was the default file manager).");
                ui.add_space(6.0);
                ui.checkbox(&mut also_settings, "Also reset Explorer Lite's own settings (pinned folders, recent items, view options)");
                ui.add_space(6.0);
                ui.weak("Your files are not touched. To do this without opening the app: explorer-lite.exe --reset");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Reset").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.confirm_reset = None;
                let report = fm_core::reset::reset_to_windows_defaults(also_settings);
                self.is_default = fm_core::default_fm::is_registered();
                if also_settings {
                    // Start over from the defaults, without writing a settings file again.
                    self.settings = Settings::default();
                    self.apply_theme(ctx);
                    self.refresh_all();
                }
                self.status = report.summary().replace('\n', "  ");
            }
            Some(false) => self.confirm_reset = None,
            None => self.confirm_reset = Some(also_settings),
        }
    }

    /// A copy or move found the name taken: ask in the middle of the window, as
    /// Explorer does. (Inside the tasks panel the answer buttons could end up
    /// below the bottom of a small window, out of reach.)
    fn conflict_dialog(&mut self, ctx: &egui::Context) {
        let Some(rj) = self.jobs.iter_mut().find(|j| j.conflict.is_some() && j.finished.is_none()) else { return };
        let Some(c) = rj.conflict.clone() else { return };
        let mut answer = None;
        egui::Window::new("Name already in use")
            .id(egui::Id::unique("conflict-dialog"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.weak(&rj.title);
                ui.add_space(4.0);
                answer = conflict_prompt(ui, &c, &mut rj.apply_all);
            });
        if let Some(a) = answer {
            rj.job.answer(ops::Answer { resolution: a, apply_to_all: rj.apply_all });
            rj.conflict = None;
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(paths) = self.confirm_delete.clone() else { return };
        let network = paths.iter().any(|p| fm_core::is_network_path(p));
        let for_undo = self.confirm_for_undo;
        let mut decision = None;
        egui::Window::new(if for_undo { "Undo copy" } else { "Delete" })
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                let what = if paths.len() == 1 {
                    format!("\"{}\"", fm_core::entry::display_name(&paths[0]))
                } else {
                    format!("these {} items", paths.len())
                };
                if for_undo {
                    ui.label(format!("Undo the copy by deleting {what}?"));
                } else {
                    ui.label(format!("Move {what} to the Recycle Bin?"));
                }
                if network {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Items on a network share usually cannot go to the Recycle Bin and may be deleted permanently.",
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    // Enter typed into a text box (the filter, the address) is not an answer.
                    let typing = ui.ctx().egui_wants_keyboard_input();
                    if ui.button("Delete").clicked() || (!typing && ui.input(|i| i.key_pressed(Key::Enter))) {
                        decision = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.confirm_delete = None;
                self.confirm_for_undo = false;
                if for_undo {
                    self.do_undo(true);
                } else {
                    self.do_delete(paths);
                }
            }
            Some(false) => {
                // Cancelling keeps the undo entry, so it can still be undone later.
                self.confirm_delete = None;
                self.confirm_for_undo = false;
            }
            None => {}
        }
    }
}

impl eframe::App for App {
    /// With glass, the window's background is left empty for Windows' blur.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.glass {
            [0.0; 4]
        } else {
            self.look.panel.to_normalized_gamma_f32()
        }
    }

    /// Runs even while the window is minimized, so a folder opened from
    /// elsewhere can bring it back.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_ipc(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Windows' colours or transparency setting changed: follow them.
        if crate::chrome::take_settings_changed() {
            self.accent = shell::accent_color();
            self.apply_theme(&ctx);
        }
        self.poll(&ctx);
        let mut actions = Vec::new();
        // Esc belongs to whatever is in progress; only otherwise does it close Properties.
        let esc_taken = self.drag.is_some()
            || self.confirm_delete.is_some()
            || self.addr.editing
            || self.tabs[self.active].renaming.is_some()
            || self.menu.is_some()
            || item_menu::is_open(&ctx)
            || ctx.egui_wants_keyboard_input();
        if self.quick_look {
            self.quick_look_keys(&ctx);
        } else if self.confirm_delete.is_none()
            && self.confirm_reset.is_none()
            && self.menu.is_none()
            && !self.jobs.iter().any(|j| j.conflict.is_some())
        {
            self.shortcuts(&ctx, &mut actions);
        }

        if let Some(d) = &mut self.drag {
            d.target = None; // set again by whatever is under the pointer this frame
            d.over_tab = false;
        }

        // The frame (tabs, toolbar, sidebar, panes) sits on the window's glass;
        // the command bar, the file list and the item count sit on a rounded card.
        let look = self.look;
        let on_glass = egui::Frame::new().fill(look.panel);
        egui::Panel::top("tabs")
            .frame(egui::Frame::new().fill(look.strip))
            .show_separator_line(false)
            .show(ui, |ui| self.tab_bar(ui, &mut actions));
        egui::Panel::top("toolbar")
            .frame(on_glass.inner_margin(egui::Margin { left: 8, right: 8, top: 4, bottom: 6 }))
            .show_separator_line(false)
            .show(ui, |ui| self.toolbar(ui, &mut actions));
        if self.show_tasks && !self.jobs.is_empty() {
            egui::Panel::bottom("tasks")
                .frame(on_glass.inner_margin(egui::Margin::symmetric(10, 6)))
                .show_separator_line(false)
                .show(ui, |ui| self.tasks_panel(ui));
        }
        if self.settings.show_sidebar {
            egui::Panel::left("sidebar")
                .frame(on_glass.inner_margin(egui::Margin { left: 6, right: 6, top: 2, bottom: 6 }))
                .show_separator_line(false)
                .resizable(true)
                .default_size(210.0)
                .size_range(140.0..=400.0)
                .show(ui, |ui| self.sidebar(ui, &mut actions));
        }
        if self.settings.preview_pane {
            let pane = egui::Panel::right("preview")
                .frame(on_glass.inner_margin(egui::Margin { left: 4, right: 8, top: 0, bottom: 8 }))
                .show_separator_line(false)
                .resizable(true)
                .default_size(self.settings.preview_width)
                .size_range(200.0..=720.0)
                .show(ui, |ui| self.preview_pane(ui));
            let width = pane.response.rect.width();
            if (width - self.settings.preview_width).abs() > 1.0 {
                self.settings.preview_width = width;
                self.settings_dirty = true;
            }
        }
        let left = if self.settings.show_sidebar { 0 } else { 8 };
        let right = if self.settings.preview_pane { 0 } else { 8 };
        egui::CentralPanel::default()
            .frame(on_glass.inner_margin(egui::Margin { left, right, top: 0, bottom: 8 }))
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(look.card)
                    .stroke(egui::Stroke::new(1.0, look.card_stroke))
                    .corner_radius(8)
                    .inner_margin(egui::Margin { left: 6, right: 6, top: 4, bottom: 2 })
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        egui::Panel::top("commands")
                            .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 0, right: 0, top: 0, bottom: 4 }))
                            .show(ui, |ui| self.command_bar(ui, &mut actions));
                        egui::Panel::bottom("status")
                            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(4, 3)))
                            .show(ui, |ui| self.status_bar(ui));
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| self.file_list(ui, &mut actions));
                    });
            });
        self.draw_menu(&ctx);
        // Esc closes Settings only when nothing in front of it wanted the key.
        let esc_for_others = esc_taken
            || self.quick_look
            || self.confirm_reset.is_some()
            || self.jobs.iter().any(|j| j.conflict.is_some());
        self.settings_window(&ctx, esc_for_others, &mut actions);
        self.quick_look_window(&ctx);
        self.delete_dialog(&ctx);
        self.conflict_dialog(&ctx);
        self.reset_dialog(&ctx);
        self.finish_drag(&ctx, &mut actions);
        self.external_drop(&ctx, &mut actions);

        self.overlay_rects.clear();
        if let Some(pv) = &mut self.props {
            if pv.poll() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            let mut area = ctx.content_rect();
            area.min.y += 40.0; // below the tab strip
            let (out, rect) = pv.show(&ctx, &mut self.icons, area);
            self.overlay_rects.extend(rect);
            match out {
                PropsOut::None => {
                    if !esc_taken && ctx.input(|i| i.key_pressed(Key::Escape)) {
                        self.props = None;
                    }
                }
                PropsOut::Close => self.props = None,
                PropsOut::WindowsProperties(p) => {
                    if let Err(e) = shell::show_properties(&p, self.hwnd) {
                        self.status = format!("Could not open Windows Properties: {e}");
                    }
                }
            }
        }

        let title = format!("{} - Explorer Lite", self.tabs[self.active].loc.title());
        if title != self.last_title {
            self.last_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }

        if !actions.is_empty() {
            self.apply(&ctx, actions);
            ctx.request_repaint();
        }
    }
}

// ---------------------------------------------------------------- drawing helpers

struct Columns {
    name_w: f32,
    date_w: f32,
    type_w: f32,
    size_w: f32,
}

#[allow(clippy::too_many_arguments)]
fn paint_row(ui: &Ui, rect: Rect, e: &Entry, icon: Option<egui::TextureId>, c: &Columns, selected: bool, hovered: bool, cut: bool, show_ext: bool) {
    let v = ui.visuals();
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect.shrink2(vec2(2.0, 1.0)), 4.0, v.selection.bg_fill);
    } else if hovered {
        painter.rect_filled(rect.shrink2(vec2(2.0, 1.0)), 4.0, v.widgets.hovered.weak_bg_fill);
    }
    let mut color = v.text_color();
    if e.hidden || cut {
        color = color.gamma_multiply(0.55);
    }
    let weak = v.weak_text_color();
    let font = FontId::proportional(14.0);
    let small = FontId::proportional(13.0);
    let y = rect.center().y;

    let glyph_color = if e.is_dir { Color32::from_rgb(230, 180, 60) } else { v.text_color() };
    icons::draw(
        &painter,
        pos2(rect.left() + 8.0, y),
        icon,
        style::icon_for(e.is_dir, e.is_drive, e.extension()),
        glyph_color,
        e.hidden || cut,
    );

    let name_rect = Rect::from_min_max(pos2(rect.left() + 30.0, rect.top()), pos2(rect.left() + c.name_w - 8.0, rect.bottom()));
    let name = if e.is_drive { format!("{} Drive", e.name) } else { e.display(show_ext).to_string() };
    ui.painter_at(name_rect).text(pos2(name_rect.left(), y), Align2::LEFT_CENTER, name, font, color);

    let mut x = rect.left() + c.name_w;
    if c.date_w > 0.0 {
        if let Some(m) = e.modified {
            painter.text(pos2(x + 6.0, y), Align2::LEFT_CENTER, date_label(m, std::time::SystemTime::now()), small.clone(), weak);
        }
        x += c.date_w;
    }
    if c.type_w > 0.0 {
        let r = Rect::from_min_max(pos2(x, rect.top()), pos2(x + c.type_w - 6.0, rect.bottom()));
        ui.painter_at(r).text(pos2(x + 6.0, y), Align2::LEFT_CENTER, e.type_label(), small.clone(), weak);
        x += c.type_w;
    }
    if c.size_w > 0.0 && !e.is_dir {
        painter.text(pos2(x + c.size_w - 10.0, y), Align2::RIGHT_CENTER, human_size(e.size), small, weak);
    }
}

/// One tile in the grid view: the picture (or icon) and up to two lines of name.
#[allow(clippy::too_many_arguments)]
fn paint_tile(
    ui: &Ui,
    rect: Rect,
    e: &Entry,
    thumb: Option<(egui::TextureId, egui::Vec2)>,
    icon: Option<egui::TextureId>,
    selected: bool,
    hovered: bool,
    cut: bool,
    show_ext: bool,
    side: f32,
) {
    let v = ui.visuals();
    let p = ui.painter_at(rect);
    if selected {
        p.rect_filled(rect, 6.0, v.selection.bg_fill);
    } else if hovered {
        p.rect_filled(rect, 6.0, v.widgets.hovered.weak_bg_fill);
    }
    let faded = e.hidden || cut;
    let tint = if faded { Color32::from_white_alpha(130) } else { Color32::WHITE };
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let area = Rect::from_center_size(pos2(rect.center().x, rect.top() + 6.0 + side / 2.0), vec2(side, side));
    match thumb {
        Some((tex, size)) => {
            p.image(tex, crate::thumbs::fit(area, size), uv, tint);
        }
        None => match icon {
            // Until the thumbnail arrives: the small icon, centred.
            Some(tex) => {
                p.image(tex, Rect::from_center_size(area.center(), vec2(32.0, 32.0)), uv, tint);
            }
            None => {
                p.text(area.center(), Align2::CENTER_CENTER, style::icon_for(e.is_dir, e.is_drive, e.extension()), FontId::proportional(28.0), v.text_color());
            }
        },
    }
    let mut color = v.text_color();
    if faded {
        color = color.gamma_multiply(0.55);
    }
    let name = if e.is_drive { format!("{} Drive", e.name) } else { e.display(show_ext).to_string() };
    let mut job = egui::text::LayoutJob::simple(name, FontId::proportional(13.0), color, rect.width() - 8.0);
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    job.halign = egui::Align::Center;
    let galley = p.layout_job(job);
    p.galley(pos2(rect.center().x, area.bottom() + 6.0), galley, color);
}

/// A full-width clickable sidebar row.
/// A sidebar row: a line icon in the accent colour, and a label.
fn nav_row(ui: &mut Ui, icon: widgets::SideIcon, accent: Color32, label: &str, selected: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, selected, label));
    let v = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, 6.0, v.widgets.active.weak_bg_fill);
        ui.painter().rect_stroke(rect, 6.0, egui::Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, v.widgets.hovered.weak_bg_fill);
    }
    let y = rect.center().y;
    widgets::draw_side_icon(ui.painter(), pos2(rect.left() + 16.0, y), icon, accent);
    let text_rect = Rect::from_min_max(pos2(rect.left() + 32.0, rect.top()), pos2(rect.right() - 4.0, rect.bottom()));
    ui.painter_at(text_rect).text(pos2(text_rect.left(), y), Align2::LEFT_CENTER, label, FontId::proportional(14.0), v.text_color());
    resp
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(title).small().strong().color(ui.visuals().weak_text_color()));
    ui.add_space(2.0);
}

/// When something changed, the way people say it: "Just now", "5 min ago",
/// "3 h ago", "2 d ago" within the last week; the date and time before that
/// (or for times in the future, from a wrong clock).
fn date_label(t: std::time::SystemTime, now: std::time::SystemTime) -> String {
    let full = || chrono::DateTime::<chrono::Local>::from(t).format("%m/%d/%Y %I:%M %p").to_string();
    let Ok(age) = now.duration_since(t) else { return full() };
    match age.as_secs() {
        s if s < 60 => "Just now".into(),
        s if s < 3_600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3_600),
        s if s < 7 * 86_400 => format!("{} d ago", s / 86_400),
        _ => full(),
    }
}

pub(crate) fn human_size(b: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    if b < 1024 {
        return format!("{b} bytes");
    }
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// The native window handle, for clipboard ownership. 0 if unavailable.
fn window_handle(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(w)) => w.hwnd.get(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_like_speech_for_the_last_week() {
        use std::time::{Duration, SystemTime};
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let ago = |s: u64| date_label(now - Duration::from_secs(s), now);
        assert_eq!(ago(5), "Just now");
        assert_eq!(ago(5 * 60 + 10), "5 min ago");
        assert_eq!(ago(14 * 3_600), "14 h ago");
        assert_eq!(ago(5 * 86_400), "5 d ago");
        assert!(ago(30 * 86_400).contains('/'), "older items show the date");
        assert!(date_label(now + Duration::from_secs(60), now).contains('/'), "a future time shows the date");
    }

    #[test]
    fn selection_box_rows() {
        // Within one row, across rows, and dragged upwards.
        assert_eq!(rows_in_box(5.0, 10.0, 10, ROW_H), Some((0, 0)));
        assert_eq!(rows_in_box(5.0, ROW_H * 2.0 + 1.0, 10, ROW_H), Some((0, 2)));
        assert_eq!(rows_in_box(ROW_H * 3.5, ROW_H * 1.5, 10, ROW_H), Some((1, 3)));
        // Past the end is clipped; fully below the rows selects nothing.
        assert_eq!(rows_in_box(ROW_H * 8.5, ROW_H * 50.0, 10, ROW_H), Some((8, 9)));
        assert_eq!(rows_in_box(ROW_H * 12.0, ROW_H * 14.0, 10, ROW_H), None);
        // Above the list (scrolling up past the top) and an empty list.
        assert_eq!(rows_in_box(-40.0, ROW_H * 0.5, 10, ROW_H), Some((0, 0)));
        assert_eq!(rows_in_box(-40.0, -10.0, 10, ROW_H), None);
        assert_eq!(rows_in_box(0.0, 100.0, 0, ROW_H), None);
    }

    #[test]
    fn selection_box_in_grid() {
        // 3 tiles per row, 100 wide, 120 tall, 7 items: rows [0 1 2] [3 4 5] [6].
        let lay = ItemLayout { grid: true, per_row: 3, item_w: 100.0, row_h: 120.0, pad_x: 0.0, side: 72.0 };
        let p = |x: f32, y: f32| egui::pos2(x, y);
        assert_eq!(items_in_box(&lay, p(10.0, 10.0), p(20.0, 20.0), 7), vec![0]);
        assert_eq!(items_in_box(&lay, p(150.0, 10.0), p(250.0, 130.0), 7), vec![1, 2, 4, 5]);
        assert_eq!(items_in_box(&lay, p(250.0, 300.0), p(10.0, 130.0), 7), vec![3, 4, 5, 6]);
        assert!(items_in_box(&lay, p(320.0, 10.0), p(400.0, 200.0), 7).is_empty(), "beside the tiles");
    }
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod ui_tests;
