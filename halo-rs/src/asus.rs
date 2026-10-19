//! ASUS ROG / TUF wireless mice, on their 2.4 GHz receiver or on the cable.
//!
//! Port of providers/asus.py. Protocol facts from G-Helper
//! (seerge/g-helper, app/Peripherals/Mouse/AsusMouse.cs and the model files
//! in app/Peripherals/Mouse/Models); only the ids, command and byte
//! positions are used here.
//!
//! The exchange, on the vendor collection of interface 0 ("mi_00"):
//!
//!     request   00 12 07          report id 0, command 12 07 (battery),
//!                                 zeros up to 65 bytes
//!     reply     00 12 07 ...      the echo of the command; after the report id:
//!                   byte 4        battery: a percentage, or a level 0..4
//!                                 on older models
//!                   byte 9        charging when not 0
//!     error     00 ff aa ...      the mouse does not know the command
//!     zeros     00 00 00 ...      no reply (the mouse is off or asleep)
//!
//! hidapi on Windows leaves out report id 0, so a reply starts with 12 07.
//! A reply with the report id in front is accepted too (the offset helper
//! handles both).
//!
//! G-Helper takes a battery value of 0 without charging as "the mouse is in
//! standby", not as an empty battery. This provider does the same: no
//! reading.
//!
//! Not included (a different collection, report id or byte position in
//! G-Helper, and none was on hand to test): the OMNI receiver (0B05:1ACE),
//! the Harpe II Ace, Keris II Ace / Origin, Harpe Ace Mini / Extreme, Strix
//! Carry, Gladius II Wireless and the MD200.

use std::collections::HashMap;

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const VID: u16 = 0x0B05;
const INTERFACE: i32 = 0;

const ECHO: (u8, u8) = (0x12, 0x07);
const ERROR: (u8, u8) = (0xFF, 0xAA);
const PACKET: usize = 65; // report id + 64
const LEVEL_BYTE: usize = 4; // after the echo is found at 0 and 1
const CHARGING_BYTE: usize = 9;

const READ_TIMEOUT_MS: u32 = 300; // G-Helper's USB timeout
const READ_ATTEMPTS: u32 = 8; // other reports on the collection are skipped
const WRITE_ATTEMPTS: u32 = 3;

const PERCENT: u8 = 1;
const STEPS: u8 = 25; // scale of the battery byte on older models

/// pid -> (name, scale). Wired and wireless pids of one mouse share the
/// name, so they share one icon.
const KNOWN: &[(u16, &str, u8)] = &[
    (0x1A72, "ROG Gladius III Aimpoint", PERCENT),
    (0x1A70, "ROG Gladius III Aimpoint", PERCENT),
    (0x1B0C, "ROG Gladius III Eva 2", PERCENT),
    (0x1B0A, "ROG Gladius III Eva 2", PERCENT),
    (0x197F, "ROG Gladius III Wireless", PERCENT),
    (0x197D, "ROG Gladius III Wireless", PERCENT),
    (0x1A1A, "ROG Chakram X", PERCENT),
    (0x1A18, "ROG Chakram X", PERCENT),
    (0x1A94, "ROG Harpe Ace Aim Lab Edition", PERCENT),
    (0x1A92, "ROG Harpe Ace Aim Lab Edition", PERCENT),
    (0x1A68, "ROG Keris Wireless Aimpoint", PERCENT),
    (0x1A66, "ROG Keris Wireless Aimpoint", PERCENT),
    (0x1979, "ROG Spatha X", PERCENT),
    (0x1977, "ROG Spatha X", PERCENT),
    (0x19F4, "TUF Gaming M4 Wireless", PERCENT),
    (0x1A8D, "TX Gaming Mouse", PERCENT),
    (0x1AF5, "TX Gaming Mouse Mini", PERCENT),
    (0x1AF3, "TX Gaming Mouse Mini", PERCENT),
    (0x1C57, "TUF Gaming Mini Miku Edition", PERCENT),
    (0x1C56, "TUF Gaming Mini Miku Edition", PERCENT),
    // older models: the battery byte is a level 0..4, G-Helper multiplies by 25
    (0x18E5, "ROG Chakram", STEPS),
    (0x18E3, "ROG Chakram", STEPS),
    (0x1960, "ROG Keris Wireless", STEPS),
    (0x195E, "ROG Keris Wireless", STEPS),
    (0x1A59, "ROG Keris EVA Edition", STEPS),
    (0x1A57, "ROG Keris EVA Edition", STEPS),
    (0x1908, "ROG Pugio II", STEPS),
    (0x1906, "ROG Pugio II", STEPS),
    (0x1949, "ROG Strix Impact II Wireless", STEPS),
    (0x1947, "ROG Strix Impact II Wireless", STEPS),
];

