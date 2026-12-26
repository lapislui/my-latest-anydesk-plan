//! Remote Play PC app: runs the host engine in the background, lives in the system tray,
//! starts with Windows, and gives a small window for pairing, paired phones and settings.

// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod hello;
mod settings;
mod updates;

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use qrcode::render::svg;
use qrcode::QrCode;
use rph_host::identity;
use rph_host::accounts::{AccountInfo, Kind};
use rph_host::service::{store, DeviceInfo};
use rph_host::protocol::PHONE_APP;
use rph_host::{discovery, displays, files, gamepad, library};
use rph_host::{firewall, Command, Engine, Event};
use serde::Serialize;
use settings::Settings;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_dialog::DialogExt;

const LOG_LINES: usize = 300;
const TRAY_ID: &str = "main";

#[derive(Serialize, Clone, Default)]
struct Pairing {
    link: String,
    qr_svg: String,
    /// Unix time in milliseconds when the code stops working.
    expires_at_ms: u64,
}

#[derive(Serialize, Clone, Default)]
struct Status {
    /// "starting", "ready", "streaming" or "stopped".
    state: String,
    address: Option<String>,
    phone: Option<String>,
    fps: Option<f64>,
    mbps: Option<f64>,
    /// What makes the picture, like "Intel H.264".
    video: Option<String>,
    pairing: Option<Pairing>,
    error: Option<String>,
    /// The VPNs running on this PC, with its address on each.
    vpns: Vec<VpnRow>,
    /// Internet address (IP:port) when the router forwards the port.
    internet: Option<String>,
    /// One-line description of the router port state.
    router: Option<String>,
    /// Game controller support: "ready", "missing" (driver not installed) or "off".
    gamepad: Option<String>,
    /// Path of the last file received from the phone.
    received: Option<String>,
    /// Number of monitors that can be streamed.
    displays: usize,
    /// This PC's 9-digit ID, spaced ("123 456 789").
    pc_id: Option<String>,
    /// Short code a device shows when it asks to connect, to check it reached this PC.
    code: Option<String>,
    /// A connection request waiting for Accept / Decline.
    request: Option<Request>,
    /// The phone app that connected last is older than the one this PC app knows.
    phone_app_old: bool,
}

#[derive(Serialize, Clone)]
struct VpnRow {
    name: String,
    /// IP:port.
    address: String,
    /// A phone can join this VPN.
    phone: bool,
}

#[derive(Serialize, Clone)]
struct Request {
    id: u32,
    name: String,
    peer: String,
    code: String,
}

/// How long one Windows Hello check unlocks the access settings.
const UNLOCK_FOR: Duration = Duration::from_secs(5 * 60);

#[derive(Serialize, Clone)]
struct GameRow {
    id: String,
    name: String,
    source: String,
    /// Wide cover picture URL, or "".
    art: String,
}

struct Shared {
    engine: Mutex<Option<Engine>>,
    status: Mutex<Status>,
    log: Mutex<VecDeque<String>>,
    log_file: Mutex<Option<File>>,
    settings: Mutex<Settings>,
    /// Access settings are unlocked (Windows Hello passed) until this time.
    unlocked_until: Mutex<Option<Instant>>,
}

