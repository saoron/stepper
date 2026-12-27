//! Software updates. Now and then Stepper asks GitHub for the latest
//! release. When it is newer, one click downloads it in the background,
//! checks it, puts it in this copy's place and restarts into it.
//!
//! Nothing is trusted before it is checked: the download must have the
//! SHA-256 GitHub lists for it, and on macOS it must be signed by the same
//! developer as the running copy. The old version is kept until the new one
//! shows its window, and put back if it never does.
//!
//! Downloads and archives go through `curl`, `ditto` and `tar`, which ship
//! with macOS and with Windows 10 and later.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};
use stepper_gltf::json::parse;

const FEED: &str = "https://api.github.com/repos/saoron/stepper/releases/latest";
pub const PAGE: &str = "https://github.com/saoron/stepper/releases/latest";
/// GitHub is asked at most this often, however often Stepper is opened.
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// A staging folder this old was left by an update that was cut short.
const STALE: Duration = Duration::from_secs(3600);
/// The new version's time to show its window.
const START_TIMEOUT: Duration = Duration::from_secs(60);

type Version = [u32; 3];

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// The release's web page.
    pub page: String,
    url: String,
    size: u64,
    sha256: String,
}

/// A new version in place, and what is needed to go back.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub version: String,
    /// The app (macOS) or .exe (Windows).
    target: PathBuf,
    /// Beside it; holds the old version.
    stage: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    /// Nothing known, or nothing newer.
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    /// With the percentage done.
    Downloading(Release, u8),
    Installing(Release),
    /// In place: hand over to it.
    Ready(Installed),
    Restarting(String),
    /// The new version is showing its window; this one can go.
    HandedOver,
    Failed(String),
}

impl Phase {
    /// An update is being made; no other may start.
    pub fn busy(&self) -> bool {
        use Phase::*;
        matches!(self, Checking | Downloading(..) | Installing(_) | Ready(_) | Restarting(_) | HandedOver)
    }
}

static PHASE: Mutex<Phase> = Mutex::new(Phase::Idle);
static NOTIFY: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn phase() -> Phase {
    PHASE.lock().unwrap().clone()
}

fn set(p: Phase) {
    let mut now = PHASE.lock().unwrap();
    if *now != p {
        crate::trace(&format!("update: {p:?}"));
        *now = p;
        drop(now);
        if let Some(f) = NOTIFY.get() {
            f();
        }
    }
}

/// Move to `next` unless an update is already under way.
fn begin(next: Phase) -> bool {
    {
        let mut now = PHASE.lock().unwrap();
        if now.busy() {
            return false;
        }
        *now = next;
    }
    if let Some(f) = NOTIFY.get() {
        f();
    }
    true
}

/// Check in the background, now and every few hours, unless switched off.
/// `notify` is called whenever `phase` changes.
pub fn start(notify: impl Fn() + Send + Sync + 'static) {
    if NOTIFY.set(Box::new(notify)).is_err() {
        return;
    }
    // Test runs stay offline.
    let testing = ["STEPPER_CAPTURE", "STEPPER_BENCH"].iter().any(|v| std::env::var_os(v).is_some());
    if testing && test_feed().is_none() {
        return;
    }
    std::thread::spawn(|| {
        // Opening the file comes first.
        std::thread::sleep(Duration::from_secs(if test_feed().is_some() { 0 } else { 3 }));
        if let Ok(target) = install_target() {
            let stage = stage_for(&target);
            if age(&stage).is_some_and(|a| a > STALE) {
                let _ = std::fs::remove_dir_all(&stage);
            }
        }
        loop {
            // Quietly: a failed check is only worth telling when asked for.
            if automatic()
                && !phase().busy()
                && let Ok(Some(r)) = latest(true)
                && begin(Phase::Available(r))
                && std::env::var_os("STEPPER_UPDATE_NOW").is_some()
            {
                install();
            }
            std::thread::sleep(EVERY);
        }
    });
}

