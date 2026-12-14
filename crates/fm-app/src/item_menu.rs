//! The right-click menu, drawn by Explorer Lite: a row of quick buttons
//! (cut, copy, rename, ...), the app's own commands, then the commands
//! Windows offers for the items (read through `fm_core::shellmenu`), which
//! Windows carries out when picked.
//!
//! Windows takes a noticeable moment to collect its commands from every
//! installed program. So the menu opens at once with the commands Windows
//! gave last time for the same kind of item, and swaps in the fresh list when
//! it arrives (usually identical). A command picked before then runs as soon
//! as the fresh list is in, found again by its name.

use eframe::egui::containers::menu::{menu_style, SubMenuButton};
use eframe::egui::{self, vec2, Align, Button, Context, Id, Image, LayerId, Layout, Popup, PopupAnchor, PopupKind, Pos2, TextureHandle, Ui};
use fm_core::shellmenu::Entry;

use crate::widgets::{self, BarIcon};

/// A quick button in the top row.
pub struct Quick {
    pub icon: BarIcon,
    pub id: u32,
    pub tip: &'static str,
    pub enabled: bool,
}

/// One of the app's own entries.
pub enum Ours {
    Command { id: u32, glyph: Glyph, label: String, enabled: bool },
    Separator,
}

impl Ours {
    pub fn cmd(id: u32, glyph: Glyph, label: &str, enabled: bool) -> Ours {
        Ours::Command { id, glyph, label: label.to_string(), enabled }
    }
}

/// Line icons for menu entries that have no picture of their own, in the
/// same style as the quick buttons.
#[derive(Clone, Copy, PartialEq)]
pub enum Glyph {
    None,
    Open,
    OpenWith,
    SendTo,
    Archive,
    New,
    NewTab,
    Pin,
    Unpin,
    CopyPath,
    Remove,
    Refresh,
    Folder,
    More,
}

/// The icon for one of Windows' entries without a picture, by what it does.
fn glyph_for(n: &Node) -> Glyph {
    match n {
        Node::Command { verb: Some(v), .. } if v == "open" => Glyph::Open,
        Node::Submenu { label, children, .. } => {
            let has = |f: &dyn Fn(&str) -> bool| children.iter().any(|c| matches!(c, Node::Command { verb: Some(v), .. } if f(v)));
            if has(&|v| v == "openas") {
                Glyph::OpenWith
            } else if has(&|v| v == "newfolder") {
                Glyph::New
            } else if has(&|v| v.starts_with("sevenzip")) || label.to_lowercase().contains("zip") {
                Glyph::Archive
            } else if label.eq_ignore_ascii_case("send to") {
                Glyph::SendTo
            } else {
                Glyph::None
            }
        }
        _ => Glyph::None,
    }
}