fn main() {
    // Elevated copy started by the firewall prompt: add the rule and exit, no window.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--setup-firewall") {
        let port = args.get(i + 2).and_then(|p| p.parse().ok()).unwrap_or(47900);
        let routes = args
            .iter()
            .position(|a| a == "--firewall-scope")
            .and_then(|j| args.get(j + 1))
            .map(|c| rph_host::config::Routes::from_code(c))
            .unwrap_or_default();
        std::process::exit(match firewall::install(port, routes) {
            Ok(()) => 0,
            Err(_) => 1,
        });
    }
    let minimized = args.iter().any(|a| a == "--minimized");

    let dir = identity::data_dir();
    let (settings, existed) = Settings::load(&dir);
    if !existed {
        let _ = settings.save(&dir);
    }
    let log_file = OpenOptions::new().create(true).write(true).truncate(true).open(dir.join("remote-play.log")).ok();

    let shared = Shared {
        engine: Mutex::new(None),
        status: Mutex::new(Status { state: "starting".into(), ..Status::default() }),
        log: Mutex::new(VecDeque::new()),
        log_file: Mutex::new(log_file),
        settings: Mutex::new(settings),
        unlocked_until: Mutex::new(None),
    };

    let result = tauri::Builder::default()
        // Must be first: a second launch just shows the running app.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec!["--minimized"])))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(shared)
        .manage(updates::Updates::default())
        .invoke_handler(tauri::generate_handler![
            get_status,
            get_log,
            open_pairing,
            close_pairing,
            disconnect,
            list_phones,
            remove_phone,
            get_settings,
            save_settings,
            restart_engine,
            send_file,
            open_received,
            install_gamepad_driver,
            answer_request,
            unlock_access,
            list_accounts,
            set_account,
            remove_account,
            save_access,
            list_games,
            add_game,
            remove_game,
            launch_game,
            secure_state,
            secure_turn_on,
            secure_turn_off,
            secure_allow,
            updates::get_update,
            updates::check_update,
            updates::install_update,
            updates::open_releases,
        ])
        .setup(move |app| {
            build_tray(app.handle())?;
            apply_autostart(app.handle());
            let after_update = updates::start(app.handle());
            if !minimized || after_update {
                show_main(app.handle());
            }
            start_engine(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps Remote Play running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .run(tauri::generate_context!());
    if let Err(e) = result {
        eprintln!("Remote Play could not start: {e}");
        std::process::exit(1);
    }
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open Remote Play", true, None::<&str>)?;
    let pair = MenuItem::with_id(app, "pair", "Pair a phone", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &pair, &quit])?;
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Remote Play: starting")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "pair" => {
                send(app, Command::OpenPairing);
                show_main(app);
            }
            "quit" => {
                stop_engine(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn apply_autostart(app: &AppHandle) {
    let want = app.state::<Shared>().settings.lock().unwrap().start_with_windows;
    let auto = app.autolaunch();
    let result = match (want, auto.is_enabled().unwrap_or(false)) {
        (true, false) => auto.enable(),
        (false, true) => auto.disable(),
        _ => Ok(()),
    };
    if let Err(e) = result {
        log_line(app, format!("could not change 'start with Windows': {e}"));
    }
}

fn start_engine(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let cfg = match shared.settings.lock().unwrap().to_config() {
        Ok(c) => c,
        Err(e) => {
            update(app, |s| {
                s.state = "stopped".into();
                s.error = Some(format!("Settings problem: {e}"));
            });
            return;
        }
    };
    let count = displays::list().len().max(1);
    update(app, |s| *s = Status { state: "starting".into(), displays: count, ..Status::default() });
    let handle = app.clone();
    let engine = Engine::start_app(cfg, move |event| on_event(&handle, event));
    *shared.engine.lock().unwrap() = Some(engine);
}

fn stop_engine(app: &AppHandle) {
    // Take it out first so the lock is not held while the engine thread finishes.
    let engine = app.state::<Shared>().engine.lock().unwrap().take();
    if let Some(e) = engine {
        e.stop();
    }
}

fn send(app: &AppHandle, cmd: Command) {
    if let Some(e) = app.state::<Shared>().engine.lock().unwrap().as_ref() {
        e.send(cmd);
    }
}

/// Runs on the engine thread for every engine event.
fn on_event(app: &AppHandle, event: Event) {
    match event {
        Event::Listening { address, id, code, .. } => {
            log_line(app, format!("ready for phones at {address}"));
            update(app, |s| {
                s.state = "ready".into();
                s.address = Some(address);
                s.error = None;
                s.pc_id = Some(discovery::pretty_id(&id));
                s.code = Some(code);
            });
        }
        Event::AccessRequest { id, name, peer, code } => {
            show_main(app);
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_always_on_top(true);
            }
            update(app, |s| s.request = Some(Request { id, name, peer, code }));
        }
        Event::AccessRequestClosed { id } => {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_always_on_top(false);
            }
            update(app, |s| {
                if s.request.as_ref().is_some_and(|r| r.id == id) {
                    s.request = None;
                }
            });
        }
        Event::PairingOpen { link, expires_in } => {
            let qr_svg = QrCode::new(link.as_bytes())
                .map(|c| c.render::<svg::Color>().min_dimensions(220, 220).quiet_zone(true).build())
                .unwrap_or_default();
            let expires_at_ms = now_ms() + expires_in.as_millis() as u64;
            log_line(app, "pairing open: scan the QR code with the phone app".into());
            update(app, |s| s.pairing = Some(Pairing { link, qr_svg, expires_at_ms }));
        }
        Event::Reach { vpns, internet, router } => update(app, |s| {
            s.vpns = vpns.into_iter().map(|v| VpnRow { name: v.name, address: v.address, phone: v.phone }).collect();
            s.internet = internet;
            s.router = Some(router);
        }),
        Event::PairingClosed => update(app, |s| s.pairing = None),
        Event::Paired { name } => {
            log_line(app, format!("paired with {name}"));
            let _ = app.emit("phones-changed", ());
        }
        Event::Connected { name, peer } => {
            log_line(app, format!("{name} connected from {peer}"));
            update(app, |s| {
                s.state = "streaming".into();
                s.phone = Some(name);
                s.fps = None;
                s.mbps = None;
                s.video = None;
            });
        }
        Event::Disconnected { name, error } => {
            match &error {
                Some(e) => log_line(app, format!("session with {name} ended: {e}")),
                None => log_line(app, format!("{name} disconnected")),
            }
            update(app, |s| {
                s.state = "ready".into();
                s.phone = None;
                s.fps = None;
                s.mbps = None;
                s.video = None;
                s.error = error;
            });
        }
        Event::Stats { fps, mbps, video } => update(app, |s| {
            s.fps = Some(fps);
            s.mbps = Some(mbps);
            s.video = Some(video);
        }),
        Event::PhoneApp { version } => {
            let old = version < PHONE_APP;
            if old {
                log_line(app, format!("this phone has an older phone app; version {PHONE_APP} goes with this PC app"));
            }
            update(app, |s| s.phone_app_old = old);
        }
        Event::Gamepad { status } => update(app, |s| s.gamepad = Some(status)),
        Event::FileReceived { path } => update(app, |s| s.received = Some(path)),
        Event::Log(line) => log_line(app, line),
        Event::Stopped { error } => {
            if let Some(e) = &error {
                log_line(app, format!("stopped: {e}"));
            }
            update(app, |s| {
                s.state = "stopped".into();
                s.phone = None;
                s.pairing = None;
                s.error = error;
            });
        }
    }
}

fn update(app: &AppHandle, change: impl FnOnce(&mut Status)) {
    let shared = app.state::<Shared>();
    let snapshot = {
        let mut s = shared.status.lock().unwrap();
        change(&mut s);
        s.clone()
    };
    let tip = match snapshot.state.as_str() {
        "streaming" => format!("Remote Play: {} connected", snapshot.phone.as_deref().unwrap_or("phone")),
        "ready" => "Remote Play: waiting for your phone".to_string(),
        "stopped" => "Remote Play: stopped (open for details)".to_string(),
        _ => "Remote Play: starting".to_string(),
    };
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(tip));
    }
    let _ = app.emit("status", snapshot);
}

