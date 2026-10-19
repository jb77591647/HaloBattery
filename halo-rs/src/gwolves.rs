//! G-Wolves wireless mice on the shared 8K receiver (33E4:3854), on a model's
//! own receiver, or on the cable. Source: G-Wolves' own web driver, mouse.xyz.
//!
//! Eleven mice share the 8K receiver, all "IsNewProtocol": the shared JM
//! family exchange (`crate::jm`). Models with a receiver of their own speak
//! either the same exchange or the older getOldBattery one (`00 02 8f`,
//! byte 3 = 01 over a receiver, 00 on the cable; reply `a1 02 8f .. <chg>
//! <batt>`). A model's receiver and cable share one icon; the cable names the
//! model and wins while it charges.
//!
//! Collection choice, as the web driver does it: only a collection with
//! exactly a 64-byte feature report (65 with the id byte,
//! `hid::feature_len`) is written to.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};
use crate::jm;

const VID: u16 = 0x33E4;
const RECEIVER: u16 = 0x3854;
const FEATURE_LENGTH: u16 = 65;
const REPLY_TRIES: u32 = 15;
const ASLEEP_KEEP: Duration = Duration::from_secs(300);
const DEFAULT_NAME: &str = "G-Wolves mouse";

/// The mice on the shared receiver: their cable pids name the model.
const WIRED: &[(u16, &str)] = &[
    (0x5418, "G-Wolves HTS Plus"),
    (0x5419, "G-Wolves HTS Plus"),
    (0x5219, "G-Wolves HTS Plus Pro"),
    (0x4718, "G-Wolves Lycan"),
    (0x4719, "G-Wolves Lycan"),
    (0x5618, "G-Wolves HTXU"),
    (0x5619, "G-Wolves HTXU"),
    (0x3619, "G-Wolves Fenrir Pro"),
    (0x3519, "G-Wolves Fenrir Asym"),
    (0x2719, "G-Wolves HTX Mini"),
    (0x4219, "G-Wolves WARG"),
];

/// (pid, model name, the model's icon/receiver id, new protocol, on the cable)
const MODELS: &[(u16, &str, u16, bool, bool)] = &[
    (0x3808, "G-Wolves HTM Plus", 0x3817, true, true),
    (0x3817, "G-Wolves HTM Plus", 0x3817, true, false),
    (0x6808, "G-Wolves HSK Pro 2.0", 0x6817, true, true),
    (0x6817, "G-Wolves HSK Pro 2.0", 0x6817, true, false),
    (0x5608, "G-Wolves HTXU", 0x5617, true, true),
    (0x5617, "G-Wolves HTXU", 0x5617, true, false),
    (0x3608, "G-Wolves Fenrir Pro", 0x3617, true, true),
    (0x3617, "G-Wolves Fenrir Pro", 0x3617, true, false),
    (0x3908, "G-Wolves VUK", 0x3917, false, true),
    (0x3917, "G-Wolves VUK", 0x3917, false, false),
    (0x7904, "G-Wolves HT-S2", 0x7913, false, true),
    (0x7913, "G-Wolves HT-S2", 0x7913, false, false),
    (0x3708, "G-Wolves Fenrir Max", 0x3717, false, true),
    (0x3717, "G-Wolves Fenrir Max", 0x3717, false, false),
    (0x5308, "G-Wolves HTS Ultra", 0x5317, false, true),
    (0x5317, "G-Wolves HTS Ultra", 0x5317, false, false),
    (0x7704, "G-Wolves HTR", 0x7713, false, true),
    (0x7713, "G-Wolves HTR", 0x7713, false, false),
    (0x3508, "G-Wolves Fenrir", 0x3517, false, true),
    (0x3517, "G-Wolves Fenrir", 0x3517, false, false),
    (0x7908, "G-Wolves HT-S2 Pro", 0x7917, false, true),
    (0x7917, "G-Wolves HT-S2 Pro", 0x7917, false, false),
    (0x5808, "G-Wolves HSK Pro", 0x5817, false, true),
    (0x5817, "G-Wolves HSK Pro", 0x5817, false, false),
    (0x5807, "G-Wolves HSK Pro", 0x5817, false, false),
    (0x2708, "G-Wolves HTX Mini", 0x2717, false, true),
    (0x2717, "G-Wolves HTX Mini", 0x2717, false, false),
    (0x5408, "G-Wolves HTS Plus", 0x5417, false, true),
    (0x5417, "G-Wolves HTS Plus", 0x5417, false, false),
    (0x5407, "G-Wolves HTS Plus", 0x5417, false, false),
    (0x5708, "G-Wolves HTX", 0x5717, false, true),
    (0x5717, "G-Wolves HTX", 0x5717, false, false),
    (0x5707, "G-Wolves HTX", 0x5717, false, false),
    (0x5908, "G-Wolves HSK Plus", 0x5917, false, true),
    (0x5917, "G-Wolves HSK Plus", 0x5917, false, false),
    (0x5907, "G-Wolves HSK Plus", 0x5917, false, false),
    (0x7204, "G-Wolves HSK Lite", 0x7203, false, true),
    (0x7203, "G-Wolves HSK Lite", 0x7203, false, false),
    (0x7708, "G-Wolves HTR Pro", 0x7717, false, true),
    (0x7717, "G-Wolves HTR Pro", 0x7717, false, false),
    (0x5804, "G-Wolves HSK Pro ACE", 0x5803, false, true),
    (0x5803, "G-Wolves HSK Pro ACE", 0x5803, false, false),
    (0x5404, "G-Wolves HTS Plus ACE", 0x5403, false, true),
    (0x5403, "G-Wolves HTS Plus ACE", 0x5403, false, false),
    (0x5704, "G-Wolves HTX ACE", 0x5703, false, true),
    (0x5703, "G-Wolves HTX ACE", 0x5703, false, false),
    (0x5904, "G-Wolves HSK Plus ACE", 0x5903, false, true),
    (0x5903, "G-Wolves HSK Plus ACE", 0x5903, false, false),
];

