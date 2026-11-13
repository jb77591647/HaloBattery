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
//! The transport is **mi.dll** (the Microsoft Management Infrastructure client
//! behind PowerShell's `Invoke-CimMethod`) loaded at runtime - NOT the raw
//! COM/WbemLocator path. Rationale: this machine's WMI COM registrations
//! (`CLSID_WbemLocator {4590F811-...}` and family) were wiped by some cleanup
//! tool, so `CoCreateInstance` fails with REGDB_E_CLASSNOTREG even elevated,
//! while every mi.dll-based client (Get-CimInstance, Voltide) works fine.
//!
//! The ACPI WMI methods are only visible to an **elevated** caller - without
//! admin rights invoking them is denied outright. `Sensors::poll` therefore
//! quietly yields `None` when unelevated and the battery cards keep working;
//! see tools/deploy-elevated.ps1 for the scheduled-task launch that gets here
//! without a UAC prompt.
//!
//! Everything lives on the poller thread: the MI application/session handles
//! are Box-pinned there and never cross threads. The mi.h ABI is ported by
//! hand below (function-table structs with exact member order from the
//! Windows SDK 10.0.26100 mi.h); unused entries are skipped - only the
//! offsets of the members we call matter.

use std::ffi::c_void;
use std::sync::OnceLock;
use windows::core::{s, w, PCWSTR};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

// ---------------------------------------------------------------------------
// mi.h ABI port (x64, UNICODE build)
// ---------------------------------------------------------------------------

type MiResult = u32;
type MiType = u32;
const MI_RESULT_OK: MiResult = 0;
const MI_UINT32: MiType = 5;
const MI_FLAG_IN: u32 = 1 << 13;

/// CIM value buffer - oversized stand-in for the `MI_Value` union (the C union
/// is at most 40-ish bytes; every member we touch lives in the first 4). Being
/// oversized makes reads *into* it safe for any type the server may write.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct MiValue {
    uint32: u32,
    _rest: [u8; 56],
}
impl MiValue {
    fn zeroed() -> Self {
        MiValue { uint32: 0, _rest: [0; 56] }
    }
}

/// The 24-byte handle structs: `{ u64 reserved1, ptrdiff_t reserved2, ft }`.
/// All three share the shape; the internals live in `reserved` and rely on the
/// handle staying at a stable address, hence the `Box` in `Sensors`.
#[repr(C)]
struct MiHandle {
    reserved1: u64,
    reserved2: isize,
    ft: usize,
}
impl MiHandle {
    fn zeroed() -> Self {
        MiHandle { reserved1: 0, reserved2: 0, ft: 0 }
    }
}

/// Opaque handles/decls we only ever pass as NULL.
#[repr(C)]
struct MiOpaque {
    _field: usize,
}

type MiCloseApp = unsafe extern "system" fn(*mut MiHandle) -> MiResult;
type MiNewSession = unsafe extern "system" fn(
    *mut MiHandle,     // application
    PCWSTR,            // protocol (NULL = default)
    PCWSTR,            // destination (NULL = local machine)
    *mut MiOpaque,     // destination options
    *mut MiOpaque,     // session callbacks
    *mut *mut MiInst,  // extended error
    *mut MiHandle,     // session out
) -> MiResult;
type MiNewInstance = unsafe extern "system" fn(
    *mut MiHandle,     // application
    PCWSTR,            // class name
    *const MiOpaque,   // class decl (NULL = dynamic instance)
    *mut *mut MiInst,  // instance out
) -> MiResult;

#[repr(C)]
struct MiApplicationFT {
    close: MiCloseApp,
    new_session: MiNewSession,
    /// **MI_ApplicationFT index 2 is NewHostedProvider, not NewInstance.**
    /// Treating it as NewInstance is a silent disaster: NewHostedProvider takes
    /// (namespace, providerName, mi_Main fn-ptr, extendedError, provider out)
    /// and writes a hosted-provider handle through whatever it finds in the
    /// 5th slot - we handed it an `MI_Instance**`, so it wrote a pointer into
    /// unmapped memory (access violation) and, when the write landed, corrupted
    /// the heap (ntdll c0000374 on the way out). Verified against
    /// SDK 10.0.26100 mi.h line 6042: Close, NewSession, NewHostedProvider,
    /// NewInstance, NewDestinationOptions, ...
    _new_hosted_provider: usize,
    new_instance: MiNewInstance,
}

