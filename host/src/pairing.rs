//! One-time pairing: the host shows a QR code (and the same link as text) holding its address,
//! its certificate fingerprint and a single-use secret. The phone scans it, pins the
//! fingerprint, and proves it saw the QR by sending the secret over TLS together with a new
//! random token that it will use for every later connection.

use std::time::{Duration, Instant};

use qrcode::render::unicode::Dense1x2;
use qrcode::QrCode;
use ring::rand::{SecureRandom, SystemRandom};

use crate::identity::{constant_time_eq, hex};

/// How long a pairing code stays valid.
pub const WINDOW: Duration = Duration::from_secs(5 * 60);

pub struct PairingWindow {
    secret: [u8; 16],
    expires: Instant,
}

impl PairingWindow {
    pub fn open() -> Result<PairingWindow, String> {
        let mut secret = [0u8; 16];
        SystemRandom::new()
            .fill(&mut secret)
            .map_err(|_| "system random generator failed".to_string())?;
        Ok(PairingWindow { secret, expires: Instant::now() + WINDOW })
    }

    pub fn is_open(&self) -> bool {
        Instant::now() < self.expires
    }

    pub fn matches(&self, secret: &[u8]) -> bool {
        self.is_open() && constant_time_eq(&self.secret, secret)
    }

    /// `tailscale` and `internet` are extra addresses the phone can use away from home.
    pub fn link(&self, address: &str, fingerprint: &str, host_name: &str, tailscale: Option<&str>, internet: Option<&str>) -> String {
        let name: String = host_name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(32).collect();
        let mut link = format!("rph://pair?a={address}&f={fingerprint}&s={}&n={name}", hex(&self.secret));
        if let Some(t) = tailscale {
            link.push_str(&format!("&t={t}"));
        }
        if let Some(w) = internet {
            link.push_str(&format!("&w={w}"));
        }
        link
    }
}

/// Renders `text` as a QR code made of Unicode half-blocks for the console.
pub fn qr_for_console(text: &str) -> Result<String, String> {
    let code = QrCode::new(text.as_bytes()).map_err(|e| format!("QR encode: {e}"))?;
    Ok(code
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_matches_only_itself() {
        let w = PairingWindow::open().unwrap();
        assert!(w.matches(&w.secret));
        assert!(!w.matches(&[0u8; 16]));
        assert!(!w.matches(&w.secret[..8]));
    }

    #[test]
    fn expired_window_rejects() {
        let mut w = PairingWindow::open().unwrap();
        w.expires = Instant::now() - Duration::from_secs(1);
        assert!(!w.matches(&w.secret.clone()));
    }

    #[test]
    fn link_and_qr() {
        let w = PairingWindow::open().unwrap();
        let link = w.link("192.168.1.18:47900", &"ab".repeat(32), "KEVAL-LAPTOP & co", None, None);
        assert!(link.starts_with("rph://pair?a=192.168.1.18:47900&f=abab"));
        assert!(link.ends_with("&n=KEVAL-LAPTOPco"));
        let link = w.link("192.168.1.18:47900", "f", "PC", Some("100.80.1.2:47900"), Some("103.176.11.142:47900"));
        assert!(link.ends_with("&n=PC&t=100.80.1.2:47900&w=103.176.11.142:47900"));
        assert!(qr_for_console(&link).unwrap().lines().count() > 20);
    }
}