fn log_line(app: &AppHandle, line: String) {
    let shared = app.state::<Shared>();
    if let Some(f) = shared.log_file.lock().unwrap().as_mut() {
        let _ = writeln!(f, "{line}");
    }
    {
        let mut log = shared.log.lock().unwrap();
        if log.len() >= LOG_LINES {
            log.pop_front();
        }
        log.push_back(line.clone());
    }
    let _ = app.emit("log", line);
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ---- Commands called by the window ----

#[tauri::command]
fn get_status(shared: State<Shared>) -> Status {
    shared.status.lock().unwrap().clone()
}

#[tauri::command]
fn get_log(shared: State<Shared>) -> Vec<String> {
    shared.log.lock().unwrap().iter().cloned().collect()
}

#[tauri::command]
fn open_pairing(app: AppHandle) {
    send(&app, Command::OpenPairing);
}

#[tauri::command]
fn close_pairing(app: AppHandle) {
    send(&app, Command::ClosePairing);
}

#[tauri::command]
fn disconnect(app: AppHandle) {
    send(&app, Command::Disconnect);
}

#[tauri::command(async)]
fn list_phones() -> Result<Vec<DeviceInfo>, String> {
    store::devices()
}

#[tauri::command(async)]
fn remove_phone(app: AppHandle, id: String) -> Result<Vec<DeviceInfo>, String> {
    let name = store::devices()?.into_iter().find(|d| d.id == id).map(|d| d.name);
    let left = store::remove_device(&id)?;
    if let Some(name) = name {
        log_line(&app, format!("removed {name}; it must pair again to connect"));
        let connected = app.state::<Shared>().status.lock().unwrap().phone.clone();
        if connected.as_deref() == Some(name.as_str()) {
            send(&app, Command::Disconnect);
        }
    }
    Ok(left)
}

/// Lock screen and admin prompt control: "off", "on", "update" (older than this app) or
/// "unsupported" (not Windows).
#[tauri::command(async)]
fn secure_state() -> &'static str {
    #[cfg(windows)]
    {
        use rph_host::service::setup::{state, State};
        match state() {
            State::Off => "off",
            State::On => "on",
            State::Outdated => "update",
        }
    }
    #[cfg(not(windows))]
    "unsupported"
}

