//! The host engine: listens for paired phones, and for each session streams video and sound
//! and applies the phone's input and clipboard. Runs on its own thread; the console host and
//! the PC app both drive it with `Command`s and watch it through `Event`s.

use std::io;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustls::ServerConfig;

use crate::adapt::Adapter;
use crate::reach::{self, Guard, RouterPort, RouterState};
use crate::audio::{self, AudioCapture};
use crate::clipboard::ClipboardSync;
use crate::config::{CapturePath, Config, Routes};
use crate::encoder::Encoder;
use crate::displays;
use crate::files::{Inbox, OutPiece, Outbox};
use crate::flv::EncodedFrame;
use crate::gamepad::{self, Gamepads, PadStatus};
use crate::identity::{self, HostIdentity, PairedDevices};
use crate::input::Injector;
use crate::library;
use crate::pairing::{self, PairingWindow};
use crate::protocol::{self, InMsg};
use crate::tls::{self, TlsChannel};
use crate::{firewall, Log};

/// How long to wait for ffmpeg's first frame before trying the next capture path.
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
/// How often the idle listener checks for commands.
const IDLE_TICK: Duration = Duration::from_millis(50);
/// How long the stream loop waits for a video frame before servicing sound, input and commands.
const STREAM_TICK: Duration = Duration::from_millis(2);

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Ready for phones at `address` (LAN IP:port).
    Listening { address: String, fingerprint: String },
    /// How the PC can be reached from outside the home Wi-Fi changed.
    Reach { tailscale: Option<String>, internet: Option<String>, router: String },
    /// A phone can pair by scanning `link` as a QR code, until `expires_in` runs out.
    PairingOpen { link: String, expires_in: Duration },
    PairingClosed,
    Paired { name: String },
    Connected { name: String, peer: String },
    Disconnected { name: String, error: Option<String> },
    /// Sent every 5 s while streaming.
    Stats { fps: f64, mbps: f64 },
    /// Whether virtual game controllers work: "ready", "missing" (ViGEmBus driver) or "off".
    Gamepad { status: String },
    /// A file from the phone was saved at `path`.
    FileReceived { path: String },
    Log(String),
    /// The engine thread has ended.
    Stopped { error: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    OpenPairing,
    ClosePairing,
    /// End the current phone session (the listener keeps running).
    Disconnect,
    /// Send this file to the connected phone.
    SendFile(PathBuf),
    /// End everything; the engine thread exits.
    Stop,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

pub struct Engine {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(cfg: Config, sink: impl Fn(Event) + Send + Sync + 'static) -> Engine {
        let sink: Sink = Arc::new(sink);
        let (tx, rx) = channel();
        let thread = thread::Builder::new()
            .name("engine".into())
            .spawn(move || {
                let result = run(&cfg, &sink, &rx);
                sink(Event::Stopped { error: result.err() });
            })
            .expect("spawn engine thread");
        Engine { tx, thread: Some(thread) }
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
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
    /// Capture path that worked last time, so later sessions skip paths that fail on this PC
    /// (on hybrid-graphics laptops the direct path always fails).
    known_path: Option<CapturePath>,
    port: u16,
    routes: Routes,
    router: Option<RouterPort>,
    tailscale: Option<String>,
    guard: Guard,
    pad: PadStatus,
}

impl State<'_> {
    /// Re-checks Tailscale (it may have been started or stopped) and reports changes.
    fn refresh_reach(&mut self) {
        let ts = if self.routes.tailscale { reach::tailscale_ip().map(|ip| format!("{ip}:{}", self.port)) } else { None };
        if ts != self.tailscale {
            self.tailscale = ts;
            self.report_reach();
        }
    }

    fn internet(&self) -> Option<String> {
        self.router.as_ref().and_then(|r| r.state().public_address().map(str::to_string))
    }

    fn report_reach(&self) {
        let router = self.router.as_ref().map(|r| r.state()).unwrap_or(RouterState::Off).describe();
        (self.sink)(Event::Reach { tailscale: self.tailscale.clone(), internet: self.internet(), router });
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
                // Tailscale and internet addresses ride along for the phone to use later.
                let lan = (!self.address.starts_with("0.0.0.0")).then(|| self.address.clone());
                let Some(main) = lan.or_else(|| self.tailscale.clone()).or_else(|| internet.clone()) else {
                    (self.log)("can't pair: this PC's network address wasn't found (is it connected to Wi-Fi or a cable?)".into());
                    return;
                };
                if self.routes.tailscale && !self.routes.lan && self.tailscale.is_none() {
                    (self.log)("pairing: Tailscale isn't running on this PC, so the code has no Tailscale address. Start Tailscale, then show the code again".into());
                }
                if self.routes.internet && !self.routes.lan && internet.is_none() {
                    (self.log)("pairing: the router port isn't open, so the code has no internet address yet".into());
                }
                let ts = if main == self.tailscale.clone().unwrap_or_default() { None } else { self.tailscale.as_deref() };
                let link = w.link(&main, &self.fingerprint, &host_name(), ts, internet.as_deref());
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
            Command::SendFile(p) => {
                (self.log)(format!("can't send {}: no phone is connected", p.display()));
            }
            other => return Some(other),
        }
        None
    }
}

