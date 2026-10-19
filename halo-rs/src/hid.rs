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
    /// `HidD_GetProductString`: "USB Receiver", "G Pro Wireless", ...
    pub product: String,
    /// `HidD_GetSerialNumberString`; empty when the device has none. Razer
    /// groups its collections by it, and Synapse's re-parented virtual
    /// children are exactly the ones without one.
    pub serial: String,
}

impl Collection {
    /// The receiver's device instance, taken from the interface path.
    ///
    /// Two Unifying receivers are both `C52B`, so the product id cannot tell
    /// them apart - the instance segment can:
    /// `\?\hid#vid_046d&pid_c52b&mi_02#7&1234abcd&0&0000#{...}`. The trailing
    /// `&0000` is the *collection* number and has to go: one interface hands
    /// out `&0&0000` for its first collection and `&0&0001` for the next, which
    /// is exactly how a receiver's two HID++ collections differ. Keeping it
    /// split one receiver into two groups, and the group holding only the long
    /// collection could not read the empty slots' error replies.
    pub fn instance(&self) -> String {
        let parts: Vec<&str> = self.path.split('#').collect();
        let inst = parts.get(2).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        match inst.rsplit_once('&') {
            Some((head, _collection)) => head.to_string(),
            None => inst,
        }
    }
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

fn hid_caps(path: &str, want_product: bool) -> Option<(u16, u16, u16, u16, String, String)> {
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

        // The product string tells a receiver apart from a plain cabled device
        // when its product id is not in the known table, and the serial groups
        // one physical device's collections together. They cost one more IOCTL
        // per collection, so only the callers that need them ask.
        let strings = |getter: unsafe fn(HANDLE, *mut core::ffi::c_void, u32) -> bool| {
            if !want_product {
                return String::new();
            }
            let mut buf = [0u16; 128];
            if getter(
                handle,
                buf.as_mut_ptr() as *mut _,
                (buf.len() * size_of::<u16>()) as u32,
            ) {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf16_lossy(&buf[..end]).trim().to_string()
            } else {
                String::new()
            }
        };
        let product = strings(HidD_GetProductString);
        let serial = strings(HidD_GetSerialNumberString);

        let mut preparsed = PHIDP_PREPARSED_DATA(0);
        if !HidD_GetPreparsedData(handle, &mut preparsed) {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            return Some((0, 0, 0, 0, product, serial));
        }
        let mut caps = HIDP_CAPS::default();
        let status = HidP_GetCaps(preparsed, &mut caps);
        let _ = HidD_FreePreparsedData(preparsed);
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if status != NTSTATUS(HIDP_STATUS_SUCCESS) {
            return Some((0, 0, 0, 0, product, serial));
        }
        Some((
            caps.UsagePage,
            caps.Usage,
            caps.InputReportByteLength,
            caps.OutputReportByteLength,
            product,
            serial,
        ))
    }
}

/// Every present HID collection, or only one vendor's when `vid` is given.
/// Collections whose caps cannot be read are still returned with zero lengths,
/// so the caller can decide.
fn enumerate_inner(vid: Option<u16>, want_product: bool) -> Vec<Collection> {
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
            let Some(found_vid) = pvid else { continue };
            if vid.is_some_and(|want| want != found_vid) {
                continue;
            }
            let (usage_page, usage, input_len, output_len, product, serial) =
                hid_caps(&path, want_product).unwrap_or((0, 0, 0, 0, String::new(), String::new()));
            out.push(Collection {
                path,
                vid: found_vid,
                pid: ppid.unwrap_or(0),
                interface: mi,
                usage_page,
                usage,
                input_len,
                output_len,
                product,
                serial,
            });
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Every present HID collection of one vendor.
pub fn enumerate(vid: u16) -> Vec<Collection> {
    enumerate_inner(Some(vid), false)
}

/// One vendor's collections, with the product string filled in. Logitech needs
/// it to spot receivers whose product id is not in the known table.
pub fn enumerate_with_product(vid: u16) -> Vec<Collection> {
    enumerate_inner(Some(vid), true)
}

/// Every present HID collection, whatever the vendor (`--scan`).
pub fn enumerate_all() -> Vec<Collection> {
    enumerate_inner(None, true)
}

/// `FeatureReportByteLength` of one collection, asked with a no-access handle
/// (query only - nothing is sent to the device). The G-Wolves web driver picks
/// its collection the same way: exactly a 64-byte feature report (65 with the
/// report id byte) gets the battery request.
pub fn feature_len(path: &str) -> Option<u16> {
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
        (status == NTSTATUS(HIDP_STATUS_SUCCESS)).then_some(caps.FeatureReportByteLength)
    }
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
                // Used as given: a short HID++ collection only accepts its own
                // 7-byte report, so padding a write up to 17 or 20 would fail.
                in_len: in_len.max(1) as u32,
                out_len: out_len.max(1) as u32,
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

    /// Sends a feature report. `buf` must start with the report id (0x00 when
    /// the device has none). HidD's feature calls are synchronous but work on
    /// an overlapped handle - hidapi on Windows does exactly this.
    pub fn set_feature(&self, buf: &[u8]) -> bool {
        unsafe { HidD_SetFeature(self.handle, buf.as_ptr() as *mut _, buf.len() as u32) }
    }

    /// Reads a feature report into a buffer of `len` bytes; the first byte is
    /// the report id. Returns None on any failure.
    pub fn get_feature(&self, len: usize) -> Option<Vec<u8>> {
        unsafe {
            let mut buf = vec![0u8; len];
            HidD_GetFeature(self.handle, buf.as_mut_ptr() as *mut _, len as u32).then_some(buf)
        }
    }

    /// Like `get_feature`, but sends `id` as the report id of the request.
    /// hidapi's `get_feature_report(report_id, len)` does exactly this; some
    /// devices (a DualShock 4's trigger report) only answer when asked by id.
    pub fn get_feature_report(&self, id: u8, len: usize) -> Option<Vec<u8>> {
        unsafe {
            let mut buf = vec![0u8; len];
            buf[0] = id;
            HidD_GetFeature(self.handle, buf.as_mut_ptr() as *mut _, len as u32).then_some(buf)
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
