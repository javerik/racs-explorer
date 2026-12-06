//! Discovery on every NIC concurrently (F-101). aravis-port applies its timeout per bind
//! address, so each interface is probed on its own thread.

use std::net::Ipv4Addr;
use std::time::Duration;

use aravis_port::net::{discover, DiscoveredDevice, DiscoveryOptions};

use crate::nic::Nic;

/// Result of probing one interface.
#[derive(Debug, Clone)]
pub struct NicDiscovery {
    pub nic: Nic,
    pub result: Result<Vec<DiscoveredDevice>, String>,
}

impl NicDiscovery {
    /// Devices whose IP lies outside this NIC's subnet (reachable by broadcast but not by
    /// unicast; offer Force IP).
    pub fn foreign_subnet(&self, dev: &DiscoveredDevice) -> bool {
        !self.nic.contains(dev.current_ip)
    }
}

/// Probe all `nics` in parallel; returns one entry per NIC in input order.
pub fn discover_all(nics: &[Nic], timeout: Duration) -> Vec<NicDiscovery> {
    let handles: Vec<_> = nics
        .iter()
        .cloned()
        .map(|nic| {
            std::thread::spawn(move || {
                let opts = DiscoveryOptions {
                    bind_addrs: vec![(nic.ip, nic.broadcast)],
                    timeout,
                };
                let result = discover(&opts).map_err(|e| e.to_string());
                NicDiscovery { nic, result }
            })
        })
        .collect();
    handles
        .into_iter()
        .zip(nics)
        .map(|(h, nic)| {
            h.join().unwrap_or_else(|_| NicDiscovery {
                nic: nic.clone(),
                result: Err("discovery thread panicked".into()),
            })
        })
        .collect()
}

/// How a user names a device (CLI positional, saved preference): IP, MAC, serial or id.
pub fn matches(dev: &DiscoveredDevice, key: &str) -> bool {
    let key = key.trim();
    if let Ok(ip) = key.parse::<Ipv4Addr>() {
        return dev.current_ip == ip;
    }
    let norm = |s: &str| s.to_ascii_lowercase().replace(['-', ':'], "");
    norm(&dev.mac.to_string()) == norm(key) || dev.serial == key || dev.id == key
}

/// Display label "Model  MAC  IP  (SN serial)".
pub fn label(dev: &DiscoveredDevice) -> String {
    format!(
        "{}  {}  {}  (SN {})",
        dev.model, dev.mac, dev.current_ip, dev.serial
    )
}
