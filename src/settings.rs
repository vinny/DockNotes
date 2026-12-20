//! Registry-backed settings for DockNotes:
//! - Autostart with Windows (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`)
//! - Screen edge (Right / Left) and vertical offset
//! - Multi-monitor mode (Primary monitor vs Follow cursor across monitors)
//! - Optional plain-Markdown sync folder path
//! - Language override and Windows 11 light/dark theme detection

use crate::i18n::Lang;
use crate::wide;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::*;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_KEY: &str = r"Software\DockNotes";
const RUN_VALUE: &str = "DockNotes";
const STARTUP_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const APPROVED_ON: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub const DEFAULT_GITHUB_REPO: &str = "vinny/DockNotes";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockEdge {
    Taskbar,
    Right,
    Left,
}

pub fn light_theme() -> bool {
    read_dword(
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "SystemUsesLightTheme",
    ) == Some(1)
}

pub fn dock_edge() -> DockEdge {
    match read_dword(APP_KEY, "DockEdge") {
        Some(1) => DockEdge::Right,
        Some(2) => DockEdge::Left,
        _ => {
            if cfg!(feature = "taskbar-inject") {
                DockEdge::Taskbar
            } else {
                DockEdge::Right
            }
        }
    }
}

pub fn set_dock_edge(edge: DockEdge) {
    let val = match edge {
        DockEdge::Taskbar => 0,
        DockEdge::Right => 1,
        DockEdge::Left => 2,
    };
    write_dword(APP_KEY, "DockEdge", val);
}

pub fn multi_monitor_follow() -> bool {
    read_dword(APP_KEY, "MultiMonitorFollow") != Some(0)
}

pub fn set_multi_monitor_follow(on: bool) {
    write_dword(APP_KEY, "MultiMonitorFollow", u32::from(on));
}

pub fn sync_folder() -> Option<PathBuf> {
    read_string(APP_KEY, "SyncFolder")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

pub fn set_sync_folder(path: Option<&str>) {
    match path {
        Some(p) if !p.trim().is_empty() => write_string(APP_KEY, "SyncFolder", p),
        _ => delete_value(APP_KEY, "SyncFolder"),
    }
}

pub fn default_sync_folder() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Documents").join("DockNotesSync"))
        .or_else(|| crate::diag::app_dir().map(|d| d.join("Sync")))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Autostart {
    On,
    NoRunEntry,
    DisabledByWindows,
}

impl std::fmt::Display for Autostart {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Autostart::On => "on",
            Autostart::NoRunEntry => "off (no Run entry)",
            Autostart::DisabledByWindows => "off (turned off in Windows Startup apps)",
        })
    }
}

pub fn autostart() -> Autostart {
    if !run_entry_present() {
        Autostart::NoRunEntry
    } else if read_binary(STARTUP_APPROVED_KEY, RUN_VALUE).is_some_and(|b| is_disabled_flag(&b)) {
        Autostart::DisabledByWindows
    } else {
        Autostart::On
    }
}

pub fn autostart_enabled() -> bool {
    autostart() == Autostart::On
}

fn run_entry_present() -> bool {
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut size = 0u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        ) == ERROR_SUCCESS
    }
}

fn is_disabled_flag(approved: &[u8]) -> bool {
    approved.first().is_some_and(|b| b & 1 == 1)
}

fn write_run_entry(on: bool) {
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let data = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                v.as_ptr(),
                REG_SZ,
                data.as_ptr() as *const c_void,
                (data.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
        }
    }
}

pub fn set_autostart(on: bool) {
    write_run_entry(on);
    let (k, v) = (wide(STARTUP_APPROVED_KEY), RUN_VALUE);
    let vw = wide(v);
    unsafe {
        if on {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                vw.as_ptr(),
                REG_BINARY,
                APPROVED_ON.as_ptr() as *const c_void,
                APPROVED_ON.len() as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), vw.as_ptr());
        }
    }
    write_dword(APP_KEY, "AutostartOptOut", u32::from(!on));
}

pub fn ensure_autostart() {
    if cfg!(debug_assertions) || cfg!(feature = "store") || read_dword(APP_KEY, "AutostartOptOut") == Some(1) {
        return;
    }
    write_run_entry(true);
}