fn request() -> Vec<u8> {
    let mut f = vec![0x00u8, 0x12, 0x07];
    f.resize(PACKET, 0);
    f
}

/// Where `pair` starts in a reply: 0 (hidapi left out report id 0) or 1
/// (report id in front). None when the reply does not start with it.
fn offset(r: &[u8], pair: (u8, u8)) -> Option<usize> {
    if r.len() > 1 && (r[0], r[1]) == pair {
        return Some(0);
    }
    if r.len() > 2 && r[0] == 0x00 && (r[1], r[2]) == pair {
        return Some(1);
    }
    None
}

fn has_echo(r: &[u8]) -> bool {
    offset(r, ECHO).is_some()
}

fn is_error(r: &[u8]) -> bool {
    offset(r, ERROR).is_some()
}

/// A reply that echoes 12 07 -> (level, charging, approx text). None for
/// anything else, for the standby value (0 and not charging) and for a value
/// out of range.
pub fn parse_reply(r: &[u8], scale: u8) -> Option<(u8, bool, String)> {
    let m = offset(r, ECHO)?;
    if r.len() < m + CHARGING_BYTE + 1 {
        return None;
    }
    let raw = r[m + LEVEL_BYTE];
    let charging = r[m + CHARGING_BYTE] != 0;
    if raw == 0 && !charging {
        return None; // standby, not empty
    }
    if scale == STEPS {
        if raw > 4 {
            return None;
        }
        let level = raw * STEPS;
        let text = format!("约 {level}%{}", if charging { "，充电中" } else { "" });
        return Some((level, charging, text));
    }
    if raw > 100 {
        return None;
    }
    Some((raw, charging, String::new()))
}

#[derive(Default)]
pub struct Asus {
    diag: Vec<String>,
}

impl Asus {
    /// -> (level, charging, approx); None when the mouse said nothing useful.
    fn read(&mut self, d: &Collection, scale: u8) -> Option<(u8, bool, String)> {
        let hid = Hid::open(&d.path, d.input_len, d.output_len)?;
        let req = request();
        for _ in 0..WRITE_ATTEMPTS {
            if !hid.write(&req) {
                self.diag.push("    写入失败".into());
                return None;
            }
            for _ in 0..READ_ATTEMPTS {
                let Some(r) = hid.read(READ_TIMEOUT_MS) else {
                    break; // timeout: send the request again
                };
                if is_error(&r) {
                    self.diag.push(format!("    回复：错误 {}", hex(&r, 12)));
                    return None;
                }
                if r.iter().all(|&b| b == 0) {
                    self.diag.push("    回复：全零（关机或休眠）".into());
                    return None;
                }
                if !has_echo(&r) {
                    continue; // a button or profile event: skip it
                }
                self.diag.push(format!("    回复: {}", hex(&r, 12)));
                let res = parse_reply(&r, scale);
                if res.is_none() {
                    self.diag
                        .push("    电量 0 且未充电（待机），或超出范围".into());
                }
                return res;
            }
        }
        self.diag.push("    未收到带 12 07 回显的回复".into());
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

impl Provider for Asus {
    fn name(&self) -> &'static str {
        "asus"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);

        let mut found: HashMap<String, (u8, bool, String)> = HashMap::new();
        for d in &infos {
            let Some((name, scale)) = KNOWN
                .iter()
                .find(|(p, _, _)| *p == d.pid)
                .map(|(_, n, s)| (*n, *s))
            else {
                continue;
            };
            if d.interface != INTERFACE || d.usage_page < 0xFF00 {
                continue; // only the vendor collection
            }
            self.diag.push(format!(
                "[ASUS] {name} pid={:04x} usage={:04x}:{:04x}",
                d.pid, d.usage_page, d.usage
            ));
            let Some(res) = self.read(d, scale) else {
                continue;
            };
            self.diag.push(format!(
                "  -> {}{}",
                if res.2.is_empty() {
                    format!("{}%", res.0)
                } else {
                    res.2.clone()
                },
                if res.1 { "（充电）" } else { "" }
            ));
            // the same mouse on the cable and on the receiver: keep the
            // charging reading
            let entry = found
                .entry(name.to_string())
                .or_insert((res.0, res.1, res.2.clone()));
            if res.1 && !entry.1 {
                *entry = res;
            }
        }

        found
            .into_iter()
            .map(|(name, (level, charging, approx))| Device {
                key: format!("asus:{}", name.to_ascii_lowercase().replace(' ', "-")),
                name,
                level,
                charging,
                online: true,
                kind: Kind::Mouse,
                source: Source::Hid,
                stale: false,
                approx,
            })
            .collect()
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
        let f = request();
        assert_eq!(f.len(), 65);
        assert_eq!(&f[..3], &[0x00, 0x12, 0x07]);
        assert!(f[3..].iter().all(|&b| b == 0));
    }

