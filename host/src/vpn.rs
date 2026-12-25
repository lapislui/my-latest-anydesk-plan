//! VPNs the user runs on this PC, besides Tailscale (see `reach`), that put their devices on one
//! private network: ZeroTier and Radmin VPN.
//!
//! They are found by their network adapter, not by address: ZeroTier's addresses look like any
//! home network, and Radmin VPN's (26.x) look like the internet. For the same reason a connection counts as "through the VPN" when it arrived at the
//! PC's own VPN address.

use std::net::{IpAddr, Ipv4Addr};

use crate::reach;

struct Kind {
    /// Lower-case text found in the adapter's description or name.
    marker: &'static str,
    name: &'static str,
    /// The VPN has an Android app, so a phone can join it.
    phone: bool,
}

const KINDS: [Kind; 2] = [
    Kind { marker: "zerotier", name: "ZeroTier", phone: true },
    Kind { marker: "radmin vpn", name: "Radmin VPN", phone: false },
];

/// One VPN network this PC is on right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vpn {
    pub name: &'static str,
    pub phone: bool,
    pub ip: Ipv4Addr,
    pub prefix: u8,
    /// The adapter's name in Windows.
    pub adapter: String,
}

impl Vpn {
    /// The VPN's address range, e.g. "10.147.17.0/24".
    pub fn subnet(&self) -> String {
        format!("{}/{}", Ipv4Addr::from(u32::from(self.ip) & mask(self.prefix)), self.prefix)
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        matches!(ip, IpAddr::V4(v4) if (u32::from(v4) ^ u32::from(self.ip)) & mask(self.prefix) == 0)
    }
}

fn mask(prefix: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(prefix.min(32))).unwrap_or(0)
}

/// A connected network adapter with one of its IPv4 addresses.
#[derive(Debug, Clone)]
pub struct AdapterAddress {
    pub name: String,
    pub description: String,
    pub ip: Ipv4Addr,
    pub prefix: u8,
}

fn recognise(list: Vec<AdapterAddress>) -> Vec<Vpn> {
    let mut found: Vec<Vpn> = list
        .into_iter()
        // 169.254.x.x means the VPN hasn't given the adapter an address (yet).
        .filter(|a| !a.ip.is_link_local() && !a.ip.is_unspecified() && a.prefix > 0)
        .filter_map(|a| {
            let text = format!("{}\n{}", a.description, a.name).to_lowercase();
            let kind = KINDS.iter().find(|k| text.contains(k.marker))?;
            Some(Vpn { name: kind.name, phone: kind.phone, ip: a.ip, prefix: a.prefix, adapter: a.name })
        })
        .collect();
    found.sort_by_key(|v| (!v.phone, v.name, v.ip)); // steady order, so changes are real changes
    found
}

/// The known VPNs that are connected on this PC.
pub fn detect() -> Vec<Vpn> {
    recognise(adapters())
}

/// The way a connection reached this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    ThisPc,
    Home,
    Tailscale,
    Vpn(&'static str),
    Internet,
}

impl Via {
    /// `peer` is the other device, `local` the address of this PC that it connected to.
    pub fn of(peer: IpAddr, local: Option<IpAddr>, vpns: &[Vpn]) -> Via {
        if peer.is_loopback() {
            Via::ThisPc
        } else if let Some(v) = vpns.iter().find(|v| local == Some(IpAddr::V4(v.ip))) {
            Via::Vpn(v.name)
        } else if reach::is_tailscale(peer) {
            Via::Tailscale
        } else if reach::is_private(peer) {
            Via::Home
        } else {
            Via::Internet
        }
    }

    /// Slower than the home network: start the stream at a lower quality.
    pub fn is_remote(self) -> bool {
        !matches!(self, Via::ThisPc | Via::Home)
    }

    pub fn describe(self) -> &'static str {
        match self {
            Via::ThisPc => "this PC",
            Via::Home => "home Wi-Fi",
            Via::Tailscale => "Tailscale",
            Via::Vpn(name) => name,
            Via::Internet => "internet",
        }
    }
}

