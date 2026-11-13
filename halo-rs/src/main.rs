//! HaloBattery — Rust + Slint rewrite.
//!
//! The tray menu is native; the flyout is drawn by Slint in the Fluent design
//! system that ships with it. Devices come from two providers:
//!
//!   * `bt`      Bluetooth, straight from SetupAPI (~4 ms a snapshot)
//!   * `pulsar`  Pulsar / ATK / VXE / Hitscan mice over HID (~1 ms when idle)

#![windows_subsystem = "windows"]

mod am_infinity;
mod asus;
mod audeze;
mod autostart;
mod bt;
mod catalog;
mod corsair;
mod devices;
mod elevate;
mod eightbitdo;
mod gwolves;
mod hid;
mod hyperx;
mod jbl;
mod jm;
mod keychron;
mod lamzu;
mod logitech;
mod mchose;
mod nintendo;
mod nzxt;
mod playstation;
mod provider;
mod pulsar;
mod razer;
mod sensors;
mod settings;
mod startlog;
mod steelseries;
mod store;
mod thermal;
mod toast;
mod trayicon;
mod wlmouse;
mod xinput;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::{Model, ModelRc, Timer, TimerMode, VecModel};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmEnableBlurBehindWindow, DwmSetWindowAttribute, DWM_BB_ENABLE, DWM_BLURBEHIND,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::HRGN;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, GetSystemMetrics, GetWindowLongW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SystemParametersInfoW, GWL_EXSTYLE, HWND_TOPMOST, SM_CXSCREEN,
    SM_CYSCREEN, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use devices::{Device, Source};
use provider::Provider;

slint::include_modules!();

/// Poison-tolerant lock. Every panic in a callback poisons the mutex it held;
/// with `.lock().unwrap()` the *next* locker panics too and the event loop
/// dies while the tray icon keeps looking alive - clicks go nowhere. Unwrapping
/// the poison keeps the surviving threads running instead.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Poll cadence floor; the configured interval comes from settings.
const POLL_MIN: Duration = Duration::from_millis(1000);
const VERSION: &str = "0.15.3";
/// How long the floating over-temperature warning stays on screen per firing.
const WARN_VISIBLE: Duration = Duration::from_secs(5);

/// Every vendor protocol the app knows, in poll order. Adding one is a line
/// here plus a module - nothing else in the app has to change.
fn all_providers() -> Vec<Box<dyn Provider>> {
    vec![
        Box::new(bt::Bluetooth::default()),
        Box::new(logitech::Logitech::default()),
        Box::new(pulsar::Pulsar::default()),
        Box::new(razer::Razer::default()),
        Box::new(corsair::Corsair::default()),
        Box::new(hyperx::HyperX::default()),
        Box::new(asus::Asus::default()),
        Box::new(keychron::Keychron::default()),
        Box::new(eightbitdo::EightBitDo::default()),
        Box::new(playstation::PlayStation::default()),
        Box::new(nintendo::Nintendo::default()),
        Box::new(xinput::XInput::default()),
        Box::new(wlmouse::WLmouse::default()),
        Box::new(gwolves::GWolves::default()),
        Box::new(lamzu::Lamzu::default()),
        Box::new(mchose::Mchose::default()),
        Box::new(am_infinity::AmInfinity::default()),
        Box::new(nzxt::Nzxt::default()),
        Box::new(audeze::Audeze::default()),
        Box::new(jbl::Jbl::default()),
        Box::new(steelseries::SteelSeries::default()),
    ]
}

fn main() {
    startlog::install_panic_hook();
    // Fluent sizes are in device-independent pixels; without per-monitor v2 the
    // compositor would bitmap-stretch the whole flyout on a scaled display.
    // Fails with access-denied when a manifest already set it; harmless either way.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let args: Vec<String> = std::env::args().collect();
    startlog::note(format!(
        "start v{VERSION} elevated={} args={:?}",
        startlog::is_elevated(),
        &args[1..]
    ));
    if args.iter().any(|a| a == "--scan") {
        scan();
        return;
    }
    if args.iter().any(|a| a == "--probe") {
        probe(args.iter().any(|a| a == "--verbose"));
        return;
    }
    if args.iter().any(|a| a == "--demo") {
        demo(args.iter().any(|a| a == "--demo-sensors"));
        return;
    }
    if args.iter().any(|a| a == "--about") {
        about_only();
        return;
    }
    if args.iter().any(|a| a == "--settings-preview") {
        settings_preview();
        return;
    }
    if args.iter().any(|a| a == "--supported-preview") {
        supported_preview();
        return;
    }
    if args.iter().any(|a| a == "--bench") {
        bench();
        return;
    }
    if args.iter().any(|a| a == "--icon-dump") {
        icon_dump();
        return;
    }
    if args.iter().any(|a| a == "--sensors") {
        sensors::console_print();
        return;
    }
    let preview = args.iter().any(|a| a == "--preview");
    // 温度/风扇只有管理员令牌能读（root\WMI 的 Legion ACPI）。以前靠计划任务
    // 在登录时给最高权限，现在自己提权：未提权就拉起一份提权副本再退出。
    // 放在所有 CLI 分支之后，`--sensors` / `--scan` 这些诊断命令不会被
    // 悄悄换成另一个进程执行。
    if !startlog::is_elevated() && !args.iter().any(|a| a == elevate::MARKER) {
        let mut tries = 0;
        loop {
            if elevate::relaunch(&args) {
                startlog::note("not elevated: handed over to an elevated copy, exiting this one");
                return;
            }
            tries += 1;
            startlog::note(format!("WARN: elevation failed (attempt {tries}), asking the user"));
            // 弹窗最多问 3 次：用户点「取消」是他的选择，一个提示框不该挡住启动。
            if tries >= 3 || !elevate::ask_retry() {
                startlog::note("WARN: continuing WITHOUT elevation - temperature cards will be missing");
                break;
            }
        }
    }
    if let Err(e) = run(preview) {
        // GUI 子系统没有 stderr，这行以前等于写进虚空。
        startlog::note(format!("fatal: {e}"));
        eprintln!("HaloBattery: {e}");
    }
    startlog::note("exit cleanly");
}

fn about_only() {
    let ui = About::new().expect("window");
    ui.set_version(VERSION.into());
    ui.show().ok();
    let timer = Timer::default();
    timer.start(TimerMode::SingleShot, Duration::from_secs(30), || {
        slint::quit_event_loop().ok();
    });
    std::mem::forget(timer);
    slint::run_event_loop().ok();
}

