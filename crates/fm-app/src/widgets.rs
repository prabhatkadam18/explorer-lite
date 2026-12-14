//! Hand-drawn toolbar icons and Firefox-style tabs. Icons are drawn as
//! vector lines so they look the same at any DPI and do not depend on fonts.

use eframe::egui::{self, pos2, vec2, Color32, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextureId, Ui};

pub const NAV_BUTTON: egui::Vec2 = egui::Vec2 { x: 34.0, y: 30.0 };
const ICON_STROKE: f32 = 2.0;

#[derive(Clone, Copy)]
pub enum NavIcon {
    Back,
    Forward,
    Up,
    Refresh,
}

/// A square toolbar button with a line-drawn icon. All are the same size.
pub fn nav_button(ui: &mut Ui, icon: NavIcon, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(NAV_BUTTON, sense);
    let name = match icon {
        NavIcon::Back => "Back",
        NavIcon::Forward => "Forward",
        NavIcon::Up => "Up",
        NavIcon::Refresh => "Refresh",
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let v = ui.visuals();
    if enabled && resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, 6.0, v.widgets.active.weak_bg_fill);
    } else if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, v.widgets.hovered.weak_bg_fill);
    }
    let color = if enabled { v.strong_text_color() } else { v.weak_text_color().gamma_multiply(0.6) };
    draw_icon(ui.painter(), rect.center(), icon, Stroke::new(ICON_STROKE, color));
    resp
}

fn draw_icon(p: &egui::Painter, c: Pos2, icon: NavIcon, s: Stroke) {
    const L: f32 = 7.0; // half length of the shaft
    const H: f32 = 5.0; // arrow head size
    match icon {
        NavIcon::Back => arrow(p, c, vec2(-1.0, 0.0), L, H, s),
        NavIcon::Forward => arrow(p, c, vec2(1.0, 0.0), L, H, s),
        NavIcon::Up => arrow(p, c, vec2(0.0, -1.0), L, H, s),
        NavIcon::Refresh => {
            // A clockwise ring with the gap at the top right and a solid head,
            // like the Windows 11 refresh symbol.
            let r = 6.0;
            let start = -45.0_f32.to_radians();
            let end = 255.0_f32.to_radians();
            let pts: Vec<Pos2> = (0..=32)
                .map(|i| {
                    let a = start + (end - start) * i as f32 / 32.0;
                    c + vec2(a.cos(), a.sin()) * r
                })
                .collect();
            p.add(Shape::line(pts, s));
            let tip_base = c + vec2(end.cos(), end.sin()) * r;
            let t = vec2(-end.sin(), end.cos()); // direction of travel
            let n = vec2(-t.y, t.x);
            p.add(Shape::convex_polygon(
                vec![tip_base + t * 4.0, tip_base - t * 1.0 + n * 3.6, tip_base - t * 1.0 - n * 3.6],
                s.color,
                Stroke::NONE,
            ));
        }
    }
}

fn arrow(p: &egui::Painter, c: Pos2, dir: egui::Vec2, half: f32, head: f32, s: Stroke) {
    let tip = c + dir * half;
    let tail = c - dir * half;
    let n = vec2(-dir.y, dir.x);
    p.line_segment([tail, tip], s);
    p.add(Shape::line(vec![tip - dir * head + n * head, tip, tip - dir * head - n * head], s));
}

/// A small "x" or "+" drawn with lines.
pub fn cross(p: &egui::Painter, c: Pos2, size: f32, plus: bool, s: Stroke) {
    if plus {
        p.line_segment([c - vec2(size, 0.0), c + vec2(size, 0.0)], s);
        p.line_segment([c - vec2(0.0, size), c + vec2(0.0, size)], s);
    } else {
        p.line_segment([c - vec2(size, size), c + vec2(size, size)], s);
        p.line_segment([c + vec2(-size, size), c + vec2(size, -size)], s);
    }
}

