//! Runs ffmpeg to capture the screen (DXGI Desktop Duplication via the `ddagrab` filter) and
//! encode it with NVENC, then streams the encoded frames back through a channel.
//!
//! ffmpeg is a stepping stone; a later phase replaces it with native capture + NVENC calls.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::Arc;
use std::thread;

use crate::config::{CapturePath, Codec, Config};
use crate::displays::{self, Rect};
use crate::flv::{EncodedFrame, FlvReader};
use crate::Log;

pub struct Encoder {
    child: Child,
    pub frames: Receiver<EncodedFrame>,
}

impl Encoder {
    /// Starts ffmpeg for one capture path (`Direct` or `Copy`, never `Auto`).
    pub fn start(cfg: &Config, path: CapturePath, log: Log) -> Result<Encoder, String> {
        let args = ffmpeg_args(cfg, path);
        let exe = resolve_ffmpeg(&cfg.ffmpeg);
        log(format!("starting ffmpeg ({path} path)"));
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

/// Builds the ffmpeg command line. Kept separate so it can be unit-tested and printed.
pub fn ffmpeg_args(cfg: &Config, path: CapturePath) -> Vec<String> {
    let capture = format!("ddagrab=output_idx={}:framerate={}:draw_mouse=1", cfg.display, cfg.fps);
    let filter = match path {
        CapturePath::Software => return software_args(cfg, displays::list().get(cfg.display as usize).copied()),
        // GPU textures go straight to NVENC.
        CapturePath::Direct | CapturePath::Auto => capture,
        // Copy to system memory, convert to NV12, then upload to NVENC. Works when the
        // screen is on a different GPU than the encoder (hybrid-graphics laptops).
        CapturePath::Copy => format!("{capture},hwdownload,format=bgra,format=nv12"),
    };
    let bitrate = format!("{}M", cfg.bitrate_mbps);
    // VBV of about one frame keeps every frame small, which is what keeps latency low.
    let vbv_kbits = (cfg.bitrate_mbps * 1000 / cfg.fps).max(1);
    let gop = (cfg.fps * 2).to_string(); // a keyframe every 2 s so a reconnect recovers fast
    let (encoder, profile) = match cfg.codec {
        Codec::H264 => ("h264_nvenc", "high"),
        Codec::Hevc => ("hevc_nvenc", "main"),
    };

    [
        "-hide_banner", "-loglevel", "warning",
        "-fflags", "nobuffer", "-flags", "low_delay",
        "-filter_complex", &filter,
        "-c:v", encoder,
        "-preset", "p1", "-tune", "ull",
        "-zerolatency", "1", "-delay", "0",
        "-rc", "cbr", "-b:v", &bitrate, "-maxrate", &bitrate,
        "-bufsize", &format!("{vbv_kbits}k"),
        "-bf", "0", "-g", &gop,
        "-profile:v", profile,
        "-flush_packets", "1",
        "-f", "flv", "pipe:1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// GDI capture of one monitor (None = everything) and H.264 on the processor.
fn software_args(cfg: &Config, monitor: Option<Rect>) -> Vec<String> {
    let bitrate = format!("{}M", cfg.bitrate_mbps);
    let vbv = format!("{}k", (cfg.bitrate_mbps * 1000 / cfg.fps).max(1));
    let gop = (cfg.fps * 2).to_string();
    let fps = cfg.fps.to_string();
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "warning", "-f", "gdigrab", "-framerate", &fps].map(String::from).into();
    if let Some(m) = monitor {
        args.extend(["-offset_x".into(), m.x.to_string(), "-offset_y".into(), m.y.to_string()]);
        args.extend(["-video_size".into(), format!("{}x{}", m.w, m.h)]);
    }
    let rest = [
        "-i", "desktop",
        "-vf", "crop=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p", // H.264 needs even sizes
        "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency",
        "-b:v", &bitrate, "-maxrate", &bitrate, "-bufsize", &vbv,
        "-g", &gop,
        "-flush_packets", "1",
        "-f", "flv", "pipe:1",
    ];
    args.extend(rest.map(String::from));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_path_feeds_gpu_frames() {
        let args = ffmpeg_args(&Config::default(), CapturePath::Direct);
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert_eq!(filter, "ddagrab=output_idx=0:framerate=60:draw_mouse=1");
        assert!(args.contains(&"h264_nvenc".to_string()));
        assert_eq!(args.last().unwrap(), "pipe:1");
    }

    #[test]
    fn copy_path_downloads_and_converts() {
        let args = ffmpeg_args(&Config::default(), CapturePath::Copy);
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(filter.ends_with(",hwdownload,format=bgra,format=nv12"));
    }

    #[test]
    fn hevc_uses_hevc_nvenc_main() {
        let cfg = Config { codec: Codec::Hevc, ..Config::default() };
        let args = ffmpeg_args(&cfg, CapturePath::Copy);
        assert!(args.contains(&"hevc_nvenc".to_string()));
        let i = args.iter().position(|a| a == "-profile:v").unwrap();
        assert_eq!(args[i + 1], "main");
    }

    #[test]
    fn software_path_needs_no_graphics_card() {
        let cfg = Config { codec: Codec::Hevc, ..Config::default() };
        let args = software_args(&cfg, Some(Rect { x: -1920, y: 0, w: 1920, h: 1080 }));
        assert!(args.join(" ").contains("-offset_x -1920 -offset_y 0 -video_size 1920x1080 -i desktop"));
        assert!(args.contains(&"libx264".to_string()));
        assert!(!args.iter().any(|a| a.contains("nvenc")));
    }

    #[test]
    fn bufsize_is_about_one_frame() {
        let args = ffmpeg_args(&Config::default(), CapturePath::Direct);
        let i = args.iter().position(|a| a == "-bufsize").unwrap();
        assert_eq!(args[i + 1], "333k"); // 20 Mbit/s / 60 fps
    }
}
