//! 启动日志。
//!
//! Release 是 windows 子系统：没有控制台，`eprintln!` 的内容直接消失；而
//! `main` 把 `run()` 的 Err 当普通提示打印，退出码始终是 0。于是"哪天重启后
//! 没自动起来"这种事，从外部看毫无痕迹 —— 计划任务只会记一个漂亮的 0。
//!
//! 启动各阶段写进 `%APPDATA%\HaloBattery\startup.log`，失败点一目了然。

use std::io::Write;
use std::sync::Mutex;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// 超过这个大小就把前半段丢掉，只留最近的记录。
const MAX_BYTES: u64 = 128 * 1024;

static LOCK: Mutex<()> = Mutex::new(());

fn log_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    let mut p = std::path::PathBuf::from(base);
    p.push("HaloBattery");
    p.push("startup.log");
    Some(p)
}

/// 追加一行。任何失败都静默忽略 —— 日志本身绝不能让程序出错。
pub fn note(msg: impl AsRef<str>) {
    let Some(path) = log_path() else { return };
    let _guard = LOCK.lock();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let oversized = std::fs::metadata(&path).map(|m| m.len() > MAX_BYTES).unwrap_or(false);
    if oversized {
        if let Ok(data) = std::fs::read(&path) {
            let _ = std::fs::write(&path, &data[data.len() / 2..]);
        }
    }
    let t = unsafe { GetLocalTime() };
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} [{:>6}] {}\r\n",
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond,
        t.wMilliseconds,
        std::process::id(),
        msg.as_ref()
    );
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// panic 之后进程会 abort，没有这条就完全查不到原因。
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        note(format!("PANIC {info}"));
        prev(info);
    }));
}

/// 当前进程是否拿到了提权令牌。传感器在没有管理员时读不到数，
/// 日志里区分这一点能省掉很多猜测。
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = Default::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}
