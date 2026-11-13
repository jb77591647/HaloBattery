//! User settings, persisted as plain text next to store.txt.
//!
//! Same dependency-free line format as the rename/history file:
//!
//! ```text
//! i 10       <- poll interval, seconds
//! a 1        <- low-battery alert enabled
//! t 20       <- low-battery threshold, percent
//! c 1        <- temperature alert enabled
//! ct 90      <- CPU temperature threshold, °C
//! gt 85      <- GPU temperature threshold, °C
//! ```
//!
//! Every line is optional: a settings.txt written by an older build simply
//! misses the temperature keys and gets their defaults.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

/// Poll intervals offered in the settings window, seconds.
pub const INTERVAL_CHOICES: [u64; 4] = [1, 2, 5, 10];

/// Settings 页回调送进来的秒数。
///
/// 这里只挡住 0 和离谱的大值；**档位合法性由 [`sanitize`] 负责**。
/// 别在这里写死下限：v0.14.1 把最小档从 2 秒改成 1 秒时，UI 和常量都改了，
/// 却漏了回调里那句 `clamp(2, 3600)` —— 点"1 秒"会被压回 2，看起来像按钮坏了。
pub fn interval_from_ui(secs: i32) -> u64 {
    secs.clamp(1, 3600) as u64
}
/// Low-battery thresholds offered, percent.
pub const THRESHOLD_CHOICES: [u8; 3] = [15, 20, 30];
/// Temperature alert thresholds offered, °C.
pub const TEMP_CHOICES: [u8; 4] = [85, 90, 95, 100];

const DEFAULT_INTERVAL: u64 = 1;
const DEFAULT_THRESHOLD: u8 = 20;
const DEFAULT_CPU_TEMP: u8 = 85;
const DEFAULT_GPU_TEMP: u8 = 85;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub interval_secs: u64,
    pub low_alert: bool,
    pub low_at: u8,
    /// CPU/GPU over-temperature alerts. On by default: the whole point of the
    /// sensor cards is noticing a fan that stopped or a blocked intake.
    pub temp_alert: bool,
    pub cpu_temp_at: u8,
    pub gpu_temp_at: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            interval_secs: DEFAULT_INTERVAL,
            low_alert: false,
            low_at: DEFAULT_THRESHOLD,
            temp_alert: true,
            cpu_temp_at: DEFAULT_CPU_TEMP,
            gpu_temp_at: DEFAULT_GPU_TEMP,
        }
    }
}

/// Clamp to the values the UI offers, so a hand-edited file cannot wedge
/// the poller.
fn sanitize(mut s: Settings) -> Settings {
    if !INTERVAL_CHOICES.contains(&s.interval_secs) {
        s.interval_secs = DEFAULT_INTERVAL;
    }
    if !THRESHOLD_CHOICES.contains(&s.low_at) {
        s.low_at = DEFAULT_THRESHOLD;
    }
    if !TEMP_CHOICES.contains(&s.cpu_temp_at) {
        s.cpu_temp_at = DEFAULT_CPU_TEMP;
    }
    if !TEMP_CHOICES.contains(&s.gpu_temp_at) {
        s.gpu_temp_at = DEFAULT_GPU_TEMP;
    }
    s
}

#[derive(Default)]
pub struct Store {
    pub settings: Settings,
    path: Option<PathBuf>,
}

fn file_path() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    let dir = PathBuf::from(base).join("HaloBattery");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("settings.txt"))
}

impl Store {
    pub fn load() -> Store {
        Self::read(file_path())
    }

