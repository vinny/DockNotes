//! Checks GitHub Releases for a newer version of `docknotes.exe` using WinHTTP (zero external HTTP crates).
//! Verifies downloaded binaries against `SHA256SUMS.txt` using Windows CNG (`bcrypt.dll`) before replacing
//! the running executable.

use crate::i18n::t;
use crate::{diag, init_com, notify, settings, shell, wide};
use serde::Deserialize;
use std::ffi::c_void;
use std::fs;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDNO, IDYES, MB_ICONINFORMATION, MB_SETFOREGROUND, MB_YESNOCANCEL,
};

const MAX_DOWNLOAD_BYTES: usize = 32 * 1024 * 1024;
const ALLOWED_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

static CHECKING: AtomicBool = AtomicBool::new(false);

struct ResetFlag(&'static AtomicBool);
impl Drop for ResetFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a valid WinHTTP handle owned uniquely by this guard.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

#[derive(Deserialize, Debug)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize, Debug, Clone)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub html_url: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub sums_url: Option<String>,
}

pub fn check_in_background(interactive: bool, on_exit_for_restart: fn()) {
    if CHECKING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let _guard = ResetFlag(&CHECKING);
        init_com();
        clean_old_binary();
        if interactive {
            let tr = t();
            let _ = notify::show(tr.update_checking_title, tr.update_checking_body);
        }

        let repo = settings::github_repo();
        match fetch_latest_release(&repo) {
            Ok(Some(info)) => {
                diag::event("update", format!("new version available: {}", info.version));
                prompt_and_apply(&info, on_exit_for_restart);
            }
            Ok(None) => {
                if interactive {
                    let tr = t();
                    let body = format!(
                        "{} (v{})",
                        tr.update_up_to_date_body,
                        env!("CARGO_PKG_VERSION")
                    );
                    let _ = notify::show(tr.update_up_to_date_title, &body);
                }
            }
            Err(e) => {
                diag::event("update", format!("check failed: {e}"));
                if interactive {
                    let tr = t();
                    let _ = notify::show(tr.update_failed_title, &e);
                }
            }
        }
    });
}

pub fn clean_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("old.exe");
        if old.exists() {
            let _ = fs::remove_file(old);
        }
    }
}

fn prompt_and_apply(info: &UpdateInfo, on_exit_for_restart: fn()) {
    let tr = t();
    let msg = tr.update_prompt_install.replace("{ver}", &info.version);
    let text = wide(&msg);
    let title = wide(tr.update_available_title);
    // SAFETY: `text` and `title` are valid NUL-terminated UTF-16 slices.
    let choice = unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_YESNOCANCEL | MB_ICONINFORMATION | MB_SETFOREGROUND,
        )
    };
    if choice == IDYES {
        if let (Some(asset_name), Some(asset_url), Some(sums_url)) =
            (&info.asset_name, &info.asset_url, &info.sums_url)
        {
            match download_verify_and_replace(asset_name, asset_url, sums_url) {
                Ok(()) => {
                    let _ = notify::show(tr.update_installed_title, tr.update_installed_body);
                    crate::widget::release_instance_mutex();
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = std::process::Command::new(exe)
                            .arg("--restarting")
                            .spawn();
                        on_exit_for_restart();
                    }
                }
                Err(e) => {
                    diag::event("update", format!("self-update aborted: {e}"));
                    shell::open_https_url(&info.html_url);
                }
            }
        } else {
            shell::open_https_url(&info.html_url);
        }
    } else if choice == IDNO {
        shell::open_https_url(&info.html_url);
    }
}

