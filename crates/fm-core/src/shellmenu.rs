//! The commands of the Windows right-click menu: "Open with", "Send to",
//! "New", and the entries other programs add (7-Zip, VS Code, Git, ...).
//!
//! Windows' menu is never shown. Its entries are read out (text, icon,
//! submenus, command name) so the app can draw them in its own menu, and the
//! one picked is carried out by Windows, exactly as if it had been clicked in
//! Explorer.
//!
//! Shell menu objects must stay on the thread that made them, and some keep
//! working after their command returns (dialogs like "Open with"), so they
//! live on a helper thread with a hidden window and its own message loop.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

/// An entry of Windows' menu.
#[derive(Clone, Debug)]
pub enum Entry {
    Separator,
    Command {
        /// Pass to `ShellMenus::run`.
        id: u32,
        label: String,
        /// The command's name ("open", "delete", "rename", ...), when it has one.
        verb: Option<String>,
        enabled: bool,
        icon: Option<Icon>,
    },
    Submenu {
        label: String,
        enabled: bool,
        icon: Option<Icon>,
        children: Vec<Entry>,
    },
}

/// A small picture: RGBA, alpha premultiplied, rows top to bottom.
#[derive(Clone, Debug)]
pub struct Icon {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// What to read a menu for.
#[derive(Clone, Debug)]
pub enum Target {
    /// Items, all in one folder.
    Items(Vec<PathBuf>),
    /// A folder's empty space ("New", "Open in Terminal", ...).
    Folder(PathBuf),
}

/// Answers from the helper thread.
#[derive(Debug)]
pub enum Event {
    /// The entries of the menu asked for with `list`.
    Listed { token: u64, result: io::Result<Vec<Entry>> },
    /// A command asked for with `run` was handed to Windows.
    Ran { token: u64, result: io::Result<()> },
}

enum Msg {
    List { token: u64, target: Target, extended: bool },
    Run { token: u64, id: u32 },
    /// Read a menu ahead of time, when nothing else is waiting; its commands cannot be run.
    Prefetch { token: u64, target: Target },
}

/// The helper thread. It keeps the last menu it read, so a command from it can run.
pub struct ShellMenus {
    tx: Sender<Msg>,
    pub rx: Receiver<Event>,
    next: u64,
}

impl ShellMenus {
    /// `wake` is called when an answer is ready (to redraw the app).
    pub fn new(wake: impl Fn() + Send + 'static) -> ShellMenus {
        let (tx, msg_rx) = channel::<Msg>();
        let (ev_tx, rx) = channel();
        std::thread::spawn(move || imp::thread_main(msg_rx, ev_tx, Box::new(wake)));
        ShellMenus { tx, rx, next: 1 }
    }

    /// Read the menu for `target`; it arrives as `Event::Listed` with the token returned.
    /// `extended`: Shift was held, so Windows adds "Copy as path" and the like.
    pub fn list(&mut self, target: Target, extended: bool) -> u64 {
        let token = self.next;
        self.next += 1;
        let _ = self.tx.send(Msg::List { token, target, extended });
        token
    }

    /// Run a command of the menu read under `token`.
    pub fn run(&self, token: u64, id: u32) {
        let _ = self.tx.send(Msg::Run { token, id });
    }

