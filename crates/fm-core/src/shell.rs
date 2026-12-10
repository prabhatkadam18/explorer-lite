//! Hand-offs to the Windows shell: open with the default app, show in Explorer.

use std::io;
use std::path::Path;

/// Open a file with its default program (or a folder in Windows Explorer).
#[cfg(windows)]
pub fn open(path: &Path) -> io::Result<()> {
    shell_execute(path, "open")
}

/// Show the Windows "Open with" dialog for a file.
#[cfg(windows)]
pub fn open_with(path: &Path) -> io::Result<()> {
    shell_execute(path, "openas")
}

#[cfg(windows)]
fn shell_execute(path: &Path, verb: &str) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let file = wide(path.as_os_str());
    let verb = wide(std::ffi::OsStr::new(verb));
    const SW_SHOWNORMAL: i32 = 1;
    // SAFETY: all strings are NUL-terminated UTF-16 that outlive the call.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean success.
    if r as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!("Windows could not open the item (code {})", r as isize)))
    }
}

/// Show the Windows Properties dialog for an item (all tabs: security, details, ...).
#[cfg(windows)]
pub fn show_properties(path: &Path, owner: isize) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW};

    let file: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let verb: Vec<u16> = "properties".encode_utf16().chain(Some(0)).collect();
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_INVOKEIDLIST;
    info.hwnd = owner as _;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = 1;
    // SAFETY: the struct is fully initialized and the strings outlive the call.
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
pub fn show_properties(_path: &Path, _owner: isize) -> io::Result<()> {
    Err(io::Error::other("only supported on Windows"))
}

/// Open a folder in Windows Explorer itself. Starts explorer.exe directly:
/// asking the shell to "open" the folder would come straight back to this app
/// when it is the default file manager.
#[cfg(windows)]
pub fn open_in_explorer(path: &Path) -> io::Result<()> {
    std::process::Command::new("explorer.exe").arg(path).spawn().map(|_| ())
}

#[cfg(not(windows))]
pub fn open_in_explorer(_path: &Path) -> io::Result<()> {
    Err(io::Error::other("only supported on Windows"))
}

/// Is this window the one the user is working in?
#[cfg(windows)]
pub fn is_foreground(hwnd: isize) -> bool {
    // SAFETY: plain query.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as isize == hwnd }
}

/// Flash the taskbar button until the window is brought to the front.
#[cfg(windows)]
pub fn flash_window(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FlashWindowEx, FLASHWINFO, FLASHW_ALL, FLASHW_TIMERNOFG};
    if hwnd == 0 {
        return;
    }
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd: hwnd as _,
        dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    // SAFETY: fully initialized struct.
    unsafe {
        FlashWindowEx(&info);
    }
}

#[cfg(not(windows))]
pub fn is_foreground(_hwnd: isize) -> bool {
    true
}

#[cfg(not(windows))]
pub fn flash_window(_hwnd: isize) {}

/// Open Windows Explorer with the item selected.
#[cfg(windows)]
pub fn reveal_in_explorer(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()
        .map(|_| ())
}

#[cfg(not(windows))]
pub fn open(_path: &Path) -> io::Result<()> {
    Err(io::Error::other("only supported on Windows"))
}

#[cfg(not(windows))]
pub fn open_with(_path: &Path) -> io::Result<()> {
    Err(io::Error::other("only supported on Windows"))
}

#[cfg(not(windows))]
pub fn reveal_in_explorer(_path: &Path) -> io::Result<()> {
    Err(io::Error::other("only supported on Windows"))
}
