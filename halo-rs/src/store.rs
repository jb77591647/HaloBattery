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

/// How long the drain window may reach back before the estimate is stale.
/// Wireless mice drain a few percent a day, so a meaningful window spans
/// days, not hours.
const DRAIN_WINDOW_MAX: u64 = 60 * 24 * 3600;
/// A descent needs this much drop and wall time to mean anything: below it
/// the slope is quantisation noise (one percent is a lot of minutes).
const MIN_DROP: u8 = 2;
const MIN_SPAN: u64 = 600;
/// The drain evidence summed over all legs must span at least this long
/// before an extrapolation is shown. A fresh history (one short burst after
/// unboxing or a charge) would otherwise project one heavy session onto the
/// whole battery - the "6 hours left" that ATK's own 500-hour rating laughs at.
const MIN_TOTAL_SPAN: u64 = 3600;
/// Cap on the extrapolation itself. A headset estimate past a day was once
/// called absurd - wrong for wireless mice, which honestly run for weeks.
/// Past 60 days the slope says more about quantisation than about battery.
const REMAIN_MAX: u64 = 60 * 24 * 3600;

/// Drain rate from the whole history, not just the newest leg. Each
/// non-increasing run between charges contributes its drop and span; the
/// estimate uses the drop-weighted average rate (total span / total drop).
///
/// Why not the newest leg alone: a mouse's instantaneous drain is dominated
/// by what it is doing right now - thirty minutes of 8K gaming extrapolates
/// to "hours left" while the same device idles for weeks. Summing every leg
/// weights each observed percent equally, so one frantic session barely
/// moves a multi-week average, and idle days count too (users want calendar
/// time, matching how the vendor quotes endurance).
fn remaining_secs_impl(hist: &[HistoryPoint]) -> Option<u64> {
    if hist.len() < 2 {
        return None;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let cutoff = now.saturating_sub(DRAIN_WINDOW_MAX);

    /// A leg counts when its own drop and span clear the noise floor.
    fn close_leg(run: &[HistoryPoint], legs: &mut Vec<(i64, u64)>) {
        if run.len() < 2 {
            return;
        }
        let drop = run.first().unwrap().level as i64 - run.last().unwrap().level as i64;
        let span = run.last().unwrap().ts.saturating_sub(run.first().unwrap().ts);
        if drop >= MIN_DROP as i64 && span >= MIN_SPAN {
            legs.push((drop, span));
        }
    }

    // split into non-increasing runs; a rise (charge or a report jump up)
    // closes the leg. Points outside the window are skipped entirely.
    let mut legs: Vec<(i64, u64)> = Vec::new();
    let mut seg_start: Option<usize> = None;
    for i in 0..hist.len() {
        if hist[i].ts < cutoff {
            close_leg(&hist[seg_start.unwrap_or(i)..i], &mut legs);
            seg_start = None;
            continue;
        }
        if i > 0 && hist[i].level > hist[i - 1].level {
            close_leg(&hist[seg_start.unwrap_or(i)..i], &mut legs);
            seg_start = Some(i);
        } else if seg_start.is_none() {
            seg_start = Some(i);
        }
    }
    if let Some(s) = seg_start {
        close_leg(&hist[s..], &mut legs);
    }

    let total_drop: i64 = legs.iter().map(|(d, _)| d).sum();
    let total_span: u64 = legs.iter().map(|(_, s)| s).sum();
    if total_drop < MIN_DROP as i64 || total_span < MIN_TOTAL_SPAN {
        return None;
    }
    let last = hist.last()?;
    let remain = total_span as f64 / total_drop as f64 * last.level as f64;
    if !remain.is_finite() || remain <= 60.0 || remain > REMAIN_MAX as f64 {
        return None;
    }
    Some(remain as u64)
}

/// "剩约 45 分钟" / "剩约 2 小时 08 分" / "剩约 11 天 18 小时"; empty when
/// there is no estimate. Day precision kicks in past 48 hours - wireless
/// mice live on that scale, and minute-level detail there is noise.
pub fn remain_text(remain: Option<u64>) -> String {
    let Some(secs) = remain else { return String::new() };
    let mins = (secs / 60).max(1);
    if mins < 60 {
        format!("剩约 {mins} 分钟")
    } else if mins < 60 * 48 {
        let h = mins / 60;
        let m = mins % 60;
        if m == 0 {
            format!("剩约 {h} 小时")
        } else {
            format!("剩约 {h} 小时 {m:02} 分")
        }
    } else {
        let h = mins / 60;
        let d = h / 24;
        let rh = h % 24;
        if rh == 0 {
            format!("剩约 {d} 天")
        } else {
            format!("剩约 {d} 天 {rh} 小时")
        }
    }
}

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
    dirty_renames: bool,
}

fn file_path() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    let dir = PathBuf::from(base).join("HaloBattery");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("store.txt"))
}

