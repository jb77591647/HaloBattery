//! HID enumeration and overlapped I/O with real timeouts.
//!
//! Only the collections whose vendor id we care about are opened: `hid.enumerate`
//! in the Python version opens every HID device on the machine, which is exactly
//! the cost the `hidlist` cache worked around. Here the vid/pid come straight out
//! of the device interface path, so a stranger's device is never touched.

use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, NTSTATUS, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;
const ERROR_IO_PENDING: u32 = 997;

#[derive(Clone, Debug)]
pub struct Collection {
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub interface: i32,
    pub usage_page: u16,
    pub usage: u16,
    pub input_len: u16,
    pub output_len: u16,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn read_wide(ptr: *const u16) -> String {
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

fn hex4(bytes: &[u8]) -> Option<u16> {
    let s = std::str::from_utf8(bytes).ok()?;
    u16::from_str_radix(s, 16).ok()
}

/// `\\?\hid#vid_373b&pid_11fe&mi_01#...` -> (vid, pid, interface)
fn parse_path(path: &str) -> (Option<u16>, Option<u16>, i32) {
    let lower = path.to_ascii_lowercase();
    let grab = |key: &str, width: usize| -> Option<u16> {
        let at = lower.find(key)? + key.len();
        hex4(lower.as_bytes().get(at..at + width)?)
    };
    let vid = grab("vid_", 4);
    let pid = grab("pid_", 4);
    let mi = grab("mi_", 2).map(|v| v as i32).unwrap_or(-1);
    (vid, pid, mi)
}

fn hid_caps(path: &str) -> Option<(u16, u16, u16, u16)> {
    unsafe {
        let w = wide(path);
        let handle = CreateFileW(
            PCWSTR(w.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;
        let mut preparsed = PHIDP_PREPARSED_DATA(0);
        if !HidD_GetPreparsedData(handle, &mut preparsed) {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            return None;
        }
        let mut caps = HIDP_CAPS::default();
        let status = HidP_GetCaps(preparsed, &mut caps);
        let _ = HidD_FreePreparsedData(preparsed);
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if status != NTSTATUS(HIDP_STATUS_SUCCESS) {
            return None;
        }
        Some((
            caps.UsagePage,
            caps.Usage,
            caps.InputReportByteLength,
            caps.OutputReportByteLength,
        ))
    }
}

/// Every present HID collection of one vendor. Collections whose caps cannot be
/// read are still returned with zero lengths, so the caller can decide.
pub fn enumerate(vid: u16) -> Vec<Collection> {
    let mut out = Vec::new();
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(
            Some(&GUID_DEVINTERFACE_HID),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) else {
            return out;
        };
        let mut index = 0u32;
        loop {
            let mut iface = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(set, None, &GUID_DEVINTERFACE_HID, index, &mut iface).is_err() {
                break;
            }
            index += 1;

            let mut needed = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &iface, None, 0, Some(&mut needed), None);
            if needed == 0 {
                continue;
            }
            let mut raw = vec![0u8; needed as usize];
            let detail = raw.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &iface, Some(detail), needed, None, None).is_err() {
                continue;
            }
            let path = read_wide((*detail).DevicePath.as_ptr());
            let (pvid, ppid, mi) = parse_path(&path);
            if pvid != Some(vid) {
                continue;
            }
            let (usage_page, usage, input_len, output_len) = hid_caps(&path).unwrap_or((0, 0, 0, 0));
            out.push(Collection {
                path,
                vid,
                pid: ppid.unwrap_or(0),
                interface: mi,
                usage_page,
                usage,
                input_len,
                output_len,
            });
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// An open collection. Reads and writes carry a timeout, so a device that went
/// quiet costs milliseconds instead of hanging the poll.
pub struct Hid {
    handle: HANDLE,
    event: HANDLE,
    in_len: u32,
    out_len: u32,
}

impl Hid {
    pub fn open(path: &str, in_len: u16, out_len: u16) -> Option<Hid> {
        unsafe {
            let w = wide(path);
            let handle = CreateFileW(
                PCWSTR(w.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0),
                None,
            )
            .ok()?;
            let event = match CreateEventW(None, true, false, PCWSTR::null()) {
                Ok(e) => e,
                Err(_) => {
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                    return None;
                }
            };
            Some(Hid {
                handle,
                event,
                in_len: in_len.max(64) as u32,
                out_len: out_len.max(17) as u32,
            })
        }
    }

    pub fn write(&self, frame: &[u8]) -> bool {
        unsafe {
            let mut buf = frame.to_vec();
            buf.resize(self.out_len.max(frame.len() as u32) as usize, 0);
            let _ = ResetEvent(self.event);
            let mut ov = OVERLAPPED {
                hEvent: self.event,
                ..Default::default()
            };
            let mut written = 0u32;
            match WriteFile(self.handle, Some(&buf), Some(&mut written), Some(&mut ov)) {
                Ok(()) => true,
                Err(e) => {
                    if (e.code().0 as u32) & 0xFFFF != ERROR_IO_PENDING {
                        return false;
                    }
                    if WaitForSingleObject(self.event, 300) != WAIT_OBJECT_0 {
                        let _ = CancelIoEx(self.handle, Some(&ov));
                        return false;
                    }
                    GetOverlappedResult(self.handle, &ov, &mut written, false).is_ok()
                }
            }
        }
    }

    pub fn read(&self, timeout_ms: u32) -> Option<Vec<u8>> {
        unsafe {
            let _ = ResetEvent(self.event);
            let mut ov = OVERLAPPED {
                hEvent: self.event,
                ..Default::default()
            };
            let mut buf = vec![0u8; self.in_len as usize];
            let mut got = 0u32;
            match ReadFile(self.handle, Some(&mut buf), Some(&mut got), Some(&mut ov)) {
                Ok(()) => {
                    buf.truncate(got as usize);
                    return Some(buf);
                }
                Err(e) => {
                    if (e.code().0 as u32) & 0xFFFF != ERROR_IO_PENDING {
                        return None;
                    }
                }
            }
            if WaitForSingleObject(self.event, timeout_ms) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(self.handle, Some(&ov));
                let mut drained = 0u32;
                let _ = GetOverlappedResult(self.handle, &ov, &mut drained, true);
                return None;
            }
            let mut n = 0u32;
            if GetOverlappedResult(self.handle, &ov, &mut n, false).is_err() {
                return None;
            }
            buf.truncate(n as usize);
            Some(buf)
        }
    }
}

impl Drop for Hid {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}
