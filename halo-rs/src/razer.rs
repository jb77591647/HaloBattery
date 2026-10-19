//! Razer, over the 90-byte feature report that Synapse and OpenRazer use.
//!
//! Port of providers/razer.py for the standard protocol family (mice,
//! keyboards, docks, HyperSpeed receivers). Left out on purpose:
//!
//! * pid 0x0528 (BlackShark V2 Pro 2020) answers only its own cable protocol
//!   (providers/blackshark2020.py) - a standard request is rejected outright;
//! * pid 0x052E is that headset's charging cable, not a device;
//! * pid 0x053A (Barracuda Pro receiver) speaks the "PA" output/input
//!   protocol of providers/barracuda.py.
//!
//! The 2023 BlackShark headsets (0x0555/0x0556/0x0557) normally read through
//! the PA protocol and fall back to this one in Python; here they only get
//! the fallback, which does answer on some firmware.
//!
//!   [0]  status         (request: 0x00; reply 0x02 = OK, 0x01 = busy,
//!                        0x03 = failure, 0x04 = timeout, 0x05 = not supported)
//!   [1]  transaction id (0x1f most mice, 0x3f headsets, 0xff older, 0x9f kbd)
//!   [5]  data size
//!   [6]  command class  (0x07 = power)
//!   [7]  command id     (0x80 = battery level, 0x84 = charging)
//!   [8..87] arguments   (arg[1] = value)
//!   [88] crc = XOR of bytes 2..87
//!
//! Two hazards the Python version learned the hard way, both kept:
//!
//! * RGB software (Synapse, Chroma) hammers the same collection with class
//!   0x0f lighting frames, each overwriting the reply buffer. A success
//!   status on a packet whose class/id do not match ours is *their* packet,
//!   not ours - keep reading and resend a few times.
//! * Keyboards take the commands on one specific USB interface; probing
//!   every interface × every transaction id costs a second each, so the
//!   working pair is cached and dead interfaces are left alone for 5 min.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const RAZER_VID: u16 = 0x1532;

