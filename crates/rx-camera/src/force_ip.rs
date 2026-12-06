//! GVCP FORCEIP (cmd 0x0004 / ack 0x0005): assign a temporary IP to a device by MAC, e.g. one
//! that answers discovery from a foreign subnet. aravis-port v0.3.0 has no ForceIP (gap A.2-2),
//! so the packet is built here (layout: GigE Vision spec).
//!
//! Payload (56 bytes, big endian): 0 reserved(2), 2 MAC(6), 8 reserved(12), 20 IP(4),
//! 24 reserved(12), 36 subnet mask(4), 40 reserved(12), 52 default gateway(4).

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use crate::nic::Nic;

pub const GVCP_PORT: u16 = 3956;
const FORCEIP_CMD: u16 = 0x0004;
const FORCEIP_ACK: u16 = 0x0005;
const PAYLOAD_LEN: u16 = 56;

/// Parses `aa:bb:cc:dd:ee:ff` (also `-` separated).
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = s.trim().split([':', '-']).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (m, p) in mac.iter_mut().zip(parts) {
        *m = u8::from_str_radix(p, 16).ok()?;
    }
    Some(mac)
}

/// The FORCEIP command packet (8-byte GVCP header with "acknowledge" flag + payload).
pub fn build_packet(
    req_id: u16,
    mac: [u8; 6],
    ip: Ipv4Addr,
    mask: Ipv4Addr,
    gateway: Ipv4Addr,
) -> Vec<u8> {
    let mut p = Vec::with_capacity(8 + PAYLOAD_LEN as usize);
    p.push(0x42);
    p.push(0x01); // acknowledge required
    p.extend_from_slice(&FORCEIP_CMD.to_be_bytes());
    p.extend_from_slice(&PAYLOAD_LEN.to_be_bytes());
    p.extend_from_slice(&req_id.to_be_bytes());
    let mut payload = [0u8; PAYLOAD_LEN as usize];
    payload[2..8].copy_from_slice(&mac);
    payload[20..24].copy_from_slice(&ip.octets());
    payload[36..40].copy_from_slice(&mask.octets());
    payload[52..56].copy_from_slice(&gateway.octets());
    p.extend_from_slice(&payload);
    p
}

/// `Some(status)` when `buf` is the FORCEIP acknowledge for `req_id`.
pub fn parse_ack(buf: &[u8], req_id: u16) -> Option<u16> {
    if buf.len() < 8 {
        return None;
    }
    let status = u16::from_be_bytes([buf[0], buf[1]]);
    let cmd = u16::from_be_bytes([buf[2], buf[3]]);
    let id = u16::from_be_bytes([buf[6], buf[7]]);
    (cmd == FORCEIP_ACK && id == req_id).then_some(status)
}

/// Broadcasts FORCEIP on `nic` and waits for the acknowledge.
pub fn force_ip(
    nic: &Nic,
    mac: [u8; 6],
    ip: Ipv4Addr,
    mask: Ipv4Addr,
    gateway: Ipv4Addr,
    timeout: Duration,
) -> Result<(), String> {
    let sock = UdpSocket::bind(SocketAddrV4::new(nic.ip, 0)).map_err(|e| e.to_string())?;
    sock.set_broadcast(true).map_err(|e| e.to_string())?;
    let req_id = (std::process::id() as u16) | 1;
    let pkt = build_packet(req_id, mac, ip, mask, gateway);
    let targets = [
        nic.broadcast.unwrap_or(Ipv4Addr::BROADCAST),
        Ipv4Addr::BROADCAST,
    ];
    for t in targets {
        sock.send_to(&pkt, SocketAddrV4::new(t, GVCP_PORT))
            .map_err(|e| format!("send to {t}: {e}"))?;
    }
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 576];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("no acknowledge from the device (timeout)".into());
        }
        sock.set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .map_err(|e| e.to_string())?;
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => match parse_ack(&buf[..n], req_id) {
                Some(0) => return Ok(()),
                Some(status) => return Err(format!("device answered with status 0x{status:04X}")),
                None => continue,
            },
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_layout() {
        let p = build_packet(
            0x1234,
            [0x00, 0x11, 0x22, 0x33, 0x44, 0x55],
            Ipv4Addr::new(192, 168, 1, 50),
            Ipv4Addr::new(255, 255, 255, 0),
            Ipv4Addr::new(192, 168, 1, 1),
        );
        assert_eq!(p.len(), 64);
        assert_eq!(&p[..8], &[0x42, 0x01, 0x00, 0x04, 0x00, 0x38, 0x12, 0x34]);
        assert_eq!(&p[10..16], &[0x00, 0x11, 0x22, 0x33, 0x44, 0x55]);
        assert_eq!(&p[28..32], &[192, 168, 1, 50]);
        assert_eq!(&p[44..48], &[255, 255, 255, 0]);
        assert_eq!(&p[60..64], &[192, 168, 1, 1]);
    }

    #[test]
    fn ack_and_mac() {
        assert_eq!(parse_ack(&[0, 0, 0, 5, 0, 0, 0x12, 0x34], 0x1234), Some(0));
        assert_eq!(
            parse_ack(&[0x80, 0x06, 0, 5, 0, 0, 0x12, 0x34], 0x1234),
            Some(0x8006)
        );
        assert_eq!(parse_ack(&[0, 0, 0, 3, 0, 0, 0x12, 0x34], 0x1234), None);
        assert_eq!(
            parse_mac("00:11:22:aa:BB:cc"),
            Some([0, 0x11, 0x22, 0xaa, 0xbb, 0xcc])
        );
        assert_eq!(parse_mac("00-11-22-33-44-55").map(|m| m[5]), Some(0x55));
        assert_eq!(parse_mac("00:11:22"), None);
    }
}
