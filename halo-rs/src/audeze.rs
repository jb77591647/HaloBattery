//! Audeze Maxwell headsets (0x3329): the USB wireless dongle and the USB
//! cable. Protocol from HeadsetControl (Sapd/HeadsetControl,
//! lib/devices/audeze_maxwell.hpp).
//!
//! A request is a 62-byte output report with id 0x06; the answer comes back as
//! the 62-byte input report 0x07. The payload is a rolling buffer holding the
//! dongle's most recent replies, so the battery marker `d6 0c 00 00 <level>`
//! sits in a different frame from poll to poll and the whole buffer is
//! scanned, newest frame first.
//!
//! One packet - the one asking for attribute 0x0CD6 - is enough when the
//! headset is awake (0.19 s against 1.48 s for the full 20-packet sequence);
//! the full sequence stays as the fallback for firmware that needs the
//! initialisation, and once the single packet came back empty only the full
//! sequence is sent until something answers again.
//!
//! There is no charging flag in the protocol. A Maxwell charges whenever it is
//! on USB-C, so the cable endpoint answering means "on power" - an inference,
//! on purpose.
//!
//! With no headset linked the dongle enumerates as "Audeze Maxwell Dongle"
//! instead of "Audeze Maxwell HID"; the read is skipped then - it would only
//! return the stale value the buffer still holds.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};

const VID: u16 = 0x3329;

/// pid -> display name. 0x4B19/0x4B1A are confirmed on hardware; the rest use
/// the same protocol and are listed so the icon gets the right name.
const KNOWN: &[(u16, &str)] = &[
    (0x4B19, "Audeze Maxwell"),
    (0x4B18, "Audeze Maxwell (Xbox)"),
    (0x4B1A, "Audeze Maxwell (USB cable)"),
    (0x4B1E, "Audeze Maxwell (Xbox, USB cable)"),
    (0x4B29, "Audeze Maxwell 2"),
    (0x4B28, "Audeze Maxwell 2 (Xbox)"),
];

/// The cable endpoints: read before the dongle; answering means charging.
const CABLE_PIDS: &[u16] = &[0x4B1A, 0x4B1E];

const MSG_SIZE: usize = 62;
const REPORT_ID_IN: u8 = 0x07;
const PACKET_DELAY: Duration = Duration::from_millis(60);
const EXTRA_READS: u32 = 2;

const VENDOR_PAGE: u16 = 0xFF13;
const VENDOR_USAGE: u16 = 0x0001;

/// With no headset linked the dongle identifies itself as this.
const NO_HEADSET_STRING: &str = "audeze maxwell dongle";

/// Right after power-on the headset reports 0 for a moment: a 0 within this
/// window of the headset appearing is "not measured yet".
const ZERO_GRACE: Duration = Duration::from_secs(90);
const WAKING_TEXT: &str = "已连接，电量尚未上报";
const STUCK_TEXT: &str = "耳机无应答——拔插接收器后重试";

/// A request padded to the 62 bytes the report descriptor declares.
fn packet(values: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8; MSG_SIZE];
    data[..values.len()].copy_from_slice(values);
    data
}

/// The percentage after the first `d6 0c 00 00` battery marker, or None. A
/// marker whose byte is outside 0..100 cannot be a real one - the frame also
/// carries leftovers of earlier replies - so the search continues after it.
fn find_level(data: &[u8]) -> Option<u8> {
    let marker = [0xD6, 0x0C, 0x00, 0x00];
    let mut start = 0;
    while let Some(at) = data[start..]
        .windows(4)
        .position(|w| w == marker)
        .map(|p| start + p)
    {
        if at + 4 < data.len() {
            let level = data[at + 4];
            if level <= 100 {
                return Some(level);
            }
        }
        start = at + 1;
        if start >= data.len() {
            break;
        }
    }
    None
}

/// The marker from the newest frame that carries one: the reply is a rolling
/// buffer with leftovers of earlier polls still in it.
fn newest_level(frames: &[Vec<u8>]) -> Option<u8> {
    frames.iter().rev().find_map(|f| find_level(f))
}

/// True when every reply is an empty echo of the request header - a stuck
/// dongle that never passes the requests to the headset.
fn echo_only(frames: &[Vec<u8>]) -> bool {
    frames.len() >= 5
        && frames
            .iter()
            .all(|f| f.len() > 3 && f[0] == REPORT_ID_IN && f[3..].iter().all(|&b| b == 0))
}

