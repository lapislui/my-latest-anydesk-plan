//! Runs ffmpeg to capture the screen (DXGI Desktop Duplication via the `ddagrab` filter) and
//! encode it on an NVIDIA, Intel or AMD graphics chip, or on the processor, then streams the
//! encoded frames back through a channel. `ways` decides what to try on this PC.
//!
//! ffmpeg is a stepping stone; a later phase replaces it with native capture and encoder calls.

use std::fmt;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::Arc;
use std::thread;

use crate::config::{CapturePath, Chip, Codec, Config};
use crate::displays::{self, Rect};
use crate::flv::{EncodedFrame, FlvReader};
use crate::Log;

pub struct Encoder {
    child: Child,
    pub frames: Receiver<EncodedFrame>,
}

impl Encoder {
    /// Starts ffmpeg.
    pub fn start(cfg: &Config, way: Way, log: Log) -> Result<Encoder, String> {
        let args = ffmpeg_args(cfg, way);
        let exe = resolve_ffmpeg(&cfg.ffmpeg);
        log(format!("starting ffmpeg ({way})"));
        let mut cmd = Command::new(&exe);
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000; // no console window from the PC app
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "could not start ffmpeg at '{}': {e}. Put ffmpeg.exe next to this program, \
                 add it to PATH, or set its path in settings (--ffmpeg <path>)",
                exe.display()
            )
        })?;

        let stderr = child.stderr.take().expect("stderr is piped");
        let err_log = Arc::clone(&log);
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                err_log(format!("[ffmpeg] {line}"));
            }
        });

        let stdout = child.stdout.take().expect("stdout is piped");
        // Two frames of slack: enough to absorb jitter without building visible delay.
        let (tx, rx) = sync_channel::<EncodedFrame>(2);
        thread::spawn(move || {
            let mut reader = match FlvReader::new(BufReader::with_capacity(1 << 20, stdout)) {
                Ok(r) => r,
                Err(e) => {
                    log(format!("ffmpeg produced no usable output: {e}"));
                    return;
                }
            };
            loop {
                match reader.next_frame() {
                    Ok(Some(frame)) => {
                        if tx.send(frame).is_err() {
                            return; // client gone, encoder being stopped
                        }
                    }
                    Ok(None) => {
                        log("ffmpeg stream ended".into());
                        return;
                    }
                    Err(e) => {
                        log(format!("error reading ffmpeg output: {e}"));
                        return;
                    }
                }
            }
        });

        Ok(Encoder { child, frames: rx })
    }
}

/// Uses an ffmpeg.exe shipped next to this program (the PC app bundles one) unless the
/// user named a specific path.
pub fn resolve_ffmpeg(configured: &str) -> PathBuf {
    if configured == "ffmpeg" || configured.is_empty() {
        let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            let bundled = dir.join(name);
            if bundled.is_file() {
                return bundled;
            }
        }
        return PathBuf::from("ffmpeg");
    }
    PathBuf::from(configured)
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The slow mode's limits. Compressing on the processor at full size and speed would leave nothing
/// for the programs the user came for.
const PROCESSOR_FPS: u32 = 30;
/// Shrinks the picture to at most 1920x1080 and to even sizes, which H.264 needs.
const PROCESSOR_SCALE: &str = "scale=w='min(1920,iw)':h='min(1080,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=fast_bilinear,format=yuv420p";

/// One way to get video out of this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Way {
    /// Never `Auto`.
    pub path: CapturePath,
    pub chip: Chip,
    pub codec: Codec,
}

impl Way {
    pub fn is_hardware(&self) -> bool {
        self.chip != Chip::Processor
    }
}

impl fmt::Display for Way {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}, {} path", self.chip, self.codec.label(), self.path)
    }
}

/// Every way worth trying on this PC, best first.
pub fn ways(cfg: &Config) -> Vec<Way> {
    ways_with(cfg, &chips(&displays::vendors()))
}

