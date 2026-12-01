//! Updates from GitHub releases: checks the latest release of the repository, downloads
//! the zipped app for this Mac and swaps it in place of the running one, then reopens it.
//!
//! Network work runs on a background thread; the UI reads the outcome in `tick()`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub const REPO: &str = "IzaiahSun/Explorer";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    NoRelease,
    Available { version: String, url: String, page: String },
    /// A newer release exists but has no zipped app for this Mac.
    NoAsset { version: String, page: String },
    Installing { version: String },
    /// The new copy is in place; the app is about to reopen.
    Installed { app: PathBuf },
    Error(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);
static GEN: AtomicU64 = AtomicU64::new(0);
/// Whether the current check was started by the person (vs. quietly at launch).
static MANUAL: Mutex<bool> = Mutex::new(false);

pub fn status() -> Status {
    STATUS.lock().unwrap().clone()
}

fn set(s: Status) {
    *STATUS.lock().unwrap() = s;
    GEN.fetch_add(1, Ordering::SeqCst);
}

fn busy() -> bool {
    matches!(status(), Status::Checking | Status::Installing { .. } | Status::Installed { .. })
}

/// Looks for a newer release in the background. `manual` = the person pressed the button.
pub fn check(manual: bool) {
    if busy() {
        return;
    }
    *MANUAL.lock().unwrap() = manual;
    set(Status::Checking);
    std::thread::spawn(|| set(match latest() {
        Ok(s) => s,
        Err(e) => Status::Error(e),
    }));
}

/// Downloads and installs the release found by `check`.
pub fn install() {
    let Status::Available { version, url, .. } = status() else { return };
    set(Status::Installing { version: version.clone() });
    std::thread::spawn(move || set(match download_and_swap(&version, &url) {
        Ok(app) => Status::Installed { app },
        Err(e) => Status::Error(format!("更新失败：{e}")),
    }));
}

// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(serde::Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--connect-timeout", "10", "-H", "User-Agent: WinExplorer-updater"])
        .args(args)
        .output()
        .map_err(|e| format!("无法运行 curl：{e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.contains("404") { "404".into() } else if err.is_empty() { "网络请求失败".into() } else { err })
    }
}

fn latest() -> Result<Status, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = match curl(&["-H", "Accept: application/vnd.github+json", &url]) {
        Ok(b) => b,
        Err(e) if e == "404" => return Ok(Status::NoRelease),
        // The API allows 60 anonymous requests an hour per IP address, which a shared
        // network (campus, office) uses up quickly: fall back to the release web pages.
        Err(e) => return latest_from_web().map_err(|_| format!("检查更新失败：{e}")),
    };
    let r: Release = serde_json::from_slice(&body).map_err(|e| format!("无法读取发布信息：{e}"))?;
    if r.draft || r.prerelease {
        return Ok(Status::NoRelease);
    }
    let version = r.tag_name.trim_start_matches(['v', 'V']).to_string();
    if !newer(&version, VERSION) {
        return Ok(Status::UpToDate);
    }
    Ok(match pick_asset(&r.assets) {
        Some(a) => Status::Available { version, url: a.browser_download_url.clone(), page: r.html_url },
        None => Status::NoAsset { version, page: r.html_url },
    })
}

/// Without the API: github.com/<repo>/releases/latest redirects to the newest release's
/// tag page, and release.sh names the zip predictably, so its URL can be built and checked.
fn latest_from_web() -> Result<Status, String> {
    let latest = format!("https://github.com/{REPO}/releases/latest");
    // curl follows the redirect; the address it ends up at names the tag.
    let out = curl(&["-o", "/dev/null", "-w", "%{url_effective}", &latest])?;
    let page = String::from_utf8_lossy(&out).trim().to_string();
    let Some(tag) = page.rsplit_once("/releases/tag/").map(|(_, t)| t.to_string()) else {
        return Ok(Status::NoRelease);
    };
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if !newer(&version, VERSION) {
        return Ok(Status::UpToDate);
    }
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    for name in zip_names(&version) {
        let url = format!("{base}/{name}");
        if curl(&["-I", "-o", "/dev/null", &url]).is_ok() {
            return Ok(Status::Available { version, url, page: page.to_string() });
        }
    }
    Ok(Status::NoAsset { version, page: page.to_string() })
}

