//! Thumbnails from the Windows shell (the same ones File Explorer shows:
//! photos, videos, PDFs and anything else with a thumbnail handler; other
//! files and folders get their icon at the requested size).
//!
//! Requests go on a stack, newest first, so what is on screen now loads
//! before what was scrolled past. A few worker threads do the work.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// Pixels of a thumbnail, RGBA.
pub struct ThumbImage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// Colour already multiplied by alpha (icons with soft edges).
    pub premultiplied: bool,
}

pub struct Thumb {
    pub path: PathBuf,
    pub size: u32,
    pub image: Option<ThumbImage>,
}

/// Sizes thumbnails are made at; a request is rounded up to one of these,
/// so a few sizes are cached instead of one per pixel.
pub const BUCKETS: [u32; 6] = [48, 96, 192, 384, 768, 1536];

pub fn bucket(pixels: f32) -> u32 {
    BUCKETS.iter().copied().find(|&b| b as f32 >= pixels).unwrap_or(*BUCKETS.last().unwrap())
}

/// Requests waiting beyond this are dropped, oldest first (long scrolled past).
const MAX_WAITING: usize = 600;

#[derive(Default)]
struct Queue {
    stack: Vec<(PathBuf, u32)>,
    waiting: HashSet<(PathBuf, u32)>,
}

pub struct ThumbLoader {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    pub rx: Receiver<Thumb>,
}

impl ThumbLoader {
    pub fn new(threads: usize) -> ThumbLoader {
        let queue: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let (tx, rx) = channel();
        for _ in 0..threads.max(1) {
            let (q, tx): (_, Sender<Thumb>) = (queue.clone(), tx.clone());
            thread::spawn(move || {
                imp::init_thread();
                loop {
                    let (path, size) = {
                        let (lock, cv) = &*q;
                        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(job) = g.stack.pop() {
                                break job;
                            }
                            g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let image = imp::load(&path, size);
                    {
                        let mut g = q.0.lock().unwrap_or_else(|e| e.into_inner());
                        g.waiting.remove(&(path.clone(), size));
                    }
                    if tx.send(Thumb { path, size, image }).is_err() {
                        return;
                    }
                }
            });
        }
        ThumbLoader { queue, rx }
    }

    /// Ask for a thumbnail. Returns false if it is already waiting.
    pub fn request(&self, path: &Path, size: u32) -> bool {
        let (lock, cv) = &*self.queue;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = (path.to_path_buf(), size);
        if g.waiting.contains(&key) {
            // Already queued: move it to the top, it is wanted again now.
            if let Some(i) = g.stack.iter().position(|k| k == &key) {
                let k = g.stack.remove(i);
                g.stack.push(k);
            }
            return false;
        }
        g.waiting.insert(key.clone());
        g.stack.push(key);
        if g.stack.len() > MAX_WAITING {
            let dropped = g.stack.remove(0);
            g.waiting.remove(&dropped);
        }
        cv.notify_one();
        true
    }

    /// Requests still queued (not counting those being made right now).
    pub fn queued(&self) -> usize {
        self.queue.0.lock().map(|g| g.stack.len()).unwrap_or(0)
    }
}

/// Make one thumbnail on the calling thread (which must have COM initialized;
/// `ThumbLoader` workers do).
pub fn load_now(path: &Path, size: u32) -> Option<ThumbImage> {
    imp::load(path, size)
}

#[cfg(windows)]
mod imp {
    use super::ThumbImage;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::System::Com::IBindCtx;
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    pub fn init_thread() {
        // SAFETY: plain COM initialization for this worker thread.
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        }
    }

