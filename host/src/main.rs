//! Remote Play host: accepts only paired phones over TLS 1.3, then streams the screen.

mod config;
mod encoder;
mod firewall;
mod flv;
mod identity;
mod pairing;
mod protocol;
mod tls;

use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use config::{CapturePath, Config};
use encoder::Encoder;
use flv::EncodedFrame;
use identity::{HostIdentity, PairedDevices};
use pairing::PairingWindow;
use rustls::ServerConfig;
use tls::TlsChannel;

/// How long to wait for ffmpeg's first frame before trying the next capture path.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(6);
/// If no frame arrives for this long mid-stream, the encoder is treated as dead.
const STALL_TIMEOUT: Duration = Duration::from_secs(3);
/// A connecting device must finish TLS and say who it is within this time.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// If the phone stops reading for this long, drop it.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Pause after a rejected device, which slows down anyone guessing.
const REJECT_DELAY: Duration = Duration::from_secs(1);

fn main() {
    let cfg = match config::parse_args(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("error: {msg}\n");
            }
            eprint!("{}", config::USAGE);
            std::process::exit(if msg.is_empty() { 0 } else { 2 });
        }
    };

    if cfg.setup_firewall {
        // Elevated copy started by firewall::ensure.
        match firewall::install(cfg.port) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("firewall setup failed: {e}");
                std::process::exit(1);
            }
        }
    }

    if let Err(e) = run(cfg) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(cfg: Config) -> Result<(), String> {
    let dir = identity::data_dir();
    let id = HostIdentity::load_or_create(&dir).map_err(|e| format!("host identity in {}: {e}", dir.display()))?;
    let mut devices = PairedDevices::load(&dir).map_err(|e| format!("paired phones list: {e}"))?;

    if cfg.unpair_all {
        devices.clear().map_err(|e| format!("could not clear paired phones: {e}"))?;
        println!("[host] all phones unpaired; run with --pair to pair again");
        return Ok(());
    }

    let tls_cfg = tls::server_config(&id)?;
    if !cfg.no_firewall {
        firewall::ensure(cfg.port);
    }

    let listener = TcpListener::bind(("0.0.0.0", cfg.port)).map_err(|e| format!("cannot listen on port {}: {e}", cfg.port))?;
    let address = match lan_ip() {
        Some(ip) => format!("{ip}:{}", cfg.port),
        None => {
            println!("[host] could not detect this PC's LAN address; run 'ipconfig' to find it");
            format!("0.0.0.0:{}", cfg.port)
        }
    };

    println!("[host] listening on {address} (TLS 1.3, paired phones only)");
    println!("[host] host key fingerprint {}…", &id.fingerprint()[..16]);
    println!(
        "[host] settings: {} Mbit/s, {} fps, display {}, capture path {}",
        cfg.bitrate_mbps, cfg.fps, cfg.display, cfg.path
    );

    let mut window = None;
    if cfg.pair || devices.len() == 0 {
        window = Some(open_pairing(&address, &id)?);
    } else {
        println!("[host] {} paired phone(s). To pair another, restart with --pair", devices.len());
    }

    for conn in listener.incoming() {
        let stream = match conn {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[host] failed to accept a connection: {e}");
                continue;
            }
        };
        let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_else(|_| "?".into());
        match admit(stream, &tls_cfg, &mut devices, &mut window) {
            Ok(Some((ch, name))) => {
                println!("[host] {name} connected from {peer}");
                match serve(ch, &cfg) {
                    Ok(()) => println!("[host] {name} disconnected"),
                    Err(e) => eprintln!("[host] session with {name} ended: {e}"),
                }
                println!("[host] waiting for the next connection");
            }
            Ok(None) => {}
            Err(e) => eprintln!("[host] rejected connection from {peer}: {e}"),
        }
    }
    Ok(())
}

fn open_pairing(address: &str, id: &HostIdentity) -> Result<PairingWindow, String> {
    let w = PairingWindow::open()?;
    let host_name = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "PC".into());
    let link = w.link(address, &id.fingerprint(), &host_name);
    println!("\n[host] PAIRING OPEN for 5 minutes. In the phone app tap 'Pair with PC' and scan:\n");
    match pairing::qr_for_console(&link) {
        Ok(qr) => println!("{qr}"),
        Err(e) => eprintln!("[host] could not draw QR code: {e}"),
    }
    println!("[host] or paste this link in the app:\n{link}\n");
    Ok(w)
}