    /// Testable core: parse from an explicit path, no %APPDATA% hijack.
    fn read(path: Option<PathBuf>) -> Store {
        let mut st = Store { path, ..Default::default() };
        let Some(path) = st.path.clone() else { return st };
        let Ok(f) = std::fs::File::open(&path) else { return st };
        let mut fields: HashMap<String, String> = HashMap::new();
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if let Some((tag, val)) = line.trim().split_once(' ') {
                fields.insert(tag.to_string(), val.to_string());
            }
        }
        st.settings = sanitize(Settings {
            interval_secs: fields
                .get("i")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_INTERVAL),
            low_alert: fields.get("a").map(|v| v != "0").unwrap_or(false),
            low_at: fields
                .get("t")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_THRESHOLD),
            // an older settings.txt has none of these: keep the defaults
            temp_alert: fields.get("c").map(|v| v != "0").unwrap_or(true),
            cpu_temp_at: fields
                .get("ct")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_CPU_TEMP),
            gpu_temp_at: fields
                .get("gt")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_GPU_TEMP),
        });
        st
    }

    pub fn set(&mut self, settings: Settings) {
        self.settings = sanitize(settings);
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let s = &self.settings;
        let out = format!(
            "i {}\na {}\nt {}\nc {}\nct {}\ngt {}\n",
            s.interval_secs,
            s.low_alert as u8,
            s.low_at,
            s.temp_alert as u8,
            s.cpu_temp_at,
            s.gpu_temp_at
        );
        if let Ok(mut f) = std::fs::File::create(path) {
            let _ = f.write_all(out.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("halo-settings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // 回归：v0.14.1 把最小档从 2 秒改成 1 秒，UI 与常量都改了，回调里那句
    // `clamp(2, 3600)` 却留着 —— 点"1 秒"永远被压回 2，看起来像按钮坏了。
    #[test]
    fn interval_one_survives_the_ui_callback() {
        assert_eq!(interval_from_ui(1), 1);
        assert_eq!(interval_from_ui(2), 2);
        assert_eq!(interval_from_ui(0), 1, "0 和负数回到最小档，不是 2");
    }

    #[test]
    fn interval_one_round_trips_through_the_store() {
        let dir = temp_dir("one");
        let path = dir.join("settings.txt");
        {
            let mut s = Store::read(Some(path.clone()));
            let mut v = s.settings;
            v.interval_secs = 1;
            s.set(v);
        }
        let s = Store::read(Some(path));
        assert_eq!(s.settings.interval_secs, 1, "1 秒是合法档位，不能被洗成别的值");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip() {
        let dir = temp_dir("rt");
        let path = dir.join("settings.txt");

        {
            let mut s = Store::read(Some(path.clone()));
            assert_eq!(s.settings, Settings::default(), "missing file means defaults");
            s.set(Settings {
                interval_secs: 5,
                low_alert: true,
                low_at: 15,
                temp_alert: false,
                cpu_temp_at: 95,
                gpu_temp_at: 100,
            });
        }
        {
            let s = Store::read(Some(path.clone()));
            assert_eq!(s.settings.interval_secs, 5);
            assert!(s.settings.low_alert);
            assert_eq!(s.settings.low_at, 15);
            assert!(!s.settings.temp_alert);
            assert_eq!(s.settings.cpu_temp_at, 95);
            assert_eq!(s.settings.gpu_temp_at, 100);
        }
        // a hand-edited junk file: unknown values fall back per field, the
        // alert flag is simply "not 0"
        {
            std::fs::write(&path, b"i 7\na yes\nt 99\nct 87\ngt 101\n").unwrap();
            let s = Store::read(Some(path));
            assert_eq!(
                s.settings,
                Settings {
                    interval_secs: 1,
                    low_alert: true,
                    low_at: 20,
                    temp_alert: true,
                    cpu_temp_at: 85,
                    gpu_temp_at: 85,
                }
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let dir = temp_dir("partial");
        let path = dir.join("settings.txt");
        std::fs::write(&path, b"i 10\n").unwrap();
        let s = Store::read(Some(path));
        assert_eq!(s.settings.interval_secs, 10);
        assert!(!s.settings.low_alert, "absent alert flag stays off");
        assert_eq!(s.settings.low_at, DEFAULT_THRESHOLD);
        // v0.13.x files predate the temperature keys entirely
        assert!(s.settings.temp_alert, "temperature alerts default on");
        assert_eq!(s.settings.cpu_temp_at, DEFAULT_CPU_TEMP);
        assert_eq!(s.settings.gpu_temp_at, DEFAULT_GPU_TEMP);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