enum SessionEnd {
    PhoneLeft,
    Disconnect,
    Stop,
}

fn run(cfg: &Config, sink: &Sink, cmds: &Receiver<Command>) -> Result<(), String> {
    let log: Log = {
        let s = Arc::clone(sink);
        Arc::new(move |m| s(Event::Log(m)))
    };
    let dir = identity::data_dir();
    let id = HostIdentity::load_or_create(&dir).map_err(|e| format!("host identity in {}: {e}", dir.display()))?;
    let tls_cfg = tls::server_config(&id)?;
    if !cfg.no_firewall {
        firewall::ensure(cfg.port, cfg.routes, &*log);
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
            let port = cfg.port;
            Some(RouterPort::start(v4, cfg.port, Arc::clone(&log), move |state| {
                let tailscale = reach::tailscale_ip().map(|ip| format!("{ip}:{port}"));
                let internet = state.public_address().map(str::to_string);
                s(Event::Reach { tailscale, internet, router: state.describe() })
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
        known_path: None,
        port: cfg.port,
        routes: cfg.routes,
        router,
        tailscale: None,
        guard: Guard::new(),
        pad: PadStatus::Off,
    };
    sink(Event::Listening { address: st.address.clone(), fingerprint: st.fingerprint.clone() });
    log(format!("phones may connect via: {}", cfg.routes));
    if cfg.routes.tailscale {
        st.tailscale = reach::tailscale_ip().map(|ip| format!("{ip}:{}", cfg.port));
        match &st.tailscale {
            Some(t) => log(format!("Tailscale found: phones on your tailnet can connect at {t}")),
            None => log("Tailscale is not running on this PC; install it to connect from anywhere without opening router ports".into()),
        }
    }
    st.report_reach();
    log(format!(
        "settings: {} Mbit/s, {} fps, display {}, capture path {}, sound {}, control {}, clipboard {}",
        cfg.bitrate_mbps,
        cfg.fps,
        cfg.display,
        cfg.path,
        on_off(!cfg.no_audio),
        on_off(!cfg.no_input),
        on_off(!cfg.no_clipboard)
    ));

    st.check_gamepad(cfg);
    let paired = PairedDevices::load(&dir).map_err(|e| format!("paired phones list: {e}"))?;
    if cfg.pair || paired.is_empty() {
        st.open_pairing();
    }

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
        if let Some(a) = peer_addr {
            if st.guard.blocked(a.ip(), Instant::now()) {
                drop(stream); // too many failed attempts from this internet address
                continue;
            }
            let pairing_at_home = st.window.as_ref().is_some_and(|w| w.is_open()) && reach::is_private(a.ip()) && !reach::is_tailscale(a.ip());
            if let Some(route) = route_refused(a.ip(), cfg.routes).filter(|_| !pairing_at_home) {
                log(format!("refused connection from {peer}: {route} connections are turned off in settings"));
                drop(stream);
                continue;
            }
        }
        // Re-read every time: the PC app may have removed a phone.
        let mut devices = PairedDevices::load(&dir).map_err(|e| format!("paired phones list: {e}"))?;
        match admit(stream, &tls_cfg, &mut devices, &mut st) {
            Ok((mut ch, name)) => {
                st.refresh_reach();
                let internet = st.internet();
                let info = protocol::host_info(&st.address, st.tailscale.as_deref(), internet.as_deref(), &cfg.routes.code());
                if ch.send(&protocol::encode_message(protocol::TYPE_HOST_INFO, 0, &info)).is_err() {
                    continue;
                }
                let remote = peer_addr.is_some_and(|a| !reach::is_private(a.ip()) || reach::is_tailscale(a.ip()));
                let how = match peer_addr.map(|a| a.ip()) {
                    Some(ip) if reach::is_tailscale(ip) => " over Tailscale",
                    Some(ip) if !reach::is_private(ip) => " over the internet",
                    _ => "",
                };
                st.check_gamepad(cfg);
                sink(Event::Connected { name: name.clone(), peer: format!("{peer}{how}") });
                let end = serve(ch, cfg, &mut st, cmds, remote);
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

/// TLS handshake + hello. Returns the channel and the phone's name if it may stream.
fn admit(
    stream: TcpStream,
    tls_cfg: &Arc<ServerConfig>,
    devices: &mut PairedDevices,
    st: &mut State,
) -> Result<(TlsChannel, String), String> {
    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT)).map_err(|e| e.to_string())?;
    let mut ch = TlsChannel::accept(stream, Arc::clone(tls_cfg)).map_err(|e| format!("TLS handshake failed: {e}"))?;

    let (status, name) = read_hello(&mut ch, devices, st)?;
    ch.send(&protocol::reply(status)).map_err(|e| format!("reply failed: {e}"))?;
    if status != protocol::STATUS_OK {
        ch.close();
        thread::sleep(REJECT_DELAY);
        let why = match status {
            protocol::STATUS_UNKNOWN_DEVICE => "not a paired phone (open pairing to add it)",
            protocol::STATUS_NOT_PAIRING => "tried to pair, but pairing is closed",
            protocol::STATUS_BAD_CODE => "wrong or expired pairing code",
            _ => "malformed request (is the phone app up to date?)",
        };
        return Err(why.into());
    }
    ch.socket().set_read_timeout(None).map_err(|e| e.to_string())?;
    Ok((ch, name))
}

fn read_hello(ch: &mut TlsChannel, devices: &mut PairedDevices, st: &mut State) -> Result<(u8, String), String> {
    let io = |e: io::Error| format!("hello: {e}");
    let mut head = [0u8; 5];
    ch.read_exact(&mut head).map_err(io)?;
    if &head[..4] != protocol::MAGIC {
        return Ok((protocol::STATUS_BAD_REQUEST, String::new()));
    }
    match head[4] {
        protocol::HELLO_AUTH => {
            let mut token = [0u8; protocol::TOKEN_LEN];
            ch.read_exact(&mut token).map_err(io)?;
            Ok(match devices.find(&token) {
                Some(name) => (protocol::STATUS_OK, name.to_string()),
                None => (protocol::STATUS_UNKNOWN_DEVICE, String::new()),
            })
        }
        protocol::HELLO_PAIR => {
            let mut secret = [0u8; protocol::SECRET_LEN];
            let mut token = [0u8; protocol::TOKEN_LEN];
            let mut len = [0u8; 1];
            ch.read_exact(&mut secret).map_err(io)?;
            ch.read_exact(&mut token).map_err(io)?;
            ch.read_exact(&mut len).map_err(io)?;
            if len[0] as usize > protocol::MAX_NAME_LEN {
                return Ok((protocol::STATUS_BAD_REQUEST, String::new()));
            }
            let mut name = vec![0u8; len[0] as usize];
            ch.read_exact(&mut name).map_err(io)?;
            let name = String::from_utf8_lossy(&name).to_string();

            let Some(w) = st.window.as_ref().filter(|w| w.is_open()) else {
                return Ok((protocol::STATUS_NOT_PAIRING, String::new()));
            };
            if !w.matches(&secret) {
                return Ok((protocol::STATUS_BAD_CODE, String::new()));
            }
            if token.iter().all(|b| *b == 0) {
                return Ok((protocol::STATUS_BAD_REQUEST, String::new()));
            }
            devices.add(&token, &name).map_err(|e| format!("could not save paired phone: {e}"))?;
            let saved = devices.names().last().cloned().unwrap_or(name);
            (st.sink)(Event::Paired { name: saved.clone() });
            st.close_pairing(); // single use
            Ok((protocol::STATUS_OK, saved))
        }
        _ => Ok((protocol::STATUS_BAD_REQUEST, String::new())),
    }
}

fn serve(mut ch: TlsChannel, cfg: &Config, st: &mut State, cmds: &Receiver<Command>, remote: bool) -> Result<SessionEnd, String> {
    // Away from home (mobile data, other Wi-Fi) start at a safer quality; it rises if the link allows.
    let mut adapter = Adapter::new(cfg.bitrate_mbps, cfg.fps, Instant::now());
    let mut live = cfg.clone(); // settings the encoder runs with right now
    if remote {
        adapter.start_at_most(REMOTE_START_MBPS);
        live.bitrate_mbps = adapter.current().mbps;
        live.fps = adapter.current().fps;
    }
    let epoch = Instant::now();
    let log = Arc::clone(&st.log);
    let mut monitors = displays::list();
    if live.display as usize >= monitors.len().max(1) {
        log(format!("display {} not found; streaming display 0", live.display));
        live.display = 0;
    }
    let started = match st.known_path {
        Some(p) => start_encoder(&live, Some(p), &log).or_else(|_| start_encoder(&live, None, &log)),
        None => start_encoder(&live, None, &log),
    };
    let (mut encoder, first, mut path) = started?;
    st.known_path = Some(path);
    let pad_status = st.pad;
    let info = |live: &Config, count: usize| {
        protocol::stream_info(live.codec.name(), live.display, count.max(1) as u32, pad_status.name())
    };
    if let Err(e) = send_first(&mut ch, &info(&live, monitors.len()), &first, epoch) {
        return Err(send_failed(e));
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

    let mut inbuf = Vec::new();
    let mut stats = Stats::new();
    stats.add(&first);
    let mut last_frame = Instant::now();
    let mut restarts = Restarts::new();
    // Set when the encoder must restart with new settings (quality or monitor change).
    let mut restart_with: Option<&'static str> = None;

    loop {
        match encoder.frames.recv_timeout(STREAM_TICK) {
            Ok(frame) => {
                let t = Instant::now();
                if let Err(e) = send_frame(&mut ch, &frame, epoch) {
                    return Err(send_failed(e));
                }
                adapter.add_blocked(t.elapsed());
                last_frame = Instant::now();
                stats.add(&frame);
                if let Some((fps, mbps)) = stats.take_if_due() {
                    (st.sink)(Event::Stats { fps, mbps });
                }
            }
            Err(RecvTimeoutError::Timeout) if last_frame.elapsed() <= STALL_TIMEOUT => {}
            Err(why) => {
                // Screen capture ends when Windows takes the desktop away: a game or video going
                // fullscreen, a resolution change, the lock screen or a UAC prompt. Restart it and
                // keep the phone connected; the next frame is a keyframe so the phone recovers.
                let what = match why {
                    RecvTimeoutError::Timeout => "screen capture stalled (no frames for 3 s)",
                    RecvTimeoutError::Disconnected => "screen capture stopped (see the [ffmpeg] lines)",
                };
                log(format!("{what}; restarting it"));
                drop(encoder);
                monitors = displays::list(); // a monitor may have been plugged in or out
                if live.display as usize >= monitors.len().max(1) {
                    live.display = 0;
                }
                injector.set_area(monitors.get(live.display as usize).copied(), displays::virtual_screen());
                let (enc, first, p) = restart_encoder(&live, path, &log, &mut restarts)?;
                encoder = enc;
                path = p;
                st.known_path = Some(p);
                if let Err(e) = send_first(&mut ch, &info(&live, monitors.len()), &first, epoch) {
                    return Err(send_failed(e));
                }
                last_frame = Instant::now();
                log("screen capture is back".into());
            }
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
            restart_with = Some("quality");
        }
        if let Some(why) = restart_with.take() {
            drop(encoder);
            let (enc, first, p) = match start_encoder(&live, Some(path), &log) {
                Ok(r) => r,
                Err(_) => restart_encoder(&live, path, &log, &mut restarts)?,
            };
            encoder = enc;
            path = p;
            if why == "display" {
                log(format!("now streaming display {}", live.display));
            }
            if let Err(e) = send_first(&mut ch, &info(&live, monitors.len()), &first, epoch) {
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
                        replies.push(file_outcome(&o, &log, st.sink, epoch));
                    }
                }
                InMsg::FileData { id, data } => {
                    if let Some(o) = inbox.data(id, &data) {
                        replies.push(file_outcome(&o, &log, st.sink, epoch));
                    }
                }
                InMsg::FileEnd(id) => {
                    if let Some(o) = inbox.end(id) {
                        replies.push(file_outcome(&o, &log, st.sink, epoch));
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
                        restart_with = Some("display");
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
fn send_first(ch: &mut TlsChannel, info: &[u8], frame: &EncodedFrame, epoch: Instant) -> io::Result<()> {
    ch.send(&protocol::encode_message(protocol::TYPE_STREAM_INFO, now_us(epoch), info))?;
    send_frame(ch, frame, epoch)
}

/// Tries each capture path in turn and returns the first that produces a frame, and its path.
/// `known` is a path that already worked this session; it is tried alone.
fn start_encoder(cfg: &Config, known: Option<CapturePath>, log: &Log) -> Result<(Encoder, EncodedFrame, CapturePath), String> {
    let paths: &[CapturePath] = match (known, cfg.path) {
        (Some(CapturePath::Direct), _) => &[CapturePath::Direct],
        (Some(CapturePath::Copy), _) => &[CapturePath::Copy],
        (_, CapturePath::Auto) => &[CapturePath::Direct, CapturePath::Copy],
        (_, CapturePath::Direct) => &[CapturePath::Direct],
        (_, CapturePath::Copy) => &[CapturePath::Copy],
    };
    for (i, path) in paths.iter().enumerate() {
        let enc = Encoder::start(cfg, *path, Arc::clone(log))?;
        match enc.frames.recv_timeout(FIRST_FRAME_TIMEOUT) {
            Ok(frame) => {
                log(format!("streaming using the {path} capture path"));
                return Ok((enc, frame, *path));
            }
            Err(_) if i + 1 < paths.len() => {
                log(format!("no frames from the {path} path; trying the next one"));
            }
            Err(_) => {}
        }
    }
    Err("no capture path produced video. Check the [ffmpeg] errors; \
         'ddagrab' needs ffmpeg 6.0+ and 'h264_nvenc' needs an NVIDIA driver"
        .into())
}

/// Most capture restarts allowed within `RESTART_WINDOW` before the session is ended.
const MAX_RESTARTS: usize = 10;
const RESTART_WINDOW: Duration = Duration::from_secs(60);
/// While the desktop is unavailable (UAC prompt, lock screen), keep retrying this long.
const RESTART_PATIENCE: Duration = Duration::from_secs(30);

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

fn restart_encoder(
    cfg: &Config,
    path: CapturePath,
    log: &Log,
    restarts: &mut Restarts,
) -> Result<(Encoder, EncodedFrame, CapturePath), String> {
    if !restarts.allow() {
        return Err(format!("screen capture failed {MAX_RESTARTS} times in a minute (see the [ffmpeg] lines)"));
    }
    let since = Instant::now();
    loop {
        // Try the path that worked first; if the screen setup changed, try all of them.
        match start_encoder(cfg, Some(path), log).or_else(|_| start_encoder(cfg, None, log)) {
            Ok(r) => return Ok(r),
            Err(e) if since.elapsed() > RESTART_PATIENCE => return Err(format!("screen capture could not restart: {e}")),
            Err(_) => thread::sleep(Duration::from_secs(1)),
        }
    }
}

fn send_failed(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            "the phone stopped receiving for 15 s (Wi-Fi dropped out, or the phone app froze)".into()
        }
        _ => format!("connection to the phone lost while sending: {e}"),
    }
}

fn send_frame(ch: &mut TlsChannel, frame: &EncodedFrame, epoch: Instant) -> io::Result<()> {
    let kind = if frame.keyframe { protocol::TYPE_KEYFRAME } else { protocol::TYPE_VIDEO };
    ch.send(&protocol::encode_message(kind, now_us(epoch), &frame.data))
}

fn now_us(epoch: Instant) -> u64 {
    epoch.elapsed().as_micros() as u64
}

/// Which disallowed route `ip` came through, if any.
fn route_refused(ip: std::net::IpAddr, routes: Routes) -> Option<&'static str> {
    if ip.is_loopback() {
        return None;
    }
    if reach::is_tailscale(ip) {
        return (!routes.tailscale).then_some("Tailscale");
    }
    if reach::is_private(ip) {
        return (!routes.lan).then_some("home Wi-Fi");
    }
    (!routes.internet).then_some("internet")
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
fn lan_ip() -> Option<std::net::IpAddr> {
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
    fn routes_are_enforced_by_source_address() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        let only_ts = Routes { lan: false, tailscale: true, internet: false };
        assert_eq!(route_refused(ip("192.168.1.3"), only_ts), Some("home Wi-Fi"));
        assert_eq!(route_refused(ip("100.97.1.2"), only_ts), None);
        assert_eq!(route_refused(ip("49.36.1.1"), only_ts), Some("internet"));
        assert_eq!(route_refused(ip("127.0.0.1"), only_ts), None);
        assert_eq!(route_refused(ip("49.36.1.1"), Routes::default()), None);
    }
}