pub struct GWolves {
    diag: Vec<String>,
    /// pid -> the collection that answered, retried first.
    path: BTreeMap<u16, String>,
    /// The model name, once seen on the cable.
    name: Option<String>,
    last: Option<(u8, bool, Instant)>,
    model_last: BTreeMap<u16, (u8, bool, Instant)>,
}

impl Default for GWolves {
    fn default() -> Self {
        GWolves {
            diag: Vec::new(),
            path: BTreeMap::new(),
            name: None,
            last: None,
            model_last: BTreeMap::new(),
        }
    }
}

impl GWolves {
    /// One exchange on one collection; new or old protocol by the model.
    fn read(&mut self, c: &Collection, pid: Option<u16>) -> Option<(u8, bool)> {
        let model = pid.and_then(|p| MODELS.iter().find(|m| m.0 == p));
        let (request, old) = match model {
            Some(m) if !m.3 => (jm::old_request(m.4), true),
            _ => (jm::query_frame(), false),
        };
        let what = if old { "0x8f" } else { "0x83" };
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        if !hid.set_feature(&request) {
            self.diag
                .push("    set_feature 被拒（这里没有 64 字节 feature report）".into());
            return None;
        }
        for _ in 0..REPLY_TRIES {
            std::thread::sleep(Duration::from_millis(50));
            if let Some(resp) = hid.get_feature_report(0, 65) {
                let parsed = if old {
                    jm::parse_old(&resp)
                } else {
                    jm::parse_feature(&resp)
                };
                if let Some(found) = parsed {
                    return Some(found);
                }
            }
        }
        self.diag
            .push(format!("    请求 {what} 无 a1 应答（鼠标休眠或已关机）"));
        None
    }

    /// The one collection with a 65-byte feature report, cached per pid.
    fn pick(&mut self, pid: u16, ifaces: &[&Collection]) -> Option<Collection> {
        if let Some(p) = self.path.get(&pid) {
            if ifaces.iter().any(|c| &c.path == p) {
                return ifaces.iter().find(|c| &c.path == p).map(|c| (*c).clone());
            }
        }
        for c in ifaces {
            let n = hid::feature_len(&c.path);
            self.diag.push(format!(
                "  iface={} usage={:04x}:{:04x} feature 长度={:?}",
                c.interface, c.usage_page, c.usage, n
            ));
            if n == Some(FEATURE_LENGTH) {
                self.path.insert(pid, c.path.clone());
                return Some((*c).clone());
            }
        }
        self.diag
            .push("  没有 64 字节 feature report 的集合：未发送".into());
        None
    }

    fn read_pid(&mut self, pid: u16, ifaces: &[&Collection]) -> Option<(u8, bool)> {
        let c = self.pick(pid, ifaces)?;
        self.read(&c, Some(pid))
    }
}

