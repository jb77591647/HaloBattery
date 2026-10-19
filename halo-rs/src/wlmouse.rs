//! WLmouse mice (Beast X, Beast X Max, Beast X Mini Pro; 8K and 1K receivers),
//! protocol reverse-engineered by @len0c (inconutwo/mouse-battery-tray, MIT).
//!
//! The feature request rides the shared JM family exchange (`crate::jm`); the
//! fallback is the mouse's own periodic heartbeat input report. One icon per
//! mouse: a cabled mouse shows up in Windows under its own pid while the
//! receiver stays plugged in, and the source that reports charging wins.
//!
//! A receiver whose mouse is switched off is walked at most every fifth poll
//! once nothing is shown: each walk sends the feature request to every 0xFFFF
//! collection - each refusal costs ~0.75 s - and then listens ~2 s, and a
//! switched-off mouse used to pay that on every poll forever (upstream #62).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::jm;

const VIDS: &[u16] = &[0x36A7];

/// pid -> name. A mouse on the cable shows up under its own pid.
const KNOWN: &[(u16, &str)] = &[
    (0xA887, "WLmouse Beast X"),
    (0xA868, "WLmouse Beast X Mini Pro"),
    (0xA880, "WLmouse Beast X Max"), // 8K receiver, confirmed on hardware
];

/// Receiver pids (a cabled mouse enumerates with its own pid).
const RECEIVERS: &[u16] = &[0xA887, 0xA868, 0xA880];

/// How long a silent mouse keeps its greyed icon before it is hidden.
const ASLEEP_KEEP: Duration = Duration::from_secs(300);

/// The first polls of a receiver always walk, so a mouse that is just waking
/// up is found at full rate; once nothing is shown, only every N-th does.
const BACKOFF_FIRST: u32 = 3;
const BACKOFF_EVERY: u32 = 5;

const REPLY_TRIES: u32 = 15;

pub struct WLmouse {
    diag: Vec<String>,
    last: Option<(u8, bool, Instant)>,
    name: Option<String>,
    silent: u32,
    silent_sig: Option<Vec<(u16, usize)>>,
    skip: u32,
}

impl Default for WLmouse {
    fn default() -> Self {
        WLmouse {
            diag: Vec::new(),
            last: None,
            name: None,
            silent: 0,
            silent_sig: None,
            skip: 0,
        }
    }
}

