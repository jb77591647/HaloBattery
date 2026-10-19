//! SteelSeries wireless headsets and mice, straight over USB/HID without
//! SteelSeries GG. Protocol and model lists follow Sapd/HeadsetControl, the
//! Linux arctis driver, steel-mouse and rivalcfg.
//!
//! Three families of exchange:
//!   * the b0 exchange (Nova 7 / Nova 5 / GameBuds dongles, interface 3, usage
//!     page 0xFFC0): output report `00 b0`, the reply starts with b0 and the
//!     parser insists on it, so any other report the dongle sends yields no
//!     reading (a stray report used to read as a level)
//!   * the mouse exchange (Rival 3 / Aerox 3 families, same collection):
//!     `00 aa 01` or the receiver's `00 d2`, the reply echoes the command
//!   * the classic exchanges (older Arctis, Nova Pro Wireless base stations):
//!     each model its own request on its own interface; the replies of some do
//!     not echo, so only documented byte values are accepted
//!
//! The same caveats as the Python version carries: a reply whose layout
//! disagrees is refused rather than guessed, and a level above 100 never
//! shows.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Hid};

const VID: u16 = 0x1038;
const VENDOR_USAGE_PAGE: u16 = 0xFFC0;
const VENDOR_USAGE: u16 = 0x0001;
const TIMEOUT: Duration = Duration::from_millis(1000);

type Reading = (Option<u8>, bool, bool);
const NONE: Reading = (None, false, false);

// ---------------------------------------------------------------- parsers

fn parse_nova7(r: &[u8]) -> Reading {
    // The link byte must say "connected": the battery byte keeps its old value
    // while the headset is off, so without this check an old level shows as a
    // live one.
    if r.len() < 4 || r[0] != 0xB0 || r[1] != 0x03 || r[3] == 0x00 {
        return NONE;
    }
    (Some(r[2].min(100)), r[3] == 0x01 || r[3] == 0x02, true)
}

fn parse_nova7_discrete(r: &[u8]) -> Reading {
    let (level, chg, online) = parse_nova7(r);
    (level.map(|l| l.min(4) * 25), chg, online)
}

fn parse_nova5(r: &[u8]) -> Reading {
    if r.len() < 5 || r[0] != 0xB0 || r[1] == 0x02 {
        return NONE;
    }
    (Some(r[3].min(100)), r[4] == 0x01, true)
}

/// Arctis 7+: b0 status level charging. Status 01 = headset off.
fn parse_arctis7_plus(r: &[u8]) -> Reading {
    if r.len() < 4 || r[0] != 0xB0 || r[1] == 0x01 {
        return NONE;
    }
    (Some(r[2].min(4) * 25), r[3] == 0x01, true)
}

/// Arctis GameBuds: the lower level of the buds that are out of the case.
/// A bud in the case reports 0 %, so it is ignored.
fn parse_gamebuds(r: &[u8]) -> Reading {
    if r.len() < 7 || r[0] != 0xB0 {
        return NONE;
    }
    let levels: Vec<u8> = [0usize, 1]
        .iter()
        .filter(|&&i| r[3 + i] == 0x03)
        .map(|&i| r[5 + i])
        .collect();
    if levels.is_empty() {
        return NONE;
    }
    (Some(levels.into_iter().min().unwrap().min(100)), false, true)
}

/// Rival 3 Wireless: two references disagree on whether the reply echoes the
/// aa command, and neither is confirmed on hardware here. Both shapes are
/// accepted, so the mouse works whichever is right; a level above 100 is
/// refused in both.
fn parse_rival3(r: &[u8]) -> Reading {
    if r.is_empty() {
        return NONE;
    }
    let m = usize::from(r[0] == 0x00 && r.len() > 1);
    if r.len() >= m + 4 && r[m] == 0xAA {
        let level = r[m + 1];
        if level > 100 {
            return NONE;
        }
        return (Some(level), r[m + 3] != 0, true);
    }
    if r.len() >= m + 3 {
        let (level, charging) = (r[m], r[m + 2]);
        if level <= 100 && (charging == 0 || charging == 1) {
            return (Some(level), charging == 1, true);
        }
    }
    NONE
}

