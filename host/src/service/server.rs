//! The service itself: runs from Windows start, before anyone signs in. Owns the network side
//! and the list of who may connect, and hands sessions to the PC app or a worker.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Services::*;

use super::access::Access;
use super::pipe::{self, split_data, Frame, Listener, Pipe};
use super::relay::{Ends, Relay, Side, Up};
use super::win::{self, wide, Caller, Handle};
use super::{setup, DeviceInfo, FromWorker, Reply, Request, ServiceConfig, ToApp, ToService, ToWorker, IPC_VERSION, SERVICE_NAME};
use crate::accounts::Accounts;
use crate::desktop;
use crate::engine::{lan_ip, Command, Device, Engine, Event, Front, SessionEnd, SessionHost, Sink};
use crate::identity::PairedDevices;
use crate::srp::random_bytes;
use crate::tls::Channel;
use crate::Log;

const CONFIG_FILE: &str = "service.json";
/// Programs that may be connected at the same time.
const MAX_CLIENTS: u32 = 16;
/// A connecting program must say what it wants within this time.
const FIRST_MESSAGE: Duration = Duration::from_secs(5);
/// How long to wait for the network after Windows starts.
const NETWORK_WAIT: Duration = Duration::from_secs(60);
const ADDRESS_CHECK: Duration = Duration::from_secs(10);

// ---- Windows service plumbing ----

static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

/// Called when Windows starts the program as a service. Returns when the service has stopped.
pub fn dispatch() -> Result<(), String> {
    let mut name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: name.as_mut_ptr(), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW { lpServiceName: null_mut(), lpServiceProc: None },
    ];
    // SAFETY: the table and name live until the call returns.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(format!("not started by Windows as a service: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

fn report(state: SERVICE_STATUS_CURRENT_STATE) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_RUNNING || state == SERVICE_STOPPED { 0 } else { 20_000 },
    };
    // SAFETY: the handle came from RegisterServiceCtrlHandlerExW.
    unsafe { SetServiceStatus(STATUS.load(Ordering::Relaxed), &status) };
}

unsafe extern "system" fn control(code: u32, _kind: u32, _data: *mut core::ffi::c_void, _ctx: *mut core::ffi::c_void) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING);
            STOP.store(true, Ordering::Relaxed);
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => 120, // ERROR_CALL_NOT_IMPLEMENTED
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let handle = RegisterServiceCtrlHandlerExW(wide(SERVICE_NAME).as_ptr(), Some(control), null_mut());
    if handle.is_null() {
        return;
    }
    STATUS.store(handle, Ordering::Relaxed);
    report(SERVICE_RUNNING);
    // A panic must not unwind into Windows.
    let _ = std::panic::catch_unwind(run);
    report(SERVICE_STOPPED);
}

fn run() {
    super::mark_service_process();
    let Ok(dir) = setup::data_dir() else { return };
    // The engine keeps the key, devices and accounts here instead of in a user's folder.
    std::env::set_var("RPH_DATA_DIR", &dir);
    let hub = match Hub::open(dir) {
        Ok(h) => Arc::new(h),
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };
    hub.log(format!("service {} started", env!("CARGO_PKG_VERSION")));
    {
        let hub = Arc::clone(&hub);
        thread::spawn(move || {
            if let Err(e) = listen(&hub) {
                hub.log(format!("the PC app can't connect to the service: {e}"));
            }
        });
    }
    supervise(&hub);
    hub.log("service stopped".into());
}