/// The 14-packet initialisation sequence (HeadsetControl's, byte for byte).
const INIT: [&[u8]; 14] = [
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x20],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x25],
    &[0x06, 0x07, 0x80, 0x05, 0x5A, 0x03, 0x00, 0x07, 0x1C],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x28],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x83, 0x2C, 0x01],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x83, 0x2C, 0x07],
    &[0x06, 0x07, 0x00, 0x05, 0x5A, 0x03, 0x00, 0x07, 0x1C],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x2D],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x2C],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x83, 0x2C, 0x0B],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x24],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x2F],
    &[0x06, 0x07, 0x80, 0x05, 0x5A, 0x03, 0x00, 0xD6, 0x0C], // battery value
];

/// The 6-packet status sequence.
const STATUS: [&[u8]; 6] = [
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x22],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x83, 0x2C, 0x0B],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x24],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x01, 0x09, 0x2C],
    &[0x06, 0x08, 0x80, 0x05, 0x5A, 0x04, 0x00, 0x83, 0x2C, 0x07],
];

const REQUESTS: usize = INIT.len() + STATUS.len();

pub struct Audeze {
    diag: Vec<String>,
    /// (pid, serial) -> the single battery packet came back without a marker
    /// last time, so send only the full sequence until something answers.
    short_useless: HashMap<(u16, String), bool>,
    /// (pid, serial) -> polls in a row whose replies were all empty echoes.
    echo_polls: HashMap<(u16, String), u32>,
    /// serial -> when the headset started answering (zero grace window).
    up_since: HashMap<String, Instant>,
    last_echo_only: bool,
}

impl Default for Audeze {
    fn default() -> Self {
        Audeze {
            diag: Vec::new(),
            short_useless: HashMap::new(),
            echo_polls: HashMap::new(),
            up_since: HashMap::new(),
            last_echo_only: false,
        }
    }
}

impl Audeze {
    /// Send the packets and collect the frames -> (frames, device answered).
    fn sequence(&mut self, hid: &Hid, requests: &[&[u8]]) -> (Vec<Vec<u8>>, bool) {
        let mut frames: Vec<Vec<u8>> = Vec::new();
        let mut unanswered = 0;
        for req in requests {
            if !hid.write(&packet(req)) {
                self.diag
                    .push(format!("    写 {:#04x}:{:#04x} 被拒", req[7], req[8]));
                break;
            }
            std::thread::sleep(PACKET_DELAY);
            if let Some(frame) = hid.read(60) {
                if !frame.is_empty() {
                    frames.push(frame);
                }
            } else if frames.is_empty() {
                // A collection that rejects the first few packets is not going
                // to answer the next twenty either.
                unanswered += 1;
                if unanswered >= 3 {
                    self.diag.push("    该集合不应答".into());
                    return (frames, false);
                }
            }
        }
        for _ in 0..EXTRA_READS {
            std::thread::sleep(PACKET_DELAY);
            if let Some(frame) = hid.read(60) {
                if !frame.is_empty() {
                    frames.push(frame);
                }
            }
        }
        (frames, true)
    }

    /// -> (level%, charging). charging is always false: the Maxwell does not
    /// report a charging flag in the status the dongle exposes.
    fn read_battery(&mut self, c: &Collection, state_key: (u16, &str)) -> Option<u8> {
        self.last_echo_only = false;
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        let key = (state_key.0, state_key.1.to_string());
        // One packet is enough when the headset is awake; the full sequence is
        // the fallback, and once the single packet proved useless it is
        // skipped until something answers again.
        let short = !self.short_useless.get(&key).copied().unwrap_or(false);
        let mut level = None;
        let mut answered = true;
        let mut frames: Vec<Vec<u8>> = Vec::new();
        if short {
            let (f, a) = self.sequence(&hid, &INIT[INIT.len() - 1..]);
            answered = a;
            frames = f;
            level = newest_level(&frames);
        }
        if level.is_none() && answered {
            self.diag.push(format!(
                "{}发送完整 {} 包序列",
                if short { "单包查询没有标记，" } else { "跳过单包查询，" },
                REQUESTS
            ));
            let (mut more, _) = self.sequence(&hid, &INIT);
            let (status_frames, _) = self.sequence(&hid, &STATUS);
            more.extend(status_frames);
            level = newest_level(&more);
            frames.extend(more);
        }
        if let Some(level) = level {
            self.short_useless.insert(key, false); // it is alive again
            return Some(level);
        }
        if short {
            self.short_useless.insert(key, true); // awake but empty
        }
        self.diag
            .push(format!("    {} 帧里没有电量标记", frames.len()));
        self.last_echo_only = echo_only(&frames);
        if self.last_echo_only {
            self.diag.push(
                "    所有回复都是请求头的空回显：接收器没有把请求转给耳机，拔插接收器可解".into(),
            );
        }
        None
    }
}

