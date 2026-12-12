//! Host settings, from the command line (console host) or the PC app's settings screen.

use std::fmt;

/// How captured frames reach the NVIDIA encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapturePath {
    /// Try `Direct` first, fall back to `Copy` if no frame arrives in time.
    Auto,
    /// Captured GPU textures go straight into NVENC. Fastest, but fails on hybrid-graphics
    /// laptops when the screen is driven by the integrated GPU.
    Direct,
    /// Frames are copied to system memory and converted to NV12 before NVENC.
    /// Costs a few milliseconds but works across GPUs.
    Copy,
}

impl fmt::Display for CapturePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            CapturePath::Auto => "auto",
            CapturePath::Direct => "direct",
            CapturePath::Copy => "copy",
        };
        f.write_str(s)
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub port: u16,
    pub ffmpeg: String,
    pub bitrate_mbps: u32,
    pub fps: u32,
    pub display: u32,
    pub path: CapturePath,
    /// Open a 5-minute pairing window and show the QR code.
    pub pair: bool,
    /// Forget every paired phone, then exit.
    pub unpair_all: bool,
    /// Internal: run elevated to install the firewall rule, then exit.
    pub setup_firewall: bool,
    /// Skip the firewall check on startup.
    pub no_firewall: bool,
    /// Don't send PC sound to the phone.
    pub no_audio: bool,
    /// Don't let the phone control the mouse and keyboard (view only).
    pub no_input: bool,
    /// Don't sync the clipboard.
    pub no_clipboard: bool,
    /// Ask the router (UPnP) to forward the port so the phone can connect over the internet.
    pub router_port: bool,
    /// Internal: firewall scope for --setup-firewall (true = any address).
    pub firewall_internet: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            port: 47900,
            ffmpeg: "ffmpeg".to_string(),
            bitrate_mbps: 20,
            fps: 60,
            display: 0,
            path: CapturePath::Auto,
            pair: false,
            unpair_all: false,
            setup_firewall: false,
            no_firewall: false,
            no_audio: false,
            no_input: false,
            no_clipboard: false,
            router_port: true,
            firewall_internet: false,
        }
    }
}

pub const USAGE: &str = "\
rph-host: streams this PC's screen and sound to the paired Android app and lets it control the PC (home network)

USAGE:
    rph-host [OPTIONS]

OPTIONS:
    --port <N>          TCP port to listen on            [default: 47900]
    --ffmpeg <PATH>     Path to ffmpeg.exe               [default: ffmpeg from PATH]
    --bitrate <MBPS>    Video bitrate in Mbit/s          [default: 20]
    --fps <N>           Capture frame rate               [default: 60]
    --display <N>       Monitor index (0 = first)        [default: 0]
    --path <MODE>       auto | direct | copy             [default: auto]
    --pair              Show a QR code to pair a phone (valid 5 minutes)
    --unpair-all        Forget all paired phones and exit
    --no-firewall       Don't check or add the Windows Firewall rule
    --no-audio          Don't send PC sound
    --no-input          View only: ignore mouse and keyboard from the phone
    --no-clipboard      Don't sync the clipboard
    --no-router-port    Don't open a port on the router (Tailscale and home Wi-Fi still work)
    -h, --help          Show this help
";

pub fn parse_args<I: Iterator<Item = String>>(mut args: I) -> Result<Config, String> {
    let mut cfg = Config::default();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "-h" | "--help" => return Err(String::new()),
            "--pair" => { cfg.pair = true; continue; }
            "--unpair-all" => { cfg.unpair_all = true; continue; }
            "--setup-firewall" => { cfg.setup_firewall = true; continue; }
            "--no-firewall" => { cfg.no_firewall = true; continue; }
            "--no-audio" => { cfg.no_audio = true; continue; }
            "--no-input" => { cfg.no_input = true; continue; }
            "--no-clipboard" => { cfg.no_clipboard = true; continue; }
            "--no-router-port" => { cfg.router_port = false; continue; }
            _ => {}
        }
        let value = args
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--port" => cfg.port = parse_num(&flag, &value, 1, 65535)? as u16,
            "--ffmpeg" => cfg.ffmpeg = value,
            "--firewall-scope" => cfg.firewall_internet = value == "any",
            "--bitrate" => cfg.bitrate_mbps = parse_num(&flag, &value, 1, 200)?,
            "--fps" => cfg.fps = parse_num(&flag, &value, 1, 240)?,
            "--display" => cfg.display = parse_num(&flag, &value, 0, 15)?,
            "--path" => {
                cfg.path = match value.as_str() {
                    "auto" => CapturePath::Auto,
                    "direct" => CapturePath::Direct,
                    "copy" => CapturePath::Copy,
                    other => return Err(format!("--path must be auto, direct or copy, got '{other}'")),
                }
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok(cfg)
}

fn parse_num(flag: &str, value: &str, min: u32, max: u32) -> Result<u32, String> {
    let n: u32 = value
        .parse()
        .map_err(|_| format!("{flag} expects a number, got '{value}'"))?;
    if n < min || n > max {
        return Err(format!("{flag} must be between {min} and {max}, got {n}"));
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(list: &[&str]) -> Result<Config, String> {
        parse_args(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults() {
        let c = parse(&[]).unwrap();
        assert_eq!(c.port, 47900);
        assert_eq!(c.path, CapturePath::Auto);
    }

    #[test]
    fn all_flags() {
        let c = parse(&["--port", "5000", "--bitrate", "30", "--fps", "30", "--display", "1", "--path", "copy", "--ffmpeg", "C:\\ff\\ffmpeg.exe"]).unwrap();
        assert_eq!(c.port, 5000);
        assert_eq!(c.bitrate_mbps, 30);
        assert_eq!(c.fps, 30);
        assert_eq!(c.display, 1);
        assert_eq!(c.path, CapturePath::Copy);
        assert_eq!(c.ffmpeg, "C:\\ff\\ffmpeg.exe");
    }

    #[test]
    fn switches() {
        let c = parse(&["--pair", "--port", "5000", "--no-firewall", "--no-audio", "--no-input", "--no-clipboard"]).unwrap();
        assert!(c.pair && c.no_firewall && !c.unpair_all);
        assert!(c.no_audio && c.no_input && c.no_clipboard);
        assert_eq!(c.port, 5000);
    }

    #[test]
    fn rejects_bad_values() {
        assert!(parse(&["--port"]).is_err());
        assert!(parse(&["--fps", "0"]).is_err());
        assert!(parse(&["--path", "fast"]).is_err());
        assert!(parse(&["--nope", "1"]).is_err());
    }
}
