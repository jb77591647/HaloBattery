//! Bluetooth devices and their level, read straight from SetupAPI.
//!
//! Same properties Windows Settings reads, from the same source the Python
//! version used (`providers/btwin.py`):
//!
//! ```text
//! battery    DEVPKEY_Bluetooth_Battery      {104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2
//! link       DEVPKEY_Bluetooth_IsConnected  {83DA6326-97A6-4088-9453-A1923F573B29} 15
//! name       DEVPKEY_Device_FriendlyName    {A45C254E-DF1C-4EFD-8020-67D146A850E0} 14
//! ```
//!
//! `Get-PnpDeviceProperty` wraps these same calls and costs over a second per
//! snapshot; this path takes about four milliseconds, which is why the level can
//! follow the device every couple of seconds.

use std::collections::HashMap;
use std::mem::size_of;

use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::DEVPROPKEY;

use crate::devices::{Device, Kind, Source};

use DEVPROPKEY as PK;

const P_BATTERY: PK = PK {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 2,
};
const P_CONNECTED: PK = PK {
    fmtid: GUID::from_u128(0x83DA6326_97A6_4088_9453_A1923F573B29),
    pid: 15,
};
const P_NAME: PK = PK {
    fmtid: GUID::from_u128(0xA45C254E_DF1C_4EFD_8020_67D146A850E0),
    pid: 14,
};

/// Audio profiles: their presence is how a headset is told from a mouse.
const AUDIO_SERVICES: [&str; 4] = ["0000110b-", "0000111e-", "00001108-", "00001131-"];

#[derive(Default)]
struct Node {
    id: String,
    name: String,
    battery: Option<u8>,
    connected: Option<bool>,
    root: bool,
    audio: bool,
}

