//! Turns shell icons from `fm_core::icons` into egui textures, with a cache.

use eframe::egui::{self, pos2, vec2, Align2, Color32, ColorImage, FontId, Painter, Rect, TextureHandle, TextureId};
use fm_core::icons::{key_for, IconKey, IconLoader};
use fm_core::path_key;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const ICON_SIZE: f32 = 16.0;

pub struct IconCache {
    loader: IconLoader,
    textures: HashMap<IconKey, TextureHandle>,
    pending: usize,
    /// Folders that have their own icon (Desktop, Downloads, ...), by `path_key`.
    special_dirs: HashSet<String>,
}

impl IconCache {
    pub fn new<'a>(special_dirs: impl IntoIterator<Item = &'a Path>) -> IconCache {
        IconCache {
            loader: IconLoader::new(),
            textures: HashMap::new(),
            pending: 0,
            special_dirs: special_dirs.into_iter().map(path_key).collect(),
        }
    }

    /// Ask ahead of time for the icons every window shows: folders, plain
    /// files, and the sidebar's folders (Desktop, Downloads, ...).
    pub fn warm<'a>(&mut self, sidebar: impl IntoIterator<Item = &'a Path>) {
        for key in [IconKey::Folder, IconKey::NoExt] {
            if self.loader.request(&key) {
                self.pending += 1;
            }
        }
        for p in sidebar {
            self.for_item(p, true, false);
        }
    }

    /// Upload finished icons. Returns true while some are still loading.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        while let Ok((key, img)) = self.loader.rx.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            if let Some(img) = img {
                let image = ColorImage::from_rgba_unmultiplied([img.width, img.height], &img.rgba);
                let tex = ctx.load_texture(format!("icon:{key:?}"), image, egui::TextureOptions::LINEAR);
                self.textures.insert(key, tex);
            }
        }
        self.pending > 0
    }

    /// The icon for an item, or None while it loads (or if Windows has none).
    pub fn for_item(&mut self, path: &Path, is_dir: bool, is_drive: bool) -> Option<TextureId> {
        let own = is_drive || (is_dir && self.special_dirs.contains(&path_key(path)));
        let key = key_for(path, is_dir, own);
        if let Some(t) = self.textures.get(&key) {
            return Some(t.id());
        }
        if self.loader.request(&key) {
            self.pending += 1;
        }
        None
    }

    /// Fetch per-item icons again (programs and shortcuts may have changed).
    pub fn refresh(&mut self) {
        self.loader.forget_paths();
    }
}

/// Draw a shell icon, or the glyph while it is not available.
pub fn draw(painter: &Painter, left_center: egui::Pos2, tex: Option<TextureId>, glyph: &str, glyph_color: Color32, faded: bool) {
    match tex {
        Some(id) => {
            let rect = Rect::from_min_size(
                pos2(left_center.x, left_center.y - ICON_SIZE / 2.0),
                vec2(ICON_SIZE, ICON_SIZE),
            );
            let tint = if faded { Color32::from_white_alpha(130) } else { Color32::WHITE };
            painter.image(id, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
        }
        None => {
            let color = if faded { glyph_color.gamma_multiply(0.55) } else { glyph_color };
            painter.text(left_center, Align2::LEFT_CENTER, glyph, FontId::proportional(14.0), color);
        }
    }
}
