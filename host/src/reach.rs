//! How a phone can reach this PC from outside the home Wi-Fi.
//!
//! 1. Tailscale: if the PC is on a tailnet it has a 100.64.0.0/10 address that the phone's
//!    Tailscale app can reach from anywhere, through any NAT, without opening router ports.
//! 2. Router port: ask the home router over UPnP to forward our TCP port. The router also
//!    reports its internet-side address, which shows whether the ISP shares it between homes
//!    (carrier-grade NAT), in which case a forwarded port cannot work.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::Log;

/// Tailscale's fixed in-tailnet DNS address; only routable when Tailscale is running.
const TAILSCALE_PROBE: &str = "100.100.100.100:53";
/// Lease asked from the router; renewed well before it runs out.
const LEASE: Duration = Duration::from_secs(60 * 60);
const RENEW_EVERY: Duration = Duration::from_secs(20 * 60);
const MAPPING_NAME: &str = "Remote Play";

pub fn is_tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// True for addresses that only exist inside a home or ISP network.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local() || is_tailscale(ip),
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// This PC's Tailscale address, if Tailscale is running. Connecting a UDP socket sends nothing;
/// it only asks Windows which local address routes to Tailscale's DNS address.
pub fn tailscale_ip() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(TAILSCALE_PROBE).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if is_tailscale(IpAddr::V4(v4)) => Some(v4),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterState {
    /// Not tried (the setting is off).
    Off,
    Trying,
    /// The router forwards the port; `public` is its internet address and port.
    Open { public: String },
    /// The router answered, but its internet address is not public: the ISP shares it.
    SharedByIsp { router_ip: String },
    /// No UPnP router answered, or it refused.
    Failed(String),
}

impl RouterState {
    pub fn public_address(&self) -> Option<&str> {
        match self {
            RouterState::Open { public } => Some(public),
            _ => None,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            RouterState::Off => "router port: off".into(),
            RouterState::Trying => "router port: asking the router…".into(),
            RouterState::Open { public } => format!("router port open: reachable at {public}"),
            RouterState::SharedByIsp { router_ip } => format!(
                "router port: not possible, your internet provider shares its address between homes \
                 (router's internet address is {router_ip}). Use Tailscale away from home"
            ),
            RouterState::Failed(e) => format!(
                "router port: could not open ({e}). Turn on UPnP in the router settings, or use Tailscale away from home"
            ),
        }
    }
}

/// Keeps a UPnP port forward alive on a background thread and removes it when dropped.
pub struct RouterPort {
    state: Arc<Mutex<RouterState>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RouterPort {
    /// `local_ip` is this PC's home-network address; `port` is used inside and outside.
    pub fn start(local_ip: Ipv4Addr, port: u16, log: Log, on_change: impl Fn(RouterState) + Send + 'static) -> RouterPort {
        let state = Arc::new(Mutex::new(RouterState::Trying));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, flag) = (Arc::clone(&state), Arc::clone(&stop));
        let thread = thread::Builder::new()
            .name("router-port".into())
            .spawn(move || {
                let local = SocketAddr::new(IpAddr::V4(local_ip), port);
                let mut last: Option<RouterState> = None;
                let mut next = Instant::now();
                while !flag.load(Ordering::Relaxed) {
                    if Instant::now() >= next {
                        let s = imp::map(local, port);
                        if last.as_ref() != Some(&s) {
                            log(s.describe());
                            *st.lock().unwrap() = s.clone();
                            on_change(s.clone());
                        }
                        // Retry failures less often; renew successes before the lease ends.
                        next = Instant::now() + if matches!(s, RouterState::Open { .. }) { RENEW_EVERY } else { Duration::from_secs(5 * 60) };
                        last = Some(s);
                    }
                    thread::sleep(Duration::from_millis(250));
                }
                if matches!(last, Some(RouterState::Open { .. })) {
                    imp::unmap(local, port);
                }
            })
            .ok();
        RouterPort { state, stop, thread }
    }

    pub fn state(&self) -> RouterState {
        self.state.lock().unwrap().clone()
    }
}

impl Drop for RouterPort {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

mod imp {
    use super::*;
    use igd_next::{search_gateway, PortMappingProtocol, SearchOptions};

