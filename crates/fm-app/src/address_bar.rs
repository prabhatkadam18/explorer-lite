//! The address bar: breadcrumbs for quick navigation, switching to a text box
//! (with everything selected, ready to copy or paste over) when clicked.

use crate::icons::{self, IconCache};
use crate::tab::Location;
use eframe::egui::{self, pos2, vec2, Align, Color32, FontId, Key, Layout, Rect, Sense, Stroke, StrokeKind, TextEdit, Ui};
use fm_core::entry::{self, natural_cmp, Entry};
use std::path::{Component, Path, PathBuf};

const BAR_H: f32 = 30.0;
const MAX_MENU_ITEMS: usize = 500;

/// What the user asked for in the address bar.
pub enum AddrOut {
    Navigate(Location),
    NewTab(Location),
    /// Text typed (or pasted) and confirmed with Enter.
    Typed(String),
    Copy(String),
}

/// What a crumb's dropdown lists.
#[derive(Clone, PartialEq)]
enum Dropdown {
    Subfolders(PathBuf),
    Drives,
}

struct Crumb {
    label: String,
    target: Location,
    dropdown: Option<Dropdown>,
}

#[derive(Default)]
pub struct AddressBar {
    pub editing: bool,
    select_all: bool,
    /// Subfolder list of the open dropdown, read once when it opens.
    menu_cache: Option<(PathBuf, Vec<(String, PathBuf)>)>,
    menu_shown: bool,
}

impl AddressBar {
    /// Enter text mode with the whole address selected.
    pub fn start_editing(&mut self) {
        self.editing = true;
        self.select_all = true;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        width: f32,
        loc: &Location,
        text: &mut String,
        drives: &[Entry],
        show_hidden: bool,
        icons: &mut IconCache,
        out: &mut Vec<AddrOut>,
    ) {
        if self.editing {
            self.text_mode(ui, width, loc, text, out);
        } else {
            self.crumb_mode(ui, width, loc, drives, show_hidden, icons, out);
        }
    }

    fn text_mode(&mut self, ui: &mut Ui, width: f32, loc: &Location, text: &mut String, out: &mut Vec<AddrOut>) {
        let id = ui.make_persistent_id("address-edit");
        let r = ui.add_sized(
            [width, BAR_H],
            TextEdit::singleline(text)
                .id(id)
                .align(egui::Align2::LEFT_CENTER)
                .hint_text(r"Path, \\server\share or smb://server/share"),
        );
        if std::mem::take(&mut self.select_all) {
            r.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                state
                    .cursor
                    .set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(text)));
                state.store(ui.ctx(), id);
            }
        } else if r.lost_focus() {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                out.push(AddrOut::Typed(text.clone()));
            }
            // Enter, Esc or a click elsewhere all leave text mode.
            self.editing = false;
            *text = loc.address();
        } else if !r.has_focus() {
            // Focus never arrived (e.g. a dialog took it): don't get stuck.
            self.editing = false;
            *text = loc.address();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn crumb_mode(
        &mut self,
        ui: &mut Ui,
        width: f32,
        loc: &Location,
        drives: &[Entry],
        show_hidden: bool,
        icons: &mut IconCache,
        out: &mut Vec<AddrOut>,
    ) {
        self.menu_shown = false;
        let (rect, bg) = ui.allocate_exact_size(vec2(width, BAR_H), Sense::click());
        let bg = bg.on_hover_text("Click to type or paste an address · Right-click to copy it");
        let v = ui.visuals().clone();
        let stroke = if bg.hovered() { v.widgets.hovered.bg_stroke } else { v.widgets.inactive.bg_stroke };
        ui.painter().rect_filled(rect, 6.0, v.extreme_bg_color);
        ui.painter().rect_stroke(rect, 6.0, Stroke::new(1.0, stroke.color), StrokeKind::Inside);
        if bg.clicked() {
            self.start_editing();
        }
        let address = loc.address();
        bg.context_menu(|ui| {
            if ui.button("Copy address").clicked() {
                out.push(AddrOut::Copy(address.clone()));
                ui.close();
            }
            if ui.button("Edit address").clicked() {
                self.start_editing();
                ui.close();
            }
        });

        // Icon of the current place.
        let icon_x = rect.left() + 8.0;
        let (tex, glyph) = match loc {
            Location::Dir(p) | Location::Search { root: p, .. } => (icons.for_item(p, true, p.parent().is_none()), "📁"),
            Location::Home => (None, "🏠"),
            Location::ThisPc => (None, "💻"),
            Location::Recent => (None, "🕓"),
        };
        icons::draw(ui.painter(), pos2(icon_x, rect.center().y), tex, glyph, v.text_color(), false);

        let crumbs = crumbs(loc);
        let inner = Rect::from_min_max(pos2(rect.left() + 30.0, rect.top() + 2.0), pos2(rect.right() - 4.0, rect.bottom() - 2.0));
        // Keep some empty bar on the right as a target for "click to type".
        let budget = inner.width() - 48.0;

        // Fit crumbs from the end; earlier ones collapse into a "«" menu.
        let font = FontId::proportional(14.0);
        let widths: Vec<f32> = crumbs
            .iter()
            .map(|c| {
                let w = ui.painter().layout_no_wrap(c.label.clone(), font.clone(), Color32::WHITE).size().x;
                w + 14.0 + if c.dropdown.is_some() { 18.0 } else { 4.0 }
            })
            .collect();
        let mut first_shown = crumbs.len();
        let mut used = 0.0;
        while first_shown > 0 {
            let w = widths[first_shown - 1];
            let reserve = if first_shown > 1 { 28.0 } else { 0.0 };
            if used + w + reserve > budget && first_shown < crumbs.len() {
                break;
            }
            used += w;
            first_shown -= 1;
        }

        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.spacing_mut().item_spacing.x = 0.0;
        child.spacing_mut().button_padding = vec2(7.0, 3.0);

        if first_shown > 0 {
            let hidden = &crumbs[..first_shown];
            egui::containers::menu::MenuButton::from_button(flat_button("«")).ui(&mut child, |ui| {
                for c in hidden.iter().rev() {
                    if ui.button(&c.label).clicked() {
                        out.push(AddrOut::Navigate(c.target.clone()));
                        ui.close();
                    }
                }
            });
        }

        for c in &crumbs[first_shown..] {
            let r = child.add(flat_button(&c.label));
            if r.clicked() {
                out.push(AddrOut::Navigate(c.target.clone()));
            }
            if r.middle_clicked() {
                out.push(AddrOut::NewTab(c.target.clone()));
            }
            r.context_menu(|ui| {
                if ui.button("Open in new tab").clicked() {
                    out.push(AddrOut::NewTab(c.target.clone()));
                    ui.close();
                }
                if ui.button("Copy address").clicked() {
                    out.push(AddrOut::Copy(c.target.address()));
                    ui.close();
                }
            });
            if let Some(dd) = &c.dropdown {
                let (_, menu) = egui::containers::menu::MenuButton::from_button(flat_button("›").min_size(vec2(18.0, 0.0)))
                    .ui(&mut child, |ui| self.dropdown(ui, dd, drives, show_hidden, out));
                if menu.is_some() {
                    self.menu_shown = true;
                }
            }
        }
        if !self.menu_shown {
            self.menu_cache = None; // re-read next time a dropdown opens
        }
    }

    fn dropdown(&mut self, ui: &mut Ui, dd: &Dropdown, drives: &[Entry], show_hidden: bool, out: &mut Vec<AddrOut>) {
        self.menu_shown = true;
        let items: Vec<(String, PathBuf)> = match dd {
            Dropdown::Drives => drives.iter().map(|d| (format!("{} Drive", d.name), d.path.clone())).collect(),
            Dropdown::Subfolders(dir) => {
                let fresh = !matches!(&self.menu_cache, Some((p, _)) if p == dir);
                if fresh {
                    self.menu_cache = Some((dir.clone(), subfolders(dir, show_hidden)));
                }
                self.menu_cache.as_ref().map(|(_, v)| v.clone()).unwrap_or_default()
            }
        };
        if items.is_empty() {
            ui.weak("No folders");
            return;
        }
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            ui.set_min_width(200.0);
            for (name, path) in items {
                if ui.button(name).clicked() {
                    out.push(AddrOut::Navigate(Location::Dir(path)));
                    ui.close();
                }
            }
        });
    }
}

