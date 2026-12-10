//! Registering this app as the default file manager, for the current user only.
//!
//! Everything is written under `HKCU\Software\Classes`, which overrides the
//! machine-wide settings without changing them; removing our entries puts
//! Windows Explorer back. No administrator rights are needed.
//!
//! * `Directory\shell` and `Drive\shell`: our verb is added and made the
//!   default, so opening a folder or drive (from the desktop, another
//!   program, a shortcut) starts this app with the path.
//!   That only reaches callers that ask for the *default* action.
//! * `Folder\shell\open` and `explore`: a double-click in the shell asks for
//!   "open" by name, and Windows answers it in-process through a
//!   `DelegateExecute` handler. An empty `DelegateExecute` for this user turns
//!   that off, so the command (this app) runs instead. `Folder` covers every
//!   folder, including ones that are not on disk (Control Panel, Recycle Bin);
//!   the app passes those back to Windows Explorer.
//! * `CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}`: the object Win+E and the
//!   taskbar's File Explorer button start; its commands are pointed at this app.

use std::io;
use std::path::Path;

const VERB: &str = "ExplorerLite";
pub(crate) const CLASSES: &str = r"Software\Classes";
const WIN_E_CLSID: &str = "{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const MARKER: &str = "CreatedByExplorerLite";
const PREVIOUS: &str = "PreviousDefault";
const FOLDER_VERBS: [&str; 2] = ["open", "explore"];

/// True when folders are set to open in this app.
pub fn is_registered() -> bool {
    is_registered_in(CLASSES)
}

/// The program folders are currently registered to open with, if it is us.
pub fn registered_command() -> Option<String> {
    imp::get(&format!(r"{CLASSES}\Directory\shell\{VERB}\command"), "")
}

pub fn register(exe: &Path) -> io::Result<()> {
    register_in(CLASSES, exe)?;
    imp::notify_shell();
    Ok(())
}

pub fn unregister() -> io::Result<()> {
    unregister_in(CLASSES)?;
    imp::notify_shell();
    Ok(())
}

fn is_registered_in(base: &str) -> bool {
    imp::get(&format!(r"{base}\Directory\shell"), "").as_deref() == Some(VERB)
}

pub(crate) fn register_in(base: &str, exe: &Path) -> io::Result<()> {
    let exe = exe.display().to_string();
    for class in ["Directory", "Drive"] {
        let shell = format!(r"{base}\{class}\shell");
        let verb = format!(r"{shell}\{VERB}");
        // Remember the user's own default verb, if they had set one, to put it back later.
        let previous = imp::get(&shell, "").filter(|v| v != VERB);
        imp::set(&verb, "", "Open in Explorer Lite")?;
        if let Some(p) = previous {
            imp::set(&verb, PREVIOUS, &p)?;
        }
        imp::set(&format!(r"{verb}\command"), "", &format!("\"{exe}\" \"%1\""))?;
        imp::set(&shell, "", VERB)?;
    }
    // The explicit "open"/"explore" actions. Only if nobody else has claimed them for this user.
    for verb in FOLDER_VERBS {
        let key = format!(r"{base}\Folder\shell\{verb}");
        if !imp::exists(&key) || imp::get(&key, MARKER).is_some() {
            imp::set(&key, MARKER, "1")?;
            let cmd = format!(r"{key}\command");
            imp::set(&cmd, "", &format!("\"{exe}\" \"%1\""))?;
            // An empty DelegateExecute makes Windows run the command instead of its built-in handler.
            imp::set(&cmd, "DelegateExecute", "")?;
        }
    }
    // Win+E. Same rule.
    let clsid = format!(r"{base}\CLSID\{WIN_E_CLSID}");
    if !imp::exists(&clsid) || imp::get(&clsid, MARKER).is_some() {
        imp::set(&clsid, MARKER, "1")?;
        for verb in ["open", "opennewwindow"] {
            let cmd = format!(r"{clsid}\shell\{verb}\command");
            imp::set(&cmd, "", &format!("\"{exe}\""))?;
            imp::set(&cmd, "DelegateExecute", "")?;
        }
    }
    Ok(())
}