/// Aerox 3 Wireless: d2 <level>, bit 7 of the level byte is the charging flag,
/// below it a 1..21 step value, above it a direct percentage. A level byte of
/// 0 means the mouse is off or asleep, not empty.
fn parse_aerox3(r: &[u8]) -> Reading {
    if r.is_empty() {
        return NONE;
    }
    let m = usize::from(r[0] == 0x00 && r.len() > 1);
    if r.len() < m + 2 || r[m] != 0xD2 {
        return NONE;
    }
    let b = r[m + 1];
    let v = b & !0x80;
    if v == 0 {
        return NONE;
    }
    let level = if v > 21 { v.min(100) } else { (v - 1) * 5 };
    (Some(level), b & 0x80 != 0, true)
}

type Parse = fn(&[u8]) -> Reading;

/// Headsets on the b0 exchange: pid -> (name, parser).
const HEADSET_MODELS: &[(u16, &str, Parse)] = &[
    (0x22A1, "Arctis Nova 7", parse_nova7),
    (0x2202, "Arctis Nova 7", parse_nova7_discrete),
    (0x227E, "Arctis Nova 7 Gen 2", parse_nova7),
    (0x2206, "Arctis Nova 7x", parse_nova7_discrete),
    (0x2258, "Arctis Nova 7x", parse_nova7),
    (0x229E, "Arctis Nova 7x", parse_nova7),
    (0x22AD, "Arctis Nova 7x", parse_nova7),
    (0x22A4, "Arctis Nova 7X", parse_nova7_discrete),
    (0x22A5, "Arctis Nova 7X", parse_nova7),
    (0x223A, "Arctis Nova 7 Diablo IV", parse_nova7_discrete),
    (0x22A9, "Arctis Nova 7 Diablo IV", parse_nova7),
    (0x227A, "Arctis Nova 7 WoW Edition", parse_nova7_discrete),
    (0x2232, "Arctis Nova 5", parse_nova5),
    (0x2253, "Arctis Nova 5X", parse_nova5),
    (0x220A, "Arctis Nova 7P", parse_nova7_discrete),
    (0x22A7, "Arctis Nova 7P", parse_nova7),
    (0x2298, "Arctis Nova 7P", parse_nova7),
    (0x2269, "Arctis Nova 3P Wireless", parse_nova5),
    (0x226D, "Arctis Nova 3X Wireless", parse_nova5),
    (0x220E, "Arctis 7+", parse_arctis7_plus),
    (0x2212, "Arctis 7+ PS5", parse_arctis7_plus),
    (0x2216, "Arctis 7+ Xbox", parse_arctis7_plus),
    (0x2236, "Arctis 7+ Destiny", parse_arctis7_plus),
    (0x230A, "Arctis GameBuds", parse_gamebuds),
    (0x2317, "Arctis GameBuds X", parse_gamebuds),
];

type MouseParse = fn(&[u8]) -> Reading;
/// (request, echo): the Rival 3 family takes 00 aa 01, the Aerox 3 family the
/// receiver's 00 d2 battery query.
const MOUSE_REQUEST: &[u8] = &[0x00, 0xAA, 0x01];
const MOUSE_ECHO: u8 = 0xAA;
const AEROX_REQUEST: &[u8] = &[0x00, 0xD2];
const AEROX_ECHO: u8 = 0xD2;

