//! Port of zzzzdat/update.py, version.py.
//!
//! The check is a single anonymous request to the GitHub Releases API, made
//! when the UI asks (on start-up if the setting allows, or on the button).
//! Nothing is downloaded until the person clicks Install. The asset is picked
//! by platform:
//!
//! ```text
//! Windows   "MSSB Editor Setup <version>.exe" (old), "MSSB Editor_<ver>_x64-setup.exe" (Tauri NSIS)
//!           run elevated; the installer upgrades in place
//! macOS     "MSSB Editor <version>.dmg" (old), "MSSB Editor_<ver>_<arch>.dmg" (Tauri); opened, drag to Applications
//! Linux     "*.AppImage" (Tauri), or "*linux*.zip" (old); downloaded only
//! ```
//!
//! Downloads land in the data folder under `updates/` and the installer is
//! started from there. A development build (debug, not installed) reports
//! updates but does not install them.
//!
//! VERSION is the crate version of this crate, as the port asks. The Python
//! VERSION was "0.4", so the two numbers differ until the Tauri app takes over
//! the version; see the port report.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::config::data_dir;

/// The program's version: the crate version of mssb-core.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// GitHub owner/name whose Releases carry the installers.
pub const REPO: &str = "ProjectRio/MSSB-Editor";
/// The releases page a person can open by hand.
pub const RELEASES_URL: &str = "https://github.com/ProjectRio/MSSB-Editor/releases";

/// The GitHub API address of the latest release, with `{repo}` filled in.
const API: &str = "https://api.github.com/repos/{repo}/releases/latest";
/// How long a check stays cached.
const CACHE_TTL: Duration = Duration::from_secs(600);
/// The most characters of release notes kept.
const NOTES_LIMIT: usize = 4000;
/// Timeout for each transport read while downloading (Python used a
/// per-operation socket timeout of 30 seconds).
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Whether this build installs updates. Python used `sys.frozen`: a packaged
/// program installs, a development checkout only reports. Here a debug build
/// is the development build.
const INSTALLED: bool = !cfg!(debug_assertions);

// ------------------------------------------------------------- versions --

/// 'v1.2.3' -> [1, 2, 3], padded to three parts so 'v0.1' equals '0.1.0';
/// anything unparseable sorts lowest.
///
/// Each part keeps its leading digits (so '0-rc1' is 0). Numbers too large
/// for u64 saturate; Python keeps them exact.
pub fn parse(v: &str) -> Vec<u64> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let mut out: Vec<u64> = v
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .fold(0u64, |acc, d| {
                    acc.saturating_mul(10)
                        .saturating_add(u64::from(d.to_digit(10).unwrap_or(0)))
                })
        })
        .collect();
    while out.len() < 3 {
        out.push(0);
    }
    out
}

/// True when `candidate` is newer than this program's VERSION.
pub fn newer(candidate: &str) -> bool {
    newer_than(candidate, VERSION)
}

/// True when `candidate` is newer than `current`.
pub fn newer_than(candidate: &str, current: &str) -> bool {
    parse(candidate) > parse(current)
}

// --------------------------------------------------------------- assets --

/// The platform whose installer is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    /// Linux and anything else.
    Other,
}

impl Platform {
    /// The platform this program was built for.
    pub fn current() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Other
        }
    }
}

fn asset_name(asset: &Value) -> &str {
    asset.get("name").and_then(Value::as_str).unwrap_or("")
}

fn is_windows_setup_exe(name: &str) -> bool {
    let n = name.to_lowercase();
    n.ends_with(".exe") && n.contains("setup")
}

fn is_msi(name: &str) -> bool {
    name.to_lowercase().ends_with(".msi")
}

fn is_dmg(name: &str) -> bool {
    name.to_lowercase().ends_with(".dmg")
}

fn is_appimage(name: &str) -> bool {
    name.to_lowercase().ends_with(".appimage")
}

fn is_linux_zip(name: &str) -> bool {
    let n = name.to_lowercase();
    n.ends_with(".zip") && n.contains("linux")
}

