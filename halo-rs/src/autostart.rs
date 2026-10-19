//! "Start with Windows" via the HKCU Run key - per-user, no elevation.

use windows::core::w;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::*;

fn open(set_value: bool) -> Option<HKEY> {
    unsafe {
        let mut hkey = HKEY::default();
        let access = if set_value { KEY_SET_VALUE } else { KEY_READ };
        let opened = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            access,
            &mut hkey,
        )
        .is_ok();
        if !opened {
            let _ = RegCloseKey(hkey);
            return None;
        }
        Some(hkey)
    }
}

pub fn enabled() -> bool {
    let Some(hkey) = open(false) else { return false };
    unsafe {
        let mut size = 0u32;
        let ok = RegQueryValueExW(hkey, w!("HaloBattery"), None, None, None, Some(&mut size))
            .is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

/// True when the registry now agrees with `on`.
pub fn set(on: bool) -> bool {
    let Some(hkey) = open(true) else { return false };
    let ok = unsafe {
        if on {
            let mut path = [0u16; 512];
            let n = GetModuleFileNameW(None, &mut path);
            if n == 0 {
                false
            } else {
                // "C:\...\halo-battery.exe", quoted for paths with spaces
                let mut quoted: Vec<u8> = Vec::with_capacity((n as usize + 3) * 2);
                for u in std::iter::once(b'"' as u16)
                    .chain(path[..n as usize].iter().copied())
                    .chain(std::iter::once(b'"' as u16))
                {
                    quoted.extend_from_slice(&u.to_le_bytes());
                }
                RegSetValueExW(hkey, w!("HaloBattery"), None, REG_SZ, Some(&quoted)).is_ok()
            }
        } else {
            RegDeleteValueW(hkey, w!("HaloBattery")).is_ok()
        }
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    ok
}
