//! One running window per user: a second launch hands its request to the
//! first over a named pipe and exits, so folders open as tabs.

use std::io;

/// Debug builds use their own pipe, so test runs never talk to the installed app.
fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let kind = if cfg!(debug_assertions) { "-debug" } else { "" };
    let user: String = user.chars().filter(|c| c.is_alphanumeric()).collect();
    format!(r"\\.\pipe\ExplorerLite{kind}-{user}")
}

/// Send a message to the running window. `Ok(false)` if there is none.
pub fn send(message: &str) -> io::Result<bool> {
    imp::send(&pipe_name(), message)
}

/// Listen for messages from later launches; `on_message` runs on a worker
/// thread. Returns false if another window is already listening.
pub fn listen(on_message: impl Fn(String) + Send + 'static) -> bool {
    imp::listen(pipe_name(), Box::new(on_message))
}

#[cfg(windows)]
mod imp {
    use std::io::{self, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    const MAX_MESSAGE: usize = 256 * 1024;

    pub fn send(name: &str, message: &str) -> io::Result<bool> {
        let mut pipe = match std::fs::OpenOptions::new().write(true).open(name) {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            // All instances busy for a moment: one short retry.
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(150));
                match std::fs::OpenOptions::new().write(true).open(name) {
                    Ok(p) => p,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                    Err(e) => return Err(e),
                }
            }
        };
        // Let the running window come to the front (Windows only allows that
        // with permission from the process the user just started).
        // SAFETY: plain call; u32::MAX means "any process".
        unsafe {
            AllowSetForegroundWindow(u32::MAX);
        }
        pipe.write_all(message.as_bytes())?;
        pipe.flush()?;
        Ok(true)
    }

    struct Pipe(HANDLE);
    // SAFETY: the handle is only used from the one listener thread it is moved to.
    unsafe impl Send for Pipe {}

    fn create(name: &[u16], first: bool) -> HANDLE {
        let open_mode = PIPE_ACCESS_INBOUND | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        // SAFETY: `name` is NUL-terminated; default security (this user only, plus system).
        unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                0,
                4096,
                0,
                null(),
            )
        }
    }

    pub fn listen(name: String, on_message: Box<dyn Fn(String) + Send>) -> bool {
        let wide: Vec<u16> = std::ffi::OsStr::new(&name).encode_wide().chain(Some(0)).collect();
        // FIRST_PIPE_INSTANCE fails if someone already owns the name.
        let first = create(&wide, true);
        if first == INVALID_HANDLE_VALUE {
            return false;
        }
        let first = Pipe(first);
        std::thread::spawn(move || {
            let mut pipe = first;
            loop {
                // SAFETY: valid pipe handle owned by this thread; blocking calls.
                unsafe {
                    let connected = ConnectNamedPipe(pipe.0, null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED;
                    if connected {
                        let mut data = Vec::new();
                        let mut buf = [0u8; 4096];
                        loop {
                            let mut read = 0u32;
                            let ok = ReadFile(pipe.0, buf.as_mut_ptr(), buf.len() as u32, &mut read, null_mut());
                            if ok == 0 || read == 0 || data.len() > MAX_MESSAGE {
                                break;
                            }
                            data.extend_from_slice(&buf[..read as usize]);
                        }
                        on_message(String::from_utf8_lossy(&data).into_owned());
                    }
                    DisconnectNamedPipe(pipe.0);
                    CloseHandle(pipe.0);
                }
                let next = create(&wide, false);
                if next == INVALID_HANDLE_VALUE {
                    return;
                }
                pipe = Pipe(next);
            }
        });
        true
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    pub fn send(_name: &str, _message: &str) -> io::Result<bool> {
        Ok(false)
    }
    pub fn listen(_name: String, _on_message: Box<dyn Fn(String) + Send>) -> bool {
        false
    }
}