/// The release asset to download for `platform`, or `None`.
///
/// Tiers are tried in order, and within a tier the first asset in the list
/// wins. Windows: the NSIS setup `.exe` (old and Tauri names), then `.msi`.
/// Linux: `.AppImage`, then the old `linux` `.zip`.
pub fn asset_for_platform(assets: &[Value], platform: Platform) -> Option<&Value> {
    let tiers: &[fn(&str) -> bool] = match platform {
        Platform::Windows => &[is_windows_setup_exe, is_msi],
        Platform::MacOs => &[is_dmg],
        Platform::Other => &[is_appimage, is_linux_zip],
    };
    tiers
        .iter()
        .find_map(|want| assets.iter().find(|a| want(asset_name(a))))
}

// --------------------------------------------------------------- check --

/// The asset of a release that the updater can download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssetInfo {
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// What a check found. Mirrors the dict update.check returns.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckResult {
    pub current: String,
    /// The release tag without its leading `v`. `None` when the check did not reach a release.
    pub latest: Option<String>,
    pub available: bool,
    pub asset: Option<AssetInfo>,
    /// The first 4000 characters of the release notes.
    pub notes: String,
    pub url: String,
    /// Seconds since the Unix epoch when the check ran.
    pub checked_at: f64,
    pub error: Option<String>,
    /// Whether this build can install what it finds.
    pub can_install: bool,
}

impl CheckResult {
    fn new() -> CheckResult {
        CheckResult {
            current: VERSION.to_string(),
            latest: None,
            available: false,
            asset: None,
            notes: String::new(),
            url: RELEASES_URL.to_string(),
            checked_at: now_seconds(),
            error: None,
            can_install: INSTALLED,
        }
    }
}

fn now_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// The last check, kept for the cache: the repo it was for and when it ran.
struct Cached {
    repo: String,
    at: Instant,
    result: CheckResult,
}

static LAST: Mutex<Option<Cached>> = Mutex::new(None);

/// What a request for the release came back as.
enum Fetch {
    Body(String),
    Status { code: u16, reason: String },
    Failed(String),
}

/// The error text for an HTTP status. 404 is what the API says when a
/// repository has no published release, which is a normal state, so it is
/// not an error.
fn status_error(code: u16, reason: &str) -> Option<String> {
    if code == 404 {
        None
    } else {
        Some(format!("HTTP {code}: {reason}"))
    }
}

/// Reads a release object into `out`, comparing with `current`.
///
/// The check fails (sets `error`) only for a missing download URL, as the
/// Python `KeyError` did; the fields read before it are kept.
fn apply_release(out: &mut CheckResult, rel: &Value, current: &str, platform: Platform) {
    if !rel.is_object() {
        out.error = Some("ValueError: the release is not a JSON object".to_string());
        return;
    }
    // Python: rel.get("tag_name") or rel.get("name") or ""
    let tag = [rel.get("tag_name"), rel.get("name")]
        .into_iter()
        .flatten()
        .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
        .unwrap_or("");
    out.latest = Some(tag.trim_start_matches(['v', 'V']).to_string());
    out.available = newer_than(tag, current);
    out.notes = rel
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(NOTES_LIMIT)
        .collect();
    out.url = rel
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(RELEASES_URL)
        .to_string();
    let assets: &[Value] = rel
        .get("assets")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if let Some(a) = asset_for_platform(assets, platform) {
        match a.get("browser_download_url").and_then(Value::as_str) {
            Some(url) => {
                out.asset = Some(AssetInfo {
                    name: asset_name(a).to_string(),
                    url: url.to_string(),
                    size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
                });
            }
            None => out.error = Some("KeyError: 'browser_download_url'".to_string()),
        }
    }
}

/// A short name for a transport error, in the style of Python's exception names.
fn error_kind(e: &ureq::Error) -> &'static str {
    match e {
        ureq::Error::Timeout(_) => "TimeoutError",
        ureq::Error::Io(_) => "OSError",
        _ => "Error",
    }
}

