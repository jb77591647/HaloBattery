//! Angry Miao AM Infinity 8K on its 2.4 GHz receiver/basetta (3151:5007).
//!
//! Protocol from the AJAZZ Control Center project (Aiacos/ajazz-control-center,
//! GPL-3.0), hardware-confirmed by it on the AJAZZ AJ159 APEX, whose receiver
//! enumerates with the identical six collections.
//!
//! The charge is not a one-shot query: the basetta mirrors the mouse's charge
//! into its status feature report only after it receives the vendor's ~1 Hz
//! status poll, so the read is a two-step sequence on the usage page 0xFFFF /
//! usage 0x02 control collection - a zero-payload F7 poll, ~30 ms for the 2.4G
//! round-trip, then the status report 0x05. A charge of 0 means the link is
//! not up yet and is reported as unknown, never as a wrong 0%. The status
//! report carries no charging flag, so none is shown.

use std::time::{Duration, Instant};

use crate::devices::{Device, Kind, Source};
use crate::hid::{self, Collection, Hid};

const VID: u16 = 0x3151;
const PID: u16 = 0x5007;
const NAME: &str = "AM Infinity 8K Mouse";

const CONTROL_USAGE_PAGE: u16 = 0xFFFF;
const CONTROL_USAGE: u16 = 0x02;

const STATUS_REPORT_ID: u8 = 0x05;
const STATUS_POLL_OPCODE: u8 = 0xF7;
const POLL_LENGTHS: [usize; 2] = [65, 67]; // the app sends 65; the probe tries both
const SETTLE: Duration = Duration::from_millis(30); // one 2.4G round-trip
const ASLEEP_KEEP: Duration = Duration::from_secs(300);

/// Charge percent from a status report, or None when there is no usable value.
/// Windows keeps the requested report id at index 0 (`05 00 00 64 ...`, charge
/// at byte 3); an unnumbered read has no id prefix (charge at byte 2). The
/// bytes between the id and the charge are zero padding - a non-zero there is
/// junk a wireless reconnect can return and is refused.
fn parse_charge(frame: &[u8]) -> Option<u8> {
    if frame.len() < 4 {
        return None;
    }
    let charge_index = if frame[0] == STATUS_REPORT_ID { 3 } else { 2 };
    for &b in &frame[1..charge_index] {
        if b != 0 {
            return None;
        }
    }
    let charge = frame[charge_index];
    if charge == 0 {
        return None;
    }
    Some(charge.min(100))
}

pub struct AmInfinity {
    diag: Vec<String>,
    last: Option<(u8, Instant)>,
}

impl Default for AmInfinity {
    fn default() -> Self {
        AmInfinity {
            diag: Vec::new(),
            last: None,
        }
    }
}

impl AmInfinity {
    fn read(&mut self, c: &Collection) -> Option<u8> {
        let hid = Hid::open(&c.path, c.input_len, c.output_len)?;
        for length in POLL_LENGTHS {
            let mut poll = vec![0x00, STATUS_POLL_OPCODE];
            poll.resize(length, 0);
            if !hid.set_feature(&poll) {
                self.diag
                    .push(format!("    len={length} 的 set_feature 被拒"));
                continue;
            }
            std::thread::sleep(SETTLE);
            if let Some(resp) = hid.get_feature_report(STATUS_REPORT_ID, 65) {
                if let Some(charge) = parse_charge(&resp) {
                    self.diag
                        .push(format!("    状态报告：电量 {charge}%（无充电位）"));
                    return Some(charge);
                }
            }
        }
        self.diag
            .push("    状态报告里没有电量（鼠标关机/睡眠，或 2.4G 链路未就绪）".into());
        None
    }
}

impl crate::provider::Provider for AmInfinity {
    fn name(&self) -> &'static str {
        "am_infinity"
    }

    fn poll(&mut self) -> Vec<Device> {
        self.diag.clear();
        let infos = hid::enumerate(VID);
        let ifaces: Vec<&Collection> = infos.iter().filter(|c| c.pid == PID).collect();
        if ifaces.is_empty() {
            return Vec::new();
        }
        let product = ifaces
            .first()
            .map(|c| c.product.trim().to_string())
            .unwrap_or_default();
        self.diag
            .push(format!("[AM Infinity] pid={PID:04x} '{product}'"));

        if let Some(c) = ifaces
            .iter()
            .copied()
            .find(|c| c.usage_page == CONTROL_USAGE_PAGE && c.usage == CONTROL_USAGE)
        {
            self.diag.push(format!(
                "  iface={} usage={:04x}:{:04x}",
                c.interface, c.usage_page, c.usage
            ));
            if let Some(charge) = self.read(c) {
                self.last = Some((charge, Instant::now()));
                return vec![Device {
                    key: "am_infinity".into(),
                    name: NAME.into(),
                    level: charge,
                    charging: false,
                    online: true,
                    kind: Kind::Mouse,
                    source: Source::Hid,
                    stale: false,
                    approx: String::new(),
                }];
            }
        } else {
            self.diag
                .push(format!("  无 {CONTROL_USAGE_PAGE:04x}:{CONTROL_USAGE:04x} 集合，未发送任何数据"));
        }

        // Silent receiver: the last value stays greyed for a while, then the
        // icon is hidden and comes back with the next reading.
        if let Some((charge, t)) = self.last {
            if Instant::now().duration_since(t) < ASLEEP_KEEP {
                return vec![Device {
                    key: "am_infinity".into(),
                    name: NAME.into(),
                    level: charge,
                    charging: false,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charge_positions() {
        // Windows shape: the report id at index 0, charge at byte 3.
        assert_eq!(parse_charge(&[0x05, 0x00, 0x00, 0x64, 0x01, 0x01]), Some(100));
        // Unnumbered shape: charge at byte 2.
        assert_eq!(parse_charge(&[0x00, 0x00, 0x32]), None); // too short
        let mut f = vec![0x00u8; 4];
        f[2] = 50;
        assert_eq!(parse_charge(&f), Some(50));
    }

    #[test]
    fn junk_and_zero_refused() {
        // A non-zero byte between the id and the charge is junk from a
        // wireless reconnect.
        assert_eq!(parse_charge(&[0x05, 0x00, 0x07, 0x64]), None);
        // Charge 0 means the link is not up yet - unknown, never 0%.
        assert_eq!(parse_charge(&[0x05, 0x00, 0x00, 0x00]), None);
        // Out of range is clamped, exactly as the reference clamps it.
        assert_eq!(parse_charge(&[0x05, 0x00, 0x00, 0xFF]), Some(100));
    }
}