fn property(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<(u32, Vec<u8>)> {
    let mut kind = DEVPROPTYPE(0);
    let mut buf = [0u8; 1024];
    let mut needed = 0u32;
    unsafe {
        SetupDiGetDevicePropertyW(set, data, key, &mut kind, Some(&mut buf), Some(&mut needed), 0).ok()?;
    }
    let len = (needed as usize).min(buf.len());
    Some((kind.0, buf[..len].to_vec()))
}

fn as_number(kind: u32, raw: &[u8]) -> Option<i64> {
    let width = match DEVPROPTYPE(kind) {
        DEVPROP_TYPE_SBYTE | DEVPROP_TYPE_BYTE => 1,
        DEVPROP_TYPE_INT16 | DEVPROP_TYPE_UINT16 => 2,
        DEVPROP_TYPE_INT32 | DEVPROP_TYPE_UINT32 => 4,
        DEVPROP_TYPE_INT64 | DEVPROP_TYPE_UINT64 => 8,
        DEVPROP_TYPE_BOOLEAN => 1,
        _ => return None,
    };
    if raw.len() < width {
        return None;
    }
    let mut v: u64 = 0;
    for (i, b) in raw[..width].iter().enumerate() {
        v |= (*b as u64) << (8 * i);
    }
    Some(v as i64)
}

fn as_string(kind: u32, raw: &[u8]) -> Option<String> {
    if DEVPROPTYPE(kind) != DEVPROP_TYPE_STRING {
        return None;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|c| *c != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn nodes(enumerator: PCWSTR) -> Vec<Node> {
    let mut out = Vec::new();
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, enumerator, None, DIGCF_PRESENT | DIGCF_ALLCLASSES) else {
            return out;
        };
        let mut index = 0u32;
        loop {
            let mut data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set, index, &mut data).is_err() {
                break;
            }
            index += 1;

            let mut id_buf = [0u16; 512];
            let mut needed = 0u32;
            if SetupDiGetDeviceInstanceIdW(set, &data, Some(&mut id_buf), Some(&mut needed)).is_err() {
                continue;
            }
            let id = String::from_utf16_lossy(&id_buf[..needed.saturating_sub(1) as usize]);
            if id.is_empty() {
                continue;
            }

            let battery = property(set, &data, &P_BATTERY).and_then(|(k, r)| as_number(k, &r)).map(|v| v as u8);
            let connected = property(set, &data, &P_CONNECTED)
                .and_then(|(k, r)| as_number(k, &r))
                .map(|v| v != 0);
            let name = property(set, &data, &P_NAME)
                .and_then(|(k, r)| as_string(k, &r))
                .unwrap_or_default();

            let upper = id.to_ascii_uppercase();
            let lower = id.to_ascii_lowercase();
            out.push(Node {
                id,
                name,
                battery,
                connected,
                root: upper.starts_with("BTHENUM\\DEV_") || upper.starts_with("BTHLE\\DEV_"),
                audio: AUDIO_SERVICES.iter().any(|s| lower.contains(s)),
            });
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

/// The device's MAC: the root node names it (`DEV_<MAC>`), the service nodes
/// carry it at the end (`...&0&<MAC>_C00000000`).
///
/// Both shapes are matched explicitly. Scanning for any run of 12 hex digits
/// looks tempting, but a service node's instance id starts with the service
/// GUID - `{0000110C-0000-1000-8000-00805F9B34FB}` ends in exactly 12 of them,
/// so the "MAC" came out as the tail of the GUID.
fn mac_of(instance_id: &str) -> Option<String> {
    let upper = instance_id.to_ascii_uppercase();
    let clean = |candidate: &[u8]| -> Option<String> {
        if candidate.len() < 12 || !candidate[..12].iter().all(|b| is_hex(*b)) {
            return None;
        }
        let after = candidate.get(12).copied().unwrap_or(b'\\');
        if is_hex(after) {
            return None;
        }
        let mac = String::from_utf8_lossy(&candidate[..12]).into_owned();
        // an all-zero MAC is a placeholder, not a device
        if mac.trim_matches('0').is_empty() {
            return None;
        }
        Some(mac)
    };

    if let Some(pos) = upper.find("DEV_") {
        if let Some(mac) = clean(&upper.as_bytes()[pos + 4..]) {
            return Some(mac);
        }
    }
    // Service nodes: `...\8&26b1bf5a&0&4142D08DA637_C00000000`
    if let Some(pos) = upper.rfind("&0&") {
        let rest = &upper.as_bytes()[pos + 3..];
        if rest.len() >= 12 && rest[..12].iter().all(|b| is_hex(*b)) {
            let after = rest.get(12).copied().unwrap_or(b'_');
            if !is_hex(after) {
                let mac = String::from_utf8_lossy(&rest[..12]).into_owned();
                if !mac.trim_matches('0').is_empty() {
                    return Some(mac);
                }
            }
        }
    }
    None
}

#[derive(Default)]
pub struct Bluetooth {
    /// Level seen at the last snapshot per MAC: a service node can come and go.
    levels: HashMap<String, u8>,
    /// A link that read False for a moment while a headset was playing must not
    /// hide the row; once shown, a known device stays shown.
    shown: HashMap<String, bool>,
    /// What the last poll saw, for `--probe --verbose`.
    diag: Vec<String>,
}

impl Bluetooth {
    pub fn poll(&mut self) -> Vec<Device> {
        let mut all = nodes(w!("BTHENUM"));
        all.extend(nodes(w!("BTHLE")));
        let node_count = all.len();
        let with_battery = all.iter().filter(|n| n.battery.is_some()).count();

        struct Group {
            name: String,
            root_name: String,
            level: Option<u8>,
            connected: bool,
            audio: bool,
        }
        let mut groups: HashMap<String, Group> = HashMap::new();

        for node in all {
            let Some(mac) = mac_of(&node.id) else { continue };
            let g = groups.entry(mac).or_insert_with(|| Group {
                name: String::new(),
                root_name: String::new(),
                level: None,
                connected: false,
                audio: false,
            });
            let name = node.name.trim().to_string();
            if !name.is_empty() {
                if g.name.is_empty() {
                    g.name = name.clone();
                }
                if node.root && g.root_name.is_empty() {
                    g.root_name = name;
                }
            }
            if let Some(level) = node.battery {
                g.level = Some(level);
            }
            if node.connected == Some(true) {
                g.connected = true;
            }
            g.audio |= node.audio;
        }

        let mut out = Vec::new();
        self.diag = vec![format!(
            "枚举 {node_count} 个蓝牙节点，{with_battery} 个带电量属性，{} 个 MAC",
            groups.len()
        )];
        for (mac, g) in groups {
            let level = match g.level.or_else(|| self.levels.get(&mac).copied()) {
                Some(l) => l,
                None => {
                    self.diag.push(format!(
                        "  {mac}：没有电量属性（耳机可能已关机），已连接={}",
                        g.connected
                    ));
                    continue;
                }
            };
            self.levels.insert(mac.clone(), level);

            let was_shown = self.shown.get(&mac).copied().unwrap_or(false);
            let shown = was_shown || g.connected;
            if !shown {
                continue;
            }
            self.shown.insert(mac.clone(), true);

            let name = if !g.root_name.is_empty() {
                g.root_name
            } else if !g.name.is_empty() {
                g.name
            } else {
                format!("蓝牙设备 {mac}")
            };
            out.push(Device {
                key: format!("bt:{mac}"),
                name,
                level,
                charging: false,
                online: g.connected,
                kind: if g.audio { Kind::Headset } else { Kind::Other },
                source: Source::Bluetooth,
                stale: false,
                approx: String::new(),
            });
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }
}

impl crate::provider::Provider for Bluetooth {
    fn name(&self) -> &'static str {
        "bluetooth"
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }

    fn poll(&mut self) -> Vec<Device> {
        Bluetooth::poll(self)
    }
}