/// Mice: pid -> (name, parser, Some((request, echo)) for the Aerox exchange).
const MOUSE_MODELS: &[(u16, &str, MouseParse, Option<(&[u8], u8)>)] = &[
    (0x1830, "SteelSeries Rival 3 Wireless", parse_rival3, None),
    (0x1872, "SteelSeries Rival 3 Wireless Gen 2", parse_rival3, None),
    (0x1838, "SteelSeries Aerox 3 Wireless", parse_aerox3, Some((AEROX_REQUEST, AEROX_ECHO))),
    (
        0x1878,
        "SteelSeries Aerox 3 Wireless CS2 Dragon Lore",
        parse_aerox3,
        Some((AEROX_REQUEST, AEROX_ECHO)),
    ),
    // Aerox 5 / 9 Wireless: rivalcfg builds their wireless profiles exactly
    // like the Aerox 3 one - 0x92 wired battery command with the 0x40 wireless
    // flag. Level confirmed on an Aerox 9 Wireless upstream (#79).
    (0x1852, "SteelSeries Aerox 5 Wireless", parse_aerox3, Some((AEROX_REQUEST, AEROX_ECHO))),
    (
        0x185C,
        "SteelSeries Aerox 5 Wireless Destiny 2 Edition",
        parse_aerox3,
        Some((AEROX_REQUEST, AEROX_ECHO)),
    ),
    (
        0x1860,
        "SteelSeries Aerox 5 Wireless Diablo IV Edition",
        parse_aerox3,
        Some((AEROX_REQUEST, AEROX_ECHO)),
    ),
    (0x1858, "SteelSeries Aerox 9 Wireless", parse_aerox3, Some((AEROX_REQUEST, AEROX_ECHO))),
    (0x1874, "SteelSeries Aerox 9 Wireless WOW Edition", parse_aerox3, Some((AEROX_REQUEST, AEROX_ECHO))),
];

// ---------------------------------------------------------------- classic exchanges

/// Writes the request and returns the first reply the predicate accepts.
fn ask(h: &Hid, request: &[u8], accept: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    if !h.write(request) {
        return None;
    }
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if let Some(r) = h.read(100) {
            if accept(&r) {
                return Some(r);
            }
        }
    }
    None
}

fn echoes(a: u8, b: u8) -> impl Fn(&[u8]) -> bool {
    move |r: &[u8]| r.len() >= 4 && r[0] == a && r[1] == b
}

/// Arctis 1 Wireless family: 06 12 -> 06 12 status level. Status 01 = off.
fn exchange_arctis1(h: &Hid) -> Reading {
    let Some(r) = ask(h, &[0x06, 0x12], echoes(0x06, 0x12)) else {
        return NONE;
    };
    if r[2] == 0x01 {
        return NONE;
    }
    (Some(r[3].min(100)), false, true)
}

/// Arctis 7 (2018): 06 14 link, link 03 = connected; then 06 18 level.
fn exchange_arctis7_2018(h: &Hid) -> Reading {
    let Some(r) = ask(h, &[0x06, 0x14], echoes(0x06, 0x14)) else {
        return NONE;
    };
    if r[2] != 0x03 {
        return NONE;
    }
    let Some(r) = ask(h, &[0x06, 0x18], echoes(0x06, 0x18)) else {
        return NONE;
    };
    (Some(r[2].min(100)), false, true) // "sometimes overreports": capped (Linux)
}

/// Arctis 7 (2019) / Arctis Pro Wireless 2019: 06 18 level. The level reads 0
/// while the headset is off (Linux), so 0 means no reading.
fn exchange_arctis7(h: &Hid) -> Reading {
    let Some(r) = ask(h, &[0x06, 0x18], echoes(0x06, 0x18)) else {
        return NONE;
    };
    if r[2] == 0 {
        return NONE;
    }
    (Some(r[2].min(100)), false, true)
}

/// Arctis 9: 00 20 -> aa 01 raw charging. Raw level 0x64..0x9A -> 0..100 %.
fn exchange_arctis9(h: &Hid) -> Reading {
    let Some(r) = ask(h, &[0x00, 0x20], |r| {
        r.len() >= 5 && (r[0] == 0xAA || r[0] == 0x55)
    }) else {
        return NONE;
    };
    if r[0] != 0xAA || r[1] != 0x01 {
        return NONE;
    }
    let raw = r[3].clamp(0x64, 0x9A);
    let level = ((raw as u32 - 0x64) * 100 / (0x9A - 0x64) as u32) as u8;
    (Some(level), r[4] == 0x01, true)
}

/// Arctis Pro Wireless: 41 aa state, state 02 = off; then 40 aa level 0..4.
/// The replies do not echo, so only documented values are accepted.
fn padded_request(a: u8, b: u8) -> Vec<u8> {
    let mut req = vec![0u8; 31];
    req[0] = a;
    req[1] = b;
    req
}

fn exchange_pro_wireless(h: &Hid) -> Reading {
    let Some(r) = ask(h, &padded_request(0x41, 0xAA), |r| {
        !r.is_empty() && (r[0] == 0x02 || r[0] == 0x04)
    }) else {
        return NONE;
    };
    if r[0] == 0x02 {
        return NONE;
    }
    let Some(r) = ask(h, &padded_request(0x40, 0xAA), |r| !r.is_empty() && r[0] <= 4) else {
        return NONE;
    };
    (Some(r[0] * 25), false, true)
}

