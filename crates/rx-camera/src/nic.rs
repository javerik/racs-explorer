//! Local IPv4 network interfaces used for discovery (aravis-port has no NIC enumeration, gap A.2-1).

use std::net::Ipv4Addr;

/// One IPv4 address of a local interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nic {
    pub name: String,
    pub ip: Ipv4Addr,
    pub netmask: Ipv4Addr,
    /// Directed broadcast address, if the OS reports one.
    pub broadcast: Option<Ipv4Addr>,
}

impl Nic {
    /// True if `ip` is in this interface's subnet.
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let m = u32::from(self.netmask);
        u32::from(self.ip) & m == u32::from(ip) & m
    }
}

/// Container/VPN bridges have no cameras and each costs a discovery timeout.
const SKIP_PREFIXES: &[&str] = &["docker", "br-", "veth", "virbr", "wg", "tun", "tap", "zt"];

/// All non-loopback IPv4 interfaces (loopback only when `include_loopback`).
pub fn list_nics(include_loopback: bool) -> std::io::Result<Vec<Nic>> {
    let mut out = Vec::new();
    for iface in if_addrs::get_if_addrs()? {
        if SKIP_PREFIXES.iter().any(|p| iface.name.starts_with(p)) {
            continue;
        }
        if iface.is_loopback() && !include_loopback {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = &iface.addr {
            out.push(Nic {
                name: iface.name.clone(),
                ip: v4.ip,
                netmask: v4.netmask,
                broadcast: v4.broadcast,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.ip.cmp(&b.ip)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subnet_contains() {
        let nic = Nic {
            name: "eth0".into(),
            ip: Ipv4Addr::new(169, 254, 1, 1),
            netmask: Ipv4Addr::new(255, 255, 0, 0),
            broadcast: None,
        };
        assert!(nic.contains(Ipv4Addr::new(169, 254, 200, 3)));
        assert!(!nic.contains(Ipv4Addr::new(192, 168, 0, 3)));
    }
}
