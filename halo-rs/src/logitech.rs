//! Logitech, over HID++ 2.0 with a HID++ 1.0 register fallback.
//!
//! One receiver can carry up to six paired devices (indexes 1..6), and a
//! cabled device answers on index 0xFF. The battery comes from whichever
//! feature the device has:
//!
//!   0x1004  UNIFIED_BATTERY   percentage + charging state (or a coarse level)
//!   0x1000  BATTERY_STATUS    percentage + charging state (mice, older)
//!   0x1001  BATTERY_VOLTAGE   millivolts, mapped through Solaar's Li-ion curve
//!   0x1F20  ADC_MEASUREMENT   headsets: the same, plus "is it connected"
//!
//! A device without a feature table (HID++ 1.0) answers the old registers
//! instead: 0x0D (charge + status nibble), then 0x07 (discrete level 7..1).
//! Registers are only ever read.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const LOGITECH_VID: u16 = 0x046D;

const TIMEOUT_MS: u64 = 600;
/// A dozing radio takes up to ~0.5 s to answer the very first request.
const PING_TIMEOUT_MS: u64 = 2000;
/// How long a silent device keeps its greyed-out row, in seconds.
const ASLEEP_KEEP: Duration = Duration::from_secs(300);

const F_INFO: u16 = 0x0003;
const F_NAME: u16 = 0x0005;
const F_UNIFIED: u16 = 0x1004;
const F_STATUS: u16 = 0x1000;
const F_VOLTAGE: u16 = 0x1001;
const F_ADC: u16 = 0x1F20;
const BATTERY_FEATURES: [u16; 4] = [F_UNIFIED, F_STATUS, F_VOLTAGE, F_ADC];

/// HID++ 1.0 battery registers (Solaar's hidpp10).
const REG_CHARGE: u8 = 0x0D;
const REG_STATUS: u8 = 0x07;

const ERR_OLD_PROTOCOL: u8 = 0x01;
const ERR_CONNECT_FAIL: u8 = 0x04;
const ERR_EMPTY_SLOT: u8 = 0x08;
const ERR_UNREACHABLE: u8 = 0x09;

/// Our "software id" marks the replies to our own requests. It changes with
/// each request, so a late reply to an earlier one never matches.
const SWIDS: [u8; 6] = [0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F];

/// Receiver product ids, from Solaar's base_usb.py.
const RECEIVERS: [u16; 23] = [
    0xC548, // Bolt
    0xC52B, 0xC532, // Unifying
    0xC52F, 0xC518, 0xC51A, 0xC51B, 0xC521, 0xC525, 0xC526, // Nano
    0xC52E, 0xC531, 0xC534, 0xC535, 0xC537, 0xC539, 0xC53A, 0xC53D, 0xC53F, 0xC541, // Lightspeed
    0xC545, 0xC547, 0xC54D,
];

/// Headsets with HID++ battery (0x1F20), from HeadsetControl's device list.
const HEADSETS: [(u16, &str); 14] = [
    (0x0A66, "Logitech G533"),
    (0x0AC4, "Logitech G535"),
    (0x0A5C, "Logitech G633"),
    (0x0A89, "Logitech G635"),
    (0x0A5B, "Logitech G933"),
    (0x0A87, "Logitech G935"),
    (0x0AB5, "Logitech G733"),
    (0x0AFE, "Logitech G733"),
    (0x0B1F, "Logitech G733"),
    (0x0AA7, "Logitech G PRO"),
    (0x0AAA, "Logitech G PRO X"),
    (0x0ABA, "Logitech G PRO X"),
    (0x0AFB, "Logitech G PRO X 2"),
    (0x0AFC, "Logitech G PRO X 2"),
];

/// Li-ion discharge curve used by Solaar, mV -> %.
const VOLTAGE_CURVE: [(u16, u8); 13] = [
    (4186, 100),
    (4067, 90),
    (3989, 80),
    (3922, 70),
    (3859, 60),
    (3811, 50),
    (3778, 40),
    (3751, 30),
    (3717, 20),
    (3671, 10),
    (3646, 5),
    (3579, 2),
    (3500, 0),
];