/// Check because the user asked.
pub fn check() {
    if begin(Phase::Checking) {
        std::thread::spawn(|| {
            set(match latest(false) {
                Ok(Some(r)) => Phase::Available(r),
                Ok(None) => Phase::UpToDate,
                Err(e) => Phase::Failed(format!("Could not check for updates: {e}")),
            });
        });
    }
}

/// Download and put in place the update that is available.
pub fn install() {
    let Phase::Available(r) = phase() else { return };
    if begin(Phase::Downloading(r.clone(), 0)) {
        std::thread::spawn(move || {
            set(match fetch_and_swap(&r) {
                Ok(done) => Phase::Ready(done),
                Err(e) => Phase::Failed(format!("Stepper {} was not installed: {e}", r.version)),
            });
        });
    }
}

/// Start the new version with `resume` (see `resume.rs`), which it deletes
/// once its window shows the same document. `quietly`: without coming to
/// the front.
pub fn restart(done: Installed, resume: PathBuf, quietly: bool) {
    set(Phase::Restarting(done.version.clone()));
    std::thread::spawn(move || {
        set(match hand_over(&done, &resume, quietly) {
            Ok(()) => Phase::HandedOver,
            Err(e) => Phase::Failed(e),
        });
        let _ = std::fs::remove_file(&resume);
    });
}

/// Called by the new version once it is showing: remove the old one. On
/// Windows its .exe stays locked until the old process has ended.
pub fn finish() {
    std::thread::spawn(|| {
        let Ok(target) = install_target() else { return };
        let stage = stage_for(&target);
        for _ in 0..30 {
            std::thread::sleep(Duration::from_secs(1));
            if !stage.exists() || std::fs::remove_dir_all(&stage).is_ok() {
                return;
            }
        }
    });
}

// ------------------------------------------------------------------ settings

/// Stepper's own folder in the user's settings.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Stepper"))
    } else {
        Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/Stepper"))
    }
}

/// While this file exists, Stepper only checks when asked.
fn off_switch() -> Option<PathBuf> {
    Some(data_dir()?.join("no-update-checks"))
}

pub fn automatic() -> bool {
    !off_switch().is_some_and(|p| p.exists())
}

pub fn set_automatic(on: bool) {
    let Some(p) = off_switch() else { return };
    if on {
        let _ = std::fs::remove_file(p);
    } else if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(p, "");
    }
}

/// STEPPER_UPDATE_FEED=url: another release list, to test updates with.
fn test_feed() -> Option<String> {
    std::env::var("STEPPER_UPDATE_FEED").ok()
}

// ------------------------------------------------------------------ checking

/// The latest release if it is newer than this one. `cached`: an answer from
/// the last few hours will do.
fn latest(cached: bool) -> Result<Option<Release>, String> {
    let feed = test_feed();
    let cache = data_dir().map(|d| d.join("latest-release.json")).filter(|_| feed.is_none());
    let recent = cache
        .as_ref()
        .filter(|p| cached && age(p).is_some_and(|a| a < EVERY))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| parse_release(&t).ok());
    let release = match recent {
        Some(r) => r,
        None => {
            let out = curl(&[feed.as_deref().unwrap_or(FEED), "--max-time", "30"])
                .output()
                .map_err(|e| format!("curl: {e}"))?;
            if !out.status.success() {
                return Err(curl_error(&out.stderr));
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let r = parse_release(&text)?;
            if let Some(p) = &cache {
                let _ = std::fs::create_dir_all(p.parent().unwrap());
                let _ = std::fs::write(p, &*text);
            }
            r
        }
    };
    let ours = version(env!("CARGO_PKG_VERSION")).unwrap_or_default();
    let newer = version(&release.version).is_some_and(|v| v > ours);
    Ok(newer.then_some(release))
}