pub struct TabOutput {
    pub clicked: bool,
    pub close: bool,
    pub rect: Rect,
    /// For the tab's right-click menu.
    pub response: Response,
}

pub struct TabLook<'a> {
    pub title: &'a str,
    pub tooltip: &'a str,
    pub icon: Option<TextureId>,
    pub glyph: &'a str,
    pub active: bool,
    /// Draw a divider on the right (between two inactive tabs).
    pub divider: bool,
}

pub const TAB_H: f32 = 34.0;

/// One tab: rounded card when active, flat with hover otherwise (like Firefox).
pub fn tab(ui: &mut Ui, id: egui::Id, width: f32, look: TabLook<'_>, active_fill: Color32, strip_fill: Color32) -> TabOutput {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, TAB_H), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, look.active, look.title));
    let resp = resp.on_hover_text(look.tooltip);
    let v = ui.visuals().clone();
    let painter = ui.painter();
    let card = rect.shrink2(vec2(2.0, 3.0));

    if look.active {
        // Solid tab: a soft shadow under the card. See-through (glass) tab: a
        // shadow would show through it, so a thin light outline instead.
        let solid = active_fill.a() == 255;
        if solid {
            painter.rect_filled(card.translate(vec2(0.0, 1.0)), 7.0, Color32::from_black_alpha(if v.dark_mode { 90 } else { 28 }));
        }
        painter.rect_filled(card, 7.0, active_fill);
        let edge = if solid { Color32::from_black_alpha(if v.dark_mode { 60 } else { 18 }) } else { v.widgets.noninteractive.bg_stroke.color };
        painter.rect_stroke(card, 7.0, Stroke::new(1.0, edge), StrokeKind::Inside);
    } else if resp.hovered() {
        painter.rect_filled(card, 7.0, v.widgets.hovered.weak_bg_fill);
    } else if look.divider {
        let x = rect.right() - 0.5;
        painter.line_segment(
            [pos2(x, rect.top() + 10.0), pos2(x, rect.bottom() - 10.0)],
            Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color),
        );
    }

    let y = card.center().y;
    let text_color = if look.active { v.strong_text_color() } else { v.text_color() };
    crate::icons::draw(painter, pos2(card.left() + 10.0, y), look.icon, look.glyph, text_color, false);

    // Close button: on the active tab, and on others while hovered (if there is room).
    let show_close = look.active || (resp.hovered() && width > 90.0);
    let close_rect = Rect::from_center_size(pos2(card.right() - 15.0, y), vec2(20.0, 20.0));
    let text_right = if show_close { close_rect.left() - 4.0 } else { card.right() - 8.0 };
    let text_rect = Rect::from_min_max(pos2(card.left() + 34.0, card.top()), pos2(text_right, card.bottom()));
    let galley = painter.layout_no_wrap(look.title.to_string(), FontId::proportional(13.5), text_color);
    let tp = ui.painter_at(text_rect);
    tp.galley(pos2(text_rect.left(), y - galley.size().y / 2.0), galley.clone(), text_color);
    // Fade long titles out at the right edge instead of cutting them hard.
    if galley.size().x > text_rect.width() {
        let bg = if look.active {
            active_fill
        } else if resp.hovered() {
            v.widgets.hovered.weak_bg_fill
        } else {
            strip_fill
        };
        let fade = Rect::from_min_max(pos2((text_rect.right() - 20.0).max(text_rect.left()), text_rect.top()), text_rect.max);
        let mut mesh = egui::Mesh::default();
        let clear = Color32::TRANSPARENT;
        mesh.colored_vertex(fade.left_top(), clear);
        mesh.colored_vertex(fade.right_top(), bg);
        mesh.colored_vertex(fade.right_bottom(), bg);
        mesh.colored_vertex(fade.left_bottom(), clear);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        tp.add(Shape::mesh(mesh));
    }

    let mut close = false;
    if show_close {
        let cr = ui.interact(close_rect, id.with("close"), Sense::click());
        cr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Close {}", look.title)));
        if cr.hovered() {
            painter.rect_filled(close_rect, 4.0, v.widgets.hovered.bg_fill);
        }
        cross(painter, close_rect.center(), 4.0, false, Stroke::new(1.6, text_color));
        close = cr.clicked();
    }

    TabOutput {
        clicked: resp.clicked() && !close,
        close: close || resp.middle_clicked(),
        rect,
        response: resp,
    }
}

