//! LAMZU Maya X on its 8K dongle (373E:001E) or on the cable (373E:001C).
//!
//! Sources: Sheroune/lamzu-battery-monitory (MIT), Quitsoon's GNOME port and
//! anany1702/lamzu-ctl (MIT). The exchange is the shared JM family one
//! (`crate::jm`) on the vendor collection (usage page 0xFFFF) of interface 2.
//! Only the Maya X ids are listed: other Lamzu mice use other vendor ids
//! (0x3554, 0x37B0) and, per lamzu-ctl, other protocols.

use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::jm;

const VID: u16 = 0x373E;
const DONGLE: u16 = 0x001E;
const WIRED: u16 = 0x001C;
const NAME: &str = "LAMZU Maya X";

const INTERFACE: i32 = 2;
const USAGE_PAGE: u16 = 0xFFFF;

const REPLY_TRIES: u32 = 10;
const ASLEEP_KEEP: Duration = Duration::from_secs(300);

pub struct Lamzu {
    diag: Vec<String>,
    last: Option<(u8, bool, Instant)>,
}

impl Default for Lamzu {
    fn default() -> Self {
        Lamzu {
            diag: Vec::new(),
            last: None,
        }
    }
}

impl Lamzu {
    fn read(&mut self, c: &Collection) -> Option<(u8, bool)> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        if !hid.set_feature(&jm::query_frame()) {
            self.diag.push("    set_feature 被拒".into());
            return None;
        }
        for _ in 0..REPLY_TRIES {
            std::thread::sleep(Duration::from_millis(50));
            if let Some(resp) = hid.get_feature_report(0, 65) {
                if let Some(found) = jm::parse_feature(&resp) {
                    return Some(found);
                }
            }
        }
        self.diag
            .push("    0x83 无应答（鼠标休眠或已关机）".into());
        None
    }
}

impl crate::provider::Provider for Lamzu {
    fn name(&self) -> &'static str {
        "lamzu"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);
        let mut groups: std::collections::BTreeMap<u16, Vec<&Collection>> =
            std::collections::BTreeMap::new();
        for c in &infos {
            if c.pid == DONGLE || c.pid == WIRED {
                groups.entry(c.pid).or_default().push(c);
            }
        }
        if groups.is_empty() {
            return Vec::new();
        }

        // The cable first: it charges, and the dongle has nothing to add then.
        let mut found = None;
        let mut pids: Vec<u16> = groups.keys().copied().collect();
        pids.sort_by_key(|pid| *pid != WIRED);
        for pid in pids {
            let label = if pid == WIRED { "cable" } else { "dongle" };
            self.diag
                .push(format!("[Lamzu] pid={pid:04x} ({label}) '{NAME}'"));
            let Some(c) = groups[&pid]
                .iter()
                .find(|c| c.interface == INTERFACE && c.usage_page == USAGE_PAGE)
            else {
                self.diag.push(format!(
                    "  接口 {INTERFACE} 上没有 usage page {USAGE_PAGE:#06x} 的集合：未发送"
                ));
                continue;
            };
            if let Some(r) = self.read(c) {
                found = Some(r);
                break;
            }
        }

        let now = Instant::now();
        if let Some((batt, chg)) = found {
            self.last = Some((batt, chg, now));
            return vec![device("lamzu", NAME, batt, chg, true, false)];
        }
        if let Some((batt, chg, t)) = self.last {
            if now.duration_since(t) < ASLEEP_KEEP {
                return vec![device("lamzu", NAME, batt, chg, false, true)];
            }
        }
        Vec::new()
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }
}

fn device(key: &str, name: &str, level: u8, charging: bool, online: bool, stale: bool) -> Device {
    Device {
        key: key.into(),
        name: name.into(),
        level,
        charging,
        online,
        kind: Kind::Mouse,
        source: Source::Hid,
        stale,
        approx: String::new(),
    }
}