/// Keeps the engine running with the current settings and network address.
fn supervise(hub: &Arc<Hub>) {
    let stopping = || STOP.load(Ordering::Relaxed);
    if !hub.configured.load(Ordering::Relaxed) {
        hub.log("waiting for the PC app's settings".into());
        while !hub.configured.load(Ordering::Relaxed) && !stopping() {
            thread::sleep(Duration::from_millis(100));
        }
    }
    let until = Instant::now() + NETWORK_WAIT;
    while lan_ip().is_none() && Instant::now() < until && !stopping() {
        thread::sleep(Duration::from_millis(500));
    }
    while !stopping() {
        hub.restart.store(false, Ordering::Relaxed);
        let address = lan_ip();
        let cfg = hub.config.lock().unwrap().to_config();
        *hub.snapshot.lock().unwrap() = Snapshot::default();
        let sink: Sink = {
            let hub = Arc::clone(hub);
            Arc::new(move |e| hub.event(e))
        };
        let engine = Engine::start_front(cfg, sink, Box::new(Sessions { hub: Arc::clone(hub), count: 0 }));
        *hub.engine.lock().unwrap() = Some(engine.sender());
        let mut next_check = Instant::now() + ADDRESS_CHECK;
        while !stopping() && !hub.restart.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(200));
            if Instant::now() >= next_check {
                next_check = Instant::now() + ADDRESS_CHECK;
                let now = lan_ip();
                if now.is_some() && now != address && hub.session.lock().unwrap().is_none() {
                    hub.log("this PC's network address changed; restarting".into());
                    break;
                }
            }
        }
        *hub.engine.lock().unwrap() = None;
        engine.stop();
    }
}

// ---- Shared state ----

/// What a newly connected app must be told.
#[derive(Default)]
struct Snapshot {
    listening: Option<Event>,
    reach: Option<Event>,
    connected: Option<Event>,
    /// The engine gave up; the next app that connects starts it again.
    stopped: bool,
}

/// A connected PC app.
struct Link {
    pipe: Pipe,
    caller: Caller,
    alive: AtomicBool,
}

struct Active {
    number: u32,
    device: String,
    up: SyncSender<Up>,
}

struct Hub {
    dir: PathBuf,
    config: Mutex<ServiceConfig>,
    /// The app has sent its settings at least once. Until then nobody may connect: the defaults
    /// could allow more than the user chose.
    configured: AtomicBool,
    access: Mutex<Access>,
    links: Mutex<Vec<Arc<Link>>>,
    engine: Mutex<Option<Sender<Command>>>,
    snapshot: Mutex<Snapshot>,
    session: Mutex<Option<Active>>,
    restart: AtomicBool,
    log_file: Mutex<Option<File>>,
}