fn is_receiver(pid: u16) -> bool {
    RECEIVERS.contains(&pid)
}

fn headset_name(pid: u16) -> Option<&'static str> {
    HEADSETS.iter().find(|(p, _)| *p == pid).map(|(_, n)| *n)
}

/// 0x0005 device type -> pictogram.
fn kind_of(code: u8) -> Kind {
    match code {
        0 | 2 => Kind::Keyboard,
        3 | 4 | 5 => Kind::Mouse,
        _ => Kind::Other,
    }
}

fn voltage_to_percent(mv: u16) -> u8 {
    if mv >= VOLTAGE_CURVE[0].0 {
        return 100;
    }
    for pair in VOLTAGE_CURVE.windows(2) {
        let (hi_mv, hi_p) = pair[0];
        let (lo_mv, lo_p) = pair[1];
        if mv >= lo_mv {
            let span = (hi_mv - lo_mv) as i32;
            let delta = (mv - lo_mv) as i32;
            let level = lo_p as i32 + delta * (hi_p as i32 - lo_p as i32) / span.max(1);
            return level.clamp(0, 100) as u8;
        }
    }
    0
}

/// The coarse levels both 0x1004 and register 0x07 use.
fn approx_word(code: u8) -> Option<(u8, &'static str)> {
    match code {
        8 => Some((90, "满")),
        7 => Some((90, "满")),
        5 => Some((50, "良好")),
        4 => Some((50, "良好")),
        3 => Some((20, "偏低")),
        2 => Some((20, "偏低")),
        1 => Some((5, "极低")),
        _ => None,
    }
}

/// (level, on the charger, approximate text) from a battery reply's params.
fn parse_battery(feature: u16, p: &[u8]) -> (Option<u8>, bool, String) {
    let at = |i: usize| p.get(i).copied().unwrap_or(0);
    match feature {
        F_UNIFIED => {
            let charging = matches!(at(2), 1..=4);
            if at(0) > 0 && at(0) <= 100 {
                return (Some(at(0)), charging, String::new());
            }
            if at(0) == 0 {
                if let Some((level, word)) = approx_word(at(1)) {
                    return (Some(level), charging, format!("约 {level}%（{word}）"));
                }
            }
            (None, false, String::new())
        }
        F_STATUS => {
            let level = if at(0) > 0 && at(0) <= 100 { Some(at(0)) } else { None };
            (level, matches!(at(2), 1..=4), String::new())
        }
        F_VOLTAGE | F_ADC => {
            let mv = ((at(0) as u16) << 8) | at(1) as u16;
            if feature == F_ADC && at(2) & 0x01 == 0 {
                return (None, false, String::new()); // headset not connected
            }
            if mv < 2500 {
                return (None, false, String::new()); // not a battery voltage
            }
            let charging = if feature == F_VOLTAGE {
                at(2) & 0x80 != 0
            } else {
                at(2) & 0x02 != 0
            };
            (Some(voltage_to_percent(mv)), charging, String::new())
        }
        _ => (None, false, String::new()),
    }
}

/// (level, charging, approximate text) from a HID++ 1.0 battery register.
fn parse_register_battery(reg: u8, p: &[u8]) -> (Option<u8>, bool, String) {
    let at = |i: usize| p.get(i).copied().unwrap_or(0);
    match reg {
        REG_CHARGE => {
            let charge = at(0);
            if charge == 0 || charge > 100 {
                return (None, false, String::new());
            }
            let status = at(2) & 0xF0;
            (Some(charge), status == 0x50 || status == 0x90, String::new())
        }
        REG_STATUS => {
            let charging = at(1) & 0x21 == 0x21 || at(1) & 0x22 == 0x22;
            match approx_word(at(0)) {
                Some((level, word)) => (Some(level), charging, format!("约 {level}%（{word}）")),
                None => (None, charging, String::new()),
            }
        }
        _ => (None, false, String::new()),
    }
}