fn draw_glyph(p: &egui::Painter, c: Pos2, g: Glyph, color: egui::Color32) {
    use egui::{vec2, Shape, Stroke};
    let s = Stroke::new(1.3, color);
    let at = |x: f32, y: f32| c + vec2(x, y);
    let line = |pts: &[(f32, f32)]| p.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s));
    let closed = |pts: &[(f32, f32)]| p.add(Shape::closed_line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s));
    match g {
        Glyph::None => {}
        Glyph::Open => {
            line(&[(1.0, -6.0), (6.0, -6.0), (6.0, -1.0)]);
            line(&[(6.0, -6.0), (-0.5, 0.5)]);
            line(&[(3.0, 2.5), (3.0, 6.0), (-6.0, 6.0), (-6.0, -3.0), (-2.5, -3.0)]);
        }
        Glyph::OpenWith => {
            for (x, y) in [(-6.0, -6.0), (1.0, -6.0), (-6.0, 1.0), (1.0, 1.0)] {
                closed(&[(x, y), (x + 5.0, y), (x + 5.0, y + 5.0), (x, y + 5.0)]);
            }
        }
        Glyph::SendTo => {
            closed(&[(-6.5, -5.5), (6.5, 0.0), (-6.5, 5.5), (-4.0, 0.0)]);
            line(&[(-4.0, 0.0), (2.0, 0.0)]);
        }
        Glyph::Archive => {
            closed(&[(-6.0, -3.0), (6.0, -3.0), (6.0, 6.0), (-6.0, 6.0)]);
            closed(&[(-7.0, -6.0), (7.0, -6.0), (7.0, -3.0), (-7.0, -3.0)]);
            line(&[(-2.0, 0.0), (2.0, 0.0)]);
        }
        Glyph::New => {
            line(&[(0.0, -6.0), (0.0, 6.0)]);
            line(&[(-6.0, 0.0), (6.0, 0.0)]);
        }
        Glyph::NewTab => {
            closed(&[(-7.0, -2.0), (7.0, -2.0), (7.0, 6.0), (-7.0, 6.0)]);
            line(&[(-7.0, -2.0), (-7.0, -5.5), (-1.0, -5.5), (-1.0, -2.0)]);
            line(&[(1.0, 2.0), (5.0, 2.0)]);
            line(&[(3.0, 0.0), (3.0, 4.0)]);
        }
        Glyph::Pin | Glyph::Unpin => {
            closed(&[(-3.0, -6.5), (3.0, -6.5), (2.0, -1.5), (4.5, 1.5), (-4.5, 1.5), (-2.0, -1.5)]);
            line(&[(0.0, 1.5), (0.0, 7.0)]);
            if g == Glyph::Unpin {
                line(&[(-6.5, -6.5), (6.5, 6.5)]);
            }
        }
        Glyph::CopyPath => {
            // Two chain links.
            p.add(Shape::closed_line(
                [(-7.0, -1.0), (-2.0, -6.0), (1.0, -3.0), (-4.0, 2.0)].iter().map(|&(x, y)| at(x, y)).collect(),
                s,
            ));
            p.add(Shape::closed_line(
                [(-1.0, 3.0), (4.0, -2.0), (7.0, 1.0), (2.0, 6.0)].iter().map(|&(x, y)| at(x, y)).collect(),
                s,
            ));
        }
        Glyph::Remove => {
            line(&[(-5.0, -5.0), (5.0, 5.0)]);
            line(&[(5.0, -5.0), (-5.0, 5.0)]);
        }
        Glyph::Refresh => {
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = (-60.0f32 + 300.0 * i as f32 / 16.0).to_radians();
                    at(6.0 * a.cos(), 6.0 * a.sin())
                })
                .collect();
            p.add(Shape::line(pts, s));
            line(&[(3.0, -5.2), (3.0, -1.5), (6.8, -1.5)]);
        }
        Glyph::Folder => {
            closed(&[(-7.0, -5.0), (-2.5, -5.0), (-0.8, -3.3), (7.0, -3.3), (7.0, 5.5), (-7.0, 5.5)]);
        }
        Glyph::More => {
            for x in [-5.0, 0.0, 5.0] {
                p.circle_filled(at(x, 0.0), 1.3, color);
            }
        }
    }
}

/// A Windows command that was picked.
pub struct WinPick {
    pub id: u32,
    /// Its name ("open", "delete", ...), if it has one.
    pub verb: Option<String>,
    /// The labels leading to it, submenus first (to find it again by name).
    pub path: Vec<String>,
    /// Picked from last time's list: `id` belongs to an older reading and must
    /// be found again in the fresh one.
    pub from_cache: bool,
}

/// What was picked.
pub enum Pick {
    /// A quick button or one of the app's entries.
    Ours(u32),
    Windows(WinPick),
}

#[derive(Clone)]
enum Node {
    Separator,
    Command { id: u32, label: String, verb: Option<String>, enabled: bool, icon: Option<TextureHandle> },
    Submenu { label: String, enabled: bool, icon: Option<TextureHandle>, children: Vec<Node> },
}

/// Windows' commands for one kind of item, kept to open the next menu at once.
#[derive(Clone)]
pub struct Cached(Vec<Node>);

impl Cached {
    /// From a menu read ahead of time.
    pub fn new(ctx: &Context, entries: Vec<Entry>, hide: &[&str]) -> Cached {
        Cached(nodes(ctx, entries, hide))
    }
}

/// Windows' commands the quick row already has, left out of the list.
pub const HIDE_FOR_ITEMS: &[&str] = &["cut", "copy", "paste", "rename", "delete", "properties"];
pub const HIDE_FOR_BACKGROUND: &[&str] = &["paste", "refresh", "properties"];

/// The kind of menu Windows gives, for keeping its commands: the folder's empty
/// space, or items by kind (folders, drives, files by type) and count.
pub fn key_for_background(extended: bool) -> String {
    format!("background|{extended}")
}

pub fn key_for_items(paths: &[std::path::PathBuf], is_dir: impl Fn(&std::path::Path) -> bool, extended: bool) -> String {
    let mut kinds: Vec<String> = paths
        .iter()
        .map(|x| {
            if x.parent().is_none() {
                "<drive>".to_string()
            } else if is_dir(x) {
                "<folder>".to_string()
            } else {
                x.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
            }
        })
        .collect();
    kinds.sort();
    kinds.dedup();
    format!("items|{}|{}|{extended}", kinds.join(","), paths.len() > 1)
}

