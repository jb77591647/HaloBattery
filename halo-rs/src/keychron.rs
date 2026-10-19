//! Keychron wireless devices over their receiver (Ultra-Link 8K) or cable,
//! without Keychron's own software.
//!
//! Port of providers/keychron.py. Protocol from csutcliff/keychron-battery-dkms:
//!
//!   * the vendor collection on interface 4 - the interface number is the only
//!     handle that module uses to find it;
//!   * request: a 64-byte *feature* report `b3 06 00 ...` (report id 0xB3,
//!     command 0x06 status);
//!   * reply: a 64-byte input report `b4 06 ... <level> ...`, the battery in
//!     byte 20, accepted only when it is 100 or less;
//!   * up to three attempts, 100 ms apart, with a 500 ms wait for each reply.
//!
//! The reply carries no charging flag, so none is reported.

use std::thread;
use std::time::Duration;

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const VID: u16 = 0x3434;

const VENDOR_INTERFACE: i32 = 4;

const REPORT_ID_CMD: u8 = 0xB3;
const REPORT_ID_RESP: u8 = 0xB4;
const CMD_STATUS: u8 = 0x06;
const BATTERY_OFFSET: usize = 20;
const REPORT_SIZE: usize = 64;

const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(100);
const READ_TIMEOUT_MS: u32 = 500;
const FLUSH_TIMEOUT_MS: u32 = 30;

const PIDS: &[(u16, &str, Kind)] = &[
    (0xD028, "Keychron Ultra-Link 8K", Kind::Other), // a receiver: whatever is paired
    (0xD048, "Keychron M5", Kind::Mouse),
];

pub fn make_request() -> Vec<u8> {
    let mut f = vec![REPORT_ID_CMD, CMD_STATUS];
    f.resize(REPORT_SIZE, 0);
    f
}

/// Percent from a status reply, or None when this is not one.
pub fn parse_level(r: &[u8]) -> Option<u8> {
    if r.len() <= BATTERY_OFFSET {
        return None;
    }
    if r[0] != REPORT_ID_RESP || r[1] != CMD_STATUS {
        return None;
    }
    let level = r[BATTERY_OFFSET];
    (level <= 100).then_some(level)
}

#[derive(Default)]
pub struct Keychron {
    diag: Vec<String>,
}

impl Keychron {
    fn pick<'a>(&mut self, infos: &[&'a Collection]) -> Option<&'a Collection> {
        if let Some(d) = infos.iter().find(|d| d.interface == VENDOR_INTERFACE) {
            return Some(d);
        }
        self.diag.push(format!(
            "  无接口 {VENDOR_INTERFACE} 集合；回退到第一个（共 {} 个）",
            infos.len()
        ));
        infos.first().copied()
    }

    fn query(&mut self, d: &Collection) -> Option<u8> {
        let hid = Hid::open(&d.path, d.input_len, d.output_len)?;
        let req = make_request();
        for attempt in 1..=ATTEMPTS {
            if attempt > 1 {
                thread::sleep(RETRY_DELAY);
            }
            if !hid.set_feature(&req) {
                self.diag.push(format!("  第 {attempt} 次发送失败"));
                continue;
            }
            // replies still queued from a previous round are dropped first
            for _ in 0..4 {
                if hid.read(FLUSH_TIMEOUT_MS).is_none() {
                    break;
                }
            }
            let Some(r) = hid.read(READ_TIMEOUT_MS) else {
                self.diag.push(format!("  第 {attempt} 次：无回复"));
                continue;
            };
            self.diag.push(format!("  第 {attempt} 次回复: {}", hex(&r, 24)));
            if let Some(level) = parse_level(&r) {
                return Some(level);
            }
        }
        self.diag.push("  回复中无可用电量".into());
        None
    }
}

fn hex(b: &[u8], n: usize) -> String {
    b.iter()
        .take(n)
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Provider for Keychron {
    fn name(&self) -> &'static str {
        "keychron"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for (pid, name, kind) in PIDS {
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
                "[Keychron] pid={pid:04x} '{name}' iface={} {:04x}:{:04x}",
                d.interface, d.usage_page, d.usage
            ));
            let Some(level) = self.query(d) else {
                continue;
            };
            out.push(Device {
                key: format!("keychron:{pid:04x}"),
                name: name.to_string(),
                level,
                charging: false,
                online: true,
                kind: *kind,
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
        let f = make_request();
        assert_eq!(f.len(), 64);
        assert_eq!(&f[..2], &[0xB3, 0x06]);
        assert!(f[2..].iter().all(|&b| b == 0));
    }

    #[test]
    fn level_parsing() {
        // b4 06 ... battery in byte 20
        let mut r = vec![0u8; 64];
        r[0] = 0xB4;
        r[1] = 0x06;
        r[20] = 87;
        assert_eq!(parse_level(&r), Some(87));
        // wrong report id or command is not a reply
        r[0] = 0xB3;
        assert_eq!(parse_level(&r), None);
        r[0] = 0xB4;
        r[1] = 0x07;
        assert_eq!(parse_level(&r), None);
        // above 100 is refused
        r[1] = 0x06;
        r[20] = 101;
        assert_eq!(parse_level(&r), None);
        // too short
        assert_eq!(parse_level(&[0xB4, 0x06]), None);
    }
}
