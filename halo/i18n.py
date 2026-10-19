"""Chinese (Simplified) strings for the parts of the UI the user reads.

The app was written in English. This module holds the one place where every
user-visible string is translated, so the menu, the tooltips and the
notifications read in Chinese without threading a catalog through every
provider.

Two rules:

* Provider *names* are product names ("Razer", "Logitech") and are kept as is;
  only the descriptive part around them is translated.
* Device names come from Windows and are never translated: a headset that calls
  itself "HM-22" stays "HM-22".

`tr()` returns its input unchanged when no translation is registered, so a new
string shows up in English rather than as a placeholder.
"""
from __future__ import annotations

import re
from typing import Optional

# ---------------------------------------------------------------- menu items
# Exact matches. Keys are the English strings as written in the code.
MENU = {
    # device menu
    "Rename…": "重命名…",
    "Reset name": "重置名称",
    "Icon": "图标",
    "Low battery alert at": "低电量提醒阈值",
    "Hide this device": "隐藏此设备",
    "Default (off)": "默认（关闭）",
    "Default ({n}%)": "默认（{n}%）",
    "Show {name}": "显示 {name}",

    # preferences
    "Poll interval": "刷新间隔",
    "Low battery alert": "低电量提醒",
    "Alert when fully charged": "充满时提醒",
    "Estimated time left": "预计剩余使用时间",
    "Quiet while gaming": "游戏时静默",
    "Sound with the low battery alert": "低电量提醒时播放声音",
    "Keep disconnected devices until restart": "断开后保留图标直到重启",
    "Windows Bluetooth devices": "Windows 蓝牙设备",
    "PlayStation full mode (Bluetooth)": "PlayStation 完整模式（蓝牙）",
    "Device types": "设备类型",
    "Device pictogram": "设备图案",
    "Percentage in the icon": "图标显示百分比",
    "Charging animation": "充电动画",
    "Icon colour": "图标颜色",
    "Status file for other apps": "为其他程序生成状态文件",
    "Start with Windows": "开机自启动",
    "Check for updates": "检查更新",
    "Check for updates now": "立即检查更新",

    # main menu
    "Refresh now": "立即刷新",
    "Preferences": "设置",
    "Hidden devices": "已隐藏的设备",
    "Diagnostics…": "诊断…",
    "Exit (v{version})": "退出 (v{version})",
    "No devices found": "未发现设备",
    "No devices shown ({n} hidden)": "未显示设备（已隐藏 {n} 个）",
    # the device window (halo/devices.py)
    "Wireless devices": "无线设备",
    "{n} devices": "{n} 个设备",
    "Updated at {time}": "更新于 {time}",
    "Charging": "充电中",
    "Asleep": "睡眠中",
    # notification headers (the keys stay English in the code: they double as the
    # kind used to collapse held alerts)
    "Low battery": "电量过低",
    "Fully charged": "已充满",
    "Start with Windows": "开机自启动",
    "Update": "更新",
    "Download update…": "下载更新…",
    "Automatic": "自动",
    "White": "白色",
    "Black": "黑色",
    "Off": "关闭",
    "Mouse": "鼠标",
    "Keyboard": "键盘",
    "Headset": "耳机",
    "Controller": "手柄",
    "Bluetooth": "蓝牙",
    "15 s": "15 秒",
    "30 s": "30 秒",
    "1 min": "1 分钟",
    "2 min": "2 分钟",
    "5 min": "5 分钟",

    # update items
    "Update to v{v}": "更新到 v{v}",
    "Download v{v}…": "下载 v{v}…",
    "Downloading v{v}… {p}%": "正在下载 v{v}… {p}%",
}

# ------------------------------------------------------- device types menu
# English label (PROVIDER_LABELS in halo_battery.pyw) -> Chinese. The brand name
# stays readable; only the descriptive part is translated.
PROVIDERS = {
    "8BitDo controllers": "8BitDo 手柄",
    "AM Infinity 8K (Angry Miao)": "AM Infinity 8K（怒喵）",
    "Astro A50": "Astro A50",
    "ASUS ROG / TUF mice": "ASUS ROG / TUF 鼠标",
    "Audeze Maxwell": "Audeze Maxwell",
    "Razer Barracuda Pro": "雷蛇 Barracuda Pro",
    "Corsair headsets": "海盗船 Corsair 耳机",
    "G-Wolves mice": "G-Wolves 鼠标",
    "HyperX Cloud II Wireless": "HyperX Cloud II 无线",
    "HyperX Cloud Alpha 2": "HyperX Cloud Alpha 2",
    "HyperX Cloud III Wireless, Cloud II Core Wireless": "HyperX Cloud III 无线、Cloud II Core 无线",
    "HyperX Cloud III S Wireless": "HyperX Cloud III S 无线",
    "JBL Quantum": "JBL Quantum",
    "Keychron": "Keychron 键盘",
    "LAMZU mice": "LAMZU 鼠标",
    "Lofree keyboards": "Lofree 洛斐键盘",
    "Logitech": "罗技 Logitech",
    "Logitech G PRO X 2 LIGHTSPEED": "罗技 G PRO X 2 LIGHTSPEED",
    "MCHOSE mice": "迈从 MCHOSE 鼠标",
    "Nintendo Switch controllers": "Nintendo Switch 手柄",
    "NZXT mice": "NZXT 鼠标",
    "PlayStation controllers": "PlayStation 手柄",
    "Pulsar / ATK VXE mice": "Pulsar / ATK VXE 鼠标",
    "Razer mice and headsets": "雷蛇 Razer 鼠标与耳机",
    "Steam Controller (2025)": "Steam 手柄（2025）",
    "SteelSeries": "赛睿 SteelSeries",
    "SteelSeries Arctis Nova Elite": "赛睿 Arctis Nova Elite",
    "WLmouse": "WLmouse 鼠标",
    "Xbox-compatible controllers": "Xbox 兼容手柄",
}

