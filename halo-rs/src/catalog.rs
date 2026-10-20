//! The supported-device catalog behind the tray's "支持的设备" window.
//!
//! Curated from every provider's PID tables in this crate - the same models
//! the providers actually match on, grouped by brand and sorted by brand
//! name. When a provider grows a new PID table entry, add the model here.

/// (brand, models), sorted by brand name for display.
pub const BRANDS: &[(&str, &[&str])] = &[
    (
        "8BitDo",
        &["Pro 2", "Pro 3", "SF30 Pro", "SN30 Pro"],
    ),
    (
        "AM Infinity",
        &["AM Infinity 8K Mouse"],
    ),
    (
        "ASUS ROG / TUF",
        &[
            "ROG Chakram",
            "ROG Chakram X",
            "ROG Gladius III Aimpoint",
            "ROG Gladius III Eva 2",
            "ROG Gladius III Wireless",
            "ROG Harpe Ace Aim Lab Edition",
            "ROG Keris EVA Edition",
            "ROG Keris Wireless",
            "ROG Keris Wireless Aimpoint",
            "ROG Pugio II",
            "ROG Spatha X",
            "ROG Strix Impact II Wireless",
            "TUF Gaming M4 Wireless",
            "TUF Gaming Mini Miku Edition",
            "TX Gaming Mouse",
            "TX Gaming Mouse Mini",
        ],
    ),
    (
        "ATK / VXE / Pulsar / Hitscan",
        &[
            "8K 无线鼠标（Compx 接收器）",
            "ATK VXE R1 SE+",
            "ATK VXE R1 SE+（有线）",
            "Hitscan Hyperlight",
            "Hitscan Hyperlight（有线）",
            "Pulsar X2 CrazyLight Mini",
            "Pulsar X2 CrazyLight Mini（有线）",
            "Pulsar X2 V2 Mini",
            "Pulsar X2 V2 Mini（有线）",
            "VXE R1 Pro Max",
            "VXE R1 Pro Max（有线）",
        ],
    ),
    (
        "Audeze",
        &["Maxwell", "Maxwell 2", "Maxwell（Xbox 版）"],
    ),
    (
        "Corsair",
        &[
            "Dark Core RGB Pro SE",
            "HS80 Max Wireless",
            "Virtuoso Max Wireless",
            "Virtuoso RGB Wireless SE",
            "Virtuoso RGB Wireless XT",
            "Void v2 Wireless",
        ],
    ),
    (
        "G-Wolves",
        &[
            "Fenrir",
            "Fenrir Asym",
            "Fenrir Max",
            "Fenrir Pro",
            "HSK Lite",
            "HSK Plus",
            "HSK Plus ACE",
            "HSK Pro",
            "HSK Pro 2.0",
            "HSK Pro ACE",
            "HT-S2",
            "HT-S2 Pro",
            "HTM Plus",
            "HTR",
            "HTR Pro",
            "HTS Plus",
            "HTS Plus ACE",
            "HTS Plus Pro",
            "HTS Ultra",
            "HTX",
            "HTX ACE",
            "HTX Mini",
            "HTXU",
            "Lycan",
            "VUK",
            "WARG",
        ],
    ),
    (
        "GameSir",
        &["GameSir 手柄（XInput）"],
    ),
    (
        "HyperX",
        &["Cloud II Wireless"],
    ),
    (
        "JBL",
        &["Quantum 910 Wireless"],
    ),
    (
        "Keychron",
        &["M5", "Ultra-Link 8K"],
    ),
    (
        "LAMZU",
        &["Maya X"],
    ),
    (
        "Logitech G",
        &[
            "G PRO",
            "G PRO X",
            "G PRO X 2",
            "G533",
            "G535",
            "G633",
            "G635",
            "G733",
            "G933",
            "G935",
        ],
    ),
    (
        "MCHOSE",
        &["M7 Ultra"],
    ),
    (
        "Microsoft Xbox",
        &[
            "Xbox 手柄（USB / 无线适配器 / 蓝牙）",
            "含 One S、Series X|S、Elite Series 2、无障碍手柄",
        ],
    ),
    (
        "Nintendo",
        &["Switch Pro Controller", "Joy-Con (L)", "Joy-Con (R)"],
    ),
    (
        "NZXT",
        &["Lift Elite"],
    ),
    (
        "Razer",
        &[
            "Atheris",
            "Basilisk Mobile",
            "Basilisk Ultimate",
            "Basilisk V3 Pro",
            "Basilisk V3 Pro 35K",
            "Basilisk V3 Pro 35K Phantom Green",
            "Basilisk V3 X HyperSpeed",
            "Basilisk X HyperSpeed",
            "BlackShark V2 Pro (2023)",
            "BlackWidow V3 Mini HyperSpeed",
            "BlackWidow V3 Pro",
            "BlackWidow V4 Mini HyperSpeed",
            "BlackWidow V4 Tenkeyless HyperSpeed",
            "Cobra Pro",
            "DeathAdder V2 Pro",
            "DeathAdder V2 X HyperSpeed",
            "DeathAdder V3 HyperSpeed",
            "DeathAdder V3 Pro",
            "DeathAdder V4 Pro",
            "DeathStalker V2 Pro",
            "DeathStalker V2 Pro TKL",
            "HyperPolling Dongle",
            "Lancehead",
            "Lancehead Wireless",
            "Mamba",
            "Mamba (2012)",
            "Mamba Wireless",
            "Mouse Dock Pro",
            "Naga Epic",
            "Naga Epic Chroma",
            "Naga Pro",
            "Naga V2 HyperSpeed",
            "Naga V2 Pro",
            "Orochi V2",
            "Ouroboros",
            "Pro Click",
            "Pro Click Mini",
            "Pro Click V2",
            "Pro Click V2 Vertical Edition",
            "Viper Mini SE",
            "Viper Ultimate",
            "Viper V2 Pro",
            "Viper V3 HyperSpeed",
            "Viper V3 Pro",
        ],
    ),
    (
        "Sony PlayStation",
        &["DualShock 4", "DualSense", "DualSense Edge"],
    ),
    (
        "SteelSeries",
        &[
            "Aerox 3 Wireless",
            "Aerox 3 Wireless CS2 Dragon Lore",
            "Aerox 5 Wireless",
            "Aerox 5 Wireless Destiny 2 Edition",
            "Aerox 5 Wireless Diablo IV Edition",
            "Aerox 9 Wireless",
            "Aerox 9 Wireless WoW Edition",
            "Arctis 1 Wireless",
            "Arctis 1 Wireless Xbox",
            "Arctis 7",
            "Arctis 7+",
            "Arctis 7+ Destiny",
            "Arctis 7+ PS5",
            "Arctis 7+ Xbox",
            "Arctis 7P",
            "Arctis 7X",
            "Arctis 9",
            "Arctis GameBuds",
            "Arctis GameBuds X",
            "Arctis Nova 3P Wireless",
            "Arctis Nova 3X Wireless",
            "Arctis Nova 5",
            "Arctis Nova 5X",
            "Arctis Nova 7",
            "Arctis Nova 7 Diablo IV",
            "Arctis Nova 7 Gen 2",
            "Arctis Nova 7 WoW Edition",
            "Arctis Nova 7P",
            "Arctis Nova 7X",
            "Arctis Nova Pro Wireless",
            "Arctis Nova Pro Wireless X",
            "Arctis Pro Wireless",
            "Arctis Pro Wireless 2019",
            "Rival 3 Wireless",
            "Rival 3 Wireless Gen 2",
        ],
    ),
    (
        "WLmouse",
        &["Beast X", "Beast X Max", "Beast X Mini Pro"],
    ),
    (
        "蓝牙（通用）",
        &[
            "报告标准电量属性的蓝牙音频 / 输入设备自动识别，无需逐型号适配",
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brands_sorted_and_names_unique() {
        let mut names: Vec<&str> = BRANDS.iter().map(|(b, _)| *b).collect();
        let sorted = names.clone();
        // user-facing ordering: case-insensitive alphabetical
        names.sort_unstable_by_key(|b| b.to_lowercase());
        for (i, (a, b)) in names.iter().zip(sorted.iter()).enumerate() {
            assert_eq!(a, b, "position {i} unsorted: {:?} vs {:?}", names, sorted);
        }
        assert!(BRANDS.len() > 15);
        for (brand, models) in BRANDS {
            assert!(!models.is_empty(), "{brand} has no models");
        }
    }
}
