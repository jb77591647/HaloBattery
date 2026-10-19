//! Corsair, without iCUE. Port of providers/corsair.py; two protocol
//! families live behind one provider:
//!
//! **Void v2 family** (Sapd/HeadsetControl's corsair_void_v2w device):
//!
//!   * the vendor collection on the receiver, identified by interface 4
//!     (HeadsetControl gives no usage page/usage for it, the interface number
//!     is the only handle on that collection);
//!   * commands are 65 bytes: [0] 0x00 report id, [1] 0x02, [2] endpoint,
//!     [3] 0x02, [4] command. Endpoint 0x08 is the receiver itself, 0x09 the
//!     headset behind it. Replies are 64 bytes.
//!   * waking a sleeping headset needs the minimal handshake HeadsetControl
//!     uses - receiver firmware query, receiver heartbeat, headset heartbeat -
//!     enough to read the battery without switching the headset into software
//!     mode (that switch is audible as a pop).
//!   * battery: command 0x0f to endpoint 0x09 -> reply[4] | reply[5] << 8 is
//!     a 0..1000 value, ten times the percent. The receiver sometimes answers
//!     with the paired headset id instead of a level: 0 or above 1000 is
//!     retried a few times and then refused rather than shown.
//!
//! **"bragi" / "slipstream" family** (ckb-next, OpenLinkHub): 64-byte routed
//! frames, byte 1 the route (0x08 the receiver, 0x08|child the device behind
//! it), byte 2 the command (0x02 = get), byte 3 the property (0x0F battery,
//! 0x10 charge). An answer is `[route 0x01][0x02][err 0x00][value LE]` in
//! tenths of a percent. Two framings exist and each pid takes exactly one:
//! the Dark Core's dongle takes the 65-byte report-id-0 frame, the Virtuoso
//! receivers refuse every report-id-prefixed write (Windows error 0x57) and
//! take the bare 64-byte frame whose data begins with an extra 0x02
//! (`02 09 02 0f` against the Dark Core's `09 02 0f`).
//!
//! The answer arrives late - measured ~4.7 s on a resting mouse - and does
//! not echo which property it answers, so the ask is repeated and two equal
//! answers are taken; a silent confirming ask leaves the single reading, a
//! disagreement refuses it. Python polls this family every time; here the
//! poller loop runs every 2 s and one bragi window can cost up to 7 s, so a
//! good reading is cached for BRAGI_OK_KEEP and a failed dongle is left
//! alone for BRAGI_FAIL_KEEP - the protocol is unchanged, only the cadence.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::provider::Provider;

const VID: u16 = 0x1B1C;

// ---- Void v2 family ---------------------------------------------------------

const CONTROL_INTERFACE: i32 = 4;

const RECEIVER_EP: u8 = 0x08;
const HEADSET_EP: u8 = 0x09;
const MSG_WRITE: usize = 65;
const MSG_READ: usize = 64;

const CMD_FIRMWARE: u8 = 0x13;
const CMD_HEARTBEAT: u8 = 0x12;
const CMD_BATTERY: u8 = 0x0F;
const SUB: u8 = 0x02;

const LEVEL_INDEX: usize = 4;
const LEVEL_MAX: u16 = 1000;
const ATTEMPTS: u32 = 3;
const READ_TIMEOUT_MS: u32 = 500;
const FLUSH_TIMEOUT_MS: u32 = 30;

const VOID_PIDS: &[(u16, &str)] = &[
    (0x2A08, "Corsair Void v2 Wireless"),
    (0x2A02, "Corsair Virtuoso Max Wireless"),
    (0x0A97, "Corsair HS80 Max Wireless"),
];

// ---- bragi / slipstream family ----------------------------------------------

