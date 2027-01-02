import copy
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import update_official as update
import data_branch as branch
from test_data_branch import snapshot


class OfficialUpdateTests(unittest.TestCase):
    def test_missing_calendar_fails_before_reading_state_or_importing_collector(self):
        args = type("Args", (), {"republish_current": False})()
        with (
            patch.object(
                update,
                "scheduled_decision",
                side_effect=ValueError("missing_calendar"),
            ),
            patch.object(branch, "read") as read,
        ):
            with self.assertRaisesRegex(ValueError, "missing_calendar"):
                update.update(args)
            read.assert_not_called()

    def test_cooldown_and_retry_budget_block_until_cooled_or_forced(self):
        manifest, state = snapshot()
        gate = {
            "should_update": True,
            "slot": "catchup",
            "target_through": "2026-11-02",
            "evaluated_at": "2026-11-02T18:55:00+08:00",
        }
        recent = branch.begin_attempt(
            state,
            "2026-11-02:a1",
            "2026-11-02T10:45:00Z",
            "url",
            "1",
            target_through="2026-11-02",
            attempt_number=1,
        )
        args = type("Args", (), {"republish_current": False, "repo": "repo", "force_retry": False})()
        with (
            patch.object(update, "scheduled_decision", return_value=gate),
            patch.object(branch, "read", return_value=("parent", manifest, recent)),
            patch.object(branch, "commit") as commit,
        ):
            self.assertEqual(update.update(args)["reason"], "cooldown_active")
            commit.assert_not_called()

        exhausted = branch.begin_attempt(
            state,
            "2026-11-02:a3",
            "2026-11-02T09:00:00Z",
            "url",
            "3",
            target_through="2026-11-02",
            attempt_number=3,
        )
        exhausted = branch.finish_attempt(
            exhausted, "failed", "2026-11-02T09:05:00Z", error="boom"
        )
        with (
            patch.object(update, "scheduled_decision", return_value=gate),
            patch.object(branch, "read", return_value=("parent", manifest, exhausted)),
            patch.object(branch, "commit") as commit,
        ):
            self.assertEqual(update.update(args)["reason"], "retry_budget_exhausted")
            commit.assert_not_called()

        with tempfile.TemporaryDirectory() as temp:
            forced_args = type(
                "Args",
                (),
                {
                    "republish_current": False,
                    "repo": "repo",
                    "force_retry": True,
                    "work_dir": Path(temp) / "work",
                    "rules": Path("config/official-rules.json"),
                },
            )()
            commits = []

            def record_commit(repo, parent, doc, checkpoint, message):
                commits.append(copy.deepcopy(checkpoint))
                return "started"

            with (
                patch.object(update, "scheduled_decision", return_value=gate),
                patch.object(branch, "read", return_value=("parent", manifest, exhausted)),
                patch.object(branch, "commit", side_effect=record_commit),
                patch.object(
                    update,
                    "restore_archive",
                    side_effect=RuntimeError("source unavailable"),
                ),
            ):
                with self.assertRaisesRegex(RuntimeError, "source unavailable"):
                    update.update(forced_args)
            self.assertEqual(commits[0]["last_attempt"]["attempt_number"], 4)
            self.assertEqual(commits[0]["last_attempt"]["slot"], "2026-11-02:a4")

        # Caught-up state skips as already_checked even when force_retry=True
        caught_up = copy.deepcopy(exhausted)
        caught_up["checked_through"] = {e: "2026-11-02" for e in branch.EXCHANGES}
        args.force_retry = True
        with (
            patch.object(update, "scheduled_decision", return_value=gate),
            patch.object(branch, "read", return_value=("parent", manifest, caught_up)),
            patch.object(branch, "commit") as commit,
        ):
            self.assertEqual(update.update(args)["reason"], "already_checked")
            commit.assert_not_called()

    def test_source_failure_keeps_old_success_checkpoint_and_records_failed_attempt(
        self,
    ):
        manifest, state = snapshot()
        gate = {
            "should_update": True,
            "slot": "catchup",
            "target_through": "2026-11-02",
            "evaluated_at": "2026-11-02T18:45:00+08:00",
        }
        with tempfile.TemporaryDirectory() as temp:
            args = type(
                "Args",
                (),
                {
                    "republish_current": False,
                    "repo": "repo",
                    "work_dir": Path(temp) / "work",
                    "rules": Path("config/official-rules.json"),
                },
            )()
            commits = []

            def commit(repo, parent, doc, checkpoint, message):
                commits.append(copy.deepcopy(checkpoint))
                return "started"

            with (
                patch.object(update, "scheduled_decision", return_value=gate),
                patch.object(branch, "read", return_value=("parent", manifest, state)),
                patch.object(branch, "commit", side_effect=commit),
                patch.object(
                    update,
                    "restore_archive",
                    side_effect=RuntimeError("source unavailable"),
                ),
            ):
                with self.assertRaisesRegex(RuntimeError, "source unavailable"):
                    update.update(args)
            self.assertEqual(
                [s["last_attempt"]["status"] for s in commits], ["running", "failed"]
            )
            self.assertEqual(commits[-1]["checked_through"], state["checked_through"])
            self.assertIsNone(commits[-1]["last_success_at"])


if __name__ == "__main__":
    unittest.main()


class PublicationVerificationTests(unittest.TestCase):
    def test_republish_exercises_write_permission_without_advancing_official_state(
        self,
    ):
        manifest, state = snapshot()
        with tempfile.TemporaryDirectory() as temp:
            args = type(
                "Args",
                (),
                {
                    "republish_current": True,
                    "repo": "repo",
                    "work_dir": Path(temp) / "work",
                },
            )()
            with (
                patch.object(branch, "read", return_value=("parent", manifest, state)),
                patch.object(branch, "commit", return_value="probe") as commit,
                patch.object(update, "restore_archive"),
                patch.object(update.publish_data, "verify_live"),
                patch.object(update, "cleanup_publication", return_value="probe"),
            ):
                self.assertEqual(update.update(args)["commit"], "probe")
            self.assertEqual(commit.call_args.args[2], manifest)
            self.assertEqual(commit.call_args.args[3], state)
            self.assertIsNone(state["last_success_at"])

    def test_daemon_streams_stderr_and_surfaces_tail_in_error(self):
        import io

        class FakeProc:
            def __init__(self, lines, code):
                self.stderr = iter(lines)
                self._code = code

            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def wait(self):
                return self._code

        buf = io.StringIO()
        lines = [
            "Compiling noise...\n",
            "Error: missing active contract(s) on 2026-12-31 (2 total across CZCE.JR, CZCE.WH): CZCE.JR701@2026-01-19\n",
        ]
        with (
            patch.object(update.subprocess, "Popen", return_value=FakeProc(lines, 1)),
            patch.object(update.sys, "stderr", buf),
        ):
            with self.assertRaises(RuntimeError) as ctx:
                update.daemon("update-archive", "--archive", "a")
        self.assertIn("missing active contract(s)", str(ctx.exception))
        self.assertIn("CZCE.JR701@2026-01-19", buf.getvalue())

        # Overlong stderr tail is bounded cleanly.
        long_lines = [f"line-{i}-" + ("x" * 100) + "\n" for i in range(30)]
        with (
            patch.object(update.subprocess, "Popen", return_value=FakeProc(long_lines, 1)),
            patch.object(update.sys, "stderr", io.StringIO()),
        ):
            with self.assertRaises(RuntimeError) as ctx:
                update.daemon("update-archive")
        self.assertLessEqual(len(str(ctx.exception)), 700)
