//! MCHOSE wireless mice: three different exchanges behind three usb ids.
//!
//! * 0x5253 (and 0x3837, the newer id the reference driver treats the same):
//!   the RealTek family from alexfrih/mchose-linux - inverted feature reports
//!   on the 0xFF01 collection, status on report ids 0x11 (20 bytes) and 0x12
//!   (64 bytes). Measured on an M7 Ultra (5.2.7.0): the receiver only answers
//!   while the mouse is awake, and one request per read is what works.
//! * 0xA8A5:2255, the G7 on a YJX-CHIP: a 65-byte output report, an AA 30
//!   input report back (issue #8, confirmed on @kek353's hardware).
//! * 0x2023, the first-generation A5 Pro Max (F013/F015/F019): a third
//!   exchange from z750sasr/mchose-a5-pro-max-web-driver, confirmed on
//!   @Pekish992's unit (#149) - route 2 / 0x83 feature report on 0xFFFF.
//!
//! One icon per device: the dongle and the cable of the same mouse share a
//! key, and the source that reports charging wins.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};

const VIDS: &[u16] = &[0x5253, 0x3837, 0xA8A5, 0x2023];

const MEASURED_VID: u16 = 0x5253;

/// model ids seen in the 0x06 reply. The receiver's own pid does not identify
/// the mouse: 0x1020 is used by the M7 Ultra and by the L7 Pro.
const MODEL_NAMES: &[(u16, &str)] = &[(0x0031, "MCHOSE M7 Ultra")];

const CONFIG_PAGE: u16 = 0xFF01;
const SHORT_REPORT: u8 = 0x11;
const LONG_REPORT: u8 = 0x12;
const CMD_STATUS: u8 = 0x06;

/// The status read is documented on the short report and was captured there on
/// the M7 Ultra, so it is tried first (21 bytes on the wire instead of 65);
/// the long report is the fallback channel.
const CHANNELS: &[(u8, usize)] = &[(SHORT_REPORT, 20), (LONG_REPORT, 64)];

/// Re-ask before every read: one request followed by repeated reads only ever
/// returns the request itself. An awake mouse answers within a couple of
/// exchanges; a sleeping one answers nothing, so a long budget only slows the
/// poll down.
const ATTEMPTS: u32 = 4;
const ATTEMPT_GAP: Duration = Duration::from_millis(120);

/// How long a silent mouse keeps its greyed icon before it is hidden. A
/// receiver cannot tell a switched-off mouse from a sleeping one (the idle
/// timer is the mouse's), so a silent mouse is a normal state.
const ASLEEP_KEEP: Duration = Duration::from_secs(300);

