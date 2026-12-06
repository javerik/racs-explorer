//! Device events over the GVCP message channel (F-703).
//! aravis-port v0.3.0 has no event support (gap A.2-3), so the app binds a UDP socket, points the
//! device's message channel at it (bootstrap registers below) and acknowledges every packet.
//!
//! Packets: EVENT_CMD (0x00C0) carries a list of event items, EVENTDATA_CMD (0x00C2) one item
//! followed by data. An item is `reserved(2) id(2) stream_channel(2) block_id(2) ts_hi(4)
//! ts_lo(4)` (16 bytes); with the extended-id flag (0x10 in the header flags) it is 24 bytes:
//! `reserved(2) id(2) stream_channel(2) reserved(2) block_id64(8) ts_hi(4) ts_lo(4)`.
//! The vendor-specific log event 0x9300 carries `u32 value` + UTF-8 text.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Bootstrap registers of message channel 0.
pub const MCP: u32 = 0x0B00;
pub const MCDA: u32 = 0x0B10;
pub const MCTT: u32 = 0x0B14;
pub const MCRC: u32 = 0x0B18;

const EVENT_CMD: u16 = 0x00C0;
const EVENTDATA_CMD: u16 = 0x00C2;
const FLAG_EXTENDED_ID: u8 = 0x10;
/// Vendor-specific log event of 3D sensors: a number and a text.
pub const LOG_EVENT: u16 = 0x9300;

/// One received device event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEvent {
    pub id: u16,
    pub stream_channel: u16,
    pub block_id: u64,
    pub timestamp: u64,
    /// Event data (EVENTDATA only).
    pub data: Vec<u8>,
    /// Whole packet, for the "raw" log preference.
    pub raw: Vec<u8>,
}

impl DeviceEvent {
    /// Log line (`LogEvent: <ts> <u32> <text>` for 0x9300).
    pub fn log_line(&self, raw_hex: bool) -> String {
        let mut line = if self.id == LOG_EVENT && self.data.len() >= 4 {
            let v = u32::from_be_bytes([self.data[0], self.data[1], self.data[2], self.data[3]]);
            let text = String::from_utf8_lossy(&self.data[4..]);
            format!(
                "LogEvent: {} {v} {}",
                self.timestamp,
                text.trim_end_matches('\0').trim_end()
            )
        } else {
            format!(
                "Event 0x{:04X} (channel {}, block {}, ts {}, {} data bytes)",
                self.id,
                self.stream_channel,
                self.block_id,
                self.timestamp,
                self.data.len()
            )
        };
        if raw_hex {
            line.push_str("  raw:");
            for b in &self.raw {
                line.push_str(&format!(" {b:02X}"));
            }
        }
        line
    }
}

/// Parses one message-channel packet. Returns `(req_id, events)`; `None` if it is not an event.
pub fn parse_packet(pkt: &[u8]) -> Option<(u16, Vec<DeviceEvent>)> {
    if pkt.len() < 8 || pkt[0] != 0x42 {
        return None;
    }
    let flags = pkt[1];
    let cmd = u16::from_be_bytes([pkt[2], pkt[3]]);
    let len = usize::from(u16::from_be_bytes([pkt[4], pkt[5]]));
    let req_id = u16::from_be_bytes([pkt[6], pkt[7]]);
    let body = &pkt[8..(8 + len).min(pkt.len())];
    let ext = flags & FLAG_EXTENDED_ID != 0;
    let item_len = if ext { 24 } else { 16 };
    let item = |b: &[u8]| -> DeviceEvent {
        let be16 = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
        let be32 = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let (block_id, ts_at) = if ext {
            (u64::from(be32(8)) << 32 | u64::from(be32(12)), 16)
        } else {
            (u64::from(be16(6)), 8)
        };
        DeviceEvent {
            id: be16(2),
            stream_channel: be16(4),
            block_id,
            timestamp: u64::from(be32(ts_at)) << 32 | u64::from(be32(ts_at + 4)),
            data: Vec::new(),
            raw: pkt.to_vec(),
        }
    };
    let events = match cmd {
        EVENT_CMD => body.chunks_exact(item_len).map(item).collect(),
        EVENTDATA_CMD if body.len() >= item_len => {
            let mut e = item(&body[..item_len]);
            e.data = body[item_len..].to_vec();
            vec![e]
        }
        _ => return None,
    };
    Some((req_id, events))
}

/// Acknowledge for a received `cmd` packet.
pub fn ack_packet(pkt: &[u8]) -> Option<[u8; 8]> {
    if pkt.len() < 8 {
        return None;
    }
    let cmd = u16::from_be_bytes([pkt[2], pkt[3]]);
    let ack = cmd.wrapping_add(1).to_be_bytes();
    Some([0, 0, ack[0], ack[1], 0, 0, pkt[6], pkt[7]])
}

