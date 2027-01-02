import json
import sys
import unittest
from datetime import datetime
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import incremental_inputs as inputs
import official_access as access
import audit_official_rules as rule_audit


class InputTests(unittest.TestCase):
    def test_official_calendar_skips_weekend_holiday_and_rejects_unknown_year(self):
        self.assertEqual(
            inputs.trading_dates("2026-10-29", "2026-11-02"),
            ["2026-10-29", "2026-10-30", "2026-11-02"],
        )
        self.assertEqual(
            inputs.trading_dates("2026-10-01", "2026-10-08"), ["2026-10-08"]
        )
        missing_year = (
            max(int(y) for y in inputs.update_schedule.load_calendar()["years"]) + 1
        )
        with self.assertRaisesRegex(ValueError, str(missing_year)):
            inputs.trading_dates(f"{missing_year}-01-01", f"{missing_year}-01-04")

    def test_deadline_blocks_requests_before_transport_even_on_retry(self):
        with patch.dict(
            "os.environ", {"FUTURE_META_ACCESS_DEADLINE": "2026-11-02T12:00:00+00:00"}
        ):
            with patch.object(
                access,
                "now",
                return_value=datetime.fromisoformat("2026-11-02T12:00:01+00:00"),
            ):
                with patch.object(access.requests, "request") as request:
                    with self.assertRaisesRegex(access.AccessWindowClosed, "closed"):
                        access.request("GET", "https://www.dce.com.cn/test")
                    request.assert_not_called()

    def test_timeout_clamped_to_access_deadline(self):
        with patch.dict(
            "os.environ", {"FUTURE_META_ACCESS_DEADLINE": "2026-11-02T12:00:00+00:00"}
        ):
            with patch.object(
                access,
                "now",
                return_value=datetime.fromisoformat("2026-11-02T11:59:57+00:00"),
            ):
                with patch.object(
                    access.requests, "request", return_value="ok"
                ) as request:
                    self.assertEqual(
                        access.request(
                            "GET", "https://www.dce.com.cn/test", timeout=30
                        ),
                        "ok",
                    )
                    self.assertEqual(request.call_args.kwargs["timeout"], 3.0)

    def test_spec_scope_is_explicit_and_unknown_product_fails(self):
        rules = {
            "specifications": [
                {
                    "exchange": "DCE",
                    "product": "m",
                    "full_symbol": "",
                    "valid_from": "2020-01-01",
                    "valid_to": "",
                    "lot_size": 10.0,
                    "tick_size": 1.0,
                    "delivery_month_from": "2026-12",
                    "delivery_month_to": "",
                    "valid_from_phase": "date",
                    "valid_from_trade_date": "",
                }
            ]
        }
        self.assertEqual(
            inputs.specification(rules, "DCE.m2701", "2026-11-02")["lot_size"], 10.0
        )
        with self.assertRaisesRegex(ValueError, "specification"):
            inputs.specification(rules, "DCE.m2611", "2026-11-02")
        with self.assertRaisesRegex(ValueError, "specification"):
            inputs.specification(rules, "DCE.new2701", "2026-11-02")

    def test_launch_batch_lifecycle_contracts_anchor_to_product_launch_date(self):
        rules = {
            "specifications": [
                {
                    "exchange": "CZCE",
                    "product": "SO",
                    "full_symbol": "",
                    "valid_from": "2026-11-12",
                    "valid_to": "",
                    "lot_size": 20.0,
                    "tick_size": 1.0,
                    "valid_from_phase": "date",
                    "valid_to_phase": "date",
                    "valid_from_trade_date": "",
                    "valid_to_trade_date": "",
                }
            ],
            "lifecycle_calendars": {
                "2026": {"closed_weekdays": []},
                "2027": {"closed_weekdays": [], "assumption": {"test": True}},
            },
        }
        # SO705: rolling date would be in May 2026, which predates product launch. Anchors to launch date.
        listing_705, expires_705, _ = inputs.new_lifecycle(rules, "CZCE.SO705", "2026-11-12")
        self.assertEqual(listing_705, "2026-11-12")
        # SO711: rolling date would be 2026-11-16 (after launch date). Anchors to launch date.
        listing_711, expires_711, _ = inputs.new_lifecycle(rules, "CZCE.SO711", "2026-11-12")
        self.assertEqual(listing_711, "2026-11-12")
        self.assertTrue(listing_711 <= "2026-11-12" <= expires_711)

    def test_source_document_change_cannot_silently_keep_approved_rule(self):
        response = type(
            "Response",
            (),
            {
                "status_code": 200,
                "content": b"changed official document",
                "headers": {},
            },
        )()
        source = {"url": "https://www.shfe.com.cn/rule.pdf", "sha256": "a" * 64}
        with patch.object(rule_audit, "fetch_source", return_value=response):
            with self.assertRaisesRegex(ValueError, "changed"):
                rule_audit.check_rule_sources({"sources": [source]}, {})

    def test_cffex_carry_requires_verified_catalog_and_respects_expiry(self):
        baseline = [
            {
                "date": "2026-10-30",
                "exchange": "CFFEX",
                "symbol": "IF2611",
                "open_fee": 1,
            }
        ]
        with self.assertRaisesRegex(ValueError, "catalog"):
            inputs.cffex_daily(baseline, [], ["2026-11-02"], catalog_verified=False)
        rows = inputs.cffex_daily(baseline, [], ["2026-11-02"], catalog_verified=True)
        self.assertEqual(rows[0]["date"], "2026-11-02")
        self.assertEqual(baseline[0]["date"], "2026-10-30")