/// pid -> (name, preferred transaction id), from OpenRazer's drivers.
const KNOWN: &[(u16, &str, u8)] = &[
    (0x0555, "Razer BlackShark V2 Pro (2023)", 0x3F),
    (0x0556, "Razer BlackShark V2 Pro (2023)", 0x3F),
    (0x0557, "Razer BlackShark V2 Pro (2023)", 0x3F),
    (0x00A4, "Razer Mouse Dock Pro", 0x1F),
    // keyboards with a battery (OpenRazer's razerkbd driver)
    (0x0290, "Razer DeathStalker V2 Pro", 0x9F),
    (0x0292, "Razer DeathStalker V2 Pro", 0x1F),
    (0x0296, "Razer DeathStalker V2 Pro TKL", 0x9F),
    (0x0298, "Razer DeathStalker V2 Pro TKL", 0x1F),
    (0x0271, "Razer BlackWidow V3 Mini HyperSpeed", 0x9F),
    (0x0258, "Razer BlackWidow V3 Mini HyperSpeed", 0x1F),
    (0x02BA, "Razer BlackWidow V4 Mini HyperSpeed", 0x9F),
    (0x02B9, "Razer BlackWidow V4 Mini HyperSpeed", 0x1F),
    (0x02D5, "Razer BlackWidow V4 Tenkeyless HyperSpeed", 0x9F),
    (0x02D7, "Razer BlackWidow V4 Tenkeyless HyperSpeed", 0x1F),
    // mice (wired / wireless pids of one model share a name)
    (0x001F, "Razer Naga Epic", 0xFF),
    (0x0024, "Razer Mamba (2012)", 0xFF),
    (0x0025, "Razer Mamba (2012)", 0xFF),
    (0x0032, "Razer Ouroboros", 0xFF),
    (0x003E, "Razer Naga Epic Chroma", 0xFF),
    (0x003F, "Razer Naga Epic Chroma", 0xFF), // its dock
    (0x0044, "Razer Mamba", 0xFF),
    (0x0045, "Razer Mamba", 0xFF),
    (0x0059, "Razer Lancehead", 0x3F),
    (0x005A, "Razer Lancehead", 0x3F),
    (0x0062, "Razer Atheris", 0x1F),
    (0x006F, "Razer Lancehead Wireless", 0x1F),
    (0x0070, "Razer Lancehead Wireless", 0x1F),
    (0x0072, "Razer Mamba Wireless", 0x3F),
    (0x0073, "Razer Mamba Wireless", 0x3F),
    (0x0077, "Razer Pro Click", 0x1F),
    (0x0080, "Razer Pro Click", 0x1F),
    (0x007A, "Razer Viper Ultimate", 0xFF),
    (0x007B, "Razer Viper Ultimate", 0xFF),
    (0x007C, "Razer DeathAdder V2 Pro", 0x3F),
    (0x007D, "Razer DeathAdder V2 Pro", 0x3F),
    (0x0083, "Razer Basilisk X HyperSpeed", 0xFF),
    (0x0086, "Razer Basilisk Ultimate", 0x1F),
    (0x0088, "Razer Basilisk Ultimate", 0x1F),
    (0x008F, "Razer Naga Pro", 0x1F),
    (0x0090, "Razer Naga Pro", 0x1F),
    (0x0094, "Razer Orochi V2", 0x1F),
    (0x009A, "Razer Pro Click Mini", 0x1F),
    (0x009C, "Razer DeathAdder V2 X HyperSpeed", 0x1F),
    (0x009E, "Razer Viper Mini SE", 0x1F),
    (0x009F, "Razer Viper Mini SE", 0x1F),
    (0x00A5, "Razer Viper V2 Pro", 0x1F),
    (0x00A6, "Razer Viper V2 Pro", 0x1F),
    (0x00A7, "Razer Naga V2 Pro", 0x1F),
    (0x00A8, "Razer Naga V2 Pro", 0x1F),
    (0x00AA, "Razer Basilisk V3 Pro", 0x1F),
    (0x00AB, "Razer Basilisk V3 Pro", 0x1F),
    (0x00AF, "Razer Cobra Pro", 0x1F),
    (0x00B0, "Razer Cobra Pro", 0x1F),
    (0x00B3, "Razer HyperPolling Dongle", 0x1F),
    (0x00B4, "Razer Naga V2 HyperSpeed", 0x1F),
    (0x00B6, "Razer DeathAdder V3 Pro", 0x1F),
    (0x00B7, "Razer DeathAdder V3 Pro", 0x1F),
    (0x00B8, "Razer Viper V3 HyperSpeed", 0x1F),
    (0x00B9, "Razer Basilisk V3 X HyperSpeed", 0x1F),
    (0x00BE, "Razer DeathAdder V4 Pro", 0x1F),
    (0x00BF, "Razer DeathAdder V4 Pro", 0x1F),
    (0x00C0, "Razer Viper V3 Pro", 0x1F),
    (0x00C1, "Razer Viper V3 Pro", 0x1F),
    (0x00C2, "Razer DeathAdder V3 Pro", 0x1F),
    (0x00C3, "Razer DeathAdder V3 Pro", 0x1F),
    (0x00C4, "Razer DeathAdder V3 HyperSpeed", 0x1F),
    (0x00C5, "Razer DeathAdder V3 HyperSpeed", 0x1F),
    (0x00C7, "Razer Pro Click V2 Vertical Edition", 0x1F),
    (0x00C8, "Razer Pro Click V2 Vertical Edition", 0x1F),
    (0x00CC, "Razer Basilisk V3 Pro 35K", 0x1F),
    (0x00CD, "Razer Basilisk V3 Pro 35K", 0x1F),
    (0x00D0, "Razer Pro Click V2", 0x1F),
    (0x00D1, "Razer Pro Click V2", 0x1F),
    (0x00D3, "Razer Basilisk Mobile", 0x1F),
    (0x00D4, "Razer Basilisk Mobile", 0x1F),
    (0x00D6, "Razer Basilisk V3 Pro 35K Phantom Green", 0x1F),
    (0x00D7, "Razer Basilisk V3 Pro 35K Phantom Green", 0x1F),
    (0x025A, "Razer BlackWidow V3 Pro", 0x3F),
    (0x025C, "Razer BlackWidow V3 Pro", 0x9F),
];

/// The keyboards above answer on one specific interface (OpenRazer's
/// razer_get_report_params targets it); the others are fallbacks.
const KEYBOARD_INTERFACE: &[(u16, i32)] = &[
    (0x0290, 2),
    (0x0296, 2),
    (0x02D5, 2),
    (0x0292, 3),
    (0x0298, 3),
    (0x02D7, 3),
    (0x0271, 3),
    (0x0258, 3),
    (0x02BA, 3),
    (0x02B9, 3),
];

const TRANSACTION_IDS: [u8; 5] = [0x1F, 0x3F, 0xFF, 0x9F, 0x08];

