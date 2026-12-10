//! Shell thumbnails as egui textures: requested for what is on screen,
//! cached, and dropped again when the cache gets large.

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, Vec2};
use fm_core::thumbs::{bucket, ThumbLoader};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Thumbnail memory kept before the least recently used are dropped (bytes).
/// By size, not count: big grid pictures are many times the size of small ones.
const MAX_BYTES: usize = 128 * 1024 * 1024;

struct Entry {
    tex: TextureHandle,
    bytes: usize,
    /// File modified time when the thumbnail was made, to notice edits.
    modified: Option<SystemTime>,
    last_used: u64,
}

pub struct ThumbCache {
    loader: ThumbLoader,
    textures: HashMap<(PathBuf, u32), Entry>,
    /// Asked for, with the modified time at the time of asking.
    pending: HashMap<(PathBuf, u32), Option<SystemTime>>,
    /// Items with no image at all (unreadable): not asked for again.
    failed: HashSet<(PathBuf, u32)>,
    frame: u64,
    /// Total size of the textures kept.
    bytes: usize,
}

impl ThumbCache {
    pub fn new() -> ThumbCache {
        ThumbCache {
            // Pictures are decoded by Windows, one per thread: use half the
            // processor's threads, between 2 and 6, so the window stays smooth.
            loader: ThumbLoader::new(std::thread::available_parallelism().map_or(3, |n| (n.get() / 2).clamp(2, 6))),
            textures: HashMap::new(),
            pending: HashMap::new(),
            failed: HashSet::new(),
            frame: 0,
            bytes: 0,
        }
    }

    /// Upload finished thumbnails. Returns true while some are still coming.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        self.frame += 1;
        while let Ok(t) = self.loader.rx.try_recv() {
            let key = (t.path, t.size);
            let modified = self.pending.remove(&key).flatten();
            match t.image {
                Some(img) => {
                    let image = if img.premultiplied {
                        ColorImage::from_rgba_premultiplied([img.width, img.height], &img.rgba)
                    } else {
                        ColorImage::from_rgba_unmultiplied([img.width, img.height], &img.rgba)
                    };
                    let name = format!("thumb:{}:{}", key.0.display(), key.1);
                    let bytes = img.width * img.height * 4;
                    let tex = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
                    self.bytes += bytes;
                    if let Some(old) = self.textures.insert(key, Entry { tex, bytes, modified, last_used: self.frame }) {
                        self.bytes -= old.bytes;
                    }
                }
                None => {
                    self.failed.insert(key);
                }
            }
        }
        if self.bytes > MAX_BYTES {
            // Drop the least recently shown until three quarters of the budget is left.
            let mut by_age: Vec<_> = self.textures.iter().map(|(k, e)| (e.last_used, k.clone())).collect();
            by_age.sort_by_key(|(used, _)| *used);
            for (_, k) in by_age {
                if self.bytes <= MAX_BYTES * 3 / 4 {
                    break;
                }
                if let Some(e) = self.textures.remove(&k) {
                    self.bytes -= e.bytes;
                }
            }
        }
        !self.pending.is_empty()
    }

    /// The thumbnail for `path` at about `pixels` wide, and its size in pixels.
    /// Asks for it (or a fresh one, if the file changed) when needed; until it
    /// arrives, a smaller one already made is returned if there is one.
    pub fn get(&mut self, path: &Path, pixels: f32, modified: Option<SystemTime>) -> Option<(TextureId, Vec2)> {
        let size = bucket(pixels);
        let key = (path.to_path_buf(), size);
        let frame = self.frame;
        let fresh = match self.textures.get_mut(&key) {
            Some(e) => {
                e.last_used = frame;
                e.modified == modified
            }
            None => false,
        };
        if !fresh && !self.failed.contains(&key) && !self.pending.contains_key(&key) {
            self.loader.request(path, size);
            self.pending.insert(key.clone(), modified);
        }
        if let Some(e) = self.textures.get(&key) {
            return Some((e.tex.id(), e.tex.resolution_vec2()));
        }
        // Meanwhile: any other size already made for this file.
        fm_core::thumbs::BUCKETS.iter().rev().find_map(|&b| {
            self.textures.get(&(path.to_path_buf(), b)).map(|e| (e.tex.id(), e.tex.resolution_vec2()))
        })
    }

    /// Forget everything (F5), so changed files are made again.
    pub fn clear(&mut self) {
        self.textures.clear();
        self.bytes = 0;
        self.failed.clear();
    }
}

/// `image` scaled to fit inside `area`, keeping its shape, centred.
pub fn fit(area: egui::Rect, image: Vec2) -> egui::Rect {
    if image.x <= 0.0 || image.y <= 0.0 {
        return area;
    }
    let scale = (area.width() / image.x).min(area.height() / image.y);
    egui::Rect::from_center_size(area.center(), image * scale)
}
