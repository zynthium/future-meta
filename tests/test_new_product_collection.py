"""Exercise real daily orchestration, official discovery and atomic finalization offline."""

import copy
import csv
import hashlib
import json
import os
from contextlib import ExitStack
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import collect_contract_specs as specs
import collect_settle_params as collector
import data_branch as branch
import incremental_inputs as inputs
import official_access
import runner_update as runner
import update_official as update
from test_data_branch import snapshot
from test_new_product_pipeline import DOC, SITE, record, website

ROOT = Path(__file__).resolve().parents[1]


class NewProductCollectionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.work = Path(self.temp.name)
        self.rules = json.loads((ROOT / "config/official-rules.json").read_text())
        self.symbols = dict(SHFE="cu2701", INE="sc2701", CZCE="SR701", GFEX="si2701", DCE="m2701", CFFEX="IF2612")
        self.archive = {
            "contracts": [
                dict(id=idx, symbol=f"{ex}.{symbol}", listing_date="2026-01-01", expiry_date="2027-12-31")
                for idx, (ex, symbol) in enumerate(self.symbols.items(), start=1)
            ],
            "specs": [
                dict(contract_id=idx, lot_size=10.0, tick_size=1.0, trading_date="2026-01-01", trading_date_to=None)
                for idx in range(1, len(self.symbols) + 1)
            ],
        }
        self.manifest, self.state = snapshot()
        self.state["checked_through"] = {ex: "2026-11-25" for ex in branch.EXCHANGES}
        self.anchor = {"date": "2026-11-25", "url": "https://www.cffex.com.cn/anchor.csv",
                       "sha256": hashlib.sha256(b"anchor").hexdigest()}
        self.state["source_versions"]["cffex_snapshot"] = self.anchor
        self.site = website()
        self.calls = []

    def collect(self, days, work=None):
        def fetch(ex, day):
            rows = [record(self.symbols[ex], day, ex)]
            if ex == "GFEX":
                new = record(day=day)
                new["open_fee"] = 2 if day == "2026-11-27" else 1
                rows.append(new)
            return rows

        def cbi(url):
            day = url[-12:-4]
            return json.dumps({"report_date": day, "ContractBaseInfo": [
                dict(INSTRUMENTID=self.symbols[ex], TRADINGDAY=day, OPENDATE="20260101", EXPIREDATE="20271231")
                for ex in ("SHFE", "INE")]}).encode()

        def dce(selected, path, store, futures_only):
            with open(path, "a", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=collector.CSV_COLUMNS)
                for day in selected:
                    value = fetch("DCE", day)[0]
                    writer.writerow({key: value.get(key, "") for key in collector.CSV_COLUMNS})

        def document(url):
            self.calls.append(url)
            return self.site[url]

        with ExitStack() as stack:
            stack.enter_context(patch.object(official_access, "request", side_effect=AssertionError("unmocked official request")))
            stack.enter_context(patch.object(collector, "fetch_with_browser_fallback", side_effect=document))
            stack.enter_context(patch.object(collector, "fetch_with_retry", return_value=SimpleNamespace(content=b"anchor")))
            stack.enter_context(patch.object(collector, "fetch_shfe_ine", side_effect=lambda day, ex, store, **kwargs: fetch(ex, day)))
            stack.enter_context(patch.object(collector, "fetch_czce", side_effect=lambda day, store: fetch("CZCE", day)))
            stack.enter_context(patch.object(collector, "fetch_gfex_day", side_effect=lambda day, store: fetch("GFEX", day)))
            stack.enter_context(patch.object(specs, "fetch_cbi_body", side_effect=cbi))
            stack.enter_context(patch.object(collector, "collect_dce", side_effect=dce))
            stack.enter_context(patch.object(collector, "get_cffex_catalog", return_value=[(self.anchor["date"], self.anchor["url"])]))
            stack.enter_context(patch.object(inputs, "cffex_baseline", return_value=fetch("CFFEX", "2026-11-25")))
            return inputs.collect_interval(self.archive, self.state, self.rules, days, work or self.work / "collected")

    def test_daily_batch_preserves_missing_day_change_reversion_and_reuses_registry(self):
        original = copy.deepcopy(self.state)
        days = ["2026-11-26", "2026-11-27", "2026-11-30"]
        snapshots, versions, exceptions, _ = self.collect(days)
        self.assertEqual(len(snapshots), 18)
        new = [row for snapshot in snapshots for row in snapshot["rows"] if row["symbol"] == "GFEX.aa2706"]
        self.assertEqual(
            [row["open_fee"] for row in new],
            [{"TurnoverRatePerTenThousand": {"rate": v}} for v in (1.0, 2.0, 1.0)],
        )
        self.assertEqual(self.state, original)
        self.assertEqual(len(self.calls), 4)
        self.assertIn("GFEX.aa", versions["new_products"]["products"])
        self.assertIn("GFEX.aa2706@2026-11-26", exceptions["assumed_expiry"])
        self.state["source_versions"] = versions
        self.state["exceptions"] = exceptions
        self.state["checked_through"] = {ex: days[-1] for ex in branch.EXCHANGES}
        next_id = len(self.archive["contracts"]) + 1
        self.archive["contracts"].append(
            {
                "id": next_id,
                "symbol": new[-1]["symbol"],
                "listing_date": new[-1]["listing_date"],
                "expiry_date": new[-1]["expiry_date"],
            }
        )
        self.archive["specs"].append(
            {
                "contract_id": next_id,
                "lot_size": new[-1]["lot_size"],
                "tick_size": new[-1]["tick_size"],
                "trading_date": new[-1]["listing_date"],
                "trading_date_to": None,
            }
        )
        self.calls.clear()
        _, reused, _, _ = self.collect(["2026-12-01"], self.work / "second-round")
        self.assertEqual(self.calls, [])
        self.assertEqual(reused["new_products"], versions["new_products"])

    def finalize(self, collected, fail_validation=False, fail_upload=False, fail_readback=False, corrupt_registry=False, drop_registry=False):
        work = self.work / "finalize"
        work.mkdir()
        rules_path = self.work / "rules.json"
        rules_path.write_text(json.dumps(self.rules))
        archive_body = b"isolated fixture archive; validator tested separately in Rust"
        manifest = copy.deepcopy(self.manifest)
        manifest["sha256"] = runner.digest(archive_body)
        manifest["size"] = len(archive_body)
        state = copy.deepcopy(self.state)
        state["archive_sha256"] = manifest["sha256"]
        state = branch.begin_attempt(state, "2026-11-26:evening", "2026-11-26T10:50:00Z", "url", "20")
        state["last_attempt"].update(workflow_attempt="1", source_commit="code")
        session = dict(schema=1, repo="repo", run_id="20", run_attempt="1", source_commit="code", offline_smoke=False,
                       deadline="2026-11-26T20:00:00+08:00", rules_sha256=runner.digest(rules_path.read_bytes()),
                       parent="started", manifest=manifest, started=state, days=["2026-11-26"], previous_through="2026-11-25")
        runner.write(work / "session.json", session)
        (work / "baseline.fmeta.zst").write_bytes(archive_body)
        snapshots, versions, exceptions, expiry_revisions = copy.deepcopy(collected)
        if corrupt_registry:
            versions["new_products"]["products"]["GFEX.aa"]["tick_size"] = 99
        if drop_registry:
            versions.pop("new_products")
        runner.write(work / "collection.json", dict(session_sha256=runner.session_digest(session), snapshots=snapshots,
                                                    source_versions=versions, exceptions=exceptions,
                                                    expiry_revisions=expiry_revisions))
        current = ["started", manifest, state]
        events = []

        def validate(*args):
            if args[0] == "inspect-archive":
                rows = [row for snap in snapshots for row in snap["rows"]]
                runner.write(
                    Path(args[-1]),
                    {
                        "contracts": [
                            {
                                "id": idx,
                                "symbol": row["symbol"],
                                "listing_date": row["listing_date"],
                                "expiry_date": row["expiry_date"],
                            }
                            for idx, row in enumerate(rows, start=1)
                        ],
                        "specs": [
                            {
                                "contract_id": idx,
                                "lot_size": row["lot_size"],
                                "tick_size": row["tick_size"],
                                "trading_date": row["listing_date"],
                                "trading_date_to": None,
                            }
                            for idx, row in enumerate(rows, start=1)
                        ],
                    },
                )
                return
            batch = json.loads((work / "batch.json").read_text())
            self.assertEqual({s["exchange"] for s in batch["snapshots"]}, set(branch.EXCHANGES))
            if fail_validation:
                raise ValueError("archive validator rejected fixture")
            events.append("validated")
            runner.write(work / "publication/update-report.json", {"changed": True})

        def publish(source, repo, sha, parent, doc, old, finished):
            self.assertEqual(events, ["validated"])
            self.assertEqual(finished["source_versions"]["new_products"], versions["new_products"])
            self.assertEqual(set(finished["checked_through"].values()), {"2026-11-26"})
            if fail_upload:
                raise RuntimeError("immutable upload failed before metadata commit")
            events.append("published")
            current[:] = ["published", manifest, finished]
            return "published"

        def readback(*args):
            if fail_readback:
                raise ValueError("public readback has not propagated")
            return "published"

        args = SimpleNamespace(repo="repo", work_dir=work, rules=rules_path, offline_smoke=False)
        with patch.dict(os.environ, {"GITHUB_RUN_ID": "20", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_SHA": "code"}), patch.object(branch, "read", side_effect=lambda repo: tuple(current)), patch.object(branch, "commit") as commit, patch.object(update, "daemon", side_effect=validate), patch.object(update.publish_data, "publish", side_effect=publish) as publication, patch.object(update, "cleanup_publication", side_effect=readback):
            if fail_validation or fail_upload or corrupt_registry or drop_registry:
                error = "archive validator" if fail_validation else "immutable upload" if fail_upload else "lost required" if drop_registry else "binding"
                with self.assertRaisesRegex((ValueError, RuntimeError), error):
                    runner.finalize(args)
                if not fail_upload:
                    publication.assert_not_called()
                failed = commit.call_args.args[3]
                self.assertNotIn("new_products", failed["source_versions"])
                self.assertEqual(failed["checked_through"], state["checked_through"])
            elif fail_readback:
                with self.assertRaisesRegex(ValueError, "public readback"):
                    runner.finalize(args)
                commit.assert_not_called()
                self.assertEqual(current[2]["last_attempt"]["status"], "changed")
                self.assertEqual(current[2]["source_versions"]["new_products"], versions["new_products"])
                self.assertEqual(set(current[2]["checked_through"].values()), {"2026-11-26"})
            else:
                runner.finalize(args)
                self.assertEqual(events, ["validated", "published"])
                commit.assert_not_called()

    def test_registry_and_all_six_checkpoints_publish_together_after_validation(self):
        self.finalize(self.collect(["2026-11-26"]))

    def test_final_archive_rejection_cannot_leak_candidate_rules_to_checkpoint(self):
        self.finalize(self.collect(["2026-11-26"]), fail_validation=True)

    def test_unparseable_original_stops_daily_batch_without_mutating_checkpoint(self):
        original = copy.deepcopy(self.state)
        self.site[DOC] = b"<html>captcha</html>"
        with self.assertRaisesRegex(ValueError, "complete official"):
            self.collect(["2026-11-26"])
        self.assertEqual(self.state, original)

    def test_release_upload_failure_does_not_publish_rules_or_advance_checkpoint(self):
        self.finalize(self.collect(["2026-11-26"]), fail_upload=True)

    def test_public_readback_failure_does_not_roll_back_an_atomic_successful_commit(self):
        self.finalize(self.collect(["2026-11-26"]), fail_readback=True)

    def test_corrupt_transferred_registry_fails_before_release_upload(self):
        self.finalize(self.collect(["2026-11-26"]), corrupt_registry=True)

    def test_missing_transferred_registry_fails_before_release_upload(self):
        self.finalize(self.collect(["2026-11-26"]), drop_registry=True)

    def test_serialized_collection_cannot_rewrite_original_rule_provenance(self):
        import new_product_admission as admission
        snapshots, versions, _, _ = self.collect(["2026-11-26"])
        changed = copy.deepcopy(versions)
        bundle = changed["new_products"]["products"]["GFEX.aa"]
        bundle["sources"][0]["sha256"] = "b" * 64
        bundle["binding_sha256"] = admission.binding(bundle)
        with patch.object(update, "daemon", side_effect=AssertionError("must fail before archive inspection")):
            with self.assertRaisesRegex(ValueError, "rewrote persisted"):
                admission.verify_publication(self.work, self.rules, changed, "2026-11-27", update.daemon,
                                             previous_versions=versions, snapshots=snapshots)
