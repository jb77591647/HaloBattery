//! NZXT Lift Elite Wireless over its dongle (1e71:2101) and on its USB cable
//! (1e71:2129), without NZXT CAM.
//!
//! No public protocol exists - every byte is from USBPcap captures of CAM
//! 4.76.5 (issue #148, confirmed on hardware by @MrBeat93). A request in a
//! 64-byte interrupt OUT report, a reply on interrupt IN, both starting 0x4e:
//! `4e 02 81 00 b0` asks for the mouse's telemetry property; the reply rides
//! a `4e 02 97` frame whose bytes 17-18 hold the percent (little-endian) and
//! byte 22 bit 0 the charging cable. Each reply is preceded by a `4e e5` ack
//! that the read loop skips.
//!
//! Both ids are asked; they are ONE device: one icon keyed on the receiver's
//! id, and the charging reading wins when both answer. A silent id never adds
//! a greyed twin beside the one that answers.

use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};

const VID: u16 = 0x1E71;
const RECEIVER_PID: u16 = 0x2101;
const CABLE_PID: u16 = 0x2129;
const SHARED_KEY: &str = "nzxt:2101";
const NAME: &str = "NZXT Lift Elite";

const VENDOR_PAGE: u16 = 0xFFCA;
const VENDOR_USAGE: u16 = 0x0001;

const MAGIC: u8 = 0x4E;
const TARGET_MOUSE: u8 = 0x02;
const REPLY_TELEMETRY: u8 = 0x97;
const ACK: u8 = 0xE5;

/// 4e 02 81 00 b0, zero padded to the 64 bytes the collection takes.
fn request_frame() -> Vec<u8> {
    let mut req = vec![MAGIC, TARGET_MOUSE, 0x81, 0x00, 0xB0];
    req.resize(64, 0);
    req
}

/// (level, millivolts, charging) from a telemetry reply, or None. A value
/// outside 0..100 is refused rather than shown.
fn parse_telemetry(r: &[u8]) -> Option<(u8, u16, bool)> {
    if r.len() < 27 {
        return None;
    }
    if r[0] != MAGIC || r[1] != TARGET_MOUSE || r[2] != REPLY_TELEMETRY {
        return None;
    }
    let level = r[17] as u16 | ((r[18] as u16) << 8);
    if level > 100 {
        return None;
    }
    let mv = ((r[8] as u16) << 8) | r[9] as u16;
    Some((level as u8, mv, r[22] & 0x01 != 0))
}

/// How long a silent dongle keeps its greyed icon (CAM open stops the answers).
const ASLEEP_KEEP: Duration = Duration::from_secs(300);
const READ_ATTEMPTS: u32 = 10;
const READ_TIMEOUT: u32 = 150;

pub struct Nzxt {
    diag: Vec<String>,
    last: Option<(u8, bool, Instant)>,
    chosen: Vec<String>, // the collection paths that answered
}

impl Default for Nzxt {
    fn default() -> Self {
        Nzxt {
            diag: Vec::new(),
            last: None,
            chosen: Vec::new(),
        }
    }
}

impl Nzxt {
    /// Ask one collection for the telemetry and read the reply.
    fn read(&mut self, c: &Collection) -> Option<(u8, u16, bool)> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        // Clear a stale reply from the previous poll.
        let _ = hid.read(1);
        if !hid.write(&request_frame()) {
            self.diag
                .push("    64 字节请求被拒（集合没有收下它）".into());
            return None;
        }
        for _ in 0..READ_ATTEMPTS {
            let Some(r) = hid.read(READ_TIMEOUT) else {
                continue;
            };
            if r.len() > 1 && r[0] == MAGIC && r[1] == ACK {
                self.diag.push("    ack".into());
                continue;
            }
            if let Some(found) = parse_telemetry(&r) {
                return Some(found);
            }
        }
        None
    }
}