fn flat_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_string()).size(14.0))
        .frame_when_inactive(false)
        .corner_radius(4.0)
}

/// Folders inside `dir`, sorted, for a crumb's dropdown.
fn subfolders(dir: &Path, show_hidden: bool) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = entry::list_dir(dir)
        .map(|es| {
            es.into_iter()
                .filter(|e| e.is_dir && (show_hidden || !e.hidden))
                .map(|e| (e.name, e.path))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| natural_cmp(&a.0.to_lowercase(), &b.0.to_lowercase()));
    v.truncate(MAX_MENU_ITEMS);
    v
}

/// The breadcrumb trail for a location.
fn crumbs(loc: &Location) -> Vec<Crumb> {
    match loc {
        Location::Home => vec![Crumb { label: "Home".into(), target: Location::Home, dropdown: None }],
        Location::Recent => vec![Crumb { label: "Recent".into(), target: Location::Recent, dropdown: None }],
        Location::ThisPc => vec![Crumb { label: "This PC".into(), target: Location::ThisPc, dropdown: Some(Dropdown::Drives) }],
        Location::Dir(p) => path_crumbs(p),
        Location::Search { root, query } => {
            let mut v = path_crumbs(root);
            v.push(Crumb { label: format!("Search \u{201c}{query}\u{201d}"), target: loc.clone(), dropdown: None });
            v
        }
    }
}

fn path_crumbs(p: &Path) -> Vec<Crumb> {
    let mut v = Vec::new();
    let local_drive = matches!(p.components().next(), Some(Component::Prefix(pre)) if matches!(pre.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)));
    if local_drive {
        v.push(Crumb { label: "This PC".into(), target: Location::ThisPc, dropdown: Some(Dropdown::Drives) });
    }
    let mut chain: Vec<&Path> = p.ancestors().collect();
    chain.reverse();
    for a in chain {
        let label = match a.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            // Roots: "C:\" shows as "C:", "\\host\share" stays whole.
            None => a.display().to_string().trim_end_matches('\\').to_string(),
        };
        if label.is_empty() {
            continue;
        }
        v.push(Crumb {
            label,
            target: Location::Dir(a.to_path_buf()),
            dropdown: Some(Dropdown::Subfolders(a.to_path_buf())),
        });
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(loc: Location) -> Vec<String> {
        crumbs(&loc).into_iter().map(|c| c.label).collect()
    }

    #[test]
    fn trails() {
        assert_eq!(labels(Location::Dir(PathBuf::from(r"C:\Users\me"))), ["This PC", "C:", "Users", "me"]);
        assert_eq!(labels(Location::Dir(PathBuf::from(r"C:\"))), ["This PC", "C:"]);
        assert_eq!(labels(Location::Dir(PathBuf::from(r"\\nas\media\films"))), [r"\\nas\media", "films"]);
        assert_eq!(labels(Location::Home), ["Home"]);
        let s = Location::Search { root: PathBuf::from(r"D:\x"), query: "pdf".into() };
        assert_eq!(labels(s), ["This PC", "D:", "x", "Search \u{201c}pdf\u{201d}"]);
    }
}
