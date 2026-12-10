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

pub fn apply(ctx: &egui::Context, dark: bool) {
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
        let accent = if dark {
            Color32::from_rgb(76, 194, 255)
        } else {
            Color32::from_rgb(0, 95, 184)
        };
        v.selection.bg_fill = if dark {
            Color32::from_rgb(0, 72, 120)
        } else {
            Color32::from_rgb(204, 232, 255)
        };
        v.selection.stroke.color = if dark { Color32::WHITE } else { Color32::BLACK };
        v.hyperlink_color = accent;
        if !dark {
            v.panel_fill = Color32::from_rgb(249, 249, 249);
            v.window_fill = Color32::WHITE;
            v.extreme_bg_color = Color32::WHITE;
        }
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

/// Background of the tab strip; the active tab and the toolbar use `panel_fill`.
pub fn tab_strip_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(20, 20, 22)
    } else {
        Color32::from_rgb(232, 232, 236)
    }
}
