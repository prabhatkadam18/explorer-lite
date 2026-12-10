//! Windows shell icons as RGBA pixels, loaded on a worker thread.
//!
//! Most files share one icon per extension, looked up without touching the
//! disk. Items whose icon is their own (programs, shortcuts, drives, special
//! folders) are looked up by path.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IconKey {
    Folder,
    NoExt,
    Ext(String),
    Path(PathBuf),
}

/// Pixels of one icon, RGBA, not premultiplied.
pub struct IconImage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Extensions whose icon comes from the file itself.
const OWN_ICON_EXTS: [&str; 10] = ["exe", "lnk", "ico", "url", "scr", "cpl", "msc", "appref-ms", "cur", "ani"];

/// Pick the cache key for an item. `own_icon` asks for a per-path lookup
/// (drives, Desktop, Downloads and other folders with custom icons).
pub fn key_for(path: &Path, is_dir: bool, own_icon: bool) -> IconKey {
    if own_icon {
        return IconKey::Path(path.to_path_buf());
    }
    if is_dir {
        return IconKey::Folder;
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|e| !e.is_empty());
    match ext {
        Some(e) if OWN_ICON_EXTS.contains(&e.as_str()) => IconKey::Path(path.to_path_buf()),
        Some(e) => IconKey::Ext(e),
        None => IconKey::NoExt,
    }
}

/// Loads icons in the background. Each key is requested at most once.
pub struct IconLoader {
    tx: Sender<IconKey>,
    pub rx: Receiver<(IconKey, Option<IconImage>)>,
    requested: HashSet<IconKey>,
}

impl Default for IconLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl IconLoader {
    pub fn new() -> IconLoader {
        let (req_tx, req_rx) = channel::<IconKey>();
        let (res_tx, res_rx) = channel();
        thread::spawn(move || {
            imp::init_thread();
            while let Ok(key) = req_rx.recv() {
                let img = imp::load(&key);
                if res_tx.send((key, img)).is_err() {
                    break;
                }
            }
        });
        IconLoader { tx: req_tx, rx: res_rx, requested: HashSet::new() }
    }

    /// Ask for an icon. Returns false if it was already asked for.
    pub fn request(&mut self, key: &IconKey) -> bool {
        if self.requested.contains(key) {
            return false;
        }
        self.requested.insert(key.clone());
        let _ = self.tx.send(key.clone());
        true
    }

    /// Forget a per-path icon so it is fetched again (e.g. after F5).
    pub fn forget_paths(&mut self) {
        self.requested.retain(|k| !matches!(k, IconKey::Path(_)));
    }
}

/// Load one icon on the calling thread. On Windows the thread should have
/// COM initialized; `IconLoader` takes care of that.
pub fn load_now(key: &IconKey) -> Option<IconImage> {
    imp::load(key)
}

#[cfg(windows)]
mod imp {
    use super::{IconImage, IconKey};
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    };
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ADDOVERLAYS, SHGFI_ICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

    pub fn init_thread() {
        // SAFETY: plain COM initialization for this worker thread.
        unsafe {
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        }
    }

    pub fn load(key: &IconKey) -> Option<IconImage> {
        let (path, attrs, extra) = match key {
            IconKey::Folder => ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY, SHGFI_USEFILEATTRIBUTES),
            IconKey::NoExt => ("file".to_string(), FILE_ATTRIBUTE_NORMAL, SHGFI_USEFILEATTRIBUTES),
            IconKey::Ext(e) => (format!("file.{e}"), FILE_ATTRIBUTE_NORMAL, SHGFI_USEFILEATTRIBUTES),
            IconKey::Path(p) => (p.to_string_lossy().into_owned(), 0, SHGFI_ADDOVERLAYS),
        };
        let wide: Vec<u16> = std::ffi::OsStr::new(&path).encode_wide().chain(Some(0)).collect();
        let mut info = SHFILEINFOW::default();
        // SAFETY: `wide` is NUL-terminated and `info` is a valid out-pointer of the stated size.
        let ok = unsafe {
            SHGetFileInfoW(
                wide.as_ptr(),
                attrs,
                &mut info,
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_SMALLICON | extra,
            )
        };
        if ok == 0 || info.hIcon.is_null() {
            return None;
        }
        // SAFETY: hIcon is a valid icon we own and must destroy.
        unsafe {
            let img = hicon_to_rgba(info.hIcon);
            DestroyIcon(info.hIcon);
            img
        }
    }

    unsafe fn hicon_to_rgba(hicon: HICON) -> Option<IconImage> {
        let mut ii = ICONINFO::default();
        if GetIconInfo(hicon, &mut ii) == 0 {
            return None;
        }
        let result = (|| {
            if ii.hbmColor.is_null() {
                return None; // monochrome icon: rare, use the fallback glyph
            }
            let mut bm = BITMAP::default();
            if GetObjectW(ii.hbmColor, size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut c_void) == 0 {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            if w <= 0 || h <= 0 || w > 256 || h > 256 {
                return None;
            }
            let dc = CreateCompatibleDC(null_mut());
            let mut px = read_bits(dc, ii.hbmColor, w, h);
            // Old icons carry no alpha channel: take transparency from the mask.
            if px.as_ref().is_some_and(|p| p.chunks_exact(4).all(|c| c[3] == 0)) {
                if let (Some(p), Some(mask)) = (px.as_mut(), read_bits(dc, ii.hbmMask, w, h)) {
                    for (c, m) in p.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                        c[3] = if m[0] == 0 { 255 } else { 0 };
                    }
                }
            }
            DeleteDC(dc);
            let mut px = px?;
            for c in px.chunks_exact_mut(4) {
                c.swap(0, 2); // BGRA -> RGBA
            }
            Some(IconImage { width: w as usize, height: h as usize, rgba: px })
        })();
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor);
        }
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask);
        }
        result
    }

    /// 32-bit top-down BGRA pixels of a bitmap.
    unsafe fn read_bits(dc: HDC, bmp: HBITMAP, w: i32, h: i32) -> Option<Vec<u8>> {
        if bmp.is_null() {
            return None;
        }
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(dc, bmp, 0, h as u32, px.as_mut_ptr() as *mut c_void, &mut bi, DIB_RGB_COLORS);
        if lines == 0 {
            None
        } else {
            Some(px)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{IconImage, IconKey};
    pub fn init_thread() {}
    pub fn load(_key: &IconKey) -> Option<IconImage> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(key_for(Path::new(r"C:\a\b.TXT"), false, false), IconKey::Ext("txt".into()));
        assert_eq!(key_for(Path::new(r"C:\a\b"), false, false), IconKey::NoExt);
        assert_eq!(key_for(Path::new(r"C:\a"), true, false), IconKey::Folder);
        assert!(matches!(key_for(Path::new(r"C:\a\x.exe"), false, false), IconKey::Path(_)));
        assert!(matches!(key_for(Path::new(r"C:\"), true, true), IconKey::Path(_)));
    }

    #[cfg(windows)]
    #[test]
    fn loads_real_icons() {
        imp::init_thread();
        for key in [IconKey::Folder, IconKey::Ext("txt".into()), IconKey::Path(PathBuf::from(r"C:\"))] {
            let img = load_now(&key).unwrap_or_else(|| panic!("no icon for {key:?}"));
            assert!(img.width >= 16 && img.height >= 16);
            assert_eq!(img.rgba.len(), img.width * img.height * 4);
            assert!(img.rgba.chunks_exact(4).any(|p| p[3] > 0), "icon is fully transparent");
        }
    }
}
