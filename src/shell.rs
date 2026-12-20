//! Safe ShellExecuteW helpers shared between standalone and Microsoft Store builds.

use crate::wide;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Opens an `https://` URL in the user's default browser.
#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub fn open_https_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    shell_open(url);
}

/// Opens an existing local directory in File Explorer.
pub fn open_local_folder(path: &Path) {
    if !path.is_dir() {
        return;
    }
    let s = path.to_string_lossy();
    shell_open(&s);
}

fn shell_open(target: &str) {
    let op = wide("open");
    let t = wide(target);
    // SAFETY: `op` and `t` are NUL-terminated UTF-16 buffers valid for the duration of the call.
    unsafe {
        ShellExecuteW(
            null_mut(),
            op.as_ptr(),
            t.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}