impl crate::provider::Provider for GWolves {
    fn name(&self) -> &'static str {
        "gwolves"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);
        if infos.is_empty() {
            return Vec::new();
        }

        let mut shared: BTreeMap<u16, Vec<&Collection>> = BTreeMap::new();
        let mut models: BTreeMap<u16, BTreeMap<u16, Vec<&Collection>>> = BTreeMap::new();
        for c in &infos {
            if c.pid == RECEIVER || WIRED.iter().any(|(p, _)| *p == c.pid) {
                shared.entry(c.pid).or_default().push(c);
            } else if let Some(m) = MODELS.iter().find(|m| m.0 == c.pid) {
                models.entry(m.2).or_default().entry(c.pid).or_default().push(c);
            }
        }

        let mut out = Vec::new();
        // Models with a receiver of their own: the cable first (it charges).
        for (model, pids) in &models {
            let name = MODELS.iter().find(|m| m.2 == *model).map(|m| m.1).unwrap();
            let key = format!("gwolves:{model:04x}");
            let mut found = None;
            let mut pids: Vec<u16> = pids.keys().copied().collect();
            pids.sort_by_key(|pid| {
                !MODELS.iter().find(|m| m.0 == *pid).is_some_and(|m| m.4)
            });
            for pid in pids {
                let wired = MODELS.iter().find(|m| m.0 == pid).is_some_and(|m| m.4);
                self.diag.push(format!(
                    "[G-Wolves] pid={pid:04x} '{name}'（{}）",
                    if wired { "cable" } else { "receiver" }
                ));
                if let Some(r) = self.read_pid(pid, &models[model][&pid]) {
                    found = Some(r);
                    break;
                }
            }
            let now = Instant::now();
            if let Some((batt, chg)) = found {
                self.model_last.insert(*model, (batt, chg, now));
                out.push(Device {
                    key: key.into(),
                    name: name.into(),
                    level: batt,
                    charging: chg,
                    online: true,
                    kind: Kind::Mouse,
                    source: Source::Hid,
                    stale: false,
                    approx: String::new(),
                });
            } else if let Some((batt, chg, t)) = self.model_last.get(model) {
                if now.duration_since(*t) < ASLEEP_KEEP {
                    out.push(Device {
                        key: key.into(),
                        name: name.into(),
                        level: *batt,
                        charging: *chg,
                        online: false,
                        kind: Kind::Mouse,
                        source: Source::Hid,
                        stale: true,
                        approx: String::new(),
                    });
                }
            }
        }

        if shared.is_empty() {
            return out;
        }

        // The shared receiver: the cable first - it names the model and charges.
        let mut readings: Vec<(u8, bool)> = Vec::new();
        let mut pids: Vec<u16> = shared.keys().copied().collect();
        pids.sort_by_key(|pid| *pid == RECEIVER);
        for pid in pids {
            if let Some((_, name)) = WIRED.iter().find(|(p, _)| *p == pid) {
                self.name = Some(name.to_string());
            }
            self.diag.push(format!(
                "[G-Wolves] pid={pid:04x} '{}'",
                shared[&pid].first().map(|c| c.product.clone()).unwrap_or_default()
            ));
            if let Some(r) = self.read_pid(pid, &shared[&pid]) {
                readings.push(r);
                if r.1 {
                    break; // on the cable: the receiver has nothing to add
                }
            }
        }
        let name = self.name.clone().unwrap_or_else(|| DEFAULT_NAME.into());
        let now = Instant::now();
        if let Some((batt, chg)) = readings.first().copied() {
            self.last = Some((batt, chg, now));
            out.push(Device {
                key: "gwolves".into(),
                name,
                level: batt,
                charging: chg,
                online: true,
                kind: Kind::Mouse,
                source: Source::Hid,
                stale: false,
                approx: String::new(),
            });
        } else if let Some((batt, chg, t)) = self.last {
            if now.duration_since(t) < ASLEEP_KEEP {
                out.push(Device {
                    key: "gwolves".into(),
                    name,
                    level: batt,
                    charging: chg,
                    online: false,
                    kind: Kind::Mouse,
                    source: Source::Hid,
                    stale: true,
                    approx: String::new(),
                });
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
    fn model_table_is_consistent() {
        for (pid, _name, _model, new, wired) in MODELS {
            assert_ne!(*pid, RECEIVER);
            // A cable pid of a model must never collide with a receiver id.
            if *wired {
                assert!(!MODELS.iter().any(|m| m.2 == *pid && m.2 != m.0),
                    "cable pid {pid:#06x} doubles as a receiver id");
            }
            let _ = new;
        }
        // The shared receiver's wired pids never overlap MODELS.
        for (pid, _) in WIRED {
            assert!(!MODELS.iter().any(|m| m.0 == *pid), "wired pid {pid:#06x} in MODELS");
        }
    }
}