    pub fn load(path: &Path, size: u32) -> Option<ThumbImage> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: NUL-terminated path; COM is initialized on this thread.
        let factory: IShellItemImageFactory =
            unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&IBindCtx>) }.ok()?;
        let side = size as i32;
        // RESIZETOFIT: the real thumbnail when there is one, else the icon at this size.
        let hbmp = unsafe { factory.GetImage(SIZE { cx: side, cy: side }, SIIGBF_RESIZETOFIT) }.ok()?;
        let raw = hbmp.0 as windows_sys::Win32::Graphics::Gdi::HBITMAP;
        // SAFETY: a bitmap we own; read, then freed.
        let img = unsafe { read_bitmap(raw) };
        unsafe {
            DeleteObject(raw);
        }
        img
    }

    unsafe fn read_bitmap(bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP) -> Option<ThumbImage> {
        let mut bm = BITMAP::default();
        if GetObjectW(bmp, size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut c_void) == 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
            return None;
        }
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(null_mut());
        let lines = GetDIBits(dc, bmp, 0, h as u32, px.as_mut_ptr() as *mut c_void, &mut bi, DIB_RGB_COLORS);
        DeleteDC(dc);
        if lines == 0 {
            return None;
        }
        // Photos come back with alpha 0 everywhere: those are opaque. Icons carry
        // real alpha, with colour already multiplied by it.
        let has_alpha = px.chunks_exact(4).any(|c| c[3] != 0);
        for c in px.chunks_exact_mut(4) {
            c.swap(0, 2); // BGRA -> RGBA
            if !has_alpha {
                c[3] = 255;
            }
        }
        Some(ThumbImage { width: w as usize, height: h as usize, rgba: px, premultiplied: has_alpha })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::ThumbImage;
    use std::path::Path;
    pub fn init_thread() {}
    pub fn load(_path: &Path, _size: u32) -> Option<ThumbImage> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets() {
        assert_eq!(bucket(10.0), 48);
        assert_eq!(bucket(96.0), 96);
        assert_eq!(bucket(97.0), 192);
        assert_eq!(bucket(5000.0), 1536);
    }

    #[cfg(windows)]
    #[test]
    fn makes_thumbnails() {
        let dir = std::env::temp_dir().join(format!("fmcore-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A tiny 2x2 BMP the shell can thumbnail with its built-in handler.
        let bmp: Vec<u8> = {
            let mut v = Vec::new();
            v.extend_from_slice(b"BM");
            v.extend_from_slice(&(54u32 + 16).to_le_bytes());
            v.extend_from_slice(&[0, 0, 0, 0]);
            v.extend_from_slice(&54u32.to_le_bytes());
            v.extend_from_slice(&40u32.to_le_bytes());
            v.extend_from_slice(&2i32.to_le_bytes());
            v.extend_from_slice(&2i32.to_le_bytes());
            v.extend_from_slice(&1u16.to_le_bytes());
            v.extend_from_slice(&24u16.to_le_bytes());
            v.extend_from_slice(&[0; 24]);
            v.extend_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0]); // row: red, red (+ padding)
            v.extend_from_slice(&[255, 0, 0, 255, 0, 0, 0, 0]); // row: blue, blue
            v
        };
        std::fs::write(dir.join("t.bmp"), bmp).unwrap();
        std::fs::write(dir.join("t.txt"), "x").unwrap();

        let loader = ThumbLoader::new(2);
        for p in ["t.bmp", "t.txt"] {
            assert!(loader.request(&dir.join(p), 96));
        }
        assert!(!loader.request(&dir.join("t.txt"), 96), "duplicate request ignored");
        let mut got = 0;
        while got < 2 {
            let t = loader.rx.recv_timeout(std::time::Duration::from_secs(20)).expect("thumbnail in time");
            let img = t.image.unwrap_or_else(|| panic!("no image for {}", t.path.display()));
            assert!(img.width > 0 && img.width <= 96 && img.height <= 96);
            assert_eq!(img.rgba.len(), img.width * img.height * 4);
            got += 1;
        }
        // Folders get an image too (their icon).
        assert!(load_now_in_com(&dir).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    fn load_now_in_com(p: &Path) -> Option<ThumbImage> {
        let p = p.to_path_buf();
        std::thread::spawn(move || {
            imp::init_thread();
            load_now(&p, 96)
        })
        .join()
        .unwrap()
    }
}
