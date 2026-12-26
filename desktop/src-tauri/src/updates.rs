//! Keeps the PC app up to date: looks for a newer release on GitHub, checks that it was signed
//! with this project's key (tauri-plugin-updater, key in tauri.conf.json) and runs its installer,
//! which starts the app again.
//!
//! It installs by itself only while nobody uses Remote Play. The lock screen service is never
//! touched here: it runs with SYSTEM rights, so replacing it always takes a Windows prompt.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use rph_host::identity;
use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::async_runtime::block_on;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{log_line, now_ms, open_external, stop_engine, Shared, Status};

const RELEASES: &str = "https://github.com/lapislui/my-latest-anydesk-plan/releases/latest";

/// The build that CI updates for real doesn't wait for hours.
const TEST: bool = option_env!("RPH_UPDATE_TEST").is_some();
const FIRST_CHECK: Duration = Duration::from_secs(if TEST { 5 } else { 60 });
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Nobody may have used Remote Play for this long: a phone that lost its connection comes back.
const QUIET: Duration = Duration::from_secs(if TEST { 5 } else { 5 * 60 });
const RETRY_AFTER_ERROR: Duration = Duration::from_secs(3600);
/// How long to leave a version alone that didn't install.
const RETRY_VERSION_MS: u64 = 24 * 3600 * 1000;
const TICK: Duration = Duration::from_secs(if TEST { 1 } else { 20 });
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(45 * 60);

/// Written right before an installer runs, read at the next start.
const ATTEMPT_FILE: &str = "update.json";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Attempt {
    version: String,
    at_ms: u64,
    /// The user pressed the button, so the window opens again afterwards.
    show: bool,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// The app runs the version it tried to install.
    Installed,
    /// Still an older version.
    Failed,
    /// Newer than the attempt, or the file makes no sense.
    Forget,
}

impl Attempt {
    fn path() -> PathBuf {
        identity::data_dir().join(ATTEMPT_FILE)
    }

    fn load() -> Option<Attempt> {
        serde_json::from_str(&fs::read_to_string(Attempt::path()).ok()?).ok()
    }

    fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        fs::write(Attempt::path(), text).map_err(|e| format!("could not write {ATTEMPT_FILE}: {e}"))
    }

    fn clear() {
        let _ = fs::remove_file(Attempt::path());
    }

    fn outcome(&self, current: &Version) -> Outcome {
        match Version::parse(&self.version) {
            Ok(v) if v == *current => Outcome::Installed,
            Ok(v) if v > *current => Outcome::Failed,
            _ => Outcome::Forget,
        }
    }
}

/// What the window shows about updates.
#[derive(Serialize, Clone, Default)]
pub struct Info {
    current: String,
    /// A newer version, if there is one.
    available: Option<String>,
    /// What is new in it.
    notes: String,
    /// "", "checking", "downloading" or "installing".
    step: &'static str,
    percent: u8,
    error: Option<String>,
    checked: bool,
    /// This start is the first one after an update.
    just_updated: bool,
    /// Runs from the portable folder, which has no installer to update it.
    portable: bool,
}

#[derive(Default)]
pub struct Updates {
    info: Mutex<Info>,
    /// Held while checking or installing. Keeps a downloaded installer that had to wait.
    work: Mutex<Option<(String, Vec<u8>)>>,
}

/// Reports how the last update went and starts looking for new ones. Returns true if the window
/// should open because the user started that update.
pub fn start(app: &AppHandle) -> bool {
    let current = app.package_info().version.clone();
    let attempt = Attempt::load();
    let outcome = attempt.as_ref().map(|a| a.outcome(&current));
    change(app, |i| {
        i.current = current.to_string();
        i.portable = !installed();
        i.just_updated = outcome == Some(Outcome::Installed);
        if let (Some(Outcome::Failed), Some(a)) = (&outcome, &attempt) {
            i.error = Some(format!("Version {} didn't install. Still on {current}.", a.version));
        }
    });
    match &outcome {
        Some(Outcome::Installed) => log_line(app, format!("updated to version {current}")),
        Some(Outcome::Failed) => log_line(app, format!("the last update didn't install; still on version {current}")),
        _ => log_line(app, format!("version {current}")),
    }
    // A failed attempt stays on file, so that the app doesn't try again at every start.
    if outcome.is_some_and(|o| o != Outcome::Failed) {
        Attempt::clear();
    }
    let handle = app.clone();
    thread::spawn(move || watch(&handle));
    attempt.is_some_and(|a| a.show)
}