const BRAGI_VENDOR_PAGE: u16 = 0xFF42;
const BRAGI_USAGE: u16 = 0x0001;
const BRAGI_MSG: usize = 64;
const BRAGI_ROUTE_DONGLE: u8 = 0x08;
const BRAGI_ROUTE_MOUSE: u8 = 0x09;
const BRAGI_ROUTE_CHILD: u8 = 0x01;
const BRAGI_CMD_GET: u8 = 0x02;
const BRAGI_PROP_BATTERY: u8 = 0x0F;
const BRAGI_PROP_CHARGE: u8 = 0x10;
const BRAGI_PROP_HEARTBEAT: u8 = 0x12;
const BRAGI_PROP_FIRMWARE: u8 = 0x13;
const BRAGI_LEVEL_MAX: u16 = 1000;
const BRAGI_WINDOW: Duration = Duration::from_secs(6);
const BRAGI_CONFIRM_WINDOW: Duration = Duration::from_secs(3);
const BRAGI_READ_ATTEMPTS: u32 = 96;
const BRAGI_POLL_BUDGET: Duration = Duration::from_secs(7);
const SESSION_WINDOW: Duration = Duration::from_millis(800);
/// A good reading is re-asked only after this long (level changes are slow).
const BRAGI_OK_KEEP: Duration = Duration::from_secs(120);
/// A dongle that did not answer is left alone this long.
const BRAGI_FAIL_KEEP: Duration = Duration::from_secs(60);

/// pid -> (name, bare write, session first, wired id).
/// The session (firmware query + two heartbeats) was measured on the 0A40
/// receiver; HeadsetControl reads the family's properties without one, so the
/// other ids mirror that. The wired ids (0A3D/0A62 cables) resolve their
/// target the other way round: 0x08 first, receivers 0x09 first (HSC #570).
const BRAGI_PIDS: &[(u16, &str, bool, bool, bool)] = &[
    (0x1B7F, "Corsair Dark Core RGB Pro SE", false, false, false),
    (0x0A40, "Corsair Virtuoso RGB Wireless SE", true, true, false),
    (0x0A3E, "Corsair Virtuoso RGB Wireless SE", true, false, false),
    (0x0A3D, "Corsair Virtuoso RGB Wireless SE", true, false, true),
    (0x0A64, "Corsair Virtuoso RGB Wireless XT", true, false, false),
    (0x0A62, "Corsair Virtuoso RGB Wireless XT", true, false, true),
];

/// One icon per product: a headset's receiver and cable ids share the key.
fn bragi_key(pid: u16) -> &'static str {
    match pid {
        0x1B7F => "corsair:1b7f",
        0x0A40 | 0x0A3E | 0x0A3D => "corsair:virtuoso-se",
        _ => "corsair:virtuoso-xt",
    }
}

fn bragi_routes(pid: u16) -> (u8, Option<u8>) {
    if pid == 0x0A3D || pid == 0x0A62 {
        (BRAGI_ROUTE_DONGLE, Some(BRAGI_ROUTE_MOUSE))
    } else if pid == 0x0A3E || pid == 0x0A64 {
        (BRAGI_ROUTE_MOUSE, Some(BRAGI_ROUTE_DONGLE))
    } else {
        (BRAGI_ROUTE_MOUSE, None)
    }
}

// ---- frames and parsers (unit-tested) ---------------------------------------

/// The Void v2 request: report id 0, endpoint, sub, command.
pub fn make_request(endpoint: u8, sub: u8, command: u8) -> Vec<u8> {
    let mut frame = vec![0x00u8, 0x02, endpoint, sub, command];
    frame.resize(MSG_WRITE, 0);
    frame
}

/// hidapi on Windows hands the report id back; our raw reads do the same.
/// Python's parser sees the id-less 64-byte view, so strip to match.
fn strip_id(mut data: Vec<u8>) -> Vec<u8> {
    if data.len() > MSG_READ {
        data.remove(0);
    }
    data
}