impl crate::provider::Provider for Audeze {
    fn name(&self) -> &'static str {
        "audeze"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate_with_product(VID);

        // One icon per headset: group the collections of one endpoint
        // together. Only the product ids in KNOWN are talked to - writing a
        // 20-packet sequence of unknown effect to a stranger is not something
        // a battery reader should do.
        let mut groups: Vec<((u16, String), Vec<&Collection>)> = Vec::new();
        for c in &infos {
            if !KNOWN.iter().any(|(k, _)| *k == c.pid) {
                let line = format!(
                    "[Audeze] pid={:04x} '{}' 不是已知 Maxwell，不写入序列",
                    c.pid, c.product
                );
                if !self.diag.contains(&line) {
                    self.diag.push(line);
                }
                continue;
            }
            let key = (c.pid, c.serial.clone());
            if let Some(entry) = groups.iter_mut().find(|(k, _)| *k == key) {
                entry.1.push(c);
            } else {
                groups.push((key, vec![c]));
            }
        }
        // The cable is the direct connection and is read first; the dongle is
        // only read when there is no cable.
        groups.sort_by_key(|((pid, serial), _)| {
            (!CABLE_PIDS.contains(pid), *pid, serial.clone())
        });

        let mut out: Vec<Device> = Vec::new();
        let mut stuck: Option<Device> = None;
        for ((pid, serial), ifaces) in &groups {
            // A switched-off headset: the dongle keeps answering, but with the
            // stale value its buffer still holds. It says so, though - the
            // product string changes - and the read is skipped.
            let off = !CABLE_PIDS.contains(pid)
                && ifaces
                    .iter()
                    .any(|c| c.product.trim().to_lowercase() == NO_HEADSET_STRING);
            // The vendor collection is the only one that speaks this protocol;
            // the consumer-control and telephony collections on the same
            // interface cost ~2.6 s per poll answering nothing.
            let mut cands: Vec<&&Collection> = ifaces
                .iter()
                .filter(|c| c.usage_page == VENDOR_PAGE && c.usage == VENDOR_USAGE)
                .collect();
            if cands.is_empty() {
                cands = ifaces
                    .iter()
                    .filter(|c| c.usage_page == VENDOR_PAGE)
                    .collect();
            }
            if cands.is_empty() {
                cands = ifaces.iter().filter(|c| c.usage_page >= 0xFF00).collect();
            }
            if cands.is_empty() {
                self.diag
                    .push("    设备上没有厂商集合（不写标准集合）".into());
                continue;
            }
            let mut level = None;
            let mut echoed = false;
            if off {
                self.diag
                    .push("    接收器报告没有耳机连接（已关机），跳过读取".into());
            } else {
                for c in &cands {
                    self.diag.push(format!(
                        "  iface={} {:04x}:{:04x}",
                        c.interface, c.usage_page, c.usage
                    ));
                    level = self.read_battery(c, (*pid, serial));
                    if level.is_some() {
                        break;
                    }
                    echoed = echoed || self.last_echo_only;
                }
            }
            // A stuck dongle looks like a switched-off headset; after two
            // polls in a row of pure echoes it gets a greyed icon that says
            // so, under the headset's own key.
            let n = self.echo_polls.entry((*pid, serial.clone())).or_insert(0);
            if level.is_none() && echoed {
                *n += 1;
            } else {
                *n = 0;
            }
            if *n >= 2 && stuck.is_none() {
                self.diag
                    .push(format!("    连续 {n} 轮卡死：显示「{STUCK_TEXT}」"));
                stuck = Some(Device {
                    key: format!("audeze:{serial}"),
                    name: "Audeze Maxwell".into(),
                    level: 0,
                    charging: false,
                    online: false,
                    kind: Kind::Headset,
                    source: Source::Hid,
                    stale: true,
                    approx: STUCK_TEXT.into(),
                });
            }
            let Some(level) = level else {
                // A switched-off headset is a routine state, not a fault.
                continue;
            };
            let since = self.up_since.entry(serial.clone()).or_insert_with(Instant::now);
            if level == 0 && since.elapsed() < ZERO_GRACE {
                self.diag
                    .push("    开机后短暂 0%：尚未测得，几秒后复查".into());
                out.push(Device {
                    key: format!("audeze:{serial}"),
                    name: "Audeze Maxwell".into(),
                    level: 0,
                    charging: false,
                    online: true,
                    kind: Kind::Headset,
                    source: Source::Hid,
                    stale: false,
                    approx: WAKING_TEXT.into(),
                });
                break;
            }
            // Whichever endpoint answered, this headset is alive again - and
            // the cable endpoint is the charging source (it charges whenever
            // it is on USB-C).
            out.push(Device {
                key: format!("audeze:{serial}"),
                name: "Audeze Maxwell".into(),
                level,
                charging: CABLE_PIDS.contains(pid),
                online: true,
                kind: Kind::Headset,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            });
            break;
        }
        if out.is_empty() {
            if let Some(s) = stuck {
                out.push(s);
            }
        }
        // A dongle that was unplugged starts a new grace period when it
        // comes back.
        let present: Vec<String> = groups.iter().map(|((_, s), _)| s.clone()).collect();
        self.up_since.retain(|s, _| present.contains(s));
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
    fn marker_scan() {
        let mut f = vec![0x07u8; 40];
        f[20] = 0xD6;
        f[21] = 0x0C;
        f[22] = 0x00;
        f[23] = 0x00;
        f[24] = 76;
        assert_eq!(find_level(&f), Some(76));
        // An out-of-range byte after the marker is skipped, the search goes on.
        let mut g = vec![0u8; 32];
        g[4] = 0xD6;
        g[5] = 0x0C;
        g[6] = 0x00;
        g[7] = 0x00;
        g[8] = 200;
        g[16] = 0xD6;
        g[17] = 0x0C;
        g[18] = 0x00;
        g[19] = 0x00;
        g[20] = 85;
        assert_eq!(find_level(&g), Some(85));
        assert_eq!(find_level(&[0u8; 30]), None);
    }