impl Hub {
    fn open(dir: PathBuf) -> Result<Hub, String> {
        let access = Access::load(&dir).map_err(|e| e.to_string())?;
        let config: Option<ServiceConfig> = fs::read_to_string(dir.join(CONFIG_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok());
        let log_path = dir.join("service.log");
        let big = fs::metadata(&log_path).is_ok_and(|m| m.len() > 2 << 20);
        let log_file = OpenOptions::new().create(true).write(true).append(!big).truncate(big).open(log_path).ok();
        Ok(Hub {
            dir,
            configured: AtomicBool::new(config.is_some()),
            config: Mutex::new(config.unwrap_or_default()),
            access: Mutex::new(access),
            links: Mutex::new(Vec::new()),
            engine: Mutex::new(None),
            snapshot: Mutex::new(Snapshot::default()),
            session: Mutex::new(None),
            restart: AtomicBool::new(false),
            log_file: Mutex::new(log_file),
        })
    }

    fn log(&self, line: String) {
        if let Some(f) = self.log_file.lock().unwrap().as_mut() {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let _ = writeln!(f, "{t} {line}");
        }
    }

    /// The app of the user at the screen.
    fn current_app(&self) -> Option<Arc<Link>> {
        let session = win::console_session()?;
        let links = self.links.lock().unwrap();
        links.iter().rev().find(|l| l.caller.session == session && l.alive.load(Ordering::Relaxed)).cloned()
    }

    fn command(&self, c: Command) {
        if let Some(tx) = self.engine.lock().unwrap().as_ref() {
            let _ = tx.send(c);
        }
    }

    /// Called on the engine's threads for everything it reports.
    fn event(&self, e: Event) {
        {
            let mut s = self.snapshot.lock().unwrap();
            match &e {
                Event::Listening { .. } => s.listening = Some(e.clone()),
                Event::Reach { .. } => s.reach = Some(e.clone()),
                Event::Connected { .. } => s.connected = Some(e.clone()),
                Event::Disconnected { .. } => s.connected = None,
                Event::Stopped { error } => s.stopped = error.is_some(),
                _ => {}
            }
        }
        match &e {
            Event::Log(l) => self.log(l.clone()),
            Event::Connected { name, peer } => self.log(format!("{name} connected from {peer}")),
            Event::Disconnected { name, error } => self.log(format!("{name} disconnected {}", error.as_deref().unwrap_or(""))),
            Event::Stopped { error: Some(e) } => self.log(format!("stopped: {e}")),
            _ => {}
        }
        if let Some(app) = self.current_app() {
            if app.pipe.send(&ToApp::Event(e)).is_err() {
                app.alive.store(false, Ordering::Relaxed);
                app.pipe.close();
            }
        }
    }

    fn disconnect_device(&self, id: &str) {
        if self.session.lock().unwrap().as_ref().is_some_and(|s| s.device == id) {
            self.command(Command::Disconnect);
        }
    }

    // ---- Requests from the app ----

    fn answer(&self, r: Request, who: &Caller) -> Reply {
        self.try_answer(r, who).unwrap_or_else(Reply::Error)
    }

    fn try_answer(&self, r: Request, who: &Caller) -> Result<Reply, String> {
        let io = |e: std::io::Error| e.to_string();
        let mut access = self.access.lock().unwrap();
        let mut devices = PairedDevices::load(&self.dir).map_err(io)?;
        let may_touch = |access: &Access, id: &str| who.admin || access.owns_device(&who.user, id);
        match r {
            Request::ListDevices => {}
            Request::RemoveDevice { id } => {
                if !may_touch(&access, &id) {
                    return Err("this device belongs to another user of this PC".into());
                }
                devices.remove_id(&id).map_err(io)?;
                access.forget_device(&id);
                access.save().map_err(io)?;
                self.disconnect_device(&id);
            }
            Request::SetFull { id, on } => {
                if on && !who.admin {
                    return Err("allowing a device on the lock screen takes administrator rights".into());
                }
                if !may_touch(&access, &id) {
                    return Err("this device belongs to another user of this PC".into());
                }
                if !devices.list().iter().any(|(d, _)| *d == id) || !access.set_full(&id, on) {
                    return Err("this device isn't paired any more".into());
                }
                access.save().map_err(io)?;
                self.disconnect_device(&id); // it comes back with its new rights
            }
            Request::ListAccounts | Request::SetAccount { .. } | Request::RemoveAccount { .. } => {
                let mut accounts = Accounts::load(&self.dir).map_err(io)?;
                match r {
                    Request::SetAccount { user, kind, secret } => {
                        if accounts.find(&user).is_some() && access.account_owner(&user) != Some(&who.user) {
                            return Err("another user of this PC already has an account with this name".into());
                        }
                        accounts.set(&user, kind, &secret)?;
                        access.set_account(&user, &who.user);
                        access.save().map_err(io)?;
                    }
                    Request::RemoveAccount { user } => {
                        if access.account_owner(&user) != Some(&who.user) && !who.admin {
                            return Err("this account belongs to another user of this PC".into());
                        }
                        accounts.remove(&user)?;
                        access.forget_account(&user);
                        access.save().map_err(io)?;
                    }
                    _ => {}
                }
                return Ok(Reply::Accounts(accounts.list().into_iter().filter(|a| access.account_owner(&a.user) == Some(&who.user)).collect()));
            }
        }
        let list = devices.list().iter().filter(|(id, _)| may_touch(&access, id));
        Ok(Reply::Devices(list.map(|(id, name)| DeviceInfo { id: id.clone(), name: name.clone(), full: access.is_full(id) }).collect()))
    }

    /// Takes over the app's settings; returns whether the engine must restart for them.
    fn set_config(&self, new: ServiceConfig) -> bool {
        let mut cur = self.config.lock().unwrap();
        if *cur == new && self.configured.load(Ordering::Relaxed) {
            return false;
        }
        if let Ok(t) = serde_json::to_string_pretty(&new) {
            let _ = fs::write(self.dir.join(CONFIG_FILE), t);
        }
        *cur = new;
        self.configured.store(true, Ordering::Relaxed);
        true
    }
}

// ---- Connections from the app ----

fn listen(hub: &Arc<Hub>) -> std::io::Result<()> {
    // The name can stay taken for a moment after a restart, until the last old client lets go.
    let mut listener = loop {
        match Listener::new(pipe::APP_PIPE, pipe::APP_SDDL, MAX_CLIENTS) {
            Ok(l) => break l,
            Err(e) if STOP.load(Ordering::Relaxed) => return Err(e),
            Err(e) => {
                hub.log(format!("the PC app can't connect to the service yet: {e}"));
                thread::sleep(Duration::from_secs(2));
            }
        }
    };
    while !STOP.load(Ordering::Relaxed) {
        match listener.accept(Duration::from_millis(500)) {
            Ok(Some(pipe)) => {
                let hub = Arc::clone(hub);
                thread::spawn(move || {
                    if let Err(e) = client(&hub, pipe) {
                        hub.log(format!("app connection: {e}"));
                    }
                });
            }
            Ok(None) => {}
            Err(_) => thread::sleep(Duration::from_millis(500)), // all connections in use
        }
    }
    Ok(())
}

fn client(hub: &Arc<Hub>, pipe: Pipe) -> std::io::Result<()> {
    let first = pipe.read(Some(FIRST_MESSAGE))?.parse::<ToService>()?;
    let caller = win::caller(&pipe)?;
    let config = match first {
        ToService::Ask(request) => {
            pipe.send(&hub.answer(request, &caller))?;
            pipe.flush();
            return Ok(());
        }
        ToService::Hello { version, config } if version == IPC_VERSION => config,
        ToService::Hello { .. } => {
            pipe.send(&ToApp::WrongVersion)?;
            pipe.flush();
            return Ok(());
        }
        _ => return Ok(()),
    };
    // Only the user at the screen decides how this PC can be reached.
    if win::console_session() == Some(caller.session) {
        let changed = hub.set_config(config);
        if changed || hub.snapshot.lock().unwrap().stopped {
            hub.restart.store(true, Ordering::Relaxed);
        }
    }
    let link = Arc::new(Link { pipe, caller, alive: AtomicBool::new(true) });
    {
        let s = hub.snapshot.lock().unwrap();
        for e in [&s.listening, &s.reach, &s.connected].into_iter().flatten() {
            link.pipe.send(&ToApp::Event(e.clone()))?;
        }
    }
    hub.links.lock().unwrap().push(Arc::clone(&link));
    let result = serve_app(hub, &link);
    link.alive.store(false, Ordering::Relaxed);
    hub.links.lock().unwrap().retain(|l| !Arc::ptr_eq(l, &link));
    result
}

fn serve_app(hub: &Arc<Hub>, link: &Arc<Link>) -> std::io::Result<()> {
    let is_current = || hub.current_app().is_some_and(|c| Arc::ptr_eq(&c, link));
    let session_up = |number: u32| {
        let s = hub.session.lock().unwrap();
        s.as_ref().filter(|s| s.number == number).map(|s| s.up.clone())
    };
    loop {
        let frame = match link.pipe.read(None) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()), // the app closed
            Err(e) => return Err(e),
        };
        if let Frame::Data(d) = frame {
            if let Some((number, message)) = split_data(d) {
                if let Some(up) = session_up(number).filter(|_| is_current()) {
                    let _ = up.send(Up::Message(Side::App, message));
                }
            }
            continue;
        }
        match frame.parse::<ToService>()? {
            // Not the others: the app doesn't get to stop the service's engine.
            ToService::Command(
                c @ (Command::OpenPairing | Command::ClosePairing | Command::Disconnect | Command::AnswerRequest { .. }),
            ) if is_current() => hub.command(c),
            ToService::SessionEnded { session, error } => {
                if let Some(up) = session_up(session).filter(|_| is_current()) {
                    let _ = up.send(Up::AppEnded(error));
                }
            }
            _ => {}
        }
    }
}