pub fn welcomed() -> bool {
    read_dword(APP_KEY, "Welcomed") == Some(1)
}

pub fn set_welcomed() {
    write_dword(APP_KEY, "Welcomed", 1);
}

pub fn language_override() -> Option<Lang> {
    read_string(APP_KEY, "Language").and_then(|s| Lang::from_code(&s))
}

pub fn active_lang() -> Lang {
    language_override().unwrap_or_else(Lang::system_default)
}

pub fn set_language_override(lang: Option<Lang>) {
    match lang {
        Some(l) => write_string(APP_KEY, "Language", l.code()),
        None => delete_value(APP_KEY, "Language"),
    }
}

#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub fn github_repo() -> String {
    if let Ok(env_repo) = std::env::var("DOCKNOTES_REPO") {
        if !env_repo.trim().is_empty() {
            return env_repo;
        }
    }
    read_string(APP_KEY, "GitHubRepo")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

#[cfg(not(feature = "store"))]
const NOTIFICATION_ICON: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon-64.png"));

#[cfg(feature = "store")]
pub fn register_app_id() {}

#[cfg(not(feature = "store"))]
pub fn register_app_id() {
    let key = format!(r"Software\Classes\AppUserModelId\{}", crate::notify::APP_ID);
    write_string(&key, "DisplayName", "DockNotes");
    if let Some(dir) = crate::diag::app_dir() {
        let icon = dir.join("icon.png");
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&icon, NOTIFICATION_ICON).is_ok()
        {
            write_string(&key, "IconUri", &icon.to_string_lossy());
        }
    }
}

pub fn windows_version() -> String {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build: u32 = read_string_in(HKEY_LOCAL_MACHINE, KEY, "CurrentBuild")
        .and_then(|b| b.parse().ok())
        .unwrap_or(0);
    let ubr = read_dword_in(HKEY_LOCAL_MACHINE, KEY, "UBR").unwrap_or(0);
    let release = read_string_in(HKEY_LOCAL_MACHINE, KEY, "DisplayVersion").unwrap_or_default();
    let name = if build >= 22000 { "Windows 11" } else { "Windows 10" };
    format!("{name} {release} build {build}.{ubr}")
}

fn write_string(key: &str, name: &str, value: &str) {
    let (k, n, data) = (wide(key), wide(name), wide(value));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            REG_SZ,
            data.as_ptr() as *const c_void,
            (data.len() * 2) as u32,
        );
    }
}

fn delete_value(key: &str, name: &str) {
    let (k, n) = (wide(key), wide(name));
    unsafe {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr());
    }
}

fn read_string(key: &str, name: &str) -> Option<String> {
    read_string_in(HKEY_CURRENT_USER, key, name)
}

fn read_string_in(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (k, n) = (wide(key), wide(name));
    let mut size = 0u32;
    // SAFETY: `k` and `n` are NUL-terminated UTF-16 strings valid for the call duration.
    // Loop handles the rare case where the registry value grows between size query and read.
    unsafe {
        if RegGetValueW(
            root,
            k.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        for _ in 0..4 {
            let mut buf = vec![0u16; (size as usize).div_ceil(2).max(1)];
            let status = RegGetValueW(
                root,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
            );
            if status == ERROR_SUCCESS {
                let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                return String::from_utf16(&buf[..len]).ok();
            }
            if status != ERROR_MORE_DATA {
                return None;
            }
        }
        None
    }
}

fn read_dword(key: &str, name: &str) -> Option<u32> {
    read_dword_in(HKEY_CURRENT_USER, key, name)
}

fn read_dword_in(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (k, n) = (wide(key), wide(name));
    let mut val = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    unsafe {
        (RegGetValueW(
            root,
            k.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut val as *mut u32 as *mut c_void,
            &mut size,
        ) == ERROR_SUCCESS)
            .then_some(val)
    }
}

fn write_dword(key: &str, name: &str, val: u32) {
    let (k, n) = (wide(key), wide(name));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            REG_DWORD,
            &val as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn read_binary(key: &str, name: &str) -> Option<Vec<u8>> {
    let (k, n) = (wide(key), wide(name));
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            null_mut(),
            &mut size,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        (RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        ) == ERROR_SUCCESS)
            .then_some(buf)
    }
}