    #[test]
    fn newest_frame_wins() {
        let mut stale = vec![0u8; 20];
        stale[0] = 0xD6;
        stale[1] = 0x0C;
        stale[2] = 0x00;
        stale[3] = 0x00;
        stale[4] = 86; // an old value still in the rolling buffer
        let mut fresh = vec![0u8; 20];
        fresh[10] = 0xD6;
        fresh[11] = 0x0C;
        fresh[12] = 0x00;
        fresh[13] = 0x00;
        fresh[14] = 85;
        assert_eq!(newest_level(&[stale, fresh]), Some(85));
        assert_eq!(newest_level(&[vec![0u8; 8]]), None);
    }

    #[test]
    fn echo_detection() {
        // A stuck dongle: every reply is the request header echoed back.
        let echoes: Vec<Vec<u8>> = (0..5)
            .map(|_| vec![REPORT_ID_IN, 0x00, 0x80, 0x00, 0x00, 0x00])
            .collect();
        assert!(echo_only(&echoes));
        // A real reply carries payload after byte 3.
        let mut real: Vec<Vec<u8>> = echoes.clone();
        real[2][4] = 0x5A;
        assert!(!echo_only(&real));
        assert!(!echo_only(&echoes[..4]));
        assert!(!echo_only(&real[..4])); // one real reply breaks the all-echo rule
    }

    #[test]
    fn request_padding() {
        let p = packet(&[0x06, 0x07, 0x80, 0x05, 0x5A, 0x03, 0x00, 0xD6, 0x0C]);
        assert_eq!(p.len(), MSG_SIZE);
        assert_eq!(&p[..9], &[0x06, 0x07, 0x80, 0x05, 0x5A, 0x03, 0x00, 0xD6, 0x0C]);
        assert!(p[9..].iter().all(|&b| b == 0));
    }
}