/// The two HID++ collections of one receiver, cabled device or headset dongle.
struct Channel {
    long: Hid,
    short: Option<Hid>,
    swid: usize,
    error_code: Option<u8>,
}

enum Reply {
    Ok(Vec<u8>),
    Err(u8),
}

impl Channel {
    fn open(short: Option<&Collection>, long: &Collection) -> Option<Channel> {
        let long_dev = Hid::open(&long.path, long.input_len, long.output_len)?;
        let short_dev = short.and_then(|c| Hid::open(&c.path, c.input_len, c.output_len));
        Some(Channel {
            long: long_dev,
            short: short_dev,
            swid: 0,
            error_code: None,
        })
    }

    /// Params of the reply, or None on an error reply (`error_code` set) or a
    /// timeout.
    fn request(&mut self, idx: u8, feat: u8, func: u8, params: &[u8], timeout_ms: u64) -> Option<Vec<u8>> {
        self.error_code = None;
        self.swid = (self.swid + 1) % SWIDS.len();
        let fn_byte = (func << 4) | SWIDS[self.swid];
        let mut frame = vec![0x11, idx, feat, fn_byte];
        frame.extend_from_slice(params);
        frame.resize(20, 0);
        if !self.long.write(&frame) {
            return None;
        }

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let reply = loop {
            if Instant::now() >= deadline {
                break None;
            }
            let mut found = None;
            for dev in std::iter::once(&self.long).chain(self.short.as_ref()) {
                let Some(r) = dev.read(6) else { continue };
                if r.len() < 4 || r[1] != idx {
                    continue;
                }
                // An error reply names the feature and the function it answers;
                // G HUB uses the same receiver, so both must match our request.
                if (r[2] == 0x8F || r[2] == 0xFF) && r.len() >= 6 && r[3] == feat && r[4] == fn_byte {
                    found = Some(Reply::Err(r[5]));
                    break;
                }
                if r[2] == feat && r[3] == fn_byte {
                    let mut data = r[4..].to_vec();
                    data.resize(20, 0);
                    found = Some(Reply::Ok(data));
                    break;
                }
            }
            if found.is_some() {
                break found;
            }
        };

        match reply {
            Some(Reply::Ok(data)) => Some(data),
            Some(Reply::Err(code)) => {
                self.error_code = Some(code);
                None
            }
            None => None,
        }
    }

    /// The data of a HID++ 1.0 register read, or None when none arrives.
    fn read_register(&mut self, idx: u8, reg: u8, timeout_ms: u64) -> Option<Vec<u8>> {
        self.error_code = None;
        // Register reads go on the short collection.
        let short = self.short.as_ref()?;
        short.write(&[0x10, idx, 0x81, reg, 0, 0, 0]);

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let reply = loop {
            if Instant::now() >= deadline {
                break None;
            }
            let mut found = None;
            for dev in std::iter::once(&self.long).chain(self.short.as_ref()) {
                let Some(r) = dev.read(6) else { continue };
                if r.len() < 4 || r[1] != idx {
                    continue;
                }
                if (r[2] == 0x8F || r[2] == 0xFF) && r.len() >= 6 && r[3] == 0x81 && r[4] == reg {
                    found = Some(Reply::Err(r[5]));
                    break;
                }
                if r[2] == 0x81 && r[3] == reg {
                    let mut data = r[4..].to_vec();
                    data.resize(20, 0);
                    found = Some(Reply::Ok(data));
                    break;
                }
            }
            if found.is_some() {
                break found;
            }
        };

        match reply {
            Some(Reply::Ok(data)) => Some(data),
            Some(Reply::Err(code)) => {
                self.error_code = Some(code);
                None
            }
            None => None,
        }
    }

    /// Index of a feature on the device; 0 if the device does not have it.
    fn feature_index(&mut self, idx: u8, feature_id: u16) -> u8 {
        let high = (feature_id >> 8) as u8;
        let low = feature_id as u8;
        self.request(idx, 0, 0, &[high, low], TIMEOUT_MS)
            .map(|r| r[0])
            .unwrap_or(0)
    }

