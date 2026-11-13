//! Legion laptop CPU/GPU temperature and fan RPM, read from the ACPI WMI
//! surface Lenovo's own tooling uses - the same channel Voltide verified
//! against LenovoLegionToolkit-Team/LenovoLegionToolkit on this exact machine
//! (Y7000P 2025, model 83NN, BIOS S9CN19WW):
//!
//! ```text
//! root\WMI -> LENOVO_OTHER_METHOD -> GetFeatureValue(IDs : uint32) -> value
//!   0x05040000  CPU temperature (°C)
//!   0x05050000  GPU temperature (°C)
//!   0x04030001  CPU fan (RPM)
//!   0x04030002  GPU fan (RPM)
//! ```
//!
//! The ACPI WMI instances are only visible to an **elevated** caller - without
//! admin rights enumerating them is denied outright. `Sensors::poll` therefore
//! quietly yields `None` when unelevated and the battery cards keep working;
//! see tools/deploy-elevated.ps1 for the scheduled-task launch that gets here
//! without a UAC prompt.
//!
//! Everything lives on the poller thread: COM apartment and IWbemServices are
//! created there and never cross threads, which keeps the raw interface
//! pointers happy. windows 0.62 ships the raw WMI bindings only - no VARIANT
//! conversion helpers, no CLSID constants - so the unions and the locator GUID
//! are built by hand below.

use windows::core::{w, BSTR, GUID};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CLSCTX_ALL,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR, VT_I4, VT_UI4,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE,
};

/// One sensor row: `reading` is None when the ACPI call answers but the
/// sensor is not plumbed through on this BIOS.
#[derive(Clone, Copy)]
pub struct Sensor {
    pub name: &'static str,
    pub key: &'static str,
    /// (°C, fan RPM); RPM 0 is a real reading - a stopped fan.
    pub reading: Option<(u8, u32)>,
}

/// `(°C, RPM)` per sensor slot, or `None` when the WMI surface is absent.
pub type Pair = Option<(Sensor, Sensor)>;

/// Flat comparable form for change detection: per-slot `Option<(°C, RPM)>`.
pub type Snap = Option<(Option<(i32, u32)>, Option<(i32, u32)>)>;

/// Change-detection snapshot of a poll result.
pub fn snap(pair: &Pair) -> Snap {
    pair.map(|(c, g)| {
        (
            c.reading.map(|(t, f)| (t as i32, f)),
            g.reading.map(|(t, f)| (t as i32, f)),
        )
    })
}

const CPU_TEMP: u32 = 0x0504_0000;
const GPU_TEMP: u32 = 0x0505_0000;
const CPU_FAN: u32 = 0x0403_0001;
const GPU_FAN: u32 = 0x0403_0002;

/// CLSID_WbemLocator - the GUID constant is gone from windows 0.62, so it is
/// spelled out here (wbemcli.h: 4590F811-1D3B-11D2-895B-00C04FB984FB).
const CLSID_WBEM_LOCATOR: GUID = GUID::from_u128(0x4590f811_1d3b_11d2_895b_00c04fb984fb);

/// A `VT_UI4` VARIANT, hand-assembled: windows 0.62 exposes the raw union.
fn var_u32(v: u32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: core::mem::ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_UI4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { ulVal: v },
            }),
        },
    }
}

/// The scalar in a VARIANT that came back from WMI; -1 for anything we do
/// not understand (the sanity windows below then discard it).
unsafe fn variant_scalar(var: &VARIANT) -> i32 {
    unsafe {
        let header = &var.Anonymous.Anonymous;
        let value = &header.Anonymous;
        if header.vt == VT_I4 {
            value.lVal
        } else if header.vt == VT_UI4 {
            value.ulVal as i32
        } else {
            -1
        }
    }
}

pub struct Sensors {
    /// WMI session: the services pointer plus the object path of the
    /// LENOVO_OTHER_METHOD singleton instance.
    session: Option<(IWbemServices, BSTR)>,
    /// console mode writes a per-step trace next to the findings file, so a
    /// hang or abort on an exotic machine can be diagnosed from the log.
    trace: bool,
}

impl Sensors {
    pub fn new() -> Sensors {
        Sensors { session: None, trace: false }
    }

    fn trace_step(&self, msg: &str) {
        if !self.trace {
            return;
        }
        // %APPDATA%\HaloBattery, not %TEMP%: sandboxed invocations redirect
        // TEMP, and the app's own data dir is the one stable location.
        let Some(dir) = appdata_dir() else { return };
        let path = dir.join("sensors-trace.txt");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    }

