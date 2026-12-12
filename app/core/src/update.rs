//! Self-update from the GitHub releases page (odm3/odm3.github.io, publisher-latest / publisher-v<version>).
//!
//! check() reads the newest version; install() downloads this platform's build, verifies its size and the
//! SHA-256 digest GitHub publishes for it, swaps it in place of the running copy, and starts the new copy with
//! `--after-update <pid>` so it waits for this process to exit before it starts (the single-instance guard would
//! otherwise hand off to the old copy). The caller then exits.
//!   Windows: the .exe is swapped (a running .exe can be renamed); works for the installed and the portable copy.
//!   Mac: the whole .app bundle is swapped (the ad-hoc signature covers the bundle).

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const REPO: &str = "https://api.github.com/repos/odm3/odm3.github.io/releases/tags/";
const MAX_BYTES: u64 = 80 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Update {
    pub version: String,
    url: String,
    size: u64,
    sha256: String,
}

/// The asset this platform installs from, as GitHub names it.
fn asset_name() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("Event.Results.Publisher.portable.exe")
    } else if cfg!(target_os = "macos") {
        Some("Event.Results.Publisher.Mac.app.zip")
    } else {
        None
    }
}

fn parts(v: &str) -> Vec<u64> {
    v.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Whether `latest` is a newer version than `current` (numeric, dot-separated).
pub fn newer(current: &str, latest: &str) -> bool {
    parts(latest) > parts(current)
}

/// The first x.y.z in a release name like "Event Results Publisher 0.2.6 (latest build)".
fn version_in(name: &str) -> Option<String> {
    name.split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .map(|w| w.trim_start_matches('v'))
        .find(|w| {
            let p: Vec<&str> = w.split('.').collect();
            p.len() == 3 && p.iter().all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()))
        })
        .map(str::to_string)
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("event-results-publisher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())
}

fn release(c: &reqwest::blocking::Client, tag: &str) -> Result<Value, String> {
    let r = c.get(format!("{REPO}{tag}")).header("Accept", "application/vnd.github+json").send().map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("GitHub answered {}", r.status()));
    }
    r.json().map_err(|e| e.to_string())
}

/// The newer version ready for this platform, if there is one. Ok(None) when up to date, when this platform
/// has no build, or when the new build is still being uploaded.
pub fn check(current: &str) -> Result<Option<Update>, String> {
    let Some(want) = asset_name() else { return Ok(None) };
    let c = client()?;
    let latest = release(&c, "publisher-latest")?;
    let Some(v) = latest["name"].as_str().and_then(version_in) else { return Ok(None) };
    if !newer(current, &v) {
        return Ok(None);
    }
    let rel = release(&c, &format!("publisher-v{v}"))?;
    let asset = rel["assets"].as_array().into_iter().flatten().find(|a| a["name"].as_str() == Some(want));
    let Some(a) = asset else { return Ok(None) };
    let digest = a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).unwrap_or("");
    let size = a["size"].as_u64().unwrap_or(0);
    if a["state"].as_str() != Some("uploaded") || digest.len() != 64 || size == 0 || size > MAX_BYTES {
        return Ok(None);
    }
    let url = a["browser_download_url"].as_str().unwrap_or("");
    if !url.starts_with("https://github.com/odm3/odm3.github.io/releases/download/") {
        return Ok(None);
    }
    Ok(Some(Update { version: v, url: url.into(), size, sha256: digest.to_ascii_lowercase() }))
}

fn download(u: &Update) -> Result<Vec<u8>, String> {
    let r = client()?.get(&u.url).send().map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("download answered {}", r.status()));
    }
    let bytes = r.bytes().map_err(|e| e.to_string())?.to_vec();
    if bytes.len() as u64 != u.size {
        return Err(format!("download was {} bytes, expected {}", bytes.len(), u.size));
    }
    let got: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if got != u.sha256 {
        return Err("the download didn't match its published checksum".into());
    }
    Ok(bytes)
}

/// Download, verify and swap in the update, then start the new copy (it waits for this process to exit).
/// `args` are passed to the new copy (e.g. `--minimized`). On Ok the caller must exit promptly.
pub fn install(u: &Update, args: &[&str]) -> Result<(), String> {
    let bytes = download(u)?;
    let pid = std::process::id().to_string();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    swap(&exe, &bytes, &u.version, &pid, args)
}

#[cfg(target_os = "windows")]
fn swap(exe: &Path, bytes: &[u8], _version: &str, pid: &str, args: &[&str]) -> Result<(), String> {
    let new = exe.with_extension("new.exe");
    let old = exe.with_extension("old.exe");
    std::fs::write(&new, bytes).map_err(|e| format!("can't write next to the app ({e})"))?;
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        format!("can't replace the app ({e})")
    })?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(format!("can't replace the app ({e})"));
    }
    Command::new(exe).arg("--after-update").arg(pid).args(args).spawn().map_err(|e| {
        let _ = std::fs::rename(exe, &new);
        let _ = std::fs::rename(&old, exe);
        format!("can't start the new version ({e})")
    })?;
    Ok(())
}

