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
    /// The setup and the bare exe, when the release has them (with their digests).
    pub setup: Option<Asset>,
    pub exe: Option<Asset>,
}

/// A release file: where to download it, and the SHA-256 GitHub computed when it was
/// uploaded (the `digest` of the asset in the release JSON).
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub url: String,
    pub sha256: [u8; 32],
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
        if let Some(v) = string_value(rest) {
            out.push(v);
        }
    }
    out
}

/// The string value right after a key (`: "value"`), if the value is a string.
fn string_value(after_key: &str) -> Option<&str> {
    let v = after_key.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(&v[..v.find('"')?])
}

/// "sha256:<64 hex digits>" → the digest.
fn parse_digest(s: &str) -> Option<[u8; 32]> {
    let hex = s.strip_prefix("sha256:")?.as_bytes();
    if hex.len() != 64 {
        return None;
    }
    let nib = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = nib(hex[2 * i])? << 4 | nib(hex[2 * i + 1])?;
    }
    Some(out)
}

/// The release's files. Each asset's `digest` precedes its `browser_download_url`, the
/// last field of the asset object, so a URL's digest is the one `"digest"` between it and
/// the previous URL. Only files from this repository's own releases are accepted; a file
/// without a digest is left out (and so never installed).
fn parse_assets(json: &str, repo: &str) -> Vec<Asset> {
    let key = "\"browser_download_url\"";
    let prefix = format!("https://github.com/{repo}/releases/download/");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = json[from..].find(key).map(|i| i + from) {
        let before = &json[from..i];
        let digests = json_strings(before, "digest");
        // Only this URL's value: scanning the rest of the text for every asset would make
        // parsing quadratic in the number of assets.
        let url = string_value(&json[i + key.len()..]);
        from = i + key.len();
        let (Some(url), [digest]) = (url, digests.as_slice()) else { continue };
        if let (true, Some(sha256)) = (url.starts_with(&prefix), parse_digest(digest)) {
            out.push(Asset { url: url.to_string(), sha256 });
        }
    }
    out
}

fn parse_release(json: &str, repo: &str) -> Option<Release> {
    let version = json_strings(json, "tag_name").first()?.trim_start_matches(['v', 'V']).to_string();
    let assets = parse_assets(json, repo);
    let find = |suffix: &str| assets.iter().find(|a| a.url.to_ascii_lowercase().ends_with(suffix)).cloned();
    Some(Release { version, setup: find("-setup.exe"), exe: find("/batterytray.exe") })
}

/// SHA-256 of `data` (Windows CNG).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut out = [0u8; 32];
    // Over 4 GB is not possible here (downloads are capped at 64 MB).
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, null_mut(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 32) };
    assert!(status == 0, "BCryptHash failed: {status:#x}");
    out
}

/// Downloads an asset and checks it against its digest.
fn download(a: &Asset) -> Result<Vec<u8>, ()> {
    let data = get(&a.url, 64 << 20).ok_or(())?;
    if sha256(&data) != a.sha256 {
        return Err(()); // corrupted or not the file that was published
    }
    Ok(data)
}