/// The "+" new-tab button, same height as tabs.
pub fn new_tab_button(ui: &mut Ui) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(TAB_H, TAB_H), Sense::click());
    let r = rect.shrink(4.0);
    if resp.hovered() {
        ui.painter().rect_filled(r, 7.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    cross(ui.painter(), r.center(), 6.0, true, Stroke::new(1.8, ui.visuals().strong_text_color()));
    resp
}

#[derive(Clone, Copy, PartialEq)]
pub enum WindowButton {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// Caption buttons in the Windows 11 style (46 px wide, flat, red close).
pub fn paint_window_button(ui: &Ui, rect: Rect, kind: WindowButton, hovered: bool, pressed: bool) {
    let v = ui.visuals();
    let p = ui.painter();
    let close = kind == WindowButton::Close;
    let bg = match (close, hovered, pressed) {
        (true, true, false) => Some(Color32::from_rgb(196, 43, 28)),
        (true, _, true) => Some(Color32::from_rgb(200, 64, 50)),
        (false, true, false) => Some(v.widgets.hovered.weak_bg_fill),
        (false, _, true) => Some(v.widgets.active.weak_bg_fill),
        _ => None,
    };
    if let Some(bg) = bg {
        p.rect_filled(rect, 0.0, bg);
    }
    let color = if close && (hovered || pressed) { Color32::WHITE } else { v.strong_text_color() };
    let s = Stroke::new(1.0, color);
    let c = rect.center();
    let h = 5.0;
    match kind {
        WindowButton::Minimize => {
            p.line_segment([c + vec2(-h, 0.0), c + vec2(h, 0.0)], s);
        }
        WindowButton::Maximize => {
            p.rect_stroke(Rect::from_center_size(c, vec2(2.0 * h, 2.0 * h)), 1.5, s, StrokeKind::Middle);
        }
        WindowButton::Restore => {
            let front = Rect::from_center_size(c + vec2(-1.0, 1.0), vec2(8.0, 8.0));
            p.rect_stroke(front, 1.5, s, StrokeKind::Middle);
            // Back window: only the parts not hidden by the front one.
            let b = front.translate(vec2(2.5, -2.5));
            p.line_segment([pos2(b.left(), b.top()), pos2(b.right(), b.top())], s);
            p.line_segment([pos2(b.right(), b.top()), pos2(b.right(), b.bottom())], s);
        }
        WindowButton::Close => {
            cross(p, c, h, false, Stroke::new(1.1, color));
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum BarIcon {
    NewFolder,
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    Undo,
    Redo,
    Properties,
    View,
    DetailsView,
    GridView,
    PreviewPane,
}

impl BarIcon {
    /// What the button is called (for screen readers and tests).
    pub fn name(self) -> &'static str {
        match self {
            BarIcon::NewFolder => "New folder",
            BarIcon::Cut => "Cut",
            BarIcon::Copy => "Copy",
            BarIcon::Paste => "Paste",
            BarIcon::Rename => "Rename",
            BarIcon::Delete => "Delete",
            BarIcon::Undo => "Undo",
            BarIcon::Redo => "Redo",
            BarIcon::Properties => "Properties",
            BarIcon::View => "View options",
            BarIcon::DetailsView => "Details view",
            BarIcon::GridView => "Grid view",
            BarIcon::PreviewPane => "Preview pane",
        }
    }
}

/// A command-bar button with a line-drawn icon: 34x30, no frame until hovered.
/// Drawn as vectors so every icon has the same weight and stays sharp at any scale.
pub fn bar_button(ui: &mut Ui, icon: BarIcon, enabled: bool) -> Response {
    bar_button_inner(ui, icon, enabled, false)
}

/// A command-bar button that stays highlighted while its option is on.
pub fn bar_toggle(ui: &mut Ui, icon: BarIcon, on: bool) -> Response {
    bar_button_inner(ui, icon, true, on)
}

fn bar_button_inner(ui: &mut Ui, icon: BarIcon, enabled: bool, on: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 30.0), sense);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, icon.name()));
    let v = ui.visuals();
    let bg = if on {
        Some(v.selection.bg_fill)
    } else if enabled && resp.is_pointer_button_down_on() {
        Some(v.widgets.active.weak_bg_fill)
    } else if enabled && resp.hovered() {
        Some(v.widgets.hovered.weak_bg_fill)
    } else {
        None
    };
    if let Some(bg) = bg {
        ui.painter().rect_filled(rect, 6.0, bg);
    }
    let color = if enabled { v.strong_text_color().gamma_multiply(0.85) } else { v.weak_text_color().gamma_multiply(0.6) };
    // What is behind the icon, for parts that cover other parts.
    let behind = bg.unwrap_or(v.panel_fill);
    draw_bar_icon(ui.painter(), rect.center(), icon, Stroke::new(1.6, color), behind);
    resp
}