/// The chips that can encode, from the PCI vendor numbers of the graphics cards. NVIDIA goes
/// first; otherwise the card that drives the screen, because the direct path works there.
fn chips(vendors: &[u32]) -> Vec<Chip> {
    if vendors.is_empty() {
        return vec![Chip::Nvidia, Chip::Intel, Chip::Amd]; // couldn't look: try them all
    }
    let mut found = Vec::new();
    for v in vendors {
        let chip = match v {
            0x10DE => Chip::Nvidia,
            0x8086 => Chip::Intel,
            0x1002 | 0x1022 => Chip::Amd,
            _ => continue, // virtual screens, Windows' software renderer
        };
        if !found.contains(&chip) {
            found.push(chip);
        }
    }
    found.sort_by_key(|c| *c != Chip::Nvidia); // stable: the others keep their order
    found
}

fn ways_with(cfg: &Config, present: &[Chip]) -> Vec<Way> {
    let chips = match &cfg.encoder {
        Some(Chip::Processor) => &[],
        Some(chosen) => std::slice::from_ref(chosen),
        None => present,
    };
    let paths: &[CapturePath] = match cfg.path {
        CapturePath::Auto => &[CapturePath::Direct, CapturePath::Copy],
        CapturePath::Direct => &[CapturePath::Direct],
        CapturePath::Copy => &[CapturePath::Copy],
        CapturePath::Software => &[],
    };
    // Older chips can't do H.265; H.264 on the same chip still beats the processor.
    let codecs: &[Codec] = match cfg.codec {
        Codec::H264 => &[Codec::H264],
        Codec::Hevc => &[Codec::Hevc, Codec::H264],
    };
    let mut out = Vec::new();
    for &codec in codecs {
        for &chip in chips {
            out.extend(paths.iter().map(|&path| Way { path, chip, codec }));
        }
    }
    let slow = |path| Way { path, chip: Chip::Processor, codec: Codec::H264 };
    if cfg.path != CapturePath::Software {
        out.push(slow(CapturePath::Copy));
    }
    out.push(slow(CapturePath::Software));
    out
}

