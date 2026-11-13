//! 自我提权 —— 顶替原来那个"计划任务（登录触发 / 最高权限）"。
//!
//! Legion 的 CPU/GPU 温度与风扇转速在 `root\WMI -> LENOVO_OTHER_METHOD` 里，
//! 只有管理员令牌能读。以前靠计划任务在登录时静默给出最高权限；现在改成
//! **谁启动都自己提权**：
//!
//! - 托盘图标（HKCU Run 自启）、开始菜单、双击、右键"以管理员身份运行"
//!   全部走同一条路径；
//! - 不再依赖 `HKCU\...\AppCompatFlags\Layers` 里的 `RUNASADMIN` 标记 ——
//!   那条按**路径**匹配，exe 换目录（或注册表被清理）就静默失效，症状是
//!   托盘有图标但温度卡片整块消失，极难排查。
//!
//! 提权失败或用户点了"否"不算致命错误：继续以普通权限运行，电池功能照旧，
//! 只是没有温度卡片 —— 比"点了没反应"好得多。

use windows::core::{w, PCWSTR};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDRETRY, MB_ICONWARNING, MB_RETRYCANCEL, MB_SETFOREGROUND, MB_TOPMOST, SW_SHOWNORMAL,
};

/// 子进程带回这个参数，用来区分"本来就没提权"和"提权后还是没提权"，
/// 否则 `runas` 被策略静默降级时会无限自我重启。
pub const MARKER: &str = "--elevated";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 命令行参数串：跳过 argv[0]，逐个加引号（路径带空格），末尾追加 MARKER。
fn params(args: &[String]) -> String {
    let mut out = String::new();
    for a in args.iter().skip(1) {
        if a == MARKER {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push('"');
        out.push_str(a);
        out.push('"');
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(MARKER);
    out
}

/// 拉起一份提权副本（`ShellExecuteW` + `runas`）。返回 true 表示已经交棒，
/// 当前进程应当立刻退出；false 表示提权被拒（UAC 取消、组策略限制等）。
pub fn relaunch(args: &[String]) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let file = wide(&exe.to_string_lossy());
    let param = wide(&params(args));
    let h = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(file.as_ptr()),
            PCWSTR(param.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute 的返回值 <= 32 是错误码（5 = 拒绝访问，1223 = 用户取消）。
    h.0 as isize > 32
}

/// 提权没成（UAC 被取消 / 被组策略拦下）时提醒用户，并给一次重试机会。
///
/// 为什么是模态框而不是托盘气泡：提权失败发生在**窗口建好之前**，那时既没有
/// 托盘图标也没有主面板，气泡无处可挂；而这件事必须让用户当场知道，否则症状
/// 是"温度卡片整块消失"，用户只会以为坏了。
///
/// 返回 true = 用户点「重试」；false = 点「取消」，以普通权限继续。
pub fn ask_retry() -> bool {
    let title = wide("HaloBattery 需要管理员权限");
    let body = wide(
        "读取 CPU / GPU 温度与风扇转速需要管理员权限。\n\n\
         这次没有拿到管理员权限，温度卡片将不会显示（无线设备电量不受影响）。\n\n\
         点「重试」再试一次；点「取消」以普通权限继续运行。",
    );
    let r = unsafe {
        MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_RETRYCANCEL | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    r == IDRETRY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_drops_exe_and_marks_child() {
        let args = vec!["C:\\a b\\halo-battery.exe".to_string()];
        assert_eq!(params(&args), "--elevated");
    }

    #[test]
    fn params_quotes_switches() {
        let args = vec!["halo.exe".to_string(), "--preview".to_string()];
        assert_eq!(params(&args), "\"--preview\" --elevated");
    }

    #[test]
    fn params_never_stacks_the_marker() {
        let args = vec![
            "halo.exe".to_string(),
            MARKER.to_string(),
            "--preview".to_string(),
        ];
        assert_eq!(params(&args), "\"--preview\" --elevated");
    }
}