fn draw_bar_icon(p: &egui::Painter, c: Pos2, icon: BarIcon, s: Stroke, behind: Color32) {
    let at = |x: f32, y: f32| c + vec2(x, y);
    let line = |pts: &[(f32, f32)]| p.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s));
    let closed = |pts: &[(f32, f32)]| p.add(Shape::closed_line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s));
    let arc = |cx: f32, cy: f32, r: f32, from_deg: f32, to_deg: f32| {
        let n = 14;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = (from_deg + (to_deg - from_deg) * i as f32 / n as f32).to_radians();
                at(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        p.add(Shape::line(pts, s))
    };
    match icon {
        BarIcon::NewFolder => {
            closed(&[(-7.0, -5.5), (-2.5, -5.5), (-0.5, -3.5), (7.0, -3.5), (7.0, 5.5), (-7.0, 5.5)]);
            line(&[(-2.5, 1.0), (2.5, 1.0)]);
            line(&[(0.0, -1.5), (0.0, 3.5)]);
        }
        BarIcon::Cut => {
            p.circle_stroke(at(-4.0, 4.5), 2.3, s);
            p.circle_stroke(at(4.0, 4.5), 2.3, s);
            line(&[(-2.6, 2.7), (4.0, -7.0)]);
            line(&[(2.6, 2.7), (-4.0, -7.0)]);
        }
        BarIcon::Copy => {
            let sheet = vec2(9.0, 11.0);
            let back = Rect::from_center_size(at(2.5, -2.5), sheet);
            let front = Rect::from_center_size(at(-2.5, 2.5), sheet);
            p.rect_stroke(back, 2.0, s, StrokeKind::Middle);
            // The front sheet hides the part of the back one behind it.
            p.rect_filled(front, 2.0, behind);
            p.rect_stroke(front, 2.0, s, StrokeKind::Middle);
        }
        BarIcon::Paste => {
            p.rect_stroke(Rect::from_min_max(at(-5.5, -5.0), at(5.5, 7.0)), 2.0, s, StrokeKind::Middle);
            let clip = Rect::from_min_max(at(-2.8, -7.5), at(2.8, -3.5));
            p.rect_filled(clip, 1.5, behind);
            p.rect_stroke(clip, 1.5, s, StrokeKind::Middle);
            line(&[(-2.5, 0.5), (2.5, 0.5)]);
            line(&[(-2.5, 3.5), (2.5, 3.5)]);
        }
        BarIcon::Rename => {
            // A pencil, tip at the bottom left.
            closed(&[(-7.0, 7.0), (-6.0, 2.5), (2.5, -6.0), (6.0, -2.5), (-2.5, 6.0)]);
            line(&[(-6.0, 2.5), (-2.5, 6.0)]);
            line(&[(0.5, -4.0), (4.0, -0.5)]);
        }
        BarIcon::Delete => {
            line(&[(-6.5, -4.5), (6.5, -4.5)]);
            line(&[(-2.2, -4.5), (-2.2, -7.0), (2.2, -7.0), (2.2, -4.5)]);
            line(&[(-4.8, -4.5), (-4.0, 7.0), (4.0, 7.0), (4.8, -4.5)]);
            line(&[(-1.6, -1.5), (-1.6, 4.0)]);
            line(&[(1.6, -1.5), (1.6, 4.0)]);
        }
        BarIcon::Undo | BarIcon::Redo => {
            // An arrow that leaves to one side and curls back underneath.
            let m = if icon == BarIcon::Undo { 1.0 } else { -1.0 };
            line(&[(-6.5 * m, -2.0), (2.0 * m, -2.0)]);
            if m > 0.0 {
                arc(2.0, 1.75, 3.75, -90.0, 90.0);
            } else {
                arc(-2.0, 1.75, 3.75, 270.0, 90.0);
            }
            line(&[(2.0 * m, 5.5), (-3.0 * m, 5.5)]);
            line(&[(-3.5 * m, -5.0), (-6.5 * m, -2.0), (-3.5 * m, 1.0)]);
        }
        BarIcon::Properties => {
            p.circle_stroke(c, 7.0, s);
            p.circle_filled(at(0.0, -3.4), 1.1, s.color);
            line(&[(0.0, -0.8), (0.0, 4.0)]);
        }
        BarIcon::View => {
            // An eye: two shallow arcs and a pupil.
            let lid = |sign: f32| {
                let n = 14;
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let t = i as f32 / n as f32;
                        at(-7.5 + 15.0 * t, sign * 4.8 * (std::f32::consts::PI * t).sin())
                    })
                    .collect();
                p.add(Shape::line(pts, s))
            };
            lid(-1.0);
            lid(1.0);
            p.circle_stroke(c, 2.3, s);
        }
        BarIcon::DetailsView => {
            // Rows: a small square and a line each.
            for y in [-5.0, 0.0, 5.0] {
                p.rect_stroke(Rect::from_center_size(at(-5.0, y), vec2(2.6, 2.6)), 0.5, s, StrokeKind::Middle);
                line(&[(-1.5, y), (7.0, y)]);
            }
        }
        BarIcon::GridView => {
            for (x, y) in [(-3.6, -3.6), (3.6, -3.6), (-3.6, 3.6), (3.6, 3.6)] {
                p.rect_stroke(Rect::from_center_size(at(x, y), vec2(5.6, 5.6)), 1.2, s, StrokeKind::Middle);
            }
        }
        BarIcon::PreviewPane => {
            p.rect_stroke(Rect::from_center_size(c, vec2(15.0, 12.0)), 2.0, s, StrokeKind::Middle);
            line(&[(2.0, -6.0), (2.0, 6.0)]);
            line(&[(3.8, -2.5), (5.6, -2.5)]);
            line(&[(3.8, 0.5), (5.6, 0.5)]);
        }
    }
}