if __name__ == "__main__":
    unittest.main()


class NormalizedRecordTests(unittest.TestCase):
    def test_csv_margins_become_numbers_and_missing_values_fail(self):
        rules = {
            "specifications": [
                {
                    "exchange": "DCE",
                    "product": "m",
                    "full_symbol": "",
                    "valid_from": "2020-01-01",
                    "valid_to": "",
                    "lot_size": 10.0,
                    "tick_size": 1.0,
                    "valid_from_phase": "date",
                }
            ]
        }
        archive = {
            "contracts": [
                {
                    "id": 1,
                    "symbol": "DCE.m2701",
                    "listing_date": "2026-01-01",
                    "expiry_date": "2027-01-15",
                }
            ],
            "specs": [
                {
                    "contract_id": 1,
                    "lot_size": 10.0,
                    "tick_size": 1.0,
                    "trading_date": "2026-01-01",
                    "trading_date_to": "2027-01-16",
                }
            ],
        }
        record = {
            "date": "2026-11-02",
            "exchange": "DCE",
            "symbol": "m2701",
            "fee_type": "cny_per_lot",
            "buy_margin_percent": "10.0",
            "sell_margin_percent": "11.0",
            "open_fee": "1",
            "close_yesterday_fee": "1",
            "close_today_fee": "0",
            "intraday_open_fee": "",
        }
        row = inputs.normalized_rows([record], archive, rules, {}, {})[0]
        self.assertIsInstance(row["buy_margin_percent"], float)
        self.assertEqual(row["buy_margin_percent"], 10.0)
        record["buy_margin_percent"] = ""
        with self.assertRaisesRegex(ValueError, "margin"):
            inputs.normalized_rows([record], archive, rules, {}, {})


class FreshnessTests(unittest.TestCase):
    def test_redirect_checks_deadline_before_each_hop(self):
        response = type(
            "Response",
            (),
            {
                "status_code": 302,
                "headers": {"Location": "https://www.dce.com.cn/new"},
                "close": lambda self: None,
            },
        )()
        with (
            patch.dict(
                "os.environ",
                {"FUTURE_META_ACCESS_DEADLINE": "2026-11-02T12:00:00+00:00"},
            ),
            patch.object(
                access,
                "now",
                side_effect=[
                    datetime.fromisoformat("2026-11-02T11:59:59+00:00"),
                    datetime.fromisoformat("2026-11-02T12:00:01+00:00"),
                ],
            ),
            patch.object(access.requests, "request", return_value=response) as request,
        ):
            with self.assertRaises(access.AccessWindowClosed):
                access.request("GET", "https://www.dce.com.cn/old")
            self.assertEqual(request.call_count, 1)

    def test_same_date_cffex_revision_is_rejected_before_carry(self):
        import hashlib

        prior = {
            "date": "2026-10-19",
            "url": "http://www.cffex.com.cn/old.csv",
            "sha256": hashlib.sha256(b"approved").hexdigest(),
        }
        store = type("Store", (), {"get": lambda self, *a, **k: b"revised"})()
        with self.assertRaisesRegex(ValueError, "revised"):
            inputs.verify_cffex_anchor(
                store, prior, [("2026-10-19", prior["url"])], "2026-10-30"
            )