/// Turns it on (or updates it) and allows the devices in `ids`. Ok(false) = the user said no to
/// the Windows prompt. The engine stops meanwhile: the service takes over its port.
#[tauri::command(async)]
fn secure_turn_on(app: AppHandle, ids: Vec<String>) -> Result<bool, String> {
    change_service(&app, "lock screen control is on", || {
        #[cfg(windows)]
        return rph_host::service::setup::turn_on(&ids);
        #[cfg(not(windows))]
        Err(format!("only available on Windows ({} devices)", ids.len()))
    })
}

#[tauri::command(async)]
fn secure_turn_off(app: AppHandle) -> Result<bool, String> {
    change_service(&app, "lock screen control is off", || {
        #[cfg(windows)]
        return rph_host::service::setup::turn_off();
        #[cfg(not(windows))]
        Err("only available on Windows".into())
    })
}

fn change_service(app: &AppHandle, done: &str, change: impl FnOnce() -> Result<bool, String>) -> Result<bool, String> {
    stop_engine(app);
    let result = change();
    if let Ok(true) = result {
        log_line(app, done.into());
    }
    start_engine(app);
    let _ = app.emit("phones-changed", ());
    result
}

/// Allows one device on the lock screen and admin prompts, or stops allowing it. Allowing shows
/// a Windows prompt; Ok(false) = the user said no.
#[tauri::command(async)]
fn secure_allow(app: AppHandle, id: String, on: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        use rph_host::service::{client, setup, Request};
        let done = if on { setup::allow(&id)? } else { client::ask(Request::SetFull { id, on: false }).map(|_| true)? };
        let _ = app.emit("phones-changed", ());
        Ok(done)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, id, on);
        Err("only available on Windows".into())
    }
}

#[tauri::command]
fn get_settings(shared: State<Shared>) -> Settings {
    shared.settings.lock().unwrap().clone()
}

/// Saves settings and restarts the engine with them. Runs off the UI thread because stopping
/// the engine can take a moment.
#[tauri::command(async)]
fn save_settings(app: AppHandle, mut settings: Settings) -> Result<(), String> {
    {
        // Access switches change only through save_access (Windows Hello).
        let cur = app.state::<Shared>().settings.lock().unwrap().clone();
        settings.allow_requests = cur.allow_requests;
        settings.allow_accounts = cur.allow_accounts;
    }
    settings.to_config()?; // reject bad values before touching anything
    settings.save(&identity::data_dir()).map_err(|e| format!("could not save settings: {e}"))?;
    *app.state::<Shared>().settings.lock().unwrap() = settings;
    apply_autostart(&app);
    log_line(&app, "settings saved; restarting".into());
    stop_engine(&app);
    start_engine(&app);
    Ok(())
}

#[tauri::command(async)]
fn restart_engine(app: AppHandle) {
    stop_engine(&app);
    start_engine(&app);
}