    /// Read the menu for `target` when the thread has nothing else to do, so the
    /// app can show it at once later. Arrives as `Event::Listed`; menus asked for
    /// with `list` and commands to run always go first.
    pub fn prefetch(&mut self, target: Target) -> u64 {
        let token = self.next;
        self.next += 1;
        let _ = self.tx.send(Msg::Prefetch { token, target });
        token
    }
}

/// Read a menu on the calling thread (for tests and checks).
pub fn list_now(target: &Target, extended: bool) -> io::Result<Vec<Entry>> {
    imp::list_now(target, extended)
}

/// Remove the keyboard marks from a menu text: "&Open" is "Open", "&&" is "&".
/// Text after a tab (a shortcut hint) is dropped.
fn clean_label(raw: &str) -> String {
    let raw = raw.split('\t').next().unwrap_or("");
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                out.push('&');
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// No separators at the ends or next to each other.
fn tidy(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::with_capacity(entries.len());
    for e in entries {
        let sep = matches!(e, Entry::Separator);
        if sep && matches!(out.last(), None | Some(Entry::Separator)) {
            continue;
        }
        out.push(e);
    }
    if matches!(out.last(), Some(Entry::Separator)) {
        out.pop();
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::{clean_label, tidy, Entry, Event, Icon, Msg, Target};
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
    use std::time::Duration;
    use windows::core::{Interface, PCSTR, PCWSTR, PSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::Com::IBindCtx;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ILFindLastID, ILFree, IContextMenu, IContextMenu2, IContextMenu3, IShellFolder, SHBindToParent,
        SHGetDesktopFolder, SHParseDisplayName, CMF_CANRENAME, CMF_EXTENDEDVERBS, CMF_NORMAL, CMINVOKECOMMANDINFO,
        CMINVOKECOMMANDINFOEX, CMIC_MASK_CONTROL_DOWN, CMIC_MASK_PTINVOKE, CMIC_MASK_SHIFT_DOWN, GCS_VERBW,
    };
    use windows::Win32::UI::WindowsAndMessaging::HMENU;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, GetDIBits, GetObjectW,
        ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
    };
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODA_DRAWENTIRE, ODT_MENU};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW, GetCursorPos,
        GetMenuItemCount, GetMenuItemInfoW, PeekMessageW, RegisterClassW, TranslateMessage, HBMMENU_CALLBACK,
        HBMMENU_POPUP_MINIMIZE, MENUITEMINFOW, MFS_DISABLED, MFT_SEPARATOR, MIIM_BITMAP, MIIM_CHECKMARKS,
        MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, MSG, PM_REMOVE, WM_DRAWITEM, WM_INITMENUPOPUP,
        WM_MEASUREITEM, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    /// Command ids Windows may use; a command's id is its offset from `FIRST`.
    const FIRST: u32 = 1;
    const LAST: u32 = 0x7FFF;
    const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
    /// "Send to" inside "Open with" inside ...: deeper than this is not read.
    const MAX_DEPTH: usize = 3;

    fn err(e: windows::core::Error) -> io::Error {
        io::Error::other(e.message())
    }

    fn wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// An item id list owned by us; freed on drop.
    struct Pidl(*mut ITEMIDLIST);

    impl Drop for Pidl {
        fn drop(&mut self) {
            // SAFETY: allocated by SHParseDisplayName, freed once.
            unsafe { ILFree(Some(self.0)) }
        }
    }

    fn parse(path: &Path) -> io::Result<Pidl> {
        let w = wide(path);
        let mut p = null_mut();
        // SAFETY: NUL-terminated path, valid out-pointer.
        unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None::<&IBindCtx>, &mut p, 0, None) }.map_err(err)?;
        Ok(Pidl(p))
    }

    fn init_com() {
        // SAFETY: plain initialization call for the calling thread.
        unsafe {
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        }
    }

    /// The menu object for a target. The id lists must outlive it.
    fn menu_object(owner: isize, target: &Target) -> io::Result<(IContextMenu, Vec<Pidl>)> {
        // SAFETY: valid id lists; the shell objects keep what they need.
        unsafe {
            match target {
                Target::Items(items) => {
                    if items.is_empty() {
                        return Err(io::Error::other("nothing selected"));
                    }
                    let pidls = items.iter().map(|p| parse(p)).collect::<io::Result<Vec<_>>>()?;
                    let parent: IShellFolder = SHBindToParent(pidls[0].0, None).map_err(err)?;
                    let children: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| ILFindLastID(p.0) as *const _).collect();
                    let cm: IContextMenu = parent.GetUIObjectOf(HWND(owner as _), &children, None).map_err(err)?;
                    Ok((cm, pidls))
                }
                Target::Folder(folder) => {
                    let pidl = parse(folder)?;
                    let desktop = SHGetDesktopFolder().map_err(err)?;
                    let sf: IShellFolder = desktop.BindToObject(pidl.0, None::<&IBindCtx>).map_err(err)?;
                    let cm: IContextMenu = sf.CreateViewObject(HWND(owner as _)).map_err(err)?;
                    Ok((cm, vec![pidl]))
                }
            }
        }
    }

    /// A menu read from Windows, kept so one of its commands can run.
    struct Open {
        token: u64,
        cm: IContextMenu,
        cm2: Option<IContextMenu2>,
        cm3: Option<IContextMenu3>,
        hmenu: *mut std::ffi::c_void,
        dir: Option<PathBuf>,
        _pidls: Vec<Pidl>,
    }

    /// Entries and icons in a menu, to tell whether a second reading found more.
    fn signature(entries: &[Entry]) -> (usize, usize) {
        entries.iter().fold((0, 0), |(n, icons), e| match e {
            Entry::Separator => (n, icons),
            Entry::Command { icon, .. } => (n + 1, icons + icon.is_some() as usize),
            Entry::Submenu { icon, children, .. } => {
                let (cn, ci) = signature(children);
                (n + 1 + cn, icons + icon.is_some() as usize + ci)
            }
        })
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: the menu was created by `open` and is destroyed once.
            unsafe {
                DestroyMenu(self.hmenu);
            }
        }
    }

    impl Open {
        /// Pass a menu message to the menu's handlers (submenus fill and draw this way).
        unsafe fn forward(&self, msg: u32, wparam: usize, lparam: isize) -> bool {
            if let Some(cm3) = &self.cm3 {
                let mut res = LRESULT(0);
                if cm3.HandleMenuMsg2(msg, WPARAM(wparam), LPARAM(lparam), Some(&mut res)).is_ok() {
                    return true;
                }
            }
            if let Some(cm2) = &self.cm2 {
                return cm2.HandleMenuMsg(msg, WPARAM(wparam), LPARAM(lparam)).is_ok();
            }
            false
        }

        fn verb_of(&self, offset: u32) -> Option<String> {
            let mut buf = [0u16; 256];
            // SAFETY: GCS_VERBW writes UTF-16 into a buffer of the stated length.
            unsafe {
                self.cm.GetCommandString(offset as usize, GCS_VERBW, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32)
            }
            .ok()?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let v = String::from_utf16_lossy(&buf[..len]).to_lowercase();
            (!v.is_empty()).then_some(v)
        }

        unsafe fn read_all(&self) -> Vec<Entry> {
            tidy(self.read(self.hmenu, 0))
        }

        /// "Send to" and "Open with" fill in their entries and icons in the
        /// background: wait a little and read again. None if nothing new came
        /// in, or if `stop` says to give up waiting.
        unsafe fn read_again(&self, before: &[Entry], wait: Duration, stop: &mut dyn FnMut() -> bool) -> Option<Vec<Entry>> {
            let until = std::time::Instant::now() + wait;
            while std::time::Instant::now() < until {
                pump();
                if stop() {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let entries = self.read_all();
            (signature(&entries) != signature(before)).then_some(entries)
        }

        /// Read one level of a menu, filling and reading submenus too.
        unsafe fn read(&self, hmenu: *mut std::ffi::c_void, depth: usize) -> Vec<Entry> {
            let mut out = Vec::new();
            for i in 0..GetMenuItemCount(hmenu).max(0) {
                let mut text = [0u16; 512];
                let mut mii = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_ID | MIIM_STRING | MIIM_SUBMENU | MIIM_FTYPE | MIIM_STATE | MIIM_BITMAP | MIIM_DATA | MIIM_CHECKMARKS,
                    dwTypeData: text.as_mut_ptr(),
                    cch: text.len() as u32,
                    ..std::mem::zeroed()
                };
                if GetMenuItemInfoW(hmenu, i as u32, 1, &mut mii) == 0 {
                    continue;
                }
                if mii.fType & MFT_SEPARATOR != 0 {
                    out.push(Entry::Separator);
                    continue;
                }
                let label = clean_label(&String::from_utf16_lossy(&text[..(mii.cch as usize).min(text.len())]));
                if label.is_empty() {
                    // Drawn entirely by a program, with no text to show.
                    continue;
                }
                let enabled = mii.fState & MFS_DISABLED == 0;
                let icon = self.icon_of(hmenu, &mii);
                if !mii.hSubMenu.is_null() {
                    if depth >= MAX_DEPTH {
                        continue;
                    }
                    // "Send to", "Open with" and "New" fill themselves when about to open.
                    self.forward(WM_INITMENUPOPUP, mii.hSubMenu as usize, i as isize);
                    let children = tidy(self.read(mii.hSubMenu, depth + 1));
                    if !children.is_empty() {
                        out.push(Entry::Submenu { label, enabled, icon, children });
                    }
                } else if mii.wID >= FIRST && mii.wID <= LAST {
                    let id = mii.wID - FIRST;
                    out.push(Entry::Command { id, label, verb: self.verb_of(id), enabled, icon });
                }
            }
            out
        }

        unsafe fn icon_of(&self, hmenu: *mut std::ffi::c_void, mii: &MENUITEMINFOW) -> Option<Icon> {
            let hb = mii.hbmpItem;
            if hb.is_null() {
                // Older programs (7-Zip, ...) put their icon where the check mark goes.
                let hb = mii.hbmpUnchecked;
                if hb.is_null() {
                    None
                } else {
                    bitmap_icon(hb)
                }
            } else if hb == HBMMENU_CALLBACK {
                self.draw_icon(hmenu, mii)
            } else if (1..=HBMMENU_POPUP_MINIMIZE as isize).contains(&(hb as isize)) {
                None // a system picture (close, minimize, ...), not an icon
            } else {
                // A real bitmap. Handles can look negative, so only those values are excluded.
                bitmap_icon(hb)
            }
        }

        /// An icon the menu's program draws itself: ask it to draw into a bitmap of ours.
        unsafe fn draw_icon(&self, hmenu: *mut std::ffi::c_void, mii: &MENUITEMINFOW) -> Option<Icon> {
            let mut mis = MEASUREITEMSTRUCT { CtlType: ODT_MENU, CtlID: 0, itemID: mii.wID, itemWidth: 0, itemHeight: 0, itemData: mii.dwItemData };
            self.forward(WM_MEASUREITEM, 0, &mut mis as *mut _ as isize);
            let w = (mis.itemWidth as i32).clamp(1, 64);
            let h = (mis.itemHeight as i32).clamp(1, 64);
            if mis.itemWidth == 0 || mis.itemHeight == 0 {
                return None;
            }
            let bmi = BITMAPINFO { bmiHeader: header(w, h), ..std::mem::zeroed() };
            let mut bits = null_mut();
            let dib = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(null_mut());
            let old = SelectObject(dc, dib);
            let mut dis = DRAWITEMSTRUCT {
                CtlType: ODT_MENU,
                itemID: mii.wID,
                itemAction: ODA_DRAWENTIRE,
                hwndItem: hmenu as _,
                hDC: dc,
                rcItem: windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: w, bottom: h },
                itemData: mii.dwItemData,
                ..Default::default()
            };
            let drawn = self.forward(WM_DRAWITEM, 0, &mut dis as *mut _ as isize);
            GdiFlush();
            let len = (w * h * 4) as usize;
            let bgra = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
            SelectObject(dc, old);
            DeleteDC(dc);
            DeleteObject(dib);
            if !drawn {
                return None;
            }
            to_icon(bgra, w as usize, h as usize)
        }
    }

    fn header(w: i32, h: i32) -> BITMAPINFOHEADER {
        BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // rows top to bottom
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        }
    }

    /// The picture of a bitmap a menu entry carries.
    unsafe fn bitmap_icon(hb: HBITMAP) -> Option<Icon> {
        let mut bm: BITMAP = std::mem::zeroed();
        if GetObjectW(hb, size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _) == 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if !(1..=256).contains(&w) || !(1..=256).contains(&h) {
            return None;
        }
        let mut bmi = BITMAPINFO { bmiHeader: header(w, h), ..std::mem::zeroed() };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        let screen = GetDC(null_mut());
        let lines = GetDIBits(screen, hb, 0, h as u32, bgra.as_mut_ptr() as *mut _, &mut bmi, DIB_RGB_COLORS);
        ReleaseDC(null_mut(), screen);
        if lines == 0 {
            return None;
        }
        to_icon(bgra, w as usize, h as usize)
    }

    /// BGRA (alpha premultiplied, or no alpha at all) to RGBA premultiplied.
    fn to_icon(mut px: Vec<u8>, w: usize, h: usize) -> Option<Icon> {
        let has_alpha = px.chunks_exact(4).any(|p| p[3] != 0);
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
            if !has_alpha && (p[0] | p[1] | p[2]) != 0 {
                p[3] = 255;
            }
        }
        if px.chunks_exact(4).all(|p| p[3] == 0) {
            return None;
        }
        Some(Icon { size: [w, h], rgba: px })
    }

    /// Ask Windows for the menu of `target` and read it out.
    fn open(owner: isize, token: u64, target: &Target, extended: bool) -> io::Result<(Open, Vec<Entry>)> {
        let (cm, pidls) = menu_object(owner, target)?;
        let (items, dir) = match target {
            Target::Items(i) => (true, i.first().and_then(|p| p.parent()).map(Path::to_path_buf)),
            Target::Folder(f) => (false, Some(f.clone())),
        };
        // SAFETY: a menu created and filled here; `Open` destroys it.
        unsafe {
            let hmenu = CreatePopupMenu();
            if hmenu.is_null() {
                return Err(io::Error::last_os_error());
            }
            let open = Open {
                token,
                cm2: cm.cast().ok(),
                cm3: cm.cast().ok(),
                cm,
                hmenu,
                dir,
                _pidls: pidls,
            };
            let mut flags = CMF_NORMAL;
            if items {
                flags |= CMF_CANRENAME;
            }
            if extended {
                flags |= CMF_EXTENDEDVERBS;
            }
            open.cm.QueryContextMenu(HMENU(hmenu), 0, FIRST, LAST, flags).ok().map_err(err)?;
            let entries = open.read_all();
            Ok((open, entries))
        }
    }

    unsafe fn invoke(open: &Open, owner: isize, id: u32) -> io::Result<()> {
        let dir_w = open.dir.as_deref().map(wide);
        let mut mask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE;
        if GetKeyState(VK_SHIFT as i32) < 0 {
            mask |= CMIC_MASK_SHIFT_DOWN;
        }
        if GetKeyState(VK_CONTROL as i32) < 0 {
            mask |= CMIC_MASK_CONTROL_DOWN;
        }
        let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: mask,
            hwnd: HWND(owner as _),
            // A command offset, passed in place of a verb name (MAKEINTRESOURCE).
            lpVerb: PCSTR(id as usize as *const u8),
            lpVerbW: PCWSTR(id as usize as *const u16),
            lpDirectoryW: dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            nShow: 1, // SW_SHOWNORMAL
            ptInvoke: POINT { x: p.x, y: p.y },
            ..Default::default()
        };
        open.cm.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO).map_err(err)
    }

    unsafe extern "system" fn window_proc(hwnd: windows_sys::Win32::Foundation::HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    /// A hidden window to own the dialogs commands open.
    unsafe fn create_window() -> io::Result<windows_sys::Win32::Foundation::HWND> {
        let class = wide_str("ExplorerLiteMenuOwner");
        let instance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), instance, null());
        if hwnd.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(hwnd)
        }
    }

    /// Handle the messages waiting for this thread's windows.
    fn pump() {
        // SAFETY: standard message pump for the calling thread.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn thread_main(rx: Receiver<Msg>, tx: Sender<Event>, wake: Box<dyn Fn() + Send>) {
        init_com();
        // SAFETY: window owned by this thread for its whole life.
        let owner = match unsafe { create_window() } {
            Ok(h) => h as isize,
            Err(e) => {
                // Answer every request with the error rather than leaving the app waiting.
                while let Ok(m) = rx.recv() {
                    let error = || io::Error::other(e.to_string());
                    let _ = tx.send(match m {
                        Msg::List { token, .. } | Msg::Prefetch { token, .. } => Event::Listed { token, result: Err(error()) },
                        Msg::Run { token, .. } => Event::Ran { token, result: Err(error()) },
                    });
                    wake();
                }
                return;
            }
        };
        // Windows loads some commands (from Store apps, like "Open in Terminal") in
        // the background the first time a program asks for a menu; ask once now so
        // the first real menu has them.
        if let Some(home) = dirs::home_dir() {
            let _ = open(owner, 0, &Target::Folder(home), false);
        }
        let mut current: Option<Open> = None;
        let mut queued: Option<Msg> = None;
        // Menus to read ahead of time: done only when nothing else is waiting.
        let mut prefetches: std::collections::VecDeque<(u64, Target)> = Default::default();
        loop {
            // Keep this thread's windows working (dialogs a command opened, like "Open with").
            pump();
            let next = match queued.take() {
                Some(m) => Ok(m),
                None => match rx.try_recv() {
                    Ok(m) => Ok(m),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    Err(std::sync::mpsc::TryRecvError::Empty) => match prefetches.pop_front() {
                        Some((token, target)) => {
                            // Read and let go: the menu being shown stays the one commands run from.
                            let result = open(owner, token, &target, false).map(|(_, entries)| entries);
                            let _ = tx.send(Event::Listed { token, result });
                            wake();
                            continue;
                        }
                        None => rx.recv_timeout(Duration::from_millis(30)),
                    },
                },
            };
            let event = match next {
                Ok(Msg::Prefetch { token, target }) => {
                    prefetches.push_back((token, target));
                    continue;
                }
                Ok(Msg::List { token, target, extended }) => {
                    current = None;
                    let (mut last, result) = match open(owner, token, &target, extended) {
                        Ok((o, entries)) => {
                            current = Some(o);
                            (entries.clone(), Ok(entries))
                        }
                        Err(e) => (Vec::new(), Err(e)),
                    };
                    let _ = tx.send(Event::Listed { token, result });
                    wake();
                    // Send it again as late entries and icons arrive, until another request comes.
                    if let Some(o) = &current {
                        let mut stop = || {
                            while queued.is_none() {
                                match rx.try_recv() {
                                    // Reading ahead can wait; it does not cut this short.
                                    Ok(Msg::Prefetch { token, target }) => prefetches.push_back((token, target)),
                                    Ok(m) => queued = Some(m),
                                    Err(_) => break,
                                }
                            }
                            queued.is_some()
                        };
                        for wait in [150, 400] {
                            // SAFETY: the menu object belongs to this thread.
                            if let Some(entries) = unsafe { o.read_again(&last, Duration::from_millis(wait), &mut stop) } {
                                last = entries.clone();
                                let _ = tx.send(Event::Listed { token, result: Ok(entries) });
                                wake();
                            }
                        }
                    }
                    continue;
                }
                Ok(Msg::Run { token, id }) => {
                    let result = match &current {
                        // SAFETY: the menu object belongs to this thread.
                        Some(o) if o.token == token => unsafe { invoke(o, owner, id) },
                        _ => Err(io::Error::other("the menu is out of date")),
                    };
                    Event::Ran { token, result }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let _ = tx.send(event);
            wake();
        }
    }

    pub fn list_now(target: &Target, extended: bool) -> io::Result<Vec<Entry>> {
        init_com();
        let (o, mut entries) = open(0, 0, target, extended)?;
        for wait in [150, 400] {
            // SAFETY: the menu object belongs to this thread.
            if let Some(again) = unsafe { o.read_again(&entries, Duration::from_millis(wait), &mut || false) } {
                entries = again;
            }
        }
        Ok(entries)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Entry, Event, Msg, Target};
    use std::io;
    use std::sync::mpsc::{Receiver, Sender};
    pub fn thread_main(rx: Receiver<Msg>, tx: Sender<Event>, wake: Box<dyn Fn() + Send>) {
        while let Ok(m) = rx.recv() {
            let error = || io::Error::other("only supported on Windows");
            let _ = tx.send(match m {
                Msg::List { token, .. } | Msg::Prefetch { token, .. } => Event::Listed { token, result: Err(error()) },
                Msg::Run { token, .. } => Event::Ran { token, result: Err(error()) },
            });
            wake();
        }
    }
    pub fn list_now(_: &Target, _: bool) -> io::Result<Vec<Entry>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_lose_keyboard_marks_and_shortcut_hints() {
        assert_eq!(clean_label("&Open"), "Open");
        assert_eq!(clean_label("Save && Close"), "Save & Close");
        assert_eq!(clean_label("Cu&t\tCtrl+X"), "Cut");
    }

    #[test]
    fn separators_are_tidied() {
        let cmd = || Entry::Command { id: 0, label: "x".into(), verb: None, enabled: true, icon: None };
        let out = tidy(vec![Entry::Separator, cmd(), Entry::Separator, Entry::Separator, cmd(), Entry::Separator]);
        let shape: Vec<bool> = out.iter().map(|e| matches!(e, Entry::Separator)).collect();
        assert_eq!(shape, [false, true, false]);
    }

    /// Lists what Windows puts in the menus on this machine (run with --nocapture to see it).
    #[cfg(windows)]
    #[test]
    fn windows_menus_are_read_with_submenus() {
        let dir = std::env::temp_dir().join(format!("fmcore-menu-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        std::fs::write(dir.join("b.txt"), "y").unwrap();

        fn print(entries: &[Entry], indent: usize) {
            for e in entries {
                let pad = " ".repeat(indent);
                match e {
                    Entry::Separator => println!("{pad}-----"),
                    Entry::Command { id, label, verb, enabled, icon } => println!(
                        "{pad}{label:<40} id={id:<4} verb={:<16} {}{}",
                        verb.as_deref().unwrap_or("-"),
                        if *enabled { "" } else { "(off) " },
                        icon.as_ref().map_or(String::new(), |i| format!("icon {}x{}", i.size[0], i.size[1]))
                    ),
                    Entry::Submenu { label, children, icon, .. } => {
                        println!("{pad}{label} ▸ {}", icon.as_ref().map_or(String::new(), |i| format!("icon {}x{}", i.size[0], i.size[1])));
                        print(children, indent + 4);
                    }
                }
            }
        }
        fn verbs(entries: &[Entry], out: &mut Vec<String>) {
            for e in entries {
                match e {
                    Entry::Command { verb: Some(v), .. } => out.push(v.clone()),
                    Entry::Submenu { children, .. } => verbs(children, out),
                    _ => {}
                }
            }
        }

        let one = list_now(&Target::Items(vec![dir.join("a.txt")]), false).unwrap();
        let two = list_now(&Target::Items(vec![dir.join("a.txt"), dir.join("b.txt")]), false).unwrap();
        let folder = list_now(&Target::Items(vec![dir.join("sub")]), false).unwrap();
        let background = list_now(&Target::Folder(dir.clone()), false).unwrap();
        for (name, menu) in [("one file", &one), ("two files", &two), ("a folder", &folder), ("folder background", &background)] {
            println!("--- {name}");
            print(menu, 2);
        }
        let mut v = Vec::new();
        verbs(&one, &mut v);
        for want in ["delete", "rename", "copy", "cut", "properties"] {
            assert!(v.iter().any(|x| x == want), "file menu has {want}: {v:?}");
        }
        assert!(!background.is_empty(), "the folder background menu has entries");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