// ---- the G7: YJX-CHIP, a protocol from @kek353's monitor and issue #8 ----
const G7_VID: u16 = 0xA8A5;
const G7_PID: u16 = 0x2255;
const G7_REQUEST: [u8; 65] = [
    0x00, 0x55, 0x30, 0xA5, 0x0B, 0x2E, 0x01, 0x01, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const G7_READS: u32 = 25; // a bounded read loop, ~0.5 s at 20 ms a read
const G7_READ_GAP: Duration = Duration::from_millis(20);

// ---- the first-generation A5 Pro Max: the community web driver's exchange ----
const A5_VID: u16 = 0x2023;
const A5_PIDS: &[u16] = &[0xF013, 0xF015, 0xF019];
const A5_USAGE_PAGE: u16 = 0xFFFF;
const A5_REPORT_ID: u8 = 0x00;
const A5_PAGE: u8 = 0x00;
const A5_CMD_BATTERY: u8 = 0x83;
const A5_ROUTE: u8 = 0x02; // 2 = mouse-level commands
const A5_LEN: u8 = 2; // the request's own length announcement
const A5_READS: u32 = 8; // the reference's bounded response loop
const A5_RESEND_AT: u32 = 3; // it re-sends once per loop
const A5_WRITE_PAUSE: Duration = Duration::from_millis(34);
const A5_READ_GAP: Duration = Duration::from_millis(30);

fn invert(data: &[u8]) -> Vec<u8> {
    data.iter().map(|b| b ^ 0xFF).collect()
}

/// A request frame: report id, then cmd and a zero tail, all payload bytes
/// inverted - a zero tail goes on the wire as FF FF FF.
fn make_request(cmd: u8, report: u8, length: usize) -> Vec<u8> {
    let mut body = vec![cmd];
    body.resize(length, 0);
    let mut out = vec![report];
    out.extend(invert(&body));
    out
}

/// (level, charging, model, flags) from a status reply, or None if it is not
/// one. The same buffer answers with all zeros, or with the request echoed
/// back, between real answers, so a reply counts only when it echoes
/// cmd ^ 0xFF *and* its payload carries a MCHOSE vid *and* the level is in
/// range.
fn parse_status(resp: &[u8]) -> Option<(u8, bool, u16, u8)> {
    if resp.len() < 13 {
        return None;
    }
    if resp[0] != SHORT_REPORT && resp[0] != LONG_REPORT {
        return None;
    }
    if resp[1] != CMD_STATUS ^ 0xFF {
        return None;
    }
    let pay = invert(&resp[2..]);
    if pay.len() < 11 {
        return None;
    }
    let vid = u16::from_le_bytes([pay[0], pay[1]]);
    if vid != 0x5253 && vid != 0x3837 {
        return None;
    }
    let model = u16::from_le_bytes([pay[2], pay[3]]);
    let level = pay[9];
    if level > 100 {
        return None;
    }
    Some((level, pay[10] != 0, model, pay[8]))
}

/// (level, charging) from a G7 reply, or None. Only the two-byte AA 30 header
/// is relied on - byte 3 differs between the dongle and the cable captures -
/// and the same pid answers either way, which keeps one icon. An out-of-range
/// level is refused rather than reported as a made-up number.
fn parse_g7(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() <= 9 {
        return None;
    }
    if resp[0] != 0xAA || resp[1] != 0x30 {
        return None;
    }
    let level = resp[8];
    if level > 100 {
        return None;
    }
    Some((level, resp[9] != 0))
}

/// The A5's request: its report id 0, then route 2 / length 2 / page 0 / 0x83.
fn make_a5_request() -> Vec<u8> {
    let mut frame = vec![0x00, 0x00, 0x00, A5_ROUTE, A5_LEN, A5_PAGE, A5_CMD_BATTERY];
    frame.resize(65, 0);
    frame
}

/// (level, charging) from the A5's reply, or None. The reply starts with the
/// 0xA1 marker (the report id may sit in front of it) and echoes page and
/// command; charging is byte 6, the level byte 7, clamped to 100 the way the
/// reference clamps it.
fn parse_a5(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() < 9 {
        return None;
    }
    let at = if resp[0] == 0xA1 {
        0
    } else if resp[1] == 0xA1 {
        1
    } else {
        return None;
    };
    if resp.len() < at + 8 {
        return None;
    }
    if resp[at + 4] != A5_PAGE || resp[at + 5] != A5_CMD_BATTERY {
        return None;
    }
    Some((resp[at + 7].min(100), resp[at + 6] != 0))
}

/// One icon per device. Only the family measured here keeps the plain
/// "mchose" key, so an existing icon does not move; anything else gets a key
/// of its own, which keeps two MCHOSE devices on one machine off one icon.
fn device_key(vid: u16) -> String {
    if vid == MEASURED_VID {
        "mchose".into()
    } else {
        format!("mchose:{vid:04x}")
    }
}

pub struct Mchose {
    diag: Vec<String>,
    last: BTreeMap<String, (u8, bool, Instant)>,
    names: BTreeMap<String, String>,
    models: BTreeMap<String, u16>,
}

impl Default for Mchose {
    fn default() -> Self {
        Mchose {
            diag: Vec::new(),
            last: BTreeMap::new(),
            names: BTreeMap::new(),
            models: BTreeMap::new(),
        }
    }
}

impl Mchose {
    /// The RealTek family: re-ask before every read, on both report ids.
    fn read_family(&mut self, c: &Collection) -> Option<(u8, bool, u16)> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        for (report, length) in CHANNELS {
            let req = make_request(CMD_STATUS, *report, *length);
            for attempt in 1..=ATTEMPTS {
                if !hid.set_feature(&req) {
                    self.diag
                        .push(format!("    report {report:#04x} 上的 set_feature 被拒"));
                    break;
                }
                std::thread::sleep(ATTEMPT_GAP);
                let Some(resp) = hid.get_feature_report(*report, length + 1) else {
                    continue; // the receiver answers with "read error" between values
                };
                if let Some((level, charging, model, _flags)) = parse_status(&resp) {
                    self.diag.push(format!(
                        "    report {report:#04x} 第 {attempt} 次应答：{level}%{}",
                        if charging { "（充电中）" } else { "" }
                    ));
                    return Some((level, charging, model));
                }
            }
            self.diag
                .push(format!("    report {report:#04x} 上 0x06 无有效应答"));
        }
        None
    }

    /// The G7's own protocol: one output report, then wait for an AA 30 input
    /// report in a bounded, non-spinning loop.
    fn read_g7(&mut self, c: &Collection) -> Option<(u8, bool)> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        if !hid.write(&G7_REQUEST) {
            self.diag.push("    G7 写入失败".into());
            return None;
        }
        for _ in 0..G7_READS {
            std::thread::sleep(G7_READ_GAP);
            if let Some(resp) = hid.read(5) {
                if let Some(found) = parse_g7(&resp) {
                    return Some(found);
                }
            }
        }
        self.diag.push("    G7 无 AA 30 应答".into());
        None
    }

    /// The A5's feature-report exchange, run as the reference runs it: write
    /// once, wait, then read back up to eight times with one re-send in the
    /// middle. Silent means the mouse is asleep.
    fn read_a5(&mut self, c: &Collection) -> Option<(u8, bool)> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        let req = make_a5_request();
        if !hid.set_feature(&req) {
            self.diag.push("    A5 set_feature 被拒".into());
            return None;
        }
        std::thread::sleep(A5_WRITE_PAUSE);
        for attempt in 1..=A5_READS {
            if attempt == A5_RESEND_AT && !hid.set_feature(&req) {
                self.diag.push("    A5 重发被拒".into());
                return None;
            }
            if attempt == A5_RESEND_AT {
                std::thread::sleep(A5_WRITE_PAUSE);
            }
            if let Some(resp) = hid.get_feature_report(A5_REPORT_ID, 65) {
                if let Some(found) = parse_a5(&resp) {
                    return Some(found);
                }
            }
            std::thread::sleep(A5_READ_GAP);
        }
        self.diag.push("    A5 无 A1 应答（鼠标睡眠？）".into());
        None
    }

    fn display_name(&self, key: &str, fallback: &str) -> String {
        if let Some(model) = self.models.get(key) {
            if let Some((_, name)) = MODEL_NAMES.iter().find(|(m, _)| m == model) {
                return name.to_string();
            }
        }
        let product = self.names.get(key).map(|s| s.trim().to_string()).unwrap_or_default();
        if !product.is_empty() {
            return product;
        }
        if let Some(model) = self.models.get(key) {
            return format!("MCHOSE mouse (0x{model:04x})");
        }
        if fallback.is_empty() {
            "MCHOSE mouse".into()
        } else {
            fallback.to_string()
        }
    }
}

