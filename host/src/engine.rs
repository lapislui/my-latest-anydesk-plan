//! The host engine: listens for paired phones, and for each session streams video and sound
//! and applies the phone's input and clipboard. Runs on its own thread; the console host and
//! the PC app both drive it with `Command`s and watch it through `Event`s.

use std::io;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustls::ServerConfig;
use serde::{Deserialize, Serialize};

use crate::accounts::{Accounts, Lockout};
use crate::adapt::Adapter;
use crate::discovery::{self, Responder, SharedVpns};
use crate::srp;
use crate::reach::{self, Guard, RouterPort, RouterState};
use crate::vpn::{self, Via, Vpn};
use crate::audio::{self, AudioCapture};
use crate::clipboard::ClipboardSync;
use crate::config::{Chip, Config, Routes};
use crate::encoder::{self, Encoder, Way};
use crate::displays;
use crate::files::{Inbox, OutPiece, Outbox};
use crate::flv::EncodedFrame;
use crate::gamepad::{self, Gamepads, PadStatus};
use crate::identity::{self, HostIdentity, PairedDevices};
use crate::input::{self, Injector};
use crate::library;
use crate::media::{MediaUpdate, MediaWatch};
use crate::pairing::{self, PairingWindow};
use crate::pointer::{self, PointerWatch};
use crate::protocol::{self, InMsg};
use crate::tls::{self, Channel, TlsChannel};
use crate::typing::{self, TypingWatch};
use crate::wake::{self, Awake};
use crate::{desktop, firewall, Log};

/// How long to wait for ffmpeg's first frame before trying the next way to get video.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(6);
/// If no frame arrives for this long mid-stream, the encoder is treated as dead.
const STALL_TIMEOUT: Duration = Duration::from_secs(3);
/// A connecting device must finish TLS and say who it is within this time.
const HELLO_TIMEOUT: Duration = Duration::from_secs(6);
/// Phones connecting from outside the home network start at this quality (Mbit/s).
const REMOTE_START_MBPS: u32 = 8;
/// If the phone stops reading for this long, drop it. Quality drops long before this.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
/// Pause after a rejected device, which slows down anyone guessing.
const REJECT_DELAY: Duration = Duration::from_secs(1);
/// How long a phone app may take to say its version before it counts as an old one.
const VERSION_PATIENCE: Duration = Duration::from_secs(15);
/// How often the idle listener checks for commands.
const IDLE_TICK: Duration = Duration::from_millis(50);
/// How often the idle host looks for VPNs that were started or stopped.
const VPN_CHECK: Duration = Duration::from_secs(10);
/// How long the stream loop waits for a video frame before servicing sound, input and commands.
const STREAM_TICK: Duration = Duration::from_millis(2);
/// The same while video is paused; sound comes in 10 ms pieces.
const PAUSED_TICK: Duration = Duration::from_millis(5);

