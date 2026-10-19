//! Persistent per-device state: user renames and the battery history.
//!
//! A plain text file under %APPDATA%\HaloBattery instead of JSON + serde:
//! the file has exactly two record kinds, and staying dependency-free keeps
//! the release binary where it belongs (well under 9 MB). Line formats:
//!
//! ```text
//! r bt:4142D08DA637 耳机          <- renamed to 耳机
//! h steelseries:22A1 1760854800 67  <- level 67 seen at unix time ...
//! ```
//!
//! History records only *changes* - a level that sits still appends nothing,
//! so a headset parked at 80 % for an hour costs one line, not 1800.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

const HISTORY_KEEP: usize = 120;

pub struct HistoryPoint {
    pub ts: u64,
    pub level: u8,
}

#[derive(Default)]
pub struct Store {
    /// device key -> user-chosen display name
    pub renames: HashMap<String, String>,
    /// device key -> [(unix time, level)] of level changes, oldest first
    pub history: HashMap<String, Vec<HistoryPoint>>,
    path: Option<PathBuf>,
    dirty_history: bool,
}

fn file_path() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    let dir = PathBuf::from(base).join("HaloBattery");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("store.txt"))
}

impl Store {
    pub fn load() -> Store {
        let mut store = Store {
            path: file_path(),
            ..Default::default()
        };
        let Some(path) = store.path.clone() else {
            return store;
        };
        let Ok(f) = std::fs::File::open(&path) else {
            return store;
        };
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            let line = line.trim();
            let Some((tag, rest)) = line.split_once(' ') else { continue };
            match tag {
                "r" => {
                    let Some((key, name)) = rest.split_once(' ') else { continue };
                    if name.is_empty() {
                        store.renames.remove(key);
                    } else {
                        store.renames.insert(key.to_string(), name.to_string());
                    }
                }
                "h" => {
                    let mut it = rest.split(' ');
                    let (Some(key), Some(ts), Some(level)) = (it.next(), it.next(), it.next())
                    else {
                        continue;
                    };
                    let (Ok(ts), Ok(level)) = (ts.parse::<u64>(), level.parse::<u8>()) else {
                        continue;
                    };
                    let hist = store.history.entry(key.to_string()).or_default();
                    // same second AND same level is a duplicate line; two
                    // changes inside one second are both kept (the first
                    // records how it got there, the last where it is)
                    if hist.last().is_some_and(|p| p.ts == ts && p.level == level) {
                        continue;
                    }
                    hist.push(HistoryPoint { ts, level });
                }
                _ => {}
            }
        }
        store.dirty_history = false;
        store.compact();
        // rewrite in a canonical form: renames first, history after
        let mut out = String::new();
        for (key, name) in &store.renames {
            out.push_str(&format!("r {key} {name}\n"));
        }
        for (key, v) in &store.history {
            for p in v {
                out.push_str(&format!("h {key} {} {}\n", p.ts, p.level));
            }
        }
        let _ = std::fs::write(&path, out);
        store
    }

    /// Trim every history to the newest HISTORY_KEEP points.
    fn compact(&mut self) {
        for v in self.history.values_mut() {
            if v.len() > HISTORY_KEEP {
                v.drain(..v.len() - HISTORY_KEEP);
            }
        }
    }

    pub fn name_for<'a>(&'a self, key: &'a str, fallback: &'a str) -> &'a str {
        match self.renames.get(key) {
            Some(n) if !n.is_empty() => n,
            _ => fallback,
        }
    }

    pub fn set_rename(&mut self, key: &str, name: &str) {
        if name.trim().is_empty() {
            self.renames.remove(key);
        } else {
            self.renames.insert(key.to_string(), name.trim().to_string());
        }
        self.save();
    }

    /// Records the level when it moved; returns true when a line was written.
    pub fn record_level(&mut self, key: &str, level: u8) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let hist = self.history.entry(key.to_string()).or_default();
        if hist.last().is_some_and(|p| p.level == level) {
            return false;
        }
        hist.push(HistoryPoint { ts: now, level });
        self.compact();
        self.dirty_history = true;
        true
    }

    pub fn flush_history(&mut self) {
        if !self.dirty_history {
            return;
        }
        self.dirty_history = false;
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let mut out = String::new();
        for (key, name) in &self.renames {
            out.push_str(&format!("r {key} {name}\n"));
        }
        for (key, v) in &self.history {
            for p in v {
                out.push_str(&format!("h {key} {} {}\n", p.ts, p.level));
            }
        }
        if let Ok(mut f) = std::fs::File::create(path) {
            let _ = f.write_all(out.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Both tests repoint %APPDATA% at their own temp dir; cargo runs them in
    /// parallel threads, and a `set_var` from one would silently redirect the
    /// other's Store::load(). One lock keeps them serialized.
    static APPDATA_LOCK: Mutex<()> = Mutex::new(());

    /// Full round trip against a throwaway %APPDATA%.
    #[test]
    fn round_trip() {
        let _g = APPDATA_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("halo-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("APPDATA", &dir);

        {
            let mut s = Store::load();
            s.set_rename("bt:4142D08DA637", "耳机");
            assert_eq!(s.name_for("bt:4142D08DA637", "HM-22"), "耳机");
            assert_eq!(s.name_for("unknown", "HM-22"), "HM-22");
            assert!(s.record_level("steelseries:22A1", 80));
            assert!(!s.record_level("steelseries:22A1", 80), "unchanged level records nothing");
            assert!(s.record_level("steelseries:22A1", 75));
            s.flush_history();
        }
        {
            let s = Store::load();
            assert_eq!(s.renames.get("bt:4142D08DA637").map(String::as_str), Some("耳机"));
            let hist = &s.history["steelseries:22A1"];
            assert_eq!(hist.len(), 2);
            assert_eq!(hist[0].level, 80);
            assert_eq!(hist[1].level, 75);
        }
        // an empty rename clears the entry
        {
            let mut s = Store::load();
            s.set_rename("bt:4142D08DA637", "");
            assert!(!s.renames.contains_key("bt:4142D08DA637"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// History keeps only the newest HISTORY_KEEP points.
    #[test]
    fn history_trims() {
        let _g = APPDATA_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("halo-store-trim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("APPDATA", &dir);
        let mut s = Store::load();
        for i in 0..(HISTORY_KEEP + 30) as u8 {
            s.record_level("k", i);
        }
        assert_eq!(s.history["k"].len(), HISTORY_KEEP);
        assert_eq!(s.history["k"].last().unwrap().level, (HISTORY_KEEP + 29) as u8);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