/// `--settings-preview`: the settings window with sample values, for
/// screenshots without touching the real config.
fn settings_preview() {
    let ui = SettingsPage::new().expect("window");
    ui.set_interval(10);
    ui.set_low_alert(true);
    ui.set_low_at(20);
    ui.set_temp_alert(true);
    ui.set_cpu_temp_at(90);
    ui.set_gpu_temp_at(85);
    ui.show().ok();
    let timer = Timer::default();
    timer.start(TimerMode::SingleShot, Duration::from_secs(30), || {
        slint::quit_event_loop().ok();
    });
    std::mem::forget(timer);
    slint::run_event_loop().ok();
}

/// Render a few tray icon states to raw RGBA files, for eyeballing via PNG.
fn icon_dump() {
    std::fs::create_dir_all("preview").ok();
    for (name, level, charging) in [
        ("none", None, false),
        ("70", Some(70u8), false),
        ("40", Some(40u8), false),
        ("15", Some(15u8), false),
        ("chg", Some(90u8), true),
    ] {
        std::fs::write(format!("preview/tray-{name}.raw"), trayicon::render(level, charging))
            .expect("write");
        println!("preview/tray-{name}.raw");
    }
}

/// Process start to a live tray icon and a laid-out flyout.
fn bench() {
    let t = Instant::now();
    let ui = Flyout::new().expect("window");
    let tray = Tray::new().expect("tray");
    ui.show().ok();
    tray.show().ok();
    println!("ready in {} ms", t.elapsed().as_millis());
}

/// Layout preview with sample rows: `halo-battery.exe --demo`.
fn demo(with_sensors: bool) {
    let ui = Flyout::new().expect("window");
    let mut rows = vec![
        row_for("HM-22", "headset", "蓝牙 · 已连接 · 剩约 2 小时 08 分", 70, false, false),
        row_for("8K 无线鼠标（Corsair）", "mouse", "2.4G · 已连接 · 剩余时间统计中", 45, false, false),
        approx_row("Logitech G535", "headset", "2.4G · 已连接", 50, "约 50%（良好）"),
        approx_row(
            "8BitDo Pro 2",
            "gamepad",
            "蓝牙 · 已连接",
            0,
            "仅当 Steam 或游戏占用手柄时显示电量",
        ),
        row_for("K380 键盘", "keyboard", "蓝牙 · 未应答，显示上次读数", 12, false, true),
    ];
    // `--demo-sensors` adds the two Legion rows so the separator between the
    // wireless section and the sensor section is visible in the preview
    if with_sensors {
        rows.push(sensor_row(sensors::Sensor { name: "CPU 温度", key: "cpu", reading: Some((72, 2400)) }));
        rows.push(sensor_row(sensors::Sensor { name: "GPU 温度", key: "gpu", reading: Some((58, 2300)) }));
        ui.set_battery_count(rows.len() as i32 - 2);
    }
    let row_count = rows.len();
    ui.set_devices(ModelRc::new(VecModel::from(rows)));
    ui.set_updated("17:20:31".into());
    ui.show().ok();
    place(&ui, row_count);
    decorate_later(ui.as_weak());
    if let Some(h) = window_handle(&ui, w!("HaloBattery")) {
        unsafe {
            let _ = SetForegroundWindow(h);
        }
    }
    let timer = Timer::default();
    timer.start(TimerMode::SingleShot, Duration::from_secs(60), || {
        slint::quit_event_loop().ok();
    });
    std::mem::forget(timer);
    slint::run_event_loop().ok();
}

fn row_for(name: &str, kind: &str, detail: &str, level: i32, charging: bool, stale: bool) -> DeviceRow {
    DeviceRow {
        key: "".into(),
        name: name.into(),
        kind: kind.into(),
        detail: detail.into(),
        level,
        charging,
        stale,
        approx: "".into(),
        remain: "".into(),
        temp: false,
    }
}

/// A row whose device only reports a coarse level (Logitech's older headsets).
fn approx_row(name: &str, kind: &str, detail: &str, level: i32, approx: &str) -> DeviceRow {
    DeviceRow {
        approx: approx.into(),
        ..row_for(name, kind, detail, level, false, false)
    }
}

/// Every HID collection on the machine, whatever the vendor: what a new
/// protocol needs before its first line of code.
fn scan() {
    let all = hid::enumerate_all();
    println!("共 {} 个 HID 集合（144 个报告描述符读不到时会显示 0）\n", all.len());
    println!("{:>4} {:>4}  {:<6} {:<6} {:<4} {:<5} {:<5} 产品名", "vid", "pid", "page", "usage", "mi", "in", "out");
    for c in &all {
        println!(
            "{:04x} {:04x}  {:04x}   {:04x}   {:<4} {:<5} {:<5} {}",
            c.vid, c.pid, c.usage_page, c.usage, c.interface, c.input_len, c.output_len, c.product
        );
    }
}

fn probe(verbose: bool) {
    unsafe {
        println!("DPI: system={}", GetDpiForSystem());
    }
    let mut providers = all_providers();

    for round in 1..=8 {
        println!("第 {round} 轮");
        let mut total = 0;
        for p in providers.iter_mut() {
            let t = Instant::now();
            let list = p.poll();
            total += list.len();
            println!(
                "  {:<10} {:>7.1} ms  {:>2} 台",
                p.name(),
                t.elapsed().as_secs_f64() * 1000.0,
                list.len()
            );
            if round == 1 {
                for d in &list {
                    println!(
                        "    {:<28} {:>3}%  {}  {}",
                        d.name,
                        d.level,
                        d.source.as_str(),
                        if d.stale {
                            "未应答（上次读数）"
                        } else if d.charging {
                            "充电中"
                        } else if d.online {
                            "已连接"
                        } else {
                            "离线"
                        }
                    );
                }
                if verbose {
                    for line in p.diagnostics() {
                        println!("    {line}");
                    }
                }
            }
        }
        println!("  合计 {total} 台");
    }
}

/// Fills the supported-devices window from the static catalog. Used once at
/// startup and by `--supported-preview`.
fn fill_supported(ui: &SupportedDevices) {
    let mut rows: Vec<SupportedRow> = Vec::new();
    let mut total = 0usize;
    for (brand, models) in catalog::BRANDS {
        rows.push(SupportedRow {
            header: true,
            brand: (*brand).into(),
            model: "".into(),
        });
        for m in *models {
            rows.push(SupportedRow {
                header: false,
                brand: (*brand).into(),
                model: (*m).into(),
            });
        }
        total += models.len();
    }
    ui.set_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_summary(
        format!(
            "共 {} 个厂商 · {} 个型号（含各厂商的接收器与 Dock）",
            catalog::BRANDS.len(),
            total
        )
        .into(),
    );
}

/// `--supported-preview`: the supported-devices window with sample values,
/// for screenshots without touching the tray.
fn supported_preview() {
    let ui = SupportedDevices::new().expect("window");
    fill_supported(&ui);
    ui.show().ok();
    let timer = Timer::default();
    timer.start(TimerMode::SingleShot, Duration::from_secs(30), || {
        slint::quit_event_loop().ok();
    });
    std::mem::forget(timer);
    slint::run_event_loop().ok();
}