enum Windows {
    Loading,
    Ready(Vec<Node>),
    Failed(String),
}

pub struct ItemMenu {
    /// Which reading of Windows' menu this is (`ShellMenus::list`).
    pub token: u64,
    /// The kind of item it is for, to keep its commands for next time.
    pub key: String,
    pos: Pos2,
    quick: Vec<Quick>,
    ours: Vec<Ours>,
    /// Windows' entries with these names are left out (the quick row has them).
    hide: Vec<&'static str>,
    windows: Windows,
    /// Windows' part still shows last time's list.
    from_cache: bool,
    blank: Option<TextureHandle>,
    open: bool,
    /// "Show more options" was picked: all of Windows' commands are shown.
    expanded: bool,
}

/// Windows' commands shown before "Show more options": the ones people use
/// most. Matched by command name, which does not depend on the language.
const MAIN_VERBS: &[&str] = &[
    "open",
    "openas",
    "runas",
    "runasuser",
    "windows.modernshare",
    // Open in Terminal (Windows Terminal).
    "{9f156763-7844-4dc4-b2b1-901f640f5155}",
];

/// Whether a Windows entry belongs in the short menu: a main command, or a
/// submenu people reach for (Open with, Send to, New, 7-Zip).
fn is_main(n: &Node) -> bool {
    fn any_verb(list: &[Node], f: &dyn Fn(&str) -> bool) -> bool {
        list.iter().any(|n| match n {
            Node::Command { verb: Some(v), .. } => f(v),
            Node::Submenu { children, .. } => any_verb(children, f),
            _ => false,
        })
    }
    match n {
        Node::Separator => false,
        Node::Command { verb, .. } => verb.as_deref().is_some_and(|v| MAIN_VERBS.contains(&v)),
        Node::Submenu { label, children, .. } => {
            any_verb(children, &|v| v == "openas" || v == "newfolder" || v.starts_with("sevenzip"))
                // "Send to" names its entries by place, not by command.
                || label.eq_ignore_ascii_case("send to")
        }
    }
}

const ICON: f32 = 16.0;
const MENU_ID: &str = "explorer-lite-item-menu";