class DatedMetadataCompletenessTests(unittest.TestCase):
    def test_known_shfe_contract_still_requires_its_current_dated_cbi(self):
        rules = {
            "specifications": [
                {
                    "exchange": "SHFE",
                    "product": "cu",
                    "full_symbol": "",
                    "valid_from": "2020-01-01",
                    "valid_to": "",
                    "lot_size": 5.0,
                    "tick_size": 10.0,
                    "valid_from_phase": "date",
                }
            ]
        }
        archive = {
            "contracts": [
                {
                    "id": 1,
                    "symbol": "SHFE.cu2701",
                    "listing_date": "2026-01-01",
                    "expiry_date": "2027-01-15",
                }
            ],
            "specs": [
                {
                    "contract_id": 1,
                    "lot_size": 5.0,
                    "tick_size": 10.0,
                    "trading_date": "2026-01-01",
                    "trading_date_to": "2027-01-16",
                }
            ],
        }
        record = {
            "date": "2026-11-02",
            "exchange": "SHFE",
            "symbol": "cu2701",
            "fee_type": "rate_per_10k",
            "buy_margin_percent": 10.0,
            "sell_margin_percent": 11.0,
            "open_fee": 0.5,
            "close_yesterday_fee": 0.5,
            "close_today_fee": 0.5,
        }
        with self.assertRaisesRegex(ValueError, "dated official CBI"):
            inputs.normalized_rows([record], archive, rules, {}, {})


class CbiConflictTests(unittest.TestCase):
    def test_conflicting_dated_rows_are_not_resolved_by_last_write(self):
        body = {
            "report_date": "20261102",
            "ContractBaseInfo": [
                {
                    "TRADINGDAY": "20261102",
                    "INSTRUMENTID": "cu2701",
                    "OPENDATE": "20260101",
                    "EXPIREDATE": "20270115",
                },
                {
                    "TRADINGDAY": "20261102",
                    "INSTRUMENTID": "cu2701",
                    "OPENDATE": "20260101",
                    "EXPIREDATE": "20270116",
                },
            ],
        }
        with self.assertRaisesRegex(ValueError, "Conflicting"):
            inputs.cbi_lifecycles(body, "SHFE", "2026-11-02")


class FeeNormalizationTests(unittest.TestCase):
    def test_zero_and_externally_tagged_fee_specs(self):
        self.assertEqual(inputs.fee("cny_per_lot", 0), "Zero")
        self.assertEqual(inputs.fee("rate_per_10k", -0.0), "Zero")
        self.assertEqual(
            inputs.fee("cny_per_lot", 2.5), {"CnyPerLot": {"amount": 2.5}}
        )
        self.assertEqual(
            inputs.fee("rate_per_10k", 0.5),
            {"TurnoverRatePerTenThousand": {"rate": 0.5}},
        )
        self.assertIsNone(inputs.fee("cny_per_lot", None, optional=True))


