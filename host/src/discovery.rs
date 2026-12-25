//! Finding a PC by its ID on the home network (UDP, same port number as the TCP listener).
//!
//! The phone broadcasts  "RPHD1?<id digits>"  (id may be empty = "every PC").
//! A PC whose ID matches (or any PC for an empty id) answers to the sender with UTF-8 lines:
//!     RPHD1!
//!     id=<9 digits>
//!     name=<PC name>
//!     port=<TCP port>
//!     fp=<certificate SHA-256, 64 hex>
//! The phone then connects to the answer's source address. Nothing secret is sent: the
//! fingerprint is public, and every login is still checked over TLS.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::reach;
use crate::vpn::Vpn;
use crate::Log;

pub const ASK: &[u8] = b"RPHD1?";
pub const ANSWER: &str = "RPHD1!";

/// The PC's ID: 9 digits (never starting with 0) taken from its certificate fingerprint, so it
/// stays the same until the host key is reset.
pub fn pc_id(fingerprint_hex: &str) -> String {
    let mut n: u64 = 0;
    for i in 0..8 {
        let b = u8::from_str_radix(fingerprint_hex.get(2 * i..2 * i + 2).unwrap_or("00"), 16).unwrap_or(0);
        n = (n << 8) | b as u64;
    }
    (n % 900_000_000 + 100_000_000).to_string()
}

/// "123456789" -> "123 456 789".
pub fn pretty_id(id: &str) -> String {
    id.as_bytes().chunks(3).map(|c| String::from_utf8_lossy(c).to_string()).collect::<Vec<_>>().join(" ")
}

/// The short code shown on both screens for accept/decline requests: the first 6 hex digits of
/// the fingerprint, upper case, as "AB12CD".
pub fn check_code(fingerprint_hex: &str) -> String {
    fingerprint_hex.get(..6).unwrap_or("").to_uppercase()
}

/// Answer for one question, or None if it isn't for this PC.
pub fn answer(question: &[u8], id: &str, name: &str, port: u16, fp: &str) -> Option<String> {
    let asked = question.strip_prefix(ASK)?;
    let asked: String = String::from_utf8_lossy(asked).chars().filter(|c| c.is_ascii_digit()).collect();
    if !asked.is_empty() && asked != id {
        return None;
    }
    Some(format!("{ANSWER}\nid={id}\nname={name}\nport={port}\nfp={fp}\n"))
}

/// The VPNs whose devices may ask, kept up to date by the engine.
pub type SharedVpns = Arc<Mutex<Vec<Vpn>>>;

pub struct Responder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Responder {
    pub fn start(port: u16, id: String, name: String, fp: String, vpns: SharedVpns, log: Log) -> Option<Responder> {
        let sock = match UdpSocket::bind(("0.0.0.0", port)) {
            Ok(s) => s,
            Err(e) => {
                log(format!("finding this PC by ID won't work on the home network: UDP port {port}: {e}"));
                return None;
            }
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("discovery".into())
            .spawn(move || {
                let mut buf = [0u8; 64];
                while !flag.load(Ordering::Relaxed) {
                    let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
                    if !allowed(from, &vpns.lock().unwrap()) {
                        continue;
                    }
                    if let Some(reply) = answer(&buf[..n], &id, &name, port, &fp) {
                        let _ = sock.send_to(reply.as_bytes(), from);
                    }
                }
            })
            .ok()?;
        Some(Responder { stop, thread: Some(thread) })
    }
}

/// Only home-network and VPN devices may ask (the firewall also limits this).
fn allowed(from: SocketAddr, vpns: &[Vpn]) -> bool {
    reach::is_private(from.ip()) || vpns.iter().any(|v| v.contains(from.ip()))
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_answers() {
        let fp = "ab".repeat(32);
        let id = pc_id(&fp);
        assert_eq!(id.len(), 9);
        assert_eq!(id, pc_id(&fp));
        assert_ne!(id, pc_id(&"cd".repeat(32)));
        assert_eq!(pretty_id("123456789"), "123 456 789");
        assert_eq!(check_code(&fp), "ABABAB");
        let a = answer(format!("RPHD1?{id}").as_bytes(), &id, "LAPTOP", 47900, &fp).unwrap();
        assert!(a.starts_with("RPHD1!\nid=") && a.contains("port=47900"));
        assert!(answer(b"RPHD1?", &id, "LAPTOP", 1, &fp).is_some());
        assert!(answer(b"RPHD1?111222333", &id, "LAPTOP", 1, &fp).is_none() || id == "111222333");
        assert!(answer(b"hello", &id, "LAPTOP", 1, &fp).is_none());
    }

    #[test]
    fn strangers_get_no_answer() {
        let radmin = Vpn { name: "Radmin VPN", phone: false, ip: "26.10.20.30".parse().unwrap(), prefix: 8, adapter: String::new() };
        let from = |s: &str| s.parse::<SocketAddr>().unwrap();
        assert!(allowed(from("192.168.1.3:5000"), &[]));
        assert!(!allowed(from("26.1.1.1:5000"), &[]));
        assert!(allowed(from("26.1.1.1:5000"), &[radmin.clone()]));
        assert!(!allowed(from("49.36.1.1:5000"), &[radmin]));
    }

    #[test]
    fn answers_over_udp() {
        let log: Log = Arc::new(|_| {});
        let fp = "12".repeat(32);
        let id = pc_id(&fp);
        let r = Responder::start(47931, id.clone(), "PC".into(), fp.clone(), SharedVpns::default(), log).unwrap();
        let c = UdpSocket::bind("127.0.0.1:0").unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        c.send_to(format!("RPHD1?{id}").as_bytes(), "127.0.0.1:47931").unwrap();
        let mut buf = [0u8; 512];
        let (n, _) = c.recv_from(&mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains(&format!("fp={fp}")));
        drop(r);
    }
}