/// A real close button for in-app windows: a 32x28 box that is the click
/// target, highlighted red on hover like a Windows close button.
pub fn close_button(ui: &mut Ui) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 28.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close"));
    let v = ui.visuals();
    let (bg, fg) = if resp.is_pointer_button_down_on() {
        (Some(Color32::from_rgb(200, 64, 50)), Color32::WHITE)
    } else if resp.hovered() {
        (Some(Color32::from_rgb(196, 43, 28)), Color32::WHITE)
    } else {
        (None, v.text_color())
    };
    if let Some(bg) = bg {
        ui.painter().rect_filled(rect, 5.0, bg);
    }
    cross(ui.painter(), rect.center(), 5.0, false, Stroke::new(1.5, fg));
    resp.on_hover_text("Close")
}

/// Line-drawn sidebar icons, in the accent colour.
#[derive(Clone, Copy, PartialEq)]
pub enum SideIcon {
    Home,
    Recent,
    Folder,
    ThisPc,
    Drive,
    Settings,
}

/// Draw a sidebar icon centred on `c` (about 16 points square).
pub fn draw_side_icon(p: &egui::Painter, c: Pos2, icon: SideIcon, color: Color32) {
    let s = Stroke::new(1.4, color);
    let at = |x: f32, y: f32| c + vec2(x, y);
    let line = |pts: &[(f32, f32)]| p.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s));
    let closed = |pts: &[(f32, f32)]| p.add(Shape::closed_line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s));
    match icon {
        SideIcon::Folder => {
            closed(&[(-7.0, -5.0), (-2.5, -5.0), (-0.8, -3.3), (7.0, -3.3), (7.0, 5.5), (-7.0, 5.5)]);
            line(&[(-7.0, -1.0), (7.0, -1.0)]);
        }
        SideIcon::Home => {
            line(&[(-7.5, 0.0), (0.0, -6.5), (7.5, 0.0)]);
            line(&[(-5.0, -2.0), (-5.0, 6.0), (5.0, 6.0), (5.0, -2.0)]);
            line(&[(-1.6, 6.0), (-1.6, 2.0), (1.6, 2.0), (1.6, 6.0)]);
        }
        SideIcon::Recent => {
            p.circle_stroke(c, 6.8, s);
            line(&[(0.0, -3.8), (0.0, 0.0), (2.8, 1.8)]);
        }
        SideIcon::ThisPc => {
            closed(&[(-7.5, -5.5), (7.5, -5.5), (7.5, 3.0), (-7.5, 3.0)]);
            line(&[(0.0, 3.0), (0.0, 6.0)]);
            line(&[(-3.5, 6.5), (3.5, 6.5)]);
        }
        SideIcon::Drive => {
            closed(&[(-7.5, -3.0), (7.5, -3.0), (7.5, 4.0), (-7.5, 4.0)]);
            line(&[(-7.5, 0.0), (7.5, 0.0)]);
            p.circle_filled(at(4.8, 2.0), 0.9, color);
        }
        SideIcon::Settings => {
            p.circle_stroke(c, 2.4, s);
            p.circle_stroke(c, 5.2, s);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let (sn, cs) = a.sin_cos();
                p.line_segment([at(cs * 5.2, sn * 5.2), at(cs * 7.4, sn * 7.4)], Stroke::new(2.0, color));
            }
        }
    }
}

/// The button that shows or hides the sidebar: a window with a side panel.
pub fn sidebar_toggle(ui: &mut Ui, size: egui::Vec2, on: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, "Sidebar"));
    let v = ui.visuals();
    if resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, 6.0, v.widgets.active.weak_bg_fill);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, v.widgets.hovered.weak_bg_fill);
    }
    let c = rect.center();
    let color = v.strong_text_color().gamma_multiply(0.85);
    let s = Stroke::new(1.4, color);
    let r = Rect::from_center_size(c, vec2(15.0, 12.0));
    ui.painter().rect_stroke(r, 2.0, s, StrokeKind::Middle);
    let x = r.left() + 5.0;
    ui.painter().line_segment([pos2(x, r.top()), pos2(x, r.bottom())], s);
    if on {
        ui.painter().rect_filled(Rect::from_min_max(r.min, pos2(x, r.bottom())).shrink(1.5), 0.5, color.gamma_multiply(0.5));
    }
    resp
}