/// 创建一个窗口，失败时先把名字写进启动日志再往上抛 —— GUI 子系统里没有
/// stderr，静默退出事后根本查不出来。
macro_rules! open_window {
    ($name:literal, $ctor:expr) => {
        match $ctor {
            Ok(w) => w,
            Err(e) => {
                startlog::note(format!("window '{}' failed: {e}", $name));
                return Err(e);
            }
        }
    };
}

/// 登录触发时 explorer 的 taskbar 可能还没建好，此时 Shell_NotifyIcon 会
/// 静默失败、托盘图标永远不出现。等它一下（最多 30 秒）。
fn wait_for_shell_tray() {
    let started = Instant::now();
    loop {
        if let Ok(h) = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) } {
            if !h.is_invalid() {
                break;
            }
        }
        if started.elapsed() >= Duration::from_secs(30) {
            startlog::note("shell tray window still missing after 30 s, continuing anyway");
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let waited = started.elapsed().as_millis();
    if waited > 500 {
        startlog::note(format!("waited {waited} ms for the shell tray"));
    }
}

fn run(preview: bool) -> Result<(), slint::PlatformError> {
    // one tray icon, one poller
    unsafe {
        let _ = CreateMutexW(None, true, w!("HaloBatteryRustSingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            startlog::note("single-instance: another copy already holds the mutex, exiting");
            return Ok(());
        }
    }

    let flyout = open_window!("Flyout", Flyout::new());
    let about = open_window!("About", About::new());
    let settings_ui = open_window!("SettingsPage", SettingsPage::new());
    let supported = open_window!("SupportedDevices", SupportedDevices::new());
    let warn_ui = open_window!("TempWarn", TempWarn::new());
    wait_for_shell_tray();
    let tray = open_window!("Tray", Tray::new());
    startlog::note("windows created");
    about.set_version(VERSION.into());

    // ---- 支持的设备窗口：静态目录，启动时填一次
    fill_supported(&supported);

    // ---- state shared with the poller
    let devices_now: Arc<Mutex<Vec<Device>>> = Arc::new(Mutex::new(Vec::new()));
    let wake = Arc::new(AtomicBool::new(false));
    let hidden = Rc::new(RefCell::new(false));
    // renames + battery history, shared with the rename callback
    let store: Arc<Mutex<store::Store>> = Arc::new(Mutex::new(store::Store::load()));
    // poll interval + low-battery alert, shared with the settings window
    let cfg: Arc<Mutex<settings::Store>> = Arc::new(Mutex::new(settings::Store::load()));

    // ---- poller
    {
        let devices_now = devices_now.clone();
        let wake = wake.clone();
        let weak = flyout.as_weak();
        let tray_weak = tray.as_weak();
        let warn_weak = warn_ui.as_weak();
        let store = store.clone();
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            // Legion CPU/GPU sensors live here for good: the COM apartment and
            // IWbemServices are thread-bound, and this thread is dedicated -
            // a thread_local keeps the non-Send COM pointers off the closure.
            thread_local! {
                static SENSORS: RefCell<Option<sensors::Sensors>> = RefCell::new(None);
            }
            let mut providers = all_providers();
            let mut last: Vec<Device> = Vec::new();
            let mut last_count = 0usize;
            let mut last_icon: Option<(u8, bool)> = None;
            let mut last_sens: sensors::Snap = None;
            // device keys that already fired a low-battery toast; cleared by
            // charging or by climbing back above threshold + hysteresis
            let mut alerted: HashMap<String, bool> = HashMap::new();
            // one over-temperature episode per sensor slot; the thresholds are
            // re-read from settings every poll, so the settings window takes
            // effect on the next tick
            let mut hot_cpu = thermal::Alert::new(85);
            let mut hot_gpu = thermal::Alert::new(85);
            loop {
                let (interval, low_alert, low_at, temp_alert, cpu_at, gpu_at) = {
                    let s = lock(&cfg).settings;
                    (
                        s.interval_secs,
                        s.low_alert,
                        s.low_at,
                        s.temp_alert,
                        s.cpu_temp_at,
                        s.gpu_temp_at,
                    )
                };
                let mut list: Vec<Device> = Vec::new();
                for p in providers.iter_mut() {
                    list.extend(p.poll());
                }
                // Legion sensors: None means unavailable (unelevated or not a
                // Legion) and no rows appear; reading happens off the UI thread.
                let sens_pair: sensors::Pair = SENSORS.with(|s| {
                    let mut slot = s.borrow_mut();
                    let sensors = slot.get_or_insert_with(sensors::Sensors::new);
                    sensors.poll()
                });
                let sens = sensors::snap(&sens_pair);

                // ---- over-temperature alerts ----------------------------------
                // Both channels ride the same reading, so the toast and the
                // floating card can never disagree about being hot.
                if !temp_alert {
                    hot_cpu.reset();
                    hot_gpu.reset();
                } else {
                    let (cpu_t, gpu_t, cpu_fan, gpu_fan) = match sens_pair {
                        Some((c, g)) => (
                            c.reading.map(|(t, _)| t as i32),
                            g.reading.map(|(t, _)| t as i32),
                            c.reading.map_or(0, |(_, f)| f),
                            g.reading.map_or(0, |(_, f)| f),
                        ),
                        None => (None, None, 0, 0),
                    };
                    hot_cpu.set_threshold(cpu_at);
                    hot_gpu.set_threshold(gpu_at);
                    let now = Instant::now();
                    // one card per poll, however many sensors went over
                    let mut warns: Vec<Warning> = Vec::new();
                    let fire = hot_cpu.update(cpu_t, now);
                    if let Some(t) = cpu_t {
                        dispatch_temp("CPU", fire, t, cpu_at, cpu_fan, &mut warns);
                    }
                    let fire = hot_gpu.update(gpu_t, now);
                    if let Some(t) = gpu_t {
                        dispatch_temp("GPU", fire, t, gpu_at, gpu_fan, &mut warns);
                    }
                    if !warns.is_empty() {
                        show_warn(&warns, &warn_weak);
                    }
                }
                // online first, charging next, then by name
                list.sort_by(|a, b| {
                    b.online
                        .cmp(&a.online)
                        .then(b.charging.cmp(&a.charging))
                        .then(a.name.cmp(&b.name))
                });

                // history records level changes only; a flush writes nothing
                // when nothing moved
                for d in &list {
                    lock(&store).record_level(&d.key, d.level);
                }
                lock(&store).flush_history();

                // low-battery toasts: only real-time readings, only while in
                // use; hysteresis keeps a hovering device from spamming.
                if low_alert {
                    for d in &list {
                        let hot = d.online && !d.charging && !d.stale && d.level > 0 && d.level <= low_at;
                        let clear = d.charging || d.level > low_at + 5;
                        if hot && !alerted.get(&d.key).copied().unwrap_or(false) {
                            let name = lock(&store).name_for(&d.key, &d.name).to_owned();
                            let level = d.level;
                            let _ = std::thread::Builder::new().spawn(move || {
                                toast::low_battery(&name, level);
                            });
                            alerted.insert(d.key.clone(), true);
                        } else if clear {
                            alerted.remove(&d.key);
                        }
                    }
                } else {
                    alerted.clear();
                }

                let changed = !devices::same(&list, &last) || sens != last_sens;
                if changed {
                    last = list.clone();
                    last_sens = sens;
                    *lock(&devices_now) = list.clone();
                    // Plain data only: ModelRc is not Send, so the ViewModel
                    // rows are assembled inside the event-loop closure.
                    let (rows_src, tip): (Vec<(Device, String, String)>, String) = {
                        let store = lock(&store);
                        let rows = list
                            .iter()
                            .map(|d| {
                                (
                                    d.clone(),
                                    store.name_for(&d.key, &d.name).to_owned(),
                                    store::remain_text(store.remaining_secs(&d.key)),
                                )
                            })
                            .collect();
                        (rows, tray_tip(&list, &store, &sens_pair))
                    };
                    let battery_count = rows_src.len() as i32;
                    // temperature rows ride along as ViewModel-ready data
                    let sensor_rows: Vec<DeviceRow> = match &sens_pair {
                        Some((cpu, gpu)) => vec![sensor_row(*cpu), sensor_row(*gpu)],
                        None => Vec::new(),
                    };
                    let count = rows_src.len() + sensor_rows.len();
                    let stamp = clock();
                    // A row count change means a height change, and a taller
                    // flyout can reach past the screen edge where it was placed.
                    let grew = count != last_count;
                    last_count = count;

                    // The tray glyph follows the most critical online device:
                    // the lowest level among the ones that are not charging;
                    // when everything online is charging, the lowest of those.
                    let icon = {
                        let online: Vec<&Device> = list.iter().filter(|d| d.online).collect();
                        let active: Option<u8> = {
                            let plain: Vec<u8> =
                                online.iter().filter(|d| !d.charging).map(|d| d.level).collect();
                            if plain.is_empty() {
                                online.iter().map(|d| d.level).min()
                            } else {
                                plain.iter().copied().min()
                            }
                        };
                        active.map(|l| (l, online.iter().all(|d| d.charging) && !online.is_empty()))
                    };
                    if icon != last_icon {
                        last_icon = icon;
                        let tray_weak = tray_weak.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(tray) = tray_weak.upgrade() {
                                tray.set_tray_icon(trayicon::draw(icon.map(|(l, _)| l), icon.map_or(false, |(_, c)| c)));
                            }
                        });
                    }

                    let weak = weak.clone();
                    let tray_weak = tray_weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            let mut rows: Vec<DeviceRow> = rows_src
                                .iter()
                                .map(|(d, name, remain)| row_vm(d, name, remain))
                                .collect();
                            rows.extend(sensor_rows);
                            let model = ModelRc::new(VecModel::from(rows));
                            ui.set_devices(model);
                            ui.set_battery_count(battery_count);
                            ui.set_updated(stamp.into());
                            ui.set_busy(false);
                            fit(&ui, count);
                            if grew && ui.window().is_visible() {
                                place(&ui, count);
                            }
                        }
                        if let Some(tray) = tray_weak.upgrade() {
                            tray.set_tip(tip.into());
                        }
                    });
                }

                let interval = Duration::from_secs(interval).max(POLL_MIN);
                let deadline = Instant::now() + interval;
                while Instant::now() < deadline {
                    if wake.swap(false, Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        });
    }

    // ---- tray
    {
        let weak = flyout.as_weak();
        let wake = wake.clone();
        tray.on_toggle(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.window().is_visible() {
                ui.hide().ok();
            } else {
                let rows = ui.get_devices().row_count();
                place(&ui, rows);
                ui.show().ok();
                if let Some(h) = window_handle(&ui, w!("HaloBattery")) {
                    unsafe {
                        let _ = SetForegroundWindow(h);
                    }
                }
                wake.store(true, Ordering::SeqCst);
            }
        });
    }
    {
        let weak = flyout.as_weak();
        let wake = wake.clone();
        tray.on_refresh(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_busy(true);
            }
            wake.store(true, Ordering::SeqCst);
        });
    }
    {
        let weak = about.as_weak();
        tray.on_open_about(move || {
            if let Some(ui) = weak.upgrade() {
                ui.show().ok();
                if let Some(h) = window_handle(&ui, w!("关于 HaloBattery")) {
                    set_opaque(h);
                    unsafe {
                        let _ = SetForegroundWindow(h);
                    }
                }
            }
        });
    }
    tray.on_quit(|| {
        slint::quit_event_loop().ok();
    });

    // ---- 设置窗口：托盘菜单打开；改动即写盘并唤醒轮询线程
    {
        let cfg = cfg.clone();
        let weak = settings_ui.as_weak();
        tray.on_open_settings(move || {
            if let Some(ui) = weak.upgrade() {
                let s = lock(&cfg).settings;
                ui.set_interval(s.interval_secs as i32);
                ui.set_low_alert(s.low_alert);
                ui.set_low_at(s.low_at as i32);
                ui.set_temp_alert(s.temp_alert);
                ui.set_cpu_temp_at(s.cpu_temp_at as i32);
                ui.set_gpu_temp_at(s.gpu_temp_at as i32);
                ui.show().ok();
                if let Some(h) = window_handle(&ui, w!("HaloBattery 设置")) {
                    set_opaque(h);
                    unsafe {
                        let _ = SetForegroundWindow(h);
                    }
                }
            }
        });
    }
    {
        let cfg = cfg.clone();
        let weak = settings_ui.as_weak();
        let wake = wake.clone();
        settings_ui.on_set_interval(move |secs| {
            let secs = settings::interval_from_ui(secs);
            let mut c = lock(&cfg);
            let mut s = c.settings;
            s.interval_secs = secs;
            c.set(s);
            drop(c);
            // interval is a one-way `in` property: write the new value back,
            // otherwise the segmented buttons never move.
            if let Some(ui) = weak.upgrade() {
                ui.set_interval(secs as i32);
            }
            wake.store(true, Ordering::SeqCst);
        });
    }
    {
        let cfg = cfg.clone();
        let weak = settings_ui.as_weak();
        settings_ui.on_set_low_alert(move |on| {
            let mut c = lock(&cfg);
            let mut s = c.settings;
            s.low_alert = on;
            c.set(s);
            drop(c);
            if let Some(ui) = weak.upgrade() {
                ui.set_low_alert(on);
            }
        });
    }
    {
        let cfg = cfg.clone();
        let weak = settings_ui.as_weak();
        settings_ui.on_set_low_at(move |at| {
            let at = at.clamp(5, 90) as u8;
            let mut c = lock(&cfg);
            let mut s = c.settings;
            s.low_at = at;
            c.set(s);
            drop(c);
            if let Some(ui) = weak.upgrade() {
                ui.set_low_at(at as i32);
            }
        });
    }
    {
        let cfg = cfg.clone();
        let weak = settings_ui.as_weak();
        settings_ui.on_set_temp_alert(move |on| {
            let mut c = lock(&cfg);
            let mut s = c.settings;
            s.temp_alert = on;
            c.set(s);
            drop(c);
            if let Some(ui) = weak.upgrade() {
                ui.set_temp_alert(on);
            }
        });
    }
    {
        let cfg = cfg.clone();
        let weak = settings_ui.as_weak();
        settings_ui.on_set_cpu_temp_at(move |at| {
            let at = at.clamp(0, 255) as u8;
            let mut c = lock(&cfg);
            let mut s = c.settings;
            s.cpu_temp_at = at;
            c.set(s);
            drop(c);
            // sanitize() may have rejected the value; show what was stored so
            // the selected button always matches the file.
            let shown = lock(&cfg).settings.cpu_temp_at;
            if let Some(ui) = weak.upgrade() {
                ui.set_cpu_temp_at(shown as i32);
            }
        });
    }
    {
        let cfg = cfg.clone();
        let weak = settings_ui.as_weak();
        settings_ui.on_set_gpu_temp_at(move |at| {
            let at = at.clamp(0, 255) as u8;
            let mut c = lock(&cfg);
            let mut s = c.settings;
            s.gpu_temp_at = at;
            c.set(s);
            drop(c);
            let shown = lock(&cfg).settings.gpu_temp_at;
            if let Some(ui) = weak.upgrade() {
                ui.set_gpu_temp_at(shown as i32);
            }
        });
    }
    {
        let weak = warn_ui.as_weak();
        warn_ui.on_dismiss(move || {
            if let Some(ui) = weak.upgrade() {
                ui.hide().ok();
            }
        });
    }
    {
        let weak = settings_ui.as_weak();
        settings_ui.on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                ui.hide().ok();
            }
        });
    }

    // ---- 支持的设备：托盘菜单打开
    {
        let weak = supported.as_weak();
        tray.on_open_supported(move || {
            if let Some(ui) = weak.upgrade() {
                ui.show().ok();
                if let Some(h) = window_handle(&ui, w!("HaloBattery 支持的设备")) {
                    set_opaque(h);
                    unsafe {
                        let _ = SetForegroundWindow(h);
                    }
                }
            }
        });
    }
    {
        let weak = supported.as_weak();
        supported.on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                ui.hide().ok();
            }
        });
    }

    // ---- 开机自启（HKCU Run，per-user，无需提权）
    tray.set_autostart_title(
        if autostart::enabled() {
            "开机自启：开"
        } else {
            "开机自启：关"
        }
        .into(),
    );
    {
        let tray_weak = tray.as_weak();
        tray.on_toggle_autostart(move || {
            let on = !autostart::enabled();
            let title = if autostart::set(on) {
                if on {
                    "开机自启：开"
                } else {
                    "开机自启：关"
                }
            } else {
                "开机自启：设置失败"
            };
            if let Some(tray) = tray_weak.upgrade() {
                tray.set_autostart_title(title.into());
            }
        });
    }

    // ---- flyout callbacks
    {
        let wake = wake.clone();
        let weak = flyout.as_weak();
        flyout.on_refresh(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_busy(true);
            }
            wake.store(true, Ordering::SeqCst);
        });
    }
    {
        let weak = about.as_weak();
        flyout.on_open_about(move || {
            if let Some(ui) = weak.upgrade() {
                ui.show().ok();
            }
        });
    }
    {
        let weak = flyout.as_weak();
        flyout.on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                ui.hide().ok();
            }
        });
    }
    {
        // Persist the rename and update the visible row right away; the next
        // poll rebuilds it from the store anyway.
        let store = store.clone();
        let devices_now = devices_now.clone();
        let weak = flyout.as_weak();
        flyout.on_rename(move |index, name| {
            let key = lock(&devices_now)
                .get(index as usize)
                .map(|d| d.key.clone());
            let Some(key) = key else { return };
            lock(&store).set_rename(&key, &name);
            if let Some(ui) = weak.upgrade() {
                let model = ui.get_devices();
                if let Some(vm) = model.as_any().downcast_ref::<VecModel<DeviceRow>>() {
                    if let Some(mut row) = vm.row_data(index as usize) {
                        let shown = lock(&store).name_for(&key, &name).to_string();
                        row.name = shown.into();
                        vm.set_row_data(index as usize, row);
                    }
                }
            }
        });
    }
    {
        let weak = about.as_weak();
        about.on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                ui.hide().ok();
            }
        });
    }

    // ---- hide when focus goes elsewhere (a flyout, not a window)
    //
    // Clicking a tray icon does not always hand us the foreground: Windows may
    // keep it on the taskbar, so the check needs a grace period after showing
    // and two consecutive misses, or a flyout opened that way would vanish.
    let grace = Rc::new(RefCell::new(Instant::now()));
    let misses = Rc::new(RefCell::new(0u8));
    if !preview {
        let weak = flyout.as_weak();
        let grace = grace.clone();
        let misses = misses.clone();
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.window().is_visible() {
                *grace.borrow_mut() = Instant::now();
                *misses.borrow_mut() = 0;
                return;
            }
            if grace.borrow().elapsed() < Duration::from_millis(1200) {
                return;
            }
            if let Some(h) = window_handle(&ui, w!("HaloBattery")) {
                if unsafe { GetForegroundWindow() } != h {
                    let mut n = misses.borrow_mut();
                    *n += 1;
                    if *n >= 2 {
                        ui.hide().ok();
                    }
                } else {
                    *misses.borrow_mut() = 0;
                }
            }
        });
        std::mem::forget(timer);
    }

    let _ = hidden;
    // 托盘图标是 shell 的资产：taskbar 没建好时 Shell_NotifyIcon 会失败，
    // 而"刚登录的几秒"正好是这种状态 —— 以前这一下 `?` 直接把进程送走，
    // 计划任务却记一个成功的 0。这里重试，失败也留痕。
    let mut shown = false;
    for attempt in 0..30u32 {
        match tray.show() {
            Ok(()) => {
                if attempt > 0 {
                    startlog::note(format!("tray icon shown after {attempt} retries"));
                }
                shown = true;
                break;
            }
            Err(e) => {
                if attempt == 0 {
                    startlog::note(format!("tray show failed: {e} - retrying"));
                }
                std::thread::sleep(Duration::from_millis(1000));
            }
        }
    }
    if !shown {
        startlog::note("tray icon could not be shown at all; running without it");
    }
    // The HWND only exists once the window has been shown: show it off screen
    // for one frame so the tool-window style and rounded corners can be applied.
    flyout.window().set_position(slint::PhysicalPosition::new(-20000, -20000));
    flyout.show()?;
    fit(&flyout, 0);
    decorate_later(flyout.as_weak());
    if preview {
        // `--preview` opens the real flyout with live data instead of hiding it,
        // so the poller -> model -> layout path can be looked at.
        wake.store(true, Ordering::SeqCst);
        let rows = flyout.get_devices().row_count();
        place(&flyout, rows);
        flyout.show()?;
        if let Some(h) = window_handle(&flyout, w!("HaloBattery")) {
            unsafe {
                let _ = SetForegroundWindow(h);
            }
        }
    } else {
        flyout.hide().ok();
    }
    // The warning card is created and styled off screen now, while nothing is
    // hot: the first real alert must not be the moment we discover it takes
    // focus.
    warn_ui.window().set_position(slint::PhysicalPosition::new(-20000, -20000));
    warn_ui.show()?;
    decorate_warn_later(warn_ui.as_weak());
    slint::run_event_loop()
}