    /// HRESULT as `0x........` for the trace; two's-complement hex prints the
    /// classic 8-digit code (e.g. 0x80040154 REGDB_E_CLASSNOTREG).
    fn hr(r: &windows::core::Result<()>) -> String {
        match r {
            Ok(()) => "ok".to_string(),
            Err(e) => format!("hr={:#x}", e.code().0),
        }
    }

    /// Opens the WMI session once; a failed open is retried every poll so a
    /// later-elevated run picks the sensors up without a restart.
    fn connect(&mut self) -> bool {
        if self.session.is_some() {
            return true;
        }
        unsafe {
            self.trace_step("01 enter connect");
            // Apartment init on the poller thread. Another component may have
            // already chosen a model or security level - both are fine to
            // ignore, WMI only needs *a* MTA.
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            self.trace_step(&format!("02 CoInitializeEx hr={:#x}", hr.0));
            static SECURITY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SECURITY.swap(true, std::sync::atomic::Ordering::SeqCst) {
                // Process-wide, first caller wins; failures are non-fatal.
                let sec = CoInitializeSecurity(
                    None,
                    -1,
                    None,
                    None,
                    RPC_C_AUTHN_LEVEL_DEFAULT,
                    RPC_C_IMP_LEVEL_IMPERSONATE,
                    None,
                    EOAC_NONE,
                    None,
                );
                self.trace_step(&format!("03 CoInitializeSecurity {}", Self::hr(&sec)));
            }
            let res = CoCreateInstance::<Option<&windows::core::IUnknown>, IWbemLocator>(
                &CLSID_WBEM_LOCATOR,
                None,
                CLSCTX_ALL,
            );
            let locator = match res {
                Ok(l) => {
                    self.trace_step("04 CoCreateInstance done (CLSCTX_ALL)");
                    l
                }
                Err(e) => {
                    self.trace_step(&format!(
                        "04 CoCreateInstance FAILED hr={:#x} (CLSCTX_ALL)",
                        e.code().0
                    ));
                    // One retry scoped to in-proc servers: some hardened setups
                    // reject the broad activation context outright.
                    match CoCreateInstance::<Option<&windows::core::IUnknown>, IWbemLocator>(
                        &CLSID_WBEM_LOCATOR,
                        None,
                        CLSCTX_INPROC_SERVER,
                    ) {
                        Ok(l) => {
                            self.trace_step("04 CoCreateInstance done (retry INPROC_SERVER)");
                            l
                        }
                        Err(e2) => {
                            self.trace_step(&format!(
                                "04 CoCreateInstance FAILED hr={:#x} (retry INPROC_SERVER)",
                                e2.code().0
                            ));
                            return false;
                        }
                    }
                }
            };
            let res = locator.ConnectServer(
                &BSTR::from("ROOT\\WMI"),
                &BSTR::default(),
                &BSTR::default(),
                &BSTR::default(),
                0,
                &BSTR::default(),
                None::<&IWbemContext>,
            );
            let Ok(services) = res.map_err(|e| {
                self.trace_step(&format!("05 ConnectServer FAILED hr={:#x}", e.code().0));
                e
            }) else {
                return false;
            };
            self.trace_step("05 ConnectServer done");
            let _ = CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR_NULL,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            );
            // Find the singleton instance path. Non-elevated enumeration is
            // denied outright, which lands in the same "no sensors" bucket.
            let res = services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT * FROM LENOVO_OTHER_METHOD"),
                WBEM_FLAG_FORWARD_ONLY,
                None::<&IWbemContext>,
            );
            let Ok(enum_) = res.map_err(|e| {
                self.trace_step(&format!("06 ExecQuery FAILED hr={:#x}", e.code().0));
                e
            }) else {
                return false;
            };
            self.trace_step("06 ExecQuery done");
            let mut slot: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            if enum_.Next(WBEM_INFINITE, &mut slot, &mut returned).is_err() || returned == 0 {
                self.trace_step("07 enum Next FAILED/EMPTY");
                return false;
            }
            self.trace_step("07 enum Next done");
            let Some(obj) = slot[0].take() else { return false };
            let mut var = VARIANT::default();
            if obj.Get(w!("__PATH"), 0, &mut var, None, None).is_err() {
                self.trace_step("08 Get __PATH FAILED");
                return false;
            }
            self.trace_step("08 Get __PATH done");
            if var.Anonymous.Anonymous.vt != VT_BSTR {
                return false;
            }
            let bstr = &var.Anonymous.Anonymous.Anonymous.bstrVal;
            let path = BSTR::from_wide(&**bstr);
            self.session = Some((services, path));
            true
        }
    }

    /// `None` when unavailable (unelevated / not a Legion / driver absent);
    /// `Some([cpu, gpu])` once connected, with per-slot readings possibly
    /// invalid on this BIOS.
    pub fn poll(&mut self) -> Pair {
        if !self.connect() {
            return None;
        }
        let Some((services, path)) = self.session.as_ref() else {
            return None;
        };
        unsafe {
            let cpu = feature(services, path, CPU_TEMP, CPU_FAN);
            let gpu = feature(services, path, GPU_TEMP, GPU_FAN);
            Some((
                Sensor { name: "CPU", key: "lenovo-cpu", reading: cpu },
                Sensor { name: "GPU", key: "lenovo-gpu", reading: gpu },
            ))
        }
    }
}

