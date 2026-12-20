#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod diag;
mod editor;
mod i18n;
mod notes;
mod notify;
mod render;
mod settings;
mod shell;
#[cfg(feature = "self-update")]
mod updater;
mod widget;

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn init_com() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
}

fn install_crash_handler() {
    static IN_HOOK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    std::panic::set_hook(Box::new(|info| {
        if IN_HOOK.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown error".into());
        let at = match info.location() {
            Some(l) if !std::path::Path::new(l.file()).is_absolute() => {
                format!(" at {}:{}", l.file(), l.line())
            }
            _ => String::new(),
        };
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let msg = format!("{what}{at} (thread {thread})");
        diag::crash(&msg);
        if cfg!(debug_assertions) {
            eprintln!("{msg}");
            return;
        }
        let log = diag::path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "diagnostics.log".into());
        let text = wide(&format!(
            "DockNotes stopped because of an error:\n\n{msg}\n\nDiagnostics log:\n{log}"
        ));
        let title = wide("DockNotes");
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
            };
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }));
}

fn main() {
    install_crash_handler();
    match std::env::args().nth(1).as_deref() {
        Some("--list") => {
            notes::init();
            let all = notes::list_all();
            println!("DockNotes Encrypted Store ({} notes):", all.len());
            for n in all {
                println!(
                    "  [#{:02}] {:<8} {}{} | {}",
                    n.id,
                    format!("{:?}", n.color),
                    if n.pinned { "[PIN] " } else { "" },
                    if n.archived { "[ARCH] " } else { "" },
                    n.display_title()
                );
            }
        }
        Some("--seed-demo") => {
            let force = std::env::args().any(|a| a == "--force");
            if !cfg!(debug_assertions) && !force {
                eprintln!("Refusing to overwrite existing notes in release mode without --force.");
                std::process::exit(1);
            }
            let count = notes::seed_english_demo();
            println!("Seeded {count} English sample notes into DockNotes.");
        }
        #[cfg(feature = "self-update")]
        Some("--check-update") => {
            let repo = settings::github_repo();
            println!("Checking latest release on https://github.com/{repo} ...");
            match updater::fetch_latest_release(&repo) {
                Ok(Some(info)) => println!("Update available: {} ({})", info.version, info.html_url),
                Ok(None) => println!("Already up to date (v{}).", env!("CARGO_PKG_VERSION")),
                Err(e) => eprintln!("Update check failed: {e}"),
            }
        }
        _ => widget::run(),
    }
}
