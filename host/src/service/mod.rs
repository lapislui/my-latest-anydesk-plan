//! Control of the lock screen, the sign-in screen and admin (UAC) prompts, through a Windows
//! service. Optional and off until the user turns it on. See docs/service-design.md.
//!
//! Three processes, each with only the rights it needs:
//!   the service (SYSTEM, no desktop)  listens on the network, checks who connects (`server`), and
//!                                     passes each session to one of the other two (`relay`)
//!   the PC app (the signed-in user)   streams and controls the normal desktop, as without the
//!                                     service, but gets its phone through a pipe (`client`)
//!   the worker (SYSTEM, on the        streams and controls only what the app can't: protected
//!   protected desktop)                desktops, or any desktop when the app isn't running
//!
//! The worker takes input only from a device the service itself checked over TLS and that an
//! administrator allowed. The app can't reach it, so a program running as the user gains nothing.

pub mod access;
pub mod relay;
pub mod store;

#[cfg(windows)]
pub mod client;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod server;
#[cfg(windows)]
pub mod setup;
#[cfg(windows)]
pub mod win;
#[cfg(windows)]
pub mod worker;

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::accounts::{AccountInfo, Kind};
use crate::config::{CapturePath, Codec, Config, Routes};
use crate::engine::{Command, Event};

/// Name the service is registered under.
pub const SERVICE_NAME: &str = "RemotePlayService";
/// Program that is the service, its setup and its worker. Installed next to the PC app and
/// copied to Program Files when the user turns the service on.
pub const EXE_NAME: &str = "remote-play-service.exe";
/// Changes whenever the app and the service couldn't understand each other any more.
pub const IPC_VERSION: u32 = 1;

static SERVICE_PROCESS: AtomicBool = AtomicBool::new(false);

/// True inside the service itself (which has administrator rights and nobody to ask).
pub fn is_service_process() -> bool {
    SERVICE_PROCESS.load(Ordering::Relaxed)
}

#[cfg(windows)]
pub(crate) fn mark_service_process() {
    SERVICE_PROCESS.store(true, Ordering::Relaxed);
}

/// The settings the service needs. It gets them from the PC app, which any program of the user
/// can imitate, so this leaves out everything that could hurt in a SYSTEM process: above all the
/// path of ffmpeg.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceConfig {
    pub port: u16,
    /// Letters as in `Routes::code`.
    pub routes: String,
    pub no_requests: bool,
    pub no_accounts: bool,
    pub no_input: bool,
    pub bitrate_mbps: u32,
    pub display: u32,
    pub hevc: bool,
}

impl ServiceConfig {
    pub fn from_config(c: &Config) -> ServiceConfig {
        ServiceConfig {
            port: c.port,
            routes: c.routes.code(),
            no_requests: c.no_requests,
            no_accounts: c.no_accounts,
            no_input: c.no_input,
            bitrate_mbps: c.bitrate_mbps,
            display: c.display,
            hevc: c.codec == Codec::Hevc,
        }
    }

    /// Settings for the service's engine and worker. Out-of-range numbers are pulled into range.
    pub fn to_config(&self) -> Config {
        let routes = Routes::from_code(&self.routes);
        Config {
            port: self.port.max(1),
            routes: if routes.any() { routes } else { Routes::default() },
            no_requests: self.no_requests,
            no_accounts: self.no_accounts,
            no_input: self.no_input,
            // The lock screen hardly moves: less is plenty.
            bitrate_mbps: self.bitrate_mbps.clamp(1, 8),
            fps: 30,
            display: self.display.min(15),
            codec: if self.hevc { Codec::Hevc } else { Codec::H264 },
            path: CapturePath::Copy,
            ..Config::default()
        }
    }
}

impl Default for ServiceConfig {
    fn default() -> Self {
        ServiceConfig::from_config(&Config::default())
    }
}

/// A paired device as the PC app lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    /// May use the lock screen and admin prompts.
    pub full: bool,
}

/// What the app asks on a short connection of its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    ListDevices,
    RemoveDevice { id: String },
    /// Allows a device on the lock screen and admin prompts. Turning it on takes administrator rights.
    SetFull { id: String, on: bool },
    ListAccounts,
    SetAccount { user: String, kind: Kind, secret: String },
    RemoveAccount { user: String },
    /// The user's devices and accounts in file form, to go on without the service.
    Export,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Devices(Vec<DeviceInfo>),
    Accounts(Vec<AccountInfo>),
    Export { devices: Vec<(String, String)>, accounts: Vec<crate::accounts::Account> },
    Error(String),
}

/// App -> service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToService {
    /// First message of the app's lasting connection.
    Hello { version: u32, config: ServiceConfig },
    /// Only message of a short connection; answered with a `Reply`.
    Ask(Request),
    Command(Command),
    /// The app's half of session `session` ended by itself.
    SessionEnded { session: u32, error: Option<String> },
}

/// Service -> app.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToApp {
    /// Answer to `Hello` when the versions differ: the app must update the service.
    WrongVersion,
    Event(Event),
    SessionStart { session: u32, remote: bool, full: bool },
    SessionStop { session: u32 },
}

/// Service -> worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToWorker {
    Video { on: bool, config: ServiceConfig },
    /// Let go of every key and button.
    Release,
}

/// Worker -> service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FromWorker {
    /// The desktop that has the screen now ("" if unknown).
    Desktop(String),
    Log(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_never_takes_a_program_path_from_the_app() {
        let c = Config { ffmpeg: "C:\\Users\\me\\evil.exe".into(), port: 5000, bitrate_mbps: 100, codec: Codec::Hevc, ..Config::default() };
        let s = ServiceConfig::from_config(&c);
        assert!(!serde_json::to_string(&s).unwrap().contains("evil"));
        let back = s.to_config();
        assert_eq!((back.ffmpeg.as_str(), back.port, back.bitrate_mbps), ("ffmpeg", 5000, 8));
        assert_eq!(back.codec, Codec::Hevc);
    }

    #[test]
    fn odd_settings_are_pulled_into_range() {
        let s = ServiceConfig { port: 0, routes: "?".into(), bitrate_mbps: 0, display: 999, ..ServiceConfig::default() };
        let c = s.to_config();
        assert_eq!((c.port, c.bitrate_mbps, c.display), (1, 1, 15));
        assert!(c.routes.any());
    }
}
