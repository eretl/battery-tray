//! Manual update check against the GitHub repository's latest release.
//!
//! Nothing runs on its own: the Settings page's button starts [`check`], and only after the
//! user presses "Update" does [`install`] download anything. Installed copies (with Inno
//! Setup's uninstaller next to the exe) run the new setup; portable copies swap their exe
//! (the running one is renamed to `.old`, which the next start deletes).

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::core::w;

/// "owner/name" from Cargo.toml's `repository`.
fn repo() -> &'static str {
    env!("CARGO_PKG_REPOSITORY").trim_end_matches('/').trim_start_matches("https://github.com/")
}

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// The setup and the bare exe, when the release has them.
    pub setup_url: Option<String>,
    pub exe_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading,
    /// The check itself failed (offline, no release yet, rate limit).
    Failed,
    InstallFailed,
}

/// "v1.2.3" / "1.2" → (1, 2, 3) / (1, 2, 0).
fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).map(|p| p.parse::<u32>());
    let major = it.next()?.ok()?;
    let minor = it.next().and_then(|p| p.ok()).unwrap_or(0);
    let patch = it.next().and_then(|p| p.ok()).unwrap_or(0);
    Some((major, minor, patch))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((parse_version(candidate), parse_version(current)), (Some(a), Some(b)) if a > b)
}

/// The string values of every `"key": "value"` in a JSON text (GitHub's release JSON
/// has no escapes in the fields used here).
fn json_strings<'a>(json: &'a str, key: &str) -> Vec<&'a str> {
    let pat = format!("\"{key}\"");
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(i) = rest.find(&pat) {
        rest = &rest[i + pat.len()..];
        let after = rest.trim_start();
        let Some(after) = after.strip_prefix(':') else { continue };
        let after = after.trim_start();
        if let Some(v) = after.strip_prefix('"') {
            if let Some(end) = v.find('"') {
                out.push(&v[..end]);
            }
        }
    }
    out
}

fn parse_release(json: &str) -> Option<Release> {
    let version = json_strings(json, "tag_name").first()?.trim_start_matches(['v', 'V']).to_string();
    let urls = json_strings(json, "browser_download_url");
    let find = |suffix: &str| urls.iter().find(|u| u.to_ascii_lowercase().ends_with(suffix)).map(|u| u.to_string());
    Some(Release { version, setup_url: find("-setup.exe"), exe_url: find("/batterytray.exe") })
}

/// GET over HTTPS; follows redirects (release assets redirect to a CDN).
fn get(url: &str, limit: usize) -> Option<Vec<u8>> {
    fetch(url, limit).ok()
}

/// Like `get`, but Err carries the HTTP status (0 = no response).
fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, u32> {
    let rest = url.strip_prefix("https://").ok_or(0u32)?;
    let (host, path) = rest.split_once('/').map_or((rest, "/".to_string()), |(h, p)| (h, format!("/{p}")));
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (host_w, path_w) = (wide(host), wide(&path));
    unsafe {
        let session = WinHttpOpen(w!("BatteryTray-Updater"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null_mut(), null_mut(), 0);
        if session.is_null() {
            return Err(0);
        }
        WinHttpSetTimeouts(session, 10_000, 10_000, 15_000, 30_000);
        let conn = WinHttpConnect(session, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT as u16, 0);
        let req = if conn.is_null() {
            null_mut()
        } else {
            WinHttpOpenRequest(conn, w!("GET"), path_w.as_ptr(), null_mut(), null_mut(), null_mut(), WINHTTP_FLAG_SECURE)
        };
        let mut body = Err(0);
        if !req.is_null() {
            let headers = wide("Accept: application/vnd.github+json\r\n");
            let sent = WinHttpSendRequest(req, headers.as_ptr(), u32::MAX, null_mut(), 0, 0, 0) != 0
                && WinHttpReceiveResponse(req, null_mut()) != 0;
            let mut status = 0u32;
            let mut size = 4u32;
            let ok = sent
                && WinHttpQueryHeaders(
                    req,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    null_mut(),
                    &mut status as *mut u32 as *mut c_void,
                    &mut size,
                    null_mut(),
                ) != 0;
            if ok && status != 200 {
                body = Err(status);
            }
            let ok = ok && status == 200;
            if ok {
                let mut data = Vec::new();
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let mut n = 0u32;
                    if WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n) == 0 {
                        data.clear();
                        break;
                    }
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&buf[..n as usize]);
                    if data.len() > limit {
                        data.clear();
                        break;
                    }
                }
                if !data.is_empty() {
                    body = Ok(data);
                }
            }
            WinHttpCloseHandle(req);
        }
        if !conn.is_null() {
            WinHttpCloseHandle(conn);
        }
        WinHttpCloseHandle(session);
        body
    }
}