/// Asks for a file and sends it to the connected phone.
#[tauri::command(async)]
fn send_file(app: AppHandle) -> Result<(), String> {
    if app.state::<Shared>().status.lock().unwrap().phone.is_none() {
        return Err("Connect the phone first".into());
    }
    let Some(picked) = app.dialog().file().set_title("Send a file to the phone").blocking_pick_file() else {
        return Ok(()); // cancelled
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    send(&app, Command::SendFile(path));
    Ok(())
}

/// Opens the folder where files from the phone are saved.
#[tauri::command]
fn open_received() -> Result<(), String> {
    let dir = files::inbox_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    open_external(&dir.to_string_lossy())
}

/// Opens the ViGEmBus download page in the browser.
#[tauri::command]
fn install_gamepad_driver() -> Result<(), String> {
    open_external(gamepad::DRIVER_URL)
}

fn open_external(target: &str) -> Result<(), String> {
    std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" })
        .arg(target)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not open {target}: {e}"))
}

#[tauri::command(async)]
fn list_games() -> Vec<GameRow> {
    library::scan(&identity::data_dir())
        .into_iter()
        .map(|g| GameRow { id: g.id, name: g.name, source: g.source.to_string(), art: g.art2 })
        .collect()
}

/// Asks for a program and adds it to the library.
#[tauri::command(async)]
fn add_game(app: AppHandle, name: String) -> Result<Vec<GameRow>, String> {
    let picked = app
        .dialog()
        .file()
        .set_title("Pick the game's program (.exe)")
        .add_filter("Programs", &["exe", "lnk", "bat", "url"])
        .blocking_pick_file();
    if let Some(p) = picked {
        let path = p.into_path().map_err(|e| e.to_string())?;
        library::add_custom(&identity::data_dir(), &name, &path.to_string_lossy())?;
        log_line(&app, format!("added {} to the game library", path.display()));
    }
    Ok(list_games())
}

#[tauri::command(async)]
fn remove_game(id: String) -> Result<Vec<GameRow>, String> {
    library::remove_custom(&identity::data_dir(), &id)?;
    Ok(list_games())
}

#[tauri::command(async)]
fn launch_game(app: AppHandle, id: String) -> Result<(), String> {
    let name = library::launch(&identity::data_dir(), &id)?;
    log_line(&app, format!("starting {name}"));
    Ok(())
}

#[tauri::command]
fn answer_request(app: AppHandle, id: u32, accept: bool, remember: bool) {
    send(&app, Command::AnswerRequest { id, accept, remember });
}

fn is_unlocked(app: &AppHandle) -> bool {
    app.state::<Shared>().unlocked_until.lock().unwrap().is_some_and(|t| Instant::now() < t)
}

fn require_unlock(app: &AppHandle) -> Result<(), String> {
    if is_unlocked(app) {
        Ok(())
    } else {
        Err("Locked: click Unlock and confirm with Windows Hello".into())
    }
}

/// Windows Hello check. Returns whether access settings are now unlocked.
#[tauri::command(async)]
fn unlock_access(app: AppHandle) -> Result<bool, String> {
    #[cfg(windows)]
    let hwnd = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize);
    #[cfg(not(windows))]
    let hwnd: Option<isize> = None;
    match hello::verify(hwnd, "Confirm it's you to change who can connect to this PC") {
        Ok(true) => {
            *app.state::<Shared>().unlocked_until.lock().unwrap() = Some(Instant::now() + UNLOCK_FOR);
            log_line(&app, "access settings unlocked with Windows Hello for 5 minutes".into());
            Ok(true)
        }
        Ok(false) => Ok(false),
        Err(e) => Err(e),
    }
}

#[tauri::command(async)]
fn list_accounts(app: AppHandle) -> Result<Vec<AccountInfo>, String> {
    require_unlock(&app)?;
    store::accounts()
}

#[tauri::command(async)]
fn set_account(app: AppHandle, user: String, kind: String, secret: String) -> Result<Vec<AccountInfo>, String> {
    require_unlock(&app)?;
    let kind = if kind == "pin" { Kind::Pin } else { Kind::Password };
    let list = store::set_account(&user, kind, &secret)?;
    log_line(&app, format!("account {} saved", user.trim()));
    Ok(list)
}

#[tauri::command(async)]
fn remove_account(app: AppHandle, user: String) -> Result<Vec<AccountInfo>, String> {
    require_unlock(&app)?;
    let list = store::remove_account(&user)?;
    log_line(&app, format!("account {} removed", user.trim()));
    Ok(list)
}

#[tauri::command(async)]
fn save_access(app: AppHandle, allow_requests: bool, allow_accounts: bool) -> Result<(), String> {
    require_unlock(&app)?;
    let next = {
        let mut s = app.state::<Shared>().settings.lock().unwrap().clone();
        s.allow_requests = allow_requests;
        s.allow_accounts = allow_accounts;
        s
    };
    next.save(&identity::data_dir()).map_err(|e| format!("could not save settings: {e}"))?;
    *app.state::<Shared>().settings.lock().unwrap() = next;
    log_line(&app, "access settings saved; restarting".into());
    stop_engine(&app);
    start_engine(&app);
    Ok(())
}