impl ItemMenu {
    #[allow(clippy::too_many_arguments)]
    pub fn new(token: u64, key: String, pos: Pos2, quick: Vec<Quick>, ours: Vec<Ours>, hide: &'static [&'static str], cached: Option<Cached>) -> ItemMenu {
        let hide = hide.to_vec();
        let from_cache = cached.is_some();
        let windows = cached.map_or(Windows::Loading, |c| Windows::Ready(c.0));
        ItemMenu { token, key, pos, quick, ours, hide, windows, from_cache, blank: None, open: true, expanded: false }
    }


    /// Start with all of Windows' commands shown (Shift was held, as in Explorer).
    pub fn show_all(mut self, all: bool) -> ItemMenu {
        self.expanded = all;
        self
    }

    /// Windows' entries arrived.
    pub fn listed(&mut self, ctx: &Context, result: std::io::Result<Vec<Entry>>) {
        match result {
            Ok(entries) => {
                self.windows = Windows::Ready(nodes(ctx, entries, &self.hide));
                self.from_cache = false;
            }
            // Keep last time's list rather than replace it with an error.
            Err(_) if self.from_cache => {}
            Err(e) => self.windows = Windows::Failed(e.to_string()),
        }
    }

    /// The fresh list of Windows' commands, to keep for next time.
    pub fn to_cache(&self) -> Option<Cached> {
        match &self.windows {
            Windows::Ready(list) if !self.from_cache => Some(Cached(list.clone())),
            _ => None,
        }
    }

    /// Draw the menu. Returns whether it is still open, and what was picked.
    pub fn show(&mut self, ctx: &Context) -> (bool, Option<Pick>) {
        let blank = self
            .blank
            .get_or_insert_with(|| ctx.load_texture("menu-blank", egui::ColorImage::new([1, 1], vec![egui::Color32::TRANSPARENT]), Default::default()))
            .clone();
        let mut pick = None;
        let id = Id::unique(MENU_ID);
        let mut open = self.open;
        let from_cache = self.from_cache;
        Popup::new(id, ctx.clone(), PopupAnchor::Position(self.pos), LayerId::background())
            .kind(PopupKind::Menu)
            .layout(Layout::top_down_justified(Align::Min))
            .style(menu_style)
            // Clicks inside keep it open ("Show more options"); a command closes it below.
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .open_bool(&mut open)
            .show(|ui| {
                ui.set_min_width(240.0);
                if !self.quick.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for q in &self.quick {
                            if widgets::bar_button(ui, q.icon, q.enabled).on_hover_text(q.tip).clicked() {
                                pick = Some(Pick::Ours(q.id));
                            }
                        }
                    });
                    ui.separator();
                }
                for o in &self.ours {
                    match o {
                        Ours::Separator => {
                            ui.separator();
                        }
                        Ours::Command { id, glyph, label, enabled } => {
                            let r = ui.add_enabled(*enabled, item_button(&blank, None, label));
                            glyph_on(ui, &r, *glyph);
                            if r.clicked() {
                                pick = Some(Pick::Ours(*id));
                            }
                        }
                    }
                }
                match &self.windows {
                    Windows::Loading => {
                        if !self.ours.is_empty() {
                            ui.separator();
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(6.0);
                            ui.spinner();
                            ui.weak("Loading Windows commands...");
                        });
                    }
                    Windows::Failed(e) => {
                        if !self.ours.is_empty() {
                            ui.separator();
                        }
                        ui.weak(format!("Windows commands unavailable: {e}"));
                    }
                    Windows::Ready(list) => {
                        let (main, more): (Vec<&Node>, Vec<&Node>) = list.iter().partition(|n| is_main(n));
                        let main: Vec<&Node> = main.into_iter().filter(|n| !matches!(n, Node::Separator)).collect();
                        if !self.ours.is_empty() && !main.is_empty() {
                            ui.separator();
                        }
                        draw_refs(ui, &main, &blank, from_cache, &mut pick);
                        let more = tidy_refs(more);
                        if !more.is_empty() {
                            ui.separator();
                            if self.expanded {
                                draw_refs(ui, &more, &blank, from_cache, &mut pick);
                            } else {
                                let r = ui
                                    .add(item_button(&blank, None, "Show more options").right_text(egui::RichText::new("Shift").weak().small()))
                                    .on_hover_text("All of Windows' commands for this item");
                                glyph_on(ui, &r, Glyph::More);
                                if r.clicked() {
                                    self.expanded = true;
                                }
                            }
                        }
                    }
                }
            });
        if pick.is_some() {
            open = false;
        }
        self.open = open;
        if matches!(self.windows, Windows::Loading) {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        (open, pick)
    }
}

/// Whether the menu is on screen (for keys like Esc).
pub fn is_open(ctx: &Context) -> bool {
    Popup::is_id_open(ctx, Id::unique(MENU_ID))
}

/// Find a command picked from an older list in a fresh one: by its name, or
/// else by the labels leading to it.
pub fn find(entries: &[Entry], verb: Option<&str>, path: &[String]) -> Option<u32> {
    fn by_verb(entries: &[Entry], verb: &str) -> Option<u32> {
        entries.iter().find_map(|e| match e {
            Entry::Command { id, verb: Some(v), .. } if v == verb => Some(*id),
            Entry::Submenu { children, .. } => by_verb(children, verb),
            _ => None,
        })
    }
    fn by_path(entries: &[Entry], path: &[String]) -> Option<u32> {
        let (first, rest) = path.split_first()?;
        entries.iter().find_map(|e| match e {
            Entry::Command { id, label, .. } if rest.is_empty() && label == first => Some(*id),
            Entry::Submenu { label, children, .. } if !rest.is_empty() && label == first => by_path(children, rest),
            _ => None,
        })
    }
    match verb {
        Some(v) => by_verb(entries, v),
        None => by_path(entries, path),
    }
}