impl crate::provider::Provider for Mchose {
    fn name(&self) -> &'static str {
        "mchose"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let mut infos: Vec<Collection> = Vec::new();
        for vid in VIDS {
            infos.extend(hid::enumerate(*vid));
        }
        if infos.is_empty() {
            return Vec::new();
        }

        // Group the collections of one receiver (or one mouse) together, per
        // usb id: a G7 and an M7 Ultra on one machine are two devices.
        let mut groups: BTreeMap<(u16, u16), Vec<&Collection>> = BTreeMap::new();
        for c in &infos {
            groups.entry((c.vid, c.pid)).or_default().push(c);
        }

        let mut found: BTreeMap<String, Vec<(u8, bool, u16)>> = BTreeMap::new();
        for ((vid, pid), ifaces) in &groups {
            let key = device_key(*vid);
            let product = ifaces.first().map(|c| c.product.clone()).unwrap_or_default();
            if !product.is_empty() {
                self.names.insert(key.clone(), product.clone());
            }
            if *vid == G7_VID && *pid != G7_PID {
                // 0xA8A5 is a chip maker's vendor id, not a model: other
                // devices can sit behind it. Nothing is written to a device
                // that is not the G7 - not even a collection scan.
                self.diag.push(format!(
                    "[MCHOSE] vid={vid:04x} pid={pid:04x} '{product}'：不是 G7，不碰"
                ));
                continue;
            }
            if *vid == A5_VID && !A5_PIDS.contains(pid) {
                // Only the three A5 Pro Max identities are claimed.
                self.diag.push(format!(
                    "[MCHOSE] vid={vid:04x} pid={pid:04x} '{product}'：不是 A5 Pro Max，不碰"
                ));
                continue;
            }
            let mut cols: Vec<&&Collection> = ifaces
                .iter()
                .filter(|c| c.usage_page >= 0xFF00)
                .collect();
            if *vid == G7_VID {
                // The G7 answers on 0xFF01 only; the other vendor collections
                // are left alone.
                cols.retain(|c| c.usage_page == CONFIG_PAGE);
            } else if *vid == A5_VID {
                // The A5 reference opens its 0xFFFF page only; 0xFFA0 next to
                // it is never where the answer comes from.
                cols.retain(|c| c.usage_page == A5_USAGE_PAGE);
            } else {
                // The configuration collection first; 0xFF0B is dead on the
                // M7 Ultra.
                cols.sort_by_key(|c| (c.usage_page != CONFIG_PAGE, c.usage != 1));
            }
            if cols.is_empty() {
                self.diag
                    .push(format!("[MCHOSE] vid={vid:04x} pid={pid:04x}：无厂商集合"));
                continue;
            }
            for c in cols {
                self.diag.push(format!(
                    "[MCHOSE] vid={vid:04x} pid={pid:04x} '{product}' iface={} usage={:04x}:{:04x}",
                    c.interface, c.usage_page, c.usage
                ));
                let got = if *vid == G7_VID {
                    self.read_g7(c).map(|(l, chg)| (l, chg, 0))
                } else if *vid == A5_VID {
                    self.read_a5(c).map(|(l, chg)| (l, chg, 0))
                } else {
                    self.read_family(c)
                };
                if let Some((level, charging, model)) = got {
                    if model != 0 {
                        self.models.insert(key.clone(), model);
                    }
                    found.entry(key.clone()).or_default().push((level, charging, *pid));
                    break;
                }
            }
        }

