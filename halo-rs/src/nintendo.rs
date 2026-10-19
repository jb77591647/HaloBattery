//! Nintendo Switch controllers over Bluetooth: Pro Controller and Joy-Con.
//! Port of providers/nintendo.py. Sources: SDL's HIDAPI Switch driver and
//! dekuNukem's Nintendo_Switch_Reverse_Engineering notes.
//!
//! Input reports 0x21 (the reply to a subcommand), 0x30 and 0x31 (full
//! reports) start with the same header:
//!
//!     [0] report id   [1] timer   [2] battery and connection
//!
//! The high nibble of byte 2 is the battery: bits 7..5 = level 0..8 in steps
//! of 2 (8 full, 6 medium, 4 low, 2 critical, 0 empty), bit 4 = charging.
//! SDL shows level / 8 as the percentage; this port does the same. Report
//! 0x3F (the "simple" mode the controller starts in over Bluetooth) has no
//! battery.
//!
//! What is sent. Over Bluetooth the controller is in the simple mode until an
//! app changes it, and this port does not change the mode. It first listens:
//! when Steam or another app has put the controller in the full mode, the 0x30
//! reports carry the battery and nothing is written. Otherwise it sends one
//! subcommand that only reads information: 0x02 "request device info". The
//! controller answers with report 0x21, whose header carries the battery. The
//! output report is 0x01 (rumble and subcommand), 49 bytes, with the neutral
//! rumble data SDL uses (00 01 40 40), so the controller does not vibrate.
//!
//! USB is not read: on the cable the controller charges, and the USB protocol
//! needs a handshake (0x80 0x02) that changes the controller's USB state.

use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Hid};
use crate::provider::Provider;

const VID: u16 = 0x057E;

/// pid -> name. The product string over Bluetooth is only "Wireless Gamepad".
const KNOWN: &[(u16, &str)] = &[
    (0x2006, "Nintendo Joy-Con (L)"),
    (0x2007, "Nintendo Joy-Con (R)"),
    (0x2009, "Nintendo Switch Pro Controller"),
];

const REPORT_SUBCOMMAND_REPLY: u8 = 0x21;
const OUTPUT_RUMBLE_AND_SUBCOMMAND: u8 = 0x01;
const SUBCOMMAND_DEVICE_INFO: u8 = 0x02;
const BLUETOOTH_PACKET_LENGTH: usize = 49;

/// Time to wait for a full report before anything is written.
const LISTEN: Duration = Duration::from_millis(100);
/// Time to wait for the reply to the subcommand.
const TIMEOUT: Duration = Duration::from_millis(600);
/// Send the subcommand one more time after this.
const RESEND: Duration = Duration::from_millis(300);
/// A controller that stops answering keeps its last value (greyed) this long.
const ASLEEP_KEEP: Duration = Duration::from_secs(300);

/// Bluetooth HID paths carry this service GUID and the "VID&" spelling; USB
/// paths use "VID_" (the same test as the PlayStation provider).
const BT_HID_GUID: &str = "{00001124-0000-1000-8000-00805f9b34fb}";

fn is_bluetooth(path: &str) -> bool {
    let s = path.to_ascii_lowercase();
    s.contains("vid&") || s.contains(BT_HID_GUID)
}

/// Byte 2 of a 0x21 / 0x30 / 0x31 report -> (level %, charging, note text).
/// None when the level is above 8, which the protocol does not define.
pub fn parse_battery(byte: u8) -> Option<(u8, bool, &'static str)> {
    let level = (byte & 0xE0) >> 4; // 0, 2, 4 ... 14
    if level > 8 {
        return None;
    }
    let charging = byte & 0x10 != 0;
    let pct = (level as u16 * 100 / 8) as u8; // level 8 -> 800/8 = 100
    let name = match level {
        8 => "满电",
        6 => "中等",
        4 => "较低",
        2 => "极低",
        _ => "空",
    };
    Some((pct, charging, name))
}

/// Output report 0x01: [id, counter, rumble left (4), rumble right (4),
/// subcommand], padded with zeros to the Bluetooth packet length.
pub fn subcommand_packet(counter: u8, subcommand: u8) -> Vec<u8> {
    let mut pkt = vec![OUTPUT_RUMBLE_AND_SUBCOMMAND, counter & 0x0F];
    pkt.extend_from_slice(&[0x00, 0x01, 0x40, 0x40]); // neutral rumble left
    pkt.extend_from_slice(&[0x00, 0x01, 0x40, 0x40]); // neutral rumble right
    pkt.push(subcommand);
    pkt.resize(BLUETOOTH_PACKET_LENGTH, 0);
    pkt
}