/// A Legion sensor card: big number is °C on the temperature ramp, detail
/// line carries the fan. Not renamable, not in the tray tooltip, no battery
/// history - sensors and batteries just share the flyout's visual language.
fn sensor_row(s: sensors::Sensor) -> DeviceRow {
    let (level, stale, detail) = match s.reading {
        Some((t, f)) => {
            let detail = if f > 0 { format!("风扇 {} RPM", f) } else { "风扇 --".to_string() };
            (t as i32, false, detail)
        }
        None => (0, true, "传感器读数无效".to_string()),
    };
    DeviceRow {
        key: s.key.into(),
        name: s.name.into(),
        kind: "other".into(),
        detail: detail.into(),
        level,
        charging: false,
        stale,
        approx: String::new().into(),
        remain: String::new().into(),
        temp: true,
    }
}

fn row_vm(d: &Device, name: &str, remain: &str) -> DeviceRow {
    let bus = match d.source {
        Source::Bluetooth => "蓝牙",
        Source::Hid => "2.4G",
    };
    let mut detail = if d.stale {
        format!("{bus} · 未应答，显示上次读数")
    } else if d.charging {
        format!("{bus} · 充电中")
    } else if d.online {
        format!("{bus} · 已连接")
    } else {
        bus.to_string()
    };
    // Drain estimate only while in actual use; a stale or charging row has
    // no trustworthy slope. Before the first real drop lands in history the
    // slot says so explicitly instead of vanishing silently.
    if !d.stale && !d.charging && d.online {
        if !remain.is_empty() {
            detail.push_str(" · ");
            detail.push_str(remain);
        } else {
            detail.push_str(" · 剩余时间统计中");
        }
    }
    DeviceRow {
        key: d.key.clone().into(),
        name: name.to_owned().into(),
        kind: d.kind.as_str().into(),
        detail: detail.into(),
        level: d.level as i32,
        charging: d.charging,
        stale: d.stale,
        approx: d.approx.clone().into(),
        remain: remain.to_owned().into(),
        temp: false,
    }
}