const STATUS_OK: u32 = 0x02;
const STATUS_BUSY: u32 = 0x01;
const STATUS_TIMEOUT: u32 = 0x04;
/// Not a Razer status byte: every packet read back belonged to another
/// command, i.e. RGB software is sharing this collection.
const STATUS_FOREIGN: u32 = 0x100;

/// Resends of one request while only foreign packets come back.
const SENDS: u32 = 3;
/// How long a silent device keeps its greyed-out row.
const ASLEEP_KEEP: Duration = Duration::from_secs(300);
/// An interface that rejected feature reports is left alone this long.
const DEAD_FOR: Duration = Duration::from_secs(300);

const WIRELESS_WORDS: [&str; 8] = [
    "hyperspeed", "wireless", "receiver", "dongle", "dock", "blackshark", "barracuda", "nari",
];

fn known_of(pid: u16) -> Option<(&'static str, u8)> {
    KNOWN.iter().find(|(p, _, _)| *p == pid).map(|(_, n, t)| (*n, *t))
}

fn keyboard_iface(pid: u16) -> Option<i32> {
    KEYBOARD_INTERFACE.iter().find(|(p, _)| *p == pid).map(|(_, i)| *i)
}

fn maybe_wireless(pid: u16, name: &str) -> bool {
    known_of(pid).is_some() || WIRELESS_WORDS.iter().any(|w| name.to_ascii_lowercase().contains(w))
}

fn build_request(tid: u8, class: u8, id: u8) -> [u8; 90] {
    let mut msg = [0u8; 90];
    msg[1] = tid;
    msg[5] = 0x02; // data size
    msg[6] = class;
    msg[7] = id;
    let mut crc = 0u8;
    for b in &msg[2..88] {
        crc ^= b;
    }
    msg[88] = crc;
    msg
}

/// hidapi on Windows hands the reply back with the report id first.
fn normalize_reply(mut data: Vec<u8>) -> Option<Vec<u8>> {
    if data.len() >= 91 {
        data.drain(..1);
    }
    if data.len() < 90 {
        None
    } else {
        Some(data)
    }
}

/// -> (status, arg1); arg1 None when the packet is not an answer to our command.
fn parse_reply(data: &[u8], class: u8, id: u8) -> (u32, Option<u8>) {
    let status = data[0] as u32;
    if data[6] != class || data[7] != id {
        return (status, None);
    }
    (status, Some(data[9]))
}

/// A cached working (interface, transaction id) pair for one device.
struct Cand {
    path: String,
    tid: u8,
}

#[derive(Default)]
pub struct Razer {
    cache: HashMap<(u16, String), Cand>,
    dead: HashMap<String, Instant>,
    failing: HashMap<String, String>,
    /// Last good reading per device, shown greyed while it sleeps.
    last: HashMap<String, (u8, bool, Instant)>,
    diag: Vec<String>,
}

impl Razer {
    /// Send one request and read the answer, retrying while busy and while
    /// other apps' packets come back. None means the transport failed.
    fn query(hid: &Hid, tid: u8, class: u8, id: u8, diag: &mut Vec<String>) -> Option<(u32, Option<u8>)> {
        let mut req = [0u8; 91];
        req[1..].copy_from_slice(&build_request(tid, class, id));
        if !hid.set_feature(&req) {
            diag.push(format!("    发送 tid={tid:02x} 失败"));
            return None;
        }
        let mut sends = 1u32;
        let mut foreign = 0u32;
        let deadline = Instant::now() + Duration::from_millis(1000);
        std::thread::sleep(Duration::from_millis(60));
        loop {
            let Some(raw) = hid.get_feature(91) else {
                diag.push(format!("    读取 tid={tid:02x} 失败"));
                return None;
            };
            let Some(data) = normalize_reply(raw) else {
                diag.push(format!("    短回复（{tid:02x}）"));
                return None;
            };
            let (status, value) = parse_reply(&data, class, id);
            // busy, or a success status on somebody else's packet: keep going.
            // 04 asleep and 05 not supported are final answers and come at once.
            let is_foreign = status == STATUS_OK && value.is_none();
            if Instant::now() < deadline && (status == STATUS_BUSY || is_foreign) {
                if is_foreign {
                    foreign += 1;
                    // The other app's request may have replaced ours before the
                    // device read it, and then our answer never comes.
                    if foreign % 4 == 0 && sends < SENDS {
                        if !hid.set_feature(&req) {
                            return None;
                        }
                        sends += 1;
                        diag.push(format!("    重发 tid={tid:02x}（第 {sends}/{SENDS} 次）"));
                    }
                }
                std::thread::sleep(Duration::from_millis(80));
                continue;
            }
            if is_foreign {
                return Some((STATUS_FOREIGN, None));
            }
            return Some((status, value));
        }
    }

