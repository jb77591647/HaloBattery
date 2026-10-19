//! PlayStation controllers: DualShock 4 (PS4) and DualSense / Edge (PS5).
//! Port of providers/playstation.py.
//!
//! These controllers connect straight to the PC over USB or Bluetooth, so
//! Windows' XInput battery APIs never see them. The battery rides in the
//! controller's own input report:
//!
//!   * USB: the controller streams its full report immediately.
//!       DualShock 4  report 0x01: battery in byte 30
//!                    (low nibble 0..10, bit 4 = cable connected)
//!       DualSense    report 0x01: status  in byte 53
//!                    (low nibble 0..10, high nibble = charging state)
//!   * Bluetooth: the controller streams a minimal report (id 0x01, no
//!     battery) until a host reads a feature report (DS4 0x02, DualSense
//!     0x05); after that it streams the full report, shifted a couple of
//!     header bytes:
//!       DualShock 4  report 0x11: battery in byte 32
//!       DualSense    report 0x31: status  in byte 54
//!
//! Over Bluetooth the switch is NOT harmless (#96): the full-report mode
//! stays on until the controller is turned off and DirectInput games stop
//! seeing its input. This port never sends the trigger over Bluetooth (the
//! Python version has a Preferences switch; no settings UI exists here yet).
//! It only listens: when Steam or a game has already switched the controller,
//! the battery is read from the full report; otherwise the row shows the
//! controller without a level.

use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const VID: u16 = 0x054C;

/// pid -> (display name, is_dualsense).
const KNOWN: &[(u16, &str, bool)] = &[
    (0x05C4, "Sony DualShock 4", false),     // 2013 model
    (0x05C5, "Sony DualShock 4", false),
    (0x09CC, "Sony DualShock 4", false),     // 2016 model
    (0x0BA0, "Sony DualShock 4", false),     // USB wireless adapter
    (0x0CE6, "Sony DualSense", true),
    (0x0DF2, "Sony DualSense Edge", true),
];

/// The DS4 USB wireless adapter: it streams report 01 whether or not a
/// controller is paired with it, and fills the battery field with zeros then.
const ADAPTER_PID: u16 = 0x0BA0;

/// (input report id, battery/status byte offset) per family and transport.
/// Over Bluetooth the full reports carry two extra header bytes.
fn report_layout(is_dualsense: bool, bluetooth: bool) -> (u8, usize) {
    match (is_dualsense, bluetooth) {
        (false, false) => (0x01, 30), // DS4 on the cable
        (false, true) => (0x11, 32),  // DS4 full report over Bluetooth
        (true, false) => (0x01, 53),  // DualSense on the cable
        (true, true) => (0x31, 54),   // DualSense full report over Bluetooth
    }
}

/// The feature report that wakes the full report. Harmless over USB; over
/// Bluetooth it breaks DirectInput games (#96) and is never sent here.
fn trigger_feature(is_dualsense: bool) -> u8 {
    if is_dualsense {
        0x05
    } else {
        0x02
    }
}

/// One read costs at most this; one controller (all its interfaces) at most
/// the budget. The controller exposes several collections and the battery
/// rides on the gamepad one, so the rest must not eat the poll loop.
const WINDOW: Duration = Duration::from_millis(1500);
const BUDGET: Duration = Duration::from_millis(2500);
/// A controller that never reports keeps "connecting" messages for this long,
/// then the text admits another app may be holding it and the poll calms down.
const PENDING_WINDOW: Duration = Duration::from_secs(120);

/// A Bluetooth controller in its basic mode: normal state, not a failure.
const BASIC_NOTE: &str = "蓝牙模式下仅当 Steam 或游戏占用手柄时显示电量";

/// DualShock 4 battery byte -> (level %, charging). Low nibble 0..10 on
/// battery (11 = full while charging), bit 4 = USB cable connected.
pub fn parse_ds4(byte: u8) -> (u8, bool) {
    let raw = byte & 0x0F;
    let charging = byte & 0x10 != 0;
    (raw.min(10) * 10, charging)
}

