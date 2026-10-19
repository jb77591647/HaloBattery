//! JBL Quantum 910 Wireless (0ecb:2088), over its receiver's vendor
//! collection — port of providers/jbl.py.
//!
//! The headset *pushes* its reports; there is no request to send:
//!
//!   * report 0x08 — battery, byte 1 = percent (confirmed pattern 08 1e = 30%);
//!   * report 0x09 — power/link state, byte 1 = 0 off / 1 on, not a level;
//!   * report 0x2f — microphone mute, not a level.
//!
//! The headset can stay quiet for a very long time (a real unit spoke only
//! when it was plugged into its charger), and a report that arrives while the
//! collection is closed is lost. So a reader thread keeps the collection open
//! all the time, and poll() only takes what has been heard — it never waits,
//! so it cannot hold up the other providers. The last level heard stays
//! visible, greyed out, until the headset talks again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::devices::{Device, Kind, Source};
use crate::hid;
use crate::provider::Provider;

const JBL_VID: u16 = 0x0ECB;
const JBL_PID_QUANTUM910: u16 = 0x2088;

const USAGE_PAGE: u16 = 0xFF13;
const USAGE: u16 = 0x0001;

const REPORT_ID_BATTERY: u8 = 0x08;
const REPORT_ID_MUTE: u8 = 0x2F;
const REPORT_ID_POWER: u8 = 0x09;

const READ_TIMEOUT_MS: u32 = 250;

fn name_of(pid: u16) -> Option<&'static str> {
    match pid {
        JBL_PID_QUANTUM910 => Some("JBL Quantum 910 Wireless"),
        _ => None,
    }
}

#[derive(Default)]
struct Heard {
    /// Newest battery percent since the last take().
    level: Option<u8>,
    /// Newest 0x09 state.
    power: Option<bool>,
    /// Diagnostics since the last take().
    lines: Vec<String>,
    reports: u32,
}

/// The shared half of a reader thread. `dead` marks a thread that failed to
/// open (or whose receiver went away) and must be replaced.
struct Reader {
    heard: Mutex<Heard>,
    stop: AtomicBool,
    dead: AtomicBool,
}

impl Reader {
    fn spawn(path: String) -> Arc<Reader> {
        let reader = Arc::new(Reader {
            heard: Mutex::new(Heard::default()),
            stop: AtomicBool::new(false),
            dead: AtomicBool::new(false),
        });
        let worker = reader.clone();
        std::thread::spawn(move || {
            let Some(hid) = hid::Hid::open(&path, 64, 64) else {
                worker
                    .heard
                    .lock()
                    .unwrap()
                    .lines
                    .push("  打开失败".into());
                worker.dead.store(true, Ordering::SeqCst);
                return;
            };
            loop {
                if worker.stop.load(Ordering::SeqCst) {
                    return;
                }
                // A timeout and an unplug both read as None; poll() watches the
                // enumeration and stops the thread when the path is gone, so
                // looping on None here only costs the 250 ms wait.
                let Some(r) = hid.read(READ_TIMEOUT_MS) else {
                    continue;
                };
                let mut heard = worker.heard.lock().unwrap();
                heard.reports += 1;
                if r.len() <= 1 {
                    continue;
                }
                match r[0] {
                    REPORT_ID_BATTERY if r[1] <= 100 => {
                        heard.level = Some(r[1]);
                    }
                    REPORT_ID_BATTERY => {
                        heard
                            .lines
                            .push(format!("  电量报告字节超范围：{:02x?}", &r[..2]));
                    }
                    REPORT_ID_POWER => {
                        heard.power = Some(r[1] != 0);
                        heard.lines.push(format!(
                            "  电源报告：耳机{}",
                            if r[1] != 0 { "开机" } else { "关机" }
                        ));
                    }
                    REPORT_ID_MUTE => {} // mute state, not a level
                    _ => {}
                }
            }
        });
        reader
    }

    fn take(&self) -> Heard {
        let mut heard = self.heard.lock().unwrap();
        std::mem::take(&mut *heard)
    }
}

#[derive(Default)]
pub struct Jbl {
    last: HashMap<String, u8>,
    power: HashMap<String, bool>,
    readers: HashMap<String, Arc<Reader>>,
    diag: Vec<String>,
}

impl Jbl {
    /// Whatever the headset has sent since the last poll, without waiting.
    fn listen(&mut self, path: &str) -> Option<u8> {
        let fresh = !self.readers.contains_key(path);
        if fresh {
            self.readers.insert(path.to_string(), Reader::spawn(path.to_string()));
        }
        let reader = self.readers.get(path).unwrap();
        let heard = reader.take();
        self.diag.extend(heard.lines);
        if let Some(on) = heard.power {
            self.power.insert(path.to_string(), on);
        }
        if fresh && heard.reports == 0 {
            self.diag.push("  新读线程，还没听到报告".into());
        }
        if reader.dead.load(Ordering::SeqCst) {
            // open failed or the receiver went away: try again next poll
            self.readers.remove(path);
        }
        heard.level
    }
}

impl Provider for Jbl {
    fn name(&self) -> &'static str {
        "jbl"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(JBL_VID);
        let mut out = Vec::new();
        let mut present: Vec<String> = Vec::new();

        for pid in [JBL_PID_QUANTUM910] {
            let Some(name) = name_of(pid) else { continue };
            let mine: Vec<_> = infos.iter().filter(|d| d.pid == pid).collect();
            if mine.is_empty() {
                continue;
            }
            // Pick the collection by usage, never by interface number or
            // position: a real receiver shows exactly one vendor collection,
            // ff13:0001, and the Linux reference reaches it the same way.
            let picked = mine
                .iter()
                .find(|d| d.usage_page == USAGE_PAGE && d.usage == USAGE)
                .unwrap_or_else(|| {
                    self.diag.push(format!(
                        "  {} 个集合里没有 {USAGE_PAGE:04x}:{USAGE:04x}，用第一个",
                        mine.len()
                    ));
                    &mine[0]
                });
            let key = format!("jbl:{pid:04x}");
            let path = picked.path.clone();
            present.push(path.clone());
            self.diag.push(format!(
                "[JBL] pid={pid:04x} '{name}' iface={} {:04x}:{:04x}",
                picked.interface, picked.usage_page, picked.usage
            ));

            let level = self.listen(&path);
            if let Some(level) = level {
                self.last.insert(path, level);
                out.push(Device {
                    key,
                    name: name.into(),
                    level,
                    charging: false,
                    online: true,
                    kind: Kind::Headset,
                    source: Source::Hid,
                    stale: false,
                    approx: String::new(),
                });
                continue;
            }
            if let Some(&last) = self.last.get(&path) {
                self.diag.push("  没有新报告，保留上次读数（灰显）".into());
                out.push(Device {
                    key,
                    name: name.into(),
                    level: last,
                    charging: false,
                    online: false,
                    kind: Kind::Headset,
                    source: Source::Hid,
                    stale: true,
                    approx: String::new(),
                });
            } else if self.power.get(&path) == Some(&false) {
                self.diag.push("  还没听到报告（耳机上次是关机状态）".into());
            } else {
                self.diag.push("  还没听到报告".into());
            }
        }

        // A reader whose collection left the tree stops within one read timeout.
        self.readers.retain(|path, reader| {
            if present.contains(path) {
                true
            } else {
                reader.stop.store(true, Ordering::SeqCst);
                false
            }
        });
        out
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diag.clone()
    }
}