type MiCloseSession = unsafe extern "system" fn(
    *mut MiHandle, // session
    *mut c_void,   // completion context
    Option<unsafe extern "system" fn(*mut c_void)>, // completion callback
) -> MiResult;
type MiInvoke = unsafe extern "system" fn(
    *mut MiHandle,     // session
    u32,               // flags
    *mut MiOpaque,     // operation options
    PCWSTR,            // namespace
    PCWSTR,            // class name
    PCWSTR,            // method name
    *const MiInst,     // inbound instance (target)
    *const MiInst,     // inbound properties (method parameters)
    *mut MiOpaque,     // callbacks (NULL = synchronous)
    *mut MiHandle,     // operation out
);
type MiEnumerate = unsafe extern "system" fn(
    *mut MiHandle,     // session
    u32,               // flags
    *mut MiOpaque,     // operation options
    PCWSTR,            // namespace
    PCWSTR,            // class name
    u8,                // keys only
    *mut MiOpaque,     // callbacks (NULL = synchronous)
    *mut MiHandle,     // operation out
);

/// Member order per MI_SessionFT (SDK 10.0.26100 mi.h): Close, GetApplication,
/// GetInstance, ModifyInstance, CreateInstance, DeleteInstance, Invoke, ...
/// Trailing entries are skipped.
#[repr(C)]
struct MiSessionFT {
    close: MiCloseSession,
    _get_application: usize,
    _get_instance: usize,
    _modify_instance: usize,
    _create_instance: usize,
    _delete_instance: usize,
    invoke: MiInvoke,
}

/// Invoke sits at index 6 and EnumerateInstances at index 7 of the same
/// MI_SessionFT table; this second view gives the enumerate call type-safe
/// access without overlapping the first view's typed fields.
#[repr(C)]
struct MiSessionEnumFT {
    _close: usize,
    _get_application: usize,
    _get_instance: usize,
    _modify_instance: usize,
    _create_instance: usize,
    _delete_instance: usize,
    _invoke: usize,
    enumerate: MiEnumerate,
}

type MiCloseOperation = unsafe extern "system" fn(*mut MiHandle) -> MiResult;
type MiGetInstanceResult = unsafe extern "system" fn(
    *mut MiHandle,       // operation
    *mut *const MiInst,  // instance out
    *mut u8,             // more results
    *mut MiResult,       // result code
    *mut PCWSTR,         // error message
    *mut *const MiInst,  // completion details
) -> MiResult;

#[repr(C)]
struct MiOperationFT {
    close: MiCloseOperation,
    cancel: usize,
    get_session: usize,
    get_instance: MiGetInstanceResult,
}

type MiAddElement = unsafe extern "system" fn(
    *mut MiInst,      // self
    PCWSTR,           // name
    *const MiValue,   // value
    MiType,           // type
    u32,              // flags
) -> MiResult;
type MiClone = unsafe extern "system" fn(
    *const MiInst,      // self
    *mut *mut MiInst,   // clone out (caller-owned)
) -> MiResult;

/// The clone entry sits at index 0 of MI_InstanceFT - a second view onto the
/// same table keeps the access type-safe.
#[repr(C)]
struct MiInstanceCloneFT {
    clone: MiClone,
}
type MiGetElement = unsafe extern "system" fn(
    *const MiInst,    // self
    PCWSTR,           // name
    *mut MiValue,     // value out
    *mut MiType,      // type out
    *mut u32,         // flags out
    *mut u32,         // index out
) -> MiResult;
type MiDelete = unsafe extern "system" fn(*mut MiInst) -> MiResult;

/// Member order per MI_InstanceFT: Clone, Destruct, Delete, IsA, GetClassName,
/// SetNameSpace, GetNameSpace, GetElementCount, AddElement, SetElement, ...
/// Trailing entries are skipped.
#[repr(C)]
struct MiInstanceFT {
    _clone: usize,
    _destruct: usize,
    _delete: usize,
    _isa: usize,
    _get_class_name: usize,
    _set_namespace: usize,
    _get_namespace: usize,
    _get_element_count: usize,
    add_element: MiAddElement,
    _set_element: usize,
    _set_element_at: usize,
    get_element: MiGetElement,
}

/// The delete entry sits at index 2; a second view onto the same table keeps
/// both accesses type-safe without overlapping field positions.
#[repr(C)]
struct MiInstanceDeleteFT {
    _clone: usize,
    _destruct: usize,
    delete: MiDelete,
}

#[repr(C)]
struct MiInst {
    ft: *const MiInstanceFT,
}

/// `MI_Application_InitializeV1` - the one real export we need.
type MiInitialize = unsafe extern "system" fn(
    u32,               // flags
    PCWSTR,            // application id
    *mut *mut MiInst,  // extended error
    *mut MiHandle,     // application out
) -> MiResult;

