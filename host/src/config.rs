//! Host settings, from the command line (console host) or the PC app's settings screen.

use std::fmt;

use serde::{Deserialize, Serialize};

/// How captured frames reach the encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapturePath {
    /// Try `Direct` first, fall back to `Copy` if no frame arrives in time.
    Auto,
    /// Captured GPU textures go straight into the encoder. Fastest, but the screen must be on the
    /// graphics chip that encodes, which it often isn't on hybrid-graphics laptops.
    Direct,
    /// Frames are copied to system memory and converted to NV12 before encoding.
    /// Costs a few milliseconds but works across GPUs.
    Copy,
    /// Classic screen copying, encoded on the processor. Slow, but needs nothing from the graphics
    /// card. The last resort when the other paths don't work.
    Software,
}

impl fmt::Display for CapturePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            CapturePath::Auto => "auto",
            CapturePath::Direct => "direct",
            CapturePath::Copy => "copy",
            CapturePath::Software => "software",
        };
        f.write_str(s)
    }
}

/// What compresses the video.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Chip {
    /// NVENC on an NVIDIA card.
    Nvidia,
    /// Quick Sync on an Intel graphics chip.
    Intel,
    /// AMF on an AMD graphics chip.
    Amd,
    /// x264 on the processor, for PCs where no graphics chip can do it. H.264 only.
    Processor,
}

impl Chip {
    pub const ALL: [Chip; 4] = [Chip::Nvidia, Chip::Intel, Chip::Amd, Chip::Processor];

    /// As in `--encoder` and the PC app's settings.
    pub fn code(&self) -> &'static str {
        match self {
            Chip::Nvidia => "nvidia",
            Chip::Intel => "intel",
            Chip::Amd => "amd",
            Chip::Processor => "processor",
        }
    }

    /// `Ok(None)` for "auto".
    pub fn parse(s: &str) -> Result<Option<Chip>, String> {
        match Chip::ALL.into_iter().find(|c| c.code() == s) {
            None if s != "auto" => Err(format!("--encoder must be auto, nvidia, intel, amd or processor, got '{s}'")),
            chip => Ok(chip),
        }
    }
}

impl fmt::Display for Chip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Chip::Nvidia => "NVIDIA",
            Chip::Intel => "Intel",
            Chip::Amd => "AMD",
            Chip::Processor => "processor",
        })
    }
}

/// Video codec. H.265 needs about 30-40% less bitrate for the same picture, which helps on
/// slow Wi-Fi and mobile data, but takes the phone's decoder a little longer per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Codec {
    #[default]
    H264,
    Hevc,
}

impl Codec {
    pub fn name(&self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
        }
    }
    /// For people to read.
    pub fn label(&self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "H.265",
        }
    }
    pub fn parse(s: &str) -> Option<Codec> {
        match s {
            "h264" => Some(Codec::H264),
            "hevc" | "h265" => Some(Codec::Hevc),
            _ => None,
        }
    }
}

/// Which ways a phone may connect. The firewall rule and the host both enforce it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Routes {
    /// Same home network (Wi-Fi/LAN).
    pub lan: bool,
    /// Through a VPN the user runs on both devices: Tailscale, ZeroTier or Radmin VPN.
    pub vpn: bool,
    /// From the internet through a router port (UPnP).
    pub internet: bool,
}

impl Default for Routes {
    fn default() -> Self {
        Routes { lan: true, vpn: true, internet: true }
    }
}

impl Routes {
    /// Short code: letters l, t (any VPN; it began as Tailscale only), i for the
    /// enabled routes (e.g. "lt").
    pub fn code(&self) -> String {
        let mut s = String::new();
        if self.lan {
            s.push('l');
        }
        if self.vpn {
            s.push('t');
        }
        if self.internet {
            s.push('i');
        }
        s
    }

    pub fn from_code(code: &str) -> Routes {
        Routes { lan: code.contains('l'), vpn: code.contains('t'), internet: code.contains('i') }
    }

    pub fn any(&self) -> bool {
        self.lan || self.vpn || self.internet
    }

    /// Windows Firewall RemoteAddress list for these routes. The home network is always let
    /// through the firewall because pairing happens at home; the host itself refuses home-network
    /// phones in other modes unless the pairing QR code is showing. VPNs other than Tailscale get
    /// rules of their own (see `firewall`).
    pub fn firewall_remote(&self) -> String {
        if self.internet {
            return "Any".into();
        }
        let mut parts = vec!["LocalSubnet"];
        if self.vpn {
            parts.push("100.64.0.0/10");
            parts.push("fd7a:115c:a1e0::/48");
        }
        parts.join(",")
    }
}

