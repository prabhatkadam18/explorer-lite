//! Files on the Windows clipboard, in the same format Windows Explorer uses
//! (CF_HDROP plus "Preferred DropEffect"), so copy/cut/paste works both ways.

use std::io;
use std::path::PathBuf;

/// "Move" in the Preferred DropEffect value.
const DROPEFFECT_MOVE: u32 = 2;
/// What Explorer writes for a plain copy (copy | link).
const DROPEFFECT_COPY_LINK: u32 = 5;

/// Put files on the clipboard. `owner` is the app's window handle (0 if none).
pub fn set_files(owner: isize, paths: &[PathBuf], cut: bool) -> io::Result<()> {
    imp::set_files(owner, paths, if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY_LINK })
}

/// Files on the clipboard and whether they were cut. `None` when it holds no files.
pub fn get_files(owner: isize) -> io::Result<Option<(Vec<PathBuf>, bool)>> {
    Ok(imp::get_files(owner)?.map(|(paths, effect)| (paths, effect & DROPEFFECT_MOVE != 0 && effect & 1 == 0)))
}

/// Cheap check, safe to call every frame.
pub fn has_files() -> bool {
    imp::has_files()
}

/// Changes whenever anything (any app) writes the clipboard.
pub fn sequence() -> u32 {
    imp::sequence()
}

/// Empty the clipboard; done after a cut has been pasted, as Explorer does.
pub fn clear(owner: isize) -> io::Result<()> {
    imp::clear(owner)
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND, POINT};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
    use windows_sys::Win32::System::Ole::CF_HDROP;
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, DROPFILES};

    fn drop_effect_format() -> u32 {
        let name: Vec<u16> = "Preferred DropEffect".encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated UTF-16 string.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    /// Holds the clipboard open; closes it on drop.
    struct Open;

    impl Open {
        fn new(owner: isize) -> io::Result<Open> {
            // Another app may hold the clipboard for a moment: retry briefly.
            for _ in 0..10 {
                // SAFETY: owner is our window handle or null.
                if unsafe { OpenClipboard(owner as HWND) } != 0 {
                    return Ok(Open);
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(io::Error::other("the clipboard is in use by another program"))
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: we opened it.
            unsafe {
                CloseClipboard();
            }
        }
    }

    /// Copy bytes into a movable global block for SetClipboardData.
    unsafe fn global_from(bytes: &[u8]) -> io::Result<HANDLE> {
        let h = GlobalAlloc(GHND, bytes.len());
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            GlobalFree(h);
            return Err(io::Error::last_os_error());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        GlobalUnlock(h);
        Ok(h)
    }

    pub fn set_files(owner: isize, paths: &[PathBuf], effect: u32) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        // DROPFILES header, then each path as UTF-16 + NUL, then a final NUL.
        let header = DROPFILES {
            pFiles: size_of::<DROPFILES>() as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: 0,
            fWide: 1,
        };
        let mut bytes = Vec::new();
        // SAFETY: DROPFILES is plain old data.
        bytes.extend_from_slice(unsafe {
            std::slice::from_raw_parts(&header as *const DROPFILES as *const u8, size_of::<DROPFILES>())
        });
        for p in paths {
            for u in p.as_os_str().encode_wide().chain(Some(0)) {
                bytes.extend_from_slice(&u.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());

        let _open = Open::new(owner)?;
        // SAFETY: clipboard is open; on success the clipboard owns the memory.
        unsafe {
            if EmptyClipboard() == 0 {
                return Err(io::Error::last_os_error());
            }
            let h = global_from(&bytes)?;
            if SetClipboardData(CF_HDROP as u32, h).is_null() {
                GlobalFree(h);
                return Err(io::Error::last_os_error());
            }
            let fx = global_from(&effect.to_le_bytes())?;
            if SetClipboardData(drop_effect_format(), fx).is_null() {
                GlobalFree(fx);
            }
        }
        Ok(())
    }

    pub fn get_files(owner: isize) -> io::Result<Option<(Vec<PathBuf>, u32)>> {
        if !has_files() {
            return Ok(None);
        }
        let _open = Open::new(owner)?;
        // SAFETY: clipboard is open; handles are only read, never freed by us.
        unsafe {
            let hdrop = GetClipboardData(CF_HDROP as u32);
            if hdrop.is_null() {
                return Ok(None);
            }
            let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, null_mut(), 0);
                let mut buf = vec![0u16; len as usize + 1];
                let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                buf.truncate(got as usize);
                paths.push(PathBuf::from(std::ffi::OsString::from_wide(&buf)));
            }

            let mut effect = 5; // treat as copy unless told otherwise
            let hfx = GetClipboardData(drop_effect_format());
            if !hfx.is_null() {
                let p = GlobalLock(hfx) as *const u32;
                if !p.is_null() {
                    effect = std::ptr::read_unaligned(p);
                    GlobalUnlock(hfx);
                }
            }
            Ok(Some((paths, effect)))
        }
    }

    pub fn has_files() -> bool {
        // SAFETY: no preconditions.
        unsafe { IsClipboardFormatAvailable(CF_HDROP as u32) != 0 }
    }

    pub fn sequence() -> u32 {
        // SAFETY: no preconditions.
        unsafe { GetClipboardSequenceNumber() }
    }

    pub fn clear(owner: isize) -> io::Result<()> {
        let _open = Open::new(owner)?;
        // SAFETY: clipboard is open.
        if unsafe { EmptyClipboard() } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    use std::path::PathBuf;
    pub fn set_files(_: isize, _: &[PathBuf], _: u32) -> io::Result<()> {
        Err(io::Error::other("only supported on Windows"))
    }
    pub fn get_files(_: isize) -> io::Result<Option<(Vec<PathBuf>, u32)>> {
        Ok(None)
    }
    pub fn has_files() -> bool {
        false
    }
    pub fn sequence() -> u32 {
        0
    }
    pub fn clear(_: isize) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Overwrites the real clipboard, so it only runs when asked:
    /// `cargo test -p fm-core -- --ignored clipboard`
    #[test]
    #[ignore]
    fn clipboard_round_trip() {
        let files = vec![PathBuf::from(r"C:\Windows
otepad.exe"), PathBuf::from(r"C: b\ünïcode.txt")];
        set_files(0, &files, true).unwrap();
        assert!(has_files());
        assert_eq!(get_files(0).unwrap(), Some((files.clone(), true)));
        set_files(0, &files, false).unwrap();
        assert_eq!(get_files(0).unwrap(), Some((files, false)));
        clear(0).unwrap();
        assert!(!has_files());
    }
}