fn fetch_release(repo: &str, timeout: Duration) -> Fetch {
    let url = API.replace("{repo}", repo);
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build(),
    );
    let user_agent = format!("MSSB-Editor/{VERSION}");
    let response = agent
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", user_agent.as_str())
        .call();
    let mut response = match response {
        Ok(r) => r,
        Err(e) => return Fetch::Failed(format!("{}: {e}", error_kind(&e))),
    };
    let status = response.status();
    if !status.is_success() {
        return Fetch::Status {
            code: status.as_u16(),
            reason: status.canonical_reason().unwrap_or("").to_string(),
        };
    }
    match response.body_mut().read_to_string() {
        Ok(text) => Fetch::Body(text),
        Err(e) => Fetch::Failed(format!("{}: {e}", error_kind(&e))),
    }
}

/// The result of checking `repo` for a newer release. Never fails: problems
/// go in `error`. The answer is cached for ten minutes unless `force` is set.
pub fn check(repo: &str, force: bool, timeout: Duration) -> CheckResult {
    // Held for the whole check, as Python held its lock, so two callers do not
    // both make the request.
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if !force {
        if let Some(c) = last.as_ref() {
            if c.repo == repo && c.at.elapsed() < CACHE_TTL {
                return c.result.clone();
            }
        }
    }
    let mut out = CheckResult::new();
    match fetch_release(repo, timeout) {
        Fetch::Body(text) => match serde_json::from_str::<Value>(&text) {
            Ok(rel) => apply_release(&mut out, &rel, VERSION, Platform::current()),
            Err(e) => out.error = Some(format!("JSONDecodeError: {e}")),
        },
        Fetch::Status { code, reason } => out.error = status_error(code, &reason),
        Fetch::Failed(msg) => out.error = Some(msg),
    }
    *last = Some(Cached {
        repo: repo.to_string(),
        at: Instant::now(),
        result: out.clone(),
    });
    out
}

// ------------------------------------------------------------ download --

/// The folder downloads are kept in.
pub fn update_dir() -> PathBuf {
    data_dir().join("updates")
}

/// Downloads `asset` into the updates folder and returns its path. `progress`
/// gets (bytes done, total bytes) after each chunk. The total is the
/// Content-Length, else the asset's size, else 0.
///
/// The file is written as `<name>.part` and renamed when complete.
pub fn download(asset: &AssetInfo, progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
    download_to(&update_dir(), asset, progress)
}

fn download_to(
    dir: &Path,
    asset: &AssetInfo,
    mut progress: impl FnMut(u64, u64),
) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Only the file-name part of the asset's name is used, so a release
    // asset named with path parts cannot write outside the updates folder.
    let name = Path::new(&asset.name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .ok_or_else(|| {
            anyhow::anyhow!("release asset has no usable file name: {:?}", asset.name)
        })?;
    let dest = dir.join(name);
    let tmp = dir.join(format!("{name}.part"));
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_per_read(Some(DOWNLOAD_READ_TIMEOUT))
            .build(),
    );
    let user_agent = format!("MSSB-Editor/{VERSION}");
    let mut response = agent
        .get(&asset.url)
        .header("User-Agent", user_agent.as_str())
        .call()
        .with_context(|| format!("downloading {}", asset.name))?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(asset.size);
    let mut file = fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    let mut reader = response.body_mut().as_reader();
    let mut buf = vec![0u8; 1 << 16];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).context("reading the download")?;
        if n == 0 {
            break;
        }
        if let Err(e) = crate::cancel::check() {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        file.write_all(&buf[..n]).context("writing the download")?;
        done += n as u64;
        progress(done, total);
    }
    drop(file);
    if (total > 0 && done != total) || (asset.size > 0 && done != asset.size) {
        let _ = fs::remove_file(&tmp);
        bail!("the download stopped early ({done} bytes); try again");
    }
    fs::rename(&tmp, &dest).with_context(|| format!("moving {} into place", tmp.display()))?;
    Ok(dest)
}

// --------------------------------------------------------------- launch --

/// Starts the installer and returns what the person should expect.
///
/// On Windows the installer is started elevated (ShellExecute with "runas"),
/// and the program exits about a second later so the installer can replace
/// its files. macOS opens the disk image and exits too, because Finder will not
/// replace a program that is running. Other systems only report the path.
pub fn launch(installer: &Path) -> Result<String> {
    launch_in(installer, INSTALLED)
}