static MI_INITIALIZE: OnceLock<Option<MiInitialize>> = OnceLock::new();

/// Loads mi.dll and resolves `MI_Application_InitializeV1` once; `None` when
/// the DLL is absent (non-Windows-core setups are not supported anyway).
fn mi_initialize() -> Option<MiInitialize> {
    *MI_INITIALIZE.get_or_init(|| unsafe {
        let lib = LoadLibraryA(s!("mi.dll")).ok()?;
        let proc = GetProcAddress(lib, s!("MI_Application_InitializeV1"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, MiInitialize>(proc))
    })
}

// ---------------------------------------------------------------------------
// Sensor plumbing (public API unchanged from the COM version)
// ---------------------------------------------------------------------------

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

/// Box-pinned MI handles: the internals hang internal state off `reserved`,
/// so both handles must stay at fixed addresses for the session's lifetime.
struct MiHandles {
    app: MiHandle,
    session: MiHandle,
    /// First `LENOVO_OTHER_METHOD` instance - the method call target. The
    /// provider rejects class-level (static) invocation with
    /// WBEM_E_INVALID_METHOD_PARAMETERS (verified both via Invoke-CimMethod
    /// and the user's admin shell), so the call must ride an instance, the
    /// same way Voltide's SELECT * + InvokeMethod does.
    target: *mut MiInst,
}

pub struct Sensors {
    /// MI application + session, created once and retried on failure so a
    /// later-elevated run picks the sensors up without a restart.
    session: Option<Box<MiHandles>>,
    /// console mode writes a per-step trace next to the findings file, so a
    /// hang or abort on an exotic machine can be diagnosed from the log.
    trace: bool,
}

impl Sensors {
    pub fn new() -> Sensors {
        Sensors {
            session: None,
            // console mode sets this directly; GUI mode opts in via env var
            trace: std::env::var_os("HALO_SENSORS_TRACE").is_some(),
        }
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

    /// Opens the MI session once; a failed open is retried every poll so a
    /// later-elevated run picks the sensors up without a restart.
    fn connect(&mut self) -> bool {
        if self.session.is_some() {
            return true;
        }
        unsafe {
            self.trace_step("01 enter connect");
            // Apartment init on the poller thread - MI's local stack may end
            // up riding on COM; failure (already initialized differently) is
            // non-fatal.
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            self.trace_step(&format!("02 CoInitializeEx hr={:#x}", hr.0));

            let Some(init) = mi_initialize() else {
                self.trace_step("03 mi.dll load FAILED (mi.dll absent?)");
                return false;
            };
            self.trace_step("03 mi.dll loaded");

            let mut app = MiHandle::zeroed();
            let hr = init(0, PCWSTR::null(), ptr::null_mut(), &mut app);
            if hr != MI_RESULT_OK {
                self.trace_step(&format!("04 MI_Application_InitializeV1 FAILED hr={hr:#x}"));
                return false;
            }
            self.trace_step("04 MI_Application_InitializeV1 done");

            if app.ft == 0 {
                self.trace_step("05 Initialize returned null ft");
                return false;
            }
            let appft = &*(app.ft as *const MiApplicationFT);

            let mut session = MiHandle::zeroed();
            let hr = (appft.new_session)(
                &mut app,
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut session,
            );
            if hr != MI_RESULT_OK {
                self.trace_step(&format!("06 MI_Application_NewSession FAILED hr={hr:#x}"));
                let _ = (appft.close)(&mut app);
                return false;
            }
            self.trace_step("06 MI_Application_NewSession done");

            // The provider only accepts instance-level invocation, so grab
            // the first LENOVO_OTHER_METHOD instance as the call target. This
            // also doubles as the elevation gate: unelevated enumeration is
            // denied outright (the COM version failed per-call instead; here
            // the session simply never opens, which is cheaper).
            let enumft = &*(session.ft as *const MiSessionEnumFT);
            let mut eop = MiHandle::zeroed();
            (enumft.enumerate)(
                &mut session,
                0,
                ptr::null_mut(),
                w!("ROOT\\WMI"),
                w!("LENOVO_OTHER_METHOD"),
                0, // full instances, mirroring Voltide's SELECT *
                ptr::null_mut(),
                &mut eop,
            );
            let mut target: *mut MiInst = ptr::null_mut();
            if eop.ft != 0 {
                let opft = &*(eop.ft as *const MiOperationFT);
                let mut inst: *const MiInst = ptr::null();
                let mut more: u8 = 0;
                let mut res: MiResult = 1;
                let mut errmsg: PCWSTR = PCWSTR::null();
                let mut details: *const MiInst = ptr::null();
                let hr = (opft.get_instance)(&mut eop, &mut inst, &mut more, &mut res, &mut errmsg, &mut details);
                if hr == MI_RESULT_OK && res == MI_RESULT_OK && !inst.is_null() {
                    // The returned instance is owned by the operation and is
                    // freed by MI_Operation_Close - clone it before closing
                    // (a raw kept pointer here was a use-after-free that took
                    // the whole process down on the first poll).
                    let clft = &*((*inst).ft as *const MiInstanceCloneFT);
                    let mut owned: *mut MiInst = ptr::null_mut();
                    let chr = (clft.clone)(inst, &mut owned);
                    if chr == MI_RESULT_OK && !owned.is_null() {
                        target = owned;
                        self.trace_step("07 clone ok");
                    } else {
                        self.trace_step(&format!("07 MI_Instance_Clone FAILED hr={chr:#x}"));
                    }
                } else {
                    self.trace_step(&format!("07 enumerate hr={hr:#x} result={res:#x} (denied when unelevated)"));
                }
                let _ = (opft.close)(&mut eop);
            } else {
                self.trace_step("07 enumerate returned null op.ft");
            }
            if target.is_null() {
                // No instance reachable (unelevated / not a Legion) - tear the
                // session down and retry on the next poll.
                if session.ft != 0 {
                    let ft = &*(session.ft as *const MiSessionFT);
                    let _ = (ft.close)(&mut session, ptr::null_mut(), None);
                }
                let _ = (appft.close)(&mut app);
                return false;
            }
            self.trace_step("07 enumerate LENOVO_OTHER_METHOD done");

            self.session = Some(Box::new(MiHandles { app, session, target }));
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
        let Some(h) = self.session.as_ref() else {
            return None;
        };
        let trace = self.trace;
        let target = h.target;
        let cpu = unsafe { feature(&h.app, &h.session, target, CPU_TEMP, CPU_FAN, trace) };
        let gpu = unsafe { feature(&h.app, &h.session, target, GPU_TEMP, GPU_FAN, trace) };
        Some((
            Sensor { name: "CPU", key: "lenovo-cpu", reading: cpu },
            Sensor { name: "GPU", key: "lenovo-gpu", reading: gpu },
        ))
    }
}

impl Drop for Sensors {
    fn drop(&mut self) {
        if let Some(mut h) = self.session.take() {
            unsafe {
                let MiHandles { app, session, target } = &mut *h;
                if self.trace {
                    trace_now("drop: begin");
                }
                if !(*target).is_null() && !(*(*target)).ft.is_null() {
                    delete_instance(*target);
                }
                if self.trace {
                    trace_now("drop: target deleted");
                }
                if session.ft != 0 {
                    let ft = &*(session.ft as *const MiSessionFT);
                    let _ = (ft.close)(session, ptr::null_mut(), None);
                }
                if self.trace {
                    trace_now("drop: session closed");
                }
                if app.ft != 0 {
                    let ft = &*(app.ft as *const MiApplicationFT);
                    let _ = (ft.close)(app);
                }
                if self.trace {
                    trace_now("drop: app closed");
                }
            }
        }
    }
}

use std::ptr;

/// One `GetFeatureValue` round trip. The ACPI surface answers even where the
/// sensor is not plumbed through, so both reads get sanity-checked: temps
/// outside 1..=120 and fans above 10000 are garbage and reported as None.
unsafe fn feature(app: &MiHandle, session: &MiHandle, target: *mut MiInst, temp_id: u32, fan_id: u32, trace: bool) -> Option<(u8, u32)> {
    let temp = get_value(app, session, target, temp_id, trace)?;
    if !temp_ok(temp) {
        return None;
    }
    let fan = get_value(app, session, target, fan_id, trace).unwrap_or(-1);
    let fan = if fan_ok(fan) { fan as u32 } else { 0 };
    Some((temp as u8, fan))
}

fn temp_ok(v: i32) -> bool {
    (1..=120).contains(&v)
}

fn fan_ok(v: i32) -> bool {
    (0..=10000).contains(&v)
}

/// Synchronous `LENOVO_OTHER_METHOD.GetFeatureValue(IDs) -> value` via the
/// session's Invoke (callbacks NULL makes the operation synchronous, per the
/// mi.h docs: "the client must call MI_Operation_GetInstance to receive the
/// object and/or operation return code").
unsafe fn get_value(app: &MiHandle, session: &MiHandle, target: *mut MiInst, id: u32, trace: bool) -> Option<i32> {
    unsafe {
        if session.ft == 0 || app.ft == 0 {
            return None;
        }
        let appft = &*(app.ft as *const MiApplicationFT);
        let sessft = &*(session.ft as *const MiSessionFT);

        // In-parameters instance: a dynamic instance carrying `IDs`.
        let mut params: *mut MiInst = ptr::null_mut();
        let hr = (appft.new_instance)(
            app as *const MiHandle as *mut MiHandle,
            w!("GetFeatureValue"),
            ptr::null(),
            &mut params,
        );
        if hr != MI_RESULT_OK || params.is_null() {
            if trace {
                trace_now(&format!("  inst NewInstance FAILED hr={hr:#x}"));
            }
            return None;
        }
        if trace {
            trace_now("  inst NewInstance done");
        }
        let val = MiValue { uint32: id, _rest: [0; 56] };
        let instft = &*(*params).ft;
        let hr = (instft.add_element)(params, w!("IDs"), &val as *const MiValue, MI_UINT32, MI_FLAG_IN);
        if hr != MI_RESULT_OK {
            if trace {
                trace_now(&format!("  inst AddElement FAILED hr={hr:#x}"));
            }
            delete_instance(params);
            return None;
        }
        if trace {
            trace_now("  inst AddElement done");
        }

        let mut op = MiHandle::zeroed();
        // Instance-level invocation: the target instance rides inboundInstance
        // and className stays NULL - the provider rejects the class-level
        // (static) form with WBEM_E_INVALID_METHOD_PARAMETERS.
        (sessft.invoke)(
            session as *const MiHandle as *mut MiHandle,
            0,
            ptr::null_mut(),
            w!("ROOT\\WMI"),
            PCWSTR::null(),
            w!("GetFeatureValue"),
            target as *const MiInst,
            params as *const MiInst,
            ptr::null_mut(),
            &mut op,
        );
        if trace {
            trace_now(&format!("  invoke submitted id={id:#x} op.ft={:#x}", op.ft));
        }

        let mut out: Option<i32> = None;
        if op.ft != 0 {
            let opft = &*(op.ft as *const MiOperationFT);
            let mut inst: *const MiInst = ptr::null();
            let mut more: u8 = 0;
            let mut res: MiResult = 1;
            let mut errmsg: PCWSTR = PCWSTR::null();
            let mut details: *const MiInst = ptr::null();
            let hr = (opft.get_instance)(&mut op, &mut inst, &mut more, &mut res, &mut errmsg, &mut details);
            if trace {
                trace_now(&format!("  invoke id={id:#x} get_instance hr={hr:#x} result={res:#x} inst_null={}", inst.is_null()));
            }
            if hr == MI_RESULT_OK && res == MI_RESULT_OK && !inst.is_null() {
                let outft = &*(*inst).ft;
                let mut value = MiValue::zeroed();
                let mut ty: MiType = 0;
                let hr = (outft.get_element)(inst, w!("value"), &mut value, &mut ty, ptr::null_mut(), ptr::null_mut());
                if trace {
                    trace_now(&format!("  inst GetElement(value) hr={hr:#x} type={ty}"));
                }
                if hr == MI_RESULT_OK && ty == MI_UINT32 {
                    out = Some(value.uint32 as i32);
                }
            }
            if trace {
                trace_now("  invoke op closing");
            }
            let _ = (opft.close)(&mut op);
            if trace {
                trace_now("  invoke op closed");
            }
        } else if trace {
            trace_now("  invoke returned null op.ft");
        }

        delete_instance(params);
        if trace {
            trace_now("  params deleted");
        }
        out
    }
}

unsafe fn delete_instance(inst: *mut MiInst) {
    if inst.is_null() || (*inst).ft.is_null() {
        return;
    }
    // MI_InstanceFT index 2 is Delete - same table, second view.
    let dt = &*((*inst).ft as *const MiInstanceDeleteFT);
    let _ = (dt.delete)(inst);
}

fn trace_now(msg: &str) {
    // console-mode trace for per-feature steps (Sensors may not exist here)
    if let Some(dir) = appdata_dir() {
        let path = dir.join("sensors-trace.txt");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    }
}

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
    // A crash mid-probe used to leave the PREVIOUS run's findings on disk,
    // which reads exactly like a fresh answer - the deploy script has already
    // been fooled by that once. Reset both files up front: an aborted run now
    // leaves "SENSORS=RUNNING" behind, which cannot be mistaken for a result.
    if let Some(dir) = appdata_dir() {
        let _ = std::fs::write(dir.join("sensors-trace.txt"), b"");
        let _ = std::fs::write(dir.join("sensors.txt"), b"SENSORS=RUNNING\n");
    }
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