/// The zip names scripts/release.sh would give a version, for this Mac first.
fn zip_names(version: &str) -> Vec<String> {
    let arch = if std::env::consts::ARCH == "aarch64" { "aarch64" } else { "x86_64" };
    [arch, "universal"].iter().map(|a| format!("WinExplorer-{version}-macos-{a}.zip")).collect()
}

/// Compares dotted versions numerically ("0.10.0" > "0.9.3").
pub fn newer(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.split(['.', '-', '+']).map_while(|p| p.parse().ok()).collect()
    };
    let (a, b) = (parse(candidate), parse(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// The zipped app for this Mac: one named for this CPU, else a universal one, else the
/// only zip in the release.
fn pick_asset(assets: &[Asset]) -> Option<&Asset> {
    let zips: Vec<&Asset> = assets.iter().filter(|a| a.name.to_lowercase().ends_with(".zip")).collect();
    let arch_names: &[&str] = if std::env::consts::ARCH == "aarch64" { &["aarch64", "arm64"] } else { &["x86_64", "x64", "intel"] };
    let has = |a: &Asset, keys: &[&str]| {
        let n = a.name.to_lowercase();
        keys.iter().any(|k| n.contains(k))
    };
    zips.iter()
        .find(|a| has(a, arch_names))
        .or_else(|| zips.iter().find(|a| has(a, &["universal"])))
        .or(if zips.len() == 1 { zips.first() } else { None })
        .copied()
}

fn run(cmd: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let out = Command::new(cmd).args(args).output().map_err(|e| format!("{cmd}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{cmd}: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

fn find_app(dir: &Path, depth: usize) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if !p.is_dir() || p.file_name().is_some_and(|n| n == "__MACOSX") {
            continue;
        }
        if p.extension().is_some_and(|x| x == "app") {
            return Some(p);
        }
        if depth > 0 {
            if let Some(a) = find_app(&p, depth - 1) {
                return Some(a);
            }
        }
    }
    None
}

/// Where the new copy goes: the bundle this program runs from, or ~/Applications.
fn target_app() -> PathBuf {
    // WX_UPDATE_TARGET: install somewhere else (for testing).
    if let Ok(p) = std::env::var("WX_UPDATE_TARGET") {
        return PathBuf::from(p);
    }
    crate::mac::own_bundle().unwrap_or_else(|| crate::config::home().join("Applications/WinExplorer.app"))
}

fn download_and_swap(version: &str, url: &str) -> Result<PathBuf, String> {
    use std::ffi::OsStr;
    let work = std::env::temp_dir().join(format!("winexplorer-update-{version}"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let zip = work.join("update.zip");
    curl(&["-o", zip.to_str().ok_or("路径无效")?, url]).map_err(|e| format!("下载失败：{e}"))?;

    let unpacked = work.join("unpacked");
    run("/usr/bin/ditto", &[OsStr::new("-x"), OsStr::new("-k"), zip.as_os_str(), unpacked.as_os_str()])?;
    let new_app = find_app(&unpacked, 2).ok_or("压缩包里没有 .app")?;
    if !new_app.join("Contents/MacOS/winexplorer").is_file() {
        return Err("压缩包里的 App 不是 WinExplorer".into());
    }
    // Files from the internet may carry the quarantine flag; the app is ours, so drop it.
    let _ = run("/usr/bin/xattr", &[OsStr::new("-dr"), OsStr::new("com.apple.quarantine"), new_app.as_os_str()]);
    if run("/usr/bin/codesign", &[OsStr::new("--verify"), OsStr::new("--deep"), new_app.as_os_str()]).is_err() {
        run("/usr/bin/codesign", &[OsStr::new("--force"), OsStr::new("--deep"), OsStr::new("-s"), OsStr::new("-"), new_app.as_os_str()])?;
    }

    let target = target_app();
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // Keep the old copy until the new one is fully in place.
    let backup = work.join("previous.app");
    let had_old = target.exists();
    if had_old {
        if std::fs::rename(&target, &backup).is_err() {
            run("/usr/bin/ditto", &[target.as_os_str(), backup.as_os_str()])?;
            std::fs::remove_dir_all(&target).map_err(|e| format!("无法替换旧版本：{e}"))?;
        }
    }
    if let Err(e) = run("/usr/bin/ditto", &[new_app.as_os_str(), target.as_os_str()]) {
        let _ = std::fs::remove_dir_all(&target);
        if had_old {
            let _ = run("/usr/bin/ditto", &[backup.as_os_str(), target.as_os_str()]);
        }
        return Err(e);
    }
    Ok(target)
}

// ---------------------------------------------------------------------------
// UI side (main thread)

thread_local! {
    static SEEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Called by the app's timer: reacts when a background check or install finishes.
pub fn tick() {
    let now = GEN.load(Ordering::SeqCst);
    if SEEN.with(|s| s.replace(now)) == now {
        return;
    }
    crate::settings::refresh_about();
    let manual = *MANUAL.lock().unwrap();
    match status() {
        Status::Available { version, .. } if !manual => {
            crate::actions::toast(&format!("发现新版本 {version}，可在 设置 › 关于 中更新"));
        }
        Status::Error(e) if manual => crate::actions::toast_err(&e),
        Status::Installed { app } => {
            if Command::new("/usr/bin/open").arg("-n").arg(&app).spawn().is_ok() {
                objc2_app_kit::NSApplication::sharedApplication(crate::kit::mtm()).terminate(None);
            } else {
                crate::actions::toast(&format!("已更新，请重新打开 {}", app.display()));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.10.0", "0.9.3"));
        assert!(newer("1.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1", "0.1.0"));
        assert!(!newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn picks_asset_for_this_mac() {
        let a = |n: &str| Asset { name: n.into(), browser_download_url: n.into() };
        let list = vec![a("WinExplorer-0.2.0-macos-x86_64.zip"), a("WinExplorer-0.2.0-macos-aarch64.zip"), a("notes.txt")];
        let want = if std::env::consts::ARCH == "aarch64" { "aarch64" } else { "x86_64" };
        assert!(pick_asset(&list).unwrap().name.contains(want));
        assert_eq!(pick_asset(&[a("WinExplorer-universal.zip")]).unwrap().name, "WinExplorer-universal.zip");
        assert!(pick_asset(&[a("src.tar.gz")]).is_none());
    }

    /// Asks github.com directly (not the API), as when the API's rate limit is used up.
    #[test]
    #[ignore]
    fn finds_release_without_api() {
        let s = latest_from_web().unwrap();
        println!("{s:?}");
        assert!(matches!(s, Status::UpToDate | Status::Available { .. }));
    }

    /// Installs a locally built zip (scripts/release.sh --dry-run) into WX_UPDATE_TARGET.
    #[test]
    #[ignore]
    fn swaps_in_a_local_zip() {
        let zip = std::env::var("WX_TEST_ZIP").expect("WX_TEST_ZIP");
        let target = PathBuf::from(std::env::var("WX_UPDATE_TARGET").expect("WX_UPDATE_TARGET"));
        let app = download_and_swap("test", &format!("file://{zip}")).unwrap();
        assert_eq!(app, target);
        assert!(target.join("Contents/MacOS/winexplorer").is_file());
        assert!(!target.join("old-marker").exists());
    }
}
