//! Pulsar / ATK / VXE / Hitscan wireless mice over HID.
//!
//! Port of `providers/pulsar.py`. Frames are 17 bytes, big endian, report id 0x08:
//!
//! ```text
//! [0] 0x08   header, also the report id
//! [1] 0x04   power details
//! [2..16]    arguments, zero for a power query
//! [16] 0x55 - sum(bytes 0..16) mod 256
//! ```
//!
//! A reply carries the level in byte 6, the power flag in byte 7 and millivolts
//! big endian in bytes 8..10. A silent poll is a normal state: an idle mouse stops
//! answering while its receiver stays in the USB tree, so the last reading is kept
//! and shown greyed.

use std::collections::{HashMap, HashSet};
use std::thread::sleep;
use std::time::Duration;

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};

const CMD_POWER: u8 = 0x04;
const PAYLOAD_HEADER: u8 = 0x08;
const PAYLOAD_LEN: usize = 17;
const CHECKSUM_BASE: u8 = 0x55;
const LEVEL_INDEX: usize = 6;
const POWER_INDEX: usize = 7;

const CONTROL_USAGE: (u16, u16) = (0xFF02, 0x0002);
const READ_ATTEMPTS: usize = 4;
const READ_TIMEOUT_MS: u32 = 250;
const FLUSH_TIMEOUT_MS: u32 = 30;
const FLUSH_MAX_READS: usize = 64;

/// A channel that never answered costs a full read timeout on every poll. Keep
/// probing it, but rarely; a channel that answered once is read every poll.
const SILENT_POLLS: u32 = 5;
const PROBE_EVERY: u32 = 5;

/// vendor id, product id, name
const PIDS: &[(u16, u16, &str)] = &[
    (0x3554, 0xF508, "Pulsar X2 V2 Mini"),
    (0x3554, 0xF507, "Pulsar X2 V2 Mini（有线）"),
    (0x3554, 0xF58F, "ATK VXE R1 SE+（有线）"),
    (0x3554, 0xF58A, "VXE R1 Pro Max"),
    (0x3554, 0xF58C, "VXE R1 Pro Max（有线）"),
    (0x373B, 0x1085, "ATK VXE R1 SE+"),
    (0x373B, 0x11FE, "8K 无线鼠标（Compx 接收器）"),
    (0x3770, 0x0200, "Hitscan Hyperlight"),
    (0x3770, 0x0100, "Hitscan Hyperlight（有线）"),
    (0x3710, 0x5406, "Pulsar X2 CrazyLight Mini"),
    (0x3710, 0x3414, "Pulsar X2 CrazyLight Mini（有线）"),
];

fn checksum(payload: &[u8]) -> u8 {
    CHECKSUM_BASE.wrapping_sub(payload.iter().fold(0u8, |a, b| a.wrapping_add(*b)))
}

fn request() -> [u8; PAYLOAD_LEN] {
    let mut frame = [0u8; PAYLOAD_LEN];
    frame[0] = PAYLOAD_HEADER;
    frame[1] = CMD_POWER;
    frame[PAYLOAD_LEN - 1] = checksum(&frame[..PAYLOAD_LEN - 1]);
    frame
}

/// (percent, on the cable) from a power reply, or None when this is not one.
fn parse_power(r: &[u8]) -> Option<(u8, bool)> {
    if r.len() < PAYLOAD_LEN {
        return None;
    }
    let frame = &r[..PAYLOAD_LEN];
    if frame[0] != PAYLOAD_HEADER || frame[1] != CMD_POWER {
        return None;
    }
    if frame[PAYLOAD_LEN - 1] != checksum(&frame[..PAYLOAD_LEN - 1]) {
        return None;
    }
    let level = frame[LEVEL_INDEX];
    if level > 100 {
        return None;
    }
    Some((level, frame[POWER_INDEX] != 0))
}

/// The collection to open: the one the ATK/VXE panel uses, and one whose output
/// report can actually carry the 17-byte frame.
fn pick(list: &[Collection]) -> Option<&Collection> {
    let usable = |c: &Collection| c.output_len == 0 || c.output_len as usize == PAYLOAD_LEN;
    if let Some(c) = list
        .iter()
        .find(|c| (c.usage_page, c.usage) == CONTROL_USAGE && usable(c))
    {
        return Some(c);
    }
    list.iter().find(|c| usable(c))
}

fn query(collection: &Collection) -> Option<(u8, bool)> {
    let dev = Hid::open(&collection.path, collection.input_len, collection.output_len)?;
    // A silent receiver often leaves stale frames queued; drop them, bounded.
    for _ in 0..FLUSH_MAX_READS {
        if dev.read(FLUSH_TIMEOUT_MS).is_none() {
            break;
        }
    }
    if !dev.write(&request()) {
        return None;
    }
    for _ in 0..READ_ATTEMPTS {
        match dev.read(READ_TIMEOUT_MS) {
            Some(reply) => {
                if let Some(power) = parse_power(&reply) {
                    return Some(power);
                }
                sleep(Duration::from_millis(20));
            }
            None => break,
        }
    }
    None
}

#[derive(Default)]
pub struct Pulsar {
    /// key -> (name, level, charging)
    last: HashMap<String, (String, u8, bool)>,
    never: HashMap<String, u32>,
    ever: HashSet<String>,
    round: u32,
}

impl Pulsar {
    pub fn poll(&mut self) -> Vec<Device> {
        self.round += 1;
        let mut out = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        for (vid, pid, name) in PIDS {
            let all = hid::enumerate(*vid);
            let mine: Vec<Collection> = all.into_iter().filter(|c| c.pid == *pid).collect();
            if mine.is_empty() {
                continue;
            }
            let key = format!("hid:{:04x}{:04x}", vid, pid);
            seen.insert(key.clone());

            let silent = self.never.get(&key).copied().unwrap_or(0);
            let backoff = !self.ever.contains(&key) && silent >= SILENT_POLLS && self.round % PROBE_EVERY != 0;
            let answer = if backoff {
                None
            } else {
                pick(&mine).and_then(query)
            };

            match answer {
                Some((level, charging)) => {
                    self.ever.insert(key.clone());
                    self.never.remove(&key);
                    self.last.insert(key.clone(), (name.to_string(), level, charging));
                    out.push(Device {
                        key,
                        name: name.to_string(),
                        level,
                        charging,
                        online: true,
                        kind: Kind::Mouse,
                        source: Source::Hid,
                        stale: false,
                        approx: String::new(),
                    });
                }
                None => {
                    if !backoff {
                        *self.never.entry(key.clone()).or_insert(0) += 1;
                    }
                    if let Some((n, level, charging)) = self.last.get(&key) {
                        out.push(Device {
                            key: key.clone(),
                            name: n.clone(),
                            level: *level,
                            charging: *charging,
                            online: true,
                            kind: Kind::Mouse,
                            source: Source::Hid,
                            stale: true,
                            approx: String::new(),
                        });
                    }
                }
            }
        }

        // A receiver that left the tree drops its device, and its counters.
        self.last.retain(|k, _| seen.contains(k));
        self.never.retain(|k, _| seen.contains(k));
        self.ever.retain(|k| seen.contains(k));
        out
    }
}

impl crate::provider::Provider for Pulsar {
    fn name(&self) -> &'static str {
        "pulsar"
    }

    fn poll(&mut self) -> Vec<Device> {
        Pulsar::poll(self)
    }
}
