#!/usr/bin/env python3
"""Offline CI tests for config/migration-boundaries.json consistency and §4.3 rules."""

from __future__ import annotations

import datetime as dt
import json
import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from update_schedule import weekday_neighbor  # noqa: E402

BOUNDARIES_PATH = ROOT / "config/migration-boundaries.json"
CALENDAR_PATH = ROOT / "config/update-calendar.json"
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


class MigrationBoundariesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.doc = json.loads(BOUNDARIES_PATH.read_text(encoding="utf-8"))
        cls.calendar = json.loads(CALENDAR_PATH.read_text(encoding="utf-8"))

    def test_schema_and_sources_are_well_formed(self) -> None:
        self.assertEqual(self.doc["schema"], 1)
        sources = self.doc["sources"]
        self.assertGreaterEqual(len(sources), 130)
        for sid, src in sources.items():
            self.assertTrue(src["url"].startswith(("http://", "https://")), sid)
            self.assertRegex(src["sha256"], SHA256_RE, sid)

    def test_boundaries_ordering_uniqueness_and_calendar_formula(self) -> None:
        sources = self.doc["sources"]
        boundaries = self.doc["boundaries"]
        self.assertGreaterEqual(len(boundaries), 4000)

        prev_key = None
        seen_2026_closed: set[str] = set()
        seen_2026_dates: set[str] = set()
        for idx, entry in enumerate(boundaries):
            kind = entry["version_kind"]
            v4_ts = entry["v4_timestamp"]
            direction = entry["direction"]
            self.assertIn(kind, ("fee", "spec"))
            self.assertIn(direction, ("start", "end"))

            key = (kind, v4_ts, direction)
            if prev_key is not None:
                self.assertLess(prev_key, key, f"out-of-order or duplicate key at index {idx}: {key}")
            prev_key = key

            sid = entry["source_id"]
            self.assertIn(sid, sources)
            self.assertEqual(entry["source_sha256"], sources[sid]["sha256"])
            for esid in entry["extra_source_ids"]:
                self.assertIn(esid, sources)

            d_app = dt.date.fromisoformat(entry["applicable_trading_date"])
            t_prev = dt.date.fromisoformat(entry["prev_trading_day"])
            self.assertLess(t_prev, d_app)
            wn = weekday_neighbor(t_prev, 1)

            basis = entry["basis"]
            skipped = entry["skipped_closed_weekdays"]
            if basis == "official_instant":
                self.assertEqual(kind, "spec")
                self.assertEqual(entry["effective_instant"], v4_ts)
                self.assertEqual(t_prev.isoformat(), v4_ts[:10])
                self.assertEqual(wn, d_app)
                self.assertEqual(skipped, [])
                self.assertEqual(entry["closure_basis"], "none")
            elif basis == "regular_post_close_index":
                self.assertEqual(v4_ts, f"{d_app.isoformat()}T00:00:00+08:00")
                self.assertEqual(wn, d_app)
                self.assertEqual(skipped, [])
                self.assertEqual(entry["closure_basis"], "none")
                self.assertEqual(entry["effective_instant"], f"{t_prev.isoformat()}T21:00:00+08:00")
            elif basis == "cross_holiday_index":
                self.assertEqual(v4_ts, f"{d_app.isoformat()}T00:00:00+08:00")
                self.assertLess(wn, d_app)
                expected_skipped = []
                cur = t_prev + dt.timedelta(days=1)
                while cur < d_app:
                    if cur.weekday() < 5:
                        expected_skipped.append(cur.isoformat())
                    cur += dt.timedelta(days=1)
                self.assertEqual(skipped, expected_skipped)
                self.assertNotEqual(entry["closure_basis"], "none")
                self.assertEqual(entry["effective_instant"], f"{d_app.isoformat()}T00:00:00+08:00")
            else:
                self.fail(f"Unknown basis {basis!r}")

            for day in (d_app, t_prev):
                if day.year == 2026:
                    seen_2026_dates.add(day.isoformat())
            for sd in skipped:
                if sd.startswith("2026-"):
                    seen_2026_closed.add(sd)

        cal_2026_closed = set(self.calendar["years"]["2026"]["closed_weekdays"])
        self.assertEqual(seen_2026_closed & cal_2026_closed, seen_2026_closed)
        self.assertEqual(seen_2026_dates & cal_2026_closed, set())

    def test_historical_closed_weekdays_are_complete_and_consistent(self) -> None:
        hist = self.doc["historical_closed_weekdays"]
        self.assertEqual(sorted(hist.keys()), [str(y) for y in range(2018, 2026)])
        hist_closed: set[str] = set()
        for year_str, days in hist.items():
            self.assertGreater(len(days), 0, year_str)
            self.assertEqual(days, sorted(set(days)), year_str)
            for raw in days:
                parsed = dt.date.fromisoformat(raw)
                self.assertEqual(parsed.isoformat(), raw)
                self.assertEqual(str(parsed.year), year_str)
                self.assertLess(parsed.weekday(), 5, raw)
                hist_closed.add(raw)

        for entry in self.doc["boundaries"]:
            for day_key in ("applicable_trading_date", "prev_trading_day"):
                d_str = entry[day_key]
                if 2018 <= int(d_str[:4]) <= 2025:
                    self.assertNotIn(d_str, hist_closed)
            for skipped in entry["skipped_closed_weekdays"]:
                if 2018 <= int(skipped[:4]) <= 2025:
                    self.assertIn(skipped, hist_closed)

    def test_whitelist_20230402_integrity(self) -> None:
        wl = self.doc["sunday_20230402_spec_merge_whitelist"]
        self.assertEqual(len(wl), 143)
        cids = [item["contract_id"] for item in wl]
        self.assertEqual(cids, sorted(cids))
        self.assertEqual(len(set(cids)), 143)
        for item in wl:
            self.assertTrue(item["symbol"].startswith("SHFE."))
            self.assertEqual(item["split_at"], "2023-04-02T00:00:00+08:00")


if __name__ == "__main__":
    unittest.main()
