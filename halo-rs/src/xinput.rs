//! Xbox-protocol controllers: Xbox Wireless Controller, GameSir and other
//! pads that speak the Xbox protocol. Port of providers/xinput.py + wgi.py,
//! with the WinRT part called directly instead of through PowerShell.
//!
//! Two sources, best first:
//!   1. Windows.Gaming.Input battery report: a real percentage and the
//!      charging state. Works for controllers that never report through
//!      XInput (a GameSir G7 Pro on its receiver: XInput's BatteryType stays
//!      "disconnected" for it).
//!   2. XInputGetBatteryInformation: only four levels, so the row shows an
//!      approximate level and the note says so.
//!
//!   XINPUT_BATTERY_INFORMATION { BYTE BatteryType; BYTE BatteryLevel; }
//!   BatteryType:  0x00 disconnected, 0x01 wired, 0x02 alkaline, 0x03 NiMH,
//!                 0xFF unknown
//!   BatteryLevel: 0 empty, 1 low, 2 medium, 3 full
//!
//! Bluetooth pitfalls kept from the Python version:
//!   * Over Bluetooth, Windows.Gaming.Input's report is not usable: an Xbox
//!     Wireless Controller reported remain=100 full=1000 (10%) at 82%
//!     (#97, #108). A Bluetooth-connected pad falls back to the coarse
//!     XInput level.
//!   * When Windows.Gaming.Input says nothing but every HID interface of the
//!     vendor sits on a Bluetooth path, the pad is on Bluetooth - shown with
//!     the coarse level so dedupe against the Windows Bluetooth entry works.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Devices::Power::BatteryReport;
use windows::Gaming::Input::{Gamepad, RawGameController};
use windows::System::Power::BatteryStatus;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Input::XboxController::{
    XInputGetBatteryInformation, XInputGetState, BATTERY_DEVTYPE, XINPUT_BATTERY_INFORMATION,
    XINPUT_STATE,
};

use crate::devices::{Device, Kind, Source};
use crate::hid;
use crate::provider::Provider;

const ERROR_SUCCESS: u32 = 0;
const BATTERY_DEVTYPE_GAMEPAD: BATTERY_DEVTYPE = BATTERY_DEVTYPE(0);

const TYPE_DISCONNECTED: u8 = 0x00;
const TYPE_WIRED: u8 = 0x01;
const TYPE_UNKNOWN: u8 = 0xFF;

/// Coarse level -> (percentage, note). "low" maps to 20% so it turns red.
const LEVELS: &[(u8, u8, &str)] =
    &[(0, 5, "空"), (1, 20, "低"), (2, 55, "中等"), (3, 100, "满")];

/// (vendor id, required word in the product string or "") -> display name.
/// For Microsoft the product string must mention a controller, so a Microsoft
/// mouse or keyboard does not rename the gamepad.
const NAMED: &[(u16, &str, &str)] =
    &[(0x3537, "", "GameSir controller"), (0x045E, "controller", "Xbox controller")];

/// Product ids Microsoft's controllers use only over Bluetooth (SDL
/// usb_ids.h). Over USB and the wireless adapter the same controllers use
/// other ids, so one of these ids alone says "Bluetooth".
const XBOX_BLUETOOTH_PIDS: &[u16] = &[
    0x02E0, // Xbox One S, first firmware, Bluetooth
    0x02FD, // Xbox One S, Bluetooth
    0x0B05, // Elite Series 2, Bluetooth
    0x0B0C, // Adaptive Controller, Bluetooth
    0x0B13, // Xbox Series X|S, Bluetooth LE
    0x0B20, // Xbox One S, Bluetooth LE
    0x0B21, // Adaptive Controller, Bluetooth LE
    0x0B22, // Elite Series 2, Bluetooth LE
];

const MICROSOFT_VID: u16 = 0x045E;

/// How long a WGI report is trusted before it is re-read (it costs one COM
/// call per controller, well under a millisecond - the Python version paid
/// 1-2 s for a PowerShell process and cached 8 s; here no cache is needed).
const WGI_MIN_INTERVAL: Duration = Duration::from_secs(2);

/// Bluetooth HID paths carry this service GUID and the "VID&" spelling; USB
/// paths use "VID_".
const BT_HID_GUID: &str = "{00001124-0000-1000-8000-00805f9b34fb}";

