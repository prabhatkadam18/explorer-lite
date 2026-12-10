//! The Properties window: basic details, with folder sizes counted in the
//! background and a button for the full Windows Properties dialog.

use crate::app::human_size;
use crate::icons::{self, IconCache};
use eframe::egui::{self, pos2, vec2, Color32, RichText};
use fm_core::entry::{display_name, Entry};
use fm_core::props::{self, Info, Measure, MeasureEvent, Totals};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::SystemTime;

pub enum PropsOut {
    None,
    Close,
    WindowsProperties(PathBuf),
}

/// Everything read from disk, gathered on a worker thread so a slow drive
/// or network share cannot freeze the window.
struct Loaded {
    infos: Vec<Info>,
    type_label: String,
    disk: Option<(u64, u64)>,
    error: Option<String>,
}

pub struct PropsView {
    paths: Vec<PathBuf>,
    is_root: bool,
    loading: Option<Receiver<Loaded>>,
    infos: Vec<Info>,
    type_label: String,
    measure: Option<Measure>,
    totals: Totals,
    counting: bool,
    disk: Option<(u64, u64)>,
    error: Option<String>,
}

impl PropsView {
    pub fn new(paths: Vec<PathBuf>) -> PropsView {
        let is_root = paths.len() == 1 && paths[0].parent().is_none();
        let (tx, rx) = channel();
        let worker_paths = paths.clone();
        std::thread::spawn(move || {
            let mut infos = Vec::new();
            let mut error = None;
            for p in &worker_paths {
                match props::info(p) {
                    Ok(i) => infos.push(i),
                    Err(e) => error = Some(format!("{}: {e}", p.display())),
                }
            }
            let type_label = match worker_paths.as_slice() {
                [p] if !is_root => Entry::from_path(p).map(|e| e.type_label()).unwrap_or_default(),
                _ => String::new(),
            };
            let disk = if is_root { props::disk_space(&worker_paths[0]) } else { None };
            let _ = tx.send(Loaded { infos, type_label, disk, error });
        });
        PropsView {
            paths,
            is_root,
            loading: Some(rx),
            infos: Vec::new(),
            type_label: String::new(),
            measure: None,
            totals: Totals::default(),
            counting: false,
            disk: None,
            error: None,
        }
    }