fn parse_release(text: &str) -> Result<Release, String> {
    let odd = || "GitHub's answer was not understood".to_string();
    let v = parse(text).map_err(|_| odd())?;
    let string = |v: &stepper_gltf::json::Value| v.as_str().map(|s| s.into_owned());
    let tag = string(v.get("tag_name")).ok_or_else(odd)?;
    let version = tag.trim_start_matches('v').to_string();
    self::version(&version).ok_or_else(odd)?;
    let suffix = if cfg!(windows) { "-Windows-x64.zip" } else { "-macOS.zip" };
    let asset = v
        .get("assets")
        .as_array()
        .iter()
        .find(|a| a.get("name").as_str().is_some_and(|n| n.ends_with(suffix)))
        .ok_or("the latest release has no download for this system")?;
    let digest = string(asset.get("digest")).unwrap_or_default();
    let sha256 = digest.strip_prefix("sha256:").unwrap_or_default().to_ascii_lowercase();
    if sha256.len() != 64 {
        return Err("the latest release has no checksum".into());
    }
    Ok(Release {
        version,
        page: string(v.get("html_url")).filter(|u| u.starts_with("https://")).unwrap_or(PAGE.into()),
        url: string(asset.get("browser_download_url")).ok_or_else(odd)?,
        size: asset.get("size").as_f64().unwrap_or(0.0) as u64,
        sha256,
    })
}

fn version(s: &str) -> Option<Version> {
    let mut it = s.split('.').map(|p| p.parse::<u32>());
    let v = [it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?];
    it.next().is_none().then_some(v)
}

fn age(p: &Path) -> Option<Duration> {
    SystemTime::now().duration_since(std::fs::metadata(p).ok()?.modified().ok()?).ok()
}

// ---------------------------------------------------------------- installing

/// What an update replaces: the .app this runs from, or the .exe. An error
/// says why this copy cannot replace itself.
pub fn install_target() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| e.to_string())?;
    let target = if cfg!(target_os = "macos") {
        // Stepper.app/Contents/MacOS/stepper
        let app = exe.ancestors().nth(3).filter(|p| p.extension().is_some_and(|e| e == "app"));
        app.ok_or("this copy does not run from an app")?.to_path_buf()
    } else {
        // Cargo leaves a lock file beside what it builds.
        if exe.with_file_name(".cargo-lock").exists() {
            return Err("this copy was built from source".into());
        }
        // Without the \\?\ prefix, which other programs may not take.
        let s = exe.to_string_lossy();
        PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
    };
    let s = target.to_string_lossy();
    if cfg!(target_os = "macos") && (s.starts_with("/Volumes/") || s.contains("/AppTranslocation/")) {
        return Err("move Stepper to Applications and open it from there first".into());
    }
    Ok(target)
}

/// Where the download is unpacked: beside the app, so that swapping the two
/// is a rename.
fn stage_for(target: &Path) -> PathBuf {
    target.with_file_name(".stepper-update")
}

fn fetch_and_swap(r: &Release) -> Result<Installed, String> {
    let target = install_target()?;
    let stage = stage_for(&target);
    if stage.exists() {
        if age(&stage).is_none_or(|a| a < STALE) {
            return Err("another update is under way. Try again in a while".into());
        }
        let _ = std::fs::remove_dir_all(&stage);
    }
    std::fs::create_dir(&stage).map_err(|e| {
        let dir = target.parent().unwrap_or(&target).display();
        format!("Stepper cannot write to {dir} ({e})")
    })?;
    let result = download(r, &stage.join("update.zip"))
        .and_then(|zip| {
            set(Phase::Installing(r.clone()));
            unpack(&zip, &stage)
        })
        .and_then(|new| {
            check_signature(&new, &target, &r.version)?;
            swap(&target, &new, &old_in(&stage))
        });
    if let Err(e) = result {
        // Never with the old version still inside.
        if target.exists() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        return Err(e);
    }
    Ok(Installed {
        version: r.version.clone(),
        target,
        stage,
    })
}

fn old_in(stage: &Path) -> PathBuf {
    stage.join("old-version")
}