fn clock() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

// ---------------------------------------------------------------------------
// Over-temperature alerts
// ---------------------------------------------------------------------------

thread_local! {
    /// Kept alive so the 5s hide timer is not dropped - dropping a Slint
    /// Timer cancels it. Replacing the slot restarts the countdown for the
    /// next firing, so a fresh warning always gets its full 5 seconds.
    static WARN_HIDE: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

/// One sensor currently over its threshold, as gathered from a single poll.
struct Warning {
    label: &'static str,
    temp: i32,
    threshold: u8,
    fan: u32,
}

/// Fire whichever channel `thermal::Alert` says is due for one sensor.
///
/// `toast` goes to a short-lived thread: the first call does RoInitialize and
/// a COM lookup, and the poller's cadence should not wobble because a banner
/// had to be rendered. `warn` is only collected - CPU and GPU both going over
/// on the same poll must share one card, otherwise the second one overwrites
/// the first and the user never learns about the CPU at all.
fn dispatch_temp(
    label: &'static str,
    fire: thermal::Fire,
    temp: i32,
    threshold: u8,
    fan: u32,
    warns: &mut Vec<Warning>,
) {
    if fire.toast {
        let _ = std::thread::Builder::new().name("temp-toast".into()).spawn(move || {
            toast::temp_high(label, temp, threshold);
        });
    }
    if fire.warn {
        warns.push(Warning { label, temp, threshold, fan });
    }
}

/// Show one card for everything that went over this poll.
fn show_warn(warns: &[Warning], warn_weak: &slint::Weak<TempWarn>) {
    if warns.is_empty() {
        return;
    }
    let (head, body, note) = warn_text(warns);
    let weak = warn_weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_head(head.into());
            ui.set_body(body.into());
            ui.set_note(note.into());
            place_warn(&ui);
            ui.show().ok();
            arm_warn_hide(ui.as_weak());
        }
    });
}