    /// Finds the router. The search is sent from the home-network address on purpose: with
    /// Tailscale, Hyper-V or VPN adapters present, a search from 0.0.0.0 may leave through the
    /// wrong adapter and never reach the router. If the usual multicast search gets no answer,
    /// ask the likely router address (x.y.z.1) directly; many routers answer that too.
    fn gateway(local: SocketAddr) -> Result<igd_next::Gateway, String> {
        let bind: SocketAddr = SocketAddr::new(local.ip(), 0);
        let opts = |to: SocketAddr| SearchOptions {
            bind_addr: bind,
            broadcast_address: to,
            timeout: Some(Duration::from_secs(4)),
            ..SearchOptions::default()
        };
        let multicast = search_gateway(opts("239.255.255.250:1900".parse().unwrap()));
        if let Ok(gw) = multicast {
            return Ok(gw);
        }
        let first_err = multicast.err().map(|e| e.to_string()).unwrap_or_default();
        if let IpAddr::V4(v4) = local.ip() {
            let o = v4.octets();
            let router = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(o[0], o[1], o[2], 1)), 1900);
            if let Ok(gw) = search_gateway(opts(router)) {
                return Ok(gw);
            }
        }
        Err(format!("no UPnP router answered from {} ({first_err})", local.ip()))
    }

    pub fn map(local: SocketAddr, port: u16) -> RouterState {
        let gw = match gateway(local) {
            Ok(g) => g,
            Err(e) => return RouterState::Failed(e),
        };
        let external = match gw.get_external_ip() {
            Ok(ip) => ip,
            Err(e) => return RouterState::Failed(format!("router did not tell its internet address: {e}")),
        };
        if is_private(external) {
            return RouterState::SharedByIsp { router_ip: external.to_string() };
        }
        match gw.add_port(PortMappingProtocol::TCP, port, local, LEASE.as_secs() as u32, MAPPING_NAME) {
            Ok(()) => RouterState::Open { public: SocketAddr::new(external, port).to_string() },
            // Some routers only accept permanent mappings.
            Err(_) => match gw.add_port(PortMappingProtocol::TCP, port, local, 0, MAPPING_NAME) {
                Ok(()) => RouterState::Open { public: SocketAddr::new(external, port).to_string() },
                Err(e) => RouterState::Failed(format!("router refused the port forward: {e}")),
            },
        }
    }

    pub fn unmap(local: SocketAddr, port: u16) {
        if let Ok(gw) = gateway(local) {
            let _ = gw.remove_port(PortMappingProtocol::TCP, port);
        }
    }
}

/// Counts failed logins per address and blocks addresses that keep failing, so a stranger who
/// finds the open port cannot keep the host busy.
pub struct Guard {
    failures: Vec<(IpAddr, Instant)>,
}

const GUARD_WINDOW: Duration = Duration::from_secs(10 * 60);
const GUARD_LIMIT: usize = 5;

impl Guard {
    pub fn new() -> Guard {
        Guard { failures: Vec::new() }
    }

    pub fn blocked(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.failures.retain(|(_, t)| now.duration_since(*t) < GUARD_WINDOW);
        self.failures.iter().filter(|(a, _)| *a == ip).count() >= GUARD_LIMIT
    }

    pub fn failed(&mut self, ip: IpAddr, now: Instant) {
        // Home-network and Tailscale devices are never blocked: they are already trusted networks.
        if !is_private(ip) {
            self.failures.push((ip, now));
        }
    }
}

impl Default for Guard {
    fn default() -> Self {
        Guard::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_kinds() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(is_tailscale(ip("100.101.102.103")));
        assert!(!is_tailscale(ip("100.128.0.1")));
        assert!(is_tailscale(ip("fd7a:115c:a1e0::1")));
        assert!(is_private(ip("192.168.1.6")));
        assert!(is_private(ip("100.64.0.1"))); // carrier-grade NAT range
        assert!(!is_private(ip("103.176.11.142")));
    }

    #[test]
    fn guard_blocks_repeat_strangers_only() {
        let mut g = Guard::new();
        let t = Instant::now();
        let stranger: IpAddr = "203.0.113.9".parse().unwrap();
        let home: IpAddr = "192.168.1.3".parse().unwrap();
        for _ in 0..5 {
            assert!(!g.blocked(stranger, t));
            g.failed(stranger, t);
            g.failed(home, t);
        }
        assert!(g.blocked(stranger, t));
        assert!(!g.blocked(home, t));
        assert!(!g.blocked(stranger, t + GUARD_WINDOW + Duration::from_secs(1)));
    }

    #[test]
    fn router_messages() {
        assert!(RouterState::SharedByIsp { router_ip: "100.70.1.2".into() }.describe().contains("shares"));
        assert_eq!(RouterState::Open { public: "1.2.3.4:47900".into() }.public_address(), Some("1.2.3.4:47900"));
    }
}
