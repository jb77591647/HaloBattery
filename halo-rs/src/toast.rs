//! Low-battery toasts from an unpackaged app.
//!
//! Since Windows 10 1903 an AppUserModelId registered under HKCU is enough:
//! `HKCU\SOFTWARE\Classes\AppUserModelId\HaloBattery.Tray` with DisplayName
//! (and IconUri = our exe) makes the toast banner carry a proper title and
//! icon, no Start-menu shortcut needed.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Win32::System::Registry::*;
use windows::Win32::System::WinRT::RoInitialize;
use windows::Win32::System::WinRT::RO_INIT_MULTITHREADED;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

const AUMID: &str = "HaloBattery.Tray";

/// Idempotent; safe to call from the poller thread before any toast.
fn ensure_roinit() {
    unsafe {
        // S_FALSE when already initialized - both are fine.
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
}

/// Registers (or refreshes) the AUMID. Done lazily before the first toast;
/// cheap enough to not bother deleting it on exit.
fn ensure_aumid() {
    unsafe {
        let mut hkey = HKEY::default();
        let subkey: PCWSTR = w!("SOFTWARE\\Classes\\AppUserModelId\\HaloBattery.Tray");
        if RegCreateKeyExW(HKEY_CURRENT_USER, subkey, None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut hkey, None).is_err() {
            return;
        }
        let set = |name: PCWSTR, value: &str| {
            let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let _ = RegSetValueExW(hkey, name, None, REG_SZ, Some(bytes));
        };
        set(w!("DisplayName"), "HaloBattery");
        // The exe's own icon; toast banners render it at 48x48.
        if let Ok(exe) = std::env::current_exe() {
            set(w!("IconUri"), &exe.to_string_lossy());
        }
        let _ = RegCloseKey(hkey);
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\'', "&apos;")
}

/// One toast per device crossing the threshold. Fire-and-forget: no
/// callbacks, the banner has the dismiss buttons Windows adds anyway.
pub fn low_battery(name: &str, level: u8) {
    show(&format!(
        "<toast scenario=\"reminder\"><visual><binding template=\"ToastGeneric\">\
<text>HaloBattery 电量低</text>\
<text>{} 剩余 {}%，记得充电</text>\
</binding></visual>\
<audio src=\"ms-winsoundevent:Notification.Default\"/></toast>",
        xml_escape(name),
        level
    ));
}

/// Over-temperature reminder, repeated every 5 minutes while the reading
/// stays above the threshold (see `thermal`). `label` is "CPU" or "GPU".
pub fn temp_high(label: &str, temp: i32, threshold: u8) {
    // Reminder sound rather than Default: this repeats, and the distinct tone
    // is how it stays recognisable after the third one.
    show(&format!(
        "<toast scenario=\"reminder\"><visual><binding template=\"ToastGeneric\">\
<text>HaloBattery 温度过高</text>\
<text>{} 当前 {}°C，已超过 {}°C 阈值</text>\
<text>检查散热出风口、风扇转速与后台负载</text>\
</binding></visual>\
<audio src=\"ms-winsoundevent:Notification.Reminder\"/></toast>",
        xml_escape(label),
        temp,
        threshold
    ));
}

/// Shared body of every toast: RoInitialize, AUMID, parse, show.
fn show(xml: &str) {
    ensure_roinit();
    ensure_aumid();
    let Ok(doc) = XmlDocument::new() else { return };
    if doc.LoadXml(&HSTRING::from(xml.to_string())).is_err() {
        return;
    }
    let Ok(toast) = ToastNotification::CreateToastNotification(&doc) else {
        return;
    };
    if let Ok(notifier) = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID)) {
        let _ = notifier.Show(&toast);
    }
}