impl crate::provider::Provider for Nzxt {
    fn name(&self) -> &'static str {
        "nzxt"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate_with_product(VID);
        let mut answered: Vec<(u8, bool)> = Vec::new();
        for pid in [RECEIVER_PID, CABLE_PID] {
            let label = if pid == RECEIVER_PID {
                "NZXT Lift Elite Wireless"
            } else {
                "NZXT Lift Elite (USB cable)"
            };
            let mine: Vec<&Collection> = infos.iter().filter(|c| c.pid == pid).collect();
            if mine.is_empty() {
                continue;
            }
            self.diag
                .push(format!("[NZXT] pid={pid:04x} '{label}'"));
            let mut order: Vec<&&Collection> = mine
                .iter()
                .filter(|c| c.usage_page == VENDOR_PAGE && c.usage == VENDOR_USAGE)
                .collect();
            if order.is_empty() {
                self.diag
                    .push("  设备上没有 ffca:0001 集合，未询问".into());
                continue;
            }
            // The collection that answered last time goes first.
            if let Some(chosen) = self
                .chosen
                .iter()
                .find(|p| order.iter().any(|c| c.path == **p))
                .cloned()
            {
                order.sort_by_key(|c| c.path != chosen);
            }
            let mut got = None;
            for c in order.iter().take(2) {
                self.diag.push(format!(
                    "  iface={} {:04x}:{:04x}",
                    c.interface, c.usage_page, c.usage
                ));
                if let Some(found) = self.read(c) {
                    self.diag.push(format!(
                        "  {}%（电芯 {} mV{}）",
                        found.0,
                        found.1,
                        if found.2 { "，充电线上" } else { "" }
                    ));
                    if !self.chosen.contains(&c.path) {
                        self.chosen.push(c.path.clone());
                    }
                    got = Some(found);
                    break;
                }
            }
            match got {
                Some((level, _mv, charging)) => {
                    self.last = Some((level, charging, Instant::now()));
                    answered.push((level, charging));
                }
                None => self.diag.push(format!("  pid={pid:04x}：无应答")),
            }
        }

        if let Some(&(level, charging)) = answered
            .iter()
            .find(|(_, chg)| *chg)
            .or_else(|| answered.first())
        {
            // One icon for the mouse on both of its ids: when both answer,
            // the charging reading wins.
            return vec![Device {
                key: SHARED_KEY.into(),
                name: NAME.into(),
                level,
                charging,
                online: true,
                kind: Kind::Mouse,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            }];
        }
        // While NZXT CAM itself is open the dongle stops answering: keep the
        // last value on a greyed icon, then hide it.
        if let Some((level, charging, t)) = self.last {
            if Instant::now().duration_since(t) < ASLEEP_KEEP {
                return vec![Device {
                    key: SHARED_KEY.into(),
                    name: NAME.into(),
                    level,
                    charging,
                    online: false,
                    kind: Kind::Mouse,
                    source: Source::Hid,
                    stale: true,
                    approx: String::new(),
                }];
            }
        }
        Vec::new()
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_frame_shape() {
        let req = request_frame();
        assert_eq!(&req[..5], &[0x4E, 0x02, 0x81, 0x00, 0xB0]);
        assert_eq!(req.len(), 64);
        assert!(req[5..].iter().all(|&b| b == 0));
    }

    #[test]
    fn telemetry_wireless_and_charging() {
        // The capture from the docstring: 76-77 % wireless.
        let mut r = vec![0u8; 27];
        r[0] = 0x4E;
        r[1] = 0x02;
        r[2] = 0x97;
        r[8] = 0x0F;
        r[9] = 0xFD; // 4093 mV
        r[17] = 0x4D;
        r[18] = 0x00; // 77 %
        assert_eq!(parse_telemetry(&r), Some((77, 4093, false)));
        r[8] = 0x10;
        r[9] = 0xFC; // 4348 mV while charging
        r[22] = 0x01;
        assert_eq!(parse_telemetry(&r), Some((77, 4348, true)));
    }

    #[test]
    fn telemetry_refuse() {
        // Wrong reply op, ack frame, and an out-of-range level.
        assert_eq!(parse_telemetry(&[0x4E, 0xE5, 0x00]), None);
        let mut r = vec![0u8; 27];
        r[0] = 0x4E;
        r[1] = 0x02;
        r[2] = 0x97;
        r[17] = 0xFF;
        r[18] = 0xFF;
        assert_eq!(parse_telemetry(&r), None);
        assert_eq!(parse_telemetry(&[0u8; 10]), None);
    }
}