/// Any of our entries left under `base` (even from an older version, or
/// half-removed): what a reset has to clean up.
pub(crate) fn has_entries_in(base: &str) -> bool {
    let ours = |key: String| imp::exists(&key) && imp::get(&key, MARKER).is_some();
    is_registered_in(base)
        || ["Directory", "Drive"].iter().any(|c| imp::exists(&format!(r"{base}\{c}\shell\{VERB}")))
        || FOLDER_VERBS.iter().any(|v| ours(format!(r"{base}\Folder\shell\{v}")))
        || ours(format!(r"{base}\CLSID\{WIN_E_CLSID}"))
}

pub(crate) fn notify_shell() {
    imp::notify_shell();
}

#[cfg(test)]
pub(crate) fn delete_scratch(base: &str) {
    let _ = imp::delete_tree(base);
}

pub(crate) fn unregister_in(base: &str) -> io::Result<()> {
    for class in ["Directory", "Drive"] {
        let shell = format!(r"{base}\{class}\shell");
        let verb = format!(r"{shell}\{VERB}");
        if imp::get(&shell, "").as_deref() == Some(VERB) {
            match imp::get(&verb, PREVIOUS) {
                Some(p) => imp::set(&shell, "", &p)?,
                // No per-user default before: remove ours so the machine-wide one applies again.
                None => imp::delete_value(&shell, "")?,
            }
        }
        imp::delete_tree(&verb)?;
    }
    for verb in FOLDER_VERBS {
        let key = format!(r"{base}\Folder\shell\{verb}");
        if imp::get(&key, MARKER).is_some() {
            imp::delete_tree(&key)?;
        }
    }
    let clsid = format!(r"{base}\CLSID\{WIN_E_CLSID}");
    if imp::get(&clsid, MARKER).is_some() {
        imp::delete_tree(&clsid)?;
    }
    Ok(())
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    };
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn check(code: u32) -> io::Result<()> {
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }

    /// A string value under HKCU; `name` "" is the key's default value.
    pub fn get(key: &str, name: &str) -> Option<String> {
        let (k, n) = (wide(key), wide(name));
        let mut buf = vec![0u16; 2048];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: NUL-terminated strings; `size` is the buffer size in bytes.
        let r = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut size)
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        let len = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    pub fn exists(key: &str) -> bool {
        let k = wide(key);
        let mut h: HKEY = null_mut();
        // SAFETY: NUL-terminated string and a valid out-pointer.
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, KEY_READ, &mut h) };
        if r == ERROR_SUCCESS {
            // SAFETY: we opened it.
            unsafe { RegCloseKey(h) };
            true
        } else {
            false
        }
    }

    /// Create the key if needed and set a string value.
    pub fn set(key: &str, name: &str, value: &str) -> io::Result<()> {
        let (k, n, v) = (wide(key), wide(name), wide(value));
        let mut h: HKEY = null_mut();
        // SAFETY: NUL-terminated strings, valid out-pointer; the key is closed below.
        unsafe {
            check(RegCreateKeyExW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                null(),
                &mut h,
                null_mut(),
            ))?;
            let r = RegSetValueExW(h, n.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32);
            RegCloseKey(h);
            check(r)
        }
    }

    pub fn delete_value(key: &str, name: &str) -> io::Result<()> {
        let (k, n) = (wide(key), wide(name));
        let mut h: HKEY = null_mut();
        // SAFETY: as above.
        unsafe {
            let r = RegOpenKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, KEY_SET_VALUE, &mut h);
            if r == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            check(r)?;
            let r = RegDeleteValueW(h, n.as_ptr());
            RegCloseKey(h);
            if r == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                check(r)
            }
        }
    }

    /// Delete a key and everything under it. Missing keys are fine.
    pub fn delete_tree(key: &str) -> io::Result<()> {
        let k = wide(key);
        // SAFETY: NUL-terminated string.
        let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
        if r == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(r)?;
        // RegDeleteTree leaves the (now empty) key itself: remove it through its parent.
        if let Some((parent, leaf)) = key.rsplit_once('\\') {
            let (p, l) = (wide(parent), wide(leaf));
            let mut h: HKEY = null_mut();
            // SAFETY: as above.
            unsafe {
                if RegOpenKeyExW(HKEY_CURRENT_USER, p.as_ptr(), 0, KEY_WRITE, &mut h) == ERROR_SUCCESS {
                    RegDeleteTreeW(h, l.as_ptr());
                    windows_sys::Win32::System::Registry::RegDeleteKeyW(h, l.as_ptr());
                    RegCloseKey(h);
                }
            }
        }
        Ok(())
    }

    /// Tell running programs that file associations changed.
    pub fn notify_shell() {
        // SAFETY: documented call with no item pointers.
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    pub fn get(_: &str, _: &str) -> Option<String> {
        None
    }
    pub fn exists(_: &str) -> bool {
        false
    }
    pub fn set(_: &str, _: &str, _: &str) -> io::Result<()> {
        Err(io::Error::other("only supported on Windows"))
    }
    pub fn delete_value(_: &str, _: &str) -> io::Result<()> {
        Ok(())
    }
    pub fn delete_tree(_: &str) -> io::Result<()> {
        Ok(())
    }
    pub fn notify_shell() {}
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Runs against a scratch key, never the real `Software\Classes`.
    #[test]
    fn register_and_unregister_in_scratch_key() {
        let base = format!(r"Software\ExplorerLiteTest-{}", std::process::id());
        let exe = Path::new(r"C:\Apps\Explorer Lite\explorer-lite.exe");
        let dir_shell = format!(r"{base}\Directory\shell");
        let drive_shell = format!(r"{base}\Drive\shell");

        // The user already had their own default verb for drives.
        imp::set(&drive_shell, "", "cmd").unwrap();

        assert!(!is_registered_in(&base));
        register_in(&base, exe).unwrap();
        assert!(is_registered_in(&base));
        assert_eq!(
            imp::get(&format!(r"{dir_shell}\{VERB}\command"), "").unwrap(),
            "\"C:\\Apps\\Explorer Lite\\explorer-lite.exe\" \"%1\""
        );
        assert_eq!(imp::get(&drive_shell, "").as_deref(), Some(VERB));
        let win_e = format!(r"{base}\CLSID\{WIN_E_CLSID}\shell\opennewwindow\command");
        assert_eq!(imp::get(&win_e, "DelegateExecute").as_deref(), Some(""));

        let folder_open = format!(r"{base}\Folder\shell\open\command");
        assert_eq!(imp::get(&folder_open, "").unwrap(), "\"C:\\Apps\\Explorer Lite\\explorer-lite.exe\" \"%1\"");
        assert_eq!(imp::get(&folder_open, "DelegateExecute").as_deref(), Some(""));
        assert!(imp::exists(&format!(r"{base}\Folder\shell\explore\command")));
        assert!(imp::exists(&format!(r"{base}\CLSID\{WIN_E_CLSID}\shell\open\command")));

        // Registering twice must not lose the remembered previous verb.
        register_in(&base, exe).unwrap();

        unregister_in(&base).unwrap();
        assert!(!is_registered_in(&base));
        assert_eq!(imp::get(&dir_shell, ""), None);
        assert_eq!(imp::get(&drive_shell, "").as_deref(), Some("cmd"));
        assert!(!imp::exists(&format!(r"{dir_shell}\{VERB}")));
        assert!(!imp::exists(&format!(r"{base}\CLSID\{WIN_E_CLSID}")));
        assert!(!imp::exists(&format!(r"{base}\Folder\shell\open")));
        assert!(!imp::exists(&format!(r"{base}\Folder\shell\explore")));

        // Someone else's Win+E handler is left alone.
        let clsid = format!(r"{base}\CLSID\{WIN_E_CLSID}");
        imp::set(&format!(r"{clsid}\shell\opennewwindow\command"), "", "other.exe").unwrap();
        register_in(&base, exe).unwrap();
        assert_eq!(imp::get(&format!(r"{clsid}\shell\opennewwindow\command"), "").as_deref(), Some("other.exe"));
        unregister_in(&base).unwrap();
        assert!(imp::exists(&clsid));

        imp::delete_tree(&base).unwrap();
        assert!(!imp::exists(&base));
    }
}
