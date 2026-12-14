// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod address_bar;
mod app;
mod chrome;
mod drag;
mod icons;
mod item_menu;
mod props_view;
mod style;
mod tab;
mod thumbs;
mod undo;
mod widgets;

use eframe::egui;
use fm_core::cli::{self, Parsed, Request};
use fm_core::{default_fm, single};
use std::path::Path;


fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);

    // `--reset`: undo everything Explorer Lite changed in Windows, and its
    // settings, without opening a window (works even if the app will not start).
    if has(cli::FLAG_RESET) {
        let report = fm_core::reset::reset_to_windows_defaults(true);
        message_box("Explorer Lite: reset to Windows defaults", &report.summary());
        std::process::exit(if report.errors.is_empty() { 0 } else { 1 });
    }

    // `--set-default` / `--unset-default`: change the registration and exit.
    if has(cli::FLAG_SET_DEFAULT) || has(cli::FLAG_UNSET_DEFAULT) {
        let result = if has(cli::FLAG_SET_DEFAULT) {
            std::env::current_exe().and_then(|exe| default_fm::register(&exe))
        } else {
            default_fm::unregister()
        };
        if let Err(e) = &result {
            eprintln!("{e}");
        }
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }

    let mut requests = match cli::parse(&args) {
        Parsed::Requests(r) => r,
        Parsed::Unsupported => {
            // Control Panel pages, shell: locations and the like: Windows Explorer's job.
            hand_to_explorer(&args);
            return Ok(());
        }
    };
    // A running window has its own working folder: make relative paths absolute first.
    if let Ok(cwd) = std::env::current_dir() {
        for r in &mut requests {
            let (Request::Open(s) | Request::Select(s)) = r;
            if !Path::new(s.as_str()).is_absolute() && cwd.join(s.as_str()).exists() {
                *s = cwd.join(s.as_str()).display().to_string();
            }
        }
    }

    // One window: hand the request to it and leave. `--new-window` opts out.
    let single_instance = !has(cli::FLAG_NEW_WINDOW);
    if single_instance {
        let message = if requests.is_empty() { "new".to_string() } else { cli::encode(&requests) };
        if let Ok(true) = single::send(&message) {
            return Ok(());
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Explorer Lite")
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([640.0, 400.0])
            // See-through, so Windows' blur can show behind the app (glass).
            .with_transparent(true),
        ..Default::default()
    };
    // Settings, the first folder and the helpers start now, while Windows
    // creates the window (which takes most of the start-up time).
    let mut app = app::App::early(requests, single_instance);
    eframe::run_native(
        "Explorer Lite",
        options,
        Box::new(move |cc| {
            app.attach(cc);
            Ok(Box::new(app))
        }),
    )
}

/// Start Windows Explorer with these arguments. As the default file manager
/// this app is what Windows starts for folders, so if Explorer ever sent the
/// same request straight back, the two would bounce it forever: the same
/// request arriving again within a few seconds is dropped instead.
fn hand_to_explorer(args: &[String]) {
    let stamp = std::env::temp_dir().join("explorer-lite-handoff.txt");
    let key = args.join("\u{1f}");
    let recent = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < 3);
    if recent && std::fs::read_to_string(&stamp).is_ok_and(|s| s == key) {
        return;
    }
    let _ = std::fs::write(&stamp, &key);
    let _ = std::process::Command::new("explorer.exe").args(args).spawn();
}

/// A plain Windows message box (the app has no console window to print to).
fn message_box(title: &str, text: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
        let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (t, m) = (w(title), w(text));
        // SAFETY: NUL-terminated strings; no owner window.
        unsafe {
            MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONINFORMATION);
        }
    }
    #[cfg(not(windows))]
    println!("{title}\n{text}");
}