/// The installer puts its uninstaller next to the app; the portable folder has none.
fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("uninstall.exe").is_file())
}

fn watch(app: &AppHandle) {
    let mut next_check = Instant::now() + FIRST_CHECK;
    let mut next_install = Instant::now();
    let mut quiet_since: Option<Instant> = None;
    loop {
        thread::sleep(TICK);
        let now = Instant::now();
        quiet_since = if in_use(app) { None } else { quiet_since.or(Some(now)) };
        if now >= next_check {
            next_check = now + CHECK_EVERY;
            if let Err(e) = check(app) {
                log_line(app, format!("update check failed: {e}"));
            }
        }
        let info = app.state::<Updates>().info.lock().unwrap().clone();
        let wanted = app.state::<Shared>().settings.lock().unwrap().auto_update;
        let quiet = quiet_since.is_some_and(|t| t.elapsed() >= QUIET);
        let Some(version) = info.available.filter(|_| wanted && quiet && !info.portable) else { continue };
        if Instant::now() < next_install || left_alone(Attempt::load().as_ref(), &version, now_ms()) {
            continue;
        }
        if let Err(e) = install(app, false) {
            next_install = Instant::now() + RETRY_AFTER_ERROR;
            log_line(app, format!("update to {version} failed: {e}"));
        }
    }
}

/// This version failed to install a short while ago.
fn left_alone(last: Option<&Attempt>, version: &str, now_ms: u64) -> bool {
    last.is_some_and(|a| a.version == version && now_ms.saturating_sub(a.at_ms) < RETRY_VERSION_MS)
}

/// Someone is connected or about to be, or has the window open.
fn in_use(app: &AppHandle) -> bool {
    let window = app
        .get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false));
    window || busy(&app.state::<Shared>().status.lock().unwrap())
}

fn busy(s: &Status) -> bool {
    s.phone.is_some() || s.request.is_some() || s.pairing.is_some() || s.state == "starting"
}

fn change(app: &AppHandle, f: impl FnOnce(&mut Info)) {
    let snapshot = {
        let state = app.state::<Updates>();
        let mut info = state.info.lock().unwrap();
        f(&mut info);
        info.clone()
    };
    let _ = app.emit("update", snapshot);
}

/// Runs one check or install at a time and shows its error, if any.
fn work<T>(app: &AppHandle, f: impl FnOnce(&mut Option<(String, Vec<u8>)>) -> Result<T, String>) -> Result<T, String> {
    let state = app.state::<Updates>();
    let mut kept = match state.work.try_lock() {
        Ok(k) => k,
        Err(TryLockError::WouldBlock) => return Err("An update check is already running".into()),
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
    };
    change(app, |i| i.error = None);
    let result = f(&mut kept);
    change(app, |i| {
        i.step = "";
        i.error = result.as_ref().err().cloned();
    });
    result
}

fn find(app: &AppHandle, before_exit: impl Fn() + Send + Sync + 'static) -> Result<Option<Update>, String> {
    change(app, |i| i.step = "checking");
    let updater = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .on_before_exit(before_exit)
        .build()
        .map_err(|e| e.to_string())?;
    let found = block_on(updater.check()).map_err(|e| format!("Couldn't look for updates: {e}"))?;
    change(app, |i| {
        i.checked = true;
        i.available = found.as_ref().map(|u| u.version.clone());
        i.notes = found.as_ref().and_then(|u| u.body.clone()).unwrap_or_default();
    });
    Ok(found)
}

fn check(app: &AppHandle) -> Result<(), String> {
    work(app, |_| find(app, || {}).map(|_| ()))
}

