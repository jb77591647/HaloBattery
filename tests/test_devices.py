"""Tests for the device window (halo/devices.py): its rows, its colours and the way
it is opened from the tray. No window is opened.

Run from the repository root:

    python -m unittest discover -s tests
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from halo import devices, i18n  # noqa: E402


class FakeHost:
    """Stands in for flyout.FlyoutHost: records what would run in its thread."""

    def __init__(self, ok=True):
        self.ok, self.fns = ok, []

    def call(self, fn):
        self.fns.append(fn)
        return self.ok


class ShowTests(unittest.TestCase):
    def test_the_window_is_built_in_the_tkinter_thread(self):
        host = FakeHost()
        rows = lambda: [devices.Row("G502 LIGHTSPEED", "鼠标", "76%")]   # noqa: E731
        self.assertTrue(devices.show(host, rows))
        self.assertEqual(len(host.fns), 1, "one job for that thread")

    def test_no_tkinter_is_reported(self):
        self.assertFalse(devices.show(FakeHost(ok=False), lambda: []))

    def test_a_window_already_open_is_not_built_again(self):
        # the second call must not make a second window: that is what `_window` is for
        devices._window = None
        host = FakeHost(ok=False)
        devices.show(host, lambda: [])
        self.assertIsNone(devices._window)


class RowTests(unittest.TestCase):
    def test_a_row_has_sensible_defaults(self):
        r = devices.Row("Mouse")
        self.assertEqual((r.detail, r.level), ("", ""))
        self.assertFalse(r.current)
        self.assertFalse(r.low)


class PaletteTests(unittest.TestCase):
    def test_the_text_is_black_on_the_light_window(self):
        self.assertEqual(devices.palette(True)["text"], "#000000")

    def test_the_dark_window_has_light_text(self):
        self.assertEqual(devices.palette(False)["text"], "#f2f2f2")

    def test_both_themes_have_the_same_keys(self):
        self.assertEqual(set(devices.palette(True)), set(devices.palette(False)))


class TextTests(unittest.TestCase):
    def test_the_window_is_chinese(self):
        self.assertEqual(i18n.tr("Wireless devices"), "无线设备")
        self.assertEqual(i18n.format_tr("{n} devices", n=2), "2 个设备")
        self.assertEqual(i18n.format_tr("Updated at {time}", time="13:20"), "更新于 13:20")

    def test_every_device_type_has_a_chinese_name(self):
        for kind, label in (("mouse", "鼠标"), ("keyboard", "键盘"), ("headset", "耳机"),
                            ("gamepad", "手柄"), ("bluetooth", "蓝牙设备"),
                            ("dualsense", "手柄（DualSense）")):
            self.assertEqual(i18n.device_kind(kind), label)
        self.assertEqual(i18n.device_kind("something"), "something", "unknown passes through")


if __name__ == "__main__":
    unittest.main()