/// DualSense status byte -> (level %, charging). The low nibble is the real
/// level, also on the cable; the high nibble is the charging state
/// (1 = charging, 2 = charge complete but still plugged in).
pub fn parse_dualsense(byte: u8) -> (u8, bool) {
    let level = (byte & 0x0F).min(10) * 10;
    let charge = (byte >> 4) & 0x0F;
    (level, charge == 0x1 || charge == 0x2)
}

/// Bluetooth HID paths carry this service GUID and the "VID&" spelling; USB
/// paths use "VID_".
const BT_HID_GUID: &str = "{00001124-0000-1000-8000-00805f9b34fb}";

fn is_bluetooth(path: &str) -> bool {
    let s = path.to_ascii_lowercase();
    s.contains("vid&") || s.contains(BT_HID_GUID)
}

/// The gamepad collection carries the battery: try it first.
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
pub struct PlayStation {
    diag: Vec<String>,
    /// key -> when its reading first went missing (the pending-message state).
    pending_since: HashMap<String, Instant>,
}

impl PlayStation {
    /// One read attempt on one collection. -> (level, charging), or None when
    /// no battery report arrived. `basic` is set when a Bluetooth controller
    /// streamed its minimal report: the normal not-switched state.
    fn read(
        &mut self,
        d: &Collection,
        is_dualsense: bool,
        adapter: bool,
        window: Duration,
        basic: &mut bool,
    ) -> Option<(u8, bool)> {
        let hid = Hid::open(&d.path, d.input_len, d.output_len)?;
        let bluetooth = is_bluetooth(&d.path);
        let listen_only = bluetooth; // never switch a Bluetooth controller (#96)
        let (rid, off) = report_layout(is_dualsense, bluetooth);
        self.diag.push(format!(
            "    {}: 等待报告 {rid:#04x}，电量字节 {off}",
            if bluetooth { "蓝牙" } else { "USB" }
        ));
        if !listen_only {
            // Wakes the full report; over USB harmless. hidapi sets the report
            // id as the first byte of the feature request.
            if hid.get_feature_report(trigger_feature(is_dualsense), 64).is_none() {
                self.diag.push("    触发 feature report 失败（可能被其他程序占用）".into());
            }
        }
        let deadline = Instant::now() + window;
        while Instant::now() < deadline {
            let Some(data) = hid.read(10) else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            if data.is_empty() {
                continue;
            }
            if data[0] != rid || data.len() <= off {
                if listen_only && data[0] == 0x01 {
                    // The controller streams its basic report: nobody has
                    // switched it, and we must not (#96).
                    *basic = true;
                    self.diag.push("    蓝牙基本模式（报告 0x01）：不切换到完整报告，见 #96".into());
                    return None;
                }
                continue;
            }
            if adapter && data.len() > 31 && data[31] & 0x04 != 0 {
                // No controller paired with the adapter (Linux
                // hid-playstation's DS4_STATUS1_DONGLE_STATE bit 2).
                self.diag.push(format!(
                    "    适配器未连接手柄（status[1]={:#04x}），不是读数",
                    data[31]
                ));
                return None;
            }
            self.diag
                .push(format!("    报告 {:#04x} len={}: {}", data[0], data.len(), hex(&data, 64)));
            let byte = data[off];
            return Some(if is_dualsense {
                parse_dualsense(byte)
            } else {
                parse_ds4(byte)
            });
        }
        self.diag.push(format!("    {WINDOW:.1?} 内未收到 {rid:#04x} 报告"));
        None
    }
}