pub fn is_xbox_bluetooth(vid: u16, pid: u16) -> bool {
    vid == MICROSOFT_VID && XBOX_BLUETOOTH_PIDS.contains(&pid)
}

fn is_bluetooth_path(path: &str) -> bool {
    let s = path.to_ascii_lowercase();
    s.contains("vid&") || s.contains(BT_HID_GUID)
}

/// (vid, pid) of HID devices connected over Bluetooth, from the device paths.
fn bluetooth_ids(infos: &[hid::Collection]) -> HashSet<(u16, u16)> {
    infos
        .iter()
        .filter(|d| is_bluetooth_path(&d.path))
        .map(|d| (d.vid, d.pid))
        .collect()
}

/// Vendor ids whose HID interfaces are *all* on Bluetooth paths: a vendor
/// that also has one interface on a non-Bluetooth path is not Bluetooth-only,
/// so a 2.4 GHz receiver cannot be mistaken for one.
fn bluetooth_only_vids(infos: &[hid::Collection]) -> HashSet<u16> {
    let mut bt = HashSet::new();
    let mut other = HashSet::new();
    for d in infos {
        if is_bluetooth_path(&d.path) {
            bt.insert(d.vid);
        } else {
            other.insert(d.vid);
        }
    }
    bt.difference(&other).copied().collect()
}

/// XInput's coarse reading -> (level %, charging, note) or None when the
/// controller has no battery info. On the cable: keep the last wireless
/// reading if there is one - BatteryLevel is documented as valid only for
/// wireless devices, and a wired pad carries whatever the driver left in that
/// field; reading it turned a pad on the cable into "5% (empty)" whenever the
/// byte happened to be 0.
pub fn interpret(btype: u8, blevel: u8, last: Option<u8>) -> Option<(u8, bool, String)> {
    if btype == TYPE_DISCONNECTED {
        return None;
    }
    if btype == TYPE_WIRED {
        let lvl = last.unwrap_or(100);
        return Some((lvl, true, "线缆连接，充电中".into()));
    }
    if btype == TYPE_UNKNOWN {
        return None;
    }
    LEVELS
        .iter()
        .find(|(l, _, _)| *l == blevel)
        .map(|(_, pct, name)| (*pct, false, format!("约 {pct}%（{name}，粗档位）")))
}

/// Virtual gamepad buses (ViGEm & co - DS4Windows, reWASD, mapping tools)
/// hang their child devices off an "&IG_" instance marker and emulate the
/// Xbox 360 pad, so an XInput slot answers forever with 100 % "charging"
/// even though no pad exists. When every Microsoft gamepad HID instance on
/// the machine carries that marker, nothing here is real hardware.
fn microsoft_all_virtual(infos: &[hid::Collection]) -> bool {
    let ms: Vec<&hid::Collection> = infos.iter().filter(|d| d.vid == MICROSOFT_VID).collect();
    !ms.is_empty() && ms.iter().all(|d| d.path.to_ascii_lowercase().contains("&ig_"))
}

#[derive(Default)]
pub struct XInput {
    diag: Vec<String>,
    ro_init: bool,
    /// slot -> last wireless level (a wired pad keeps it).
    last: [Option<u8>; 4],
    /// Last Windows.Gaming.Input snapshot, re-read at most every 2 s.
    wgi: Vec<WgiController>,
    wgi_at: Option<Instant>,
}

/// One Windows.Gaming.Input controller reduced to what the pairing uses.
struct WgiController {
    name: String,
    vid: u16,
    pid: u16,
    status: BatteryStatus,
    level: Option<u8>,
}

fn read_battery_report(rc: &RawGameController) -> Option<BatteryReport> {
    rc.TryGetBatteryReport().ok()
}

fn level_of(report: &BatteryReport) -> Option<u8> {
    let remain = report
        .RemainingCapacityInMilliwattHours()
        .ok()
        .and_then(|r| r.Value().ok())?;
    let full = report
        .FullChargeCapacityInMilliwattHours()
        .ok()
        .and_then(|r| r.Value().ok())?;
    if full <= 0 {
        return None;
    }
    Some((remain * 100 / full).clamp(0, 100) as u8)
}