/// One `GetFeatureValue` round trip. The ACPI surface answers even where the
/// sensor is not plumbed through, so both reads get sanity-checked: temps
/// outside 1..=120 and fans above 10000 are garbage and reported as None.
unsafe fn feature(services: &IWbemServices, path: &BSTR, temp_id: u32, fan_id: u32) -> Option<(u8, u32)> {
    let temp = get_value(services, path, temp_id)?;
    if !temp_ok(temp) {
        return None;
    }
    let fan = get_value(services, path, fan_id).unwrap_or(-1);
    let fan = if fan_ok(fan) { fan as u32 } else { 0 };
    Some((temp as u8, fan))
}

fn temp_ok(v: i32) -> bool {
    (1..=120).contains(&v)
}

fn fan_ok(v: i32) -> bool {
    (0..=10000).contains(&v)
}

unsafe fn get_value(services: &IWbemServices, path: &BSTR, id: u32) -> Option<i32> {
    unsafe {
        let mut obj: Option<IWbemClassObject> = None;
        services
            .GetObject(path, WBEM_GENERIC_FLAG_TYPE(0), None::<&IWbemContext>, Some(&mut obj), None)
            .ok()?;
        let obj = obj?;
        let mut in_def: Option<IWbemClassObject> = None;
        let mut out_def: Option<IWbemClassObject> = None;
        obj.GetMethod(w!("GetFeatureValue"), 0, &mut in_def, &mut out_def).ok()?;
        let in_obj = in_def?.SpawnInstance(0).ok()?;
        in_obj.Put(w!("IDs"), 0, &var_u32(id), 0).ok()?;
        let mut out: Option<IWbemClassObject> = None;
        services
            .ExecMethod(
                path,
                &BSTR::from("GetFeatureValue"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None::<&IWbemContext>,
                &in_obj,
                Some(&mut out),
                None,
            )
            .ok()?;
        let out = out?;
        let mut var = VARIANT::default();
        out.Get(w!("value"), 0, &mut var, None, None).ok()?;
        Some(variant_scalar(&var))
    }
}

use windows::core::PCWSTR;
const PCWSTR_NULL: PCWSTR = PCWSTR::null();

/// The app's data dir; also where console mode leaves its findings.
fn appdata_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    let dir = std::path::PathBuf::from(base).join("HaloBattery");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// `--sensors` console mode: ASCII-only findings (a GBK console mangles
/// UTF-8), written to stdout **and** %APPDATA%\HaloBattery\sensors.txt - a
/// windows_subsystem="windows" exe has no reliable console, the file is what
/// the elevated deploy script and tooling read.
pub fn console_print() {
    let mut lines: Vec<String> = Vec::new();
    let mut s = Sensors::new();
    s.trace = true;
    match s.poll() {
        None => lines.push("SENSORS=UNAVAILABLE (not elevated, or not a Legion)".to_string()),
        Some((cpu, gpu)) => {
            for sensor in [cpu, gpu] {
                match sensor.reading {
                    Some((t, f)) => {
                        lines.push(format!("{}={}C FAN={}RPM", sensor.name, t, f));
                    }
                    None => lines.push(format!("{}=INVALID", sensor.name)),
                }
            }
        }
    }
    for line in &lines {
        println!("{line}");
    }
    if let Some(dir) = appdata_dir() {
        let _ = std::fs::write(dir.join("sensors.txt"), lines.join("\n") + "\n");
    }
}

#[cfg(test)]
mod tests {
    use super::{fan_ok, temp_ok};

    #[test]
    fn sanity_windows() {
        assert!(temp_ok(30));
        assert!(temp_ok(95));
        assert!(!temp_ok(0), "ACPI answers 0 when the sensor is not plumbed");
        assert!(!temp_ok(200));
        assert!(fan_ok(0));
        assert!(fan_ok(1900));
        assert!(!fan_ok(-1));
        assert!(!fan_ok(20000));
    }
}