fn download(r: &Release, to: &Path) -> Result<PathBuf, String> {
    let mut child = curl(&[&r.url, "--connect-timeout", "30", "--speed-limit", "100", "--speed-time", "60"])
        .arg("--output")
        .arg(to)
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        let have = std::fs::metadata(to).map_or(0, |m| m.len());
        set(Phase::Downloading(r.clone(), (have * 100 / r.size.max(1)).min(100) as u8));
        std::thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        let mut err = Vec::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = std::io::Read::read_to_end(&mut e, &mut err);
        }
        return Err(curl_error(&err));
    }
    let bytes = std::fs::read(to).map_err(|e| e.to_string())?;
    let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if sum != r.sha256 {
        return Err("the download is damaged (its checksum is wrong)".into());
    }
    Ok(to.to_path_buf())
}

/// Unpack the archive; the app or .exe in it.
fn unpack(zip: &Path, stage: &Path) -> Result<PathBuf, String> {
    let dir = stage.join("new");
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    if cfg!(windows) {
        run(quiet(&system32("tar.exe")).arg("-xf").arg(zip).arg("-C").arg(&dir))?;
    } else {
        run(quiet("/usr/bin/ditto".as_ref()).args(["-x", "-k"]).arg(zip).arg(&dir))?;
    }
    let new = dir.join(if cfg!(windows) { "Stepper.exe" } else { "Stepper.app" });
    if !new.exists() {
        return Err("the download does not hold Stepper".into());
    }
    Ok(new)
}

/// macOS: `new` must be intact, the version announced, and signed by the
/// developer who signed `current`. (A copy built from source has no signer
/// to compare with, and Windows builds are not signed: there the checksum
/// from GitHub decides.)
fn check_signature(new: &Path, current: &Path, version: &str) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let codesign = || quiet("/usr/bin/codesign".as_ref());
    let bad = |_| "its signature is not valid".to_string();
    run(codesign().args(["--verify", "--deep", "--strict"]).arg(new)).map_err(bad)?;
    let about = codesign().arg("-dv").arg(current).output().map_err(|e| e.to_string())?;
    let about = String::from_utf8_lossy(&about.stderr);
    let field = |name: &str| about.lines().find_map(|l| l.strip_prefix(name)).map(str::to_string);
    if let (Some(team), Some(id)) = (field("TeamIdentifier=").filter(|t| t != "not set"), field("Identifier=")) {
        let rule = format!(
            "=anchor apple generic and identifier \"{id}\" and certificate leaf[subject.OU] = \"{team}\""
        );
        run(codesign().args(["--verify", "-R", &rule]).arg(new))
            .map_err(|_| "it is not signed by Stepper's developer".to_string())?;
    }
    let plist = std::fs::read_to_string(new.join("Contents/Info.plist")).unwrap_or_default();
    if !plist.contains(&format!("<string>{version}</string>")) {
        return Err("the download is another version".into());
    }
    Ok(())
}

/// Put `new` where `target` is, and `target` at `old`. A running program can
/// be moved, on Windows too, just not deleted.
fn swap(target: &Path, new: &Path, old: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("Stepper cannot replace {} ({e})", target.display());
    std::fs::rename(target, old).map_err(fail)?;
    std::fs::rename(new, target).map_err(|e| {
        let _ = std::fs::rename(old, target);
        fail(e)
    })
}

// ---------------------------------------------------------------- restarting

fn hand_over(done: &Installed, resume: &Path, quietly: bool) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "macos") {
        // Through LaunchServices, like any app. -W: stay until it quits, so
        // that a version that dies at once is noticed.
        let mut c = quiet("/usr/bin/open".as_ref());
        c.args(["-n", "-W"]);
        if quietly {
            c.arg("-g");
        }
        c.arg(&done.target).arg("--args");
        c
    } else {
        Command::new(&done.target)
    };
    cmd.arg("--resume").arg(resume);
    // A test must not go on updating forever.
    cmd.env_remove("STEPPER_UPDATE_NOW");
    let started = std::time::Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Err(go_back(done, &e.to_string())),
    };
    loop {
        std::thread::sleep(Duration::from_millis(50));
        if !resume.exists() {
            if cfg!(target_os = "macos") {
                // Only the waiting `open`, not the app.
                let _ = child.kill();
                let _ = child.wait();
            }
            return Ok(());
        }
        if let Ok(Some(_)) = child.try_wait() {
            return Err(go_back(done, "it quit right after starting"));
        }
        if started.elapsed() > START_TIMEOUT {
            // Perhaps just slow: leave it be.
            return Err(format!(
                "Stepper {} is installed but is slow to start. Quit and open Stepper again to use it.",
                done.version
            ));
        }
    }
}

