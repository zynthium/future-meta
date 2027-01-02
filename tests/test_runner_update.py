import copy
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
import shutil
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import data_branch as branch
import runner_update as runner
import update_official as update
from test_data_branch import snapshot


class RunnerUpdateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.work = Path(self.temp.name) / "work"
        self.rules = Path(self.temp.name) / "rules.json"
        self.rules.write_text('{"schema":1}')
        self.args = SimpleNamespace(repo="repo", work_dir=self.work, rules=self.rules,
                                    offline_smoke=False, runner="ubuntu-latest", phase="prepare")
        self.env = patch.dict(os.environ, {"GITHUB_RUN_ID": "20", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_SHA": "code"})
        self.env.start()
        self.addCleanup(self.env.stop)

    def test_github_outputs_never_include_multiline_transport_errors(self):
        output = Path(self.temp.name) / "github-output"
        with patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}):
            runner.emit({"needs_backup": True, "error": "navigation failed\ncomplete=true"})
        self.assertEqual(output.read_text(), "needs_backup=true\n")

    def test_offline_smoke_cannot_fall_through_to_legacy_online_cli(self):
        for flags in (("--offline-smoke",), ("--republish-current", "--offline-smoke")):
            with self.subTest(flags=flags), patch.object(sys, "argv", ["update_official.py", "--work-dir", str(self.work), *flags]), patch.object(update, "update") as online:
                with self.assertRaises(SystemExit):
                    update.main()
                online.assert_not_called()

    def test_offline_flag_is_also_rejected_by_direct_legacy_entrypoint(self):
        self.args.offline_smoke = True
        self.args.republish_current = False
        with patch.object(branch, "read") as read:
            with self.assertRaisesRegex(ValueError, "offline"):
                update.update(self.args)
        read.assert_not_called()

    def test_outside_window_does_not_read_or_write_production(self):
        with patch.object(update, "scheduled_decision", side_effect=ValueError("missing_calendar")), patch.object(branch, "read") as read, patch.object(branch, "commit") as commit:
            with self.assertRaisesRegex(ValueError, "missing_calendar"):
                runner.prepare(self.args)
        read.assert_not_called()
        commit.assert_not_called()

    def test_cooldown_and_retry_budget_block_without_download_unless_forced(self):
        manifest, state = snapshot()
        gate = {"should_update": True, "slot": "catchup", "target_through": "2026-11-02", "evaluated_at": "2026-11-02T19:00:00+08:00"}
        running_state = branch.begin_attempt(state, "2026-11-02:a1", "2026-11-02T10:45:00Z", "url", "old", target_through="2026-11-02", attempt_number=1)
        with patch.object(update, "scheduled_decision", return_value=gate), patch.object(branch, "read", return_value=("parent", manifest, running_state)), patch.object(branch, "commit") as commit, patch.object(update.publish_data, "download_asset") as download:
            result = runner.prepare(self.args)
        self.assertFalse(result["prepared"])
        self.assertEqual(result["reason"], "cooldown_active")
        commit.assert_not_called()
        download.assert_not_called()

        exhausted = branch.begin_attempt(state, "2026-11-02:a3", "2026-11-02T09:00:00Z", "url", "old", target_through="2026-11-02", attempt_number=3)
        exhausted = branch.finish_attempt(exhausted, "failed", "2026-11-02T09:05:00Z", error="boom")
        with patch.object(update, "scheduled_decision", return_value=gate), patch.object(branch, "read", return_value=("parent", manifest, exhausted)), patch.object(branch, "commit") as commit, patch.object(update.publish_data, "download_asset") as download:
            result = runner.prepare(self.args)
        self.assertFalse(result["prepared"])
        self.assertEqual(result["reason"], "retry_budget_exhausted")
        commit.assert_not_called()
        download.assert_not_called()

        # force_retry still skips if already_checked, and retries if behind
        self.args.force_retry = True
        caught_up = copy.deepcopy(exhausted)
        caught_up["checked_through"] = {e: "2026-11-02" for e in branch.EXCHANGES}
        with patch.object(update, "scheduled_decision", return_value=gate), patch.object(branch, "read", return_value=("parent", manifest, caught_up)), patch.object(branch, "commit") as commit, patch.object(update.publish_data, "download_asset") as download:
            skipped = runner.prepare(self.args)
        self.assertFalse(skipped["prepared"])
        self.assertEqual(skipped["reason"], "already_checked")
        commit.assert_not_called()
        download.assert_not_called()

        body = b"v5"
        manifest.update(size=len(body), sha256=hashlib.sha256(body).hexdigest())
        exhausted["archive_sha256"] = manifest["sha256"]
        with patch.object(update, "scheduled_decision", return_value=gate), patch.object(branch, "read", return_value=("parent", manifest, exhausted)), patch.object(branch, "commit", return_value="started") as commit, patch.object(update.publish_data, "download_asset", return_value=body):
            retried = runner.prepare(self.args)
        self.assertTrue(retried["prepared"])
        self.assertEqual(commit.call_args.args[3]["last_attempt"]["attempt_number"], 4)
        self.assertEqual(commit.call_args.args[3]["last_attempt"]["slot"], "2026-11-02:a4")

    def test_handoff_window_continuation_and_budget_enforcement(self):
        manifest, state = snapshot()
        body = b"v5 baseline"
        manifest.update(size=len(body), sha256=hashlib.sha256(body).hexdigest())
        state["archive_sha256"] = manifest["sha256"]
        prep_gate = {"should_update": True, "slot": "catchup", "target_through": "2026-11-02", "evaluated_at": "2026-11-02T18:45:00+08:00"}
        prep_utc = "2026-11-02T10:45:00+00:00"
        with patch.object(update, "scheduled_decision", return_value=prep_gate), patch.object(update, "utcnow", return_value=prep_utc), patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(branch, "commit", return_value="started"), patch.object(update.publish_data, "download_asset", return_value=body):
            self.assertTrue(runner.prepare(self.args)["prepared"])
        session = json.loads((self.work / "session.json").read_text())
        self.assertEqual(session["deadline"], "2026-11-02T19:15:00+08:00")

        # 2 minutes later on another runner, check_window=True succeeds with no moving-deadline drift
        cont_gate = {"should_update": True, "slot": "catchup", "target_through": "2026-11-02", "evaluated_at": "2026-11-02T18:47:00+08:00"}
        cont_utc = datetime.fromisoformat("2026-11-02T10:47:00+00:00")
        with patch.object(runner, "now", return_value=cont_utc), patch.object(update, "scheduled_decision", return_value=cont_gate), patch.object(branch, "read", return_value=(session["parent"], manifest, session["started"])):
            loaded = runner.load(self.args, check_window=True)
        self.assertEqual(loaded["days"], ["2026-11-02"])

        # Tampered deadline > 30m access budget fails
        tampered = copy.deepcopy(session)
        tampered["deadline"] = "2026-11-02T19:30:00+08:00"
        runner.write(self.work / "session.json", tampered)
        with patch.object(runner, "now", return_value=cont_utc), patch.object(branch, "read", return_value=(session["parent"], manifest, session["started"])):
            with self.assertRaisesRegex(ValueError, "access budget"):
                runner.load(self.args, check_window=True)

        # Target beyond current official target fails
        over_target = copy.deepcopy(session)
        over_target["days"] = ["2026-11-03"]
        runner.write(self.work / "session.json", over_target)
        with patch.object(runner, "now", return_value=cont_utc), patch.object(update, "scheduled_decision", return_value=cont_gate), patch.object(branch, "read", return_value=(session["parent"], manifest, session["started"])):
            with self.assertRaisesRegex(ValueError, "matching official target"):
                runner.load(self.args, check_window=True)

    def test_orphaned_owned_round_is_failed_without_advancing_checkpoint(self):
        manifest, state = snapshot()
        before = copy.deepcopy(state)
        state = branch.begin_attempt(state, "slot", "2026-11-02T10:45:00Z", "url", "20")
        state["last_attempt"].update(workflow_attempt="1", source_commit="code")
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(branch, "commit") as commit:
            with self.assertRaisesRegex(RuntimeError, "handoff"):
                runner.finalize(self.args)
        failed = commit.call_args.args[3]
        self.assertEqual(failed["last_attempt"]["status"], "failed")
        self.assertEqual(failed["checked_through"], before["checked_through"])
        self.assertEqual(failed["last_success_at"], before["last_success_at"])

    def test_orphan_finalizer_cannot_modify_another_attempt(self):
        manifest, state = snapshot()
        state = branch.begin_attempt(state, "slot", "2026-11-02T10:45:00Z", "url", "another")
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(branch, "commit") as commit:
            with self.assertRaises(RuntimeError):
                runner.finalize(self.args)
        commit.assert_not_called()

    def smoke_snapshot(self):
        manifest, state = snapshot()
        body = b"smoke baseline archive, not parsed or published"
        manifest.update(size=len(body), sha256=hashlib.sha256(body).hexdigest())
        state["archive_sha256"] = manifest["sha256"]
        self.args.offline_smoke = True
        return manifest, state, body

    def test_offline_three_runner_handoff_reuses_success_and_preserves_global_budget(self):
        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(branch, "commit") as commit, patch.object(update.publish_data, "download_asset", return_value=body), patch.object(update.publish_data, "publish") as publish:
            self.assertTrue(runner.prepare(self.args)["prepared"])
            self.args.phase = "primary"
            primary = runner.collect(self.args)
            self.assertTrue(primary["needs_backup"])
            self.assertFalse(primary["complete"])
            backup_dir = Path(self.temp.name) / "another-runner"
            shutil.copytree(self.work, backup_dir)
            self.args.work_dir = backup_dir
            self.args.phase, self.args.runner = "backup", "macos-15-intel"
            backup = runner.collect(self.args)
            self.assertTrue(backup["needs_backup"], backup)
            third_dir = Path(self.temp.name) / "third-runner"
            shutil.copytree(backup_dir, third_dir)
            self.args.work_dir = third_dir
            self.args.phase, self.args.runner = "tertiary", "windows-latest"
            tertiary = runner.collect(self.args)
            self.assertTrue(tertiary["complete"], tertiary)
            result = runner.finalize(self.args)
        self.assertEqual(result["actual_exchange_requests"], 0)
        self.assertEqual(result["cached_file_attempts"], 1)
        self.assertEqual(result["recovered_file_attempts"], 3)
        self.assertEqual(result["recovered_clients"], ["requests", "curl_cffi", "chrome"])
        commit.assert_not_called()
        publish.assert_not_called()

    def test_offline_smoke_with_production_health_uses_third_runner(self):
        manifest, state, body = self.smoke_snapshot()
        state["transport_health"] = {
            "version": 1,
            "buckets": [
                {"host": "shfe.com.cn", "runner": "macos-15-intel", "client": "requests", "success": 103, "failure": 0, "duration_seconds": 73.0},
                {"host": "shfe.com.cn", "runner": "ubuntu-latest", "client": "requests", "success": 10, "failure": 3, "duration_seconds": 25.0},
                {"host": "shfe.com.cn", "runner": "ubuntu-latest", "client": "curl_cffi", "success": 5, "failure": 3, "duration_seconds": 35.0},
            ],
        }
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(branch, "commit") as commit, patch.object(update.publish_data, "download_asset", return_value=body), patch.object(update.publish_data, "publish") as publish:
            self.assertTrue(runner.prepare(self.args)["prepared"])
            self.args.phase = "primary"
            primary = runner.collect(self.args)
            self.assertTrue(primary["needs_backup"])
            backup_dir = Path(self.temp.name) / "another-runner-health"
            shutil.copytree(self.work, backup_dir)
            self.args.work_dir = backup_dir
            self.args.phase, self.args.runner = "backup", "macos-15-intel"
            backup = runner.collect(self.args)
            self.assertTrue(backup["needs_backup"], backup)
            third_dir = Path(self.temp.name) / "third-runner-health"
            shutil.copytree(backup_dir, third_dir)
            self.args.work_dir = third_dir
            self.args.phase, self.args.runner = "tertiary", "windows-latest"
            tertiary = runner.collect(self.args)
            self.assertTrue(tertiary["complete"], tertiary)
            result = runner.finalize(self.args)
        self.assertEqual(result["actual_exchange_requests"], 0)
        self.assertEqual(result["cached_file_attempts"], 1)
        self.assertEqual(result["recovered_file_attempts"], 3)
        self.assertEqual(result["recovered_clients"], ["requests", "curl_cffi", "chrome"])
        commit.assert_not_called()
        publish.assert_not_called()

    def test_handoff_rejects_changed_code_attempt_rules_or_archive(self):
        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(update.publish_data, "download_asset", return_value=body):
            runner.prepare(self.args)
        for field, value in (("GITHUB_SHA", "different"), ("GITHUB_RUN_ID", "different"), ("GITHUB_RUN_ATTEMPT", "2")):
            with self.subTest(field=field), patch.dict(os.environ, {field: value}), self.assertRaisesRegex(ValueError, "handoff"):
                runner.load(self.args)
        self.rules.write_text("different rules")
        with self.assertRaisesRegex(ValueError, "handoff"):
            runner.load(self.args)
        self.rules.write_text('{"schema":1}')
        (self.work / "baseline.fmeta.zst").write_bytes(b"tampered")
        with self.assertRaisesRegex(ValueError, "baseline"):
            runner.load(self.args)

    def test_official_content_error_is_a_business_failure_without_backup_handoff(self):
        from collection_transport import OfficialContentError
        import runner_smoke

        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(update.publish_data, "download_asset", return_value=body):
            runner.prepare(self.args)
        self.args.phase = "primary"
        with patch.object(runner_smoke, "collect", side_effect=OfficialContentError("trade_date mismatch")):
            primary = runner.collect(self.args)
        self.assertFalse(primary["needs_backup"])
        self.assertFalse(primary["complete"])
        self.assertIn("OfficialContentError", primary["error"])
        shutil.copytree(self.work, Path(self.temp.name) / "backup-runner")
        self.args.work_dir = Path(self.temp.name) / "backup-runner"
        self.args.phase, self.args.runner = "backup", "macos-15-intel"
        backup = runner.collect(self.args)
        self.assertFalse(backup["needs_backup"])
        self.assertIn("business validation", backup["error"])

    def test_expired_continuation_and_stage_replay_cannot_request_more_files(self):
        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(update.publish_data, "download_asset", return_value=body):
            runner.prepare(self.args)
        self.args.phase = "primary"
        with patch.object(runner, "now", return_value=datetime.now(timezone.utc) + timedelta(days=1)):
            result = runner.collect(self.args)
        self.assertFalse(result["needs_backup"])
        self.assertIn("window closed", result["error"])
        self.assertFalse((self.work / "transport.json").exists())
        with self.assertRaisesRegex(ValueError, "replay"):
            runner.collect(self.args)

    def test_missing_primary_handoff_cannot_refund_unknown_request_budgets(self):
        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(update.publish_data, "download_asset", return_value=body):
            runner.prepare(self.args)
        self.args.phase, self.args.runner = "backup", "macos-15-intel"
        result = runner.collect(self.args)
        self.assertFalse(result["complete"])
        self.assertIn("primary handoff", result["error"].lower())
        self.assertFalse((self.work / "transport.json").exists())

    def test_explicit_setup_failure_proof_allows_a_fresh_backup(self):
        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(update.publish_data, "download_asset", return_value=body):
            runner.prepare(self.args)
        self.args.phase, self.args.runner = "backup", "macos-15-intel"
        with patch.dict(os.environ, {"SAFE_SETUP_RECOVERY": "true"}), patch("runner_smoke.collect", return_value={"offline_smoke": True, "files": 2}):
            result = runner.collect(self.args)
        self.assertTrue(result["complete"], result)

    def test_entered_primary_without_ledger_cannot_continue_on_a_new_runner(self):
        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(update.publish_data, "download_asset", return_value=body):
            runner.prepare(self.args)
        runner.write(self.work / "stage-primary.json", {"needs_backup": True, "complete": False})
        self.args.phase, self.args.runner = "backup", "macos-15-intel"
        result = runner.collect(self.args)
        self.assertFalse(result["complete"])
        self.assertIn("ledger", result["error"].lower())
        self.assertFalse((self.work / "transport.json").exists())

    def test_third_runner_rejects_business_failure_or_missing_backup_budget(self):
        manifest, state, body = self.smoke_snapshot()
        with patch.object(branch, "read", return_value=("parent", manifest, state)), patch.object(update.publish_data, "download_asset", return_value=body):
            runner.prepare(self.args)
        self.args.phase, self.args.runner = "tertiary", "windows-latest"
        for previous, expected in (
            ({"error": "invalid official date", "needs_backup": False}, "business validation"),
            ({"error": "HTTP 522", "needs_backup": True}, "ledger"),
        ):
            with self.subTest(previous=previous), patch("runner_smoke.collect") as collect:
                (self.work / "stage-tertiary.json").unlink(missing_ok=True)
                runner.write(self.work / "stage-backup.json", previous)
                result = runner.collect(self.args)
                self.assertFalse(result["complete"])
                self.assertFalse(result["needs_backup"])
                self.assertIn(expected, result["error"])
                collect.assert_not_called()

    def production_handoff(self):
        manifest, state, body = self.smoke_snapshot()
        self.args.offline_smoke = False
        started = branch.begin_attempt(state, "2026-11-02:evening", "2026-11-02T10:45:00Z", "url", "20")
        started["last_attempt"].update(workflow_attempt="1", source_commit="code")
        session = {
            "schema": 1, "repo": "repo", "run_id": "20", "run_attempt": "1",
            "source_commit": "code", "offline_smoke": False,
            "deadline": "2026-11-02T20:00:00+08:00",
            "rules_sha256": runner.digest(self.rules.read_bytes()),
            "parent": "started", "manifest": manifest, "started": started,
            "days": ["2026-11-02"], "previous_through": "2026-10-30",
            "primary_runner": "ubuntu-latest", "backup_runner": "macos-15-intel",
        }
        self.work.mkdir()
        runner.write(self.work / "session.json", session)
        (self.work / "baseline.fmeta.zst").write_bytes(body)
        runner.write(self.work / "collection.json", {
            "session_sha256": runner.session_digest(session),
            "snapshots": [{"exchange": ex, "trade_date": "2026-11-02", "rows": []} for ex in branch.EXCHANGES],
            "source_versions": {"verified": True}, "exceptions": {},
        })
        return manifest, started

    def test_final_validator_failure_cannot_publish_or_advance_any_exchange(self):
        manifest, started = self.production_handoff()
        with patch.object(branch, "read", return_value=("started", manifest, started)), patch.object(branch, "commit") as commit, patch.object(update, "daemon", side_effect=ValueError("incomplete six-exchange batch")), patch.object(update.publish_data, "publish") as publish:
            with self.assertRaisesRegex(ValueError, "six-exchange"):
                runner.finalize(self.args)
        publish.assert_not_called()
        failed = commit.call_args.args[3]
        self.assertEqual(failed["last_attempt"]["status"], "failed")
        self.assertEqual(failed["checked_through"], started["checked_through"])
        self.assertEqual(failed["archive_sha256"], manifest["sha256"])

    def test_success_is_published_once_only_after_the_complete_batch_validator(self):
        manifest, started = self.production_handoff()
        current = ["started", manifest, started]
        events = []

        def validate(*args):
            batch = json.loads((self.work / "batch.json").read_text())
            self.assertEqual({snapshot["exchange"] for snapshot in batch["snapshots"]}, set(branch.EXCHANGES))
            events.append("validated")
            runner.write(self.work / "publication" / "update-report.json", {"changed": False})

        def publish(source, repo, sha, parent, doc, old, finished):
            self.assertIsNone(source)
            self.assertEqual(events, ["validated"])
            self.assertEqual(set(finished["checked_through"].values()), {"2026-11-02"})
            self.assertEqual(doc, manifest)
            events.append("published")
            current[:] = ["published", manifest, finished]
            return "published"

        with patch.object(branch, "read", side_effect=lambda repo: tuple(current)), patch.object(branch, "commit") as commit, patch.object(update, "daemon", side_effect=validate), patch.object(update.publish_data, "publish", side_effect=publish) as publication, patch.object(update, "cleanup_publication", return_value="published"):
            result = runner.finalize(self.args)
        self.assertFalse(result["publish"])
        self.assertEqual(events, ["validated", "published"])
        self.assertEqual(current[2]["last_attempt"]["status"], "unchanged")
        publication.assert_called_once()
        commit.assert_not_called()

    def test_finalize_independently_verifies_handoff_trading_suspensions(self):
        # Case 1: No approved suspension rules -> injected suspension entry with valid session_sha256 is rejected.
        manifest, started = self.production_handoff()
        collection = json.loads((self.work / "collection.json").read_text())
        collection["trading_suspensions"] = [
            {
                "symbol": "CZCE.JR701",
                "listing_date": "2026-01-19",
                "suspended_from": "2026-11-02",
                "resumed_from": None,
            }
        ]
        runner.write(self.work / "collection.json", collection)
        with (
            patch.object(branch, "read", return_value=("started", manifest, started)),
            patch.object(branch, "commit") as commit,
            patch.object(update, "daemon") as daemon,
            patch.object(update.publish_data, "publish") as publish,
        ):
            with self.assertRaisesRegex(ValueError, "trading_suspensions disagrees"):
                runner.finalize(self.args)
        daemon.assert_not_called()
        publish.assert_not_called()
        self.assertEqual(commit.call_args.args[3]["last_attempt"]["status"], "failed")

        # Case 2: Active approved suspension rule -> missing or extra entry is rejected; exact match publishes.
        shutil.rmtree(self.work)
        self.rules.write_text(
            json.dumps(
                {
                    "schema": 1,
                    "trading_suspensions": [
                        {
                            "exchange": "CZCE",
                            "product": "JR",
                            "full_symbol": "",
                            "suspended_from": "2026-11-02",
                            "resumed_from": "",
                            "notice_no": "郑商发〔2026〕215号",
                            "source_url": "https://www.czce.com.cn/cn/gyjys/jysdt/ggytz/webinfo/2026/12/0fe72853c5e940b9a5267fb876e41211.htm",
                            "source_sha256": "0b9b060b4abd9b073951c1299f3da6a40c56447f281990d2d866efab1a6f1241",
                        }
                    ],
                }
            )
        )
        manifest, started = self.production_handoff()
        expected_entry = {
            "symbol": "CZCE.JR701",
            "listing_date": "2026-01-19",
            "suspended_from": "2026-11-02",
            "resumed_from": None,
        }

        def fake_daemon(*args):
            if args[0] == "inspect-archive":
                runner.write(
                    Path(args[-1]),
                    {
                        "contracts": [
                            {
                                "id": 7,
                                "symbol": "CZCE.JR701",
                                "listing_date": "2026-01-19",
                                "expiry_date": "2027-01-15",
                            }
                        ]
                    },
                )
                return
            batch = json.loads((self.work / "batch.json").read_text())
            self.assertEqual(batch["trading_suspensions"], [expected_entry])
            runner.write(self.work / "publication" / "update-report.json", {"changed": False})

        # 2a: Dropped suspension entry fails closed before update-archive.
        with (
            patch.object(branch, "read", return_value=("started", manifest, started)),
            patch.object(branch, "commit") as commit,
            patch.object(update, "daemon", side_effect=fake_daemon),
            patch.object(update.publish_data, "publish") as publish,
        ):
            with self.assertRaisesRegex(ValueError, "trading_suspensions disagrees"):
                runner.finalize(self.args)
        publish.assert_not_called()
        self.assertEqual(commit.call_args.args[3]["last_attempt"]["status"], "failed")

        # 2b: Extra unauthorized suspension entry fails closed before update-archive.
        collection = json.loads((self.work / "collection.json").read_text())
        collection["trading_suspensions"] = [
            expected_entry,
            {
                "symbol": "CZCE.SR701",
                "listing_date": "2026-01-19",
                "suspended_from": "2026-11-02",
                "resumed_from": None,
            },
        ]
        runner.write(self.work / "collection.json", collection)
        with (
            patch.object(branch, "read", return_value=("started", manifest, started)),
            patch.object(branch, "commit") as commit,
            patch.object(update, "daemon", side_effect=fake_daemon),
            patch.object(update.publish_data, "publish") as publish,
        ):
            with self.assertRaisesRegex(ValueError, "trading_suspensions disagrees"):
                runner.finalize(self.args)
        publish.assert_not_called()
        self.assertEqual(commit.call_args.args[3]["last_attempt"]["status"], "failed")

        # 2c: Exact matching suspension list passes independent verification and publishes.
        collection["trading_suspensions"] = [expected_entry]
        runner.write(self.work / "collection.json", collection)
        current = ["started", manifest, started]

        def publish_ok(source, repo, sha, parent, doc, old, finished):
            current[:] = ["published", manifest, finished]
            return "published"

        with (
            patch.object(branch, "read", side_effect=lambda repo: tuple(current)),
            patch.object(branch, "commit") as commit,
            patch.object(update, "daemon", side_effect=fake_daemon),
            patch.object(update.publish_data, "publish", side_effect=publish_ok) as publication,
            patch.object(update, "cleanup_publication", return_value="published"),
        ):
            result = runner.finalize(self.args)
        self.assertEqual(result["checked_through"], "2026-11-02")
        publication.assert_called_once()
        commit.assert_not_called()

    def test_prepare_and_finalize_imports_require_no_third_party_packages(self):
        import subprocess

        scripts_dir = Path(__file__).resolve().parents[1] / "scripts"
        probe = """
import json, sys, tempfile
from pathlib import Path
from unittest.mock import patch

BLOCKED = {"requests", "playwright", "curl_cffi", "pypdf"}

class Blocker:
    def find_spec(self, fullname, path=None, target=None):
        if fullname.split(".")[0] in BLOCKED:
            raise ImportError(f"Blocked third-party import: {fullname}")
        return None

sys.meta_path.insert(0, Blocker())
sys.path.insert(0, sys.argv[1])

import collection_transport as transport
import data_branch as branch
import new_product_admission as admission
import runner_smoke as smoke
import runner_update as ru
import update_official as uo

assert transport.preferred_runners(None) == ("ubuntu-latest", "macos-15-intel", "windows-latest")
assert transport.read_health(Path("/nonexistent/transport.json")) == {"version": 1, "buckets": []}
admission.verify_publication(Path("/tmp"), {"specifications": []}, {}, "2026-11-02", lambda *a: None)

with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp)
    (work / "transport.json").write_text(json.dumps({
        "version": 1,
        "requests": {
            transport.request_key("GET", smoke.FIRST): {"attempts": [{"client": "requests"}]},
            transport.request_key("GET", smoke.RECOVERY): {
                "attempts": [
                    {"client": "requests", "runner": "ubuntu-latest"},
                    {"client": "curl_cffi", "runner": "macos-15-intel"},
                    {"client": "chrome", "runner": "windows-latest"},
                ]
            },
        },
    }))
    session = {"parent": "p", "manifest": {"m": 1}, "original_state": {"s": 1},
               "primary_runner": "ubuntu-latest", "backup_runner": "macos-15-intel", "tertiary_runner": "windows-latest"}
    args = type("Args", (), {"repo": "repo", "work_dir": work})()
    with patch.object(branch, "read", return_value=("p", {"m": 1}, {"s": 1})):
        res = smoke.verify(args, session, {"offline_smoke": True, "files": 2})
    assert res["ok"] is True

assert callable(ru.prepare) and callable(ru.finalize) and callable(uo.update)
"""
        proc = subprocess.run([sys.executable, "-c", probe, str(scripts_dir)], capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, proc.stderr or proc.stdout)


if __name__ == "__main__":
    unittest.main()
