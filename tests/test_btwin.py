"""The native Bluetooth reader (providers/btwin.py) and its fast path.

The Win32 calls themselves need Windows and real devices, so what is tested here
is everything around them: the node ids, the property values, and how a native
reading is turned into the devices the app shows.
"""
import os
import sys
import unittest
from unittest import mock

from providers import bluetooth as bt, btwin

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from test_hide_rename import hb, make_app  # noqa: E402


class NodeIdTests(unittest.TestCase):
    def test_the_root_node_names_the_device(self):
        self.assertEqual(
            btwin.mac_of(r"BTHENUM\DEV_4142D08DA637\8&26B1BF5A&0&BLUETOOTHDEVICE_4142D08DA637"),
            "4142D08DA637")

    def test_a_service_node_carries_it_at_the_end(self):
        self.assertEqual(
            btwin.mac_of(r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_LOCALMFG&0046"
                         r"\8&26B1BF5A&0&4142D08DA637_C00000000"),
            "4142D08DA637")

    def test_an_unknown_node_has_no_mac(self):
        self.assertIsNone(btwin.mac_of("USB\\VID_046D&PID_C547\\5&1"))
        self.assertIsNone(btwin.mac_of(""))


def node(name, battery=None, connected=None, root=False, audio=False, mac="4142D08DA637"):
    kind = "DEV" if root else "{0000111B-0000-1000-8000-00805F9B34FB}"
    return {"id": f"BTHENUM\\{kind}_{mac}\\8&1&0&{mac}" if not root
            else f"BTHENUM\\DEV_{mac}\\8&1&0&BLUETOOTHDEVICE_{mac}",
            "name": name, "battery": battery, "connected": connected,
            "le": False, "root": root, "audio": audio}


class FastPollTests(unittest.TestCase):
    """BluetoothProvider.fast_poll: the natively read devices, a few ms."""

    def provider(self, nodes, shown=None):
        p = bt.BluetoothProvider()
        if shown:
            for st in shown:
                p._shown[st.key] = st
        return p

    def test_a_device_with_its_level_is_shown(self):
        p = self.provider([])
        with mock.patch.object(btwin, "snapshot", return_value={"nodes": [
                node("HM-22", root=True, connected=True),
                node("HM-22 Hands-Free AG", battery=80, connected=False, audio=True)]}):
            res = p.fast_poll()
        self.assertEqual([(s.key, s.name, s.level, s.online, s.kind) for s in res],
                         [("bt:4142D08DA637", "HM-22", 80, True, "headset")])

    def test_a_device_without_a_level_is_left_to_the_snapshot(self):
        p = self.provider([])
        with mock.patch.object(btwin, "snapshot", return_value={"nodes": [
                node("HM-22", root=True, connected=True)]}):
            self.assertEqual(p.fast_poll(), [])

    def test_a_known_level_is_reused_when_windows_omits_it(self):
        p = self.provider([], [bt.DeviceStatus("bt:4142D08DA637", "HM-22", 70, False, True,
                                               "bluetooth")])
        p._levels["4142D08DA637"] = 70
        with mock.patch.object(btwin, "snapshot", return_value={"nodes": [
                node("HM-22", root=True, connected=True)]}):
            res = p.fast_poll()
        self.assertEqual(res[0].level, 70)

    def test_the_snapshot_stays_the_authority_for_connection(self):
        """The PnP flag can read False while a headset plays; a device the snapshot
        shows as online is not hidden by a native read that says otherwise."""
        shown = [bt.DeviceStatus("bt:4142D08DA637", "HM-22", 80, False, True, "bluetooth")]
        p = self.provider([], shown)
        with mock.patch.object(btwin, "snapshot", return_value={"nodes": [
                node("HM-22", root=True, connected=False),
                node("HM-22 Hands-Free AG", battery=80, audio=True)]}):
            res = p.fast_poll()
        self.assertEqual(len(res), 1, "still shown")

    def test_a_new_device_needs_its_root_node_to_say_connected(self):
        p = self.provider([])
        with mock.patch.object(btwin, "snapshot", return_value={"nodes": [
                node("HM-22", root=True, connected=False),
                node("HM-22 Hands-Free AG", battery=80, audio=True)]}):
            self.assertEqual(p.fast_poll(), [])

    def test_no_native_route_means_no_answer(self):
        p = self.provider([])
        with mock.patch.object(btwin, "snapshot", return_value=None):
            self.assertIsNone(p.fast_poll())


class SnapshotTests(unittest.TestCase):
    def test_no_native_route_returns_none(self):
        with mock.patch.object(btwin, "_ok", False):
            self.assertIsNone(btwin.snapshot())

    def test_available_is_a_bool(self):
        self.assertIn(btwin.available(), (True, False))


def hm(level=80):
    return bt.DeviceStatus("bt:4142D08DA637", "HM-22", level, False, True, "bluetooth")


class AppFastPollTests(unittest.TestCase):
    """App.fast_bt_poll: what the app does with a native reading."""

    def app(self, states):
        app = make_app()
        app.cfg["bluetooth"] = True
        app.bt_cache = []
        app.updates = []
        app.bt = mock.Mock()
        app.bt.fast_poll.return_value = states

        def bt_update(res):             # what App._bt_update does, without the wake
            app.bt_cache, _ = res, app.updates.append(res)

        app._bt_update = bt_update
        return app

    def test_a_native_reading_is_shown_at_once(self):
        app = self.app([hm()])
        self.assertTrue(app.fast_bt_poll())
        self.assertEqual(app.updates, [[hm()]])

    def test_an_unchanged_reading_does_not_wake_the_poll_loop(self):
        app = self.app([hm()])
        app.fast_bt_poll()
        self.assertFalse(app.fast_bt_poll(), "same levels: no work")
        self.assertEqual(len(app.updates), 1)

    def test_a_changed_level_is_shown(self):
        app = self.app([hm()])
        app.fast_bt_poll()
        app.bt.fast_poll.return_value = [hm(79)]
        self.assertTrue(app.fast_bt_poll())
        self.assertEqual(app.updates[-1], [hm(79)])

    def test_the_name_alone_does_not_count_as_a_change(self):
        app = self.app([hm()])
        app.fast_bt_poll()
        renamed = bt.DeviceStatus("bt:4142D08DA637", "我的耳机", 80, False, True, "bluetooth")
        app.bt.fast_poll.return_value = [renamed]
        self.assertFalse(app.fast_bt_poll())

    def test_no_native_route_keeps_the_snapshot_running_the_show(self):
        app = self.app(None)
        self.assertFalse(app.fast_bt_poll())
        self.assertEqual(app.updates, [])

    def test_bluetooth_off_means_no_read_at_all(self):
        app = self.app([hm()])
        app.cfg["bluetooth"] = False
        self.assertFalse(app.fast_bt_poll())
        app.bt.fast_poll.assert_not_called()


class SignatureTests(unittest.TestCase):
    def test_order_does_not_matter(self):
        a = bt.DeviceStatus("bt:AA", "one", 50, False, True, "bluetooth")
        b = bt.DeviceStatus("bt:BB", "two", 60, False, True, "bluetooth")
        self.assertEqual(hb._bt_signature([a, b]), hb._bt_signature([b, a]))