fn download_verify_and_replace(
    asset_name: &str,
    asset_url: &str,
    sums_url: &str,
) -> Result<(), String> {
    let sums_bytes = https_get_url(sums_url)?;
    let sums_text = String::from_utf8_lossy(&sums_bytes);
    let expected_hash = parse_sha256sums(&sums_text, asset_name)
        .ok_or_else(|| format!("SHA256SUMS.txt does not contain an entry for {asset_name}"))?;

    let bytes = https_get_url(asset_url)?;
    if bytes.len() < 4096 || &bytes[0..2] != b"MZ" {
        return Err("downloaded file is not a valid Windows executable".into());
    }

    let actual_hash = sha256_hex(&bytes)?;
    if !actual_hash.eq_ignore_ascii_case(&expected_hash) {
        return Err(format!(
            "SHA-256 mismatch for {asset_name}: expected {expected_hash}, got {actual_hash}"
        ));
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let tmp = exe.with_extension("new.exe");
    let old = exe.with_extension("old.exe");

    fs::write(&tmp, &bytes).map_err(|e| format!("failed to write update: {e}"))?;
    let _ = fs::remove_file(&old);
    fs::rename(&exe, &old).map_err(|e| format!("failed to move running exe: {e}"))?;
    if let Err(e) = fs::rename(&tmp, &exe) {
        let _ = fs::rename(&old, &exe);
        return Err(format!("failed to activate new exe: {e}"));
    }
    Ok(())
}

pub fn is_valid_repo_slug(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let valid_part = |p: &str| {
        !p.is_empty()
            && p.len() <= 100
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    valid_part(owner) && valid_part(name)
}

fn is_allowed_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    ALLOWED_HOSTS.iter().any(|&allowed| h == allowed)
}

fn select_asset_for_arch(assets: &[Asset], is_arm64: bool) -> Option<&Asset> {
    if is_arm64 {
        assets.iter().find(|a| {
            let n = a.name.to_ascii_lowercase();
            n.ends_with(".exe") && n.contains("arm64")
        })
    } else {
        assets.iter().find(|a| {
            let n = a.name.to_ascii_lowercase();
            n.ends_with(".exe") && n.contains("docknotes") && !n.contains("arm64")
        })
    }
}

pub fn fetch_latest_release(repo: &str) -> Result<Option<UpdateInfo>, String> {
    if !is_valid_repo_slug(repo) {
        return Err(format!("invalid GitHub repository slug: {repo}"));
    }
    let path = format!("/repos/{repo}/releases/latest");
    let body = https_get("api.github.com", &path)?;
    let rel: Release =
        serde_json::from_slice(&body).map_err(|e| format!("invalid GitHub response: {e}"))?;

    let current = env!("CARGO_PKG_VERSION");
    if !is_newer_version(current, &rel.tag_name) {
        return Ok(None);
    }

    let picked = select_asset_for_arch(&rel.assets, cfg!(target_arch = "aarch64"));
    let sums_url = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone());

    Ok(Some(UpdateInfo {
        version: rel.tag_name,
        html_url: rel.html_url,
        asset_name: picked.map(|a| a.name.clone()),
        asset_url: picked.map(|a| a.browser_download_url.clone()),
        sums_url,
    }))
}

fn parse_sha256sums(contents: &str, filename: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let hash = iter.next()?;
        let name = iter.next()?.trim_start_matches('*');
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && name.eq_ignore_ascii_case(filename)
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn sha256_hex(data: &[u8]) -> Result<String, String> {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptCloseAlgorithmProvider, BCryptHash, BCryptOpenAlgorithmProvider,
        BCRYPT_SHA256_ALGORITHM,
    };

    let mut alg: *mut c_void = null_mut();
    // SAFETY: `alg` is written by BCryptOpenAlgorithmProvider and closed unconditionally before return.
    unsafe {
        let status = BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, null(), 0);
        if status != 0 || alg.is_null() {
            return Err(format!("BCryptOpenAlgorithmProvider failed: {status:#x}"));
        }
        let mut digest = [0u8; 32];
        let hash_status = BCryptHash(
            alg,
            null(),
            0,
            data.as_ptr(),
            data.len() as u32,
            digest.as_mut_ptr(),
            digest.len() as u32,
        );
        BCryptCloseAlgorithmProvider(alg, 0);
        if hash_status != 0 {
            return Err(format!("BCryptHash failed: {hash_status:#x}"));
        }
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
        }
        Ok(hex)
    }
}