class Schema5InputAdaptationTests(unittest.TestCase):
    def test_cffex_baseline_recovers_unit_from_nonzero_legs(self):
        archive = {
            "contracts": [
                {
                    "id": 1,
                    "symbol": "CFFEX.IF2611",
                    "listing_date": "2026-01-01",
                    "expiry_date": "2026-12-31",
                },
                {
                    "id": 2,
                    "symbol": "CFFEX.IC2612",
                    "listing_date": "2026-01-01",
                    "expiry_date": "2026-12-31",
                },
            ],
            "fees": [
                {
                    "contract_id": 1,
                    "trading_date": "2026-10-29",
                    "trading_date_to": "2027-01-01",
                    "buy_margin_percent": 12.0,
                    "sell_margin_percent": 12.5,
                    "open_fee": "Zero",
                    "close_yesterday_fee": "Zero",
                    "close_today_fee": {"TurnoverRatePerTenThousand": {"rate": 0.23}},
                    "intraday_open_fee": None,
                },
                {
                    "contract_id": 2,
                    "trading_date": "2026-10-29",
                    "trading_date_to": "2027-01-01",
                    "buy_margin_percent": 12.0,
                    "sell_margin_percent": 12.0,
                    "open_fee": "Zero",
                    "close_yesterday_fee": "Zero",
                    "close_today_fee": "Zero",
                    "intraday_open_fee": None,
                },
            ],
        }
        rows = inputs.cffex_baseline(archive, "2026-10-30")
        by_sym = {r["symbol"]: r for r in rows}
        self.assertEqual(by_sym["IF2611"]["fee_type"], "rate_per_10k")
        self.assertEqual(by_sym["IF2611"]["buy_margin_percent"], 12.0)
        self.assertEqual(by_sym["IF2611"]["sell_margin_percent"], 12.5)
        self.assertEqual(by_sym["IF2611"]["open_fee"], 0.0)
        self.assertEqual(by_sym["IF2611"]["close_today_fee"], 0.23)
        self.assertEqual(by_sym["IC2612"]["fee_type"], "cny_per_lot")

        archive["fees"][0]["open_fee"] = {"CnyPerLot": {"amount": 1.0}}
        with self.assertRaisesRegex(ValueError, "mixed nonzero"):
            inputs.cffex_baseline(archive, "2026-10-30")

    def test_cffex_baseline_matches_real_inspect_archive_output(self):
        import base64
        import json
        import subprocess
        import tempfile

        sample_archive_bytes = base64.b64decode(
            "KLUv/WAGAd0KAFQRBUZNRVQA/XBPtkTGvd8x+/qI+3qi/AC2lLQDACRAAPA/ABRAJEAFAAAIQAICQAEA4D8CAPA/AgICAAMBFXBlbmRpbmcgZXhjaGFuZ2UgcnVsZQICAQMA4D8BAgUcICgiJEAECgpDWkNFLlNSODAxAfs+hgH7FIkUyKIB+6ClHgpEQ0UubDI2MTFGAftMnwH7SqIjC1NIRkUuY3UyN+qfAAQAABaJ/ADc+bAB/KBLubQBAKKl/ADLmdYB/KDdW9oCTKL8oHwB0gH8oPz11QMC/KDJ0dIAAwD7+ogB+xaJAvtMn/tMogAAAQEARPww0FkAAgIBB/xQbQYAAwMCAQEB+9ifAQEB/KAOutIDoKEy1gAEBAAAAB0Aaxva5Ss8r/LQahA+wBJEIvc8I9gajAJXj2hYIKyEmwcGtoD5wGSWtisQljN7xGqSFueAODgLrIB2rCgGN0AbCMAJ"
        )

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive_path = root / "sample.fmeta.zst"
            inspected_path = root / "archive.json"
            archive_path.write_bytes(sample_archive_bytes)
            subprocess.run(
                [
                    "cargo",
                    "run",
                    "-q",
                    "-p",
                    "future-meta-tools",
                    "--locked",
                    "--",
                    "inspect-archive",
                    "--archive",
                    str(archive_path),
                    "--out",
                    str(inspected_path),
                ],
                cwd=Path(__file__).resolve().parents[1],
                check=True,
            )
            archive = json.loads(inspected_path.read_text())

        # Keep the real serialized FeeArchive fee records untouched; only relabel one contract as CFFEX.
        for contract in archive["contracts"]:
            if contract["id"] == 10:
                contract["symbol"] = "CFFEX.IF1801"
                break
        else:
            self.fail("Expected contract id 10 in V1_BYTES fixture")

        rows = inputs.cffex_baseline(archive, "2018-01-05")
        self.assertEqual(len(rows), 1)
        row = rows[0]
        self.assertEqual(row["symbol"], "IF1801")
        self.assertEqual(row["fee_type"], "cny_per_lot")
        self.assertEqual(row["buy_margin_percent"], 7.0)
        self.assertEqual(row["sell_margin_percent"], 7.0)
        self.assertEqual(row["open_fee"], 3.0)
        self.assertEqual(row["close_yesterday_fee"], 0.0)
        self.assertEqual(row["close_today_fee"], 0.0)
        self.assertIsNone(row["intraday_open_fee"])

    def test_multigen_identity_lookup_and_spec_effective_at_gates(self):
        rules = {
            "specifications": [
                {
                    "exchange": "CZCE",
                    "product": "SR",
                    "full_symbol": "",
                    "valid_from": "2026-10-29T21:00:00+08:00",
                    "valid_to": "",
                    "lot_size": 10.0,
                    "tick_size": 1.0,
                    "valid_from_phase": "instant",
                    "valid_from_trade_date": "2026-10-30",
                }
            ],
            "lifecycle_calendars": {
                "2026": {"closed_weekdays": []},
                "2027": {"closed_weekdays": []},
                "2028": {"closed_weekdays": [], "assumption": {"test": 2028}},
            },
        }
        archive = {
            "contracts": [
                {
                    "id": 1,
                    "symbol": "CZCE.SR801",
                    "listing_date": "2017-01-16",
                    "expiry_date": "2018-01-12",
                }
            ],
            "specs": [
                {
                    "contract_id": 1,
                    "lot_size": 10.0,
                    "tick_size": 1.0,
                    "trading_date": "2017-01-16",
                    "trading_date_to": "2018-01-13",
                }
            ],
        }
        record = {
            "date": "2027-01-18",
            "exchange": "CZCE",
            "symbol": "SR801",
            "fee_type": "cny_per_lot",
            "buy_margin_percent": 7.0,
            "sell_margin_percent": 7.0,
            "open_fee": 3.0,
            "close_yesterday_fee": 3.0,
            "close_today_fee": 0.0,
        }
        exceptions = {}
        rows = inputs.normalized_rows([record], archive, rules, {}, exceptions)
        self.assertEqual(len(rows), 1)
        # New 2028 generation listed after 2026-10-30 does not collide with 2018 generation
        # and drops instant pre-history timestamp.
        self.assertIsNone(rows[0]["spec_effective_at"])
        self.assertEqual(rows[0]["spec_trade_date"], rows[0]["listing_date"])
        self.assertIn(f"CZCE.SR801@{rows[0]['listing_date']}", exceptions["assumed_expiry"])

    def test_observed_and_pending_expiry_revisions_propagate_and_clear_assumptions(self):
        rules = {
            "specifications": [
                {
                    "exchange": "CFFEX",
                    "product": "IF",
                    "full_symbol": "",
                    "valid_from": "2020-01-01",
                    "valid_to": "",
                    "lot_size": 300.0,
                    "tick_size": 0.2,
                    "valid_from_phase": "date",
                }
            ],
            "lifecycle_calendars": {
                "2026": {"closed_weekdays": []},
                "2027": {"closed_weekdays": []},
            },
        }
        archive = {
            "contracts": [
                {
                    "id": 1,
                    "symbol": "CFFEX.IF2701",
                    "listing_date": "2026-11-23",
                    "expiry_date": "2027-01-22",  # Stale assumed date -> real 3rd Friday is 2027-01-15
                },
                {
                    "id": 2,
                    "symbol": "CFFEX.IF2702",
                    "listing_date": "2026-12-21",
                    "expiry_date": "2027-02-26",  # Stale pending -> real 3rd Friday is 2027-02-19
                },
            ],
            "specs": [
                {"contract_id": 1, "lot_size": 300.0, "tick_size": 0.2, "trading_date": "2026-11-23", "trading_date_to": "2027-01-23"},
                {"contract_id": 2, "lot_size": 300.0, "tick_size": 0.2, "trading_date": "2026-12-21", "trading_date_to": "2027-02-27"},
            ],
        }
        exceptions = {
            "assumptions": {"calendar-old": {"placeholder": True}},
            "assumed_expiry": {
                "CFFEX.IF2701@2026-11-23": "calendar-old",
                "CFFEX.IF2702@2026-12-21": "calendar-old",
            },
            "without_observations": ["CFFEX.IF2702@2026-12-21"],
        }
        revisions = []
        seen = {}
        rows = inputs.normalized_rows(
            [
                {
                    "date": "2026-12-11",
                    "exchange": "CFFEX",
                    "symbol": "IF2701",
                    "fee_type": "rate_per_10k",
                    "buy_margin_percent": 12.0,
                    "sell_margin_percent": 12.0,
                    "open_fee": 0.23,
                    "close_yesterday_fee": 0.23,
                    "close_today_fee": 2.3,
                }
            ],
            archive,
            rules,
            {},
            exceptions,
            expiry_revisions=revisions,
            seen_revisions=seen,
        )
        inputs.reconcile_pending_expiry_revisions(archive, rules, exceptions, revisions, seen)
        self.assertEqual(rows[0]["expiry_date"], "2027-01-15")
        self.assertEqual(
            revisions,
            [
                {"symbol": "CFFEX.IF2701", "listing_date": "2026-11-23", "expiry_date": "2027-01-15"},
                {"symbol": "CFFEX.IF2702", "listing_date": "2026-12-21", "expiry_date": "2027-02-19"},
            ],
        )
        self.assertEqual(exceptions["assumed_expiry"], {})
        self.assertEqual(exceptions["assumptions"], {})