/// Nova Pro Wireless base stations: the b0 exchange with report id 06. The
/// level is a nine-step code in byte 6, the headset state in byte 15. The
/// reply does not echo, so only the three documented state bytes pass.
fn exchange_nova_pro(h: &Hid) -> Reading {
    let Some(r) = ask(h, &[0x06, 0xB0], |r| {
        r.len() >= 16 && (r[15] == 0x01 || r[15] == 0x02 || r[15] == 0x08)
    }) else {
        return NONE;
    };
    if r[15] == 0x01 || r[6] > 8 {
        return NONE;
    }
    (Some(r[6] * 100 / 8), r[15] == 0x02, true)
}

type ClassicExchange = fn(&Hid) -> Reading;
/// pid -> (name, interfaces, usage page or None = any vendor page, exchange).
const CLASSIC_MODELS: &[(u16, &str, &[i32], Option<u16>, ClassicExchange)] = &[
    (0x12B3, "Arctis 1 Wireless", &[3], Some(0xFF43), exchange_arctis1),
    (0x12B6, "Arctis 1 Wireless Xbox", &[3], Some(0xFF43), exchange_arctis1),
    (0x12D7, "Arctis 7X", &[3], Some(0xFF43), exchange_arctis1),
    (0x12D5, "Arctis 7P", &[3], Some(0xFF43), exchange_arctis1),
    (0x12AD, "Arctis 7", &[5], None, exchange_arctis7_2018),
    (0x1260, "Arctis 7", &[5], None, exchange_arctis7),
    (0x1252, "Arctis Pro Wireless 2019", &[5], None, exchange_arctis7),
    (0x12C2, "Arctis 9", &[0], None, exchange_arctis9),
    (0x1290, "Arctis Pro Wireless", &[0], None, exchange_pro_wireless),
    (0x12E0, "Arctis Nova Pro Wireless", &[3, 4], None, exchange_nova_pro),
    (0x12E5, "Arctis Nova Pro Wireless X", &[3, 4], None, exchange_nova_pro),
];

/// Nine-step level models: the tray shows a rounded percentage.
const COARSE_MODELS: &[u16] = &[0x12E0, 0x12E5];

// ---------------------------------------------------------------- provider

#[derive(Default)]
pub struct SteelSeries {
    /// Per classic pid: the collection that answered last time. Once known,
    /// only that one is asked.
    classic_path: HashMap<u16, String>,
}

