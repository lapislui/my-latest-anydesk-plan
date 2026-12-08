//! Phase 1 host: waits for the Android app on the LAN, then streams the screen to it.

mod config;
mod encoder;
mod flv;
mod protocol;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use config::{CapturePath, Config};
use encoder::Encoder;
use flv::EncodedFrame;

/// How long to wait for ffmpeg's first frame before trying the next capture path.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(6);
/// If no frame arrives for this long mid-stream, the encoder is treated as dead.
const STALL_TIMEOUT: Duration = Duration::from_secs(3);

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

    let listener = match TcpListener::bind(("0.0.0.0", cfg.port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: cannot listen on port {}: {e}", cfg.port);
            std::process::exit(1);
        }
    };

    println!("[host] listening on port {}", cfg.port);
    match lan_ip() {
        Some(ip) => println!("[host] in the phone app, enter: {ip}:{}", cfg.port),
        None => println!("[host] could not detect this PC's LAN address; run 'ipconfig' to find it"),
    }
    println!(
        "[host] settings: {} Mbit/s, {} fps, display {}, capture path {}",
        cfg.bitrate_mbps, cfg.fps, cfg.display, cfg.path
    );

    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_else(|_| "?".into());
                println!("[host] phone connected from {peer}");
                match serve_client(stream, &cfg) {
                    Ok(()) => println!("[host] phone {peer} disconnected"),
                    Err(e) => eprintln!("[host] session with {peer} ended: {e}"),
                }
                println!("[host] waiting for the next connection");
            }
            Err(e) => eprintln!("[host] failed to accept a connection: {e}"),
        }
    }
}

fn serve_client(stream: TcpStream, cfg: &Config) -> Result<(), String> {
    stream.set_nodelay(true).map_err(|e| format!("set_nodelay: {e}"))?;
    let reader = stream.try_clone().map_err(|e| format!("clone socket: {e}"))?;
    let writer = Arc::new(Mutex::new(stream));
    let epoch = Instant::now();
    let alive = Arc::new(AtomicBool::new(true));

    send(&writer, &protocol::handshake())?;
    spawn_ping_responder(reader, Arc::clone(&writer), Arc::clone(&alive), epoch);

    let (encoder, first) = start_encoder(cfg)?;
    send_frame(&writer, &first, epoch)?;

    let mut stats = Stats::new();
    stats.add(&first);
    while alive.load(Ordering::Relaxed) {
        match encoder.frames.recv_timeout(STALL_TIMEOUT) {
            Ok(frame) => {
                if let Err(e) = send_frame(&writer, &frame, epoch) {
                    alive.store(false, Ordering::Relaxed);
                    // A write error here is the normal way a disconnect shows up.
                    return if alive_check_is_disconnect(&e) { Ok(()) } else { Err(e) };
                }
                stats.add(&frame);
                stats.maybe_print();
            }
            Err(RecvTimeoutError::Timeout) => {
                if alive.load(Ordering::Relaxed) {
                    return Err("encoder stalled: no frames for 3 s (see [ffmpeg] lines above)".into());
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err("ffmpeg stopped (see [ffmpeg] lines above)".into());
            }
        }
    }
    drop(encoder);
    Ok(())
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

fn spawn_ping_responder(mut reader: TcpStream, writer: Arc<Mutex<TcpStream>>, alive: Arc<AtomicBool>, epoch: Instant) {
    thread::spawn(move || {
        let mut buf = [0u8; protocol::PING_LEN];
        while reader.read_exact(&mut buf).is_ok() {
            if let Some(phone_time) = protocol::parse_ping(&buf) {
                let msg = protocol::encode_message(protocol::FLAG_PONG, now_us(epoch), &phone_time);
                if send(&writer, &msg).is_err() {
                    break;
                }
            }
        }
        // Phone closed the socket: stop streaming.
        alive.store(false, Ordering::Relaxed);
        let _ = reader.shutdown(Shutdown::Both);
    });
}

fn send_frame(writer: &Arc<Mutex<TcpStream>>, frame: &EncodedFrame, epoch: Instant) -> Result<(), String> {
    let flags = if frame.keyframe { protocol::FLAG_KEYFRAME } else { 0 };
    send(writer, &protocol::encode_message(flags, now_us(epoch), &frame.data))
}

fn send(writer: &Arc<Mutex<TcpStream>>, bytes: &[u8]) -> Result<(), String> {
    let mut s = writer.lock().map_err(|_| "socket lock poisoned".to_string())?;
    s.write_all(bytes).map_err(|e| format!("send failed: {e}"))
}

fn alive_check_is_disconnect(err: &str) -> bool {
    err.starts_with("send failed")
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