// ---- Sessions ----

struct Sessions {
    hub: Arc<Hub>,
    count: u32,
}

impl Front for Sessions {
    fn admits(&mut self, device: &Device) -> bool {
        let user = self.hub.current_app().map(|l| l.caller.user.clone());
        let known = self.hub.access.lock().unwrap().device(&device.id).is_some();
        let mut access = self.hub.access.lock().unwrap();
        let ok = access.admits(device, user.as_deref());
        if let Err(e) = access.save() {
            self.hub.log(format!("could not save access.json: {e}"));
        }
        if !ok && !known {
            // It just logged in or paired, but belongs to nobody. Forget it, or it would count as
            // the next user's device when it comes back.
            let forgotten = PairedDevices::load(&self.hub.dir).and_then(|mut d| d.remove_id(&device.id));
            if let Err(e) = forgotten {
                self.hub.log(format!("could not forget a refused device: {e}"));
            }
        }
        ok
    }

    fn serve(
        &mut self,
        ch: &mut dyn Channel,
        device: &Device,
        _name: &str,
        remote: bool,
        host: &mut dyn SessionHost,
        cmds: &Receiver<Command>,
    ) -> Result<SessionEnd, String> {
        self.count = self.count.wrapping_add(1);
        // Few: video that can't be sent yet must wait at the encoder, not here.
        let (up, received) = sync_channel(4);
        *self.hub.session.lock().unwrap() = Some(Active { number: self.count, device: device.id.clone(), up: up.clone() });
        // Read after the line above: a change of the device's rights either shows here already or
        // finds the session there and ends it.
        let rights = self.hub.access.lock().unwrap().device(&device.id).map(|e| e.full);
        let Some(full) = rights else {
            *self.hub.session.lock().unwrap() = None;
            return Err("this device was just removed".into());
        };
        let config = self.hub.config.lock().unwrap().clone();
        let no_input = config.no_input;
        let mut ends = Desk {
            hub: Arc::clone(&self.hub),
            device: device.id.clone(),
            number: self.count,
            remote,
            full,
            app: None,
            gone: false,
            up,
            config,
            workers: [None, None],
            video: [false, false],
            retry_at: Instant::now(),
            started: Instant::now(),
        };
        let end = Relay::new(&mut ends, full, no_input).run(ch, &received, host, cmds);
        *self.hub.session.lock().unwrap() = None;
        drop(received); // before the workers, whose readers may be waiting to pass something on
        drop(ends);
        // Forget devices that were let in just this once.
        if let Ok(d) = PairedDevices::load(&self.hub.dir) {
            let mut access = self.hub.access.lock().unwrap();
            access.keep_only(d.list());
            let _ = access.save();
        }
        end
    }
}

