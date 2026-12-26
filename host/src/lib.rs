//! Remote Play host library: everything the PC side does, shared by the console host
//! (`rph-host`) and the PC app.

pub mod accounts;
pub mod adapt;
pub mod audio;
pub mod clipboard;
pub mod config;
pub mod desktop;
pub mod discovery;
pub mod displays;
pub mod encoder;
pub mod engine;
pub mod files;
pub mod firewall;
pub mod flv;
pub mod gamepad;
pub mod identity;
pub mod input;
pub mod library;
pub mod media;
pub mod pairing;
pub mod pointer;
pub mod protocol;
pub mod reach;
pub mod service;
pub mod srp;
pub mod tls;
pub mod typing;
pub mod vpn;
pub mod wake;

pub use config::Config;
pub use engine::{Command, Engine, Event};

/// Where background parts of the host report human-readable messages.
pub type Log = std::sync::Arc<dyn Fn(String) + Send + Sync>;
