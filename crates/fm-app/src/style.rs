//! Make egui look closer to Windows 11: Segoe UI, flat rows, blue selection.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::sync::Arc;

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let win = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let fonts_dir = std::path::Path::new(&win).join("Fonts");

    // Segoe UI first for text; egui's bundled emoji fonts stay as fallback for icons.
    if let Ok(bytes) = std::fs::read(fonts_dir.join("segoeui.ttf")) {
        fonts
            .font_data
            .insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".into());
    }
    // Segoe UI Symbol as a last fallback for arrows and symbols.
    if let Ok(bytes) = std::fs::read(fonts_dir.join("seguisym.ttf")) {
        fonts
            .font_data
            .insert("segoe-sym".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("segoe-sym".into());
    }
    ctx.set_fonts(fonts);
}

/// The window's colours. With glass, the window's own background is Windows'
/// blur (Acrylic) and these are see-through tints over it; without, solid.
#[derive(Clone, Copy)]
pub struct Look {
    /// The tab strip.
    pub strip: Color32,
    /// Toolbar, sidebar, preview pane: the frame around the content.
    pub panel: Color32,
    /// The rounded card holding the command bar, the file list and the item count.
    pub card: Color32,
    pub card_stroke: Color32,
    /// The active tab.
    pub tab: Color32,
    /// Sidebar icons and other highlights: the Windows accent colour, made
    /// lighter on dark backgrounds so it stays readable.
    pub accent: Color32,
}

pub fn look(dark: bool, glass: bool, accent: Option<[u8; 3]>) -> Look {
    let a = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
    let accent = match accent {
        Some(c) if dark => a(mix(c, [255, 255, 255], 0.35)),
        Some(c) => a(c),
        None if dark => Color32::from_rgb(190, 160, 255),
        None => Color32::from_rgb(110, 70, 200),
    };
    let rgba = Color32::from_rgba_unmultiplied;
    match (dark, glass) {
        // Dark enough to read on any background, light enough to see the blur.
        (true, true) => Look {
            strip: rgba(8, 8, 10, 185),
            panel: rgba(14, 14, 17, 150),
            card: rgba(255, 255, 255, 12),
            card_stroke: rgba(255, 255, 255, 30),
            tab: rgba(255, 255, 255, 34),
            accent,
        },
        (false, true) => Look {
            strip: rgba(255, 255, 255, 40),
            panel: rgba(255, 255, 255, 40),
            card: rgba(255, 255, 255, 170),
            card_stroke: rgba(0, 0, 0, 22),
            tab: rgba(255, 255, 255, 190),
            accent,
        },
        (true, false) => Look {
            strip: Color32::from_rgb(20, 20, 22),
            panel: Color32::from_rgb(27, 27, 29),
            card: Color32::from_rgb(34, 34, 37),
            card_stroke: Color32::from_rgb(50, 50, 54),
            tab: Color32::from_rgb(27, 27, 29),
            accent,
        },
        (false, false) => Look {
            strip: Color32::from_rgb(232, 232, 236),
            panel: Color32::from_rgb(243, 243, 245),
            card: Color32::WHITE,
            card_stroke: Color32::from_rgb(222, 222, 226),
            tab: Color32::from_rgb(243, 243, 245),
            accent,
        },
    }
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

pub fn apply(ctx: &egui::Context, dark: bool, look: &Look) {
    let theme = if dark { egui::Theme::Dark } else { egui::Theme::Light };
    ctx.set_theme(theme);
    ctx.style_mut_of(theme, |style| {
        style.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(18.0));
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.interact_size.y = 26.0;

        let v = &mut style.visuals;
        let link = if dark { Color32::from_rgb(76, 194, 255) } else { Color32::from_rgb(0, 95, 184) };
        v.selection.bg_fill = if dark {
            Color32::from_rgba_unmultiplied(76, 160, 255, 70)
        } else {
            Color32::from_rgba_unmultiplied(0, 110, 230, 45)
        };
        v.selection.stroke.color = if dark { Color32::WHITE } else { Color32::BLACK };
        v.hyperlink_color = link;
        // Panels let the glass show through; menus, dialogs and fields stay solid to read.
        v.panel_fill = look.panel;
        v.window_fill = if dark { Color32::from_rgb(40, 40, 43) } else { Color32::from_rgb(251, 251, 251) };
        v.extreme_bg_color = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 14) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 200) };
        v.faint_bg_color = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 6) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 8) };
        let hover = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 18) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 14) };
        let press = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 28) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 22) };
        v.widgets.inactive.weak_bg_fill = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 12) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 180) };
        v.widgets.inactive.bg_fill = v.widgets.inactive.weak_bg_fill;
        v.widgets.hovered.weak_bg_fill = hover;
        v.widgets.hovered.bg_fill = hover;
        v.widgets.active.weak_bg_fill = press;
        v.widgets.active.bg_fill = press;
        v.widgets.noninteractive.bg_stroke.color = look.card_stroke;
    });
}
/// Small glyph for a row. These come from egui's bundled emoji font.
pub fn icon_for(is_dir: bool, is_drive: bool, ext: Option<&str>) -> &'static str {
    if is_drive {
        return "🖴";
    }
    if is_dir {
        return "📁";
    }
    match ext.map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "heic") => "🖼",
        Some("mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac") => "🎵",
        Some("mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm") => "🎞",
        Some("zip" | "7z" | "rar" | "tar" | "gz" | "xz") => "📦",
        Some("exe" | "msi" | "bat" | "cmd" | "ps1") => "⚙",
        Some("pdf") => "📕",
        Some("lnk" | "url") => "🔗",
        _ => "📄",
    }
}