/// A VPN this PC is on, and where other devices on that VPN reach it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VpnAddress {
    pub name: String,
    /// IP:port.
    pub address: String,
    /// A phone can join this VPN; the others only have PC apps.
    pub phone: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Event {
    /// Ready for phones at `address` (LAN IP:port).
    Listening { address: String, fingerprint: String, id: String, code: String },
    /// Someone asks to connect by ID; answer with `Command::AnswerRequest` within 30 s.
    AccessRequest { id: u32, name: String, peer: String, code: String },
    /// The request was answered, timed out or the device gave up.
    AccessRequestClosed { id: u32 },
    /// How the PC can be reached from outside the home Wi-Fi changed.
    Reach { vpns: Vec<VpnAddress>, internet: Option<String>, router: String },
    /// A phone can pair by scanning `link` as a QR code, until `expires_in` runs out.
    PairingOpen { link: String, expires_in: Duration },
    PairingClosed,
    Paired { name: String },
    Connected { name: String, peer: String },
    Disconnected { name: String, error: Option<String> },
    /// Sent every 5 s while streaming. `video` says what makes the picture, like "Intel H.264".
    Stats { fps: f64, mbps: f64, video: String },
    /// Whether virtual game controllers work: "ready", "missing" (ViGEmBus driver) or "off".
    Gamepad { status: String },
    /// The version of the phone app that is connected; 0 = one from before it said so.
    PhoneApp { version: u16 },
    /// A file from the phone was saved at `path`.
    FileReceived { path: String },
    Log(String),
    /// The engine thread has ended.
    Stopped { error: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    OpenPairing,
    ClosePairing,
    /// End the current phone session (the listener keeps running).
    Disconnect,
    /// Send this file to the connected phone.
    SendFile(PathBuf),
    /// Answer to `Event::AccessRequest`. `remember` lets the device back in later without asking.
    AnswerRequest { id: u32, accept: bool, remember: bool },
    /// End everything; the engine thread exits.
    Stop,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

pub struct Engine {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

/// A device that proved who it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    /// See `identity::token_id`.
    pub id: String,
    /// The account it just logged in with, if it did.
    pub account: Option<String>,
}

/// Takes over the sessions when the engine runs inside the Windows service: the engine still
/// listens and checks who connects, but the desktop belongs to other processes.
pub trait Front: Send {
    /// Whether this device may connect right now.
    fn admits(&mut self, device: &Device) -> bool;
    /// Runs one session until it ends.
    fn serve(&mut self, ch: &mut dyn Channel, device: &Device, name: &str, remote: bool, host: &mut dyn SessionHost, cmds: &Receiver<Command>) -> Result<SessionEnd, String>;
}

/// What a running session needs from the program around it.
pub trait SessionHost {
    fn sink(&self) -> Sink;
    /// How video worked last time, so later sessions skip what fails on this PC (on
    /// hybrid-graphics laptops the direct path always fails). Never the processor: the next
    /// session gives the graphics chip another chance.
    fn known_way(&mut self) -> &mut Option<Way>;
    fn pad(&self) -> PadStatus;
    /// Handles a command that does not end the session. Returns it back if it does.
    fn command(&mut self, cmd: Command) -> Option<Command>;
    /// Called on every turn of the session's loop.
    fn tick(&mut self);
    /// The lock screen and admin prompts are shown to this device by the Windows service.
    fn secure_covered(&self) -> bool {
        false
    }
}

impl Engine {
    pub fn start(cfg: Config, sink: impl Fn(Event) + Send + Sync + 'static) -> Engine {
        Engine::spawn(Arc::new(sink), move |sink, cmds| run(&cfg, sink, cmds, None))
    }

    /// The PC app's engine: like `start`, or connected to the Windows service if that is on.
    pub fn start_app(cfg: Config, sink: impl Fn(Event) + Send + Sync + 'static) -> Engine {
        #[cfg(windows)]
        if crate::service::setup::is_registered() {
            return Engine::spawn(Arc::new(sink), move |sink, cmds| crate::service::client::run(&cfg, sink, cmds));
        }
        #[cfg(windows)]
        if let Err(e) = crate::service::setup::recover() {
            sink(Event::Log(format!("the paired devices could not be taken back from the Remote Play service yet: {e}")));
        }
        Engine::start(cfg, sink)
    }

    /// The engine inside the Windows service: `front` runs the sessions.
    pub fn start_front(cfg: Config, sink: Sink, mut front: Box<dyn Front>) -> Engine {
        Engine::spawn(sink, move |sink, cmds| run(&cfg, sink, cmds, Some(&mut *front)))
    }

    pub(crate) fn spawn(sink: Sink, body: impl FnOnce(&Sink, &Receiver<Command>) -> Result<(), String> + Send + 'static) -> Engine {
        let (tx, rx) = channel();
        let thread = thread::Builder::new()
            .name("engine".into())
            .spawn(move || {
                let result = body(&sink, &rx);
                sink(Event::Stopped { error: result.err() });
            })
            .expect("spawn engine thread");
        Engine { tx, thread: Some(thread) }
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }

    pub(crate) fn sender(&self) -> Sender<Command> {
        self.tx.clone()
    }

    /// The engine thread has ended (it reported `Event::Stopped`).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Asks the engine to stop and waits for it.
    pub fn stop(mut self) {
        self.shutdown();
    }

    /// Waits for the engine thread to end on its own (console host).
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    fn shutdown(&mut self) {
        let _ = self.tx.send(Command::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Listener-side state shared by the idle loop and the stream loop.
struct State<'a> {
    sink: &'a Sink,
    log: Log,
    address: String,
    fingerprint: String,
    window: Option<PairingWindow>,
    known_way: Option<Way>,
    port: u16,
    routes: Routes,
    router: Option<RouterPort>,
    /// Every connected VPN (none when VPN connections are off), Tailscale first.
    vpn_addresses: Vec<VpnAddress>,
    /// The VPNs other than Tailscale; shared with the find-by-ID responder.
    vpns: SharedVpns,
    /// VPNs that already had their chance at a firewall prompt since the start.
    vpns_asked: Vec<Vpn>,
    guard: Guard,
    pad: PadStatus,
    lockout: Lockout,
    requests: u32,
    /// A Stop arrived while waiting for an Accept click.
    stop_requested: bool,
}

impl State<'_> {
    /// Re-checks the VPNs (one may have been started or stopped) and reports changes.
    fn refresh_reach(&mut self) {
        let (addresses, vpns) = find_vpns(self.routes, self.port);
        *self.vpns.lock().unwrap() = vpns;
        if addresses != self.vpn_addresses {
            for v in addresses.iter().filter(|v| !self.vpn_addresses.contains(v)) {
                let who = if v.phone { "devices" } else { "PCs" };
                (self.log)(format!("{} found: {who} on your {} network can connect at {}", v.name, v.name, v.address));
            }
            self.vpn_addresses = addresses;
            self.report_reach();
        }
    }

    /// Lets a VPN that was started after Remote Play through the firewall. Asks once per VPN.
    fn check_vpns(&mut self, cfg: &Config) {
        self.refresh_reach();
        let vpns = self.vpns.lock().unwrap().clone();
        let new: Vec<Vpn> = vpns.iter().filter(|v| !self.vpns_asked.contains(v)).cloned().collect();
        if !new.is_empty() {
            self.vpns_asked.extend(new);
            if !cfg.no_firewall {
                firewall::ensure(cfg.port, cfg.routes, &vpns, &*self.log);
            }
        }
    }

    /// The VPN address to give phones, if there is one.
    fn phone_vpn(&self) -> Option<String> {
        self.vpn_addresses.iter().find(|v| v.phone).map(|v| v.address.clone())
    }

    fn internet(&self) -> Option<String> {
        self.router.as_ref().and_then(|r| r.state().public_address().map(str::to_string))
    }

    fn report_reach(&self) {
        let router = self.router.as_ref().map(|r| r.state()).unwrap_or(RouterState::Off).describe();
        (self.sink)(Event::Reach { vpns: self.vpn_addresses.clone(), internet: self.internet(), router });
    }

    /// Re-checks the controller driver (the user may have just installed it).
    fn check_gamepad(&mut self, cfg: &Config) {
        let now = if cfg.no_gamepad { PadStatus::Off } else { gamepad::probe() };
        if now != self.pad {
            self.pad = now;
            if now == PadStatus::Missing {
                (self.log)(format!("game controllers: ViGEmBus driver not found; install it from {} to use the phone as a gamepad", gamepad::DRIVER_URL));
            }
        }
        (self.sink)(Event::Gamepad { status: now.name().into() });
    }

    fn open_pairing(&mut self) {
        self.refresh_reach();
        match PairingWindow::open() {
            Ok(w) => {
                let internet = self.internet();
                // Pairing normally happens at home, so the QR's main address is always the home
                // network one (allowed while the QR shows, whatever the connection mode). The
                // VPN and internet addresses ride along for the phone to use later.
                let lan = (!self.address.starts_with("0.0.0.0")).then(|| self.address.clone());
                let vpn = self.phone_vpn();
                let Some(main) = lan.or_else(|| vpn.clone()).or_else(|| internet.clone()) else {
                    (self.log)("can't pair: this PC's network address wasn't found (is it connected to Wi-Fi or a cable?)".into());
                    return;
                };
                if self.routes.vpn && !self.routes.lan && vpn.is_none() {
                    (self.log)("pairing: neither Tailscale nor ZeroTier is running on this PC, so the code has no VPN address. Start one, then show the code again".into());
                }
                if self.routes.internet && !self.routes.lan && internet.is_none() {
                    (self.log)("pairing: the router port isn't open, so the code has no internet address yet".into());
                }
                let vpn = vpn.filter(|v| *v != main);
                let link = w.link(&main, &self.fingerprint, &host_name(), vpn.as_deref(), internet.as_deref());
                self.window = Some(w);
                (self.sink)(Event::PairingOpen { link, expires_in: pairing::WINDOW });
            }
            Err(e) => (self.log)(format!("could not open pairing: {e}")),
        }
    }

    fn close_pairing(&mut self) {
        if self.window.take().is_some() {
            (self.sink)(Event::PairingClosed);
        }
    }

    fn tick(&mut self) {
        if self.window.as_ref().is_some_and(|w| !w.is_open()) {
            self.close_pairing();
        }
    }

    /// Handles a command that does not end a session. Returns it back if it does.
    fn command(&mut self, cmd: Command) -> Option<Command> {
        match cmd {
            Command::OpenPairing => self.open_pairing(),
            Command::ClosePairing => self.close_pairing(),
            Command::AnswerRequest { .. } => {} // the request already ended
            Command::SendFile(p) => {
                (self.log)(format!("can't send {}: no phone is connected", p.display()));
            }
            other => return Some(other),
        }
        None
    }
}

impl SessionHost for State<'_> {
    fn sink(&self) -> Sink {
        Arc::clone(self.sink)
    }
    fn known_way(&mut self) -> &mut Option<Way> {
        &mut self.known_way
    }
    fn pad(&self) -> PadStatus {
        self.pad
    }
    fn command(&mut self, cmd: Command) -> Option<Command> {
        State::command(self, cmd)
    }
    fn tick(&mut self) {
        State::tick(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    PhoneLeft,
    Disconnect,
    Stop,
}

fn run(cfg: &Config, sink: &Sink, cmds: &Receiver<Command>, mut front: Option<&mut dyn Front>) -> Result<(), String> {
    let log: Log = {
        let s = Arc::clone(sink);
        Arc::new(move |m| s(Event::Log(m)))
    };
    let dir = identity::data_dir();
    let id = HostIdentity::load_or_create(&dir).map_err(|e| format!("host identity in {}: {e}", dir.display()))?;
    let tls_cfg = tls::server_config(&id)?;
    let (_, vpns) = find_vpns(cfg.routes, cfg.port);
    if !cfg.no_firewall {
        firewall::ensure(cfg.port, cfg.routes, &vpns, &*log);
    }

    let listener = TcpListener::bind(("0.0.0.0", cfg.port))
        .map_err(|e| format!("cannot listen on port {} (is Remote Play already running?): {e}", cfg.port))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let local_ip = lan_ip();
    let address = match local_ip {
        Some(ip) => format!("{ip}:{}", cfg.port),
        None => {
            log("could not detect this PC's home-network address; run 'ipconfig' to find it".into());
            format!("0.0.0.0:{}", cfg.port)
        }
    };
    let router = match (cfg.routes.internet, local_ip) {
        (true, Some(std::net::IpAddr::V4(v4))) => {
            let s = Arc::clone(sink);
            let (port, routes) = (cfg.port, cfg.routes);
            Some(RouterPort::start(v4, cfg.port, Arc::clone(&log), move |state| {
                let internet = state.public_address().map(str::to_string);
                s(Event::Reach { vpns: find_vpns(routes, port).0, internet, router: state.describe() })
            }))
        }
        _ => None,
    };
    let mut st = State {
        sink,
        log: Arc::clone(&log),
        address,
        fingerprint: id.fingerprint(),
        window: None,
        known_way: None,
        port: cfg.port,
        routes: cfg.routes,
        router,
        vpn_addresses: Vec::new(),
        vpns_asked: vpns.clone(),
        vpns: Arc::new(Mutex::new(vpns)),
        guard: Guard::new(),
        pad: PadStatus::Off,
        lockout: Lockout::default(),
        requests: 0,
        stop_requested: false,
    };
    let pc_id = discovery::pc_id(&st.fingerprint);
    sink(Event::Listening {
        address: st.address.clone(),
        fingerprint: st.fingerprint.clone(),
        id: pc_id.clone(),
        code: discovery::check_code(&st.fingerprint),
    });
    log(format!("this PC's ID is {}", discovery::pretty_id(&pc_id)));
    // Answers "where is PC <ID>?" on the home network and the VPNs. Dropped when run() ends.
    let _finder = Responder::start(cfg.port, pc_id, host_name(), st.fingerprint.clone(), Arc::clone(&st.vpns), Arc::clone(&log));
    log(format!("phones may connect via: {}", cfg.routes));
    st.refresh_reach();
    if cfg.routes.vpn && st.vpn_addresses.is_empty() {
        log("no VPN is running on this PC; install Tailscale or ZeroTier to connect from anywhere without opening router ports".into());
    }
    st.report_reach();
    log(format!(
        "settings: {} Mbit/s, {} fps, display {}, video chip {}, capture path {}, sound {}, control {}, clipboard {}",
        cfg.bitrate_mbps,
        cfg.fps,
        cfg.display,
        cfg.encoder.map_or("auto".into(), |c| c.to_string()),
        cfg.path,
        on_off(!cfg.no_audio),
        on_off(!cfg.no_input),
        on_off(!cfg.no_clipboard)
    ));

    if front.is_none() {
        st.check_gamepad(cfg);
    }
    let paired = PairedDevices::load(&dir).map_err(|e| format!("paired phones list: {e}"))?;
    // The service starts before anyone signs in, when nobody could scan the code.
    if cfg.pair || (paired.is_empty() && front.is_none()) {
        st.open_pairing();
    }

    let mut next_vpn_check = Instant::now() + VPN_CHECK;
    loop {
        match cmds.recv_timeout(IDLE_TICK) {
            Ok(cmd) => {
                if let Some(Command::Stop) = st.command(cmd) {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        st.tick();
        if Instant::now() >= next_vpn_check {
            st.check_vpns(cfg);
            next_vpn_check = Instant::now() + VPN_CHECK;
        }

        let stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => {
                log(format!("failed to accept a connection: {e}"));
                continue;
            }
        };
        let peer_addr = stream.peer_addr().ok();
        let peer = peer_addr.map(|a| a.to_string()).unwrap_or_else(|| "?".into());
        let mut via = Via::ThisPc;
        if let Some(a) = peer_addr {
            if st.guard.blocked(a.ip(), Instant::now()) {
                drop(stream); // too many failed attempts from this internet address
                continue;
            }
            // Look with every VPN in mind, also when VPN connections are off, to refuse them as such.
            via = Via::of(a.ip(), stream.local_addr().ok().map(|l| l.ip()), &vpn::detect());
            let pairing_at_home = st.window.as_ref().is_some_and(|w| w.is_open()) && via == Via::Home;
            if !route_allowed(via, cfg.routes) && !pairing_at_home {
                log(format!("refused connection from {peer}: {} connections are turned off in settings", via.describe()));
                drop(stream);
                continue;
            }
        }
        // Re-read every time: the PC app may have removed a phone.
        let mut devices = PairedDevices::load(&dir).map_err(|e| format!("paired phones list: {e}"))?;
        let admitted = admit(stream, &tls_cfg, &mut devices, &mut st, cfg, cmds, &peer, &mut front);
        if st.stop_requested {
            return Ok(());
        }
        match admitted {
            Ok((mut ch, name, device)) => {
                st.refresh_reach();
                let internet = st.internet();
                let phone_vpns: Vec<_> = st.vpn_addresses.iter().filter(|v| v.phone).map(|v| (v.address.clone(), v.name.as_str())).collect();
                let info = protocol::host_info(&st.address, &phone_vpns, internet.as_deref(), &cfg.routes.code(), &discovery::pc_id(&st.fingerprint));
                if ch.send(&protocol::encode_message(protocol::TYPE_HOST_INFO, 0, &info)).is_err() {
                    continue;
                }
                let how = match via {
                    Via::ThisPc | Via::Home => String::new(),
                    Via::Internet => " over the internet".into(),
                    _ => format!(" over {}", via.describe()),
                };
                if front.is_none() {
                    st.check_gamepad(cfg);
                }
                sink(Event::Connected { name: name.clone(), peer: format!("{peer}{how}") });
                let end = match front.as_mut() {
                    Some(f) => f.serve(&mut ch, &device, &name, via.is_remote(), &mut st, cmds),
                    None => serve(&mut ch, cfg, &mut st, cmds, via.is_remote()),
                };
                let error = end.as_ref().err().cloned();
                sink(Event::Disconnected { name, error });
                if let Ok(SessionEnd::Stop) = end {
                    return Ok(());
                }
            }
            Err(e) => {
                if let Some(a) = peer_addr {
                    st.guard.failed(a.ip(), Instant::now());
                }
                log(format!("rejected connection from {peer}: {e}"))
            }
        }
    }
}

/// TLS handshake + hello. Returns the channel, the phone's name and who it is if it may stream.
#[allow(clippy::too_many_arguments)]
fn admit(
    stream: TcpStream,
    tls_cfg: &Arc<ServerConfig>,
    devices: &mut PairedDevices,
    st: &mut State,
    cfg: &Config,
    cmds: &Receiver<Command>,
    peer: &str,
    front: &mut Option<&mut dyn Front>,
) -> Result<(TlsChannel, String, Device), String> {
    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT)).map_err(|e| e.to_string())?;
    let mut ch = TlsChannel::accept(stream, Arc::clone(tls_cfg)).map_err(|e| format!("TLS handshake failed: {e}"))?;

    let (mut status, name, mut extra, device) = read_hello(&mut ch, devices, st, cfg, cmds, peer)?;
    let mut refused = false;
    if let Some(f) = front {
        if status == protocol::STATUS_OK && !f.admits(&device) {
            (status, refused) = (protocol::STATUS_OFF, true);
            extra.clear();
        }
    }
    let mut reply = protocol::reply(status);
    reply.extend_from_slice(&extra);
    ch.send(&reply).map_err(|e| format!("reply failed: {e}"))?;
    if status != protocol::STATUS_OK {
        ch.close();
        thread::sleep(REJECT_DELAY);
        let why = match status {
            _ if refused => "this device can't use the PC right now: nobody it belongs to is signed in, and it isn't allowed on the lock screen",
            protocol::STATUS_UNKNOWN_DEVICE => "not a paired phone (open pairing to add it)",
            protocol::STATUS_NOT_PAIRING => "tried to pair, but pairing is closed",
            protocol::STATUS_BAD_CODE => "wrong pairing code, PIN or password",
            protocol::STATUS_DECLINED => "request declined on this PC",
            protocol::STATUS_NO_ANSWER => "nobody accepted the request within 30 s",
            protocol::STATUS_LOCKED => "account locked for 15 minutes after too many wrong PINs or passwords",
            protocol::STATUS_OFF => "that way of connecting is turned off in settings",
            _ => "malformed request (is the phone app up to date?)",
        };
        return Err(why.into());
    }
    ch.socket().set_read_timeout(None).map_err(|e| e.to_string())?;
    Ok((ch, name, device))
}

/// How long the PC waits for someone to click Accept.
const REQUEST_WAIT: Duration = Duration::from_secs(30);

type Hello = (u8, String, Vec<u8>, Device);

fn read_name(ch: &mut TlsChannel) -> Result<Option<String>, String> {
    let mut len = [0u8; 1];
    ch.read_exact(&mut len).map_err(|e| format!("hello: {e}"))?;
    if len[0] as usize > protocol::MAX_NAME_LEN {
        return Ok(None);
    }
    let mut name = vec![0u8; len[0] as usize];
    ch.read_exact(&mut name).map_err(|e| format!("hello: {e}"))?;
    Ok(Some(String::from_utf8_lossy(&name).to_string()))
}

fn fail(status: u8) -> Result<Hello, String> {
    Ok((status, String::new(), Vec::new(), Device::default()))
}

fn device(token: &[u8], account: Option<String>) -> Device {
    Device { id: identity::token_id(token), account }
}

fn read_hello(
    ch: &mut TlsChannel,
    devices: &mut PairedDevices,
    st: &mut State,
    cfg: &Config,
    cmds: &Receiver<Command>,
    peer: &str,
) -> Result<Hello, String> {
    let io = |e: io::Error| format!("hello: {e}");
    let mut head = [0u8; 5];
    ch.read_exact(&mut head).map_err(io)?;
    if &head[..4] != protocol::MAGIC {
        return fail(protocol::STATUS_BAD_REQUEST);
    }
    match head[4] {
        protocol::HELLO_AUTH => {
            let mut token = [0u8; protocol::TOKEN_LEN];
            ch.read_exact(&mut token).map_err(io)?;
            match devices.find(&token) {
                Some(name) => Ok((protocol::STATUS_OK, name.to_string(), Vec::new(), device(&token, None))),
                None => fail(protocol::STATUS_UNKNOWN_DEVICE),
            }
        }
        protocol::HELLO_PAIR => {
            let mut secret = [0u8; protocol::SECRET_LEN];
            let mut token = [0u8; protocol::TOKEN_LEN];
            ch.read_exact(&mut secret).map_err(io)?;
            ch.read_exact(&mut token).map_err(io)?;
            let Some(name) = read_name(ch)? else { return fail(protocol::STATUS_BAD_REQUEST) };

            let Some(w) = st.window.as_ref().filter(|w| w.is_open()) else {
                return fail(protocol::STATUS_NOT_PAIRING);
            };
            if !w.matches(&secret) {
                return fail(protocol::STATUS_BAD_CODE);
            }
            if token.iter().all(|b| *b == 0) {
                return fail(protocol::STATUS_BAD_REQUEST);
            }
            devices.add(&token, &name).map_err(|e| format!("could not save paired phone: {e}"))?;
            let saved = devices.names().last().cloned().unwrap_or(name);
            (st.sink)(Event::Paired { name: saved.clone() });
            st.close_pairing(); // single use
            Ok((protocol::STATUS_OK, saved, Vec::new(), device(&token, None)))
        }
        protocol::HELLO_REQUEST => {
            let mut token = [0u8; protocol::TOKEN_LEN];
            ch.read_exact(&mut token).map_err(io)?;
            let Some(name) = read_name(ch)? else { return fail(protocol::STATUS_BAD_REQUEST) };
            if cfg.no_requests {
                return fail(protocol::STATUS_OFF);
            }
            if token.iter().all(|b| *b == 0) {
                return fail(protocol::STATUS_BAD_REQUEST);
            }
            let name = clean_name(&name);
            st.requests = st.requests.wrapping_add(1);
            let id = st.requests;
            (st.log)(format!("{name} ({peer}) asks to connect; waiting for Accept on this PC"));
            (st.sink)(Event::AccessRequest {
                id,
                name: name.clone(),
                peer: peer.to_string(),
                code: discovery::check_code(&st.fingerprint),
            });
            let answer = wait_for_answer(id, st, cmds);
            (st.sink)(Event::AccessRequestClosed { id });
            match answer {
                Some((true, remember)) => {
                    if remember {
                        devices.add(&token, &name).map_err(|e| format!("could not save device: {e}"))?;
                        (st.sink)(Event::Paired { name: name.clone() });
                    }
                    Ok((protocol::STATUS_OK, name, Vec::new(), device(&token, None)))
                }
                Some((false, _)) => fail(protocol::STATUS_DECLINED),
                None => fail(protocol::STATUS_NO_ANSWER),
            }
        }
        protocol::HELLO_LOGIN => {
            let Some(user) = read_name(ch)? else { return fail(protocol::STATUS_BAD_REQUEST) };
            let mut public_a = [0u8; srp::LEN];
            let mut token = [0u8; protocol::TOKEN_LEN];
            ch.read_exact(&mut public_a).map_err(io)?;
            ch.read_exact(&mut token).map_err(io)?;
            let Some(name) = read_name(ch)? else { return fail(protocol::STATUS_BAD_REQUEST) };
            if cfg.no_accounts {
                return fail(protocol::STATUS_OFF);
            }
            if token.iter().all(|b| *b == 0) {
                return fail(protocol::STATUS_BAD_REQUEST);
            }
            let now = Instant::now();
            if st.lockout.locked(&user, now) {
                return fail(protocol::STATUS_LOCKED);
            }
            let accounts = Accounts::load(&identity::data_dir()).map_err(|e| e.to_string())?;
            // Unknown usernames get a made-up salt and verifier, so the answer looks the same and
            // nobody can find out which usernames exist.
            let (salt, verifier, known) = match accounts.find(&user) {
                Some(a) => (a.salt(), a.verifier(), true),
                None => {
                    let fake_salt = ring::digest::digest(&ring::digest::SHA256, format!("{}:{}", st.fingerprint, user.to_lowercase()).as_bytes());
                    let salt = fake_salt.as_ref()[..srp::SALT_LEN].to_vec();
                    let v = srp::verifier(&user, &hex_str(&srp::random_bytes::<16>()), &salt);
                    (salt, v.to_vec(), false)
                }
            };
            let server = srp::Server::new(&verifier);
            let mut step = protocol::reply(protocol::STATUS_CONTINUE);
            step.extend_from_slice(&salt);
            step.extend_from_slice(&server.public_b);
            ch.send(&step).map_err(|e| format!("login: {e}"))?;
            let mut m1 = [0u8; 32];
            ch.read_exact(&mut m1).map_err(io)?;
            let fp = fingerprint_bytes(&st.fingerprint);
            match server.verify(&public_a, &m1, &fp).filter(|_| known) {
                Some(m2) => {
                    st.lockout.succeeded(&user);
                    let account = accounts.find(&user).map(|a| a.user.clone()).unwrap_or_else(|| user.trim().to_string());
                    let label = format!("{} ({account})", clean_name(&name));
                    devices.add(&token, &label).map_err(|e| format!("could not save device: {e}"))?;
                    (st.sink)(Event::Paired { name: label.clone() });
                    (st.log)(format!("{label} logged in with the account's {}", if accounts.find(&user).map(|a| a.kind) == Some(crate::accounts::Kind::Pin) { "PIN" } else { "password" }));
                    Ok((protocol::STATUS_OK, label, m2.to_vec(), device(&token, Some(account))))
                }
                None => {
                    st.lockout.failed(&user, now);
                    fail(protocol::STATUS_BAD_CODE)
                }
            }
        }
        _ => fail(protocol::STATUS_BAD_REQUEST),
    }
}

/// Waits for the PC user's Accept / Decline. None = no answer in time.
fn wait_for_answer(id: u32, st: &mut State, cmds: &Receiver<Command>) -> Option<(bool, bool)> {
    let until = Instant::now() + REQUEST_WAIT;
    while Instant::now() < until {
        match cmds.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::AnswerRequest { id: answered, accept, remember }) if answered == id => {
                return Some((accept, remember));
            }
            Ok(Command::Stop) => {
                st.stop_requested = true;
                return Some((false, false));
            }
            Ok(other) => {
                st.command(other);
            }
            Err(RecvTimeoutError::Timeout) => st.tick(),
            Err(RecvTimeoutError::Disconnected) => {
                st.stop_requested = true;
                return Some((false, false));
            }
        }
    }
    None
}

fn clean_name(name: &str) -> String {
    let c: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    let c = c.trim().to_string();
    if c.is_empty() {
        "device".into()
    } else {
        c
    }
}

fn fingerprint_bytes(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(2 * i..2 * i + 2).unwrap_or("00"), 16).unwrap_or(0);
    }
    out
}

