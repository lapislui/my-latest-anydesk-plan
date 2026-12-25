//! Runs the real ffmpeg.exe, so it needs RPH_FFMPEG (its path) and does nothing without. GitHub's
//! machines have no graphics card: the processor path is tested for real there, and for the
//! graphics chips only that ffmpeg takes every option we give it.
#![cfg(windows)]

use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use rph_host::config::{CapturePath, Chip, Codec};
use rph_host::encoder::{self, Encoder, Way};
use rph_host::wake::{self, Screen};
use rph_host::{displays, Config, Log};

fn ffmpeg() -> Option<String> {
    std::env::var("RPH_FFMPEG").ok()
}

fn note(s: &str) {
    println!("::notice title=video test::{}", s.replace('\n', "%0A"));
}

/// Runs ffmpeg for a moment and returns what it complained about.
fn complaints(args: &[String]) -> String {
    let mut child = Command::new(ffmpeg().unwrap()).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    String::from_utf8_lossy(&child.wait_with_output().unwrap().stderr).into_owned()
}

/// ffmpeg didn't understand the command, as opposed to not finding the graphics card.
fn misunderstood(log: &str) -> bool {
    ["Unrecognized option", "Error setting option", "Option not found", "Undefined constant", "Unable to parse", "No such filter", "Unknown encoder", "has not been used", "Error applying option"]
        .iter()
        .any(|s| log.contains(s))
}

/// The encoder part of a command, fed with a test picture instead of the screen.
fn on_test_picture(args: &[String]) -> Vec<String> {
    let encoder = args.iter().position(|a| a == "-c:v").unwrap();
    let mut out: Vec<String> = "-hide_banner -loglevel warning -f lavfi -i testsrc2=size=1280x720:rate=60 -frames:v 30 -pix_fmt nv12".split(' ').map(String::from).collect();
    out.extend_from_slice(&args[encoder..]);
    out
}

#[test]
fn ffmpeg_understands_every_command() {
    if ffmpeg().is_none() {
        return;
    }
    let cfg = Config::default();
    for chip in [Chip::Nvidia, Chip::Intel, Chip::Amd] {
        for codec in [Codec::H264, Codec::Hevc] {
            for path in [CapturePath::Direct, CapturePath::Copy] {
                let args = encoder::ffmpeg_args(&cfg, Way { path, chip, codec });
                let whole = complaints(&args);
                assert!(!misunderstood(&whole), "{args:?}\n{whole}");
                let encoding = complaints(&on_test_picture(&args));
                assert!(!misunderstood(&encoding), "{args:?}\n{encoding}");
                if path == CapturePath::Direct && codec == Codec::H264 {
                    note(&format!("{chip}, whole command:\n{whole}\nencoder alone:\n{encoding}"));
                }
            }
        }
        // The check itself must notice a wrong option.
        let mut wrong = on_test_picture(&encoder::ffmpeg_args(&cfg, Way { path: CapturePath::Copy, chip, codec: Codec::H264 }));
        let at = wrong.iter().position(|a| a == "-profile:v").unwrap();
        wrong[at + 1] = "nonsense".into();
        let log = complaints(&wrong);
        assert!(misunderstood(&log), "{chip}: {log}");
    }
}

#[test]
fn a_pc_without_a_graphics_card_still_streams() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let log: Log = Arc::new(|l| println!("{l}"));
    let cfg = Config { ffmpeg, bitrate_mbps: 8, ..Config::default() };
    note(&format!("graphics cards {:04x?}, monitors {:?}, tries {:?}", displays::vendors(), displays::list(), encoder::ways(&cfg)));
    let slow: Vec<Way> = encoder::ways(&cfg).into_iter().filter(|w| !w.is_hardware()).collect();
    assert_eq!(slow.len(), 2);
    let mut worked = Vec::new();
    for way in slow {
        let start = Instant::now();
        let enc = Encoder::start(&cfg, way, Arc::clone(&log)).unwrap();
        let Ok(first) = enc.frames.recv_timeout(Duration::from_secs(6)) else {
            note(&format!("no video from {way}"));
            continue;
        };
        let after = start.elapsed();
        assert!(first.keyframe && first.data.starts_with(&[0, 0, 0, 1]));
        let (from, mut frames) = (Instant::now(), 0);
        while from.elapsed() < Duration::from_secs(3) && enc.frames.recv_timeout(Duration::from_secs(1)).is_ok() {
            frames += 1;
        }
        note(&format!("{way}: first frame after {} ms, then {:.0} fps", after.as_millis(), frames as f64 / from.elapsed().as_secs_f64()));
        assert!(frames >= 30, "{way}: only {frames} frames in 3 s");
        worked.push(way);
    }
    assert!(!worked.is_empty());
}

#[test]
fn a_sleeping_monitor_wakes_up() {
    if ffmpeg().is_none() {
        return;
    }
    // Several rounds: turning a monitor off and on is all about timing.
    for _ in 0..5 {
        off_and_on();
    }
}

fn off_and_on() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SC_MONITORPOWER, SMTO_ABORTIFHUNG, WM_SYSCOMMAND};
    let before = wake::screen();
    // From another thread, to watch the monitor meanwhile. Every window gets the message, and each
    // turns the monitor off once more.
    let turning_off = std::thread::spawn(|| unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER as usize, 2, SMTO_ABORTIFHUNG, 1000, std::ptr::null_mut()) });
    let start = Instant::now();
    while wake::screen() != Screen::Off && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    turning_off.join().unwrap();
    if wake::screen() != Screen::Off {
        note(&format!("wake test skipped: this machine doesn't turn its monitor off (state {before:?})"));
        return;
    }
    let (tx, rx) = mpsc::channel();
    let log: Log = Arc::new(move |l| {
        let _ = tx.send(l);
    });
    let start = Instant::now();
    wake::wake_screen(&log);
    drop(log);
    println!("monitor {:?} after {} ms: {:?}", wake::screen(), start.elapsed().as_millis(), rx.iter().collect::<Vec<_>>());
    assert_eq!(wake::screen(), Screen::On);
}
