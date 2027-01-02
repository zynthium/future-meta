import base64
import copy
import json
import os
import sys
import tempfile
import unittest
from datetime import date, datetime
from pathlib import Path
from unittest.mock import patch
from zoneinfo import ZoneInfo

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import calendar_branch  # noqa: E402
import incremental_inputs  # noqa: E402
import runner_update as runner  # noqa: E402
import update_schedule  # noqa: E402

CHINA = ZoneInfo("Asia/Shanghai")


def _base_calendar():
    return json.loads((ROOT / "config/update-calendar.json").read_text(encoding="utf-8"))


def _synthetic_year_entry(year, closed_weekdays, *, with_verification=True):
    entry = {
        "closed_weekdays": list(closed_weekdays),
        "sources": [
            {
                "month": f"{year:04d}-{month:02d}",
                "canonical_url": calendar_branch.CFFEX_MONTH_URL.format(year=year, month=month),
                "sha256": f"{month:02x}" * 32,
            }
            for month in range(1, 13)
        ],
    }
    if with_verification:
        entry["verification_sources"] = [
            {
                "exchange": "SHFE",
                "canonical_url": "https://www.shfe.com.cn/services/calenderandholidays/holiday/",
                "title": f"{year}年休市安排",
                "sha256": "f" * 64,
            }
        ]
    return entry