impl WLmouse {
    /// One feature exchange on one 0xFFFF collection.
    fn read_feature(&mut self, c: &Collection) -> Option<(u8, bool)> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        if !hid.set_feature(&jm::query_frame()) {
            self.diag
                .push("    set_feature 被拒（这里没有 64 字节 feature report）".into());
            return None;
        }
        for _ in 0..REPLY_TRIES {
            std::thread::sleep(Duration::from_millis(50));
            for len in [65usize, 64] {
                if let Some(resp) = hid.get_feature(len) {
                    if let Some(found) = jm::parse_feature(&resp) {
                        return Some(found);
                    }
                }
            }
        }
        self.diag.push("    0x83 无应答".into());
        None
    }

    /// The fallback: listen for the mouse's own heartbeat input report.
    fn listen(&mut self, c: &Collection, window: Duration) -> Option<(u8, bool)> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        let deadline = Instant::now() + window;
        while Instant::now() < deadline {
            if let Some(data) = hid.read(20) {
                if let Some(found) = jm::parse_heartbeat(&data) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// Every 0xFFFF collection of one pid, best collection first, then the
    /// heartbeat listen on the vendor collections (2 s in total, split).
    fn read_group(&mut self, ifaces: &[&Collection]) -> Option<(u8, bool)> {
        let mut vendor: Vec<&&Collection> = ifaces
            .iter()
            .filter(|c| c.usage_page == 0xFFFF)
            .collect();
        vendor.sort_by_key(|c| c.usage != 0);
        for c in vendor {
            self.diag.push(format!(
                "  iface={} usage={:04x}:{:04x}",
                c.interface, c.usage_page, c.usage
            ));
            if let Some(found) = self.read_feature(c) {
                return Some(found);
            }
        }
        // Listening on all of a receiver's interfaces took 2 s each; the first
        // two vendor-page collections are the ones the heartbeat reaches.
        let listen: Vec<&&Collection> = ifaces
            .iter()
            .filter(|c| c.usage_page >= 0xFF00)
            .take(2)
            .collect();
        let each = Duration::from_secs(2) / listen.len().max(1) as u32;
        for c in listen {
            if let Some(found) = self.listen(c, each) {
                return Some(found);
            }
        }
        None
    }
}

impl crate::provider::Provider for WLmouse {
    fn name(&self) -> &'static str {
        "wlmouse"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let mut infos = Vec::new();
        for vid in VIDS {
            infos.extend(hid::enumerate(*vid));
        }
        if infos.is_empty() {
            return Vec::new();
        }

        let mut groups: BTreeMap<u16, Vec<&Collection>> = BTreeMap::new();
        for c in &infos {
            groups.entry(c.pid).or_default().push(c);
        }

        // The backoff: while something is shown, or during the first tries,
        // every poll walks; once nothing is shown, only every BACKOFF_EVERY-th
        // does - at once when the receiver's device set changes.
        let sig: Vec<(u16, usize)> = groups.iter().map(|(pid, v)| (*pid, v.len())).collect();
        let now = Instant::now();
        let fresh = self
            .last
            .is_some_and(|(_, _, t)| now.duration_since(t) < ASLEEP_KEEP);
        if !fresh {
            if self.silent >= BACKOFF_FIRST
                && self.silent_sig.as_deref() == Some(&sig[..])
                && self.skip < BACKOFF_EVERY - 1
            {
                self.skip += 1;
                return Vec::new();
            }
            self.skip = 0;
        }

        let is_receiver = |pid: u16, ifaces: &[&Collection]| {
            RECEIVERS.contains(&pid)
                || ifaces
                    .first()
                    .is_some_and(|c| c.product.to_uppercase().contains("RECEIVER"))
        };

        let mut readings: Vec<(u8, bool, u16)> = Vec::new();
        // The mouse on the cable first, then the receiver.
        let mut order: Vec<u16> = groups.keys().copied().collect();
        order.sort_by_key(|pid| is_receiver(*pid, &groups[pid]));
        for pid in order {
            let ifaces = &groups[&pid];
            if let Some((_, true, _)) = readings.first() {
                if is_receiver(pid, ifaces) {
                    self.diag
                        .push(format!("[WLmouse] pid={pid:04x}: 鼠标已上数据线，跳过接收器"));
                    continue;
                }
            }
            let product = ifaces.first().map(|c| c.product.clone()).unwrap_or_default();
            if let Some((_, known)) = KNOWN.iter().find(|(k, _)| *k == pid) {
                self.name = Some(known.to_string());
            } else if self.name.is_none() && !product.is_empty() {
                let n = if product.to_lowercase().contains("wl") {
                    product.clone()
                } else {
                    format!("WLmouse {product}")
                };
                self.name = Some(n);
            }
            self.diag
                .push(format!("[WLmouse] pid={pid:04x} product='{product}'"));
            if let Some(found) = self.read_group(ifaces) {
                readings.push((found.0, found.1, pid));
            }
        }
        let name = self.name.clone().unwrap_or_else(|| "WLmouse".into());

        if let Some((batt, chg, _)) = readings
            .iter()
            .copied()
            .find(|(_, chg, _)| *chg)
            .or_else(|| readings.first().copied())
        {
            self.last = Some((batt, chg, Instant::now()));
            self.silent = 0;
            self.silent_sig = None;
            self.skip = 0;
            return vec![Device {
                key: "wlmouse".into(),
                name,
                level: batt,
                charging: chg,
                online: true,
                kind: Kind::Mouse,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            }];
        }

        // The receiver cannot tell a switched-off mouse from one that fell
        // asleep: keep the last value greyed for a while, then hide it.
        self.silent += 1;
        self.silent_sig = Some(sig);
        if let Some((batt, chg, t)) = self.last {
            if Instant::now().duration_since(t) < ASLEEP_KEEP {
                return vec![Device {
                    key: "wlmouse".into(),
                    name,
                    level: batt,
                    charging: chg,
                    online: false,
                    kind: Kind::Mouse,
                    source: Source::Hid,
                    stale: true,
                    approx: String::new(),
                }];
            }
        }
        Vec::new()
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }
}
