//! Over-temperature alert cadence for one sensor.
//!
//! Two independent channels, exactly as specified:
//!
//! ```text
//! 超过阈值 -> Windows 通知   每 5 分钟
//! 超过阈值 -> 置顶浮层警告   每 10 秒
//! ```
//!
//! Both fire immediately on the rising edge - waiting 5 minutes to be told the
//! CPU just hit 96° would defeat the point - and then repeat on their own
//! timers for as long as the reading stays hot.
//!
//! Hysteresis: the alert only clears once the reading drops `HYSTERESIS` below
//! the threshold. Without it a temperature sitting on the line (85.4 -> 84.9)
//! would re-trigger the rising edge on every poll and machine-gun both
//! channels.
//!
//! Time is passed in rather than read from the clock so the cadence can be
//! tested without sleeping.

use std::time::{Duration, Instant};

/// Windows notification cadence while hot.
pub const TOAST_EVERY: Duration = Duration::from_secs(300);
/// Floating warning cadence while hot.
pub const WARN_EVERY: Duration = Duration::from_secs(10);
/// How far below the threshold the reading must fall to end the alert.
pub const HYSTERESIS: i32 = 3;

/// What to do after feeding one reading in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fire {
    /// Send a Windows toast now.
    pub toast: bool,
    /// Show the floating warning now.
    pub warn: bool,
    /// This poll crossed the threshold (first alert of an episode).
    pub rising: bool,
}

pub struct Alert {
    threshold: u8,
    /// Inside an alert episode.
    hot: bool,
    next_toast: Option<Instant>,
    next_warn: Option<Instant>,
}

impl Alert {
    pub fn new(threshold: u8) -> Alert {
        Alert { threshold, hot: false, next_toast: None, next_warn: None }
    }

    #[cfg(test)]
    pub fn is_hot(&self) -> bool {
        self.hot
    }

    /// The settings window can change this at any time.
    pub fn set_threshold(&mut self, threshold: u8) {
        self.threshold = threshold;
    }

    /// Drop the episode without firing anything (alerts switched off, or the
    /// sensor stopped answering).
    pub fn reset(&mut self) {
        self.hot = false;
        self.next_toast = None;
        self.next_warn = None;
    }

    /// `temp` is the current °C reading, `None` when the sensor has nothing
    /// valid to report.
    pub fn update(&mut self, temp: Option<i32>, now: Instant) -> Fire {
        let Some(t) = temp else {
            self.reset();
            return Fire::default();
        };
        let at_or_above = t >= self.threshold as i32;

        if at_or_above && !self.hot {
            self.hot = true;
            self.next_toast = Some(now + TOAST_EVERY);
            self.next_warn = Some(now + WARN_EVERY);
            return Fire { toast: true, warn: true, rising: true };
        }

        // Cooled down for real: end the episode. Between `threshold - HYSTERESIS`
        // and `threshold` the episode simply continues - that band is what keeps
        // a hovering reading from flapping.
        if !at_or_above && t <= self.threshold as i32 - HYSTERESIS {
            self.reset();
            return Fire::default();
        }

        if !self.hot {
            return Fire::default();
        }

        let mut fire = Fire::default();
        if self.next_toast.map_or(true, |due| now >= due) {
            fire.toast = true;
            self.next_toast = Some(now + TOAST_EVERY);
        }
        // `>=` and not `is_multiple_of`: one missed poll must not skip a beat.
        if self.next_warn.map_or(true, |due| now >= due) {
            fire.warn = true;
            self.next_warn = Some(now + WARN_EVERY);
        }
        fire
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn quiet_below_threshold() {
        let t0 = Instant::now();
        let mut a = Alert::new(90);
        for s in 0..300 {
            assert_eq!(a.update(Some(60 + (s % 20) as i32), at(t0, s)), Fire::default());
        }
        assert!(!a.is_hot());
    }

    #[test]
    fn rising_edge_fires_both_channels_at_once() {
        let t0 = Instant::now();
        let mut a = Alert::new(85);
        assert_eq!(a.update(Some(84), t0), Fire::default(), "just below stays quiet");
        let f = a.update(Some(85), at(t0, 2));
        assert!(f.rising && f.toast && f.warn, "threshold hit must alert immediately: {f:?}");
        assert!(a.is_hot());
        // and then nothing until each channel's own timer is due
        assert_eq!(a.update(Some(88), at(t0, 4)), Fire::default());
        assert_eq!(a.update(Some(88), at(t0, 8)), Fire::default());
    }

    #[test]
    fn warn_every_ten_seconds_while_hot() {
        let t0 = Instant::now();
        let mut a = Alert::new(90);
        a.update(Some(95), t0);
        // 2s poll cadence: warnings land on the first poll at/after 10s, 20s, 30s
        let mut warns = Vec::new();
        for s in (2..=61).step_by(2) {
            if a.update(Some(95), at(t0, s)).warn {
                warns.push(s);
            }
        }
        assert_eq!(warns, vec![10, 20, 30, 40, 50, 60], "one warn per 10s window");
    }

    #[test]
    fn toast_every_five_minutes_while_hot() {
        let t0 = Instant::now();
        let mut a = Alert::new(90);
        let first = a.update(Some(95), t0);
        assert!(first.toast);
        let mut toasts = Vec::new();
        // a poll every 2s for 16 minutes
        for s in (2..=960).step_by(2) {
            if a.update(Some(95), at(t0, s)).toast {
                toasts.push(s);
            }
        }
        assert_eq!(toasts, vec![300, 600, 900], "one toast per 5 min window");
    }

    #[test]
    fn hysteresis_stops_flapping_at_the_line() {
        let t0 = Instant::now();
        let mut a = Alert::new(85);
        assert!(a.update(Some(86), t0).rising);
        // wobbling across the threshold must not re-fire the rising edge
        for s in 1..40 {
            let t = if s % 2 == 0 { 85 } else { 84 };
            let f = a.update(Some(t), at(t0, s));
            assert!(!f.rising, "no new episode while inside the hysteresis band");
        }
        assert!(a.is_hot(), "still alerting at 84 with an 85 threshold");
        // 3° below clears it, and climbing back re-alerts
        assert_eq!(a.update(Some(82), at(t0, 41)), Fire::default());
        assert!(!a.is_hot());
        let f = a.update(Some(90), at(t0, 42));
        assert!(f.rising && f.toast && f.warn);
    }

    #[test]
    fn missing_reading_ends_the_episode() {
        let t0 = Instant::now();
        let mut a = Alert::new(85);
        a.update(Some(90), t0);
        assert!(a.is_hot());
        assert_eq!(a.update(None, at(t0, 2)), Fire::default());
        assert!(!a.is_hot(), "a dead sensor must not keep alerting");
        // ...and it alerts again as soon as readings come back hot
        assert!(a.update(Some(91), at(t0, 4)).rising);
    }

    #[test]
    fn threshold_change_takes_effect() {
        let t0 = Instant::now();
        let mut a = Alert::new(100);
        a.update(Some(92), t0);
        assert!(!a.is_hot(), "92 is fine under a 100° threshold");
        a.set_threshold(90);
        let f = a.update(Some(92), at(t0, 2));
        assert!(f.rising && f.toast && f.warn);
        a.reset();
        assert!(!a.is_hot());
    }
}
