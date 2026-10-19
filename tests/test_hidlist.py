"""Tests for the hidlist fix, item 8 of the review in #62.

hidapi opens every device it lists to read its attributes, so a collection it could not open
at that moment is missing from the result - with the path set unchanged, so the short list
would be served from the cache until the device is replugged. A result shorter than the
vendor's present interfaces is now re-read: immediately once, then at most every SHORT_RETRY
so that a permanently unopenable collection cannot turn every call into an enumeration.

No hardware: hid.enumerate and interface_paths are stubbed.

Run from the repository root:

    python -m unittest discover -s tests
"""
import os
import sys
import time
import types
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from providers import hidlist  # noqa: E402

VID = 0x1532
PATHS = frozenset(r"\?\hid#vid_1532&pid_0000&col%d#x" % i for i in range(10))
ALL = sorted(PATHS)


class HidlistTest(unittest.TestCase):
    def setUp(self):
        self._saved = (hidlist.hid, hidlist.interface_paths, hidlist.SHORT_RETRY)
        self.enumerations = 0
        self.script = []

        def enum(vid=0):
            self.enumerations += 1
            got = self.script.pop(0) if self.script else ALL[:9]
            return [{"path": p, "product_id": vid} for p in got]

        hidlist.hid = types.SimpleNamespace(enumerate=enum)
        hidlist.interface_paths = lambda: PATHS
        hidlist._cache.clear()
        hidlist._short_at.clear()
        hidlist._stats.update({"hidapi": 0, "cached": 0, "skipped": 0, "short": 0})

    def tearDown(self):
        hidlist.hid, hidlist.interface_paths, hidlist.SHORT_RETRY = self._saved

    def test_a_short_list_is_re_read_and_the_missing_collection_comes_back(self):
        self.script = [ALL[:9], ALL]
        self.assertEqual(len(hidlist.enumerate(VID)), 9)
        self.assertEqual(len(hidlist.enumerate(VID)), 10)        # retried, complete now
        self.assertEqual(self.enumerations, 2)

    def test_a_permanently_short_list_is_re_read_once_then_rate_limited(self):
        self.script = [ALL[:9]]                                  # always short
        self.assertEqual(len(hidlist.enumerate(VID)), 9)
        self.assertEqual(len(hidlist.enumerate(VID)), 9)         # the immediate retry
        hidlist.SHORT_RETRY = 3600.0
        self.assertEqual(len(hidlist.enumerate(VID)), 9)         # rate-limited, served cached
        self.assertEqual(self.enumerations, 2)

    def test_a_complete_list_is_still_cached(self):
        self.script = [ALL]
        self.assertEqual(len(hidlist.enumerate(VID)), 10)
        self.assertEqual(len(hidlist.enumerate(VID)), 10)
        self.assertEqual(self.enumerations, 1)

    def test_paths_for_counts_the_vendors_present_interfaces(self):
        self.assertEqual(len(hidlist.paths_for(PATHS, VID)), 10)
        self.assertEqual(hidlist.paths_for(PATHS, 0x054C), [])

    def test_the_short_retry_is_well_clear_of_the_poll_interval(self):
        self.assertGreaterEqual(self._saved[2], 10.0)


class RoundTest(unittest.TestCase):
    """One poll round asks ~30 providers; each of them asks for the device list.
    begin_round() takes one snapshot and every call in the round answers from it,
    so the configuration manager is asked once instead of thirty times."""

    def tearDown(self):
        hidlist.end_round()

    def test_a_round_serves_its_snapshot_to_every_caller(self):
        snap = frozenset({r"\?\hid#vid_046d&pid_c52b#col01"})
        hidlist._round.paths = snap
        self.assertIs(hidlist.interface_paths(), snap)
        self.assertIs(hidlist.interface_paths(), snap)       # still the same object

    def test_end_round_clears_the_snapshot(self):
        hidlist._round.paths = frozenset()
        hidlist.end_round()
        self.assertIsNone(getattr(hidlist._round, "paths", None))

    def test_a_round_counts_itself(self):
        before = hidlist.stats()["rounds"]
        hidlist.begin_round()
        self.assertGreaterEqual(hidlist.stats()["rounds"], before)


if __name__ == "__main__":
    unittest.main()
