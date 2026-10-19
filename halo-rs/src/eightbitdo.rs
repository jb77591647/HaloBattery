//! 8BitDo controllers in their own (D-input) mode: Pro 2, Pro 3, SN30 Pro,
//! SF30 Pro. Port of providers/eightbitdo.py.
//!
//! In XInput mode these controllers show up as an Xbox controller (not read
//! here yet). In D-input mode (vendor 2DC8) they are plain HID gamepads, and
//! the battery level is only in the controller's "enhanced" input report, the
//! one SDL (and so Steam) switches on:
//!
//!   * SDL reads feature report 0x06 once; after that the controller streams
//!     its enhanced report: id 0x01 over Bluetooth, id 0x04 over USB.
//!   * byte 14 of that report: bits 0-6 = level in %, bit 7 = charging.
//!
//! The Pro 3 (2DC8:6009) differs: its descriptor declares a single input
//! report, id 0x04, on both transports, always carrying the level in byte 14.
//!
//! Switching is NOT harmless (issue #101): after Steam had switched a Pro 2,
//! DirectInput games saw no input until the controller was turned off; the
//! same happens with PlayStation controllers (#96). So this provider never
//! sends the feature report. It only listens: when Steam or a game has
//! already switched the controller, the level is read from the enhanced
//! report; otherwise the row shows the controller without a level.
//!
//! Telling the reports apart: the ordinary report may carry the same id, and
//! Windows pads every report to the longest input report of the collection.
//! So a report only counts when byte 14 holds a real level (1..100 %) - a
//! zero there is the padding of the ordinary report, not an empty battery:
//! taking it as 0 % would raise a false low-battery alert.

use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const VID: u16 = 0x2DC8;

/// pid -> name. The ids SDL's 8BitDo driver handles, minus the Ultimate 2
/// Wireless / Ultimate 3, whose reports differ. Only the Pro 2 over
/// Bluetooth (6006) has a user report so far (#101).
const KNOWN: &[(u16, &str)] = &[
    (0x6000, "8BitDo SF30 Pro"),
    (0x6100, "8BitDo SF30 Pro"),
    (0x6001, "8BitDo SN30 Pro"),
    (0x6101, "8BitDo SN30 Pro"),
    (0x6003, "8BitDo Pro 2"),
    (0x6006, "8BitDo Pro 2"),
    (0x6009, "8BitDo Pro 3"),
];

/// The enhanced report id: Bluetooth -> 0x01, USB -> 0x04 (SDL_hidapi_8bitdo.c).
/// The Pro 3 uses 0x04 on every transport.
fn enhanced_report(pid: u16, bluetooth: bool) -> u8 {
    if pid == 0x6009 {
        0x04
    } else if bluetooth {
        0x01
    } else {
        0x04
    }
}

const BATTERY_BYTE: usize = 14;

/// Bluetooth HID paths carry this service GUID and the "VID&" spelling; USB
/// paths say "VID_".
const BT_HID_GUID: &str = "{00001124-0000-1000-8000-00805f9b34fb}";

/// The enhanced report streams at about 85 Hz (it carries the motion
/// sensors), so a switched controller answers well within this window. The
/// ordinary report is sent only when a button or stick moves, so an idle
/// controller in ordinary mode sends nothing: the window ending empty is the
/// normal "not switched" case.
const WINDOW: Duration = Duration::from_millis(400);
const BUDGET: Duration = Duration::from_millis(1000);
/// A switched controller's very first enhanced report carries the level, so
/// a run of reports without one means ordinary mode: stop early.
const MAX_REPORTS: u32 = 16;

const NOT_SWITCHED: &str = "仅当 Steam 或游戏占用手柄时显示电量";

/// Enhanced report byte 14 -> (level %, charging), or None when it holds no
/// level.
pub fn parse_battery(byte: u8) -> Option<(u8, bool)> {
    let level = byte & 0x7F;
    let charging = byte & 0x80 != 0;
    if level == 0 || level > 100 {
        return None;
    }
    Some((level, charging))
}

fn is_bluetooth(path: &str) -> bool {
    let s = path.to_ascii_lowercase();
    s.contains("vid&") || s.contains(BT_HID_GUID)
}

fn gamepad_first(d: &Collection) -> i32 {
    if d.usage_page == 0x01 && (d.usage == 0x04 || d.usage == 0x05) {
        0
    } else {
        1
    }
}

fn hex(b: &[u8], n: usize) -> String {
    b.iter()
        .take(n)
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default)]
pub struct EightBitDo {
    diag: Vec<String>,
}

