//! HyperX Cloud II Wireless over USB/HID, without NGENUITY.
//!
//! Port of providers/hyperx.py. Protocol (Sapd/HeadsetControl's
//! hyperx_cloud_2_wireless device, which lists the same two product ids):
//!
//!   * the dongle's vendor collection, usage page 0xFF90 / usage 0x0303. It
//!     has to be picked by usage: HeadsetControl gives interface 0 for it
//!     while a dongle here reports it on interface 3, and the same dongle
//!     carries four collections on that interface (000c, ff00, ff90, ffc0),
//!     so taking the first one would talk to the wrong endpoint.
//!   * request: 52 bytes, 06 ff bb <cmd> 00 ...   (0x06 is the report id)
//!   * reply:   20 bytes, its first four bytes echo the request: 06 ff bb <cmd>
//!       cmd 02, battery:  reply[7] = percent, reply[5..6] = millivolts
//!       cmd 03, charging: reply[4] == 1 means charging
//!
//! A reply that does not echo the command is ignored, and a level above 100
//! is refused rather than shown as a made-up number.

use std::time::Duration;

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const VID: u16 = 0x03F0;
const USAGE_PAGE: u16 = 0xFF90;
const USAGE: u16 = 0x0303;

const CMD_LEVEL: u8 = 0x02;
const CMD_CHARGING: u8 = 0x03;
const LEVEL_INDEX: usize = 0x07;
const CHARGING_INDEX: usize = 0x04;

/// HeadsetControl waits 100 ms between request and read.
const WRITE_WAIT: Duration = Duration::from_millis(100);
const READ_TIMEOUT_MS: u32 = 1000;
/// The reply is 20 bytes, echo first; reads are sized by the collection's
/// input report length, so only the tests need the constant.
#[cfg(test)]
const REPLY_LEN: usize = 20;

/// Cloud II Wireless. 0x0696 is the older dongle revision, 0x018b the newer.
const PIDS: &[(u16, &str)] = &[(0x0696, "HyperX Cloud II Wireless"), (0x018B, "HyperX Cloud II Wireless")];

pub fn make_request(cmd: u8) -> Vec<u8> {
    let mut f = vec![0x06u8, 0xFF, 0xBB, cmd, 0x00];
    f.resize(52, 0);
    f
}

pub fn parse_level(r: &[u8]) -> Option<u8> {
    if r.len() <= LEVEL_INDEX {
        return None;
    }
    if r[..4] != [0x06, 0xFF, 0xBB, CMD_LEVEL] {
        return None;
    }
    let level = r[LEVEL_INDEX];
    (level <= 100).then_some(level)
}

pub fn parse_charging(r: &[u8]) -> Option<bool> {
    if r.len() <= CHARGING_INDEX {
        return None;
    }
    if r[..4] != [0x06, 0xFF, 0xBB, CMD_CHARGING] {
        return None;
    }
    Some(r[CHARGING_INDEX] == 1)
}

#[derive(Default)]
pub struct HyperX {
    diag: Vec<String>,
}

impl HyperX {
    /// The battery collection by usage page/usage. Without it nothing is
    /// written: the other collections on that interface are not the battery
    /// endpoint, so the probe only lists what the dongle offers.
    fn pick<'a>(&mut self, infos: &[&'a Collection]) -> Option<&'a Collection> {
        infos
            .iter()
            .find(|d| d.usage_page == USAGE_PAGE && d.usage == USAGE)
            .copied()
            .or_else(|| {
                let offered = infos
                    .iter()
                    .map(|d| format!("{:04x}:{:04x}", d.usage_page, d.usage))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.diag
                    .push(format!("  无 usage {USAGE_PAGE:04x}:{USAGE:04x} 集合（找到：{offered}）"));
                None
            })
    }

    fn query(&mut self, d: &Collection, cmd: u8) -> Option<Vec<u8>> {
        let hid = Hid::open(&d.path, d.input_len, d.output_len)?;
        if !hid.write(&make_request(cmd)) {
            self.diag.push(format!("  cmd {cmd:02x}：写入失败"));
            return None;
        }
        std::thread::sleep(WRITE_WAIT);
        let Some(r) = hid.read(READ_TIMEOUT_MS) else {
            self.diag.push(format!("  cmd {cmd:02x}：无回复"));
            return None;
        };
        self.diag
            .push(format!("  cmd {cmd:02x} 回复: {}", hex(&r)));
        Some(r)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .take(16)
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Provider for HyperX {
    fn name(&self) -> &'static str {
        "hyperx"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for (pid, name) in PIDS {
            let mine: Vec<&Collection> = infos
                .iter()
                .filter(|d| d.pid == *pid && !seen.contains(&d.path))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let Some(d) = self.pick(&mine) else { continue };
            seen.push(d.path.clone());
            self.diag.push(format!(
                "[HyperX] pid={pid:04x} '{name}' iface={} {:04x}:{:04x}",
                d.interface, d.usage_page, d.usage
            ));
            let Some(r) = self.query(d, CMD_LEVEL) else {
                continue;
            };
            let Some(level) = parse_level(&r) else {
                continue;
            };
            let charging = self
                .query(d, CMD_CHARGING)
                .and_then(|r| parse_charging(&r))
                .unwrap_or(false);
            out.push(Device {
                key: format!("hyperx:{pid:04x}"),
                name: name.to_string(),
                level,
                charging,
                online: true,
                kind: Kind::Headset,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            });
        }
        out
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_frame() {
        let f = make_request(CMD_LEVEL);
        assert_eq!(f.len(), 52);
        assert_eq!(&f[..5], &[0x06, 0xFF, 0xBB, 0x02, 0x00]);
        assert!(f[5..].iter().all(|&b| b == 0));
    }

    #[test]
    fn level_parsing() {
        // the 20-byte reply echoes the request: 06 ff bb 02 ... [7]=67
        let mut r = vec![0u8; REPLY_LEN];
        r[..4].copy_from_slice(&[0x06, 0xFF, 0xBB, CMD_LEVEL]);
        r[5] = 0x30;
        r[6] = 0x15; // millivolts 0x1530
        r[7] = 67;
        assert_eq!(parse_level(&r), Some(67));
        // a reply to the other command is not a level
        r[3] = CMD_CHARGING;
        assert_eq!(parse_level(&r), None);
        // above 100 is refused
        r[3] = CMD_LEVEL;
        r[7] = 101;
        assert_eq!(parse_level(&r), None);
        assert_eq!(parse_level(&[]), None);
    }

    #[test]
    fn charging_parsing() {
        let mut r = vec![0u8; REPLY_LEN];
        r[..4].copy_from_slice(&[0x06, 0xFF, 0xBB, CMD_CHARGING]);
        r[4] = 1;
        assert_eq!(parse_charging(&r), Some(true));
        r[4] = 0;
        assert_eq!(parse_charging(&r), Some(false));
        r[3] = CMD_LEVEL;
        assert_eq!(parse_charging(&r), None);
    }
}