/// The .app bundle the running binary lives in (…/Name.app/Contents/MacOS/binary).
#[cfg(target_os = "macos")]
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let b = exe.parent()?.parent()?.parent()?;
    (b.extension()? == "app").then(|| b.to_path_buf())
}

#[cfg(target_os = "macos")]
fn swap(exe: &Path, bytes: &[u8], version: &str, pid: &str, args: &[&str]) -> Result<(), String> {
    let app = bundle_of(exe).ok_or("the app isn't running from an .app bundle")?;
    if app.to_string_lossy().contains("/AppTranslocation/") {
        return Err("macOS is running the app from a temporary copy; move it to Applications to get updates".into());
    }
    let dir = app.parent().ok_or("no folder")?.to_path_buf();
    let stage = dir.join(format!(".erp-update-{version}"));
    let _ = std::fs::remove_dir_all(&stage);
    let zip = std::env::temp_dir().join(format!("erp-update-{version}.zip"));
    std::fs::write(&zip, bytes).map_err(|e| e.to_string())?;
    let ok = Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(&zip).arg(&stage).status().map(|s| s.success()).unwrap_or(false);
    let _ = std::fs::remove_file(&zip);
    let new_app = std::fs::read_dir(&stage)
        .ok()
        .and_then(|rd| rd.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "app")));
    let Some(new_app) = new_app.filter(|_| ok) else {
        let _ = std::fs::remove_dir_all(&stage);
        return Err("couldn't unpack the update".into());
    };
    let _ = Command::new("/usr/bin/xattr").arg("-dr").arg("com.apple.quarantine").arg(&new_app).status();
    let old = dir.join(format!(".erp-old-{version}.app"));
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&app, &old).map_err(|e| {
        let _ = std::fs::remove_dir_all(&stage);
        format!("can't replace the app in {} ({e})", dir.display())
    })?;
    if let Err(e) = std::fs::rename(&new_app, &app) {
        let _ = std::fs::rename(&old, &app);
        let _ = std::fs::remove_dir_all(&stage);
        return Err(format!("can't replace the app ({e})"));
    }
    let _ = std::fs::remove_dir_all(&stage);
    Command::new("/usr/bin/open").arg("-n").arg(&app).arg("--args").arg("--after-update").arg(pid).args(args).spawn().map_err(|e| {
        let _ = std::fs::rename(&app, &stage);
        let _ = std::fs::rename(&old, &app);
        format!("can't start the new version ({e})")
    })?;
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn swap(_exe: &Path, _bytes: &[u8], _version: &str, _pid: &str, _args: &[&str]) -> Result<(), String> {
    Err("updates aren't available on this platform".into())
}

/// Called first thing by a copy started with `--after-update <pid>`: wait (up to 30 s) for the old copy to exit,
/// then remove what the swap left behind. Returns the pid it waited for, if any.
pub fn after_update(args: &[String]) -> Option<u32> {
    let i = args.iter().position(|a| a == "--after-update")?;
    let pid: u32 = args.get(i + 1)?.parse().ok()?;
    let start = Instant::now();
    while alive(pid) && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
    }
    std::thread::sleep(Duration::from_millis(300));
    cleanup();
    Some(pid)
}

/// Remove leftovers of an earlier update (old .exe / old .app bundle), best effort.
pub fn cleanup() {
    let Ok(exe) = std::env::current_exe() else { return };
    if cfg!(target_os = "windows") {
        let _ = std::fs::remove_file(exe.with_extension("old.exe"));
        let _ = std::fs::remove_file(exe.with_extension("new.exe"));
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(dir) = bundle_of(&exe).and_then(|a| a.parent().map(Path::to_path_buf)) {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with(".erp-old-") || n.starts_with(".erp-update-") {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let r = WaitForSingleObject(h, 0);
        CloseHandle(h);
        r == WAIT_TIMEOUT
    }
}

#[cfg(not(windows))]
fn alive(pid: u32) -> bool {
    Command::new("kill").arg("-0").arg(pid.to_string()).status().map(|s| s.success()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(newer("0.2.5", "0.2.6"));
        assert!(newer("0.2.9", "0.3.0"));
        assert!(newer("0.2.9", "0.2.10"));
        assert!(!newer("0.2.6", "0.2.6"));
        assert!(!newer("0.3.0", "0.2.9"));
        assert_eq!(version_in("Event Results Publisher 0.2.6 (latest build)").as_deref(), Some("0.2.6"));
        assert_eq!(version_in("Event Results Publisher v1.10.0").as_deref(), Some("1.10.0"));
        assert_eq!(version_in("nothing here"), None);
    }
    #[test]
    fn waits_for_exit() {
        let mut child = Command::new("sleep").arg("1").spawn().unwrap();
        let pid = child.id();
        assert!(alive(pid));
        let t = Instant::now();
        let h = std::thread::spawn(move || after_update(&["x".into(), "--after-update".into(), pid.to_string()]));
        child.wait().unwrap();
        assert_eq!(h.join().unwrap(), Some(pid));
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
