//! The PC app's settings, saved as settings.json in the Remote Play data folder.

use std::fs;
use std::io;
use std::path::Path;

use rph_host::config::{self, Config};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub port: u16,
    pub bitrate_mbps: u32,
    pub fps: u32,
    pub display: u32,
    /// "auto", "direct" or "copy".
    pub capture_path: String,
    /// Empty = the ffmpeg.exe installed with the app (or one on PATH).
    pub ffmpeg: String,
    pub sound: bool,
    pub control: bool,
    pub clipboard: bool,
    pub start_with_windows: bool,
    /// Allow phones on the same home network.
    pub allow_lan: bool,
    /// Allow devices through a VPN: Tailscale, ZeroTier or Radmin VPN.
    #[serde(alias = "allow_tailscale")]
    pub allow_vpn: bool,
    /// Open a router port (UPnP) and allow phones from the internet.
    #[serde(alias = "router_port")]
    pub allow_internet: bool,
    /// "h264" or "hevc".
    pub codec: String,
    /// What compresses the video: "auto", "nvidia", "intel", "amd" or "processor".
    pub encoder: String,
    /// Let the phone act as an Xbox controller (needs the ViGEmBus driver).
    pub gamepad: bool,
    /// Allow "connect by ID" requests that someone accepts on this PC.
    pub allow_requests: bool,
    /// Allow logins with an account's PIN or password (unattended access).
    pub allow_accounts: bool,
    /// Install new versions by itself while nobody uses Remote Play.
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let c = Config::default();
        Settings {
            port: c.port,
            bitrate_mbps: c.bitrate_mbps,
            fps: c.fps,
            display: c.display,
            capture_path: c.path.to_string(),
            ffmpeg: String::new(),
            sound: true,
            control: true,
            clipboard: true,
            start_with_windows: true,
            allow_lan: true,
            allow_vpn: true,
            allow_internet: true,
            codec: c.codec.name().into(),
            encoder: "auto".into(),
            gamepad: true,
            allow_requests: true,
            allow_accounts: true,
            auto_update: true,
        }
    }
}

const FILE: &str = "settings.json";

impl Settings {
    /// Returns the saved settings, or defaults (and `false`) on first run.
    pub fn load(dir: &Path) -> (Settings, bool) {
        match fs::read_to_string(dir.join(FILE)) {
            Ok(text) => (serde_json::from_str(&text).unwrap_or_default(), true),
            Err(_) => (Settings::default(), false),
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(dir.join(FILE), text)
    }

    /// Builds the host configuration, with the same range checks as the console host.
    pub fn to_config(&self) -> Result<Config, String> {
        let mut args = vec![
            "--port".to_string(),
            self.port.to_string(),
            "--bitrate".into(),
            self.bitrate_mbps.to_string(),
            "--fps".into(),
            self.fps.to_string(),
            "--display".into(),
            self.display.to_string(),
            "--path".into(),
            self.capture_path.clone(),
            "--codec".into(),
            self.codec.clone(),
            "--encoder".into(),
            self.encoder.clone(),
        ];
        if !self.ffmpeg.trim().is_empty() {
            args.push("--ffmpeg".into());
            args.push(self.ffmpeg.trim().to_string());
        }
        for (off, flag) in [
            (!self.sound, "--no-audio"),
            (!self.control, "--no-input"),
            (!self.clipboard, "--no-clipboard"),
            (!self.allow_lan, "--no-lan"),
            (!self.allow_vpn, "--no-vpn"),
            (!self.allow_internet, "--no-internet"),
            (!self.gamepad, "--no-gamepad"),
            (!self.allow_requests, "--no-requests"),
            (!self.allow_accounts, "--no-accounts"),
        ] {
            if off {
                args.push(flag.into());
            }
        }
        config::parse_args(args.into_iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_map_to_host_defaults() {
        let c = Settings::default().to_config().unwrap();
        let d = Config::default();
        assert_eq!((c.port, c.bitrate_mbps, c.fps, c.path), (d.port, d.bitrate_mbps, d.fps, d.path));
        assert!(!c.no_audio && !c.no_input && !c.no_clipboard);
    }

    #[test]
    fn switches_and_validation() {
        let s = Settings { sound: false, control: false, fps: 30, ffmpeg: " C:\\ff\\ffmpeg.exe ".into(), ..Settings::default() };
        let c = s.to_config().unwrap();
        assert!(c.no_audio && c.no_input && !c.no_clipboard);
        assert!(c.routes.lan && c.routes.vpn && c.routes.internet);
        let vpn_only = Settings { allow_lan: false, allow_internet: false, ..Settings::default() }.to_config().unwrap();
        assert_eq!(vpn_only.routes.code(), "t");
        assert!(Settings { allow_lan: false, allow_vpn: false, allow_internet: false, ..Settings::default() }.to_config().is_err());
        assert_eq!(c.fps, 30);
        assert_eq!(c.ffmpeg, "C:\\ff\\ffmpeg.exe");
        assert!(Settings { fps: 0, ..Settings::default() }.to_config().is_err());
        assert!(Settings { capture_path: "fast".into(), ..Settings::default() }.to_config().is_err());
        let h = Settings { codec: "hevc".into(), gamepad: false, ..Settings::default() }.to_config().unwrap();
        assert_eq!(h.codec, rph_host::config::Codec::Hevc);
        assert!(h.no_gamepad);
        assert_eq!(h.encoder, None);
        let intel = Settings { encoder: "intel".into(), ..Settings::default() }.to_config().unwrap();
        assert_eq!(intel.encoder, Some(rph_host::config::Chip::Intel));
        assert!(Settings { encoder: "voodoo".into(), ..Settings::default() }.to_config().is_err());
        assert!(Settings { codec: "av1".into(), ..Settings::default() }.to_config().is_err());
    }

    #[test]
    fn missing_fields_use_defaults() {
        let s: Settings = serde_json::from_str(r#"{"fps": 30}"#).unwrap();
        assert_eq!(s.fps, 30);
        assert_eq!(s.port, 47900);
        assert!(s.start_with_windows);
        // Settings saved by the previous version keep their router-port choice.
        let old: Settings = serde_json::from_str(r#"{"router_port": false}"#).unwrap();
        assert!(!old.allow_internet && old.allow_lan);
        // And their Tailscale choice.
        let old: Settings = serde_json::from_str(r#"{"allow_tailscale": false}"#).unwrap();
        assert!(!old.allow_vpn);
    }
}
