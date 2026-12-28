import contextlib
import copy
from datetime import datetime
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import update_admission as admission
import update_official
from test_data_branch import snapshot


def at(value):
    return datetime.fromisoformat(value + "+08:00")


class AdmissionTests(unittest.TestCase):
    def setUp(self):
        self.manifest, self.state = snapshot()
        self.read = patch.object(
            admission.branch, "read", return_value=("commit", self.manifest, self.state)
        ).start()
        self.ci = patch.object(
            admission, "verified_ci", return_value="https://github.com/full-ci"
        ).start()
        self.write = patch.object(
            admission.branch,
            "commit",
            side_effect=AssertionError("admission is read-only"),
        ).start()
        self.addCleanup(patch.stopall)

    def test_missing_calendar_fails_closed_even_on_weekend(self):
        with tempfile.TemporaryDirectory() as temp:
            calendar = Path(temp) / "calendar.json"
            calendar.write_text(json.dumps({"schema": 1, "years": {}}), encoding="utf-8")
            with patch.object(admission.schedule, "CALENDAR", calendar):
                with self.assertRaisesRegex(ValueError, "2027"):
                    admission.assess("repo", at("2027-01-03T18:35"))
        self.read.assert_not_called()
        self.ci.assert_not_called()

    def test_weekend_and_daytime_skip_before_ci_when_already_checked(self):
        for value in ("2026-11-01T18:35", "2026-11-02T08:07", "2026-11-02T12:47"):
            for force in (False, True):
                with self.subTest(value=value, force=force):
                    result = admission.assess("repo", at(value), force_retry=force)
                    self.assertTrue(result["ok"])
                    self.assertFalse(result["should_update"])
                    self.assertEqual(result["reason"], "already_checked")
                    self.assertEqual(result["target_through"], "2026-10-30")
        self.ci.assert_not_called()
        self.write.assert_not_called()

    def test_anytime_catchup_admits_when_behind_checkpoint(self):
        for value, checked, expected_target in (
            ("2026-11-03T18:35", "2026-10-30", "2026-11-03"),
            ("2026-09-30T18:45", "2026-09-29", "2026-09-30"),
            ("2026-11-07T14:00", "2026-11-05", "2026-11-06"),
            ("2026-12-14T04:17", "2026-12-10", "2026-12-11"),
        ):
            with self.subTest(value=value):
                self.state["checked_through"] = {
                    e: checked for e in admission.branch.EXCHANGES
                }
                result = admission.assess("repo", at(value))
                self.assertTrue(result["should_update"])
                self.assertTrue(result["ok"])
                self.assertEqual(result["slot"], f"{expected_target}:a1")
                self.assertEqual(result["attempt_number"], 1)
                self.assertEqual(result["target_through"], expected_target)
                self.assertEqual(result["reason"], "catchup_admitted")
        self.write.assert_not_called()

    def test_no_change_success_skips_later_wakes_before_ci_or_installation(self):
        self.state["checked_through"] = {
            e: "2026-11-03" for e in admission.branch.EXCHANGES
        }
        self.state["last_attempt"] = {
            "slot": "2026-11-03:a1",
            "status": "unchanged",
        }
        before = copy.deepcopy(self.state)
        result = admission.assess("repo", at("2026-11-03T19:20"))
        self.assertEqual(result["reason"], "already_checked")
        self.assertTrue(result["ok"])
        self.assertFalse(result["should_update"])
        self.ci.assert_not_called()
        self.assertEqual(self.state, before)

    def test_failed_or_interrupted_attempt_within_cooldown_is_red_before_ci(self):
        for status in ("failed", "running"):
            with self.subTest(status=status):
                self.state["last_attempt"] = {
                    "slot": "2026-11-03:a1",
                    "target_through": "2026-11-03",
                    "attempt_number": 1,
                    "started_at": "2026-11-03T18:50:00+08:00",
                    "finished_at": "2026-11-03T18:52:00+08:00" if status == "failed" else None,
                    "status": status,
                }
                result = admission.assess("repo", at("2026-11-03T19:05"))
                self.assertFalse(result["should_update"])
                self.assertFalse(result["ok"])
                self.assertEqual(result["reason"], "cooldown_active")
                self.assertIn("retry_after", result)
                self.assertGreater(result["cooldown_remaining_seconds"], 0)
        self.ci.assert_not_called()

    def test_failed_attempt_retries_automatically_after_cooldown_until_cap(self):
        self.state["last_attempt"] = {
            "slot": "2026-11-03:a1",
            "target_through": "2026-11-03",
            "attempt_number": 1,
            "started_at": "2026-11-03T18:50:00+08:00",
            "finished_at": "2026-11-03T18:57:27+08:00",
            "status": "failed",
        }
        retried = admission.assess("repo", at("2026-11-03T19:25"))
        self.assertTrue(retried["should_update"])
        self.assertTrue(retried["ok"])
        self.assertEqual(retried["slot"], "2026-11-03:a2")
        self.assertEqual(retried["attempt_number"], 2)

        self.ci.reset_mock()
        self.state["last_attempt"] = {
            "slot": "2026-11-03:a3",
            "target_through": "2026-11-03",
            "attempt_number": 3,
            "started_at": "2026-11-03T18:00:00+08:00",
            "finished_at": "2026-11-03T18:05:00+08:00",
            "status": "failed",
        }
        exhausted = admission.assess("repo", at("2026-11-03T19:25"))
        self.assertFalse(exhausted["should_update"])
        self.assertFalse(exhausted["ok"])
        self.assertEqual(exhausted["reason"], "retry_budget_exhausted")
        self.assertEqual(exhausted["max_attempts"], 3)
        self.ci.assert_not_called()

        forced = admission.assess("repo", at("2026-11-03T19:25"), force_retry=True)
        self.assertTrue(forced["should_update"])
        self.assertTrue(forced["ok"])
        self.assertTrue(forced["force_retry"])
        self.assertEqual(forced["slot"], "2026-11-03:a4")
        self.assertEqual(forced["attempt_number"], 4)

    def test_missing_full_ci_blocks_collection_without_reserving_slot(self):
        self.ci.return_value = None
        result = admission.assess("repo", at("2026-11-03T18:35"))
        self.assertFalse(result["ok"])
        self.assertFalse(result["should_update"])
        self.assertEqual(result["reason"], "ci_not_verified")
        self.assertIsNone(self.state["last_attempt"])
        self.write.assert_not_called()

    def test_health_only_checks_20_10_cutoff_and_stays_read_only(self):
        for value, target in (
            ("2026-11-02T12:47", "2026-10-30"),
            ("2026-11-03T04:30", "2026-11-02"),
            ("2026-11-03T13:38", "2026-11-02"),
            ("2026-11-03T18:35", "2026-11-02"),
            ("2026-11-03T20:09", "2026-11-02"),
            ("2026-11-03T20:17", "2026-11-03"),
        ):
            with self.subTest(value=value):
                result = admission.assess("repo", at(value), health_only=True)
                self.assertFalse(result["should_update"])
                self.assertEqual(result["mode"], "health_only")
                self.assertEqual(result["target_through"], target)
                self.assertEqual(result["ok"], target == "2026-10-30")
                if not result["ok"]:
                    self.assertEqual(result["reason"], "missed_update")
        self.ci.assert_not_called()

    def test_ordinary_monday_morning_health_only_needs_only_friday_checkpoint(self):
        result = admission.assess("repo", at("2026-11-02T08:07"), health_only=True)
        self.assertTrue(result["ok"])
        self.assertFalse(result["should_update"])
        self.assertEqual(result["target_through"], "2026-10-30")
        self.ci.assert_not_called()

    def test_explicit_postcheck_catches_setup_crossing_window(self):
        self.state["last_attempt"] = {
            "slot": "2026-11-03:a1",
            "target_through": "2026-11-03",
            "attempt_number": 1,
            "started_at": "2026-11-03T18:50:00+08:00",
            "finished_at": "2026-11-03T18:52:00+08:00",
            "status": "failed",
        }
        args = type(
            "Args", (), {"republish_current": False, "repo": "repo", "force_retry": False}
        )()
        gate = {
            "should_update": True,
            "slot": "catchup",
            "target_through": "2026-11-03",
            "evaluated_at": "2026-11-03T19:05:00+08:00",
        }
        with patch.object(update_official, "scheduled_decision", return_value=gate):
            skipped = update_official.update(args)
        self.assertFalse(skipped["publish"])
        self.assertEqual(skipped["reason"], "cooldown_active")
        self.assertEqual(set(self.state["checked_through"].values()), {"2026-10-30"})
        result = admission.verify_through("repo", "2026-11-03")
        self.assertFalse(result["ok"])
        self.assertEqual(result["reason"], "missed_update")
        self.ci.assert_not_called()

    def test_successful_postcheck_does_not_require_changed_archive_or_timestamp(self):
        self.state["checked_through"] = {
            e: "2026-11-03" for e in admission.branch.EXCHANGES
        }
        result = admission.verify_through("repo", "2026-11-03")
        self.assertTrue(result["ok"])
        self.ci.assert_not_called()
        self.write.assert_not_called()

    def test_invalid_postcheck_target_is_rejected_before_state_read(self):
        for value in ("", "2026-13-01", "20261103"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                admission.verify_through("repo", value)
        self.read.assert_not_called()

    def test_failed_check_exits_nonzero_and_emits_reviewable_outputs(self):
        result = admission.assess("repo", at("2026-11-03T20:17"), health_only=True)
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / "output"
            summary = Path(temp) / "summary"
            with (
                patch.object(
                    sys, "argv", ["admission", "--github-output", str(output)]
                ),
                patch.object(admission, "assess", return_value=result),
                patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}),
                contextlib.redirect_stdout(io.StringIO()) as stream,
                self.assertRaises(SystemExit) as error,
            ):
                admission.main()
            self.assertEqual(error.exception.code, 1)
            self.assertIn("should_update=false", output.read_text())
            self.assertIn("target_through=2026-11-03", output.read_text())
            self.assertIn("missed_update", summary.read_text())
            self.assertIn("::error::", stream.getvalue())

    def test_explicit_republish_does_not_claim_freshness_or_read_state(self):
        with (
            patch.object(sys, "argv", ["admission", "--republish-current"]),
            patch.dict(os.environ, {}, clear=True),
            contextlib.redirect_stdout(io.StringIO()) as stream,
        ):
            admission.main()
        self.assertEqual(
            json.loads(stream.getvalue())["reason"], "explicit_publication_verification"
        )
        self.read.assert_not_called()
        self.ci.assert_not_called()

    def test_resolve_mode_enforces_one_of_four_and_force_retry_scope(self):
        # force_retry is only allowed in normal mode
        for flag in ("republish_current", "offline_smoke", "health_only"):
            with self.subTest(flag=flag):
                bad_force = admission.resolve_mode(
                    "repo",
                    now=at("2026-11-03T18:35"),
                    force_retry=True,
                    **({flag: True}),
                )
                self.assertFalse(bad_force["ok"])
                self.assertEqual(bad_force["reason"], "unexpected_force_retry")

        # Conflicting mode flags
        for pair in (
            {"republish_current": True, "offline_smoke": True},
            {"offline_smoke": True, "health_only": True},
        ):
            with self.subTest(pair=pair):
                conflict = admission.resolve_mode(
                    "repo",
                    now=at("2026-11-03T18:35"),
                    **pair,
                )
                self.assertFalse(conflict["ok"])
                self.assertEqual(conflict["reason"], "conflicting_modes")

        # Valid routing across all four modes
        smoke = admission.resolve_mode("repo", offline_smoke=True)
        self.assertTrue(smoke["ok"])
        self.assertTrue(smoke["should_update"])
        self.assertEqual(smoke["mode"], "offline_smoke")

        republish = admission.resolve_mode("repo", republish_current=True)
        self.assertTrue(republish["ok"])
        self.assertFalse(republish["should_update"])
        self.assertEqual(republish["mode"], "republish_current")

        health = admission.resolve_mode(
            "repo", now=at("2026-11-02T08:07"), health_only=True
        )
        self.assertTrue(health["ok"])
        self.assertFalse(health["should_update"])
        self.assertEqual(health["mode"], "health_only")

        normal = admission.resolve_mode("repo", now=at("2026-11-03T18:35"))
        self.assertTrue(normal["ok"])
        self.assertTrue(normal["should_update"])
        self.assertEqual(normal["mode"], "normal")
        self.write.assert_not_called()

        # emit writes mode=<mode>\n into --github-output
        for result in (smoke, republish, health, normal):
            with self.subTest(mode=result["mode"]):
                with tempfile.TemporaryDirectory() as temp:
                    out = Path(temp) / "gh-out"
                    with contextlib.redirect_stdout(io.StringIO()):
                        admission.emit(result, out)
                    self.assertIn(f"mode={result['mode']}\n", out.read_text())


class FullCiTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "test@example.com")
        self.git("config", "user.name", "test")
        self.addCleanup(patch.stopall)
        patch.object(admission, "ROOT", self.root).start()

    def git(self, *args):
        return subprocess.run(
            ["git", "-C", str(self.root), *args],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()

    def commit(self, path, content):
        (self.root / path).write_text(content)
        self.git("add", path)
        self.git("commit", "-qm", "fixture")
        return self.git("rev-parse", "HEAD")

    def verify(self, runs, jobs):
        def api(repo, endpoint, method="GET", body=None):
            self.assertEqual(repo, "repo")
            self.assertEqual(method, "GET")
            self.assertIsNone(body)
            if endpoint.startswith("actions/workflows/ci.yml/runs?"):
                self.assertIn("event=push", endpoint)
                self.assertIn("branch=main", endpoint)
                self.assertIn("status=success", endpoint)
                return {"workflow_runs": runs}
            return {"jobs": jobs[int(endpoint.split("/")[2])]}

        with patch.object(admission.branch, "api", side_effect=api):
            return admission.verified_ci("repo")

    @staticmethod
    def run_entry(sha, run_id):
        return {
            "head_sha": sha,
            "id": run_id,
            "html_url": f"https://github.com/ci/{run_id}",
        }

    def test_successful_code_ci_with_identical_head(self):
        sha = self.commit("runtime.py", "approved")
        self.assertEqual(
            self.verify(
                [self.run_entry(sha, 1)],
                {1: [{"name": "code", "conclusion": "success"}]},
            ),
            "https://github.com/ci/1",
        )

    def test_docs_only_push_reuses_previous_full_code_ci(self):
        code = self.commit("runtime.py", "approved")
        docs = self.commit("README.md", "documentation")
        runs = [self.run_entry(docs, 2), self.run_entry(code, 1)]
        jobs = {
            2: [{"name": "code", "conclusion": "skipped"}],
            1: [{"name": "code", "conclusion": "success"}],
        }
        self.assertEqual(self.verify(runs, jobs), "https://github.com/ci/1")

    def test_green_docs_ci_cannot_hide_unverified_code(self):
        code = self.commit("runtime.py", "approved")
        self.commit("runtime.py", "unchecked change")
        docs = self.commit("README.md", "documentation")
        runs = [self.run_entry(docs, 2), self.run_entry(code, 1)]
        jobs = {
            2: [{"name": "code", "conclusion": "skipped"}],
            1: [{"name": "code", "conclusion": "success"}],
        }
        self.assertIsNone(self.verify(runs, jobs))

    def test_unrelated_ci_commit_is_not_trusted(self):
        self.commit("runtime.py", "approved")
        tree = self.git("rev-parse", "HEAD^{tree}")
        unrelated = self.git("commit-tree", tree, "-m", "unrelated root")
        self.assertIsNone(self.verify([self.run_entry(unrelated, 1)], {}))

    def test_failed_or_missing_code_job_is_not_trusted(self):
        sha = self.commit("runtime.py", "approved")
        for jobs in (
            [],
            [{"name": "code", "conclusion": "failure"}],
            [{"name": "documentation", "conclusion": "success"}],
        ):
            with self.subTest(jobs=jobs):
                self.assertIsNone(self.verify([self.run_entry(sha, 1)], {1: jobs}))


if __name__ == "__main__":
    unittest.main()