# ------------------------------------------------------------- notifications
def provider(name: str) -> str:
    """The Chinese label of a device type, or the English one if unknown."""
    return PROVIDERS.get(name, name)


def pictogram(label: str) -> str:
    """The Chinese label of an icon choice ("Icon" submenu, "Device pictogram")."""
    return _PICTOGRAM_ZH.get(label, tr(label))


_PICTOGRAM_ZH = {"Automatic": "自动", "Mouse": "鼠标", "Keyboard": "键盘",
                 "Headset": "耳机", "Controller": "手柄", "Bluetooth": "蓝牙"}


# the kind of device, as badge_for() names it (halo_battery.badge_for)
_KIND_ZH = {"mouse": "鼠标", "keyboard": "键盘", "headset": "耳机", "gamepad": "手柄",
            "dualsense": "手柄（DualSense）", "dualshock": "手柄（DualShock）",
            "bluetooth": "蓝牙设备"}


def device_kind(kind: str) -> str:
    """The Chinese name of a device type ("mouse" -> "鼠标")."""
    return _KIND_ZH.get(kind, kind)


def tr(text: str) -> str:
    """Translate one menu/tooltip string. Unregistered strings pass through."""
    return MENU.get(text, text)


def format_tr(template: str, **kw) -> str:
    """Translate a template with placeholders, then fill them in."""
    return tr(template).format(**kw)


# ------------------------------------------------------- tooltip sentences
_LEFT_RE = re.compile(r"^about (\d+) h of use left$")
_LEFT_DAYS_RE = re.compile(r"^about (\d+) days of use left$")
# "85%", "85%, charging", "85% (last known value, device asleep)", "85%, about 4 h
# of use left". The trailing part is translated piecewise, not by one big regex.
_LEVEL_RE = re.compile(r"^(?P<level>\d+)%(?P<rest>.*)$")
_APPROX_RE = re.compile(r"^about (\d+)% \((empty|low|medium|high|full)\)$")
_REST = (
    # ", charging state unknown" first: ", charging" is a prefix of it
    (", charging state unknown", "，充电状态未知"),
    (", charging", "，充电中"),
    (" (last known value, device asleep)", "（上次读数，设备已休眠）"),
)
_APPROX_ZH = {"empty": "空", "low": "低", "medium": "中", "high": "高", "full": "满"}
# Flat strings some providers put in DeviceStatus.approx (and the odd state).
_PHRASES = {
    "no link (off or asleep)": "未连接（已关闭或休眠）",
    "battery level unknown": "电量未知",
    "on cable, charging": "已连接线缆，充电中",
    "connected, battery level not reported yet": "已连接，尚未读取到电量",
    "connected, battery not readable (another app may hold it)": "已连接，电量读不到（可能被其他程序占用）",
}


def _sentence(text: str) -> str:
    """A "time left" sentence, or "" when the text is not one."""
    if text == "less than 1 h of use left":
        return "可使用不到 1 小时"
    left = re.match(r"^about (\d+) h of use left$", text)
    if left:
        return f"约可使用 {left.group(1)} 小时"
    days = re.match(r"^about (\d+) days of use left$", text)
    if days:
        return f"约可使用 {days.group(1)} 天"
    return ""


def state(text: str) -> str:
    """Translate the part after the device name: "85%, charging" -> "85%，充电中"."""
    if not text:
        return text
    if text in _PHRASES:
        return _PHRASES[text]
    if _sentence(text):
        return _sentence(text)
    m = _APPROX_RE.match(text)
    if m:
        return f"约 {m.group(1)}%（{_APPROX_ZH[m.group(2)]}）"
    m = _LEVEL_RE.match(text)
    if not m:
        return text
    rest = m.group("rest")
    suffix = ""
    for eng, zh in _REST:
        if eng in rest:
            suffix += zh
            rest = rest.replace(eng, "")
    rest = rest.lstrip(", ").strip()
    if rest:
        sentence = _sentence(rest)
        if sentence:
            suffix += "，" + sentence
    return f"{m.group('level')}%{suffix}"


def left(text: str) -> str:
    """format_left()'s sentence -> Chinese, or the input when it is not one."""
    return _sentence(text) or text


def low_battery(name: str, level: Optional[int], approx: bool) -> str:
    """low_battery_text() in Chinese."""
    left_text = "电量过低" if approx else f"剩余 {level}%"
    return f"{name}：{left_text}。该充电了。"


def fully_charged(name: str) -> str:
    return f"{name} 已充满。"


def update_available(latest: str, action: str) -> str:
    return f"发现新版本 {latest}。右键点击电池图标并选择「{action}」。"


# ------------------------------------------------------------ update notices
# The header doubles as the notification kind (see notify()), so it is kept as
# the English "Halo Battery update" in the code and translated here.
UPDATE_TITLE = "Halo Battery update"


def update_title() -> str:
    return "Halo Battery 更新"


def update_check_failed(err: object) -> str:
    return f"检查更新失败：{err}"


def update_latest(version: str) -> str:
    return f"已经是最新版本（v{version}）。"


def update_downloading(version: str) -> str:
    return f"正在下载版本 {version}。下载完成后 Halo Battery 会自动重启。"


def update_install_failed(err: object) -> str:
    return f"更新安装失败（{err}）。发布页面已打开，可以手动下载。"


def already_latest(version: str) -> str:
    """The ValueError raised inside install_update() (it ends up in a notice)."""
    return f"v{version} 已经是最新版本"