class TradingSuspensionTests(unittest.TestCase):
    def _sample_rule(self, **overrides):
        rule = {
            "exchange": "CZCE",
            "product": "JR",
            "full_symbol": "",
            "suspended_from": "2026-12-31",
            "resumed_from": "",
            "notice_no": "郑商发〔2026〕215号",
            "source_url": "https://www.czce.com.cn/cn/gyjys/jysdt/ggytz/webinfo/2026/12/0fe72853c5e940b9a5267fb876e41211.htm",
            "source_sha256": "0b9b060b4abd9b073951c1299f3da6a40c56447f281990d2d866efab1a6f1241",
        }
        rule.update(overrides)
        return rule

    def test_checked_in_official_rules_trading_suspensions_are_valid(self):
        rules = json.loads(
            (Path(__file__).resolve().parents[1] / "config/official-rules.json").read_text(
                encoding="utf-8"
            )
        )
        validated = inputs.validate_trading_suspensions(rules)
        pairs = {(r["exchange"], r["product"], r["suspended_from"]) for r in validated}
        self.assertIn(("CZCE", "JR", "2026-12-31"), pairs)
        self.assertIn(("CZCE", "WH", "2026-12-31"), pairs)

    def test_validate_trading_suspensions_rejects_invalid_and_overlapping_rules(self):
        for bad in [
            self._sample_rule(exchange="BAD"),
            self._sample_rule(product="", full_symbol=""),
            self._sample_rule(source_url="https://www.shfe.com.cn/notice.htm"),
            self._sample_rule(source_sha256="not-a-sha"),
            self._sample_rule(notice_no="   "),
            self._sample_rule(resumed_from="2026-12-31"),
            self._sample_rule(resumed_from="2026-12-30"),
        ]:
            with self.assertRaises(ValueError):
                inputs.validate_trading_suspensions({"trading_suspensions": [bad]})

        with self.assertRaisesRegex(ValueError, "Overlapping"):
            inputs.validate_trading_suspensions(
                {
                    "trading_suspensions": [
                        self._sample_rule(suspended_from="2026-12-31", resumed_from=""),
                        self._sample_rule(
                            full_symbol="CZCE.JR701",
                            suspended_from="2027-01-04",
                            resumed_from="",
                        ),
                    ]
                }
            )

        # Disjoint sequential intervals for the same product are allowed.
        ok = inputs.validate_trading_suspensions(
            {
                "trading_suspensions": [
                    self._sample_rule(suspended_from="2026-12-31", resumed_from="2027-01-05"),
                    self._sample_rule(suspended_from="2027-01-10", resumed_from=""),
                ]
            }
        )
        self.assertEqual(len(ok), 2)

    def test_normalized_rows_rejects_observation_during_suspension_and_allows_after_resumption(self):
        rules = {
            "specifications": [
                {
                    "exchange": "CZCE",
                    "product": "JR",
                    "full_symbol": "",
                    "valid_from": "2010-01-01",
                    "valid_to": "",
                    "lot_size": 20.0,
                    "tick_size": 1.0,
                    "valid_from_phase": "date",
                }
            ],
            "trading_suspensions": [
                self._sample_rule(suspended_from="2026-12-31", resumed_from="2027-01-05")
            ],
        }
        archive = {
            "contracts": [
                {
                    "id": 1,
                    "symbol": "CZCE.JR701",
                    "listing_date": "2026-01-19",
                    "expiry_date": "2027-01-15",
                }
            ],
            "specs": [
                {
                    "contract_id": 1,
                    "lot_size": 20.0,
                    "tick_size": 1.0,
                    "trading_date": "2026-01-19",
                    "trading_date_to": "2027-01-16",
                }
            ],
        }
        record = {
            "date": "2026-12-31",
            "exchange": "CZCE",
            "symbol": "JR701",
            "fee_type": "cny_per_lot",
            "buy_margin_percent": 15.0,
            "sell_margin_percent": 15.0,
            "open_fee": 3.0,
            "close_yesterday_fee": 3.0,
            "close_today_fee": 3.0,
        }
        with self.assertRaisesRegex(ValueError, "during approved trading suspension"):
            inputs.normalized_rows([record], archive, rules, {}, {})

        resumed = dict(record, date="2027-01-05")
        rows = inputs.normalized_rows([resumed], archive, rules, {}, {})
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["symbol"], "CZCE.JR701")

    def test_resolve_trading_suspensions_scopes_to_active_identities_and_snapshots(self):
        rules = {
            "trading_suspensions": [
                self._sample_rule(product="JR", suspended_from="2026-12-31", resumed_from="2027-01-05"),
                self._sample_rule(product="WH", suspended_from="2026-12-31", resumed_from=""),
            ]
        }
        archive = {
            "contracts": [
                {"id": 1, "symbol": "CZCE.JR611", "listing_date": "2025-11-17", "expiry_date": "2026-11-13"},
                {"id": 2, "symbol": "CZCE.JR701", "listing_date": "2026-01-19", "expiry_date": "2027-01-15"},
                {"id": 3, "symbol": "CZCE.SR701", "listing_date": "2026-01-19", "expiry_date": "2027-01-15"},
            ]
        }
        snapshots = [
            {
                "exchange": "CZCE",
                "trade_date": "2026-12-30",
                "rows": [
                    {"symbol": "CZCE.WH711", "listing_date": "2026-12-30", "expiry_date": "2027-11-12"}
                ],
            }
        ]
        resolved = inputs.resolve_trading_suspensions(
            archive, rules, ["2026-12-30", "2026-12-31"], snapshots
        )
        self.assertEqual(
            resolved,
            [
                {
                    "symbol": "CZCE.JR701",
                    "listing_date": "2026-01-19",
                    "suspended_from": "2026-12-31",
                    "resumed_from": "2027-01-05",
                },
                {
                    "symbol": "CZCE.WH711",
                    "listing_date": "2026-12-30",
                    "suspended_from": "2026-12-31",
                    "resumed_from": None,
                },
            ],
        )
        # On resumption day alone, JR701 is no longer suspended while WH711 remains suspended.
        after_resume = inputs.resolve_trading_suspensions(archive, rules, ["2027-01-05"], snapshots)
        self.assertEqual([item["symbol"] for item in after_resume], ["CZCE.WH711"])