/// The processes a session can be handed to.
struct Desk {
    hub: Arc<Hub>,
    device: String,
    number: u32,
    remote: bool,
    full: bool,
    app: Option<Arc<Link>>,
    gone: bool,
    up: SyncSender<Up>,
    config: ServiceConfig,
    /// For the protected and the normal desktop; see `index`.
    workers: [Option<Worker>; 2],
    /// The last video order, for a worker that has to be started again.
    video: [bool; 2],
    retry_at: Instant,
    started: Instant,
}

fn index(side: Side) -> usize {
    (side == Side::Normal) as usize
}

impl Desk {
    /// The app of the user at the screen, if this device may use it.
    fn usable_app(&self) -> Option<Arc<Link>> {
        self.hub.current_app().filter(|l| self.full || self.hub.access.lock().unwrap().owns_device(&l.caller.user, &self.device))
    }

    fn worker(&mut self, side: Side) -> Option<&Worker> {
        let i = index(side);
        let session = win::console_session()?;
        if self.workers[i].as_ref().is_some_and(|w| w.session != session || !win::is_running(&w.process)) {
            self.workers[i] = None; // signed out, switched user, or it failed
        }
        if self.workers[i].is_none() && self.full && Instant::now() >= self.retry_at {
            match Worker::launch(session, side, self.up.clone(), &self.hub) {
                Ok(w) => {
                    if self.video[i] {
                        let _ = w.pipe.send(&ToWorker::Video { on: true, config: self.config.clone() });
                    }
                    self.workers[i] = Some(w);
                }
                Err(e) => {
                    self.hub.log(format!("could not start on the {side:?} desktop: {e}"));
                    self.retry_at = Instant::now() + Duration::from_secs(1);
                }
            }
        }
        self.workers[i].as_ref()
    }
}

impl Ends for Desk {
    fn app_ready(&mut self) -> bool {
        self.usable_app().is_some()
    }

    fn app_gone(&mut self) -> bool {
        if let Some(app) = &self.app {
            if !self.hub.current_app().is_some_and(|c| Arc::ptr_eq(&c, app)) {
                self.app_stop();
                self.gone = true;
            }
        }
        std::mem::take(&mut self.gone)
    }