impl fmt::Display for Routes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names = Vec::new();
        if self.lan {
            names.push("home Wi-Fi");
        }
        if self.vpn {
            names.push("VPN");
        }
        if self.internet {
            names.push("internet");
        }
        f.write_str(&names.join(", "))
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
    pub codec: Codec,
    /// What compresses the video. None = the best that works.
    pub encoder: Option<Chip>,
    /// Don't create virtual game controllers for the phone's gamepad.
    pub no_gamepad: bool,
    /// Refuse "connect by ID" requests that need someone to click Accept on the PC.
    pub no_requests: bool,
    /// Refuse logins with an account's PIN or password (unattended access).
    pub no_accounts: bool,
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
    /// Allowed connection routes. `routes.internet` also opens the router port (UPnP).
    pub routes: Routes,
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
            codec: Codec::H264,
            encoder: None,
            no_gamepad: false,
            no_requests: false,
            no_accounts: false,
            pair: false,
            unpair_all: false,
            setup_firewall: false,
            no_firewall: false,
            no_audio: false,
            no_input: false,
            no_clipboard: false,
            routes: Routes::default(),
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
    --codec <C>         h264 | hevc                      [default: h264]
    --encoder <CHIP>    auto | nvidia | intel | amd | processor [default: auto]
    --pair              Show a QR code to pair a phone (valid 5 minutes)
    --unpair-all        Forget all paired phones and exit
    --no-firewall       Don't check or add the Windows Firewall rule
    --no-audio          Don't send PC sound
    --no-input          View only: ignore mouse and keyboard from the phone
    --no-clipboard      Don't sync the clipboard
    --no-gamepad        Don't create virtual Xbox controllers for the phone
    --no-requests       Refuse connection requests that need Accept on the PC
    --no-accounts       Refuse PIN / password logins (unattended access)
    --no-lan            Refuse phones on the home network
    --no-vpn            Refuse devices connecting through Tailscale, ZeroTier or Radmin VPN
    --no-internet       Don't open a router port; refuse phones from the internet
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
            "--no-gamepad" => { cfg.no_gamepad = true; continue; }
            "--no-requests" => { cfg.no_requests = true; continue; }
            "--no-accounts" => { cfg.no_accounts = true; continue; }
            "--no-lan" => { cfg.routes.lan = false; continue; }
            "--no-vpn" | "--no-tailscale" => { cfg.routes.vpn = false; continue; }
            "--no-internet" | "--no-router-port" => { cfg.routes.internet = false; continue; }
            _ => {}
        }
        let value = args
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--port" => cfg.port = parse_num(&flag, &value, 1, 65535)? as u16,
            "--ffmpeg" => cfg.ffmpeg = value,
            "--firewall-scope" => cfg.routes = Routes::from_code(&value),
            "--bitrate" => cfg.bitrate_mbps = parse_num(&flag, &value, 1, 200)?,
            "--fps" => cfg.fps = parse_num(&flag, &value, 1, 240)?,
            "--display" => cfg.display = parse_num(&flag, &value, 0, 15)?,
            "--codec" => cfg.codec = Codec::parse(&value).ok_or_else(|| format!("--codec must be h264 or hevc, got '{value}'"))?,
            "--encoder" => cfg.encoder = Chip::parse(&value)?,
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
    if !cfg.routes.any() {
        return Err("at least one connection route (home Wi-Fi, VPN or internet) must be on".into());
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
        assert_eq!(parse(&["--codec", "hevc"]).unwrap().codec, Codec::Hevc);
        assert!(parse(&["--codec", "vp9"]).is_err());
        assert_eq!(parse(&["--encoder", "amd"]).unwrap().encoder, Some(Chip::Amd));
        assert_eq!(parse(&["--encoder", "auto"]).unwrap().encoder, None);
        assert!(parse(&["--encoder", "voodoo"]).is_err());
        assert!(parse(&["--no-gamepad"]).unwrap().no_gamepad);
    }

    #[test]
    fn switches() {
        let c = parse(&["--pair", "--port", "5000", "--no-firewall", "--no-audio", "--no-input", "--no-clipboard"]).unwrap();
        assert!(c.pair && c.no_firewall && !c.unpair_all);
        assert!(c.no_audio && c.no_input && c.no_clipboard);
        assert_eq!(c.port, 5000);
    }

    #[test]
    fn routes() {
        let c = parse(&["--no-internet"]).unwrap();
        assert_eq!(c.routes, Routes { lan: true, vpn: true, internet: false });
        assert_eq!(c.routes.code(), "lt");
        assert_eq!(c.routes.firewall_remote(), "LocalSubnet,100.64.0.0/10,fd7a:115c:a1e0::/48");
        assert_eq!(Routes::from_code("t").firewall_remote(), "LocalSubnet,100.64.0.0/10,fd7a:115c:a1e0::/48");
        assert_eq!(Routes::default().firewall_remote(), "Any");
        assert_eq!(parse(&["--firewall-scope", "l"]).unwrap().routes, Routes::from_code("l"));
        assert!(!parse(&["--no-tailscale"]).unwrap().routes.vpn); // old name
        assert!(parse(&["--no-lan", "--no-vpn", "--no-internet"]).is_err());
    }

    #[test]
    fn rejects_bad_values() {
        assert!(parse(&["--port"]).is_err());
        assert!(parse(&["--fps", "0"]).is_err());
        assert!(parse(&["--path", "fast"]).is_err());
        assert!(parse(&["--nope", "1"]).is_err());
    }
}