/// [`launch`] with the installed flag passed in, so tests can take the
/// development path without starting anything.
fn launch_in(installer: &Path, installed: bool) -> Result<String> {
    let shown = installer.display();
    if !installed {
        return Ok(format!(
            "downloaded to {shown}; a development checkout is not replaced by an installer"
        ));
    }
    match Platform::current() {
        Platform::Windows => {
            shell_execute_runas(installer)?;
            quit_in(Duration::from_secs(1));
            Ok("installer started; the editor closes now and the installer takes over".to_string())
        }
        Platform::MacOs => {
            let status = std::process::Command::new("open")
                .arg(installer)
                .status()
                .context("opening the disk image")?;
            if !status.success() {
                bail!(
                    "could not open the disk image. It is downloaded at {shown}; quit the \
                     editor before copying the new version to Applications."
                );
            }
            // time to read the message below
            quit_in(Duration::from_secs(4));
            Ok(
                "the disk image is open and the editor closes now; drag MSSB Editor to \
                 Applications, choose Replace, then open it again"
                    .to_string(),
            )
        }
        Platform::Other => Ok(format!("downloaded to {shown}")),
    }
}

/// Quits the program after `delay`. An update replaces the program's own files,
/// which neither the Windows installer nor Finder can do while it runs.
fn quit_in(delay: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        std::process::exit(0);
    });
}

/// ShellExecute with "runas", which puts up the UAC prompt. CreateProcess (what
/// `std::process::Command` uses) cannot elevate. Returns once the installer has
/// been started or the prompt has been answered.
#[cfg(windows)]
fn shell_execute_runas(installer: &Path) -> Result<()> {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let verb = wide(OsStr::new("runas"));
    let file = wide(installer.as_os_str());
    let dir = installer.parent().map(|p| wide(p.as_os_str()));
    let dir_ptr = dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
    // SAFETY: every non-null pointer is a NUL-terminated UTF-16 string that
    // lives until the call returns; the others are null, which the API accepts.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            dir_ptr,
            1,
        )
    };
    if rc <= 32 {
        // Python tested for ERROR_CANCELLED (1223) inside this block, but 1223 is
        // above 32, so that test never matched there either. Kept as written.
        if rc == 1223 {
            bail!(
                "the installer needs administrator rights, and the prompt was declined. \
                 It is downloaded at {} if you would rather run it yourself.",
                installer.display()
            );
        }
        bail!(
            "could not start the installer (ShellExecute returned {rc}). It is downloaded at {}.",
            installer.display()
        );
    }
    Ok(())
}