fn https_get_url(url: &str) -> Result<Vec<u8>, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "only https:// URLs are supported".to_string())?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if !is_allowed_host(host) {
        return Err(format!("disallowed download host: {host}"));
    }
    https_get(host, path)
}

fn https_get(host: &str, path: &str) -> Result<Vec<u8>, String> {
    if !is_allowed_host(host) {
        return Err(format!("disallowed host: {host}"));
    }
    // SAFETY: All WinHTTP handles are owned by `WinHttpHandle` RAII guards and dropped in reverse order.
    unsafe {
        let agent = wide(&format!("DockNotes/{}", env!("CARGO_PKG_VERSION")));
        let session = WinHttpHandle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ));
        if session.0.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let _ = WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 10000);

        let host_w = wide(host);
        let connect = WinHttpHandle(WinHttpConnect(
            session.0,
            host_w.as_ptr(),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            return Err("WinHttpConnect failed".into());
        }

        let verb = wide("GET");
        let path_w = wide(path);
        let request = WinHttpHandle(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        ));
        if request.0.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }

        let headers = wide("Accept: application/vnd.github+json\r\n");
        let sent = WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            (headers.len() - 1) as u32,
            null(),
            0,
            0,
            0,
        );
        if sent == 0 || WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return Err("WinHttpSendRequest/ReceiveResponse failed".into());
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            null_mut(),
        );
        if status != 200 {
            return Err(format!("HTTP status {status}"));
        }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut avail) == 0 || avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                avail,
                &mut read,
            ) == 0
                || read == 0
            {
                break;
            }
            chunk.truncate(read as usize);
            out.extend_from_slice(&chunk);
            if out.len() > MAX_DOWNLOAD_BYTES {
                return Err("downloaded file exceeded maximum allowed size".into());
            }
        }

        Ok(out)
    }
}

fn is_newer_version(current: &str, latest_tag: &str) -> bool {
    let parse = |s: &str| -> (u32, u32, u32) {
        let clean = s.trim().trim_start_matches(['v', 'V']);
        let mut parts = clean
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<u32>().ok());
        (
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
        )
    };
    parse(latest_tag) > parse(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
    }

    #[test]
    fn validates_repo_slugs_and_hosts() {
        assert!(is_valid_repo_slug("vinny/DockNotes"));
        assert!(!is_valid_repo_slug("vinny/DockNotes/extra"));
        assert!(!is_valid_repo_slug("evil.com?foo=bar/repo"));
        assert!(!is_valid_repo_slug(""));
        assert!(is_allowed_host("api.github.com"));
        assert!(is_allowed_host("objects.githubusercontent.com"));
        assert!(!is_allowed_host("evil.example.com"));
    }

    #[test]
    fn selects_matching_architecture_asset() {
        let assets = vec![
            Asset {
                name: "docknotes-arm64.exe".into(),
                browser_download_url: "https://github.com/a".into(),
            },
            Asset {
                name: "docknotes.exe".into(),
                browser_download_url: "https://github.com/b".into(),
            },
        ];
        assert_eq!(
            select_asset_for_arch(&assets, false).map(|a| a.name.as_str()),
            Some("docknotes.exe")
        );
        assert_eq!(
            select_asset_for_arch(&assets, true).map(|a| a.name.as_str()),
            Some("docknotes-arm64.exe")
        );
    }

    #[test]
    fn parses_sha256sums_and_hashes_with_cng() {
        let expected = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let text = format!("\u{feff}{expected}  docknotes.exe\n");
        assert_eq!(
            parse_sha256sums(&text, "docknotes.exe").as_deref(),
            Some(expected)
        );
        assert_eq!(sha256_hex(b"").unwrap(), expected);
    }
}
