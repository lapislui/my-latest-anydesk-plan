//! Runs as SYSTEM on one desktop of the session at the screen, only while an allowed device is
//! connected. Captures that desktop, applies the device's input, and tells the service which
//! desktop has the screen. Takes orders only from the service, over a pipe nobody else can open.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::pipe::{split_data, Frame, Pipe};
use super::{FromWorker, ServiceConfig, ToWorker};
use crate::config::{Codec, Config};
use crate::desktop::{self, Follower};
use crate::encoder::{Encoder, Way};
use crate::engine::start_encoder;
use crate::flv::EncodedFrame;
use crate::input::Injector;
use crate::wake::{self, Awake};
use crate::{displays, protocol, Log};

/// How often to look which desktop has the screen.
const DESKTOP_CHECK: Duration = Duration::from_millis(15);
const STALL: Duration = Duration::from_secs(3);
/// Pause after capture failed to start, doubled every time up to the limit.
const RETRY: Duration = Duration::from_millis(500);
const RETRY_LIMIT: Duration = Duration::from_secs(8);

/// `normal`: this worker is for the desktop apps run on, not for the protected ones.
pub fn run(pipe_name: &str, normal: bool) -> Result<(), String> {
    let pipe = Arc::new(Pipe::connect(pipe_name).map_err(|e| format!("worker: {e}"))?);
    // SAFETY: plain call; real pixel positions on scaled screens, like the app has.
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let log: Log = {
        let p = Arc::clone(&pipe);
        Arc::new(move |line| {
            let _ = p.send(&FromWorker::Log(line));
        })
    };

    let ours = Arc::new(AtomicBool::new(false)); // our desktop has the screen
    let (video, orders) = channel();
    {
        let (pipe, ours, log) = (Arc::clone(&pipe), Arc::clone(&ours), Arc::clone(&log));
        thread::spawn(move || Video { pipe, ours, log, orders, on: false, cfg: ServiceConfig::default().to_config(), known: None, codec: Codec::H264 }.run());
    }

    let (tx, frames) = channel();
    let reader = Arc::clone(&pipe);
    thread::spawn(move || {
        while let Ok(f) = reader.read(None) {
            if tx.send(f).is_err() {
                break;
            }
        }
    });

    let mut injector = Injector::new();
    let mut follower = Follower::new();
    let mut shown: Option<String> = None;
    let mut next_check = Instant::now();
    loop {
        if Instant::now() >= next_check {
            next_check = Instant::now() + DESKTOP_CHECK;
            let now = desktop::input_desktop().unwrap_or_default();
            if shown.as_ref() != Some(&now) {
                ours.store(!now.is_empty() && (now == desktop::NORMAL) == normal, Ordering::Relaxed);
                follower.follow();
                if pipe.send(&FromWorker::Desktop(now.clone())).is_err() {
                    return Ok(());
                }
                shown = Some(now);
            }
        }
        match frames.recv_timeout(DESKTOP_CHECK) {
            Ok(Frame::Data(d)) => {
                if let Some((_, raw)) = split_data(d).filter(|(_, raw)| raw.len() >= 3) {
                    // Checked on the very desktop this input goes to, so nothing typed can land
                    // on the other kind.
                    if follower.follow_if(|name| (name == desktop::NORMAL) == normal) {
                        injector.handle(&protocol::parse_raw(&raw));
                    }
                }
            }
            Ok(f) => match f.parse::<ToWorker>().map_err(|e| e.to_string())? {
                ToWorker::Video { on, config } => {
                    let monitors = displays::list();
                    injector.set_area(monitors.get(config.display as usize).copied(), displays::virtual_screen());
                    let _ = video.send((on, config));
                }
                ToWorker::Release => {
                    let held = injector.release_all();
                    if !held.is_empty() {
                        crate::input::send(&held);
                    }
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()), // the service ended the session
        }
    }
}

struct Video {
    pipe: Arc<Pipe>,
    ours: Arc<AtomicBool>,
    log: Log,
    orders: Receiver<(bool, ServiceConfig)>,
    on: bool,
    cfg: Config,
    /// How video worked last time.
    known: Option<Way>,
    /// Codec of the running video.
    codec: Codec,
}

impl Video {
    fn run(mut self) {
        let mut encoder: Option<Encoder> = None;
        let mut last_frame = Instant::now();
        let mut retry_at = Instant::now();
        let mut pause = RETRY;
        let mut awake: Option<Awake> = None;
        loop {
            match self.orders.try_recv() {
                Ok((on, config)) => {
                    let cfg = config.to_config();
                    if on != self.on || cfg.display != self.cfg.display {
                        encoder = None; // starts again below, with a keyframe
                        retry_at = Instant::now();
                    }
                    if cfg.encoder != self.cfg.encoder || cfg.codec != self.cfg.codec {
                        self.known = None;
                    }
                    (self.on, self.cfg) = (on, cfg);
                    continue; // only the newest order counts
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => return,
            }
            if !self.on || !self.ours.load(Ordering::Relaxed) {
                encoder = None;
                awake = None;
                pause = RETRY;
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            awake.get_or_insert_with(Awake::start);
            let Some(e) = &encoder else {
                if Instant::now() < retry_at {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                match self.start() {
                    Ok((e, first)) => {
                        let count = displays::list().len().max(1) as u32;
                        let info = protocol::stream_info(self.codec.name(), self.cfg.display, count, "off");
                        if self.send(protocol::TYPE_STREAM_INFO, &info).is_err() || self.frame(&first).is_err() {
                            return;
                        }
                        last_frame = Instant::now();
                        pause = RETRY;
                        encoder = Some(e);
                    }
                    Err(e) => {
                        (self.log)(format!("protected desktop: {e}"));
                        retry_at = Instant::now() + pause;
                        pause = (pause * 2).min(RETRY_LIMIT);
                    }
                }
                continue;
            };
            match e.frames.recv_timeout(Duration::from_millis(5)) {
                Ok(f) => {
                    last_frame = Instant::now();
                    if self.frame(&f).is_err() {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) if last_frame.elapsed() < STALL => {}
                Err(_) => {
                    encoder = None;
                    retry_at = Instant::now() + Duration::from_millis(100);
                }
            }
        }
    }

    fn start(&mut self) -> Result<(Encoder, EncodedFrame), String> {
        wake::wake_screen(&self.log);
        if self.cfg.display as usize >= displays::list().len().max(1) {
            self.cfg.display = 0;
        }
        // If it fails now, everything gets a try next time.
        let known = self.known.take();
        let (e, first, way) = start_encoder(&self.cfg, known, &self.log)?;
        self.known = Some(way);
        self.codec = way.codec;
        Ok((e, first))
    }

    fn frame(&self, f: &EncodedFrame) -> std::io::Result<()> {
        self.send(if f.keyframe { protocol::TYPE_KEYFRAME } else { protocol::TYPE_VIDEO }, &f.data)
    }

    /// The service fills in the time.
    fn send(&self, kind: u8, payload: &[u8]) -> std::io::Result<()> {
        self.pipe.send_data(0, &protocol::encode_message(kind, 0, payload))
    }
}