impl EightBitDo {
    /// Listen only. -> (level, charging) from an enhanced report, or None.
    fn read(&mut self, d: &Collection, rid: u8, window: Duration) -> Option<(u8, bool)> {
        let hid = Hid::open(&d.path, d.input_len, d.output_len)?;
        let deadline = Instant::now() + window;
        let mut seen: HashMap<u8, Vec<u8>> = HashMap::new();
        let mut count = 0u32;
        while Instant::now() < deadline && count < MAX_REPORTS {
            let Some(data) = hid.read(10) else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            count += 1;
            if let Some(first) = data.first().copied() {
                seen.entry(first).or_insert_with(|| data.clone());
                if data[0] != rid || data.len() <= BATTERY_BYTE {
                    continue;
                }
                if let Some(res) = parse_battery(data[BATTERY_BYTE]) {
                    self.diag.push(format!(
                        "    report {:#04x} len={}: {}",
                        data[0],
                        data.len(),
                        hex(&data, 32)
                    ));
                    return Some(res);
                }
            }
        }
        if seen.is_empty() {
            self.diag.push(format!(
                "    {WINDOW:.1?} 内未收到任何报告：普通模式（未被 Steam 或游戏切换），见 #101"
            ));
        }
        for (r, data) in &seen {
            self.diag.push(format!(
                "    report {r:#04x} len={}，byte {BATTERY_BYTE} 无电量: {}",
                data.len(),
                hex(data, 32)
            ));
        }
        None
    }
}

impl Provider for EightBitDo {
    fn name(&self) -> &'static str {
        "8bitdo"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);

        // group by (pid, serial, transport): one physical controller
        let mut groups: Vec<((u16, String, bool), Vec<Collection>)> = Vec::new();
        for d in infos {
            if !KNOWN.iter().any(|(p, _)| *p == d.pid) {
                continue;
            }
            let bt = is_bluetooth(&d.path);
            match groups
                .iter_mut()
                .find(|((p, s, b), _)| *p == d.pid && *s == d.serial && *b == bt)
            {
                Some((_, v)) => v.push(d),
                None => groups.push(((d.pid, d.serial.clone(), bt), vec![d])),
            }
        }

        let mut out = Vec::new();
        for ((pid, serial, bluetooth), mut ifaces) in groups {
            let Some((_, name)) = KNOWN.iter().find(|(p, _)| *p == pid) else {
                continue;
            };
            self.diag.push(format!(
                "[8BitDo] {name} pid={pid:04x} {} 接口数={}（只监听，绝不切模式）",
                if bluetooth { "蓝牙" } else { "USB" },
                ifaces.len()
            ));
            ifaces.sort_by_key(|d| gamepad_first(d));
            let budget = Instant::now() + BUDGET;
            let mut res = None;
            for d in &ifaces {
                let left = budget.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    self.diag.push("  这台手柄的监听时间用完".into());
                    break;
                }
                self.diag.push(format!(
                    "  iface={} usage={:04x}:{:04x}",
                    d.interface, d.usage_page, d.usage
                ));
                res = self.read(d, enhanced_report(pid, bluetooth), left.min(WINDOW));
                if res.is_some() {
                    break;
                }
            }
            let key = format!("8bitdo:{pid:04x}:{serial}");
            match res {
                None => out.push(Device {
                    key,
                    name: name.to_string(),
                    level: 0,
                    charging: false,
                    online: true,
                    kind: Kind::Gamepad,
                    source: Source::Hid,
                    stale: false,
                    approx: NOT_SWITCHED.into(),
                }),
                Some((level, charging)) => {
                    self.diag
                        .push(format!("  -> {level}%{}", if charging { "（充电中）" } else { "" }));
                    out.push(Device {
                        key,
                        name: name.to_string(),
                        level,
                        charging,
                        online: true,
                        kind: Kind::Gamepad,
                        source: Source::Hid,
                        stale: false,
                        approx: String::new(),
                    });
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
    fn battery_byte() {
        // bits 0-6 level, bit 7 charging
        assert_eq!(parse_battery(20), Some((20, false)));
        assert_eq!(parse_battery(20 | 0x80), Some((20, true)));
        assert_eq!(parse_battery(100), Some((100, false)));
        // 0 is the padding of the ordinary report, not an empty battery
        assert_eq!(parse_battery(0), None);
        assert_eq!(parse_battery(0x80), None);
        // bit 6 max is 127 -> 127 > 100 refused
        assert_eq!(parse_battery(127), None);
    }

    #[test]
    fn report_ids() {
        // Bluetooth 0x01, USB 0x04; the Pro 3 is 0x04 everywhere
        assert_eq!(enhanced_report(0x6003, true), 0x01);
        assert_eq!(enhanced_report(0x6003, false), 0x04);
        assert_eq!(enhanced_report(0x6009, true), 0x04);
        assert_eq!(enhanced_report(0x6009, false), 0x04);
    }

    #[test]
    fn transport_detection() {
        assert!(is_bluetooth(
            r"\\?\hid#vid&2dc8&pid_6006#{00001124-0000-1000-8000-00805f9b34fb}"
        ));
        assert!(!is_bluetooth(r"\\?\hid#vid_2dc8&pid_6006&mi_00#..."));
    }

    #[test]
    fn known_table() {
        // wired and wireless ids of one model share the name
        assert_eq!(
            KNOWN.iter().find(|(p, _)| *p == 0x6003).unwrap().1,
            KNOWN.iter().find(|(p, _)| *p == 0x6006).unwrap().1
        );
    }
}