#[cfg(not(windows))]
fn shell_execute_runas(_installer: &Path) -> Result<()> {
    bail!("starting an installer with elevation is only done on Windows")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A synthetic release shaped like GitHub's releases/latest response.
    fn sample_release(tag: &str, body: &str) -> Value {
        json!({
            "tag_name": tag,
            "name": "MSSB Editor",
            "html_url": "https://github.com/ProjectRio/MSSB-Editor/releases/tag/v0.5.1",
            "body": body,
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "MSSB Editor_0.5.1_x64-setup.exe",
                 "browser_download_url": "https://example.invalid/setup.exe",
                 "size": 123456},
                {"name": "MSSB Editor_0.5.1_x64_en-US.msi",
                 "browser_download_url": "https://example.invalid/app.msi",
                 "size": 99},
                {"name": "MSSB Editor_0.5.1_aarch64.dmg",
                 "browser_download_url": "https://example.invalid/app.dmg",
                 "size": 7},
                {"name": "MSSB-Editor_0.5.1_amd64.AppImage",
                 "browser_download_url": "https://example.invalid/app.AppImage",
                 "size": 8}
            ]
        })
    }

    #[test]
    fn parse_and_newer() {
        assert_eq!(parse("v1.2.3"), vec![1, 2, 3]);
        assert_eq!(parse("0.10.0-rc1"), vec![0, 10, 0]);
        assert!(newer("v9.0.0"));
        assert!(!newer(VERSION));
        assert!(!newer("0.0.1"));
        assert_eq!(parse("garbage"), vec![0, 0, 0]);
        assert_eq!(parse("v0.1"), parse("0.1.0"));
        assert_eq!(parse("v0.1"), vec![0, 1, 0]);
        assert!(!newer("0.1") && !newer("v0.1.0"));
    }

    #[test]
    fn newer_edge_cases() {
        assert!(newer_than("0.10", "0.9"), "numeric, not text, comparison");
        assert!(newer_than("0.5.1", "0.5"));
        assert!(!newer_than("0.5", "0.5.0"));
        assert!(
            newer_than("1.0.0.1", "1.0.0"),
            "a longer version is newer than its prefix"
        );
        assert!(!newer_than("", "0.0.0"));
        assert!(!newer_than("nonsense", "0.0.1"));
        assert!(newer_than("V2", "1.9.9"), "a capital V is stripped too");
        assert!(
            newer_than("  v2.0.0 ", "1.9.9"),
            "surrounding space is stripped"
        );
    }

    #[test]
    fn asset_for_platform_per_platform() {
        let names = [
            "source.zip",
            "MSSB Editor Setup 0.4.exe",
            "MSSB Editor 0.4.dmg",
            "MSSB-Editor-linux.zip",
            "MSSB Editor_0.5_x64-setup.exe",
            "MSSB Editor_0.5_x64_en-US.msi",
            "MSSB Editor_0.5_aarch64.dmg",
            "MSSB-Editor_0.5_amd64.AppImage",
        ];
        let assets: Vec<Value> = names
            .iter()
            .map(|n| json!({"name": n, "browser_download_url": n}))
            .collect();
        let pick = |p| {
            asset_for_platform(&assets, p).map(|a| a["name"].as_str().unwrap_or("").to_string())
        };
        // the first setup exe in list order, old or new name
        assert_eq!(
            pick(Platform::Windows).as_deref(),
            Some("MSSB Editor Setup 0.4.exe")
        );
        // the first dmg, old or new name
        assert_eq!(
            pick(Platform::MacOs).as_deref(),
            Some("MSSB Editor 0.4.dmg")
        );
        // AppImage is preferred over the old linux zip
        assert_eq!(
            pick(Platform::Other).as_deref(),
            Some("MSSB-Editor_0.5_amd64.AppImage")
        );
    }

    #[test]
    fn asset_fallbacks_and_misses() {
        let only_new_exe = vec![json!({"name": "MSSB Editor_0.5_x64-setup.exe"})];
        assert_eq!(
            asset_for_platform(&only_new_exe, Platform::Windows).unwrap()["name"],
            "MSSB Editor_0.5_x64-setup.exe"
        );
        let only_msi = vec![json!({"name": "MSSB Editor_0.5_x64_en-US.msi"})];
        assert_eq!(
            asset_for_platform(&only_msi, Platform::Windows).unwrap()["name"],
            "MSSB Editor_0.5_x64_en-US.msi"
        );
        let linux_zip = vec![json!({"name": "MSSB-Editor-linux.zip"})];
        assert!(asset_for_platform(&linux_zip, Platform::Other).is_some());
        // a plain exe without "setup" is not the installer
        let no_setup = vec![json!({"name": "MSSB Editor.exe"})];
        assert!(asset_for_platform(&no_setup, Platform::Windows).is_none());
        // the Windows installer is not a macOS asset
        let win = vec![json!({"name": "MSSB Editor_0.5_x64-setup.exe"})];
        assert!(asset_for_platform(&win, Platform::MacOs).is_none());
        assert!(asset_for_platform(&[], Platform::Windows).is_none());
        assert!(asset_for_platform(&[], Platform::Other).is_none());
        // a name that is not a string does not match
        let odd = vec![json!({"name": 5})];
        assert!(asset_for_platform(&odd, Platform::MacOs).is_none());
    }

    #[test]
    fn release_json_fills_the_result() {
        let mut out = CheckResult::new();
        let rel = sample_release("v0.5.1", "Notes here");
        apply_release(&mut out, &rel, "0.5.0", Platform::Windows);
        assert_eq!(out.latest.as_deref(), Some("0.5.1"));
        assert!(out.available);
        assert_eq!(out.notes, "Notes here");
        assert_eq!(
            out.url,
            "https://github.com/ProjectRio/MSSB-Editor/releases/tag/v0.5.1"
        );
        assert_eq!(out.error, None);
        let asset = out.asset.expect("an asset for Windows");
        assert_eq!(asset.name, "MSSB Editor_0.5.1_x64-setup.exe");
        assert_eq!(asset.url, "https://example.invalid/setup.exe");
        assert_eq!(asset.size, 123456);
    }

    #[test]
    fn release_json_same_version_is_not_available() {
        let mut out = CheckResult::new();
        apply_release(
            &mut out,
            &sample_release("v0.5.0", ""),
            "0.5.0",
            Platform::Other,
        );
        assert!(!out.available);
        assert_eq!(out.latest.as_deref(), Some("0.5.0"));
    }

    #[test]
    fn release_json_notes_are_cut_to_4000_characters() {
        let body = "é".repeat(5000);
        let mut out = CheckResult::new();
        apply_release(
            &mut out,
            &sample_release("v0.5.1", &body),
            "0.5.0",
            Platform::Other,
        );
        assert_eq!(out.notes.chars().count(), NOTES_LIMIT);
    }

    #[test]
    fn release_json_missing_fields_fall_back() {
        let mut out = CheckResult::new();
        let rel =
            json!({"tag_name": "", "name": "v0.9", "body": null, "html_url": null, "assets": null});
        apply_release(&mut out, &rel, "0.5.0", Platform::MacOs);
        assert_eq!(
            out.latest.as_deref(),
            Some("0.9"),
            "the name is used when the tag is empty"
        );
        assert!(out.available);
        assert_eq!(out.notes, "");
        assert_eq!(out.url, RELEASES_URL);
        assert!(out.asset.is_none());

        let mut out = CheckResult::new();
        apply_release(&mut out, &json!({}), "0.5.0", Platform::Windows);
        assert_eq!(out.latest.as_deref(), Some(""));
        assert!(!out.available);
    }

    #[test]
    fn release_json_asset_without_url_is_an_error() {
        let mut out = CheckResult::new();
        let rel =
            json!({"tag_name": "v0.9", "assets": [{"name": "MSSB Editor_0.9_x64-setup.exe"}]});
        apply_release(&mut out, &rel, "0.5.0", Platform::Windows);
        assert!(out.asset.is_none());
        assert_eq!(
            out.error.as_deref(),
            Some("KeyError: 'browser_download_url'")
        );
        assert_eq!(
            out.latest.as_deref(),
            Some("0.9"),
            "the fields read first are kept"
        );
    }

    #[test]
    fn release_json_that_is_not_an_object_is_an_error() {
        let mut out = CheckResult::new();
        apply_release(&mut out, &json!([1, 2]), "0.5.0", Platform::Windows);
        assert!(out.error.is_some());
        assert_eq!(out.latest, None);
    }

    #[test]
    fn a_404_is_not_an_error_and_other_statuses_are() {
        assert_eq!(status_error(404, "Not Found"), None);
        assert_eq!(
            status_error(403, "Forbidden").as_deref(),
            Some("HTTP 403: Forbidden")
        );
        assert_eq!(
            status_error(500, "Internal Server Error").as_deref(),
            Some("HTTP 500: Internal Server Error")
        );
    }

    #[test]
    fn a_cached_check_is_returned_without_the_network() {
        let mut sample = CheckResult::new();
        sample.latest = Some("9.9.9".to_string());
        sample.available = true;
        {
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            *last = Some(Cached {
                repo: "cache-test/owner".to_string(),
                at: Instant::now(),
                result: sample.clone(),
            });
        }
        // force is off and the entry is fresh for the same repo: no request is made
        let got = check("cache-test/owner", false, Duration::from_secs(1));
        assert_eq!(got, sample);
        LAST.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    #[test]
    fn a_development_build_reports_but_does_not_install() {
        let installer = PathBuf::from("updates").join("MSSB Editor_0.5_x64-setup.exe");
        let msg = launch_in(&installer, false).unwrap();
        assert!(msg.starts_with("downloaded to "));
        assert!(msg.ends_with("a development checkout is not replaced by an installer"));
    }
}