/// Generic names Windows gives most Xbox-protocol controllers: a better name
/// is derived from the hardware vendor id instead. "HID-compliant game
/// controller" and its translations are generic too.
fn is_generic_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.is_empty()
        || n.contains("hid")
        || matches!(
            n.as_str(),
            "xbox controller"
                | "xbox one controller"
                | "controller (xbox one for windows)"
                | "xbox wireless controller"
        )
}

fn vendor_name(vid: u16) -> &'static str {
    match vid {
        0x3537 => "GameSir controller",
        0x045E => "Xbox controller",
        _ => "",
    }
}

impl XInput {
    fn ensure_ro_init(&mut self) -> bool {
        if self.ro_init {
            return true;
        }
        // The poll thread is not a WinRT thread yet. RPC_E_CHANGED_MODE would
        // mean somebody initialized it as STA: the calls still work on an
        // initialized thread, so only a hard failure marks this as unavailable.
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => {
                self.ro_init = true;
            }
            Err(e) if e.code() == windows::core::HRESULT(-2147417850) => {
                self.ro_init = true; // RPC_E_CHANGED_MODE: already initialized
            }
            Err(e) => {
                self.diag.push(format!("[XInput] RoInitialize 失败: {e}"));
            }
        }
        self.ro_init
    }

    /// Every controller Windows.Gaming.Input can also hand out as a Gamepad
    /// (= an XInput pad), with its battery report. RawGameControllers also
    /// lists wheels and flight sticks XInput cannot see; the Gamepad cast
    /// filters them exactly like Python's FromGameController check.
    fn wgi_snapshot(&mut self) {
        if let Some(at) = self.wgi_at {
            if at.elapsed() < WGI_MIN_INTERVAL {
                return;
            }
        }
        self.wgi_at = Some(Instant::now());
        self.wgi.clear();
        let Ok(view) = RawGameController::RawGameControllers() else {
            self.diag.push("[WGI] RawGameControllers 不可用".into());
            return;
        };
        let Ok(size) = view.Size() else {
            return;
        };
        for i in 0..size {
            let Ok(rc) = view.GetAt(i) else { continue };
            if rc.cast::<Gamepad>().is_err() {
                continue; // not an XInput pad (a wheel, a stick, ...)
            }
            let vid = rc.HardwareVendorId().unwrap_or(0) as u16;
            let pid = rc.HardwareProductId().unwrap_or(0) as u16;
            let raw_name = rc.DisplayName().map(|s| s.to_string()).unwrap_or_default();
            let report = read_battery_report(&rc);
            let status = report
                .as_ref()
                .and_then(|b| b.Status().ok())
                .unwrap_or(BatteryStatus::NotPresent);
            let level = report.as_ref().and_then(|b| level_of(b));
            let name = if is_generic_name(&raw_name) {
                vendor_name(vid).to_string()
            } else {
                raw_name.trim().to_string()
            };
            self.diag.push(format!(
                "[WGI] '{raw_name}' {vid:04x}:{pid:04x} status={} -> {}",
                status.0,
                level.map(|l| format!("{l}%")).unwrap_or_else(|| "无读数".into())
            ));
            self.wgi.push(WgiController {
                name,
                vid,
                pid,
                status,
                level,
            });
        }
        if self.wgi.is_empty() {
            self.diag.push("[WGI] 列表为空（首次可能异步填充中）".into());
        }
    }

    /// The display name from the cached HID list.
    fn base_name(&self, infos: &[hid::Collection]) -> (&'static str, Option<u16>) {
        for (vid, word, name) in NAMED {
            for d in infos {
                if d.vid == *vid && d.product.to_ascii_lowercase().contains(word) {
                    return (name, Some(*vid));
                }
            }
        }
        ("Gamepad", None)
    }
}

impl Provider for XInput {
    fn name(&self) -> &'static str {
        "xinput"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        self.ensure_ro_init();
        self.wgi_snapshot();

        // Only the vendors that can name the controller - no full enumeration.
        let mut infos = Vec::new();
        for (vid, _, _) in NAMED {
            infos.extend(hid::enumerate(*vid));
        }
        let (base_name, base_vid) = self.base_name(&infos);
        let bt_ids = bluetooth_ids(&infos);
        let bt_only = bluetooth_only_vids(&infos);