/// Looks up the latest release (blocking; run it off the UI thread).
pub fn check() -> Status {
    // In dev builds BATTERY_TRAY_UPDATE_REPO ("owner/name") checks another repository.
    #[cfg(feature = "dev")]
    let repo = std::env::var("BATTERY_TRAY_UPDATE_REPO").unwrap_or_else(|_| repo().to_string());
    #[cfg(not(feature = "dev"))]
    let repo = repo();
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    match fetch(&url, 1 << 20) {
        Ok(body) => match parse_release(&String::from_utf8_lossy(&body)) {
            Some(r) if is_newer(&r.version, CURRENT) => Status::Available(r),
            Some(_) => Status::UpToDate,
            None => Status::Failed,
        },
        Err(404) => Status::UpToDate, // no release published yet
        Err(_) => Status::Failed,
    }
}

fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// Installed by the setup (Inno Setup puts its uninstaller next to the exe).
pub fn is_installed() -> bool {
    exe_path().and_then(|p| p.parent().map(|d| d.join("unins000.exe").exists())).unwrap_or(false)
}

fn old_path(exe: &Path) -> PathBuf {
    exe.with_extension("exe.old")
}

/// Removes the exe a portable update left behind.
pub fn cleanup() {
    if let Some(exe) = exe_path() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

/// Downloads and starts the update (blocking). Ok(()) means the caller should quit now:
/// the setup or the new exe is running.
pub fn install(r: &Release) -> Result<(), ()> {
    let exe = exe_path().ok_or(())?;
    let run = |path: &Path, args: &str| -> Result<(), ()> {
        let file: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
        let params: Vec<u16> = args.encode_utf16().chain([0]).collect();
        let r = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(null_mut(), w!("open"), file.as_ptr(), params.as_ptr(), null_mut(), 1)
        };
        if r as usize > 32 { Ok(()) } else { Err(()) }
    };
    match (&r.setup_url, &r.exe_url) {
        (Some(url), _) if is_installed() || r.exe_url.is_none() => {
            let data = get(url, 64 << 20).ok_or(())?;
            let path = std::env::temp_dir().join(format!("BatteryTray-{}-setup.exe", r.version));
            std::fs::write(&path, data).map_err(|_| ())?;
            // Silent upgrade in place; /UPDATE=1 makes the setup start the app again.
            run(&path, "/SILENT /SP- /SUPPRESSMSGBOXES /NOCANCEL /UPDATE=1")
        }
        (_, Some(url)) => {
            let data = get(url, 64 << 20).ok_or(())?;
            if data.len() < 64 * 1024 || &data[..2] != b"MZ" {
                return Err(()); // not an exe
            }
            let new = exe.with_extension("exe.new");
            std::fs::write(&new, data).map_err(|_| ())?;
            let old = old_path(&exe);
            let _ = std::fs::remove_file(&old);
            // A running exe can be renamed, not overwritten.
            std::fs::rename(&exe, &old).map_err(|_| ())?;
            if std::fs::rename(&new, &exe).is_err() {
                let _ = std::fs::rename(&old, &exe);
                return Err(());
            }
            run(&exe, "--updated")
        }
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(is_newer("2", "1.9.9"));
        assert!(!is_newer("v1.0.0", "1.0.0"));
        assert!(!is_newer("0.9.0", "1.0.0"));
        assert!(!is_newer("nightly", "1.0.0"));
    }

    #[test]
    fn release_json() {
        let json = r#"{"url":"x","tag_name": "v1.2.0","name":"1.2.0","assets":[
            {"name":"BatteryTray-1.2.0-portable.zip","browser_download_url":"https://github.com/o/r/releases/download/v1.2.0/BatteryTray-1.2.0-portable.zip"},
            {"name":"BatteryTray-1.2.0-setup.exe","browser_download_url":"https://github.com/o/r/releases/download/v1.2.0/BatteryTray-1.2.0-setup.exe"},
            {"name":"BatteryTray.exe","browser_download_url":"https://github.com/o/r/releases/download/v1.2.0/BatteryTray.exe"}]}"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.version, "1.2.0");
        assert!(r.setup_url.unwrap().ends_with("-setup.exe"));
        assert!(r.exe_url.unwrap().ends_with("/BatteryTray.exe"));
    }

    #[test]
    fn repo_from_cargo() {
        assert_eq!(repo().split('/').count(), 2);
    }
}
