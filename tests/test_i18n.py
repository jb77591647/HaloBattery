"""The Chinese strings: every menu item and tooltip the app shows is translated.

No tray, no hardware. The tests load the app (for PROVIDER_LABELS) the same way the
other test modules do, and check the translations against the strings the code
really produces.

Run from the repository root:

    python -m unittest discover -s tests
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from test_hide_rename import hb  # noqa: E402
from halo import i18n  # noqa: E402
from providers.base import DeviceStatus  # noqa: E402


class MenuTests(unittest.TestCase):
    def test_the_old_english_labels_are_gone(self):
        """tr() of a menu item returns Chinese: the tests in the other modules look
        menus up by these strings, so a missing entry shows up there too."""
        for english, chinese in (("Preferences", "设置"),
                                 ("Refresh now", "立即刷新"),
                                 ("Hidden devices", "已隐藏的设备"),
                                 ("Diagnostics…", "诊断…"),
                                 ("Rename…", "重命名…"),
                                 ("Hide this device", "隐藏此设备"),
                                 ("Low battery alert at", "低电量提醒阈值"),
                                 ("Ice", "Ice")):
            self.assertEqual(i18n.tr(english), chinese)

    def test_templates_keep_their_placeholders(self):
        self.assertEqual(i18n.format_tr("Exit (v{version})", version="1.15.0"), "退出 (v1.15.0)")
        self.assertEqual(i18n.format_tr("Default ({n}%)", n=20), "默认（20%）")
        self.assertEqual(i18n.format_tr("Show {name}", name="Xbox Controller"), "显示 Xbox Controller")
        self.assertEqual(i18n.format_tr("Update to v{v}", v="1.16.0"), "更新到 v1.16.0")

    def test_unregistered_text_passes_through(self):
        self.assertEqual(i18n.tr("G502 LIGHTSPEED"), "G502 LIGHTSPEED")

    def test_every_device_type_is_translated(self):
        """Preferences > Device types: provider labels. A brand-only name may stay as
        it is ("JBL Quantum"), a description must not."""
        for label in hb.PROVIDER_LABELS.values():
            zh = i18n.provider(label)
            if zh == label:                    # brand names are kept on purpose
                self.assertTrue(all(ord(c) < 128 for c in zh), label)
        self.assertEqual(i18n.provider("Razer mice and headsets"), "雷蛇 Razer 鼠标与耳机")
        self.assertEqual(i18n.provider("MCHOSE mice"), "迈从 MCHOSE 鼠标")

    def test_pictogram_choices(self):
        for _code, label in hb.PICTOGRAM_CHOICES:
            self.assertNotEqual(i18n.pictogram(label), label)
        self.assertEqual(i18n.pictogram("Automatic"), "自动")


class StateTests(unittest.TestCase):
    def state(self, level, charging=False, online=True, approx="", left=""):
        st = DeviceStatus("k", "N", level, charging, online, "x", approx, kind="mouse")
        return i18n.state(hb.device_state(st, left))

    def test_level(self):
        self.assertEqual(self.state(76), "76%")

    def test_charging(self):
        self.assertEqual(self.state(85, charging=True), "85%，充电中")

    def test_asleep_keeps_the_last_level(self):
        self.assertEqual(self.state(40, online=False), "40%（上次读数，设备已休眠）")

    def test_no_link(self):
        self.assertEqual(self.state(None, online=False), "未连接（已关闭或休眠）")

    def test_time_left(self):
        self.assertEqual(self.state(76, left="about 3 h of use left"), "76%，约可使用 3 小时")
        self.assertEqual(self.state(76, left="about 2 days of use left"), "76%，约可使用 2 天")
        self.assertEqual(self.state(76, left="less than 1 h of use left"),
                         "76%，可使用不到 1 小时")

    def test_no_time_left_while_charging(self):
        """The app does not add a "time left" to a charging device: nothing to translate."""
        self.assertEqual(self.state(85, charging=True, left="about 3 h of use left"), "85%，充电中")

    def test_rough_controller_levels(self):
        for approx, zh in (("about 55% (empty)", "约 55%（空）"),
                           ("about 55% (low)", "约 55%（低）"),
                           ("about 55% (medium)", "约 55%（中）"),
                           ("about 55% (high)", "约 55%（高）"),
                           ("about 100% (full)", "约 100%（满）")):
            self.assertEqual(self.state(55, approx=approx), zh)

    def test_flat_provider_texts(self):
        for text, zh in (("on cable, charging", "已连接线缆，充电中"),
                         ("battery level unknown", "电量未知"),
                         ("connected, battery level not reported yet", "已连接，尚未读取到电量"),
                         ("connected, battery not readable (another app may hold it)",
                          "已连接，电量读不到（可能被其他程序占用）")):
            self.assertEqual(self.state(None, approx=text), zh)

    def test_unknown_charging_state_is_not_charging(self):
        """", charging" is a prefix of ", charging state unknown": order matters."""
        self.assertEqual(self.state(30, approx="30%, charging state unknown"), "30%，充电状态未知")

    def test_unknown_text_is_left_alone(self):
        self.assertEqual(self.state(50, approx="connected"), "connected")


class NotificationTests(unittest.TestCase):
    def test_low_battery(self):
        self.assertEqual(i18n.low_battery("G502", 15, False), "G502：剩余 15%。该充电了。")
        self.assertEqual(i18n.low_battery("Pad", None, True), "Pad：电量过低。该充电了。")

    def test_fully_charged(self):
        self.assertEqual(i18n.fully_charged("G502"), "G502 已充满。")

    def test_update_offer(self):
        self.assertEqual(i18n.update_available("9.9.9", i18n.tr("Update to v{v}").format(v="9.9.9")),
                         "发现新版本 9.9.9。右键点击电池图标并选择「更新到 v9.9.9」。")

    def test_update_notices(self):
        self.assertEqual(i18n.update_check_failed("offline"), "检查更新失败：offline")
        self.assertEqual(i18n.update_latest("1.15.0"), "已经是最新版本（v1.15.0）。")
        self.assertIn("正在下载版本 9.9.9", i18n.update_downloading("9.9.9"))
        self.assertIn("更新安装失败（boom）", i18n.update_install_failed("boom"))
        self.assertEqual(i18n.update_title(), "Halo Battery 更新")

    def test_already_latest_error_text(self):
        """The ValueError install_update() raises ends up inside a notice."""
        self.assertEqual(i18n.already_latest("1.15.0"), "v1.15.0 已经是最新版本")


if __name__ == "__main__":
    unittest.main()