    /// (name, kind, unit id); parts it cannot read come back empty.
    fn identity(&mut self, idx: u8) -> (String, Kind, String) {
        let mut name = String::new();
        let mut kind = Kind::Other;
        let mut unit = String::new();

        let fi = self.feature_index(idx, F_NAME);
        if fi != 0 {
            let length = self.request(idx, fi, 0, &[], TIMEOUT_MS).map(|r| r[0]).unwrap_or(0);
            let mut raw: Vec<u8> = Vec::new();
            while raw.len() < length as usize {
                let Some(r) = self.request(idx, fi, 1, &[raw.len() as u8], TIMEOUT_MS) else {
                    break;
                };
                raw.extend_from_slice(&r[..16]);
            }
            let cut = (length as usize).min(raw.len());
            name = String::from_utf8_lossy(&raw[..cut]).trim().to_string();
            if let Some(r) = self.request(idx, fi, 2, &[], TIMEOUT_MS) {
                kind = kind_of(r[0]);
            }
        }

        let fi = self.feature_index(idx, F_INFO);
        if fi != 0 {
            if let Some(r) = self.request(idx, fi, 0, &[], TIMEOUT_MS) {
                if r[1..5].iter().any(|&b| b != 0) {
                    unit = r[1..5].iter().map(|b| format!("{b:02X}")).collect();
                }
            }
        }
        (name, kind, unit)
    }
}

type Slot = (u16, String, u8);

#[derive(Default)]
pub struct Logitech {
    diag: Vec<String>,
    /// slot -> identity, kept so a quiet poll does not re-read the name
    ids: HashMap<Slot, (String, Kind, String)>,
    /// paired slots that stopped answering
    asleep: HashSet<Slot>,
    /// slot -> the key its last reading was filed under
    slot_key: HashMap<Slot, String>,
    /// key -> (last reading, when)
    last: HashMap<String, (Device, Instant)>,
}

impl Logitech {
    /// True if a device in this slot answers. Records why a slot did not.
    fn ping(&mut self, ch: &mut Channel, slot: &Slot) -> bool {
        let idx = slot.2;
        // A paired device that is asleep does not answer at all, which costs the
        // full ping timeout; so a slot that went silent gets the short one until
        // it answers again.
        let timeout = if self.asleep.contains(slot) {
            TIMEOUT_MS
        } else {
            PING_TIMEOUT_MS
        };
        if ch.request(idx, 0, 1, &[], timeout).is_some() {
            self.asleep.remove(slot);
            return true;
        }
        let name = self
            .ids
            .get(slot)
            .map(|(n, _, _)| n.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "已配对设备".into());
        let Some(code) = ch.error_code else {
            self.asleep.insert(slot.clone());
            self.diag.push(format!("  idx={idx} '{name}'：无应答（休眠）"));
            return false;
        };
        self.asleep.remove(slot);
        match code {
            // nothing paired here: forget the old name, a new device can take the slot
            ERR_EMPTY_SLOT => {
                self.ids.remove(slot);
            }
            ERR_UNREACHABLE | ERR_CONNECT_FAIL => {
                self.diag.push(format!("  idx={idx} '{name}'：已关机或超出范围"));
            }
            ERR_OLD_PROTOCOL => {
                self.diag.push(format!("  idx={idx}：HID++ 1.0 设备"));
            }
            other => self.diag.push(format!("  idx={idx}：错误 {other:02x}")),
        }
        false
    }