/// Put the old version back; what to tell the user.
fn go_back(done: &Installed, why: &str) -> String {
    let undone = swap(&done.target, &old_in(&done.stage), &done.stage.join("failed-version"));
    let v = &done.version;
    match undone {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&done.stage);
            format!("Stepper {v} did not start ({why}), so this version was put back.")
        }
        Err(e) => format!("Stepper {v} did not start ({why}). {e}"),
    }
}

// ------------------------------------------------------------- other programs

fn system32(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into()))
        .join("System32")
        .join(name)
}

/// A command without input or, on Windows, a console window.
fn quiet(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn curl(args: &[&str]) -> Command {
    let program = if cfg!(windows) { system32("curl.exe") } else { "/usr/bin/curl".into() };
    let mut cmd = quiet(&program);
    cmd.args(["--silent", "--show-error", "--fail", "--location"]);
    if test_feed().is_none() {
        cmd.args(["--proto", "=https"]);
    }
    cmd.args(args).stderr(Stdio::piped());
    cmd
}

fn curl_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no connection");
    // "curl: (6) Could not resolve host: ..."
    line.strip_prefix("curl: ").unwrap_or(line).to_string()
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{}: {e}", cmd.get_program().display()))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("a command failed").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("0.10.0") > version("0.9.12"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert_eq!(version("1.2"), None);
        assert_eq!(version("1.2.3-beta"), None);
    }

    #[test]
    fn reads_a_release() {
        let sum = "ab".repeat(32);
        let asset = |name: &str| {
            format!(
                r#"{{"name":"{name}","size":1000,"digest":"sha256:{sum}","browser_download_url":"https://x/{name}"}}"#
            )
        };
        let json = |assets: String| {
            format!(r#"{{"tag_name":"v1.2.3","html_url":"https://x/r","assets":[{assets}]}}"#)
        };
        let all = ["Stepper-1.2.3-macOS.dmg", "Stepper-1.2.3-macOS.zip", "Stepper-1.2.3-Windows-x64.zip"];
        let r = parse_release(&json(all.map(asset).join(","))).unwrap();
        assert_eq!((r.version.as_str(), r.size, r.page.as_str()), ("1.2.3", 1000, "https://x/r"));
        assert_eq!(r.sha256, sum);
        assert!(r.url.ends_with(if cfg!(windows) { "Windows-x64.zip" } else { "macOS.zip" }));
        // No download for this system, no checksum, or not a release at all.
        assert!(parse_release(&json(asset("source.tar.gz"))).is_err());
        assert!(parse_release(&json(all.map(asset).join(",")).replace("sha256:", "")).is_err());
        assert!(parse_release(r#"{"message":"API rate limit exceeded"}"#).is_err());
    }

    #[test]
    fn swaps_and_goes_back() {
        let dir = std::env::temp_dir().join(format!("stepper-update-test-{}", std::process::id()));
        let stage = dir.join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let (target, new) = (dir.join("app"), stage.join("new"));
        std::fs::write(&target, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        swap(&target, &new, &old_in(&stage)).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        // Nothing to put in place: the current version stays.
        assert!(swap(&target, &new, &stage.join("x")).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        let done = Installed { version: "1.2.3".into(), target: target.clone(), stage: stage.clone() };
        assert!(go_back(&done, "test").contains("put back"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert!(!stage.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