    #[test]
    fn offset_detection() {
        // hidapi on Windows leaves out report id 0: reply starts 12 07
        let bare = [0x12, 0x07, 0x00, 0x00, 0x55, 0, 0, 0, 0, 0x01];
        assert_eq!(offset(&bare, ECHO), Some(0));
        assert!(has_echo(&bare));
        // with the report id in front the echo sits one byte along
        let mut with_id = vec![0x00u8];
        with_id.extend_from_slice(&bare);
        assert_eq!(offset(&with_id, ECHO), Some(1));
        // the error frame
        assert!(is_error(&[0xFF, 0xAA, 0, 0]));
        assert!(is_error(&[0x00, 0xFF, 0xAA]));
        assert!(!has_echo(&[0xFF, 0xAA]));
    }

    #[test]
    fn reply_parsing_percent() {
        let r = [0x12, 0x07, 0, 0, 55, 0, 0, 0, 0, 0];
        assert_eq!(parse_reply(&r, PERCENT), Some((55, false, String::new())));
        let r = [0x12, 0x07, 0, 0, 80, 0, 0, 0, 0, 1];
        let res = parse_reply(&r, PERCENT).unwrap();
        assert_eq!(res.0, 80);
        assert!(res.1);
        // standby: 0 and not charging -> no reading, not an empty battery
        let r = [0x12, 0x07, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(parse_reply(&r, PERCENT), None);
        // out of range
        let r = [0x12, 0x07, 0, 0, 101, 0, 0, 0, 0, 0];
        assert_eq!(parse_reply(&r, PERCENT), None);
        // too short
        assert_eq!(parse_reply(&[0x12, 0x07, 0], PERCENT), None);
    }

    #[test]
    fn reply_parsing_steps() {
        // older models: a level 0..4, multiplied by 25
        let r = [0x12, 0x07, 0, 0, 2, 0, 0, 0, 0, 0];
        let res = parse_reply(&r, STEPS).unwrap();
        assert_eq!(res.0, 50);
        assert_eq!(res.2, "约 50%");
        let r = [0x12, 0x07, 0, 0, 3, 0, 0, 0, 0, 1];
        let res = parse_reply(&r, STEPS).unwrap();
        assert_eq!(res.0, 75);
        assert!(res.1);
        assert_eq!(res.2, "约 75%，充电中");
        // a level above 4 is not a battery value
        let r = [0x12, 0x07, 0, 0, 5, 0, 0, 0, 0, 0];
        assert_eq!(parse_reply(&r, STEPS), None);
    }

    #[test]
    fn known_table() {
        // wired and wireless pids of one model share the name
        assert_eq!(
            KNOWN.iter().find(|(p, ..)| *p == 0x1A72).unwrap().1,
            KNOWN.iter().find(|(p, ..)| *p == 0x1A70).unwrap().1
        );
    }
}