        // Ghost pad guard: only virtual Microsoft pads present means there
        // is no controller at all - XInput slot 0 answers purely because the
        // virtual bus is loaded.
        if microsoft_all_virtual(&infos) {
            self.diag
                .push("[XInput] 检测到虚拟手柄（ViGEm 类 &IG_ 实例）且无真实手柄，忽略".into());
            return Vec::new();
        }

        // XInput slots: microseconds per call, four of them per poll.
        let mut slots: Vec<(usize, Option<(u8, bool, String)>)> = Vec::new();
        for slot in 0u32..4 {
            let mut state = XINPUT_STATE::default();
            if unsafe { XInputGetState(slot, &mut state) } != ERROR_SUCCESS {
                continue;
            }
            let mut info = XINPUT_BATTERY_INFORMATION::default();
            let rc = unsafe { XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &mut info) };
            let res = if rc == ERROR_SUCCESS {
                interpret(info.BatteryType.0, info.BatteryLevel.0, self.last[slot as usize])
            } else {
                None
            };
            self.diag.push(format!(
                "[XInput] 槽位 {slot}: rc={rc} type={:#04x} level={}",
                info.BatteryType.0,
                if rc == ERROR_SUCCESS { info.BatteryLevel.0.to_string() } else { "-".into() }
            ));
            slots.push((slot as usize, res));
        }
        if slots.is_empty() {
            self.diag.push("[XInput] 没有手柄连接".into());
            return Vec::new();
        }

        // Pair the WGI reports with the slots in order - only when the counts
        // agree. A mismatch means the pairing cannot be trusted and the
        // coarse XInput level is used instead (Python's rule, kept).
        let named_reports: Vec<&WgiController> =
            self.wgi.iter().filter(|c| NAMED.iter().any(|(v, _, _)| *v == c.vid)).collect();
        let reports: Vec<&WgiController> = if named_reports.len() == slots.len() {
            named_reports
        } else {
            if !named_reports.is_empty() {
                self.diag.push(format!(
                    "[XInput] {} 条 WGI 报告对 {} 个槽位：数量不一致，使用 XInput 粗档位",
                    named_reports.len(),
                    slots.len()
                ));
            }
            Vec::new()
        };

        let mut out = Vec::new();
        let multi = slots.len() > 1;
        for (n, (slot, res)) in slots.into_iter().enumerate() {
            let rep = reports.get(n).copied().filter(|r| r.level.is_some());
            let mut via_bluetooth = false;
            if let Some(r) = rep {
                if bt_ids.contains(&(r.vid, r.pid)) || is_xbox_bluetooth(r.vid, r.pid) {
                    via_bluetooth = true;
                    self.diag
                        .push(format!("[XInput] 槽位 {slot}: 蓝牙连接（WGI 蓝牙电量不可信，#97/#108）"));
                }
            }
            if rep.is_none() && base_vid.is_some_and(|v| bt_only.contains(&v)) {
                via_bluetooth = true;
                self.diag
                    .push(format!("[XInput] 槽位 {slot}: 从设备路径判断为蓝牙连接"));
            }

            let name = rep.map(|r| r.name.clone()).unwrap_or_else(|| base_name.to_string());
            let name = if multi { format!("{name} {}", n + 1) } else { name };

            // Over Bluetooth, WGI's report is not usable (#97): fall back to
            // the coarse level, without the charging arc.
            let (level, charging, approx) = if via_bluetooth {
                match res {
                    Some((lvl, false, _)) => (lvl, false, "蓝牙连接".to_string()),
                    Some((lvl, true, _)) => (lvl, true, String::new()),
                    None => (0, false, "蓝牙已连接，电量未上报".to_string()),
                }
            } else if let Some(r) = rep {
                if r.status == BatteryStatus::Charging {
                    self.last[slot] = None;
                    (r.level.unwrap_or(0), true, String::new())
                } else {
                    let lvl = r.level.unwrap_or(0);
                    self.last[slot] = Some(lvl);
                    (lvl, false, String::new())
                }
            } else if let Some((lvl, chg, text)) = res {
                if chg {
                    (lvl, true, text)
                } else {
                    self.last[slot] = Some(lvl);
                    (lvl, false, text)
                }
            } else {
                (0, false, "已连接，电量暂未上报".to_string())
            };

            out.push(Device {
                key: format!("xinput:{slot}"),
                name,
                level,
                charging,
                online: true,
                kind: Kind::Gamepad,
                source: Source::Hid,
                stale: false,
                approx,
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
    fn coarse_levels() {
        // four coarse levels -> percentage + note
        assert_eq!(interpret(0x02, 0, None).unwrap().0, 5);
        assert_eq!(interpret(0x02, 1, None).unwrap().0, 20); // low -> red
        assert_eq!(interpret(0x03, 2, None).unwrap().0, 55);
        assert_eq!(interpret(0x02, 3, None).unwrap().0, 100);
        let (lvl, charging, _) = interpret(0x02, 2, None).unwrap();
        assert_eq!((lvl, charging), (55, false));
    }

    #[test]
    fn wired_and_unknown() {
        // wired: keep the last wireless reading, report charging
        let (lvl, charging, _) = interpret(0x01, 7, Some(40)).unwrap();
        assert_eq!((lvl, charging), (40, true));
        // wired with no history: full rather than an invented level
        let (lvl, charging, _) = interpret(0x01, 0, None).unwrap();
        assert_eq!((lvl, charging), (100, true));
        // disconnected / unknown type: nothing
        assert_eq!(interpret(0x00, 2, None), None);
        assert_eq!(interpret(0xFF, 2, None), None);
    }

    #[test]
    fn xbox_bt_pids() {
        assert!(is_xbox_bluetooth(0x045E, 0x02FD));
        assert!(is_xbox_bluetooth(0x045E, 0x0B13));
        // the USB / dongle ids of the same pads are NOT Bluetooth
        assert!(!is_xbox_bluetooth(0x045E, 0x02EA));
        assert!(!is_xbox_bluetooth(0x045E, 0x0B12));
        assert!(!is_xbox_bluetooth(0x3537, 0x02FD));
    }

    #[test]
    fn generic_names() {
        assert!(is_generic_name(""));
        assert!(is_generic_name("Xbox Controller"));
        assert!(is_generic_name("HID-compliant game controller"));
        assert!(is_generic_name("controller (XBOX One For Windows)"));
        assert!(!is_generic_name("GameSir G7 Pro"));
        assert_eq!(vendor_name(0x3537), "GameSir controller");
        assert_eq!(vendor_name(0x045E), "Xbox controller");
    }

    #[test]
    fn path_transport() {
        // Bluetooth HID paths: the classic HID service GUID or "vid&"
        assert!(is_bluetooth_path(
            r"\\?\hid#vid&045e&pid_0b13&col01#{00001124-0000-1000-8000-00805f9b34fb}"
        ));
        // Bluetooth LE: the GATT GUID appears with "vid&" in the instance path
        assert!(is_bluetooth_path(
            r"\\?\hid#vid&045e&pid_0b13&col01#{00001812-0000-1000-8000-00805f9b34fb}"
        ));
        assert!(!is_bluetooth_path(r"\\?\hid#vid_045e&pid_0b12&mi_00#..."));
    }

    fn col(vid: u16, pid: u16, path: &str) -> hid::Collection {
        hid::Collection {
            path: path.into(),
            vid,
            pid,
            interface: -1,
            usage_page: 1,
            usage: 5,
            input_len: 15,
            output_len: 0,
            product: "Controller (XBOX 360 For Windows)".into(),
            serial: String::new(),
        }
    }

    #[test]
    fn ghost_pad_guard() {
        // ViGEm-style instance: every Microsoft HID path carries &IG_
        let virt = vec![col(
            0x045E,
            0x028E,
            r"\\?\hid#vid_045e&pid_028e&ig_00#3&8968588&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
        )];
        assert!(microsoft_all_virtual(&virt));

        // a real wired pad (or its receiver) has no &IG_ marker
        let real = vec![col(
            0x045E,
            0x028E,
            r"\\?\hid#vid_045e&pid_028e&mi_00#3&8968588&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
        )];
        assert!(!microsoft_all_virtual(&real));

        // virtual + real together: the real one wins
        let both: Vec<hid::Collection> = virt.into_iter().chain(real).collect();
        assert!(!microsoft_all_virtual(&both));

        // no Microsoft hardware at all: nothing to judge here
        let other = vec![col(
            0x3537,
            0x387,
            r"\\?\hid#vid_3537&pid_0387&mi_00#...",
        )];
        assert!(!microsoft_all_virtual(&other));
    }
}
