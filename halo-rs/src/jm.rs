//! The shared exchange of the JM firmware family: WLmouse, G-Wolves and
//! LAMZU mice all run the same battery request - a 65-byte feature report,
//! report id 0, payload `00 00 02 02 00 83` - and answer
//! `a1|a2 00 02 02 00 83 <charging> <battery %>`. G-Wolves' older models
//! speak getOldBattery on the same collection instead.
//!
//! (The firmware family name comes from G-Wolves' web driver, whose model
//! folders are "JM_..."; the request was reverse-engineered by @len0c for
//! WLmouse and matches the LAMZU and G-Wolves drivers byte for byte.)

/// The 64 bytes (without the report id) of the "new protocol" battery request.
pub const QUERY: [u8; 6] = [0x00, 0x00, 0x02, 0x02, 0x00, 0x83];

/// A 65-byte set-feature buffer: report id 0, the query, zero padding.
pub fn query_frame() -> Vec<u8> {
    let mut f = vec![0u8; 65];
    f[1..7].copy_from_slice(&QUERY);
    f
}

/// The getOldBattery request: report id 0, then `00 02 8f`, byte 3 = 01 over a
/// receiver, 00 on the cable (mouse.xyz's `setReportOld`).
pub fn old_request(wired: bool) -> Vec<u8> {
    let mut f = vec![0u8; 65];
    f[2] = 0x02;
    f[3] = 0x8F;
    f[4] = if wired { 0x00 } else { 0x01 };
    f
}

/// A new-protocol reply -> (battery %, charging). The marker may arrive with
/// the report id in front of it, so the scan starts at index 5 and matches
/// `a1|a2 .. .. .. 83` - the two bytes after the 0x83 are charge and level.
pub fn parse_feature(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() < 8 {
        return None;
    }
    for i in 5..resp.len() - 2 {
        if resp[i] == 0x83
            && resp[i - 1] == 0x00
            && resp[i - 2] == 0x02
            && matches!(resp[i - 5], 0xA1 | 0xA2)
        {
            let (charge, batt) = (resp[i + 1], resp[i + 2]);
            if batt <= 100 {
                return Some((batt, charge != 0));
            }
        }
    }
    None
}

/// A getOldBattery reply -> (battery %, charging), with or without the
/// leading report id byte, as the web driver accepts either.
pub fn parse_old(resp: &[u8]) -> Option<(u8, bool)> {
    for off in [1usize, 0] {
        if resp.len() > off + 5
            && resp[off] == 0xA1
            && resp[off + 1] == 0x02
            && resp[off + 2] == 0x8F
        {
            let (charge, batt) = (resp[off + 4], resp[off + 5]);
            if batt <= 100 {
                return Some((batt, charge != 0));
            }
        }
    }
    None
}

/// The fallback heartbeat the mouse pushes by itself:
/// `03 00 <battery %> <charging>`, at offset 0 or 1.
pub fn parse_heartbeat(data: &[u8]) -> Option<(u8, bool)> {
    for off in 0..=1usize {
        if data.len() >= off + 4 && data[off] == 0x03 && data[off + 1] == 0x00 {
            let batt = data[off + 2];
            if batt <= 100 {
                return Some((batt, data[off + 3] != 0));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_reply_shapes() {
        // The canonical reply `a1 00 02 02 00 83 <chg> <batt>`, as read back.
        let mut r = vec![0u8; 65];
        r[0] = 0xA1;
        r[2] = 0x02;
        r[3] = 0x02;
        r[5] = 0x83;
        r[6] = 0x01;
        r[7] = 76;
        assert_eq!(parse_feature(&r), Some((76, true)));
        // With the report id byte in front, everything shifts by one.
        let mut r2 = vec![0u8; 65];
        r2[0] = 0x00;
        r2[1] = 0xA2;
        r2[3] = 0x02;
        r2[4] = 0x02;
        r2[6] = 0x83;
        r2[7] = 0x00;
        r2[8] = 100;
        assert_eq!(parse_feature(&r2), Some((100, false)));
    }

    #[test]
    fn new_reply_out_of_range_refused() {
        let mut r = vec![0u8; 65];
        r[0] = 0xA1;
        r[5] = 0x83;
        r[7] = 101;
        assert_eq!(parse_feature(&r), None);
    }

    #[test]
    fn old_reply_shapes() {
        // With the report id: a1 02 8f .. <charge> <batt>.
        let mut r = vec![0u8; 65];
        r[1] = 0xA1;
        r[2] = 0x02;
        r[3] = 0x8F;
        r[5] = 0x01;
        r[6] = 55;
        assert_eq!(parse_old(&r), Some((55, true)));
        // Without it.
        let r2 = [0xA1u8, 0x02, 0x8F, 0x00, 0x00, 0x62];
        assert_eq!(parse_old(&r2), Some((98, false)));
    }

    #[test]
    fn old_request_wired_bit() {
        let f = old_request(false);
        assert_eq!(&f[..5], &[0x00, 0x00, 0x02, 0x8F, 0x01]);
        let f = old_request(true);
        assert_eq!(&f[..5], &[0x00, 0x00, 0x02, 0x8F, 0x00]);
    }

    #[test]
    fn heartbeat_offsets() {
        assert_eq!(parse_heartbeat(&[0x03, 0x00, 42, 0x01]), Some((42, true)));
        assert_eq!(parse_heartbeat(&[0xFF, 0x03, 0x00, 7, 0x00]), Some((7, false)));
        assert_eq!(parse_heartbeat(&[0x03, 0x01, 42, 0x00]), None);
    }
}