    /// Returns true while still loading or counting.
    pub fn poll(&mut self) -> bool {
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(l) => {
                    self.loading = None;
                    for i in l.infos.iter().filter(|i| !i.is_dir) {
                        self.totals.files += 1;
                        self.totals.bytes += i.size;
                    }
                    // Counting a whole drive can take minutes; Windows' own dialog does that better.
                    if l.infos.iter().any(|i| i.is_dir) && !self.is_root {
                        self.measure = Some(props::measure(self.paths.clone()));
                        self.counting = true;
                    }
                    self.infos = l.infos;
                    self.type_label = l.type_label;
                    self.disk = l.disk;
                    self.error = l.error;
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    self.loading = None;
                    self.error = Some("Could not read the item".into());
                }
            }
        }
        if let Some(m) = &self.measure {
            loop {
                match m.rx.try_recv() {
                    Ok(MeasureEvent::Progress(t)) => self.totals = t,
                    Ok(MeasureEvent::Done(t)) => {
                        self.totals = t;
                        self.counting = false;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.counting = false;
                        break;
                    }
                }
            }
            if !self.counting {
                self.measure = None;
            }
        }
        self.counting
    }

    /// `area` is where the window may be: the app window below the tab strip.
    /// Returns what was asked for and where the window is on screen.
    pub fn show(&mut self, ctx: &egui::Context, icons: &mut IconCache, area: egui::Rect) -> (PropsOut, Option<egui::Rect>) {
        let mut out = PropsOut::None;
        let title = if self.paths.len() == 1 {
            format!("{} Properties", display_name(&self.paths[0]))
        } else {
            format!("Properties of {} items", self.paths.len())
        };
        let shown = egui::Window::new(title.clone())
            .id(egui::Id::unique("properties-window"))
            // Start in the middle, and never slide under the tab strip: that strip
            // doubles as the title bar, so clicks there would move the app window
            // instead of reaching this window's close button.
            .default_pos(area.center())
            .pivot(egui::Align2::CENTER_CENTER)
            .constrain_to(area)
            // Our own header row replaces egui's title bar, whose close mark is
            // only a small icon with no button around it.
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .show(ctx, |ui| {
                if self.header(ui, icons, &title) {
                    out = PropsOut::Close;
                }
                ui.separator();
                if self.loading.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("Reading…");
                    });
                } else {
                    egui::Grid::new("props-grid").num_columns(2).spacing(vec2(16.0, 6.0)).show(ui, |ui| self.rows(ui));
                }
                if let Some(e) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if self.paths.len() == 1 && ui.button("Windows Properties…").on_hover_text("Security, details, sharing and more").clicked() {
                        out = PropsOut::WindowsProperties(self.paths[0].clone());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            out = PropsOut::Close;
                        }
                    });
                });
            });
        let rect = shown.map(|r| r.response.rect);
        (out, rect)
    }

    /// Icon, title and the close button. Returns true when close was clicked.
    fn header(&self, ui: &mut egui::Ui, icons: &mut IconCache, title: &str) -> bool {
        let mut close = false;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(20.0, 28.0), egui::Sense::hover());
            let at = pos2(rect.left(), rect.center().y);
            if let [p] = self.paths.as_slice() {
                let is_dir = self.infos.first().is_some_and(|i| i.is_dir);
                let tex = icons.for_item(p, is_dir, p.parent().is_none());
                icons::draw(ui.painter(), at, tex, if is_dir { "📁" } else { "📄" }, ui.visuals().text_color(), false);
            } else {
                icons::draw(ui.painter(), at, None, "📄", ui.visuals().text_color(), false);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = crate::widgets::close_button(ui).clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(title).strong().size(15.0)).truncate());
                });
            });
        });
        close
    }

    fn rows(&self, ui: &mut egui::Ui) {
        let weak = ui.visuals().weak_text_color();
        let row = |ui: &mut egui::Ui, k: &str, v: String| {
            ui.label(RichText::new(k).color(weak));
            ui.add(egui::Label::new(v).selectable(true));
            ui.end_row();
        };

        if let Some((free, total)) = self.disk {
            row(ui, "Type", "Drive".into());
            row(ui, "Used space", size_line(total.saturating_sub(free)));
            row(ui, "Free space", size_line(free));
            row(ui, "Capacity", size_line(total));
            ui.label("");
            let used = if total > 0 { 1.0 - free as f32 / total as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(used).desired_width(220.0).fill(if used > 0.9 { Color32::from_rgb(196, 43, 28) } else { ui.visuals().selection.bg_fill }));
            ui.end_row();
            return;
        }

        if self.paths.len() == 1 {
            if let Some(i) = self.infos.first() {
                row(ui, "Type", self.type_label.clone());
                row(ui, "Location", i.path.parent().map(|p| p.display().to_string()).unwrap_or_default());
            }
        } else {
            let (files, dirs) = (self.infos.iter().filter(|i| !i.is_dir).count(), self.infos.iter().filter(|i| i.is_dir).count());
            row(ui, "Selected", format!("{files} files, {dirs} folders"));
            row(ui, "Location", common_parent(&self.paths));
        }

        let counting = if self.counting { "  (counting…)" } else { "" };
        row(ui, "Size", format!("{}{counting}", size_line(self.totals.bytes)));
        if self.infos.iter().any(|i| i.is_dir) {
            let mut contains = format!("{} files, {} folders", group(self.totals.files), group(self.totals.dirs));
            if self.totals.unreadable > 0 {
                contains += &format!(" ({} not readable)", self.totals.unreadable);
            }
            row(ui, "Contains", contains);
        }

        if let [i] = self.infos.as_slice() {
            row(ui, "Created", when(i.created));
            row(ui, "Modified", when(i.modified));
            row(ui, "Accessed", when(i.accessed));
            let mut attrs = Vec::new();
            if i.read_only {
                attrs.push("Read-only");
            }
            if i.hidden {
                attrs.push("Hidden");
            }
            if i.system {
                attrs.push("System");
            }
            row(ui, "Attributes", if attrs.is_empty() { "None".into() } else { attrs.join(", ") });
        }
    }
}

fn size_line(bytes: u64) -> String {
    if bytes < 1024 {
        human_size(bytes)
    } else {
        format!("{} ({} bytes)", human_size(bytes), group(bytes))
    }
}

/// 1234567 -> "1,234,567"
fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn when(t: Option<SystemTime>) -> String {
    match t {
        Some(t) => {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            dt.format("%B %-d, %Y, %-I:%M:%S %p").to_string()
        }
        None => "Unknown".into(),
    }
}

fn common_parent(paths: &[PathBuf]) -> String {
    let parents: Vec<&Path> = paths.iter().filter_map(|p| p.parent()).collect();
    match parents.first() {
        Some(first) if parents.iter().all(|p| fm_core::same_path(p, first)) => format!("All in {}", first.display()),
        _ => "Various folders".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping() {
        assert_eq!(group(0), "0");
        assert_eq!(group(999), "999");
        assert_eq!(group(1000), "1,000");
        assert_eq!(group(1234567), "1,234,567");
    }
}