#[cfg(windows)]
fn adapters() -> Vec<AdapterAddress> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    /// # Safety: `p` is null or a NUL-terminated UTF-16 string.
    unsafe fn text(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    // The list can grow between the call that reports its size and the next one.
    for _ in 0..4 {
        // u64 elements keep the buffer aligned for the structures Windows writes into it.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `first` points to at least `size` writable, aligned bytes.
        let rc = unsafe { GetAdaptersAddresses(u32::from(AF_INET), flags, std::ptr::null(), first, &mut size) };
        if rc == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if rc != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut next: *const IP_ADAPTER_ADDRESSES_LH = first;
        // SAFETY: on success Windows filled `buf` with linked lists whose pointers stay inside it,
        // and only AF_INET addresses were asked for (checked again below).
        unsafe {
            while let Some(a) = next.as_ref() {
                next = a.Next;
                if a.OperStatus != IfOperStatusUp {
                    continue;
                }
                let mut addr = a.FirstUnicastAddress;
                while let Some(u) = addr.as_ref() {
                    addr = u.Next;
                    let sa = u.Address.lpSockaddr;
                    if sa.is_null() || (*sa).sa_family != AF_INET {
                        continue;
                    }
                    let v4 = &*sa.cast::<SOCKADDR_IN>();
                    out.push(AdapterAddress {
                        name: text(a.FriendlyName),
                        description: text(a.Description),
                        ip: Ipv4Addr::from(u32::from_be(v4.sin_addr.S_un.S_addr)),
                        prefix: u.OnLinkPrefixLength,
                    });
                }
            }
        }
        return out;
    }
    Vec::new()
}

#[cfg(not(windows))]
fn adapters() -> Vec<AdapterAddress> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(name: &str, description: &str, ip: &str, prefix: u8) -> AdapterAddress {
        AdapterAddress { name: name.into(), description: description.into(), ip: ip.parse().unwrap(), prefix }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn sample() -> Vec<Vpn> {
        recognise(vec![
            adapter("Wi-Fi", "Intel(R) Wi-Fi 6 AX201", "192.168.1.18", 24),
            adapter("Radmin VPN", "Famatech Radmin VPN Ethernet Adapter", "26.10.20.30", 8),
            adapter("Tailscale", "Tailscale Tunnel", "100.101.102.103", 32),
            adapter("ZeroTier One [8056c2e21c000001]", "ZeroTier Virtual Port", "10.147.17.5", 24),
        ])
    }

    #[test]
    fn known_vpns_are_found_by_adapter() {
        let v = sample();
        assert_eq!(v.iter().map(|v| (v.name, v.phone)).collect::<Vec<_>>(), [("ZeroTier", true), ("Radmin VPN", false)]);
        assert_eq!(v[0].subnet(), "10.147.17.0/24");
        assert_eq!(v[1].subnet(), "26.0.0.0/8");
        assert!(v[0].contains(ip("10.147.17.200")) && !v[0].contains(ip("10.147.18.1")));
        // No address yet: not usable.
        assert!(recognise(vec![adapter("Radmin VPN", "Famatech Radmin VPN Ethernet Adapter", "169.254.3.4", 16)]).is_empty());
    }

    #[test]
    fn connections_are_sorted_by_the_address_they_arrived_at() {
        let v = sample();
        let via = |peer: &str, local: &str| Via::of(ip(peer), Some(ip(local)), &v);
        assert_eq!(via("10.147.17.9", "10.147.17.5"), Via::Vpn("ZeroTier"));
        assert_eq!(via("26.1.1.1", "26.10.20.30"), Via::Vpn("Radmin VPN"));
        assert_eq!(via("192.168.1.3", "192.168.1.18"), Via::Home);
        assert_eq!(via("100.97.1.2", "100.101.102.103"), Via::Tailscale);
        assert_eq!(via("49.36.1.1", "192.168.1.18"), Via::Internet);
        // A VPN-looking sender that came in through the router is still the internet.
        assert_eq!(via("26.1.1.1", "192.168.1.18"), Via::Internet);
        assert_eq!(via("127.0.0.1", "127.0.0.1"), Via::ThisPc);
        assert!(Via::Vpn("ZeroTier").is_remote() && !Via::Home.is_remote());
    }

    #[cfg(windows)]
    #[test]
    fn windows_lists_its_adapters() {
        let list = adapters();
        assert!(list.iter().any(|a| a.ip.is_loopback() && a.prefix == 8), "{list:?}");
        assert!(list.iter().all(|a| !a.description.is_empty() && !a.name.is_empty()), "{list:?}");
    }
}