/// TLS handshake + hello. Returns the channel and the phone's name if it may stream.
fn admit(
    stream: TcpStream,
    tls_cfg: &Arc<ServerConfig>,
    devices: &mut PairedDevices,
    window: &mut Option<PairingWindow>,
) -> Result<Option<(TlsChannel, String)>, String> {
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT)).map_err(|e| e.to_string())?;
    let mut ch = TlsChannel::accept(stream, Arc::clone(tls_cfg)).map_err(|e| format!("TLS handshake failed: {e}"))?;

    let (status, name) = read_hello(&mut ch, devices, window)?;
    ch.send(&protocol::reply(status)).map_err(|e| format!("reply failed: {e}"))?;
    if status != protocol::STATUS_OK {
        ch.close();
        thread::sleep(REJECT_DELAY);
        let why = match status {
            protocol::STATUS_UNKNOWN_DEVICE => "not a paired phone (run the host with --pair to add it)",
            protocol::STATUS_NOT_PAIRING => "tried to pair, but pairing is closed (run the host with --pair)",
            protocol::STATUS_BAD_CODE => "wrong or expired pairing code",
            _ => "malformed request",
        };
        return Err(why.into());
    }
    ch.socket().set_read_timeout(None).map_err(|e| e.to_string())?;
    Ok(Some((ch, name)))
}

fn read_hello(
    ch: &mut TlsChannel,
    devices: &mut PairedDevices,
    window: &mut Option<PairingWindow>,
) -> Result<(u8, String), String> {
    let io = |e: std::io::Error| format!("hello: {e}");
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

            let Some(w) = window.as_ref().filter(|w| w.is_open()) else {
                return Ok((protocol::STATUS_NOT_PAIRING, String::new()));
            };
            if !w.matches(&secret) {
                return Ok((protocol::STATUS_BAD_CODE, String::new()));
            }
            if token.iter().all(|b| *b == 0) {
                return Ok((protocol::STATUS_BAD_REQUEST, String::new()));
            }
            devices.add(&token, &name).map_err(|e| format!("could not save paired phone: {e}"))?;
            *window = None; // single use
            println!("[host] paired with {name}; pairing is now closed");
            Ok((protocol::STATUS_OK, name))
        }
        _ => Ok((protocol::STATUS_BAD_REQUEST, String::new())),
    }
}

fn serve(mut ch: TlsChannel, cfg: &Config) -> Result<(), String> {
    let epoch = Instant::now();
    let (encoder, first) = start_encoder(cfg)?;
    if send_frame(&mut ch, &first, epoch).is_err() {
        return Ok(());
    }

    let mut inbox = Vec::new();
    let mut stats = Stats::new();
    stats.add(&first);
    loop {
        match encoder.frames.recv_timeout(STALL_TIMEOUT) {
            Ok(frame) => {
                if send_frame(&mut ch, &frame, epoch).is_err() {
                    return Ok(()); // phone went away
                }
                stats.add(&frame);
                stats.maybe_print();
            }
            Err(RecvTimeoutError::Timeout) => {
                return Err("encoder stalled: no frames for 3 s (see [ffmpeg] lines above)".into());
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err("ffmpeg stopped (see [ffmpeg] lines above)".into());
            }
        }

        match ch.poll_read(&mut inbox) {
            Ok(true) => {}
            Ok(false) | Err(_) => return Ok(()),
        }
        for phone_time in protocol::drain_pings(&mut inbox) {
            let pong = protocol::encode_message(protocol::FLAG_PONG, now_us(epoch), &phone_time);
            if ch.send(&pong).is_err() {
                return Ok(());
            }
        }
    }
}

/// Tries each capture path in turn and returns the first that produces a frame.
fn start_encoder(cfg: &Config) -> Result<(Encoder, EncodedFrame), String> {
    let paths: &[CapturePath] = match cfg.path {
        CapturePath::Auto => &[CapturePath::Direct, CapturePath::Copy],
        CapturePath::Direct => &[CapturePath::Direct],
        CapturePath::Copy => &[CapturePath::Copy],
    };
    for (i, path) in paths.iter().enumerate() {
        let enc = Encoder::start(cfg, *path)?;
        match enc.frames.recv_timeout(FIRST_FRAME_TIMEOUT) {
            Ok(frame) => {
                println!("[host] streaming using the {path} capture path");
                return Ok((enc, frame));
            }
            Err(_) if i + 1 < paths.len() => {
                println!("[host] no frames from the {path} path; trying the next one");
            }
            Err(_) => {}
        }
    }
    Err("no capture path produced video. Check the [ffmpeg] errors above; \
         'ddagrab' needs ffmpeg 6.0+ and 'h264_nvenc' needs an NVIDIA driver"
        .into())
}

fn send_frame(ch: &mut TlsChannel, frame: &EncodedFrame, epoch: Instant) -> std::io::Result<()> {
    let flags = if frame.keyframe { protocol::FLAG_KEYFRAME } else { 0 };
    ch.send(&protocol::encode_message(flags, now_us(epoch), &frame.data))
}

fn now_us(epoch: Instant) -> u64 {
    epoch.elapsed().as_micros() as u64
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
    fn maybe_print(&mut self) {
        let secs = self.since.elapsed().as_secs_f64();
        if secs >= 5.0 {
            println!(
                "[host] {:.1} fps, {:.1} Mbit/s",
                self.frames as f64 / secs,
                self.bytes as f64 * 8.0 / secs / 1e6
            );
            *self = Stats::new();
        }
    }
}