/// Draw a line icon in a menu entry's picture slot.
fn glyph_on(ui: &Ui, r: &egui::Response, g: Glyph) {
    if g == Glyph::None {
        return;
    }
    let pad = ui.spacing().button_padding.x;
    let c = egui::pos2(r.rect.left() + pad + ICON / 2.0, r.rect.center().y);
    let color = if r.enabled() { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
    draw_glyph(ui.painter(), c, g, color);
}

fn item_button<'a>(blank: &TextureHandle, icon: Option<&TextureHandle>, label: &str) -> Button<'a> {
    let tex = icon.unwrap_or(blank);
    Button::image_and_text(Image::new(tex).fit_to_exact_size(vec2(ICON, ICON)), label.to_string())
}

/// Separators only between entries, never two in a row or at the ends.
fn tidy_refs(list: Vec<&Node>) -> Vec<&Node> {
    let mut out: Vec<&Node> = Vec::new();
    for n in list {
        if matches!(n, Node::Separator) && matches!(out.last(), None | Some(Node::Separator)) {
            continue;
        }
        out.push(n);
    }
    if matches!(out.last(), Some(Node::Separator)) {
        out.pop();
    }
    out
}

fn draw_refs(ui: &mut Ui, list: &[&Node], blank: &TextureHandle, from_cache: bool, pick: &mut Option<Pick>) {
    for n in list {
        draw_node(ui, n, blank, &mut Vec::new(), from_cache, pick);
    }
}

fn draw_nodes(ui: &mut Ui, list: &[Node], blank: &TextureHandle, path: &mut Vec<String>, from_cache: bool, pick: &mut Option<Pick>) {
    for n in list {
        draw_node(ui, n, blank, path, from_cache, pick);
    }
}

fn draw_node(ui: &mut Ui, n: &Node, blank: &TextureHandle, path: &mut Vec<String>, from_cache: bool, pick: &mut Option<Pick>) {
    {
        match n {
            Node::Separator => {
                ui.separator();
            }
            Node::Command { id, label, verb, enabled, icon } => {
                let r = ui.add_enabled(*enabled, item_button(blank, icon.as_ref(), label));
                if icon.is_none() {
                    glyph_on(ui, &r, glyph_for(n));
                }
                if r.clicked() {
                    let mut full = path.clone();
                    full.push(label.clone());
                    *pick = Some(Pick::Windows(WinPick { id: *id, verb: verb.clone(), path: full, from_cache }));
                }
            }
            Node::Submenu { label, enabled, icon, children } => {
                ui.add_enabled_ui(*enabled, |ui| {
                    let button = item_button(blank, icon.as_ref(), label).right_text(SubMenuButton::arrow_atom(None));
                    let (r, _) = SubMenuButton::from_button(button).ui(ui, |ui| {
                        ui.set_min_width(200.0);
                        path.push(label.clone());
                        draw_nodes(ui, children, blank, path, from_cache, pick);
                        path.pop();
                    });
                    if icon.is_none() {
                        glyph_on(ui, &r, glyph_for(n));
                    }
                });
            }
        }
    }
}

/// Windows' entries as drawable nodes: icons become textures, hidden ones are dropped.
fn nodes(ctx: &Context, entries: Vec<Entry>, hide: &[&str]) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    let texture = |icon: Option<fm_core::shellmenu::Icon>| {
        icon.map(|i| {
            let image = egui::ColorImage::from_rgba_premultiplied(i.size, &i.rgba);
            ctx.load_texture("menu-icon", image, egui::TextureOptions::LINEAR)
        })
    };
    for e in entries {
        match e {
            Entry::Separator => {
                if !matches!(out.last(), None | Some(Node::Separator)) {
                    out.push(Node::Separator);
                }
            }
            Entry::Command { id, label, verb, enabled, icon } => {
                if verb.as_deref().is_some_and(|v| hide.contains(&v)) {
                    continue;
                }
                out.push(Node::Command { id, label, verb, enabled, icon: texture(icon) });
            }
            Entry::Submenu { label, enabled, icon, children } => {
                let icon = texture(icon);
                let children = nodes(ctx, children, hide);
                if !children.is_empty() {
                    out.push(Node::Submenu { label, enabled, icon, children });
                }
            }
        }
    }
    if matches!(out.last(), Some(Node::Separator)) {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(id: u32, label: &str, verb: Option<&str>) -> Entry {
        Entry::Command { id, label: label.into(), verb: verb.map(Into::into), enabled: true, icon: None }
    }

    #[test]
    fn commands_are_found_again_by_name_or_by_labels() {
        let fresh = vec![
            cmd(40, "Open", Some("open")),
            Entry::Submenu { label: "Send to".into(), enabled: true, icon: None, children: vec![cmd(41, "Desktop (create shortcut)", None), cmd(42, "Documents", None)] },
            cmd(43, "Add to \"b.7z\"", Some("sevenzipcompressto7z")),
        ];
        // The 7-Zip label names the old file; its name still finds it.
        assert_eq!(find(&fresh, Some("sevenzipcompressto7z"), &["Add to \"a.7z\"".into()]), Some(43));
        assert_eq!(find(&fresh, None, &["Send to".into(), "Documents".into()]), Some(42));
        assert_eq!(find(&fresh, None, &["Documents".into()]), None, "labels must match the whole way");
        assert_eq!(find(&fresh, Some("print"), &["Print".into()]), None);
    }
}