impl Store {
    pub fn load() -> Store {
        let mut store = Store::default();
        store.path = file_path();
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
        // No disk I/O here: this runs on the UI thread, and a file held by
        // antivirus or a sync client would freeze the whole event loop. The
        // poller flushes within one interval; Drop is the last-resort writer.
        self.dirty_renames = true;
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

    /// Seconds of use left, estimated from the drop-weighted drain rate over
    /// the whole history. `None` when the data says nothing useful: charging,
    /// flat, too short a window, or an extrapolation past 60 days
    /// (quantisation noise, not battery behaviour).
    pub fn remaining_secs(&self, key: &str) -> Option<u64> {
        remaining_secs_impl(self.history.get(key)?)
    }

    /// Flushes pending renames and history to disk; called from the poller
    /// thread, never from the UI thread.
    pub fn flush_history(&mut self) {
        if !self.dirty_history && !self.dirty_renames {
            return;
        }
        self.dirty_history = false;
        self.dirty_renames = false;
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

impl Drop for Store {
    fn drop(&mut self) {
        if self.dirty_history || self.dirty_renames {
            self.save();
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

    fn pt(mins_ago: u64, level: u8) -> HistoryPoint {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        HistoryPoint { ts: now - mins_ago * 60, level }
    }

    #[test]
    fn drain_estimate() {
        // 80 -> 68 over 2 hours: 10 min per percent, 68 % left -> ~11.3 h
        let hist = vec![pt(120, 80), pt(0, 68)];
        let secs = remaining_secs_impl(&hist).unwrap();
        let hours = secs as f64 / 3600.0;
        assert!((11.0..11.7).contains(&hours), "got {hours} h");

        assert_eq!(remain_text(Some(secs)), "剩约 11 小时 20 分");
        // sub-hour rounding
        assert_eq!(remain_text(Some(45 * 60)), "剩约 45 分钟");
        assert_eq!(remain_text(Some(120 * 60)), "剩约 2 小时");
        assert_eq!(remain_text(None), "");

        // a rise (charge) ends the leg: only the descent after it counts
        // 90 -> 70 over 4 h: 12 min per percent, 70 % left -> 14 h
        let hist = vec![pt(300, 40), pt(240, 90), pt(120, 80), pt(0, 70)];
        let secs = remaining_secs_impl(&hist).unwrap();
        assert!((13.5..14.5).contains(&(secs as f64 / 3600.0)));

        // flat or barely moved: no estimate
        assert_eq!(remaining_secs_impl(&[pt(120, 80), pt(0, 79)]), None);
        assert_eq!(remaining_secs_impl(&[pt(120, 80), pt(0, 80)]), None);
        assert_eq!(remaining_secs_impl(&[pt(1, 80)]), None);

        // the wireless-mouse case: 70 -> 60 over 47 h, ~12 days left. Used
        // to be swallowed by a 24 h cap, which read as "统计中" forever.
        let hist = vec![pt(47 * 60, 70), pt(0, 60)];
        let secs = remaining_secs_impl(&hist).unwrap();
        assert!((11.5..12.0).contains(&(secs as f64 / 86400.0)), "got {} d", secs as f64 / 86400.0);
        assert_eq!(remain_text(Some(secs)), "剩约 11 天 18 小时");

        // absurd extrapolation (two percent over weeks) stays hidden
        assert_eq!(remaining_secs_impl(&[pt(5000, 80), pt(0, 78)]), None);
        // inside the 60-day window but the extrapolation itself blows past
        // the cap: ten percent over 45 days means months left, not credible
        assert_eq!(remaining_secs_impl(&[pt(45 * 24 * 60, 70), pt(0, 60)]), None);
        // past the 60-day window the slope is not trustworthy either
        assert_eq!(remaining_secs_impl(&[pt(61 * 24 * 60, 70), pt(0, 60)]), None);
    }

    /// The bug behind "剩约 6 小时 53 分 vs ATK 官方 62~570H": the estimator
    /// used only the newest leg, so one 32-minute heavy-use burst (70->65)
    /// projected onto the whole battery. Drop-weighting across all legs lets
    /// the long 47-hour leg dominate instead.
    #[test]
    fn drain_rate_aggregates_across_legs() {
        // leg A: 70 -> 65 -> 60 over ~38.6 h; leg B (after a rise): 70 -> 65
        // over 32 min. Total 15 % over 2350 min -> ~7.1 days left at 65 %,
        // versus 6.9 h if only leg B counted.
        let hist = vec![
            pt(2900, 60),
            pt(2818, 70),
            pt(2771, 65),
            pt(500, 60),
            pt(32, 70),
            pt(0, 65),
        ];
        let secs = remaining_secs_impl(&hist).unwrap();
        let days = secs as f64 / 86400.0;
        assert!((6.9..7.3).contains(&days), "got {days} d");
    }

    /// A fresh history made of one short burst stays "统计中" instead of
    /// projecting the burst onto the whole battery.
    #[test]
    fn fresh_short_burst_shows_nothing() {
        // 70 -> 65 over 32 min: real slope, absurd extrapolation
        assert_eq!(remaining_secs_impl(&[pt(32, 70), pt(0, 65)]), None);
        // and a single point after a charge, naturally
        assert_eq!(remaining_secs_impl(&[pt(5, 100)]), None);
    }
}