    /// -> (status, level%, charging); status None when the transport failed.
    fn read(path: &str, tid: u8, diag: &mut Vec<String>) -> (Option<u32>, Option<u8>, Option<bool>) {
        let Some(hid) = Hid::open(path, 91, 91) else {
            diag.push("    打开失败".into());
            return (None, None, None);
        };
        let Some((status, raw)) = Self::query(&hid, tid, 0x07, 0x80, diag) else {
            return (None, None, None);
        };
        if status != STATUS_OK || raw.is_none() {
            return (Some(status), None, None);
        }
        let level = (raw.unwrap() as u32 * 100 / 255) as u8;
        let (cst, craw) = match Self::query(&hid, tid, 0x07, 0x84, diag) {
            Some(v) => v,
            None => return (Some(status), Some(level), None),
        };
        let charging = if cst == STATUS_OK { craw.unwrap_or(0) != 0 } else { false };
        (Some(status), Some(level), Some(charging))
    }

    fn poll_group(
        &mut self,
        gkey: (u16, &str),
        ifaces: &[Collection],
        pref_tid: Option<u8>,
    ) -> (Option<u32>, Option<u8>, Option<bool>) {
        let cache_key = (gkey.0, gkey.1.to_string());
        if let Some(cand) = self.cache.get(&cache_key) {
            let res = Self::read(&cand.path, cand.tid, &mut self.diag);
            match res.0 {
                Some(STATUS_OK) | Some(STATUS_TIMEOUT) | Some(STATUS_FOREIGN) => return res,
                _ => {
                    self.cache.remove(&cache_key);
                }
            }
        }

        let want = keyboard_iface(gkey.0);
        let mut sorted: Vec<&Collection> = ifaces.iter().collect();
        sorted.sort_by_key(|d| {
            let iface = if d.interface < 0 { 99 } else { d.interface };
            (
                if Some(iface) == want { 0 } else { 1 },
                if d.usage_page == 0x0001 || d.usage_page == 0xFF00 { 0 } else { 1 },
                iface,
            )
        });

        let mut tids: Vec<u8> = pref_tid.into_iter().collect();
        for t in TRANSACTION_IDS {
            if !tids.contains(&t) {
                tids.push(t);
            }
        }

        let now = Instant::now();
        let mut timeout_hit = None;
        for d in sorted {
            if self.dead.get(&d.path).is_some_and(|at| *at > now) {
                continue;
            }
            self.diag.push(format!(
                "  iface={} usage={:04x}:{:04x}",
                d.interface, d.usage_page, d.usage
            ));
            let mut answered = false;
            for &tid in &tids {
                let (status, level, charging) = Self::read(&d.path, tid, &mut self.diag);
                let Some(status) = status else {
                    break; // the interface rejects feature reports; next one
                };
                answered = true;
                if status == STATUS_OK {
                    self.cache
                        .insert(cache_key.clone(), Cand { path: d.path.clone(), tid });
                    return (Some(status), level, charging);
                }
                if status == STATUS_TIMEOUT {
                    // receiver present, device off or asleep
                    self.cache
                        .insert(cache_key.clone(), Cand { path: d.path.clone(), tid });
                    timeout_hit = Some((Some(status), None, None));
                    break;
                }
                if status == STATUS_FOREIGN {
                    // This is the collection that takes Razer commands; the
                    // remaining combinations would only cost a second each.
                    self.cache
                        .insert(cache_key.clone(), Cand { path: d.path.clone(), tid });
                    return (Some(status), None, None);
                }
            }
            if !answered {
                self.dead.insert(d.path.clone(), now + DEAD_FOR);
            }
        }
        timeout_hit.unwrap_or((None, None, None))
    }
}

impl Provider for Razer {
    fn name(&self) -> &'static str {
        "razer"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let out = self.poll_devices();
        // One icon for a mouse on its cable while its receiver stays plugged
        // in: a greyed copy of the last level goes away when another pid of
        // the same model answered in this poll.
        let models: Vec<&str> = KNOWN.iter().map(|(_, n, _)| *n).collect();
        let mut live: HashMap<String, Vec<String>> = HashMap::new();
        for d in &out {
            if d.online && models.contains(&d.name.as_str()) {
                let pid_part = d.key.split(':').nth(1).unwrap_or("").to_string();
                live.entry(d.name.clone()).or_default().push(pid_part);
            }
        }
        out.into_iter()
            .filter(|d| {
                d.online || {
                    let own = d.key.split(':').nth(1).unwrap_or("").to_string();
                    !live
                        .get(&d.name)
                        .map(|pids| pids.iter().any(|p| *p != own))
                        .unwrap_or(false)
                }
            })
            .collect()
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }
}

