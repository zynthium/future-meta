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
            "finished_at": "2026-11-03T18:52:00+08:00",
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
        args = type("Args", (), {"republish_current": False})()
        with patch.object(
            update_official,
            "scheduled_decision",
            return_value={"should_update": False, "reason": "outside_access_window"},
        ):
            skipped = update_official.update(args)
        self.assertFalse(skipped["publish"])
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

    def test_resolve_mode_enforces_one_of_six_and_migration_gates(self):
        with (
            patch.object(admission.branch, "read_locked_v4_for_migration") as locked,
            patch.object(admission.branch, "inspect_cutover_state") as inspect_cutover,
        ):
            locked.return_value = ("1" * 40, {"schema_version": 4}, self.state)
            inspect_cutover.return_value = (
                "ready_v4",
                "1" * 40,
                {"schema_version": 4},
                self.state,
            )

            # force_retry is only allowed in normal mode
            for flag in (
                "republish_current",
                "offline_smoke",
                "health_only",
                "stage_schema5_candidate",
            ):
                with self.subTest(flag=flag):
                    bad_force = admission.resolve_mode(
                        "repo",
                        now=at("2026-11-03T18:35"),
                        force_retry=True,
                        ref="refs/heads/main",
                        **({flag: True}),
                    )
                    self.assertFalse(bad_force["ok"])
                    self.assertEqual(bad_force["reason"], "unexpected_force_retry")

            # Conflicting boolean flags
            conflict = admission.resolve_mode(
                "repo",
                stage_schema5_candidate=True,
                migrate_schema5=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                ref="refs/heads/main",
            )
            self.assertFalse(conflict["ok"])
            self.assertEqual(conflict["reason"], "conflicting_modes")

            # Stray migration inputs in normal/other modes
            stray = admission.resolve_mode(
                "repo",
                republish_current=True,
                expected_data_commit="1" * 40,
                ref="refs/heads/main",
            )
            self.assertFalse(stray["ok"])
            self.assertEqual(stray["reason"], "unexpected_migration_inputs")

            # Non-main branch ref rejected for migration
            non_main = admission.resolve_mode(
                "repo",
                stage_schema5_candidate=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                ref="refs/heads/feat",
            )
            self.assertFalse(non_main["ok"])
            self.assertEqual(non_main["reason"], "migration_requires_main_ref")

            # Migration bypasses weekend early-return and requires verified_ci
            self.ci.return_value = None
            no_ci = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                stage_schema5_candidate=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                ref="refs/heads/main",
            )
            self.assertFalse(no_ci["ok"])
            self.assertEqual(no_ci["reason"], "ci_not_verified")
            locked.assert_not_called()

            # Valid candidate staging & cutover admission on weekend
            self.ci.return_value = "https://github.com/full-ci"
            staged = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                stage_schema5_candidate=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                ref="refs/heads/main",
            )
            self.assertTrue(staged["ok"])
            self.assertFalse(staged["should_update"])
            self.assertEqual(staged["mode"], "stage_schema5_candidate")
            self.assertEqual(staged["reason"], "stage_schema5_candidate_admitted")

            cutover = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                migrate_schema5=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                candidate_release_tag="data-20261210T105043Z-bbbbbbbbbbbb",
                candidate_v5_sha256="b" * 64,
                ref="refs/heads/main",
            )
            self.assertTrue(cutover["ok"])
            self.assertFalse(cutover["should_update"])
            self.assertEqual(cutover["mode"], "migrate_schema5")
            self.assertEqual(cutover["reason"], "migrate_schema5_admitted")
            self.assertEqual(cutover["sdk_version"], "0.10.0")
            self.read.assert_not_called()
            self.write.assert_not_called()

            for ver in ("0.10.0", "1.0.0"):
                with self.subTest(ver=ver):
                    explicit = admission.resolve_mode(
                        "repo",
                        now=at("2027-01-03T18:35"),
                        migrate_schema5=True,
                        expected_data_commit="1" * 40,
                        expected_v4_sha256="a" * 64,
                        candidate_release_tag="data-20261210T105043Z-bbbbbbbbbbbb",
                        candidate_v5_sha256="b" * 64,
                        sdk_version=ver,
                        ref="refs/heads/main",
                    )
                    self.assertTrue(explicit["ok"])
                    self.assertEqual(explicit["sdk_version"], ver)

            for bad_ver in ("0.9.1", "v0.10.0", "0.010.0"):
                with self.subTest(bad_ver=bad_ver):
                    bad_sdk = admission.resolve_mode(
                        "repo",
                        now=at("2027-01-03T18:35"),
                        migrate_schema5=True,
                        expected_data_commit="1" * 40,
                        expected_v4_sha256="a" * 64,
                        candidate_release_tag="data-20261210T105043Z-bbbbbbbbbbbb",
                        candidate_v5_sha256="b" * 64,
                        sdk_version=bad_ver,
                        ref="refs/heads/main",
                    )
                    self.assertFalse(bad_sdk["ok"])
                    self.assertEqual(bad_sdk["reason"], "invalid_migration_inputs")

            stray_stage = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                stage_schema5_candidate=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                sdk_version="0.10.0",
                ref="refs/heads/main",
            )
            self.assertFalse(stray_stage["ok"])
            self.assertEqual(stray_stage["reason"], "unexpected_migration_inputs")

            stray_repub = admission.resolve_mode(
                "repo",
                republish_current=True,
                sdk_version="0.10.0",
                ref="refs/heads/main",
            )
            self.assertFalse(stray_repub["ok"])
            self.assertEqual(stray_repub["reason"], "unexpected_migration_inputs")

            # Ready v4 matching current release is rejected even via inspect_cutover_state
            same_release = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                migrate_schema5=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                candidate_release_tag=self.state["current_release"],
                candidate_v5_sha256="b" * 64,
                ref="refs/heads/main",
            )
            self.assertFalse(same_release["ok"])
            self.assertEqual(same_release["reason"], "candidate_matches_current_release")

            # Readback-only resume admitted for migrate_schema5, rejected for stage_schema5_candidate
            inspect_cutover.return_value = (
                "already_target_v5",
                "2" * 40,
                {"schema_version": 5, "sha256": "b" * 64},
                dict(
                    self.state,
                    archive_sha256="b" * 64,
                    current_release="data-20261210T105043Z-bbbbbbbbbbbb",
                    previous_release=self.state["current_release"],
                ),
            )
            resume = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                migrate_schema5=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                candidate_release_tag="data-20261210T105043Z-bbbbbbbbbbbb",
                candidate_v5_sha256="b" * 64,
                ref="refs/heads/main",
            )
            self.assertTrue(resume["ok"])
            self.assertFalse(resume["should_update"])
            self.assertEqual(resume["reason"], "migrate_schema5_readback_resume")
            self.assertEqual(resume["data_commit"], "2" * 40)

            locked.side_effect = ValueError("Unsupported publication schema")
            stage_after_v5 = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                stage_schema5_candidate=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                ref="refs/heads/main",
            )
            self.assertFalse(stage_after_v5["ok"])
            self.assertEqual(stage_after_v5["reason"], "baseline_mismatch")

            inspect_cutover.side_effect = ValueError("Locked data commit drifted")
            cutover_drifted = admission.resolve_mode(
                "repo",
                now=at("2027-01-03T18:35"),
                migrate_schema5=True,
                expected_data_commit="1" * 40,
                expected_v4_sha256="a" * 64,
                candidate_release_tag="data-20261210T105043Z-bbbbbbbbbbbb",
                candidate_v5_sha256="b" * 64,
                ref="refs/heads/main",
            )
            self.assertFalse(cutover_drifted["ok"])
            self.assertEqual(cutover_drifted["reason"], "baseline_mismatch")

            # emit writes mode output
            with tempfile.TemporaryDirectory() as temp:
                out = Path(temp) / "gh-out"
                with contextlib.redirect_stdout(io.StringIO()):
                    admission.emit(cutover, out)
                self.assertIn("mode=migrate_schema5\n", out.read_text())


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