    fn desktop(&mut self) -> Option<String> {
        let name = self.worker(Side::Secure).and_then(|w| w.desktop.lock().unwrap().clone()).filter(|n| !n.is_empty());
        if name.is_none() && self.workers[0].is_none() && self.started.elapsed() > Duration::from_secs(5) {
            // The worker can't run at all: at least keep the normal desktop going.
            return Some(desktop::NORMAL.into());
        }
        name
    }

    fn app_start(&mut self) {
        // Asked again: another user can have come to the screen since `app_ready`.
        self.app = self.usable_app();
        match &self.app {
            Some(a) => {
                let _ = a.pipe.send(&ToApp::SessionStart { session: self.number, remote: self.remote, full: self.full });
            }
            None => self.gone = true,
        }
    }

    fn app_stop(&mut self) {
        if let Some(a) = self.app.take() {
            let _ = a.pipe.send(&ToApp::SessionStop { session: self.number });
        }
    }

    fn app_send(&mut self, message: &[u8]) {
        if let Some(a) = &self.app {
            let _ = a.pipe.send_data(self.number, message);
        }
    }

    fn worker_video(&mut self, side: Side, on: bool) {
        self.video[index(side)] = on;
        let config = self.config.clone();
        if !on && self.workers[index(side)].is_none() {
            return;
        }
        if let Some(w) = self.worker(side) {
            let _ = w.pipe.send(&ToWorker::Video { on, config });
        }
    }

    fn worker_display(&mut self, i: u8) {
        self.config.display = i as u32;
        for side in [Side::Secure, Side::Normal] {
            if self.video[index(side)] {
                self.worker_video(side, true);
            }
        }
    }

    fn worker_send(&mut self, side: Side, message: &[u8]) {
        if let Some(w) = self.worker(side) {
            let _ = w.pipe.send_data(0, message);
        }
    }

    fn worker_release(&mut self, side: Side) {
        if let Some(w) = &self.workers[index(side)] {
            let _ = w.pipe.send(&ToWorker::Release);
        }
    }

    fn ctrl_alt_del(&mut self) {
        if let Err(e) = win::send_sas() {
            self.hub.log(format!("Ctrl+Alt+Del: {e}"));
        }
    }
}

struct Worker {
    process: Handle,
    pipe: Arc<Pipe>,
    session: u32,
    /// The desktop it last saw on the screen.
    desktop: Arc<Mutex<Option<String>>>,
}

impl Worker {
    fn launch(session: u32, side: Side, up: SyncSender<Up>, hub: &Arc<Hub>) -> std::io::Result<Worker> {
        let secret: String = crate::identity::hex(&random_bytes::<16>());
        let name = format!(r"\\.\pipe\RemotePlayWorker-{secret}");
        let mut listener = Listener::new(&name, pipe::WORKER_SDDL, 1)?;
        let (desk, kind) = if side == Side::Normal { (r"winsta0\Default", "normal") } else { (r"winsta0\Winlogon", "protected") };
        let process = win::launch_in_session(session, desk, &format!("--worker {name} {kind}"))?;
        let Some(pipe) = listener.accept(Duration::from_secs(5))? else {
            win::end_process(&process, 0);
            return Err(std::io::Error::other("the worker didn't answer"));
        };
        let pipe = Arc::new(pipe);
        let desktop = Arc::new(Mutex::new(None));
        let (reader, shown) = (Arc::clone(&pipe), Arc::clone(&desktop));
        let log: Log = {
            let hub = Arc::clone(hub);
            Arc::new(move |l| hub.log(l))
        };
        thread::spawn(move || {
            while let Ok(frame) = reader.read(None) {
                match frame {
                    Frame::Data(d) => {
                        let Some((_, m)) = split_data(d) else { break };
                        if up.send(Up::Message(side, m)).is_err() {
                            break;
                        }
                    }
                    f => match f.parse() {
                        Ok(FromWorker::Desktop(d)) => {
                            log(format!("{side:?} worker: the screen shows desktop '{d}'"));
                            *shown.lock().unwrap() = Some(d);
                        }
                        Ok(FromWorker::Log(l)) => log(l),
                        Err(_) => break,
                    },
                }
            }
        });
        Ok(Worker { process, pipe, session, desktop })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.pipe.close(); // the worker stops when its pipe ends
        win::end_process(&self.process, 1000);
    }
}