impl Razer {
    fn poll_devices(&mut self) -> Vec<Device> {
        let infos = hid::enumerate_with_product(RAZER_VID);
        let mut out = Vec::new();

        // group by (pid, serial)
        let mut groups: HashMap<(u16, String), Vec<Collection>> = HashMap::new();
        for d in infos {
            groups.entry((d.pid, d.serial.clone())).or_default().push(d);
        }
        // Synapse's re-parented virtual children carry no serial and would
        // look like a second, always-silent device; attach them to the one
        // real device of the same pid when there is exactly one.
        let named: HashMap<u16, Vec<String>> = groups
            .keys()
            .filter(|(_, s)| !s.is_empty())
            .fold(HashMap::new(), |mut acc, (pid, s)| {
                acc.entry(*pid).or_default().push(s.clone());
                acc
            });
        for (pid, serial) in groups.keys().cloned().collect::<Vec<_>>() {
            if serial.is_empty() && named.get(&pid).is_some_and(|v| v.len() == 1) {
                if let Some(mut ifaces) = groups.remove(&(pid, serial)) {
                    groups
                        .get_mut(&(pid, named[&pid][0].clone()))
                        .unwrap()
                        .append(&mut ifaces);
                }
            }
        }

        for ((pid, serial), ifaces) in groups {
            let (name, pref_tid) = match known_of(pid) {
                Some((n, t)) => (n.to_string(), Some(t)),
                None => (
                    ifaces
                        .first()
                        .map(|d| d.product.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&format!("Razer {pid:04x}"))
                        .to_string(),
                    None,
                ),
            };
            let key = format!("razer:{pid:04x}:{serial}");
            let lower = name.to_ascii_lowercase();

            if pid == 0x052E {
                self.diag.push("  跳过：2020 充电线（电量在接收器 0528 上）".into());
                continue;
            }
            if pid == 0x053A {
                self.diag.push("  跳过：由 barracuda 协议读取".into());
                continue;
            }
            if pid == 0x0528 {
                self.diag.push("  跳过：2020 耳机走专属协议，本版未移植".into());
                continue;
            }
            if !maybe_wireless(pid, &name) {
                self.diag.push(format!("[Razer] {name} pid={pid:04x}：非已知无线设备，跳过"));
                continue;
            }
            self.diag
                .push(format!("[Razer] {name} pid={pid:04x}，接口数 {}", ifaces.len()));

            let is_headset = lower.contains("blackshark");
            let kind = if keyboard_iface(pid).is_some() {
                Kind::Keyboard
            } else if is_headset {
                Kind::Headset
            } else {
                Kind::Mouse
            };

            let st = self.poll_group((pid, &serial), &ifaces, pref_tid);
            let answered = matches!(st.0, Some(STATUS_OK));
            if !answered {
                let reason = match st.0 {
                    None => "无回复".to_string(),
                    Some(STATUS_FOREIGN) => "仅收到其他程序的回复".to_string(),
                    Some(s) => format!("状态 {s:02x}"),
                };
                if self.failing.get(&key).map(|r| r != &reason).unwrap_or(true) {
                    self.failing.insert(key.clone(), reason.clone());
                    self.diag.push(format!("  {name}：读取失败（{reason}）"));
                }
                // A mouse that fell asleep keeps its last value greyed for a
                // while (headsets disappear right away, as in Python).
                if !is_headset {
                    if let Some((level, charging, at)) = self.last.get(&key) {
                        if at.elapsed() < ASLEEP_KEEP {
                            out.push(Device {
                                key: key.clone(),
                                name: name.clone(),
                                level: *level,
                                charging: *charging,
                                online: false,
                                kind,
                                source: Source::Hid,
                                stale: true,
                                approx: String::new(),
                            });
                        } else {
                            self.last.remove(&key);
                        }
                    }
                }
                continue;
            }
            if self.failing.remove(&key).is_some() {
                self.diag.push(format!("  {name}：恢复应答"));
            }
            let (_, level, charging) = st;
            if let Some(level) = level {
                self.last
                    .insert(key.clone(), (level, charging.unwrap_or(false), Instant::now()));
            }
            out.push(Device {
                key,
                name,
                level: level.unwrap_or(0),
                charging: charging.unwrap_or(false),
                online: true,
                kind,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            });
        }
        out
    }
}