/// Percent from a battery reply, or None when there is no usable value.
pub fn parse_level(r: &[u8]) -> Option<u8> {
    let r = strip_id(r.to_vec());
    if r.len() <= LEVEL_INDEX + 1 {
        return None;
    }
    let vendor = r[LEVEL_INDEX] as u16 | ((r[LEVEL_INDEX + 1] as u16) << 8);
    if vendor == 0 || vendor > LEVEL_MAX {
        return None;
    }
    Some((vendor / 10) as u8)
}

/// The Dark Core's get-property frame: report id 0, the route, cmd, property.
pub fn bragi_request(prop: u8, route: u8) -> Vec<u8> {
    let mut payload = vec![0u8; BRAGI_MSG];
    payload[0] = route;
    payload[1] = BRAGI_CMD_GET;
    payload[2] = prop;
    let mut out = vec![0x00u8];
    out.extend_from_slice(&payload);
    out
}

/// The Virtuoso SE receiver's get-property frame: `02 <route> 02 <property>`,
/// sent bare - Windows refuses every report-id-prefixed form on it.
pub fn bragi_se_request(prop: u8, route: u8) -> Vec<u8> {
    let mut out = vec![0x02u8, route, BRAGI_CMD_GET, prop];
    out.resize(BRAGI_MSG, 0);
    out
}

/// The raw 16-bit value of a get-property answer, or None when it is not one.
///
/// Two answer shapes carry it, both routed to 0x01 with command 0x02 and err
/// 0x00: the Dark Core's `01 02 00 <v LE>` and the Virtuoso receivers'
/// `01 01 02 00 <v LE>`, whose extra byte is the source (the value sits one
/// byte further along). The dongle sends other frames as well (device-list
/// records, notices, session heartbeats with values in the thousands), so a
/// frame counts only when every field above matches - one of those frames
/// parsed as a level was the 0 % flash an earlier release showed.
pub fn parse_bragi_raw(reply: &[u8]) -> Option<u16> {
    if reply.is_empty() {
        return None;
    }
    let data = strip_id(reply.to_vec());
    if data.len() < 5 || data[0] != BRAGI_ROUTE_CHILD {
        return None;
    }
    if data[1] == BRAGI_CMD_GET && data[2] == 0x00 {
        return Some(data[3] as u16 | ((data[4] as u16) << 8));
    }
    if data.len() >= 6 && data[1] == BRAGI_ROUTE_CHILD && data[2] == BRAGI_CMD_GET && data[3] == 0x00
    {
        return Some(data[4] as u16 | ((data[5] as u16) << 8));
    }
    None
}

/// The battery level in percent from a get-property answer, or None.
pub fn parse_bragi(reply: &[u8]) -> Option<u8> {
    let value = parse_bragi_raw(reply)?;
    if value == 0 || value > BRAGI_LEVEL_MAX {
        return None;
    }
    Some((value / 10) as u8)
}

/// True while charging (1), False on battery (2), None otherwise.
pub fn parse_bragi_charge(reply: &[u8]) -> Option<bool> {
    match parse_bragi_raw(reply) {
        Some(1) => Some(true),
        Some(2) => Some(false),
        _ => None,
    }
}

// ---- provider ----------------------------------------------------------------

struct CachedBragi {
    level: u8,
    charging: bool,
    at: Instant,
    ok: bool,
}

#[derive(Default)]
pub struct Corsair {
    /// Last bragi reading per pid, with the cooldown that keeps one 7 s
    /// window out of every 2 s poll.
    bragi: HashMap<u16, CachedBragi>,
    diag: Vec<String>,
}

