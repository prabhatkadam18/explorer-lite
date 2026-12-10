//! Dragging files onto folders inside the app: move by default, copy with Ctrl.

use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Rect, Sense, Stroke, StrokeKind, TextureId, Ui};
use fm_core::{is_within, same_path};
use std::path::{Path, PathBuf};

pub struct Drag {
    pub paths: Vec<PathBuf>,
    /// Icon of the item the drag started on, shown next to the pointer.
    pub icon: Option<TextureId>,
    pub is_dir: bool,
    /// Tab the pointer is resting on, and since when (seconds), to switch to it.
    pub hover_tab: Option<(usize, f64)>,
    /// Whether the pointer was over a tab this frame.
    pub over_tab: bool,
    /// The folder under the pointer this frame, and its name.
    pub target: Option<(PathBuf, String)>,
}

impl Drag {
    /// Can these items be dropped into `dest`?
    fn accepts(&self, dest: &Path) -> bool {
        // Not into an item being dragged, or inside one.
        if self.paths.iter().any(|p| is_within(dest, p)) {
            return false;
        }
        // Not back into the folder they all came from.
        !self.paths.iter().all(|p| p.parent().is_some_and(|par| same_path(par, dest)))
    }
}

/// Mark `rect` as a drop target for `dest`. Highlights it while hovered.
pub fn target(drag: &mut Option<Drag>, ui: &Ui, rect: Rect, dest: &Path, name: &str) {
    let Some(d) = drag.as_mut() else { return };
    if !ui.rect_contains_pointer(rect) || !d.accepts(dest) {
        return;
    }
    d.target = Some((dest.to_path_buf(), name.to_string()));
    let color = ui.visuals().hyperlink_color;
    ui.painter().rect_filled(rect.shrink(1.0), 4.0, color.gamma_multiply(0.15));
    ui.painter().rect_stroke(rect.shrink(1.0), 4.0, Stroke::new(1.5, color), StrokeKind::Inside);
}

/// The open folder itself as a drop target: used when the pointer is over the
/// file list but not over a folder row. Outlines the list instead of filling it.
pub fn target_area(drag: &mut Option<Drag>, ui: &Ui, rect: Rect, dest: &Path) {
    let Some(d) = drag.as_mut() else { return };
    if d.target.is_some() || !ui.rect_contains_pointer(rect) || !d.accepts(dest) {
        return;
    }
    d.target = Some((dest.to_path_buf(), fm_core::entry::display_name(dest)));
    let color = ui.visuals().hyperlink_color;
    ui.painter().rect_stroke(rect.shrink(1.0), 4.0, Stroke::new(2.0, color), StrokeKind::Inside);
}

/// While dragging, resting on another tab for a moment switches to it, so the
/// items can be dropped into that tab's folder. Returns true when it is time to switch.
pub fn spring_tab(drag: &mut Option<Drag>, ui: &Ui, rect: Rect, index: usize, is_active: bool) -> bool {
    const DELAY: f64 = 0.6;
    let Some(d) = drag.as_mut() else { return false };
    if !ui.rect_contains_pointer(rect) {
        return false;
    }
    d.over_tab = true;
    if is_active {
        d.hover_tab = None;
        return false;
    }
    let now = ui.input(|i| i.time);
    match d.hover_tab {
        Some((i, since)) if i == index => {
            if now - since >= DELAY {
                d.hover_tab = None;
                return true;
            }
        }
        _ => d.hover_tab = Some((index, now)),
    }
    false
}

/// Small round badge on the drag icon: an arrow for move, a plus for copy.
fn action_badge(ui: &Ui, c: egui::Pos2, mv: bool) {
    let p = ui.painter();
    let fill = if mv { Color32::from_rgb(0, 103, 192) } else { Color32::from_rgb(16, 137, 62) };
    p.circle_filled(c, 7.5, ui.visuals().window_fill);
    p.circle_filled(c, 6.5, fill);
    let s = Stroke::new(1.6, Color32::WHITE);
    if mv {
        p.line_segment([c + vec2(-3.5, 0.0), c + vec2(3.5, 0.0)], s);
        p.line_segment([c + vec2(3.5, 0.0), c + vec2(1.0, -2.5)], s);
        p.line_segment([c + vec2(3.5, 0.0), c + vec2(1.0, 2.5)], s);
    } else {
        p.line_segment([c + vec2(-3.5, 0.0), c + vec2(3.5, 0.0)], s);
        p.line_segment([c + vec2(0.0, -3.5), c + vec2(0.0, 3.5)], s);
    }
}

/// Floating label next to the pointer, and the matching cursor.
pub fn overlay(ctx: &egui::Context, d: &Drag) {
    let Some(pos) = ctx.pointer_latest_pos() else { return };
    let mv = ctx.input(|i| !i.modifiers.command);
    let n = d.paths.len();
    let what = if n == 1 {
        format!("\"{}\"", fm_core::entry::display_name(&d.paths[0]))
    } else {
        format!("{n} items")
    };
    let text = match &d.target {
        Some((_, name)) => format!("{} {what} to {name}", if mv { "Move" } else { "Copy" }),
        None => format!("{what}  ·  drop on a folder (Ctrl = copy)"),
    };
    ctx.set_cursor_icon(match (&d.target, mv) {
        (Some(_), true) => CursorIcon::Move,
        (Some(_), false) => CursorIcon::Copy,
        (None, _) => CursorIcon::Grabbing,
    });
    egui::Area::new(egui::Id::unique("drag-overlay"))
        .order(egui::Order::Tooltip)
        .fixed_pos(pos + vec2(16.0, 18.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    // The dragged item's icon; a second sheet behind it and a
                    // count badge when several items are being dragged.
                    let (r, _) = ui.allocate_exact_size(vec2(30.0, 26.0), Sense::hover());
                    let at = pos2(r.left() + 2.0, r.center().y);
                    let glyph = if d.is_dir { "📁" } else { "📄" };
                    let color = ui.visuals().text_color();
                    if n > 1 {
                        match d.icon {
                            Some(tex) => {
                                let back = Rect::from_min_size(pos2(at.x + 4.0, at.y - 11.0), vec2(16.0, 16.0));
                                ui.painter().image(tex, back, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::from_white_alpha(110));
                            }
                            None => crate::icons::draw(ui.painter(), at + vec2(4.0, -3.0), None, glyph, color, true),
                        }
                    }
                    crate::icons::draw(ui.painter(), at, d.icon, glyph, color, false);
                    if n > 1 {
                        let c = pos2(r.right() - 6.0, r.top() + 5.0);
                        let label = if n > 99 { "99+".to_string() } else { n.to_string() };
                        let w = 7.0 + 3.0 * label.len() as f32;
                        ui.painter().rect_filled(Rect::from_center_size(c, vec2(w * 2.0 - 4.0, 13.0)), 6.5, ui.visuals().hyperlink_color);
                        ui.painter().text(c, Align2::CENTER_CENTER, label, FontId::proportional(10.0), Color32::WHITE);
                    }
                    action_badge(ui, pos2(at.x + 15.0, r.bottom() - 6.0), mv);
                    ui.label(text);
                });
            });
        });
}