    fn read(&mut self, ch: &mut Channel, pid: u16, idx: u8, instance: &str, multi: bool) -> Option<Device> {
        let slot: Slot = (pid, instance.to_string(), idx);
        if !self.ping(ch, &slot) {
            if ch.error_code == Some(ERR_OLD_PROTOCOL) {
                // HID++ 1.0: no feature table, but the old battery registers
                let found = self.register_battery(ch, &slot, pid, idx, instance, multi);
                if found.is_none() {
                    self.diag.push(format!("  idx={idx}：没有寄存器作答"));
                }
                return found;
            }
            return None;
        }

        let (mut name, mut kind, unit) = match self.ids.get(&slot) {
            Some(hit) => hit.clone(),
            None => {
                let (name, kind, unit) = ch.identity(idx);
                // Keep it only when the read worked: a device that just woke up
                // can miss a request, and a half-read identity would stick.
                if !name.is_empty() || !unit.is_empty() {
                    self.ids.insert(slot.clone(), (name.clone(), kind, unit.clone()));
                }
                (name, kind, unit)
            }
        };
        if let Some(fallback) = headset_name(pid) {
            if name.is_empty() {
                name = fallback.to_string();
            }
            kind = Kind::Headset;
        }
        if name.is_empty() {
            name = "Logitech 设备".into();
        }

        for feature in BATTERY_FEATURES {
            let fi = ch.feature_index(idx, feature);
            if fi == 0 {
                continue;
            }
            let func = if feature == F_UNIFIED { 1 } else { 0 };
            let Some(r) = ch.request(idx, fi, func, &[], TIMEOUT_MS) else {
                if feature == F_ADC {
                    if let Some(code) = ch.error_code {
                        self.diag
                            .push(format!("  idx={idx} '{name}'：耳机已连接但未激活（{code:02x}）"));
                    }
                }
                continue;
            };
            let (level, charging, approx) = parse_battery(feature, &r);
            if let Some(level) = level {
                return Some(self.finish(
                    &slot, pid, idx, instance, multi, name, kind, level, charging, approx, &unit,
                ));
            }
        }

        // nothing from the 2.0 features: an older device may answer its registers
        let found = self.register_battery(ch, &slot, pid, idx, instance, multi);
        if found.is_none() {
            self.diag.push(format!("  idx={idx} '{name}'：没有电量读数"));
        }
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &mut self,
        slot: &Slot,
        pid: u16,
        idx: u8,
        instance: &str,
        multi: bool,
        name: String,
        kind: Kind,
        level: u8,
        charging: bool,
        approx: String,
        unit: &str,
    ) -> Device {
        // The unit id is stable across receiver and cable and tells identical
        // devices apart; without one, fall back to the receiver slot. Two
        // receivers of the same kind hand out the same unit ids, so the
        // receiver's instance joins the key only when there is more than one.
        let prefix = if multi { format!("{instance}:") } else { String::new() };
        let key = if unit.is_empty() {
            format!("logitech:{prefix}{pid:04x}:{idx}")
        } else {
            format!("logitech:{prefix}{unit}")
        };
        if let Some(old) = self.slot_key.get(slot) {
            if *old != key {
                self.last.remove(old);
            }
        }
        self.slot_key.insert(slot.clone(), key.clone());
        self.diag.push(format!(
            "  idx={idx} '{name}' unit={} {level}%{}{}",
            if unit.is_empty() { "?" } else { unit },
            if charging { "（充电中）" } else { "" },
            if approx.is_empty() { String::new() } else { format!(" {approx}") }
        ));
        Device {
            key,
            name,
            level,
            charging,
            online: true,
            kind,
            source: Source::Hid,
            stale: false,
            approx,
        }
    }

    /// Battery of a HID++ 1.0 device, from the old registers.
    fn register_battery(
        &mut self,
        ch: &mut Channel,
        slot: &Slot,
        pid: u16,
        idx: u8,
        instance: &str,
        multi: bool,
    ) -> Option<Device> {
        for reg in [REG_CHARGE, REG_STATUS] {
            let Some(r) = ch.read_register(idx, reg, TIMEOUT_MS) else {
                continue;
            };
            let (level, charging, approx) = parse_register_battery(reg, &r);
            let Some(level) = level else { continue };
            let name = self
                .ids
                .get(slot)
                .map(|(n, _, _)| n.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Logitech 设备".into());
            return Some(self.finish(
                slot,
                pid,
                idx,
                instance,
                multi,
                name,
                Kind::Other,
                level,
                charging,
                approx,
                "",
            ));
        }
        None
    }
}

/// The HID++ collections of each device, grouped per receiver.
#[derive(Default)]
struct Group {
    short: Option<usize>,
    long: Option<usize>,
}

impl Provider for Logitech {
    fn name(&self) -> &'static str {
        "logitech"
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate_with_product(LOGITECH_VID);
        if infos.is_empty() {
            self.last.clear();
            return Vec::new();
        }