/// Card wording. Split out from `show_warn` so the "both sensors at once"
/// case is testable without a window.
fn warn_text(warns: &[Warning]) -> (String, String, String) {
    let first = &warns[0];
    let head = if warns.len() == 1 {
        format!("{} 温度过高", first.label)
    } else {
        let labels: Vec<&str> = warns.iter().map(|w| w.label).collect();
        format!("{} 温度过高", labels.join(" / "))
    };
    let body = if warns.len() == 1 {
        format!("当前 {}°C · 阈值 {}°C", first.temp, first.threshold)
    } else {
        warns
            .iter()
            .map(|w| format!("{} {}°C / 档 {}°C", w.label, w.temp, w.threshold))
            .collect::<Vec<_>>()
            .join("   ")
    };
    let fans: Vec<String> = warns
        .iter()
        .filter(|w| w.fan > 0)
        .map(|w| format!("{} {} RPM", w.label, w.fan))
        .collect();
    let note = if fans.is_empty() {
        "每 10 秒提醒一次，点此关闭".to_string()
    } else {
        format!("{} · 每 10 秒提醒，点此关闭", fans.join("，"))
    };
    (head, body, note)
}

/// Bottom-right of the work area. SPI_GETWORKAREA already excludes the
/// taskbar - a card tucked underneath it would be invisible exactly when it
/// matters.
fn place_warn(ui: &TempWarn) {
    let w = ui.window();
    w.set_size(slint::LogicalSize::new(340.0, 96.0));
    let scale = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let mut area = RECT::default();
    let got = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut area as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let (right, bottom) = if got.is_ok() {
        (area.right, area.bottom)
    } else {
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
    };
    let pw = (340.0 * scale).round() as i32;
    let ph = (96.0 * scale).round() as i32;
    w.set_position(slint::PhysicalPosition::new(
        (right - pw - 16).max(8),
        (bottom - ph - 16).max(8),
    ));
}