/// Builds the ffmpeg command line. Kept separate so it can be unit-tested and printed.
pub fn ffmpeg_args(cfg: &Config, way: Way) -> Vec<String> {
    let fps = if way.is_hardware() { cfg.fps } else { cfg.fps.min(PROCESSOR_FPS) };
    let mut args = strings(&["-hide_banner", "-loglevel", "warning"]);
    if way.path == CapturePath::Software {
        args.extend(gdi_input(fps, displays::list().get(cfg.display as usize).copied().unwrap_or_else(displays::primary)));
    } else {
        let filter = duplication_filter(cfg.display, fps, way);
        args.extend(strings(&["-fflags", "nobuffer", "-flags", "low_delay", "-filter_complex", &filter]));
    }
    args.extend(encoder_args(way, cfg.bitrate_mbps, fps));
    args.extend(strings(&["-flush_packets", "1", "-f", "flv", "pipe:1"]));
    args
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

/// Desktop Duplication, and whatever the encoder needs done to its BGRA textures.
fn duplication_filter(display: u32, fps: u32, way: Way) -> String {
    let capture = format!("ddagrab=output_idx={display}:framerate={fps}:draw_mouse=1");
    match (way.path, way.chip) {
        (_, Chip::Processor) => format!("{capture},hwdownload,format=bgra,{PROCESSOR_SCALE}"),
        // Copy to system memory, convert to NV12, then upload to the encoder. Works when the
        // screen is on a different GPU than the encoder (hybrid-graphics laptops).
        (CapturePath::Copy, _) => format!("{capture},hwdownload,format=bgra,format=nv12"),
        // Quick Sync takes only its own surfaces, and H.264 only from NV12.
        (_, Chip::Intel) => format!("{capture},hwmap=derive_device=qsv,format=qsv,vpp_qsv=format=nv12:async_depth=1"),
        // NVENC and AMF take the textures as they are.
        (_, Chip::Nvidia | Chip::Amd) => capture,
    }
}

/// GDI capture of one monitor. If they can't be listed that is the primary one, where direct
/// touch then goes too.
fn gdi_input(fps: u32, m: Rect) -> Vec<String> {
    let mut args = strings(&["-f", "gdigrab", "-framerate", &fps.to_string()]);
    args.extend(strings(&["-offset_x", &m.x.to_string(), "-offset_y", &m.y.to_string()]));
    args.extend(strings(&["-video_size", &format!("{}x{}", m.w, m.h)]));
    args.extend(strings(&["-i", "desktop", "-vf", PROCESSOR_SCALE]));
    args
}

fn encoder_args(way: Way, mbps: u32, fps: u32) -> Vec<String> {
    // Every encoder is told to hand out each frame before it takes the next one.
    let (name, low_latency): (&str, &[&str]) = match (way.chip, way.codec) {
        (Chip::Nvidia, Codec::H264) => ("h264_nvenc", NVENC),
        (Chip::Nvidia, Codec::Hevc) => ("hevc_nvenc", NVENC),
        (Chip::Intel, Codec::H264) => ("h264_qsv", QSV),
        (Chip::Intel, Codec::Hevc) => ("hevc_qsv", QSV),
        (Chip::Amd, Codec::H264) => ("h264_amf", AMF),
        (Chip::Amd, Codec::Hevc) => ("hevc_amf", AMF),
        (Chip::Processor, _) => ("libx264", &["-preset", "ultrafast", "-tune", "zerolatency"]),
    };
    let mut args = strings(&["-c:v", name]);
    args.extend(strings(low_latency));
    let bitrate = format!("{mbps}M");
    // VBV of about one frame keeps every frame small, which is what keeps latency low.
    let vbv = format!("{}k", (mbps * 1000 / fps).max(1));
    let gop = (fps * 2).to_string(); // a keyframe every 2 s so a reconnect recovers fast
    args.extend(strings(&["-b:v", &bitrate, "-maxrate", &bitrate, "-bufsize", &vbv, "-bf", "0", "-g", &gop]));
    if way.is_hardware() {
        let profile = if way.codec == Codec::Hevc { "main" } else { "high" };
        args.extend(strings(&["-profile:v", profile]));
    }
    args
}

const NVENC: &[&str] = &["-preset", "p1", "-tune", "ull", "-zerolatency", "1", "-delay", "0", "-rc", "cbr"];
/// Constant bitrate follows from the maximum being the same as the target.
const QSV: &[&str] = &["-preset", "veryfast", "-async_depth", "1", "-low_delay_brc", "1"];
const AMF: &[&str] = &["-usage", "ultralowlatency", "-quality", "speed", "-latency", "1", "-async_depth", "1", "-rc", "cbr", "-filler_data", "0"];

#[cfg(test)]
mod tests {
    use super::*;

    fn way(path: CapturePath, chip: Chip, codec: Codec) -> Way {
        Way { path, chip, codec }
    }

    fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
        &args[args.iter().position(|a| a == flag).unwrap() + 1]
    }

    #[test]
    fn nvidia_commands_stay_as_tested() {
        let expect = |filter: &str| {
            format!(
                "-hide_banner -loglevel warning -fflags nobuffer -flags low_delay -filter_complex {filter} -c:v h264_nvenc \
                 -preset p1 -tune ull -zerolatency 1 -delay 0 -rc cbr -b:v 20M -maxrate 20M -bufsize 333k -bf 0 -g 120 \
                 -profile:v high -flush_packets 1 -f flv pipe:1"
            )
        };
        let args = |path| ffmpeg_args(&Config::default(), way(path, Chip::Nvidia, Codec::H264)).join(" ");
        let capture = "ddagrab=output_idx=0:framerate=60:draw_mouse=1";
        assert_eq!(args(CapturePath::Direct), expect(capture));
        assert_eq!(args(CapturePath::Copy), expect(&format!("{capture},hwdownload,format=bgra,format=nv12")));
    }

    #[test]
    fn hevc_uses_the_main_profile() {
        for (chip, name) in [(Chip::Nvidia, "hevc_nvenc"), (Chip::Intel, "hevc_qsv"), (Chip::Amd, "hevc_amf")] {
            let args = ffmpeg_args(&Config::default(), way(CapturePath::Copy, chip, Codec::Hevc));
            assert_eq!((after(&args, "-c:v"), after(&args, "-profile:v")), (name, "main"));
        }
    }

    #[test]
    fn direct_intel_maps_the_texture() {
        let args = ffmpeg_args(&Config::default(), way(CapturePath::Direct, Chip::Intel, Codec::H264));
        assert!(after(&args, "-filter_complex").contains(",hwmap=derive_device=qsv,"));
        assert_eq!(after(&args, "-c:v"), "h264_qsv");
    }

    #[test]
    fn processor_runs_slower_and_needs_no_graphics_card() {
        let cfg = Config { codec: Codec::Hevc, ..Config::default() };
        let args = ffmpeg_args(&cfg, way(CapturePath::Copy, Chip::Processor, Codec::H264));
        assert!(after(&args, "-filter_complex").contains("framerate=30"));
        assert_eq!((after(&args, "-c:v"), after(&args, "-g")), ("libx264", "60"));
        let gdi = gdi_input(30, Rect { x: -1920, y: 0, w: 1920, h: 1080 }).join(" ");
        assert!(gdi.contains("-offset_x -1920 -offset_y 0 -video_size 1920x1080 -i desktop"));
    }

    #[test]
    fn nvidia_first_then_the_card_with_the_screen() {
        assert_eq!(chips(&[0x8086, 0x10DE, 0x1414]), [Chip::Nvidia, Chip::Intel]);
        assert_eq!(chips(&[0x1002, 0x8086, 0x1002]), [Chip::Amd, Chip::Intel]);
        assert_eq!(chips(&[0x1414]), []);
        assert_eq!(chips(&[]).len(), 3);
    }

    #[test]
    fn a_hybrid_laptop_tries_its_nvidia_card_as_before() {
        use CapturePath::*;
        let list = ways_with(&Config::default(), &[Chip::Nvidia, Chip::Intel]);
        let short: Vec<_> = list.iter().map(|w| (w.chip, w.path)).collect();
        assert_eq!(
            short,
            [
                (Chip::Nvidia, Direct),
                (Chip::Nvidia, Copy),
                (Chip::Intel, Direct),
                (Chip::Intel, Copy),
                (Chip::Processor, Copy),
                (Chip::Processor, Software),
            ]
        );
    }

    #[test]
    fn there_is_always_a_way() {
        for path in [CapturePath::Auto, CapturePath::Direct, CapturePath::Copy, CapturePath::Software] {
            for encoder in [None, Some(Chip::Amd), Some(Chip::Processor)] {
                let cfg = Config { path, encoder, codec: Codec::Hevc, ..Config::default() };
                let list = ways_with(&cfg, &[]);
                assert_eq!(list.last(), Some(&way(CapturePath::Software, Chip::Processor, Codec::H264)));
                assert!(list.iter().all(|w| w.is_hardware() || w.codec == Codec::H264));
                assert_eq!(list.iter().any(Way::is_hardware), encoder == Some(Chip::Amd) && path != CapturePath::Software);
            }
        }
    }

    #[test]
    fn an_old_chip_falls_back_to_h264_before_the_processor() {
        let cfg = Config { codec: Codec::Hevc, path: CapturePath::Copy, ..Config::default() };
        let list = ways_with(&cfg, &[Chip::Intel]);
        assert_eq!(list[0], way(CapturePath::Copy, Chip::Intel, Codec::Hevc));
        assert_eq!(list[1], way(CapturePath::Copy, Chip::Intel, Codec::H264));
        assert!(!list[2].is_hardware());
    }
}