        let mut out: Vec<Device> = Vec::new();
        for (key, readings) in &found {
            // A wired mouse may be silent on the radio: prefer whichever
            // source reports charging, one icon either way.
            let Some(&(level, charging, _)) = readings
                .iter()
                .find(|(_, chg, _)| *chg)
                .or_else(|| readings.first())
            else {
                continue;
            };
            self.diag
                .push(format!("  -> {key}：{level}%{}", if charging { "（充电中）" } else { "" }));
            self.last.insert(key.clone(), (level, charging, Instant::now()));
            let name = self.display_name(key, "");
            out.push(Device {
                key: key.clone(),
                name,
                level,
                charging,
                online: true,
                kind: Kind::Mouse,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            });
        }

        // Silent: keep the last value greyed out for a while, then hide it.
        let now = Instant::now();
        for (key, (level, charging, t)) in &self.last {
            if found.contains_key(key) || now.duration_since(*t) >= ASLEEP_KEEP {
                continue;
            }
            let name = self.display_name(key, "");
            out.push(Device {
                key: key.clone(),
                name,
                level: *level,
                charging: *charging,
                online: false,
                kind: Kind::Mouse,
                source: Source::Hid,
                stale: true,
                approx: String::new(),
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
    fn family_request_is_inverted() {
        let req = make_request(0x06, LONG_REPORT, 64);
        assert_eq!(req[0], 0x12);
        assert_eq!(req[1], !(0x06u8)); // cmd ^ 0xFF on the wire
        assert_eq!(req[2], 0xFF); // the zero tail, inverted
        assert_eq!(req.len(), 65);
    }

    #[test]
    fn family_reply_round_trip() {
        let mut pay = vec![0u8; 11];
        pay[0..2].copy_from_slice(&0x5253u16.to_le_bytes());
        pay[2..4].copy_from_slice(&0x0031u16.to_le_bytes());
        pay[8] = 0x09; // radio link state
        pay[9] = 76;
        pay[10] = 0;
        let mut resp = vec![LONG_REPORT, CMD_STATUS ^ 0xFF];
        resp.extend(invert(&pay));
        assert_eq!(parse_status(&resp), Some((76, false, 0x0031, 0x09)));
    }

    #[test]
    fn family_rejects_zeroes_and_echoes() {
        // A sleeping mouse: all zeros between the id and the echo. Inverting
        // them gives a 0xFFFF vid, which is refused.
        let mut zeros = vec![LONG_REPORT, CMD_STATUS ^ 0xFF];
        zeros.resize(20, 0x00);
        assert_eq!(parse_status(&zeros), None);
        // The request echoed back: the payload is the inverted cmd, so the
        // decoded vid is 0x0906 - refused.
        let mut echo = vec![SHORT_REPORT, CMD_STATUS ^ 0xFF];
        echo.extend(invert(&[CMD_STATUS]));
        echo.resize(21, 0xFF);
        assert_eq!(parse_status(&echo), None);
    }

    #[test]
    fn g7_reply_layouts() {
        // The two captures from issue #8, dongle and cable.
        let dongle = [0xAA, 0x30, 0xA5, 0x0B, 0x0A, 0x01, 0x01, 0x01, 0x2E, 0x00, 0x00, 0x00];
        assert_eq!(parse_g7(&dongle), Some((46, false)));
        let cable = [0xAA, 0x30, 0xA5, 0x3C, 0x0A, 0x01, 0x01, 0x01, 0x2E, 0x01, 0x00, 0x00];
        assert_eq!(parse_g7(&cable), Some((46, true)));
        // A wrong header or an out-of-range level is refused.
        assert_eq!(parse_g7(&[0xAB, 0x30, 0, 0, 0, 0, 0, 0, 50, 0]), None);
        assert_eq!(parse_g7(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0, 200, 0]), None);
    }

    #[test]
    fn a5_reply_layouts() {
        // Without a report id prefix (Linux shape) ...
        let bare = [0xA1, 0x00, 0x00, 0x00, 0x00, 0x83, 0x01, 0x19, 0x00];
        assert_eq!(parse_a5(&bare), Some((25, true)));
        // ... and with one in front (Windows shape).
        let mut ided = vec![0x00u8];
        ided.extend_from_slice(&bare);
        assert_eq!(parse_a5(&ided), Some((25, true)));
        // Wrong page/command echo is refused; the level is clamped to 100.
        assert_eq!(parse_a5(&[0xA1, 0, 0, 0, 0x01, 0x83, 0, 25, 0]), None);
        assert_eq!(parse_a5(&[0xA1, 0, 0, 0, 0x00, 0x83, 0, 0xFF, 0]), Some((100, false)));
    }

    #[test]
    fn device_key_splits_vendors() {
        assert_eq!(device_key(0x5253), "mchose");
        assert_eq!(device_key(0x3837), "mchose:3837");
        assert_eq!(device_key(0xA8A5), "mchose:a8a5");
    }
}