fn arm_warn_hide(weak: slint::Weak<TempWarn>) {
    WARN_HIDE.with(|slot| {
        let timer = Timer::default();
        timer.start(TimerMode::SingleShot, WARN_VISIBLE, move || {
            if let Some(ui) = weak.upgrade() {
                ui.hide().ok();
            }
        });
        *slot.borrow_mut() = Some(timer);
    });
}

/// The warning card must never take focus - it fires every 10 seconds and
/// stealing activation would yank the user out of a fullscreen game, which is
/// exactly the situation it is meant to warn about. WS_EX_NOACTIVATE makes
/// ShowWindow leave activation alone; TOOLWINDOW keeps it out of Alt-Tab.
fn decorate_warn(hwnd: HWND) {
    set_opaque(hwnd);
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (style | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize,
        );
        const DWMWCP_ROUND: u32 = 2;
        let pref: u32 = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        // A new ex-style only takes effect after a frame change; re-asserting
        // topmost in the same call covers both.
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// The card needs its HWND styled *before* the first alert, otherwise the
/// first firing would activate. Show it off screen once, style it, hide it.
fn decorate_warn_later(weak: slint::Weak<TempWarn>) {
    let attempts = Rc::new(RefCell::new(0u32));
    let timer = Rc::new(Timer::default());
    let handle = timer.clone();
    let counter = attempts.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(60), move || {
        let Some(ui) = weak.upgrade() else {
            handle.stop();
            return;
        };
        if let Some(hwnd) = window_handle(&ui, w!("HaloBattery 温度警告")) {
            decorate_warn(hwnd);
            ui.hide().ok();
            handle.stop();
            return;
        }
        let mut n = counter.borrow_mut();
        *n += 1;
        if *n > 25 {
            handle.stop();
        }
    });
    std::mem::forget(timer);
}

/// Tray hover tooltip, one line per device: "名称 电量%" / "充电中" / "未应答".
/// NOTIFYICONDATA's szTip holds 128 wchars, so lines are added while the
/// budget lasts and truncated with an ellipsis line.
/// Tray tooltip: the app name, one line per wireless device, then the two
/// Legion sensor lines (temperature + fan RPM).
///
/// `szTip` is capped at 128 wchar including the terminator, and on a gaming
/// laptop the sensor lines are the reason to hover at all, so their width is
/// reserved *first* - a long device list gets truncated, the sensors never do.
fn tray_tip(list: &[Device], store: &store::Store, sens: &sensors::Pair) -> String {
    const CAP: isize = 120; // 128 wchar minus terminator, with a little slack
    let mut tail = String::new();
    if let Some((cpu, gpu)) = sens {
        for s in [cpu, gpu] {
            tail.push_str("\r\n");
            tail.push_str(&sensor_tip_line(s));
        }
    }
    let mut out = String::from("HaloBattery");
    let mut budget = CAP - out.chars().count() as isize - tail.chars().count() as isize;
    for d in list {
        let name = store.name_for(&d.key, &d.name);
        let state = if d.stale {
            "未应答".to_string()
        } else if d.charging {
            "充电中".to_string()
        } else if d.approx.is_empty() {
            format!("{}%", d.level)
        } else {
            d.approx.clone()
        };
        let line = format!("\r\n{name} {state}");
        let cost = line.chars().count() as isize;
        if cost > budget {
            out.push_str("\r\n…");
            break;
        }
        budget -= cost;
        out.push_str(&line);
    }
    out.push_str(&tail);
    out
}

/// One sensor tooltip line: `CPU 63°C 风扇 1700 RPM`. RPM 0 is a real reading
/// (a stopped fan), so it prints as 0 instead of being hidden.
fn sensor_tip_line(s: &sensors::Sensor) -> String {
    match s.reading {
        Some((t, f)) => format!("{} {}°C 风扇 {} RPM", s.name, t, f),
        None => format!("{} 读数无效", s.name),
    }
}

/// The native window only exists a moment after ; retry briefly instead
/// of racing the event loop.
fn decorate_later(weak: slint::Weak<Flyout>) {
    let attempts = Rc::new(RefCell::new(0u32));
    let timer = Rc::new(Timer::default());
    let handle = timer.clone();
    let counter = attempts.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(60), move || {
        let Some(ui) = weak.upgrade() else {
            handle.stop();
            return;
        };
        if let Some(hwnd) = window_handle(&ui, w!("HaloBattery")) {
            decorate(Some(hwnd));
            handle.stop();
            return;
        }
        let mut n = counter.borrow_mut();
        *n += 1;
        if *n > 25 {
            handle.stop();
        }
    });
    std::mem::forget(timer);
}

/// Slint's winit backend creates every window with per-pixel alpha
/// (DwmEnableBlurBehindWindow with an empty region). Combined with the software
/// renderer's damage-based partial repaints, areas left unpainted after a
/// resize can keep alpha 0 - the flyout then shows the desktop through its own
/// background. Nothing here needs per-pixel alpha (corners are clipped by the
/// DWM round preference), so switch the blur-behind transparency back off.
fn set_opaque(hwnd: HWND) {
    unsafe {
        let bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE,
            fEnable: false.into(),
            hRgnBlur: HRGN::default(),
            fTransitionOnMaximized: false.into(),
        };
        let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
    }
}

/// The flyout is a frameless, always-on-top window that must stay out of
/// Alt-Tab and the taskbar, with the rounded corners the rest of Windows 11 has.
fn decorate(hwnd: Option<HWND>) {
    let Some(hwnd) = hwnd else { return };
    set_opaque(hwnd);
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (style | WS_EX_TOOLWINDOW.0) as isize);
        const DWMWCP_ROUND: u32 = 2;
        let pref: u32 = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn window_handle(ui: &impl slint::ComponentHandle, title: PCWSTR) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let slint_handle = ui.window().window_handle();
    if let Ok(handle) = slint_handle.window_handle() {
        if let RawWindowHandle::Win32(h) = handle.as_raw() {
            return Some(HWND(h.hwnd.get() as *mut _));
        }
    }
    // The winit backend does not always hand its handle to Slint, so fall back
    // to the window title. Each top-level window needs its own title here, or
    // the about dialog would end up with the flyout's handle.
    unsafe { FindWindowW(PCWSTR::null(), title) }.ok()
}