        let mut groups: HashMap<(u16, String), Group> = HashMap::new();
        let mut product_of: HashMap<u16, String> = HashMap::new();
        for (i, c) in infos.iter().enumerate() {
            product_of.entry(c.pid).or_insert_with(|| c.product.clone());
            let key = (c.pid, c.instance());
            if c.usage_page == 0xFF00 && (c.usage == 1 || c.usage == 2) {
                let g = groups.entry(key).or_default();
                if c.usage == 1 {
                    g.short = Some(i);
                } else {
                    g.long = Some(i);
                }
            }
        }
        // A headset has only a long collection, and on a usage pair that is not
        // the usual one; it is used only when no ff00 collection is there.
        for (i, c) in infos.iter().enumerate() {
            if headset_name(c.pid).is_none() {
                continue;
            }
            let usage_pair = if c.pid == 0x0AC4 {
                (0x000C, 0x0001)
            } else {
                (0xFF43, 0x0202)
            };
            if (c.usage_page, c.usage) != usage_pair {
                continue;
            }
            let g = groups.entry((c.pid, c.instance())).or_default();
            if g.long.is_none() {
                g.long = Some(i);
            }
        }

        // more than one receiver of the same product id: the instance joins the key
        let mut per_pid: HashMap<u16, usize> = HashMap::new();
        for (pid, _) in groups.keys() {
            *per_pid.entry(*pid).or_insert(0) += 1;
        }
        let repeats: HashSet<u16> = per_pid
            .into_iter()
            .filter(|(_, n)| *n > 1)
            .map(|(pid, _)| pid)
            .collect();

        let mut found: HashMap<String, Device> = HashMap::new();
        let mut ordered: Vec<_> = groups.into_iter().collect();
        ordered.sort_by(|a, b| (a.0).0.cmp(&(b.0).0).then((a.0).1.cmp(&(b.0).1)));

        for ((pid, instance), g) in ordered {
            let Some(long_idx) = g.long else { continue };
            let short = g.short.map(|i| &infos[i]);
            let long = &infos[long_idx];
            let product = product_of.get(&pid).cloned().unwrap_or_default();
            let receiver = is_receiver(pid) || product.to_ascii_lowercase().contains("receiver");
            self.diag.push(format!(
                "[Logitech] pid={pid:04x} '{product}'{}{}",
                if repeats.contains(&pid) {
                    format!(" instance {instance}")
                } else {
                    String::new()
                },
                if headset_name(pid).is_some() { "（耳机）" } else { "" }
            ));

            let Some(mut ch) = Channel::open(short, long) else {
                self.diag.push("  打开失败".into());
                continue;
            };
            let multi = repeats.contains(&pid);
            let indices: Vec<u8> = if receiver {
                (1..=6).collect()
            } else {
                vec![0xFF]
            };
            for idx in indices {
                if let Some(st) = self.read(&mut ch, pid, idx, &instance, multi) {
                    // the same device on the cable and through the receiver:
                    // charging wins
                    let replace = match found.get(&st.key) {
                        None => true,
                        Some(seen) => st.charging && !seen.charging,
                    };
                    if replace {
                        found.insert(st.key.clone(), st);
                    }
                }
            }
        }

        let now = Instant::now();
        let mut out: Vec<Device> = found.values().cloned().collect();
        for st in &out {
            self.last.insert(st.key.clone(), (st.clone(), now));
        }
        // asleep or switched off: keep the last value greyed out for a while
        for (key, (st, at)) in self.last.clone() {
            if found.contains_key(&key) {
                continue;
            }
            if now.duration_since(at) < ASLEEP_KEEP {
                let mut greyed = st;
                greyed.online = false;
                greyed.stale = true;
                out.push(greyed);
            } else {
                self.last.remove(&key);
            }
        }
        out
    }
}
