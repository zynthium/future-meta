import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import audit_official_rules as audit
import catalog_guard


class RuleAuditTests(unittest.TestCase):
    def test_missing_calendar_fails_before_reading_rules_or_requesting(self):
        args = SimpleNamespace(rules=Path("missing-rules-should-not-be-read"), previous=None)
        with tempfile.TemporaryDirectory() as temp:
            audits = Path(temp) / "audits"
            with (
                patch.object(
                    audit,
                    "decide",
                    side_effect=ValueError("missing_calendar"),
                ),
                patch.object(audit, "AUDITS", audits),
                patch.object(audit.official_access, "request") as request,
            ):
                with self.assertRaisesRegex(ValueError, "missing_calendar"):
                    audit.audit(args)
            request.assert_not_called()
            self.assertFalse(audits.exists())

    def run_audit(self, *, failure=False):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rules = root / "rules.json"
            rules.write_text(
                json.dumps({"schema": 1, "sources": [{"url": "official"}]})
            )
            previous = root / "previous.json"
            previous.write_text(
                json.dumps(
                    {"status": "success", "rules": {"old": {}}, "catalogs": {"old": {}}}
                )
            )
            args = SimpleNamespace(rules=rules, previous=previous)
            gate = {
                "should_update": True,
                "evaluated_at": "2026-11-02T18:45:00+08:00",
            }
            audits = root / "audits"
            concurrent = []

            def documents(*_unused):
                self.assertEqual(
                    os.environ["FUTURE_META_ACCESS_DEADLINE"],
                    "2026-11-02T19:15:00+08:00",
                )
                # A second invocation while the first is still running must
                # lose the atomic .running lock before any official request.
                concurrent.append(audit.audit(args))
                return {"verified": {}}

            catalog_calls = []

            def catalog_check(*_unused):
                catalog_calls.append(1)
                if failure and len(catalog_calls) == 1:
                    raise ValueError("changed")
                return {"current": {}}

            with (
                patch.object(audit, "decide", return_value=gate),
                patch.object(audit, "AUDITS", audits),
                patch.object(
                    audit, "check_rule_sources", side_effect=documents
                ) as sources,
                patch.object(catalog_guard, "check", side_effect=catalog_check),
                patch.dict(os.environ, {"FUTURE_META_ACCESS_DEADLINE": "prior"}),
            ):
                first_error = None
                try:
                    audit.audit(args)
                except ValueError as error:
                    first_error = str(error)
                lock_after_first = (audits / ".running").exists()
                deadline_after_first = os.environ["FUTURE_META_ACCESS_DEADLINE"]
                first_path = audits / "2026-11-02T184500/rule-audit.json"
                self.assertTrue(first_path.exists())
                first_report = json.loads(first_path.read_text())

                # Sequential re-run on the same timestamp is allowed: it gets
                # the -2 directory and preserves the earlier report.
                second_returned = audit.audit(args)
                lock_after_second = (audits / ".running").exists()
                deadline_after_second = os.environ["FUTURE_META_ACCESS_DEADLINE"]
                second_path = audits / "2026-11-02T184500-2/rule-audit.json"
                self.assertTrue(second_path.exists())
                second_report = json.loads(second_path.read_text())
                first_report_after_rerun = json.loads(first_path.read_text())

            self.assertEqual(
                sources.call_args_list[0].args[1], {"old": {}}
            )
            return {
                "first": first_report,
                "first_after_rerun": first_report_after_rerun,
                "second": second_report,
                "second_returned": second_returned,
                "first_error": first_error,
                "concurrent": concurrent,
                "lock_after_first": lock_after_first,
                "lock_after_second": lock_after_second,
                "deadline_after_first": deadline_after_first,
                "deadline_after_second": deadline_after_second,
                "sources_calls": sources.call_count,
            }

    def test_success_records_separate_rule_check_time_and_versions(self):
        result = self.run_audit()
        report = result["first"]
        self.assertIsNone(result["first_error"])
        self.assertEqual(report["status"], "success")
        self.assertEqual(report["slot"], "2026-11-02T184500")
        self.assertTrue(report["finished_at"])
        self.assertEqual(len(report["rules_sha256"]), 64)
        self.assertEqual(report["catalogs"], {"current": {}})
        self.assertNotIn("checked_through", report)
        # Concurrent re-entry inside check_rule_sources lost the .running lock.
        self.assertEqual(
            result["concurrent"][0],
            {"status": "skipped", "reason": "audit_already_running"},
        )
        self.assertFalse(result["lock_after_first"])
        self.assertEqual(result["deadline_after_first"], "prior")
        # Sequential re-run after success writes -2 and preserves the first.
        self.assertEqual(result["second"]["status"], "success")
        self.assertEqual(result["second"]["slot"], "2026-11-02T184500-2")
        self.assertEqual(result["second_returned"]["slot"], "2026-11-02T184500-2")
        self.assertEqual(result["first_after_rerun"], report)
        self.assertFalse(result["lock_after_second"])
        self.assertEqual(result["deadline_after_second"], "prior")
        self.assertEqual(result["sources_calls"], 2)

    def test_changed_catalog_records_failure_without_success_versions(self):
        result = self.run_audit(failure=True)
        report = result["first"]
        self.assertEqual(result["first_error"], "changed")
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["slot"], "2026-11-02T184500")
        self.assertIn("changed", report["error"])
        self.assertTrue(report["finished_at"])
        self.assertNotIn("rules", report)
        self.assertNotIn("catalogs", report)
        self.assertNotIn("checked_through", report)
        self.assertEqual(
            result["concurrent"][0],
            {"status": "skipped", "reason": "audit_already_running"},
        )
        self.assertFalse(result["lock_after_first"])
        self.assertEqual(result["deadline_after_first"], "prior")
        # Sequential re-run after failure succeeds into -2, preserving -1.
        self.assertEqual(result["second"]["status"], "success")
        self.assertEqual(result["second"]["slot"], "2026-11-02T184500-2")
        self.assertEqual(result["first_after_rerun"], report)
        self.assertFalse(result["lock_after_second"])
        self.assertEqual(result["deadline_after_second"], "prior")
        self.assertEqual(result["sources_calls"], 2)

    def test_invalid_trading_suspensions_fail_before_contacting_sources(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rules = root / "rules.json"
            rules.write_text(
                json.dumps(
                    {
                        "schema": 1,
                        "sources": [{"url": "https://www.czce.com.cn/a.pdf", "sha256": "a" * 64}],
                        "trading_suspensions": [
                            {
                                "exchange": "CZCE",
                                "product": "JR",
                                "suspended_from": "2026-12-31",
                                "resumed_from": "2026-12-31",
                                "notice_no": "bad",
                                "source_url": "https://www.czce.com.cn/a.htm",
                                "source_sha256": "a" * 64,
                            }
                        ],
                    }
                )
            )
            args = SimpleNamespace(rules=rules, previous=None)
            gate = {"should_update": True, "evaluated_at": "2026-12-31T18:45:00+08:00"}
            with (
                patch.object(audit, "decide", return_value=gate),
                patch.object(audit, "AUDITS", root / "audits"),
                patch.object(audit, "check_rule_sources") as check_sources,
            ):
                with self.assertRaisesRegex(ValueError, "resumed_from"):
                    audit.audit(args)
            check_sources.assert_not_called()


if __name__ == "__main__":
    unittest.main()