/// Receive thread for one message channel; dropping it stops the thread.
pub struct EventListener {
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    pub local: SocketAddr,
}

impl EventListener {
    /// Binds a socket on the interface that reaches `device` and spawns the receive loop.
    /// The caller writes `local.port()` / `local.ip()` into MCP / MCDA.
    pub fn start(
        device: SocketAddr,
        on_event: impl Fn(DeviceEvent) + Send + 'static,
    ) -> std::io::Result<Self> {
        // The local address that routes to the device is the one the device must send to.
        let probe = UdpSocket::bind("0.0.0.0:0")?;
        probe.connect(device)?;
        let local_ip = probe.local_addr()?.ip();
        let sock = UdpSocket::bind(SocketAddr::new(local_ip, 0))?;
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let local = sock.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let join = std::thread::Builder::new()
            .name("gvcp-events".into())
            .spawn(move || {
                let mut buf = [0u8; 1500];
                while !stop2.load(Ordering::Relaxed) {
                    let Ok((n, from)) = sock.recv_from(&mut buf) else {
                        continue;
                    };
                    let pkt = &buf[..n];
                    // Acknowledge when requested (flag bit 0), even for packets we can't parse.
                    if pkt.len() >= 2 && pkt[1] & 0x01 != 0 {
                        if let Some(ack) = ack_packet(pkt) {
                            let _ = sock.send_to(&ack, from);
                        }
                    }
                    if let Some((_, events)) = parse_packet(pkt) {
                        for e in events {
                            on_event(e);
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            join: Some(join),
            local,
        })
    }
}

impl Drop for EventListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(flags: u8, cmd: u16, body: &[u8], req: u16) -> Vec<u8> {
        let mut p = vec![0x42, flags];
        p.extend_from_slice(&cmd.to_be_bytes());
        p.extend_from_slice(&(body.len() as u16).to_be_bytes());
        p.extend_from_slice(&req.to_be_bytes());
        p.extend_from_slice(body);
        p
    }

    #[test]
    fn at_log_event() {
        let mut body = vec![0, 0, 0x93, 0x00, 0, 0, 0, 7, 0, 0, 0, 1, 0, 0, 0, 2];
        body.extend_from_slice(&42u32.to_be_bytes());
        body.extend_from_slice(b"hello\0");
        let pkt = header(0x01, EVENTDATA_CMD, &body, 9);
        let (req, ev) = parse_packet(&pkt).unwrap();
        assert_eq!(req, 9);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].id, LOG_EVENT);
        assert_eq!(ev[0].block_id, 7);
        assert_eq!(ev[0].timestamp, (1u64 << 32) | 2);
        assert_eq!(
            ev[0].log_line(false),
            format!("LogEvent: {} 42 hello", (1u64 << 32) | 2)
        );
        assert!(ev[0].log_line(true).contains("raw: 42 01 00 C2"));
        assert_eq!(ack_packet(&pkt).unwrap(), [0, 0, 0, 0xC3, 0, 0, 0, 9]);
    }

    #[test]
    fn event_list_and_extended() {
        let item = [0, 0, 0x90, 0x01, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 5];
        let body = [item, item].concat();
        let (_, ev) = parse_packet(&header(0, EVENT_CMD, &body, 1)).unwrap();
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[1].id, 0x9001);
        assert_eq!(ev[1].timestamp, 5);

        let ext = [
            0, 0, 0x90, 0x02, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 9,
        ];
        let (_, ev) = parse_packet(&header(FLAG_EXTENDED_ID, EVENT_CMD, &ext, 1)).unwrap();
        assert_eq!(ev[0].id, 0x9002);
        assert_eq!(ev[0].stream_channel, 1);
        assert_eq!(ev[0].block_id, (1u64 << 32) | 2);
        assert_eq!(ev[0].timestamp, 9);
        assert!(parse_packet(&header(0, 0x0080, &[], 1)).is_none());
    }

    #[test]
    fn listener_acks_and_delivers() {
        let dev = UdpSocket::bind("127.0.0.1:0").unwrap();
        dev.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let l = EventListener::start(dev.local_addr().unwrap(), move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        let mut body = vec![0, 0, 0x93, 0x00, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 3];
        body.extend_from_slice(&7u32.to_be_bytes());
        body.extend_from_slice(b"boot");
        dev.send_to(&header(0x01, EVENTDATA_CMD, &body, 0x55), l.local)
            .unwrap();
        let mut ack = [0u8; 16];
        let (n, _) = dev.recv_from(&mut ack).unwrap();
        assert_eq!(&ack[..n], &[0, 0, 0, 0xC3, 0, 0, 0, 0x55]);
        let e = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(e.log_line(false), "LogEvent: 3 7 boot");
    }
}