fn hex_str(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn serve(ch: &mut dyn Channel, cfg: &Config, st: &mut dyn SessionHost, cmds: &Receiver<Command>, remote: bool) -> Result<SessionEnd, String> {
    // Away from home (mobile data, other Wi-Fi) start at a safer quality; it rises if the link allows.
    let mut adapter = Adapter::new(cfg.bitrate_mbps, cfg.fps, Instant::now());
    let mut live = cfg.clone(); // settings the encoder runs with right now
    if remote {
        adapter.start_at_most(REMOTE_START_MBPS);
        live.bitrate_mbps = adapter.current().mbps;
        live.fps = adapter.current().fps;
    }
    let epoch = Instant::now();
    let sink = st.sink();
    let log: Log = {
        let s = Arc::clone(&sink);
        Arc::new(move |m| s(Event::Log(m)))
    };
    let awake = Awake::start();
    if !desktop::covered() {
        wake::wake_screen(&log);
    }
    let mut monitors = displays::list();
    if live.display as usize >= monitors.len().max(1) {
        log(format!("display {} not found; streaming display 0", live.display));
        live.display = 0;
    }
    let started = match *st.known_way() {
        Some(w) => start_patiently(&live, w, START_PATIENCE, &log),
        None => start_encoder(&live, None, &log),
    };
    let (encoder, first, mut way) = started?;
    // None while the phone doesn't show the picture.
    let mut encoder = Some(encoder);
    remember(st, way);
    let pad_status = st.pad();
    let info = |live: &Config, way: Way, count: usize| {
        protocol::stream_info(way.codec.name(), live.display, count.max(1) as u32, pad_status.name())
    };
    if let Err(e) = send_first(ch, &info(&live, way, monitors.len()), &first, epoch) {
        return Err(send_failed(e));
    }
    if way.chip == Chip::Processor && cfg.encoder != Some(Chip::Processor) {
        log(SLOW_NOTICE.into());
        if let Err(e) = ch.send(&protocol::encode_message(protocol::TYPE_NOTICE, now_us(epoch), SLOW_NOTICE.as_bytes())) {
            return Err(send_failed(e));
        }
    }

    let audio = (!cfg.no_audio).then(|| {
        let l = Arc::clone(&log);
        AudioCapture::start(move |m| l(m))
    });
    let clip = (!cfg.no_clipboard).then(|| {
        let l = Arc::clone(&log);
        ClipboardSync::start(move |m| l(m))
    });
    // Dropped when this function returns, which releases any key or button still held.
    let mut injector = Injector::new();
    injector.set_area(monitors.get(live.display as usize).copied(), displays::virtual_screen());
    // Dropped when this function returns, which unplugs the virtual controllers.
    let mut pads = Gamepads::new(Arc::clone(&log));
    let data_dir = identity::data_dir();
    // Dropped when this function returns, which removes half-received files.
    let mut inbox = Inbox::new(crate::files::inbox_dir());
    let mut outbox = Outbox::new();
    // Runs only while the phone's keyboard is open.
    let mut typing: Option<(TypingWatch, typing::Tracker)> = None;
    // Runs only while the phone is zoomed in.
    let mut pointer: Option<PointerWatch> = None;
    let media = {
        let l = Arc::clone(&log);
        MediaWatch::start(move |m| l(m))
    };

    let mut inbuf = Vec::new();
    // The phone app says its version right after the stream info. An old one never does.
    let mut version_due = Some(Instant::now() + VERSION_PATIENCE);
    let mut stats = Stats::new();
    stats.add(&first);
    let mut last_frame = Instant::now();
    let mut restarts = Restarts::new();
    // Set when the encoder must restart with new settings (quality or monitor change).
    let mut restart_with: Option<&'static str> = None;
    // Set while the lock screen or an admin prompt covers the desktop: capture can't run then.
    let mut covered: Option<Covered> = None;

    loop {
        if version_due.is_some_and(|t| Instant::now() > t) {
            version_due = None;
            sink(Event::PhoneApp { version: 0 });
        }
        let next = match &encoder {
            Some(e) => e.frames.recv_timeout(STREAM_TICK),
            None => {
                thread::sleep(PAUSED_TICK);
                last_frame = Instant::now();
                Err(RecvTimeoutError::Timeout)
            }
        };
        match next {
            Ok(frame) => {
                let t = Instant::now();
                if let Err(e) = send_frame(ch, &frame, epoch) {
                    return Err(send_failed(e));
                }
                adapter.add_blocked(t.elapsed());
                last_frame = Instant::now();
                stats.add(&frame);
                if let Some((fps, mbps)) = stats.take_if_due() {
                    sink(Event::Stats { fps, mbps, video: format!("{} {}", way.chip, way.codec.label()) });
                }
            }
            Err(RecvTimeoutError::Timeout) if last_frame.elapsed() <= STALL_TIMEOUT => {}
            Err(_) if desktop::covered() => {
                drop(encoder.take());
                covered = Some(Covered::new());
                log("the lock screen or an admin prompt is showing; video continues after it".into());
                if !st.secure_covered() {
                    let notice = protocol::encode_message(protocol::TYPE_NOTICE, now_us(epoch), COVERED_NOTICE.as_bytes());
                    if let Err(e) = ch.send(&notice) {
                        return Err(send_failed(e));
                    }
                }
            }
            Err(why) => {
                // Screen capture ends when Windows takes the desktop away: a game or video going
                // fullscreen or a resolution change. Restart it and keep the phone connected; the
                // next frame is a keyframe so the phone recovers.
                let what = match why {
                    RecvTimeoutError::Timeout => "screen capture stalled (no frames for 3 s)",
                    RecvTimeoutError::Disconnected => "screen capture stopped (see the [ffmpeg] lines)",
                };
                log(format!("{what}; restarting it"));
                drop(encoder.take()); // ends the old ffmpeg before the new one starts
                monitors = displays::list(); // a monitor may have been plugged in or out
                if live.display as usize >= monitors.len().max(1) {
                    live.display = 0;
                }
                injector.set_area(monitors.get(live.display as usize).copied(), displays::virtual_screen());
                let (enc, first, w) = restart_encoder(&live, way, &log, &mut restarts)?;
                encoder = Some(enc);
                way = w;
                remember(st, way);
                if let Err(e) = send_first(ch, &info(&live, way, monitors.len()), &first, epoch) {
                    return Err(send_failed(e));
                }
                last_frame = Instant::now();
                log("screen capture is back".into());
            }
        }

        if covered.as_mut().is_some_and(|c| c.is_over(Instant::now(), desktop::covered)) {
            covered = None;
            // Windows refused what the phone let go of meanwhile.
            input::send(&injector.release_all());
            restart_with = Some("desktop");
        }

        if let Some(level) = adapter.tick(Instant::now()) {
            let down = level.mbps < live.bitrate_mbps;
            live.bitrate_mbps = level.mbps;
            live.fps = level.fps;
            log(format!(
                "{}: {} Mbit/s, {} fps",
                if down { "Wi-Fi can't keep up, lowering quality" } else { "Wi-Fi is keeping up, raising quality" },
                level.mbps,
                level.fps
            ));
            if encoder.is_some() {
                restart_with = Some("quality");
            }
        }
        if let Some(why) = restart_with.take() {
            drop(encoder.take());
            // Video was off for a while: the monitors may have changed or gone to sleep.
            if matches!(why, "video" | "desktop") && !desktop::covered() {
                wake::wake_screen(&log);
                monitors = displays::list();
                if live.display as usize >= monitors.len().max(1) {
                    live.display = 0;
                }
                injector.set_area(monitors.get(live.display as usize).copied(), displays::virtual_screen());
            }
            let (enc, first, w) = match start_encoder(&live, Some(way), &log) {
                Ok(r) => r,
                Err(_) if desktop::covered() => {
                    covered = Some(Covered::new()); // locked again just now
                    continue;
                }
                Err(_) => restart_encoder(&live, way, &log, &mut restarts)?,
            };
            encoder = Some(enc);
            way = w;
            if why == "display" {
                log(format!("now streaming display {}", live.display));
            }
            if let Err(e) = send_first(ch, &info(&live, way, monitors.len()), &first, epoch) {
                return Err(send_failed(e));
            }
            last_frame = Instant::now();
        }

        if let Some(a) = &audio {
            while let Ok(opus) = a.packets.try_recv() {
                let payload = protocol::audio_payload(audio::SAMPLE_RATE, audio::CHANNELS, &opus);
                let t = Instant::now();
                if let Err(e) = ch.send(&protocol::encode_message(protocol::TYPE_AUDIO_OPUS, now_us(epoch), &payload)) {
                    return Err(send_failed(e));
                }
                adapter.add_blocked(t.elapsed());
            }
        }
        if let Some(c) = &clip {
            while let Ok(text) = c.to_phone.try_recv() {
                let msg = protocol::encode_message(protocol::TYPE_CLIPBOARD, now_us(epoch), text.as_bytes());
                if let Err(e) = ch.send(&msg) {
                    return Err(send_failed(e));
                }
            }
        }
        if let Some((watch, tracker)) = &mut typing {
            let monitor = monitors.get(live.display as usize).copied().unwrap_or_else(displays::virtual_screen);
            let spot = watch.samples.try_iter().filter_map(|s| tracker.update(s, monitor)).last();
            if let Some((top, bottom)) = spot {
                let msg = protocol::encode_message(protocol::TYPE_TYPING_SPOT, now_us(epoch), &protocol::typing_spot(top, bottom));
                if let Err(e) = ch.send(&msg) {
                    return Err(send_failed(e));
                }
            }
        }
        if let Some(watch) = &pointer {
            let monitor = monitors.get(live.display as usize).copied().unwrap_or_else(displays::virtual_screen);
            if let Some((x, y)) = watch.positions.try_iter().last().and_then(|p| pointer::on_monitor(p, monitor)) {
                let msg = protocol::encode_message(protocol::TYPE_POINTER, now_us(epoch), &protocol::pointer(x, y));
                if let Err(e) = ch.send(&msg) {
                    return Err(send_failed(e));
                }
            }
        }
        for update in media.updates.try_iter() {
            let (kind, payload) = match update {
                MediaUpdate::Now(n) => (protocol::TYPE_NOW_PLAYING, n.to_json()),
                MediaUpdate::Art(number, image) => (protocol::TYPE_COVER, protocol::cover(number, &image)),
            };
            if let Err(e) = ch.send(&protocol::encode_message(kind, now_us(epoch), &payload)) {
                return Err(send_failed(e));
            }
        }
        // One file piece per turn keeps video and sound flowing while a file goes out.
        if let Some(piece) = outbox.next_piece() {
            let msg = match piece {
                Ok(OutPiece::Start { id, size, name }) => {
                    log(format!("sending {name} to the phone ({})", human_size(size)));
                    protocol::encode_message(protocol::TYPE_FILE_START, now_us(epoch), &protocol::file_start(id, size, &name))
                }
                Ok(OutPiece::Data { id, data }) => {
                    protocol::encode_message(protocol::TYPE_FILE_DATA, now_us(epoch), &protocol::file_data(id, &data))
                }
                Ok(OutPiece::End { id }) => {
                    log("file sent to the phone".into());
                    protocol::encode_message(protocol::TYPE_FILE_END, now_us(epoch), &id.to_be_bytes())
                }
                Err(e) => {
                    log(e);
                    Vec::new()
                }
            };
            if !msg.is_empty() {
                if let Err(e) = ch.send(&msg) {
                    return Err(send_failed(e));
                }
            }
        }

        match ch.poll_read(&mut inbuf) {
            Ok(true) => {}
            Ok(false) => return Ok(SessionEnd::PhoneLeft),
            // Phones often just drop the socket instead of a clean TLS goodbye.
            Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => {
                return Ok(SessionEnd::PhoneLeft)
            }
            Err(e) => return Err(format!("connection error while reading from the phone: {e}")),
        }
        let mut replies: Vec<Vec<u8>> = Vec::new();
        for msg in protocol::drain_messages(&mut inbuf) {
            match msg {
                InMsg::Ping(t) => replies.push(protocol::encode_message(protocol::TYPE_PONG, now_us(epoch), &t)),
                InMsg::Clipboard(text) => {
                    if let Some(c) = &clip {
                        c.set_from_phone(text);
                    }
                }
                InMsg::Gamepad(p) => {
                    if !cfg.no_gamepad && !cfg.no_input {
                        pads.update(&p);
                    }
                }
                InMsg::LibraryRequest => {
                    let games = library::scan(&data_dir);
                    log(format!("phone opened the game library ({} games)", games.len()));
                    let json = library::to_json(&games);
                    replies.push(protocol::encode_message(protocol::TYPE_LIBRARY, now_us(epoch), json.as_bytes()));
                }
                InMsg::Launch(id) => {
                    let text = if cfg.no_input {
                        "Starting games is off: the PC is in view-only mode".to_string()
                    } else {
                        match library::launch(&data_dir, &id) {
                            Ok(name) => format!("Starting {name}"),
                            Err(e) => e,
                        }
                    };
                    log(format!("phone: {text}"));
                    replies.push(protocol::encode_message(protocol::TYPE_NOTICE, now_us(epoch), text.as_bytes()));
                }
                InMsg::FileStart { id, size, name } => {
                    log(format!("receiving {} from the phone ({})", crate::files::safe_name(&name), human_size(size)));
                    if let Some(o) = inbox.start(id, size, &name) {
                        replies.push(file_outcome(&o, &log, &sink, epoch));
                    }
                }
                InMsg::FileData { id, data } => {
                    if let Some(o) = inbox.data(id, &data) {
                        replies.push(file_outcome(&o, &log, &sink, epoch));
                    }
                }
                InMsg::FileEnd(id) => {
                    if let Some(o) = inbox.end(id) {
                        replies.push(file_outcome(&o, &log, &sink, epoch));
                    }
                }
                InMsg::FileCancel(id) => {
                    if let Some(name) = outbox.cancel(id) {
                        log(format!("phone cancelled {name}"));
                    }
                    inbox.abort(id, "cancelled on the phone");
                }
                InMsg::Display(i) => {
                    let count = monitors.len().max(1);
                    if (i as usize) < count && i as u32 != live.display {
                        live.display = i as u32;
                        injector.set_area(monitors.get(i as usize).copied(), displays::virtual_screen());
                        if encoder.is_some() {
                            restart_with = Some("display");
                        }
                    }
                }
                // A repeated "open" starts over, so the phone gets the current spot again.
                InMsg::Keyboard(open) => {
                    typing = (open && !cfg.no_input).then(|| {
                        let l = Arc::clone(&log);
                        (TypingWatch::start(move |m| l(m)), typing::Tracker::default())
                    });
                }
                InMsg::Zoomed(on) => {
                    pointer = (on && !cfg.no_input).then(|| {
                        let l = Arc::clone(&log);
                        PointerWatch::start(move |m| l(m))
                    });
                }
                InMsg::Media(c) => {
                    if !cfg.no_input {
                        media.send(c);
                    }
                }
                InMsg::Video(false) => {
                    awake.watching(false);
                    if encoder.take().is_some() {
                        log("phone's screen is off or shows another app: video paused, sound goes on".into());
                    }
                    restart_with = None;
                    covered = None;
                }
                InMsg::Video(true) => {
                    awake.watching(true);
                    if encoder.is_none() {
                        covered = None;
                        restart_with = Some("video");
                    }
                }
                InMsg::PhoneApp(version) => {
                    // It comes again with every new stream info.
                    if version_due.take().is_some() {
                        sink(Event::PhoneApp { version });
                    }
                }
                InMsg::Unknown(_) => {}
                input => {
                    if !cfg.no_input {
                        injector.handle(&input);
                    }
                }
            }
        }
        for r in replies {
            if let Err(e) = ch.send(&r) {
                return Err(send_failed(e));
            }
        }
        if inbuf.len() > protocol::MAX_IN_PAYLOAD + 3 {
            return Err("phone sent an oversized message".into());
        }

        match cmds.try_recv() {
            Ok(Command::SendFile(p)) => match outbox.add(&p) {
                Ok(name) => log(format!("{name} queued for the phone")),
                Err(e) => log(format!("can't send file: {e}")),
            },
            Ok(cmd) => match st.command(cmd) {
                Some(Command::Disconnect) => {
                    ch.close();
                    return Ok(SessionEnd::Disconnect);
                }
                Some(Command::Stop) => {
                    ch.close();
                    return Ok(SessionEnd::Stop);
                }
                _ => {}
            },
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Ok(SessionEnd::Stop),
        }
        st.tick();
    }
}

/// Keeps a way for later sessions, see `SessionHost::known_way`.
fn remember(st: &mut dyn SessionHost, way: Way) {
    if way.is_hardware() {
        *st.known_way() = Some(way);
    }
}

const SLOW_NOTICE: &str = "This PC's graphics chip can't compress video, so the processor does it: 30 frames a second, at most 1080p. A graphics driver update may help.";

const COVERED_NOTICE: &str = "The PC is at its lock screen or shows an admin prompt. To use those from here, open Remote Play on the PC: Who can connect > Lock screen and admin prompts.";

/// How often to look whether the desktop is back, and how long it must stay back.
const COVERED_CHECK: Duration = Duration::from_millis(100);
const COVERED_SETTLE: Duration = Duration::from_millis(400);

/// Watches for the end of a lock screen or admin prompt.
struct Covered {
    next_check: Instant,
    clear_since: Option<Instant>,
}

impl Covered {
    fn new() -> Covered {
        Covered { next_check: Instant::now(), clear_since: None }
    }

    /// True once the desktop has been back for `COVERED_SETTLE`.
    fn is_over(&mut self, now: Instant, covered: impl Fn() -> bool) -> bool {
        if now < self.next_check {
            return false;
        }
        self.next_check = now + COVERED_CHECK;
        if covered() {
            self.clear_since = None;
            return false;
        }
        now.duration_since(*self.clear_since.get_or_insert(now)) >= COVERED_SETTLE
    }
}

fn file_outcome(o: &crate::files::Outcome, log: &Log, sink: &Sink, epoch: Instant) -> Vec<u8> {
    if o.ok {
        log(format!("file from the phone saved: {}", o.message));
        sink(Event::FileReceived { path: o.message.clone() });
    } else {
        log(format!("file from the phone failed: {}", o.message));
    }
    protocol::encode_message(protocol::TYPE_FILE_RESULT, now_us(epoch), &protocol::file_result(o.id, o.ok, &o.message))
}

fn human_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

/// Stream info, then the first frame of a newly started encoder.
pub(crate) fn send_first(ch: &mut dyn Channel, info: &[u8], frame: &EncodedFrame, epoch: Instant) -> io::Result<()> {
    ch.send(&protocol::encode_message(protocol::TYPE_STREAM_INFO, now_us(epoch), info))?;
    send_frame(ch, frame, epoch)
}

/// Tries the ways to get video in turn and returns the first that produces a frame, and its way.
/// `known` is a way that already worked; it is tried alone.
pub(crate) fn start_encoder(cfg: &Config, known: Option<Way>, log: &Log) -> Result<(Encoder, EncodedFrame, Way), String> {
    match known {
        Some(way) => try_ways(cfg, &[way], log),
        None => try_ways(cfg, &encoder::ways(cfg), log),
    }
}

fn try_ways(cfg: &Config, ways: &[Way], log: &Log) -> Result<(Encoder, EncodedFrame, Way), String> {
    for way in ways {
        let enc = Encoder::start(cfg, *way, Arc::clone(log))?;
        match enc.frames.recv_timeout(FIRST_FRAME_TIMEOUT) {
            Ok(frame) => {
                log(format!("streaming with {way}"));
                return Ok((enc, frame, *way));
            }
            Err(_) => log(format!("no video from {way}")),
        }
    }
    Err("this PC produced no video (see the [ffmpeg] lines; the graphics driver may need an update)".into())
}

/// Most capture restarts allowed within `RESTART_WINDOW` before the session is ended.
const MAX_RESTARTS: usize = 10;
const RESTART_WINDOW: Duration = Duration::from_secs(60);
/// While the desktop is unavailable (UAC prompt, lock screen), keep retrying this long.
const RESTART_PATIENCE: Duration = Duration::from_secs(30);
/// The same when a session starts, where the phone has no picture yet.
const START_PATIENCE: Duration = Duration::from_secs(4);

struct Restarts(Vec<Instant>);

impl Restarts {
    fn new() -> Self {
        Restarts(Vec::new())
    }
    /// Records a restart; false if there were too many recently.
    fn allow(&mut self) -> bool {
        self.0.retain(|t| t.elapsed() < RESTART_WINDOW);
        self.0.push(Instant::now());
        self.0.len() <= MAX_RESTARTS
    }
}

fn restart_encoder(cfg: &Config, way: Way, log: &Log, restarts: &mut Restarts) -> Result<(Encoder, EncodedFrame, Way), String> {
    if !restarts.allow() {
        return Err(format!("screen capture failed {MAX_RESTARTS} times in a minute (see the [ffmpeg] lines)"));
    }
    start_patiently(cfg, way, RESTART_PATIENCE, log).map_err(|e| format!("screen capture could not restart: {e}"))
}

/// Starts video on a PC where `way` worked before. If it fails now, that is usually for a moment
/// (a game going fullscreen, a monitor waking up), so another chip, or the slow mode on the
/// processor, gets its turn only after `patience`.
fn start_patiently(cfg: &Config, way: Way, patience: Duration, log: &Log) -> Result<(Encoder, EncodedFrame, Way), String> {
    let since = Instant::now();
    loop {
        // The way that worked first; if the screen setup changed, the chip's other ways.
        if let Ok(r) = start_encoder(cfg, Some(way), log) {
            return Ok(r);
        }
        let last = since.elapsed() > patience;
        let mut others = encoder::ways(cfg);
        others.retain(|w| *w != way && (last || w.chip == way.chip));
        match try_ways(cfg, &others, log) {
            Err(_) if !last => thread::sleep(Duration::from_secs(1)),
            result => return result,
        }
    }
}

pub(crate) fn send_failed(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            "the phone stopped receiving for 15 s (Wi-Fi dropped out, or the phone app froze)".into()
        }
        _ => format!("connection to the phone lost while sending: {e}"),
    }
}