class CalendarBranchTests(unittest.TestCase):
    def test_merge_adds_verified_future_year_and_protects_baseline_immutability(self):
        base = _base_calendar()
        future_year = str(max(int(y) for y in base["years"]) + 1)
        future_closed = [f"{future_year}-01-03"] if date(int(future_year), 1, 3).weekday() < 5 else [f"{future_year}-01-04"]
        overlay = copy.deepcopy(base)
        overlay["years"][future_year] = _synthetic_year_entry(int(future_year), future_closed)

        merged = calendar_branch.merge_calendars(base, overlay)
        self.assertIn(future_year, merged["years"])
        self.assertEqual(merged["years"][future_year]["closed_weekdays"], future_closed)
        self.assertEqual(merged["years"]["2026"], base["years"]["2026"])

        # Reject overlay modifying a baseline year's closed_weekdays
        tampered = copy.deepcopy(base)
        tampered["years"]["2026"]["closed_weekdays"] = ["2026-01-01"]
        with self.assertRaisesRegex(ValueError, "conflict for baseline year 2026"):
            calendar_branch.merge_calendars(base, tampered)

        # Reject remote-only year without dual-exchange verification_sources
        unverified = copy.deepcopy(base)
        unverified["years"][future_year] = _synthetic_year_entry(
            int(future_year), future_closed, with_verification=False
        )
        with self.assertRaisesRegex(ValueError, "verification_sources"):
            calendar_branch.merge_calendars(base, unverified)

    def test_read_pins_commit_handles_404_and_fails_closed_on_other_errors(self):
        cal = _base_calendar()

        def ok_api(repo, endpoint, method="GET", body=None):
            if endpoint == "git/ref/heads/calendar":
                return {"object": {"sha": "pinned-sha"}}
            self.assertEqual(endpoint, "contents/update-calendar.json?ref=pinned-sha")
            return {
                "encoding": "base64",
                "content": base64.b64encode(json.dumps(cal).encode("utf-8")).decode("ascii"),
            }

        with patch.object(calendar_branch.data_branch, "api", side_effect=ok_api):
            self.assertEqual(calendar_branch.read("repo"), ("pinned-sha", cal))

        with patch.object(
            calendar_branch.data_branch,
            "api",
            side_effect=RuntimeError("GitHub GET git/ref/heads/calendar: gh: Not Found (HTTP 404)"),
        ):
            self.assertEqual(calendar_branch.read("repo"), (None, None))

        with patch.object(
            calendar_branch.data_branch,
            "api",
            side_effect=RuntimeError("GitHub GET git/ref/heads/calendar: gh: Bad credentials (HTTP 401)"),
        ):
            with self.assertRaisesRegex(RuntimeError, "HTTP 401"):
                calendar_branch.read("repo")

    def test_commit_creates_single_file_nonforce_and_enforces_cas(self):
        cal = _base_calendar()
        calls = []

        def update_api(repo, endpoint, method="GET", body=None):
            calls.append((endpoint, method, body))
            if endpoint == "git/ref/heads/calendar":
                return {"object": {"sha": "parent-sha"}}
            if endpoint == "git/trees":
                return {"sha": "tree-sha"}
            if endpoint == "git/commits":
                return {"sha": "new-commit-sha"}
            if endpoint == "git/refs/heads/calendar":
                return {"object": {"sha": "new-commit-sha"}}
            raise AssertionError(endpoint)

        with (
            patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}),
            patch.object(calendar_branch.data_branch, "api", side_effect=update_api),
        ):
            sha = calendar_branch.commit("repo", "parent-sha", cal, "chore(calendar): test")
        self.assertEqual(sha, "new-commit-sha")
        tree = next(body for ep, _, body in calls if ep == "git/trees")
        self.assertEqual([e["path"] for e in tree["tree"]], ["update-calendar.json"])
        self.assertNotIn("base_tree", tree)
        commit_body = next(body for ep, _, body in calls if ep == "git/commits")
        self.assertEqual(commit_body["author"]["name"], "github-actions[bot]")
        self.assertEqual(commit_body["committer"], commit_body["author"])
        self.assertEqual(calls[-1], ("git/refs/heads/calendar", "PATCH", {"sha": "new-commit-sha", "force": False}))

        # Stale parent rejected before writing any Git objects
        with patch.object(
            calendar_branch.data_branch, "api", return_value={"object": {"sha": "newer-sha"}}
        ) as api:
            with self.assertRaisesRegex(ValueError, "changed"):
                calendar_branch.commit("repo", "old-sha", cal, "stale")
            self.assertEqual(api.call_count, 1)

        # Unparented commit rejected if branch already exists
        with patch.object(
            calendar_branch.data_branch, "api", return_value={"object": {"sha": "existing-sha"}}
        ) as api:
            with self.assertRaisesRegex(ValueError, "already exists"):
                calendar_branch.commit("repo", None, cal, "duplicate root")
            self.assertEqual(api.call_count, 1)

        # Initial orphan branch creation works when ref is 404
        init_calls = []

        def init_api(repo, endpoint, method="GET", body=None):
            init_calls.append((endpoint, method, body))
            if endpoint == "git/ref/heads/calendar":
                raise RuntimeError("GitHub GET git/ref/heads/calendar: gh: Not Found (HTTP 404)")
            if endpoint == "git/trees":
                return {"sha": "tree-sha"}
            if endpoint == "git/commits":
                return {"sha": "root-sha"}
            if endpoint == "git/refs":
                return {"ref": "refs/heads/calendar"}
            raise AssertionError(endpoint)

        with patch.object(calendar_branch.data_branch, "api", side_effect=init_api):
            self.assertEqual(calendar_branch.commit("repo", None, cal, "seed"), "root-sha")
        self.assertEqual(
            init_calls[-1],
            ("git/refs", "POST", {"ref": "refs/heads/calendar", "sha": "root-sha"}),
        )

        # Transient PATCH EOF on calendar branch recovers cleanly via readback.
        readback_calls = []

        def transient_patch_api(repo, endpoint, method="GET", body=None):
            readback_calls.append((method, endpoint))
            if endpoint == "git/ref/heads/calendar":
                sha_now = "parent-sha" if len(readback_calls) == 1 else "new-commit-sha"
                return {"object": {"sha": sha_now}}
            if endpoint == "git/trees":
                return {"sha": "tree-sha"}
            if endpoint == "git/commits":
                return {"sha": "new-commit-sha"}
            if endpoint == "git/refs/heads/calendar" and method == "PATCH":
                raise RuntimeError("GitHub PATCH git/refs/heads/calendar: unexpected end of JSON input")
            raise AssertionError((method, endpoint))

        with patch.object(calendar_branch.data_branch, "api", side_effect=transient_patch_api):
            self.assertEqual(
                calendar_branch.commit("repo", "parent-sha", cal, "chore(calendar): recover"),
                "new-commit-sha",
            )
        self.assertEqual(readback_calls[-2:], [("PATCH", "git/refs/heads/calendar"), ("GET", "git/ref/heads/calendar")])

    def test_materialize_and_env_override_drive_schedule_and_incremental_inputs(self):
        base = _base_calendar()
        future_year = 2028
        overlay = copy.deepcopy(base)
        overlay["years"][str(future_year)] = _synthetic_year_entry(
            future_year, ["2028-01-03"]
        )

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "calendar.json"
            with patch.object(calendar_branch, "read", return_value=("remote-sha", overlay)):
                meta = calendar_branch.materialize("repo", out)
            self.assertEqual(meta["parent"], "remote-sha")
            self.assertIn("2028", meta["years"])

            with patch.dict(os.environ, {update_schedule.CALENDAR_ENV: str(out)}):
                decision = update_schedule.decide(datetime(2028, 1, 4, 18, 45, tzinfo=CHINA))
                self.assertEqual(decision["target_through"], "2028-01-04")
                self.assertEqual(
                    incremental_inputs.trading_dates("2028-01-03", "2028-01-05"),
                    ["2028-01-04", "2028-01-05"],
                )
                self.assertIn("2028-01-03", incremental_inputs.closed_weekdays_for_range(2028, 2028))

                # Explicit patch of update_schedule.CALENDAR still wins for isolated unit tests
                empty_path = Path(tmp) / "empty.json"
                empty_path.write_text(json.dumps({"schema": 1, "years": {}}), encoding="utf-8")
                with patch.object(update_schedule, "CALENDAR", empty_path):
                    with self.assertRaisesRegex(ValueError, "2028"):
                        update_schedule.decide(datetime(2028, 1, 4, 18, 45, tzinfo=CHINA))

            # Offline materialize never calls GitHub API
            offline_out = Path(tmp) / "offline-calendar.json"
            with patch.object(calendar_branch, "read", side_effect=AssertionError("offline")):
                offline_meta = calendar_branch.materialize("repo", offline_out, offline=True)
            self.assertEqual(offline_meta["parent"], "")
            self.assertNotIn("2028", offline_meta["years"])

    def test_runner_handoff_verifies_calendar_sha256_integrity(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp) / "work"
            work.mkdir()
            rules = Path(tmp) / "rules.json"
            rules.write_text('{"schema": 1}', encoding="utf-8")
            cal_file = work / "calendar.json"
            cal_bytes = (ROOT / "config/update-calendar.json").read_bytes()
            cal_file.write_bytes(cal_bytes)
            baseline = work / "baseline.fmeta.zst"
            baseline.write_bytes(b"archive-bytes")
            manifest = {"size": len(b"archive-bytes"), "sha256": runner.digest(b"archive-bytes")}
            session = {
                "schema": 1,
                "repo": "repo",
                "run_id": "99",
                "run_attempt": "1",
                "source_commit": "abc",
                "offline_smoke": True,
                "deadline": "2026-11-02T20:00:00+08:00",
                "rules_sha256": runner.digest(rules.read_bytes()),
                "calendar_sha256": runner.digest(cal_bytes),
                "parent": "p",
                "manifest": manifest,
                "started": {},
                "days": ["2026-11-02"],
            }
            runner.write(work / "session.json", session)
            args = type("Args", (), {
                "repo": "repo",
                "work_dir": work,
                "rules": rules,
                "offline_smoke": True,
            })()
            env = {
                "GITHUB_RUN_ID": "99",
                "GITHUB_RUN_ATTEMPT": "1",
                "GITHUB_SHA": "abc",
                update_schedule.CALENDAR_ENV: str(cal_file),
            }
            with patch.dict(os.environ, env):
                loaded = runner.load(args)
                self.assertEqual(loaded["calendar_sha256"], runner.digest(cal_bytes))

                cal_file.write_bytes(cal_bytes + b" ")
                with self.assertRaisesRegex(ValueError, "calendar was modified"):
                    runner.load(args)


if __name__ == "__main__":
    unittest.main()