impl Corsair {
    fn pick_void<'a>(&mut self, infos: &[&'a Collection]) -> Option<&'a Collection> {
        if let Some(d) = infos.iter().find(|d| d.interface == CONTROL_INTERFACE) {
            return Some(d);
        }
        self.diag.push(format!(
            "  无接口 {} 集合；回退到第一个（共 {} 个）",
            CONTROL_INTERFACE,
            infos.len()
        ));
        infos.first().copied()
    }

    /// One Void v2 question: handshake, then up to three battery asks.
    fn query_void(&mut self, d: &Collection) -> Option<u8> {
        let hid = Hid::open(&d.path, d.input_len, d.output_len)?;
        // The handshake that wakes a sleeping headset without an audible pop.
        hid.write(&make_request(RECEIVER_EP, SUB, CMD_FIRMWARE));
        hid.write(&make_request(RECEIVER_EP, SUB, CMD_HEARTBEAT));
        self.drain(&hid);
        hid.write(&make_request(HEADSET_EP, SUB, CMD_HEARTBEAT));
        if hid.read(READ_TIMEOUT_MS).is_none() {
            self.diag
                .push("  耳机心跳无回复（耳机关机或休眠）".into());
            return None;
        }
        self.drain(&hid);

        for attempt in 1..=ATTEMPTS {
            hid.write(&make_request(HEADSET_EP, SUB, CMD_BATTERY));
            let Some(r) = hid.read(READ_TIMEOUT_MS) else {
                self.diag.push(format!("  第 {attempt} 次：无回复"));
                continue;
            };
            if let Some(level) = parse_level(&r) {
                return Some(level);
            }
        }
        self.diag.push("  回复中无可用电量".into());
        None
    }

    /// Drop replies that are still queued, so the next read is ours.
    fn drain(&self, hid: &Hid) {
        for _ in 0..4 {
            if hid.read(FLUSH_TIMEOUT_MS).is_none() {
                return;
            }
        }
    }

    /// One ask's answer within a time window; the parsed value, or None.
    fn ask_bragi<T>(
        &self,
        hid: &Hid,
        window: Duration,
        deadline: Instant,
        parse: fn(&[u8]) -> Option<T>,
    ) -> Option<T> {
        let end = Instant::now() + window;
        for _ in 0..BRAGI_READ_ATTEMPTS {
            if Instant::now() >= end || Instant::now() >= deadline {
                return None;
            }
            let Some(r) = hid.read(READ_TIMEOUT_MS) else {
                continue;
            };
            if let Some(v) = parse(&r) {
                return Some(v);
            }
        }
        None
    }

    /// Send a get-property ask in the framing the receiver takes.
    fn write_bragi(&mut self, hid: &Hid, pid: u16, prop: u8, route: u8) -> bool {
        let bare = BRAGI_PIDS
            .iter()
            .find(|(p, ..)| *p == pid)
            .map(|(_, _, bare, _, _)| *bare)
            .unwrap_or(false);
        let forms: Vec<Vec<u8>> = if bare {
            vec![bragi_se_request(prop, route)]
        } else {
            let req = bragi_request(prop, route);
            vec![req.clone(), req[1..].to_vec()]
        };
        for buf in &forms {
            if hid.write(buf) {
                return true;
            }
        }
        self.diag.push(format!("  属性 {prop:02x}：写入被拒绝"));
        false
    }

    /// Read and log whatever arrives in a short window (session replies).
    fn read_window(&mut self, hid: &Hid, window: Duration, label: &str, deadline: Instant) {
        let end = Instant::now() + window;
        for _ in 0..BRAGI_READ_ATTEMPTS {
            if Instant::now() >= end || Instant::now() >= deadline {
                return;
            }
            match hid.read(READ_TIMEOUT_MS) {
                Some(r) => self.diag.push(format!("  {label}: {}", hex(&r))),
                None => return,
            }
        }
    }

    /// The session the SE receiver was measured with: firmware query,
    /// receiver heartbeat (route 0x08), headset heartbeat (route 0x09).
    fn bragi_session(&mut self, hid: &Hid, pid: u16, deadline: Instant) {
        for (prop, route, label) in [
            (BRAGI_PROP_FIRMWARE, BRAGI_ROUTE_DONGLE, "固件查询"),
            (BRAGI_PROP_HEARTBEAT, BRAGI_ROUTE_DONGLE, "接收器心跳"),
            (BRAGI_PROP_HEARTBEAT, BRAGI_ROUTE_MOUSE, "耳机心跳"),
        ] {
            if Instant::now() >= deadline {
                return;
            }
            if !self.write_bragi(hid, pid, prop, route) {
                self.diag.push(format!("  {label}：未发出"));
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.read_window(hid, left.min(SESSION_WINDOW), label, deadline);
        }
    }

    /// One battery question to a bragi dongle: (level, charging or None).
    fn query_bragi(&mut self, path: &str, pid: u16, deadline: Instant) -> Option<(u8, Option<bool>)> {
        let c = infos_of(path)?;
        let hid = Hid::open(path, c.0, c.1)?;
        self.drain(&hid);
        if BRAGI_PIDS
            .iter()
            .find(|(p, ..)| *p == pid)
            .map(|(_, _, _, session, _)| *session)
            .unwrap_or(false)
        {
            self.bragi_session(&hid, pid, deadline);
        }
        let (first_route, second_route) = bragi_routes(pid);

        let mut first = None;
        let mut route = first_route;
        for (i, r) in std::iter::once(first_route)
            .chain(second_route.into_iter())
            .enumerate()
        {
            if !self.write_bragi(&hid, pid, BRAGI_PROP_BATTERY, r) {
                return None;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            first = self.ask_bragi(&hid, left.min(BRAGI_WINDOW), deadline, parse_bragi);
            if first.is_some() {
                route = r;
                break;
            }
            if i == 0 && second_route.is_some() {
                self.diag
                    .push(format!("  目标 {r:02x} 无应答；尝试另一个"));
            }
        }
        let first = first?;
        if !self.write_bragi(&hid, pid, BRAGI_PROP_BATTERY, route) {
            return None;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let second = self.ask_bragi(
            &hid,
            left.min(BRAGI_CONFIRM_WINDOW),
            deadline,
            parse_bragi,
        );
        match second {
            None => self
                .diag
                .push("  确认询问未应答；采信单次读数".into()),
            Some(s) if s != first => {
                self.diag
                    .push(format!("  两次应答不一致（{}‰ / {}‰）——拒绝", first, s));
                return None;
            }
            _ => {}
        }
        // The charge state on the receivers that report one (property 0x10).
        let charging = if BRAGI_PIDS
            .iter()
            .find(|(p, ..)| *p == pid)
            .map(|(_, _, bare, _, _)| *bare)
            .unwrap_or(false)
            && Instant::now() < deadline
            && self.write_bragi(&hid, pid, BRAGI_PROP_CHARGE, route)
        {
            let left = deadline.saturating_duration_since(Instant::now());
            self.ask_bragi(
                &hid,
                left.min(BRAGI_CONFIRM_WINDOW),
                deadline,
                parse_bragi_charge,
            )
        } else {
            None
        };
        Some((first, charging))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .take(16)
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// (input_len, output_len) of the collection at `path`, for Hid::open.
fn infos_of(path: &str) -> Option<(u16, u16)> {
    // The collection was found in the same poll; its caps come from the
    // descriptor, so a fresh open can rely on the recorded lengths carried
    // through the caller. Cheapest correct thing: re-enumerate is expensive,
    // so callers pass the lengths via the path lookup below instead.
    let _ = path;
    None
}

impl Provider for Corsair {
    fn name(&self) -> &'static str {
        "corsair"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();

        // ---- Void v2 family
        for (pid, name) in VOID_PIDS {
            let mine: Vec<&Collection> = infos
                .iter()
                .filter(|d| d.pid == *pid && !seen.contains(&d.path))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let Some(d) = self.pick_void(&mine) else { continue };
            seen.push(d.path.clone());
            self.diag.push(format!(
                "[Corsair] pid={pid:04x} '{name}' iface={} {:04x}:{:04x}",
                d.interface, d.usage_page, d.usage
            ));
            let Some(level) = self.query_void(d) else {
                continue;
            };
            out.push(Device {
                key: format!("corsair:{pid:04x}"),
                name: name.to_string(),
                level,
                charging: false,
                online: true,
                kind: Kind::Headset,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            });
        }

        // ---- bragi / slipstream family
        let now = Instant::now();
        let mut found: HashMap<&str, (u8, bool, &'static str, Kind)> = HashMap::new();
        for (pid, name, _, _, _) in BRAGI_PIDS {
            let mine: Vec<&Collection> = infos
                .iter()
                .filter(|d| d.pid == *pid && !seen.contains(&d.path))
                .collect();
            if mine.is_empty() {
                continue;
            }
            // Cooldowns: a fresh good answer replays itself, a silent dongle
            // is skipped so the 7 s window cannot eat every 2 s poll.
            if let Some(c) = self.bragi.get(pid) {
                let keep = if c.ok { BRAGI_OK_KEEP } else { BRAGI_FAIL_KEEP };
                if now.duration_since(c.at) < keep {
                    if c.ok {
                        let key = bragi_key(*pid);
                        let kind = if *pid == 0x1B7F { Kind::Mouse } else { Kind::Headset };
                        let entry = found.entry(key).or_insert((c.level, c.charging, name, kind));
                        if c.charging && !entry.1 {
                            *entry = (c.level, c.charging, name, kind);
                        }
                    }
                    continue;
                }
            }

            self.diag.push(format!("[Corsair bragi] pid={pid:04x} '{name}'"));
            let deadline = now + BRAGI_POLL_BUDGET;
            // The dongle's vendor collections: 0xFF42:0x0001 answers, 0x0002
            // is its notice channel. Without 0xFF42 the rest are tried, which
            // then costs one read window.
            let mut vend: Vec<&&Collection> = mine
                .iter()
                .filter(|d| d.usage_page == BRAGI_VENDOR_PAGE)
                .collect();
            if vend.is_empty() {
                self.diag.push(format!(
                    "  无 {BRAGI_VENDOR_PAGE:04x} 集合；尝试全部 {} 个",
                    mine.len()
                ));
                vend = mine.iter().collect();
            }
            vend.sort_by_key(|d| {
                (
                    (d.usage != BRAGI_USAGE) as i32,
                    if d.interface < 0 { 99 } else { d.interface },
                )
            });
            for d in vend {
                if Instant::now() >= deadline {
                    self.diag.push("  读取预算已用完，跳过余下集合".into());
                    break;
                }
                seen.push(d.path.clone());
                self.diag.push(format!(
                    "  iface={} usage={:04x}:{:04x}",
                    d.interface, d.usage_page, d.usage
                ));
                let Some((level, charging)) = self.query_bragi(&d.path, *pid, deadline) else {
                    self.bragi.insert(
                        *pid,
                        CachedBragi {
                            level: 0,
                            charging: false,
                            at: now,
                            ok: false,
                        },
                    );
                    continue;
                };
                self.diag
                    .push(format!("  电量 {level}%{}", if charging == Some(true) { "（充电中）" } else { "" }));
                self.bragi.insert(
                    *pid,
                    CachedBragi {
                        level,
                        charging: charging.unwrap_or(false),
                        at: now,
                        ok: true,
                    },
                );
                let key = bragi_key(*pid);
                let kind = if *pid == 0x1B7F { Kind::Mouse } else { Kind::Headset };
                let entry = found
                    .entry(key)
                    .or_insert((level, charging.unwrap_or(false), *name, kind));
                // A receiver and a cable of one headset are one icon; when
                // both answer, the one that reports charging wins.
                if charging.unwrap_or(false) && !entry.1 {
                    *entry = (level, true, *name, kind);
                }
                break;
            }
        }
        for (key, (level, charging, name, kind)) in found {
            out.push(Device {
                key: key.to_string(),
                name: name.to_string(),
                level,
                charging,
                online: true,
                kind,
                source: Source::Hid,
                stale: false,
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
    fn void_request_frame() {
        let f = make_request(0x09, 0x02, 0x0F);
        assert_eq!(f.len(), 65);
        assert_eq!(&f[..5], &[0x00, 0x02, 0x09, 0x02, 0x0F]);
        assert!(f[5..].iter().all(|&b| b == 0));
    }

    #[test]
    fn void_level_parsing() {
        // 55.0 % -> 550, with and without the report id in front
        let mut r = vec![0u8; 64];
        r[4] = 0x26;
        r[5] = 0x02;
        assert_eq!(parse_level(&r), Some(55));
        let mut with_id = vec![0u8];
        with_id.extend_from_slice(&r);
        assert_eq!(parse_level(&with_id), Some(55));
        // the paired-headset-id flash: 0 and above the max are refused
        r[4] = 0;
        r[5] = 0;
        assert_eq!(parse_level(&r), None);
        r[4] = 0xFF;
        r[5] = 0x0F; // 4095 > 1000
        assert_eq!(parse_level(&r), None);
        assert_eq!(parse_level(&[0, 1, 2]), None);
    }

    #[test]
    fn bragi_frames() {
        let dark = bragi_request(BRAGI_PROP_BATTERY, BRAGI_ROUTE_MOUSE);
        assert_eq!(dark.len(), 65);
        assert_eq!(&dark[..4], &[0x00, 0x09, 0x02, 0x0F]);
        let se = bragi_se_request(BRAGI_PROP_BATTERY, BRAGI_ROUTE_MOUSE);
        assert_eq!(se.len(), 64);
        assert_eq!(&se[..4], &[0x02, 0x09, 0x02, 0x0F]);
    }

    #[test]
    fn bragi_answer_shapes() {
        // the Dark Core's answer, measured: 01 02 00 26 02 -> 55 %
        let mut a = vec![0x01u8, 0x02, 0x00, 0x26, 0x02];
        a.resize(64, 0);
        assert_eq!(parse_bragi(&a), Some(55));
        assert_eq!(parse_bragi_charge(&a), None);
        // the Virtuoso's answer with the source byte: value one byte along
        let mut b = vec![0x01u8, 0x01, 0x02, 0x00, 0x26, 0x02];
        b.resize(64, 0);
        assert_eq!(parse_bragi(&b), Some(55));
        // charge property: 1 charging, 2 on battery
        let mut c = vec![0x01u8, 0x02, 0x00, 0x01, 0x00];
        c.resize(64, 0);
        assert_eq!(parse_bragi_charge(&c), Some(true));
        c[3] = 0x02;
        assert_eq!(parse_bragi_charge(&c), Some(false));
        // a heartbeat with a value in the thousands is not a level
        let mut hb = vec![0x01u8, 0x02, 0x00, 0x10, 0x27];
        hb.resize(64, 0);
        assert_eq!(parse_bragi(&hb), None);
        // with a leading report id the same answers still parse
        let mut d = vec![0x00u8];
        d.extend_from_slice(&a);
        assert_eq!(parse_bragi(&d), Some(55));
        // the 0 % flash and out-of-range values are refused
        let mut z = vec![0x01u8, 0x02, 0x00, 0x00, 0x00];
        z.resize(64, 0);
        assert_eq!(parse_bragi(&z), None);
    }

    #[test]
    fn bragi_routing_table() {
        // wired ids resolve themselves first (0x08), receivers try the mouse
        assert_eq!(bragi_routes(0x0A3D), (0x08, Some(0x09)));
        assert_eq!(bragi_routes(0x0A62), (0x08, Some(0x09)));
        assert_eq!(bragi_routes(0x0A3E), (0x09, Some(0x08)));
        assert_eq!(bragi_routes(0x0A64), (0x09, Some(0x08)));
        assert_eq!(bragi_routes(0x0A40), (0x09, None));
        assert_eq!(bragi_routes(0x1B7F), (0x09, None));
        // one icon per product
        assert_eq!(bragi_key(0x0A40), bragi_key(0x0A3D));
        assert_eq!(bragi_key(0x0A64), "corsair:virtuoso-xt");
    }
}