pub(crate) fn send_frame(ch: &mut dyn Channel, frame: &EncodedFrame, epoch: Instant) -> io::Result<()> {
    let kind = if frame.keyframe { protocol::TYPE_KEYFRAME } else { protocol::TYPE_VIDEO };
    ch.send(&protocol::encode_message(kind, now_us(epoch), &frame.data))
}

fn now_us(epoch: Instant) -> u64 {
    epoch.elapsed().as_micros() as u64
}

fn route_allowed(via: Via, routes: Routes) -> bool {
    match via {
        Via::ThisPc => true,
        Via::Home => routes.lan,
        Via::Tailscale | Via::Vpn(_) => routes.vpn,
        Via::Internet => routes.internet,
    }
}

/// The VPNs in use: every one with its address for display (Tailscale first), and the ones other
/// than Tailscale. Both empty when VPN connections are off.
fn find_vpns(routes: Routes, port: u16) -> (Vec<VpnAddress>, Vec<Vpn>) {
    if !routes.vpn {
        return (Vec::new(), Vec::new());
    }
    let vpns = vpn::detect();
    let tailscale = reach::tailscale_ip().map(|ip| VpnAddress { name: "Tailscale".into(), address: format!("{ip}:{port}"), phone: true });
    let others = vpns.iter().map(|v| VpnAddress { name: v.name.into(), address: format!("{}:{port}", v.ip), phone: v.phone });
    (tailscale.into_iter().chain(others).collect(), vpns)
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

pub fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "PC".into())
}

