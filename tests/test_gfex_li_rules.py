"""Offline checks for a proposed LI rule; this fixture is not an approved source."""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import catalog_guard
import incremental_inputs as inputs


class GfexLiRulesTests(unittest.TestCase):
    def setUp(self):
        self.rules = json.loads((ROOT / "config/official-rules.json").read_text())
        self.candidate = json.loads(
            (ROOT / "tests/fixtures/gfex_li_pending.json").read_text()
        )
        self.spec = self.candidate["specification"]
        # Replace only LI in a private copy; never modify the production config.
        self.rules["specifications"] = [
            r for r in self.rules["specifications"]
            if (r["exchange"], r["product"]) != ("GFEX", "li")
        ] + [copy.deepcopy(self.spec)]

    def test_launch_batch_resolves_explicit_specification_and_lifecycle(self):
        for month in range(6, 12):
            symbol = f"GFEX.li27{month:02d}"
            with self.subTest(symbol=symbol):
                spec = inputs.specification(
                    self.rules, symbol, "2026-11-26"
                )
                self.assertEqual((spec["lot_size"], spec["tick_size"]), (1.0, 20.0))
                listing, expiry, assumption = inputs.new_lifecycle(
                    self.rules, symbol, "2026-11-26"
                )
                self.assertEqual(listing, "2026-11-26")
                self.assertEqual(
                    expiry, inputs.month_days(self.rules, 2027, month)[9]
                )
                self.assertEqual(
                    assumption, self.rules["lifecycle_calendars"]["2027"]["assumption"]
                )

    def test_scope_rejects_prelaunch_and_earlier_delivery_month(self):
        for symbol, day in [
            ("GFEX.li2706", "2026-11-25"),
            ("GFEX.li2705", "2026-11-26"),
            ("GFEX.unknown2706", "2026-11-26"),
        ]:
            with self.subTest(symbol=symbol, day=day):
                with self.assertRaisesRegex(ValueError, "approved specification"):
                    inputs.specification(self.rules, symbol, day)

    def test_conflicting_li_rule_fails_without_borrowing_lc_specification(self):
        self.rules["specifications"].append(dict(self.spec, tick_size=10.0))
        with self.assertRaisesRegex(ValueError, "conflicting approved specification"):
            inputs.specification(
                self.rules, "GFEX.li2706", "2026-11-26"
            )

    def test_missing_li_rule_still_fails(self):
        self.rules["specifications"].pop()
        with self.assertRaisesRegex(ValueError, "approved specification"):
            inputs.specification(
                self.rules, "GFEX.li2706", "2026-11-26"
            )

    def test_normalized_launch_rows_preserve_fees_and_assumption_labels(self):
        # Synthetic daily parameters test normalization, not actual launch fees.
        records = [
            {
                "exchange": "GFEX", "symbol": f"li27{month:02d}",
                "date": "2026-11-26", "buy_margin_percent": "0.11",
                "sell_margin_percent": "0.11", "fee_type": "rate_per_10k",
                "open_fee": "1", "close_yesterday_fee": "1", "close_today_fee": "0",
            }
            for month in range(6, 12)
        ]
        exceptions = {}
        rows = inputs.normalized_rows(
            records, {"contracts": []}, self.rules, {}, exceptions
        )
        self.assertEqual(len(rows), 6)
        for row in rows:
            with self.subTest(symbol=row["symbol"]):
                self.assertEqual((row["lot_size"], row["tick_size"]), (1.0, 20.0))
                self.assertEqual(row["listing_date"], "2026-11-26")
                self.assertIsNone(row["spec_effective_at"])
                self.assertEqual(row["spec_trade_date"], "2026-11-26")
                self.assertEqual(row["open_fee"], {"TurnoverRatePerTenThousand": {"rate": 1.0}})
                self.assertEqual(row["close_today_fee"], "Zero")
                key = exceptions["assumed_expiry"][f"{row['symbol']}@2026-11-26"]
                self.assertEqual(
                    exceptions["assumptions"][key],
                    self.rules["lifecycle_calendars"]["2027"]["assumption"],
                )
        records[0]["open_fee"] = ""
        with self.assertRaisesRegex(ValueError, "Missing official fee"):
            inputs.normalized_rows(records, {"contracts": []}, self.rules, {}, {})

    def test_missing_trading_days_are_kept_in_order(self):
        self.assertEqual(
            inputs.trading_dates("2026-11-26", "2026-12-03"),
            ["2026-11-26", "2026-11-27", "2026-11-30",
             "2026-12-01", "2026-12-02", "2026-12-03"],
        )

    def test_catalog_navigation_recognizes_li_and_requires_approved_rule(self):
        # Other exchanges' entries are synthetic navigation, not fetched pages.
        # Some existing DCE source records have no exchange metadata.
        self.rules["sources"].append({"url": "https://www.dce.com.cn/test.doc"})
        document = "https://www.gfex.com.cn/test-li-contract.docx"
        self.rules["specifications"][-1]["source_url"] = document
        with tempfile.TemporaryDirectory() as directory:
            evidence = Path(directory)
            (evidence / "navigation.html").write_text(
                '<a href="/gfex/sspzli/sspz.shtml">氢氧化锂</a>'
                '<a href="/standard_cu/">铜</a>'
                '<a href="/standard_sc_f/">原油</a>'
                '<a href="/cn/sspz/bt/bzhy/qhhy/test.html">期货合约</a>'
                '<a href="/dce/channel/list/123.html">豆粕期货</a>'
            )
            (evidence / "dce-product-spec-test.tsv").write_text(
                "variety_name\tproduct\n豆粕\tm\n"
            )
            with patch.object(catalog_guard, "fetch_catalog", side_effect=AssertionError("network")):
                monitors = catalog_guard.extract_monitors(evidence, self.rules)
                li = next(m for m in monitors if m["exchange"] == "GFEX")
                self.assertEqual(li["product"], "li")
                self.assertEqual(li["url"], self.candidate["catalog_url"])
                self.assertEqual(li["approved_documents"], [document])
                self.rules["specifications"].pop()
                with self.assertRaisesRegex(ValueError, "No approved current product rules"):
                    catalog_guard.extract_monitors(evidence, self.rules)

    def test_production_rules_admit_gfex_li2712_without_crawling_when_promoted_from_new_products(self):
        import collect_settle_params as collector
        import new_product_admission as admission

        prod_rules = json.loads((ROOT / "config/official-rules.json").read_text())
        spec = inputs.specification(prod_rules, "GFEX.li2712", "2026-12-15")
        self.assertEqual((spec["lot_size"], spec["tick_size"]), (1.0, 20.0))
        self.assertEqual(
            spec["source_sha256"],
            "995386ed8e057772f6706869f225fbaba9e12a66de5489b85644c8a0bb96b57b",
        )
        listing, expiry, assumption = inputs.new_lifecycle(
            prod_rules, "GFEX.li2712", "2026-12-15"
        )
        self.assertEqual(listing, "2026-12-15")
        self.assertEqual(expiry, "2027-12-14")
        self.assertEqual(
            assumption, prod_rules["lifecycle_calendars"]["2027"]["assumption"]
        )

        # Even when update-state.json still carries the historical auto-admitted
        # GFEX.li bundle, static rules take precedence with zero website requests.
        bundle = {
            "exchange": "GFEX",
            "product": "li",
            "launch_date": "2026-11-26",
            "launch_symbols": [f"GFEX.li27{m:02d}" for m in range(6, 12)],
            "delivery_months": list(range(1, 13)),
            "lot_size": 1.0,
            "tick_size": 20.0,
            "expiry_rule": {"kind": "nth_trading_day", "ordinal": 10},
            "sources": [
                {"exchange": "GFEX", "url": spec["source_url"], "sha256": spec["source_sha256"]},
                {"exchange": "GFEX", "url": "http://www.gfex.com.cn/gfex/tzts/202611/95c7d06853534fb1b136fc1111621d1d.shtml", "sha256": "00096a02487b150f1bb9e2ee7323e0ff63c409ccd166ebc221e10ea8e6915c24"},
            ],
            "entrypoints": ["http://www.gfex.com.cn/"],
        }
        bundle["binding_sha256"] = admission.binding(bundle)
        archive = {
            "contracts": [
                {"id": 1, "symbol": "GFEX.li2706", "listing_date": "2026-11-26", "expiry_date": "2027-06-15"},
            ],
            "specs": [
                {"contract_id": 1, "lot_size": 1.0, "tick_size": 20.0, "trading_date": "2026-11-26", "trading_date_to": None},
            ],
        }
        state = {
            "checked_through": {"GFEX": "2026-12-14"},
            "source_versions": {"new_products": {"schema": 1, "products": {"GFEX.li": bundle}}},
        }
        records = [
            {
                "exchange": "GFEX", "symbol": "li2712", "date": "2026-12-15",
                "buy_margin_percent": "0.11", "sell_margin_percent": "0.11",
                "fee_type": "rate_per_10k", "open_fee": "1", "close_yesterday_fee": "1", "close_today_fee": "0",
            },
        ]
        with tempfile.TemporaryDirectory() as directory:
            store = collector.RawStore(Path(directory), None, False)
            with (
                patch.object(collector, "fetch_with_browser_fallback", side_effect=AssertionError("no crawl")),
                patch.object(collector, "fetch_with_retry", side_effect=AssertionError("no http")),
            ):
                runtime, registry = admission.stage(archive, state, prod_rules, records, {}, store)
        self.assertEqual(registry["products"]["GFEX.li"], bundle)
        rows = inputs.normalized_rows(records, archive, runtime, {}, {})
        self.assertEqual(rows[0]["symbol"], "GFEX.li2712")
        self.assertEqual(rows[0]["listing_date"], "2026-12-15")
        self.assertEqual(rows[0]["expiry_date"], "2027-12-14")
        admission.validate_registry(registry, archive, "2026-12-15", prod_rules)