impl Provider for PlayStation {
    fn name(&self) -> &'static str {
        "playstation"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);

        // Group by (pid, serial); over Bluetooth the serial is the MAC, over
        // USB the same string for one controller. Without a serial the device
        // instance from the path stands in for it.
        let mut groups: Vec<((u16, String), Vec<Collection>)> = Vec::new();
        for d in infos {
            if !KNOWN.iter().any(|(p, _, _)| *p == d.pid) {
                continue;
            }
            let bt = is_bluetooth(&d.path);
            let mut serial = d.serial.clone();
            if serial.is_empty() && !bt {
                serial = format!("usb-{}", d.instance());
            }
            match groups
                .iter_mut()
                .find(|((p, s), _)| *p == d.pid && *s == serial)
            {
                Some((_, v)) => v.push(d),
                None => groups.push(((d.pid, serial), vec![d])),
            }
        }

        // One entry per connection; a controller can be on Bluetooth AND the
        // cable at once and shows up as two groups of the same pid.
        struct Conn {
            pid: u16,
            name: &'static str,
            bluetooth: bool,
            mac: String,
            usb: String,
            reading: Option<(u8, bool)>,
            basic: bool,
        }
        let mut conns: Vec<Conn> = Vec::new();
        for ((pid, serial), mut ifaces) in groups {
            let Some((_, name, is_dualsense)) = KNOWN.iter().find(|(p, _, _)| *p == pid) else {
                continue;
            };
            let bluetooth = is_bluetooth(&ifaces[0].path);
            self.diag.push(format!(
                "[PlayStation] {name} pid={pid:04x} {} 接口数={}",
                if bluetooth { "蓝牙" } else { "USB" },
                ifaces.len()
            ));
            ifaces.sort_by_key(|d| gamepad_first(d));
            let budget = Instant::now() + BUDGET;
            let mut reading = None;
            let mut basic = false;
            for d in &ifaces {
                let left = budget.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    self.diag.push("  这台手柄的读取时间用完，其余接口跳过".into());
                    break;
                }
                self.diag.push(format!(
                    "  iface={} usage={:04x}:{:04x}",
                    d.interface, d.usage_page, d.usage
                ));
                reading = self.read(
                    d,
                    *is_dualsense,
                    pid == ADAPTER_PID,
                    left.min(WINDOW),
                    &mut basic,
                );
                if reading.is_some() || basic {
                    break;
                }
            }
            if let Some((level, charging)) = reading {
                self.diag
                    .push(format!("  -> {level}%{}", if charging { "（充电中）" } else { "" }));
            }
            conns.push(Conn {
                pid,
                name,
                bluetooth,
                mac: if bluetooth { serial.clone() } else { String::new() },
                usb: if bluetooth { String::new() } else { serial },
                reading,
                basic,
            });
        }

        // Collapse "same controller on cable and Bluetooth" into one icon
        // keyed by the MAC, preferring the reading that reports charging.
        let mut merged: Vec<Conn> = Vec::new();
        let mut done: Vec<usize> = Vec::new();
        for i in 0..conns.len() {
            if done.contains(&i) || !conns[i].bluetooth {
                continue;
            }
            let wired = (0..conns.len())
                .find(|j| !done.contains(j) && *j != i && conns[*j].pid == conns[i].pid && !conns[*j].bluetooth);
            if let Some(j) = wired {
                done.push(j);
                let pick = match (conns[j].reading, conns[i].reading) {
                    (Some((l, true)), _) => Some((l, true)),
                    (_, Some((l, true))) => Some((l, true)),
                    (r, None) | (None, r) => r,
                    // both present, neither charging: the cable reading, as
                    // Python's _prefer does (wired first)
                    (Some(a), Some(_)) => Some(a),
                };
                conns[i].reading = pick;
                self.diag.push(format!(
                    "[PlayStation] pid={:04x}: 同一手柄同时在线缆和蓝牙上，只显示一个图标",
                    conns[i].pid
                ));
            }
            done.push(i);
            merged.push(Conn {
                pid: conns[i].pid,
                name: conns[i].name,
                bluetooth: conns[i].bluetooth,
                mac: conns[i].mac.clone(),
                usb: conns[i].usb.clone(),
                reading: conns[i].reading,
                basic: conns[i].basic,
            });
        }
        for (i, c) in conns.iter().enumerate() {
            if !done.contains(&i) {
                merged.push(Conn {
                    pid: c.pid,
                    name: c.name,
                    bluetooth: c.bluetooth,
                    mac: c.mac.clone(),
                    usb: c.usb.clone(),
                    reading: c.reading,
                    basic: c.basic,
                });
            }
        }

        // Two of the same model on USB share the plain key: only then does
        // each add its USB instance, so a saved name still applies to one.
        let mut usb_count: HashMap<u16, usize> = HashMap::new();
        for c in &merged {
            if c.mac.is_empty() {
                *usb_count.entry(c.pid).or_default() += 1;
            }
        }

        let now = Instant::now();
        let mut out = Vec::new();
        for c in &merged {
            let ident = if !c.mac.is_empty() {
                c.mac.clone()
            } else if usb_count[&c.pid] > 1 {
                c.usb.clone()
            } else {
                String::new()
            };
            let key = format!("ps:{:04x}:{}", c.pid, ident);
            match c.reading {
                None if c.basic => {
                    self.pending_since.remove(&key);
                    out.push(Device {
                        key,
                        name: c.name.to_string(),
                        level: 0,
                        charging: false,
                        online: true,
                        kind: Kind::Gamepad,
                        source: Source::Hid,
                        stale: false,
                        approx: BASIC_NOTE.into(),
                    });
                }
                None => {
                    let since = *self.pending_since.entry(key.clone()).or_insert(now);
                    let approx = if now.duration_since(since) < PENDING_WINDOW {
                        "已连接，电量暂未上报".to_string()
                    } else {
                        "已连接，电量不可读（可能被其他程序占用）".to_string()
                    };
                    out.push(Device {
                        key,
                        name: c.name.to_string(),
                        level: 0,
                        charging: false,
                        online: true,
                        kind: Kind::Gamepad,
                        source: Source::Hid,
                        stale: false,
                        approx,
                    });
                }
                Some((level, charging)) => {
                    self.pending_since.remove(&key);
                    out.push(Device {
                        key,
                        name: c.name.to_string(),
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
    fn ds4_byte() {
        // low nibble 0..10, bit 4 cable
        assert_eq!(parse_ds4(7), (70, false));
        assert_eq!(parse_ds4(7 | 0x10), (70, true));
        assert_eq!(parse_ds4(11 | 0x10), (100, true)); // full while charging
        assert_eq!(parse_ds4(0), (0, false));
    }

    #[test]
    fn dualsense_byte() {
        // charge states 1 and 2 mean on the cable; the level stays real
        assert_eq!(parse_dualsense(0x17), (70, true)); // charging
        assert_eq!(parse_dualsense(0x27), (70, true)); // charge complete
        assert_eq!(parse_dualsense(0x07), (70, false)); // on battery
        assert_eq!(parse_dualsense(0x0F), (100, false)); // 0xf = error state
    }

    #[test]
    fn layouts() {
        // USB streams report 01; Bluetooth full reports are 11/31, shifted 2
        assert_eq!(report_layout(false, false), (0x01, 30));
        assert_eq!(report_layout(false, true), (0x11, 32));
        assert_eq!(report_layout(true, false), (0x01, 53));
        assert_eq!(report_layout(true, true), (0x31, 54));
        assert_eq!(trigger_feature(false), 0x02);
        assert_eq!(trigger_feature(true), 0x05);
    }

    #[test]
    fn transport_detection() {
        assert!(is_bluetooth(
            r"\\?\hid#vid&054c&pid_0ce6#{00001124-0000-1000-8000-00805f9b34fb}"
        ));
        assert!(!is_bluetooth(r"\\?\hid#vid_054c&pid_0ce6&mi_03#..."));
    }
}