/// Slint lays the flyout out in logical pixels; make sure the native window is
/// that wide once the monitor's scale factor is known.
fn fit(ui: &impl slint::ComponentHandle, rows: usize) {
    // 56px header + 64px per row + 44px footer, matching the layout in app.slint
    let height = 100.0 + rows.max(1) as f32 * 64.0;
    ui.window()
        .set_size(slint::LogicalSize::new(400.0, height));
}

/// Centered on the screen: the flyout doubles as a quick status check, so it
/// opens where the eye is.
///
/// The size is computed rather than read back: `window().size()` still holds the
/// previous frame's value for a moment after `set_size`, and a stale height
/// passes the clamp below and lands the window half off screen - where DWM
/// never draws it, so the flyout looked cut off.
fn place(ui: &impl slint::ComponentHandle, rows: usize) {
    let window = ui.window();
    let logical = (400.0, 100.0 + rows.max(1) as f32 * 64.0);
    window.set_size(slint::LogicalSize::new(logical.0, logical.1));

    // window().scale_factor() still reports 1.0 for a moment after the window is
    // created, even though the layout is already using the monitor's scale; the
    // system DPI is right immediately.
    let scale = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let w = (logical.0 * scale).round() as i32;
    let h = (logical.1 * scale).round() as i32;

    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let x = ((sw - w) / 2).clamp(8, (sw - w - 8).max(8));
    let y = ((sh - h) / 2).clamp(8, (sh - h - 8).max(8));
    window.set_position(slint::PhysicalPosition::new(x, y));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(key: &str, name: &str, level: u8) -> Device {
        Device {
            key: key.into(),
            name: name.into(),
            level,
            charging: false,
            online: true,
            kind: devices::Kind::Mouse,
            source: Source::Hid,
            stale: false,
            approx: String::new(),
        }
    }

    #[test]
    fn tray_tip_lines_and_budget() {
        let store = store::Store::default();
        let list = vec![dev("a", "ATK 无线鼠标", 60), dev("b", "HM-22", 100)];
        let tip = tray_tip(&list, &store, &None);
        assert_eq!(tip, "HaloBattery\r\nATK 无线鼠标 60%\r\nHM-22 100%");

        // a very long device list must stay inside the 128-wchar szTip budget
        let list: Vec<Device> = (0..40)
            .map(|i| dev(&format!("k{i}"), &format!("很长的设备名称第 {i} 号"), 50))
            .collect();
        let tip = tray_tip(&list, &store, &None);
        assert!(tip.chars().count() <= 128, "len {}", tip.chars().count());
        assert!(tip.ends_with("…"), "truncation marker missing");

        // empty list keeps the plain app name
        assert_eq!(tray_tip(&[], &store, &None), "HaloBattery");

        // stale and charging wording
        let mut d = dev("c", "K380", 12);
        d.stale = true;
        assert!(tray_tip(&[d], &store, &None).contains("K380 未应答"));
        let mut d = dev("d", "HM-22", 100);
        d.charging = true;
        assert!(tray_tip(&[d], &store, &None).contains("HM-22 充电中"));
    }

    #[test]
    fn tray_tip_appends_sensor_lines() {
        let store = store::Store::default();
        let sens: sensors::Pair = Some((
            sensors::Sensor { name: "CPU", key: "lenovo-cpu", reading: Some((63, 1700)) },
            sensors::Sensor { name: "GPU", key: "lenovo-gpu", reading: Some((43, 0)) },
        ));
        let list = vec![dev("a", "ATK 无线鼠标", 60)];
        let tip = tray_tip(&list, &store, &sens);
        assert_eq!(
            tip,
            "HaloBattery\r\nATK 无线鼠标 60%\r\nCPU 63°C 风扇 1700 RPM\r\nGPU 43°C 风扇 0 RPM"
        );

        // a broken reading still names the sensor instead of silently
        // dropping the line - "no data" is information too
        let sens: sensors::Pair =
            Some((sensors::Sensor { name: "CPU", key: "k", reading: None }, sensors::Sensor {
                name: "GPU",
                key: "k",
                reading: None,
            }));
        assert!(tray_tip(&[], &store, &sens).contains("CPU 读数无效"));

        // sensors must survive a device list that would otherwise eat the
        // whole 128-wchar budget
        let many: Vec<Device> = (0..40)
            .map(|i| dev(&format!("k{i}"), &format!("很长的设备名称第 {i} 号"), 50))
            .collect();
        let tip = tray_tip(&many, &store, &Some((
            sensors::Sensor { name: "CPU", key: "k", reading: Some((63, 1700)) },
            sensors::Sensor { name: "GPU", key: "k", reading: Some((43, 2300)) },
        )));
        assert!(tip.chars().count() <= 128, "len {}", tip.chars().count());
        assert!(tip.contains("…"), "device list was not truncated");
        assert!(tip.ends_with("GPU 43°C 风扇 2300 RPM"), "{tip}");
    }

    #[test]
    fn tray_tip_uses_rename() {
        let mut store = store::Store::default();
        store.renames.insert("a".into(), "我的鼠标".into());
        let list = vec![dev("a", "ATK 无线鼠标", 60)];
        assert!(tray_tip(&list, &store, &None).contains("我的鼠标 60%"));
    }

    #[test]
    fn warn_card_single_sensor() {
        let (head, body, note) = warn_text(&[Warning {
            label: "CPU",
            temp: 93,
            threshold: 90,
            fan: 3100,
        }]);
        assert_eq!(head, "CPU 温度过高");
        assert_eq!(body, "当前 93°C · 阈值 90°C");
        assert!(note.starts_with("CPU 3100 RPM"), "{note}");
        assert!(note.contains("点此关闭"));
    }

    #[test]
    fn warn_card_fans_unknown() {
        let (_, _, note) = warn_text(&[Warning { label: "GPU", temp: 86, threshold: 85, fan: 0 }]);
        assert_eq!(note, "每 10 秒提醒一次，点此关闭");
    }

    #[test]
    fn warn_card_merges_cpu_and_gpu() {
        // both going over on the same poll share one card instead of the
        // second overwriting the first
        let (head, body, note) = warn_text(&[
            Warning { label: "CPU", temp: 95, threshold: 90, fan: 4200 },
            Warning { label: "GPU", temp: 88, threshold: 85, fan: 3900 },
        ]);
        assert_eq!(head, "CPU / GPU 温度过高");
        assert_eq!(body, "CPU 95°C / 档 90°C   GPU 88°C / 档 85°C");
        assert_eq!(note, "CPU 4200 RPM，GPU 3900 RPM · 每 10 秒提醒，点此关闭");
    }
}