/// Finds the address other LAN devices use to reach this PC. Connecting a UDP socket sends
/// no packets; it only asks the OS which local interface would route there.
pub fn lan_ip() -> Option<std::net::IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?; // TEST-NET-1, never actually contacted
    Some(sock.local_addr().ok()?.ip())
}

struct Stats {
    since: Instant,
    frames: u32,
    bytes: usize,
}

impl Stats {
    fn new() -> Self {
        Stats { since: Instant::now(), frames: 0, bytes: 0 }
    }
    fn add(&mut self, f: &EncodedFrame) {
        self.frames += 1;
        self.bytes += f.data.len();
    }
    fn take_if_due(&mut self) -> Option<(f64, f64)> {
        let secs = self.since.elapsed().as_secs_f64();
        if secs < 5.0 {
            return None;
        }
        let r = (self.frames as f64 / secs, self.bytes as f64 * 8.0 / secs / 1e6);
        *self = Stats::new();
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_returns_only_after_the_desktop_stays_back() {
        let mut c = Covered::new();
        let t = Instant::now() + Duration::from_secs(1);
        let ms = Duration::from_millis;
        assert!(!c.is_over(t, || true));
        assert!(!c.is_over(t + ms(200), || false));
        assert!(!c.is_over(t + ms(400), || true)); // a second prompt right after the first
        assert!(!c.is_over(t + ms(600), || false));
        assert!(!c.is_over(t + ms(650), || panic!("too soon to look again")));
        assert!(c.is_over(t + ms(1000), || false));
    }

    #[test]
    fn routes_are_enforced() {
        let only_vpn = Routes { lan: false, vpn: true, internet: false };
        assert!(!route_allowed(Via::Home, only_vpn));
        assert!(route_allowed(Via::Tailscale, only_vpn));
        assert!(route_allowed(Via::Vpn("ZeroTier"), only_vpn));
        assert!(!route_allowed(Via::Internet, only_vpn));
        assert!(route_allowed(Via::ThisPc, only_vpn));
        let no_vpn = Routes { vpn: false, ..Routes::default() };
        assert!(!route_allowed(Via::Vpn("Radmin VPN"), no_vpn) && !route_allowed(Via::Tailscale, no_vpn));
        assert!(route_allowed(Via::Internet, no_vpn));
        assert_eq!(find_vpns(no_vpn, 47900), (vec![], vec![]));
    }
}