fn hex(b: &[u8], n: usize) -> String {
    b.iter()
        .take(n)
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default)]
pub struct Nintendo {
    diag: Vec<String>,
    counter: u8,
    /// key -> ((level, charging, note), when it was last read).
    last: HashMap<String, ((u8, bool, &'static str), Instant)>,
    /// Keys that have already had their "went quiet" line logged.
    failing: Vec<String>,
}

impl Nintendo {
    /// Listen first, then send the device-info subcommand (resend once). The
    /// battery rides in byte 2 of every 0x21 / 0x30 / 0x31 report.
    fn read(&mut self, d: &crate::hid::Collection) -> Option<(u8, bool, &'static str)> {
        let hid = Hid::open(&d.path, d.input_len, BLUETOOTH_PACKET_LENGTH as u16)?;
        let start = Instant::now();
        // when the subcommand went out, and whether it was the resend
        let mut sent: Option<(Instant, bool)> = None;
        loop {
            let now = Instant::now();
            match sent {
                None if now.duration_since(start) >= LISTEN => {
                    if !self.send(&hid) {
                        return None;
                    }
                    sent = Some((now, false));
                }
                Some((t, false)) if now.duration_since(t) >= RESEND => {
                    let _ = self.send(&hid);
                    sent = Some((now, true));
                }
                Some((t, _)) if now.duration_since(t) >= TIMEOUT => {
                    self.diag.push("    未收到带电量的报告".into());
                    return None;
                }
                _ => {}
            }
            let Some(data) = hid.read(5) else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            if data.len() < 3 {
                continue;
            }
            if data[0] != REPORT_SUBCOMMAND_REPLY && data[0] != 0x30 && data[0] != 0x31 {
                continue; // 0x3F (simple mode) and other reports: no battery
            }
            self.diag.push(format!(
                "    报告 {:#04x}{}: {}",
                data[0],
                if sent.is_some() { "" } else { "（未写入）" },
                hex(&data, 16)
            ));
            if let Some(res) = parse_battery(data[2]) {
                return Some(res);
            }
            self.diag
                .push(format!("    电量字节 {:#04x}：协议未定义的档位，忽略", data[2]));
            return None;
        }
    }

    fn send(&mut self, hid: &Hid) -> bool {
        let pkt = subcommand_packet(self.counter, SUBCOMMAND_DEVICE_INFO);
        self.counter = (self.counter + 1) & 0x0F;
        if !hid.write(&pkt) {
            self.diag.push("    write 失败".into());
            return false;
        }
        self.diag
            .push(format!("    已发送子命令 {SUBCOMMAND_DEVICE_INFO:#04x}（请求设备信息）"));
        true
    }
}

impl Provider for Nintendo {
    fn name(&self) -> &'static str {
        "nintendo"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);
        let mut out = Vec::new();
        let now = Instant::now();
        for d in &infos {
            let Some((_, name)) = KNOWN.iter().find(|(p, _)| *p == d.pid) else {
                continue;
            };
            if !is_bluetooth(&d.path) {
                self.diag
                    .push(format!("[Nintendo] {name} pid={:04x}: USB 不读取（线缆上即充电）", d.pid));
                continue;
            }
            let key = format!("switch:{:04x}:{}", d.pid, d.serial);
            self.diag.push(format!(
                "[Nintendo] {name} pid={:04x} 蓝牙 usage={:04x}:{:04x}",
                d.pid, d.usage_page, d.usage
            ));
            match self.read(d) {
                Some(res) => {
                    if let Some(pos) = self.failing.iter().position(|k| k == &key) {
                        self.failing.remove(pos);
                    }
                    self.last.insert(key.clone(), (res, now));
                    out.push(Device {
                        key,
                        name: name.to_string(),
                        level: res.0,
                        charging: res.1,
                        online: true,
                        kind: Kind::Gamepad,
                        source: Source::Hid,
                        stale: false,
                        approx: format!("约 {}%（{}）", res.0, res.2),
                    });
                }
                None => {
                    if !self.failing.iter().any(|k| k == &key) {
                        self.failing.push(key.clone());
                        // one line per quiet spell, not one per poll
                    }
                    if let Some(((level, _charging, note), at)) = self.last.get(&key) {
                        if now.duration_since(*at) < ASLEEP_KEEP {
                            out.push(Device {
                                key,
                                name: name.to_string(),
                                level: *level,
                                charging: false,
                                online: false,
                                kind: Kind::Gamepad,
                                source: Source::Hid,
                                stale: true,
                                approx: format!("约 {}%（{}），上次读数", level, note),
                            });
                        }
                    }
                }
            }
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
    fn battery_nibble() {
        // bits 7..5 = level 0..8 in steps of 2, bit 4 = charging
        assert_eq!(parse_battery(0x80), Some((100, false, "满电"))); // 8
        assert_eq!(parse_battery(0x60), Some((75, false, "中等"))); // 6
        assert_eq!(parse_battery(0x40), Some((50, false, "较低"))); // 4
        assert_eq!(parse_battery(0x20), Some((25, false, "极低"))); // 2
        assert_eq!(parse_battery(0x90), Some((100, true, "满电"))); // charging
        assert_eq!(parse_battery(0x00), Some((0, false, "空")));
        assert_eq!(parse_battery(0xE0), None); // level 14: undefined
    }

    #[test]
    fn packet_layout() {
        let pkt = subcommand_packet(3, 0x02);
        assert_eq!(pkt.len(), BLUETOOTH_PACKET_LENGTH);
        assert_eq!(pkt[0], 0x01);
        assert_eq!(pkt[1], 0x03);
        // neutral rumble, no vibration
        assert_eq!(&pkt[2..10], &[0x00, 0x01, 0x40, 0x40, 0x00, 0x01, 0x40, 0x40]);
        assert_eq!(pkt[10], 0x02);
        assert!(pkt[11..].iter().all(|&b| b == 0));
    }

    #[test]
    fn transport_detection() {
        assert!(is_bluetooth(
            r"\\?\hid#vid&057e&pid_2009#{00001124-0000-1000-8000-00805f9b34fb}"
        ));
        assert!(!is_bluetooth(r"\\?\hid#vid_057e&pid_2009&mi_00#..."));
    }
}