/// Downloads the newest version and runs its installer, which ends this program. Returns only if
/// there was nothing to install, something failed, or (unless `by_user`) someone started using
/// Remote Play during the download.
fn install(app: &AppHandle, by_user: bool) -> Result<(), String> {
    work(app, |kept| {
        if !installed() {
            return Err("The portable version can't update itself. Download the new one instead".into());
        }
        let stopped = Arc::new(AtomicBool::new(false));
        let (handle, flag) = (app.clone(), Arc::clone(&stopped));
        let before_exit = move || {
            flag.store(true, Ordering::Relaxed);
            stop_engine(&handle); // also ends ffmpeg.exe, which the installer replaces
            handle.cleanup_before_exit();
        };
        let Some(mut update) = find(app, before_exit)? else { return Ok(()) };
        update.timeout = Some(DOWNLOAD_TIMEOUT);

        let bytes = match kept.take() {
            Some((version, bytes)) if version == update.version => bytes,
            _ => download(app, &update)?,
        };
        if !by_user && in_use(app) {
            *kept = Some((update.version, bytes));
            return Ok(());
        }

        change(app, |i| i.step = "installing");
        log_line(app, format!("installing version {}; the app starts again by itself", update.version));
        Attempt { version: update.version.clone(), at_ms: now_ms(), show: by_user }.save()?;
        let result = update.install(&bytes);
        // Only reached if the installer didn't start.
        let problem = result.err().map_or("the installer didn't run".into(), |e| e.to_string());
        if stopped.load(Ordering::Relaxed) {
            log_line(app, format!("the installer didn't start: {problem}"));
            app.restart(); // the tray icon and the engine are gone already
        }
        Err(format!("Couldn't start the installer: {problem}"))
    })
}

/// Also checks the signature.
fn download(app: &AppHandle, update: &Update) -> Result<Vec<u8>, String> {
    log_line(app, format!("downloading version {}", update.version));
    change(app, |i| {
        i.step = "downloading";
        i.percent = 0;
    });
    let mut have = 0u64;
    let mut shown = 0u8;
    let progress = |chunk: usize, total: Option<u64>| {
        have += chunk as u64;
        let percent = percent(have, total);
        if percent != shown {
            shown = percent;
            change(app, |i| i.percent = percent);
        }
    };
    block_on(update.download(progress, || {})).map_err(|e| format!("Couldn't download the update: {e}"))
}

fn percent(have: u64, total: Option<u64>) -> u8 {
    total.filter(|t| *t > 0).map_or(0, |t| (have.min(t) * 100 / t) as u8)
}

// ---- Commands called by the window ----

#[tauri::command]
pub fn get_update(app: AppHandle) -> Info {
    app.state::<Updates>().info.lock().unwrap().clone()
}

#[tauri::command(async)]
pub fn check_update(app: AppHandle) -> Result<(), String> {
    check(&app)
}

#[tauri::command(async)]
pub fn install_update(app: AppHandle) -> Result<(), String> {
    install(&app, true)
}

/// The page with the newest installer and the text for the phone app.
#[tauri::command]
pub fn open_releases() -> Result<(), String> {
    open_external(RELEASES)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(version: &str) -> Attempt {
        Attempt { version: version.into(), at_ms: 1_000, show: false }
    }

    #[test]
    fn knows_how_the_last_update_went() {
        let now = Version::new(0, 7, 0);
        assert_eq!(attempt("0.7.0").outcome(&now), Outcome::Installed);
        assert_eq!(attempt("0.10.0").outcome(&now), Outcome::Failed);
        assert_eq!(attempt("0.6.9").outcome(&now), Outcome::Forget);
        assert_eq!(attempt("nonsense").outcome(&now), Outcome::Forget);
    }

    #[test]
    fn a_version_that_failed_rests_for_a_day() {
        let last = attempt("0.7.0");
        assert!(left_alone(Some(&last), "0.7.0", 2_000));
        assert!(!left_alone(Some(&last), "0.7.1", 2_000));
        assert!(!left_alone(Some(&last), "0.7.0", 1_000 + RETRY_VERSION_MS));
        assert!(!left_alone(None, "0.7.0", 2_000));
    }

    #[test]
    fn never_interrupts_a_device() {
        let ready = || Status { state: "ready".into(), ..Status::default() };
        assert!(!busy(&ready()));
        assert!(!busy(&Status { state: "stopped".into(), ..Status::default() }));
        assert!(busy(&Status { phone: Some("A31".into()), ..ready() }));
        assert!(busy(&Status { pairing: Some(Default::default()), ..ready() }));
        let request = crate::Request { id: 1, name: String::new(), peer: String::new(), code: String::new() };
        assert!(busy(&Status { request: Some(request), ..ready() }));
    }

    #[test]
    fn percent_handles_missing_and_wrong_sizes() {
        assert_eq!(percent(50, Some(200)), 25);
        assert_eq!(percent(300, Some(200)), 100);
        assert_eq!(percent(5, None), 0);
        assert_eq!(percent(5, Some(0)), 0);
    }
}