/// Opens `path` for reading so that no one else can change, replace or delete it while
/// the handle is open, and checks that it holds exactly the published file. Held while
/// the file is started, so what runs is what was checked.
fn open_verified(path: &Path, sha: &[u8; 32]) -> Result<std::fs::File, ()> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let mut f = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).map_err(|_| ())?;
    let mut data = Vec::new();
    f.read_to_end(&mut data).map_err(|_| ())?;
    if sha256(&data) != *sha {
        return Err(());
    }
    Ok(f)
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
        Ok(body) => match parse_release(&String::from_utf8_lossy(&body), &repo) {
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

/// Removes what an update left behind: the old exe of a portable update, and the
/// downloaded setups in the temp folder. A setup that is still running can't be
/// deleted; it goes at the next start.
pub fn cleanup() {
    if let Some(exe) = exe_path() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
    for setup in leftover_setups(&std::env::temp_dir()) {
        let _ = std::fs::remove_file(setup);
    }
}

/// Setups `install` downloaded into `dir`: "BatteryTray-<version>-setup-<pid>-<stamp>.exe".
fn leftover_setups(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.strip_prefix("BatteryTray-").and_then(|r| r.strip_suffix(".exe")).is_some_and(|r| r.contains("-setup-"))
            })
        })
        .collect()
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
    match (&r.setup, &r.exe) {
        (Some(setup), _) if is_installed() || r.exe.is_none() => {
            let data = download(setup)?;
            // A new file with a name no one can have prepared (create_new fails on an
            // existing one), checked again through a handle that keeps it unchanged
            // until the setup is running.
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let name = format!("BatteryTray-{}-setup-{}-{stamp}.exe", r.version, std::process::id());
            let path = std::env::temp_dir().join(name);
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|_| ())?;
            std::io::Write::write_all(&mut f, &data).map_err(|_| ())?;
            drop(f);
            let _lock = open_verified(&path, &setup.sha256)?;
            // Silent upgrade in place; /UPDATE=1 makes the setup start the app again.
            run(&path, "/SILENT /SP- /SUPPRESSMSGBOXES /NOCANCEL /UPDATE=1")
        }
        (_, Some(asset)) => {
            let data = download(asset)?;
            if data.len() < 64 * 1024 || &data[..2] != b"MZ" {
                return Err(()); // not an exe
            }
            let new = exe.with_extension("exe.new");
            let _ = std::fs::remove_file(&new);
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&new).map_err(|_| ())?;
            std::io::Write::write_all(&mut f, &data).map_err(|_| ())?;
            drop(f);
            let old = old_path(&exe);
            let _ = std::fs::remove_file(&old);
            // A running exe can be renamed, not overwritten.
            std::fs::rename(&exe, &old).map_err(|_| ())?;
            if std::fs::rename(&new, &exe).is_err() {
                let _ = std::fs::rename(&old, &exe);
                return Err(());
            }
            let Ok(_lock) = open_verified(&exe, &asset.sha256) else {
                // Changed between writing and starting: put the running version back.
                let _ = std::fs::remove_file(&exe);
                let _ = std::fs::rename(&old, &exe);
                return Err(());
            };
            run(&exe, "--updated")
        }
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftover_setups_are_found_and_nothing_else() {
        let d = std::env::temp_dir().join(format!("bt-setups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("BatteryTray-1.0.0-setup-1-2.exe")).unwrap(); // a folder: kept
        let ours = ["BatteryTray-1.1.4-setup-4242-1765800000000000000.exe", "BatteryTray-1.2.0-setup-7-8.exe"];
        let others = ["BatteryTray.exe", "BatteryTray-1.1.4-setup-1-2.exe.txt", "Other-1.0-setup-1-2.exe", "BatteryTray-portable.exe", "setup.exe"];
        for n in ours.iter().chain(&others) {
            std::fs::write(d.join(n), b"x").unwrap();
        }
        let mut found: Vec<String> = leftover_setups(&d).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        found.sort();
        let mut expected: Vec<String> = ours.iter().map(|s| s.to_string()).collect();
        expected.sort();
        assert_eq!(found, expected);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn versions() {
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(is_newer("2", "1.9.9"));
        assert!(!is_newer("v1.0.0", "1.0.0"));
        assert!(!is_newer("0.9.0", "1.0.0"));
        assert!(!is_newer("nightly", "1.0.0"));
    }

    const D1: &str = "sha256:1b73471805e182f86b1d279f022d49de36e7108f8d261e2bd29a91eaa900bef2";
    const D2: &str = "sha256:529ebb2de62e4e8491187df533482e4bbb3b47980ee4a96aa6da49ab18e3c598";

    /// The shape of GitHub's release JSON: the digest before the URL, the URL last.
    fn asset(name: &str, digest: Option<&str>, url: &str) -> String {
        let digest = digest.map_or("null".to_string(), |d| format!("\"{d}\""));
        format!(r#"{{"name":"{name}","uploader":{{"login":"o","id":1}},"size":10,"digest":{digest},"download_count":0,"browser_download_url":"{url}"}}"#)
    }

    fn release(assets: &[String]) -> String {
        format!(r#"{{"url":"x","tag_name": "v1.2.0","name":"1.2.0","assets":[{}]}}"#, assets.join(","))
    }

    /// A release with 200 assets parses fast (the response is read on every check).
    #[cfg(not(debug_assertions))]
    #[test]
    fn large_release_json_parses_fast() {
        let assets: Vec<String> = (0..200)
            .map(|k| asset(&format!("file{k}.zip"), Some(D1), &format!("https://github.com/o/r/releases/download/v1.2.0/file{k}.zip")))
            .collect();
        let json = release(&assets);
        // Best of 10 runs: the other tests run at the same time.
        let best = (0..10)
            .map(|_| {
                let t = std::time::Instant::now();
                std::hint::black_box(parse_release(&json, "o/r"));
                t.elapsed()
            })
            .min()
            .unwrap();
        if std::env::var_os("PERF_REPORT").is_some() {
            eprintln!("PERF 200-asset release: {best:?}");
        }
        assert!(best < std::time::Duration::from_millis(1), "200-asset release took {best:?}");
    }

    /// Hashing the installer (about 2.5 MB) before running it must not stall the update.
    #[cfg(not(debug_assertions))]
    #[test]
    fn sha256_of_an_installer_is_fast() {
        let data = vec![0x5Au8; 4 << 20];
        let took = (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                std::hint::black_box(sha256(&data));
                t.elapsed()
            })
            .min()
            .unwrap();
        assert!(took < std::time::Duration::from_millis(200), "4 MB took {took:?}");
    }

    #[test]
    fn release_json() {
        let json = release(&[
            asset("BatteryTray-1.2.0-portable.zip", Some(D2), "https://github.com/o/r/releases/download/v1.2.0/BatteryTray-1.2.0-portable.zip"),
            asset("BatteryTray-1.2.0-setup.exe", Some(D1), "https://github.com/o/r/releases/download/v1.2.0/BatteryTray-1.2.0-setup.exe"),
            asset("BatteryTray.exe", Some(D2), "https://github.com/o/r/releases/download/v1.2.0/BatteryTray.exe"),
        ]);
        let r = parse_release(&json, "o/r").unwrap();
        assert_eq!(r.version, "1.2.0");
        let setup = r.setup.unwrap();
        assert!(setup.url.ends_with("-setup.exe"));
        assert_eq!(setup.sha256, parse_digest(D1).unwrap());
        assert_eq!(setup.sha256[..3], [0x1b, 0x73, 0x47]);
        let exe = r.exe.unwrap();
        assert!(exe.url.ends_with("/BatteryTray.exe"));
        assert_eq!(exe.sha256, parse_digest(D2).unwrap());
    }

    #[test]
    fn files_without_digest_or_from_elsewhere_are_never_installed() {
        let json = release(&[
            asset("BatteryTray-1.2.0-setup.exe", None, "https://github.com/o/r/releases/download/v1.2.0/BatteryTray-1.2.0-setup.exe"),
            asset("BatteryTray.exe", Some(D2), "https://example.com/o/r/releases/download/v1.2.0/BatteryTray.exe"),
        ]);
        let r = parse_release(&json, "o/r").unwrap();
        assert_eq!((r.setup, r.exe), (None, None));
        // Another repository's release is not ours either.
        let json = release(&[asset("BatteryTray.exe", Some(D2), "https://github.com/x/r/releases/download/v1/BatteryTray.exe")]);
        assert_eq!(parse_release(&json, "o/r").unwrap().exe, None);
        assert_eq!(parse_digest("sha256:12"), None);
        assert_eq!(parse_digest("md5:1b73471805e182f86b1d279f022d49de36e7108f8d261e2bd29a91eaa900bef2"), None);
    }

    #[test]
    fn sha256_matches_the_standard() {
        let hex = |d: [u8; 32]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }

    #[test]
    fn a_verified_file_cannot_be_changed_while_held() {
        let path = std::env::temp_dir().join(format!("bt-verify-{}.bin", std::process::id()));
        std::fs::write(&path, b"published").unwrap();
        assert!(open_verified(&path, &sha256(b"other")).is_err());
        let lock = open_verified(&path, &sha256(b"published")).unwrap();
        assert!(std::fs::write(&path, b"swapped").is_err(), "writable while held");
        assert!(std::fs::remove_file(&path).is_err(), "deletable while held");
        assert!(std::fs::read(&path).is_ok(), "the setup must still be able to read it");
        drop(lock);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn repo_from_cargo() {
        assert_eq!(repo().split('/').count(), 2);
    }
}