impl SteelSeries {
    /// The configuration collection of one device, picked by usage page, not
    /// by interface number: the Rival 650 exposes it on interface 0, so
    /// filtering on interface 3 would skip that mouse. When the page appears
    /// more than once, the collection on interface 3 wins.
    fn pick<'a>(infos: &'a [hid::Collection]) -> Option<&'a hid::Collection> {
        let mine: Vec<&hid::Collection> = infos
            .iter()
            .filter(|d| d.usage_page == VENDOR_USAGE_PAGE && d.usage == VENDOR_USAGE)
            .collect();
        mine.iter()
            .find(|d| d.interface == 3)
            .copied()
            .or_else(|| mine.first().copied())
    }

    fn b0_read(h: &Hid) -> Option<Vec<u8>> {
        // The b0 reply is picked out of whatever else the dongle sends; without
        // a b0 report, take what came, as HeadsetControl does.
        if !h.write(&[0x00, 0xB0]) {
            return None;
        }
        let mut first: Option<Vec<u8>> = None;
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(r) = h.read(100) {
                if r.first() == Some(&0xB0) {
                    return Some(r);
                }
                if first.is_none() {
                    first = Some(r);
                }
            }
        }
        first
    }

    fn read_mouse(h: &Hid, request: &[u8], echo: u8, parse: MouseParse) -> Option<Vec<u8>> {
        // A report carrying the echo byte is taken straight away. Otherwise the
        // parser judges it, so a layout that does not echo still works, while
        // the interface's other traffic is refused. Three rounds, as steel-mouse.
        for _ in 0..3 {
            if !h.write(request) {
                continue;
            }
            for _ in 0..6 {
                let Some(r) = h.read(100) else { break };
                let echoes = r.first() == Some(&echo)
                    || (r.first() == Some(&0x00) && r.get(1) == Some(&echo));
                if echoes || parse(&r).2 {
                    return Some(r);
                }
                break;
            }
        }
        None
    }

    fn device(key_pid: u16, name: &str, level: u8, charging: bool, kind: Kind, approx: &str) -> Device {
        Device {
            key: format!("steelseries:{key_pid:04X}"),
            name: name.to_string(),
            level,
            charging,
            online: true,
            kind,
            source: Source::Hid,
            stale: false,
            approx: approx.to_string(),
        }
    }

    pub fn poll(&mut self) -> Vec<Device> {
        let infos = hid::enumerate(VID);
        if infos.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let pids: BTreeSet<u16> = infos.iter().map(|d| d.pid).collect();
        for pid in pids {
            let mine: Vec<hid::Collection> = infos.iter().filter(|d| d.pid == pid).cloned().collect();

            if let Some((name, parse)) = HEADSET_MODELS.iter().find(|m| m.0 == pid).map(|m| (m.1, m.2)) {
                let Some(d) = Self::pick(&mine) else { continue };
                let Some(h) = Hid::open(&d.path, d.input_len, d.output_len) else { continue };
                let Some(reply) = Self::b0_read(&h) else { continue };
                let (level, charging, online) = parse(&reply);
                if online {
                    if let Some(level) = level {
                        out.push(Self::device(pid, name, level, charging, Kind::Headset, ""));
                    }
                }
                continue;
            }

            if let Some((name, parse, exchange)) = MOUSE_MODELS.iter().find(|m| m.0 == pid).map(|m| (m.1, m.2, m.3)) {
                let Some(d) = Self::pick(&mine) else { continue };
                let Some(h) = Hid::open(&d.path, d.input_len, d.output_len) else { continue };
                let (request, echo) = exchange.unwrap_or((MOUSE_REQUEST, MOUSE_ECHO));
                let Some(reply) = Self::read_mouse(&h, request, echo, parse) else { continue };
                let (level, charging, online) = parse(&reply);
                if online {
                    if let Some(level) = level {
                        out.push(Self::device(pid, name, level, charging, Kind::Mouse, ""));
                    }
                }
                continue;
            }

            if let Some((name, ifaces, page, exchange)) = CLASSIC_MODELS
                .iter()
                .find(|m| m.0 == pid)
                .map(|m| (m.1, m.2, m.3, m.4))
            {
                let paths: Vec<String> = mine
                    .iter()
                    .filter(|d| ifaces.contains(&d.interface))
                    .filter(|d| match page {
                        Some(p) => d.usage_page == p,
                        None => d.usage_page >= 0xFF00,
                    })
                    .map(|d| d.path.clone())
                    .collect();
                if paths.is_empty() {
                    continue;
                }
                // Once a collection has answered, ask only that one.
                let known = self.classic_path.get(&pid);
                let ordered: Vec<&String> = match known {
                    Some(k) if paths.contains(k) => vec![k],
                    _ => paths.iter().collect(),
                };
                for path in ordered {
                    let Some(d) = mine.iter().find(|d| d.path == *path) else { continue };
                    let Some(h) = Hid::open(path, d.input_len, d.output_len) else { continue };
                    let (level, charging, online) = exchange(&h);
                    // "answered" means any request got an accepted reply; the
                    // simplest reliable signal here is a reading.
                    if online {
                        self.classic_path.insert(pid, path.clone());
                        if let Some(level) = level {
                            let approx = if COARSE_MODELS.contains(&pid) {
                                format!("约 {level}%")
                            } else {
                                String::new()
                            };
                            out.push(Self::device(
                                pid, name, level, charging, Kind::Headset, &approx,
                            ));
                        }
                        break;
                    }
                }
            }
        }
        out
    }
}

impl crate::provider::Provider for SteelSeries {
    fn name(&self) -> &'static str {
        "steelseries"
    }

    fn poll(&mut self) -> Vec<Device> {
        SteelSeries::poll(self)
    }
}
