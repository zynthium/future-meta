from __future__ import annotations

import ast
import base64
import datetime as dt
import hashlib
import http.server
import importlib.util
import json
import os
from pathlib import Path
import socket
import socketserver
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
PY_SRC_DIR = ROOT / "crates/future-meta-py/python"
FIXTURE_V1_PATH = ROOT / "crates/future-meta/tests/fixtures/wire_v5_sample.fmeta.zst"
FIXTURE_V2_PATH = ROOT / "crates/future-meta/tests/fixtures/wire_v5_sample_v2.fmeta.zst"
PYI_PATH = PY_SRC_DIR / "future_meta/__init__.pyi"
INIT_PATH = PY_SRC_DIR / "future_meta/__init__.py"

if importlib.util.find_spec("future_meta") is None:
    sys.path.insert(0, str(PY_SRC_DIR))
import future_meta  # noqa: E402

TZ8 = dt.timezone(dt.timedelta(hours=8))

# Compact zstd-compressed payloads for schema, validation, and DST tests.
V4_ZST_BYTES = base64.b64decode(
    "KLUv/QBoPQoAVhA/KzBZBw70k4IVnbwE44cL9vguJfwOTLTiuWDOUnLrdWkiqGVFe/c4anvLlAI0ADYAMwAthmsGY81aNMS/rrX215jrx651PHBA/IgPmGz88JfYK/oO4uYdd5ZYkUlNUUTrumkT4sABEgllEtMQFkJ5/qDywDvMr7vML4lYSCXIJoPKEAhw/IgbzogVAP2Yq7+vdStmqzFarpnqtboFW97//Jy8gyA9TVXl/VEf07cw6E80fuT9wy3VNy/hDvsPW5nYVpANp1MqOIKe+X+g+TkB7g7D0QlQfp9Hg7z//yed/1+/rwdkoy14rf3UjGyN/7vrHXf215/Opbz1C9UGHyCgTGbsYh8pxNUJzwwGA9AcwA9wOGKJAPoAgTrPwNZGwdUDDWOzYjtAch9YV/sR0e0SEH4yHZz5Gp4WxifaA6kwBv5gruIE"
)
V6_ZST_BYTES = base64.b64decode(
    "KLUv/QBoNQoAVtA+KzBZBw70k4IVnbwE44cLFt7vUsLvwEQrngvmLCW3XpcmglpWtHePa37LlAI0ADYAMgCuxosWa9FctcS/rrX215nrw641TPAADIERmSwM8ZfoK/qWczOPO0+syOSmOKp1/cQRdQQBk0mFItsUGMJ4flmJ6CHm32Hmn0guJVOEo0lpCgUADIEd3oAXAf2Zq7+vtUt2szVcL9oKxsIFO97/fF285ZCeqqrx/uiP6Vso+xONoHj/cEv13VO4AxyItVBurAin4zEZHvJnfmBo/k7uDgBEKcH4fR4P8f5/oHT+f/2+LpiR9uC1dlRTsjf+76553NlffzqX8dYvVBsfIKBMZuxiHynE1QnPDAYD0BzAD3A4YokA+gCBOs/A1kbB1QMNY7NiO0ByH1hX+xHR7RIQfjIdnPkanhbGJ9oDqTAG/mCu4gQ="
)
INVALID_HISTORY_RANGE_ZST_BYTES = base64.b64decode('KLUv/SBOcQIABUZNRVQA/XBPtkTGvd8x+9Sf+9Sf/AAdtdIBAAAAAAAAFEAAAAAAAAAkQAAAAQELU0hGRS5jdTI2MDUB+9SfAAEAAPvUnwD8AB210gAA')
MISSING_SPEC_ZST_BYTES = base64.b64decode('KLUv/SCJRQMABAUFRk1FVAD9cE+2RMa93zH71J/71J/8AB210gEAFEAAJEABAgICAAEBACRAAgELU0hGRS5jdTI2MDQB+9SfAAI1AQEAAAEBAAABAAAAAAAAAAkAaNB04YCKDWhXzchYFIOGgAwu4AQ=')
DST_1990_ZST_BYTES = base64.b64decode('KLUv/SB39QIA4kQSH7Al6Z6KxTkKS3LSOcEigyLc1H3FI0GOAEGVUDhMZAr/f/8wvx9ml1JrIEisLQCjRXT7OaeYjOgyBsKIwzzM44AUkvKJA6xpRQcAPEFYSKMFn4N2dSoHbSAAJw==')

# Derived from wire_v5_sample_v2: copper's fee starts June 1 to overlap DCE's Unknown rule.
PARTIAL_BATCH_ZST_BYTES = base64.b64decode('KLUv/WBiARUMALQTBUZNRVQA/XBPVGfvWuAx+/qI+3yi/AC2lLQEACRAAPA/ABRAJAYAAAhAAgJAAQDgPwIA8D8CAgIAAwEVcGVuZGluZyBleGNoYW5nZSBydWxlAgIBAwDgPwEpQDkAJEAGARwgKCIkJkAECgpDWkNFLlNSODAxAfs+hgH7FIkUyKIB+6ClHgpEQ0UubDI2MTFGAftMnwH7SqIjC1NIRkUuY3UyN+qfAAUAABaJ/ADc+bAB/KBLubQBAKKl/ADLmdYB/KDdW9oCTKL8oHwB0gH8oPz11QMC++qfAft8ovygydFENdYDA/t8ogAAAwD7+ogB+xaJAvtMn/tMogAAAQEARPww0FkAAgIBB/xQbQYAAwMCAQEB+9ifAQEB/KAOutID+/qg/KAbM9QAAAIAAAQEAMH8gBQBAQUFAAAAISAAAzHSxRJ5OHYQGeBrRMhzxe/jXWNU2OqBwAIWEO6BzcI+M3MKS8Ml16GgCCukXZ9wxJiknSPuLCvtObOpzbnNIYQ8')


def _assert_error(
    exc: future_meta.FutureMetaError,
    *,
    code: str,
    subcode: str | None = None,
    non_contract_kind: str | None = None,
    contract_id: int | None = None,
    symbol: str | None = None,
    leg: str | None = None,
) -> None:
    assert exc.code == code, f"expected code={code!r}, got {exc.code!r} ({exc})"
    assert exc.subcode == subcode, f"expected subcode={subcode!r}, got {exc.subcode!r}"
    assert exc.non_contract_kind == non_contract_kind, (
        f"expected non_contract_kind={non_contract_kind!r}, got {exc.non_contract_kind!r}"
    )
    assert exc.contract_id == contract_id, (
        f"expected contract_id={contract_id!r}, got {exc.contract_id!r}"
    )
    assert exc.symbol == symbol, f"expected symbol={symbol!r}, got {exc.symbol!r}"
    assert exc.leg == leg, f"expected leg={leg!r}, got {exc.leg!r}"


def _make_manifest(
    archive_bytes: bytes,
    mirror_url: str,
    *,
    schema_version: int = 5,
    generated_at: str = "2026-12-10T10:50:43.459459+00:00",
    history_start: str = "2018-01-02T00:00:00+08:00",
    history_end: str = "2026-12-10T00:00:00+08:00",
    sha256: str | None = None,
    size: int | None = None,
) -> bytes:
    digest = sha256 if sha256 is not None else hashlib.sha256(archive_bytes).hexdigest()
    return json.dumps(
        {
            "schema_version": schema_version,
            "data_version": "test-v1",
            "generated_at": generated_at,
            "history_start": history_start,
            "history_end": history_end,
            "artifact": "latest.fmeta.zst",
            "sha256": digest,
            "size": len(archive_bytes) if size is None else size,
            "mirrors": [mirror_url],
        }
    ).encode("utf-8")



# Original shared sample intentionally retains None margins for rejection coverage.
NULL_MARGIN_BYTES = base64.b64decode('KLUv/QBoNQoAVtA+KzBZBw70k4IVnbwE44cLFt7vUsLvwEQrngvmLCW3XpcmglpWtHePa37LlAI0ADYAMgCuxosWa9FctcS/rrX215nrw641TPAADIERmSwM8ZfoK/qWczOPO0+syOSmOKp1/cQRdQIBk0mFItsUGMJ4flmJ6CHm32Hmn0guJVOEo0lpCgUADIEd3oAXAf2Zq7+vtUt2szVcL9oKxsIFO97/fF285ZCeqqrx/uiP6Vso+xONoHj/cEv13VO4AxyItVBurAin4zEZHvJnfmBo/k7uDgBEKcH4fR4P8f5/oHT+f/2+LpiR9uC1dlRTsjf+76553NlffzqX8dYvVBsfIKBMZuxiHynE1QnPDAYD0BzAD3A4YokA+gCBOs/A1kbB1QMNY7NiO0ByH1hX+xHR7RIQfjIdnPkanhbGJ9oDqTAG/mCu4gQ=')

# Python 1.0 variants fill the shared samples' missing margins with explicit 12%.
V1_BYTES = base64.b64decode('KLUv/WAGAd0KAFQRBUZNRVQA/XBPtkTGvd8x+/qI+3qi/AC2lLQDACRAAPA/ABRAJEAFAAAIQAICQAEA4D8CAPA/AgICAAMBFXBlbmRpbmcgZXhjaGFuZ2UgcnVsZQICAQMA4D8BAgUcICgiJEAECgpDWkNFLlNSODAxAfs+hgH7FIkUyKIB+6ClHgpEQ0UubDI2MTFGAftMnwH7SqIjC1NIRkUuY3UyN+qfAAQAABaJ/ADc+bAB/KBLubQBAKKl/ADLmdYB/KDdW9oCTKL8oHwB0gH8oPz11QMC/KDJ0dIAAwD7+ogB+xaJAvtMn/tMogAAAQEARPww0FkAAgIBB/xQbQYAAwMCAQEB+9ifAQEB/KAOutIDoKEy1gAEBAAAAB0Aaxva5Ss8r/LQahA+wBJEIvc8I9gajAJXj2hYIKyEmwcGtoD5wGSWtisQljN7xGqSFueAODgLrIB2rCgGN0AbCMAJ')
V2_BYTES = base64.b64decode('KLUv/WBiAeULALYTTUMQySodkxfppgLK/cGDD2ZnRwDzVitCQe9TgqiIEYl6ILUP1FvbGAqWL5dvIDXA5BowNHSh6ugqoRck9UkSHEOE7C1TPQA/ADoAKxbOeEqdpJhaRs4ppYKSGlUPTD/n/Gifn+wMzgky/JgO1PyjHey+vQIU+LVks2rtyUoSTqQQVYWTQhARF6GoY9QwYT2aS7FZ5HkYH1QnBIUyEa7abBFoWppmABzNnkeDZNQJQSVQJrOBFJ1EBQeCMWD3DdCCP9kpzzmiAn36W7IpjV2EGCSo15LN5awnbTDh1sswJuu14nxgEqFejglQ8Ouy55eBj3qZAAUIv63Nz72cZXxWpk7/Oe488nL52/bPP/YZUK91aQo74FAvM5cOmpknpcesiNwFnvMlCzw3dObfil2KPVubZlYtISAAAzHSxRJ5OHYQGeBrRMhzxe/jXWNU2OqBwAIWEO6BzcI+M3MKS8Ml16GgCCukXZ9wxJiknSPuLCvtObOpzbnNIYQ8')
OTHER_ID_BYTES = base64.b64decode('KLUv/WAGAd0KAFQRBUZNRVQA/XBPtkTGvd8x+/qI+3qi/AC2lLQDACRAAPA/ABRAJEAFAAAIQAICQAEA4D8CAPA/AgICAAMBFXBlbmRpbmcgZXhjaGFuZ2UgcnVsZQICAQMA4D8BAgUcICgiJEAECgpDWkNFLlNSODAxAfs+hgH7FIkUyKIB+6ClHgpEQ0UubDI2MTFGAftMnwH7SqIkC1NIRkUuY3UyN+qfAAQAABaJ/ADc+bAB/KBLubQBAKKl/ADLmdYB/KDdW9oCTKL8oHwB0gH8oPz11QMC/KDJ0dIAAwD7+ogB+xaJAvtMn/tMogAAAQEARPww0FkAAgIBB/xQbQYAAwMCAQEB+9ifAQEB/KAOutIDoKEy1gAEBAAAAB0Aaxva5Ss8r/LQahA+wBJEIvc8I9gajAJXj2hYIKyEmwcGtoD5wGSWtisQljN7xGqSFueAODgLrIB2rCgGN0AbCMAJ')
NONCANONICAL_FEE_BYTES = base64.b64decode('KLUv/WAGAcUKACQRBUZNRVQA/XBPtkTGvd8x+/qI+3qi/AC2lLQDACRAAPA/ABRAJEAFAgIAQAEA4D8CAPA/AgICAAMBFXBlbmRpbmcgZXhjaGFuZ2UgcnVsZQICAQMA4D8BAgUcICgiJEAECgpDWkNFLlNSODAxAfs+hgH7FIkUyKIB+6ClHgpEQ0UubDI2MTFGAftMnwH7SqIjC1NIRkUuY3UyN+qfAAQAABaJ/ADc+bAB/KBLubQBAKKl/ADLmdYB/KDdW9oCTKL8oHwB0gH8oPz11QMC/KDJ0dIAAwD7+ogB+xaJAvtMn/tMogAAAQEARPww0FkAAgIBB/xQbQYAAwMCAQEB+9ifAQEB/KAOutIDoKEy1gAEBAAAAB0Aaxva5Ss8r/LQahA+wBJEIvc8I9gajAJXj2hYIKyEmwcGtoD5wGSWtisQljN7xGqSFueAcIAchAXXWFEMboA2EIAT')

class PythonBindingsTests(unittest.TestCase):
    def setUp(self):
        self.v1_bytes, self.v2_bytes = V1_BYTES, V2_BYTES
        self.meta = future_meta.FutureMeta.from_encoded_bytes(self.v1_bytes)
        self.meta2 = future_meta.FutureMeta.from_encoded_bytes(self.v2_bytes)

    def error(self, code, fn):
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            fn()
        self.assertIs(ctx.exception.code, future_meta.ErrorCode(code))
        return ctx.exception

    def checkpoint(self, **changes):
        data = dict(schema=2, archive_sha256=hashlib.sha256(self.v1_bytes).hexdigest(),
                    checked_through={ex.value: "2026-12-10" for ex in future_meta.Exchange},
                    last_success_at="2026-12-10T20:00:00+08:00",
                    exceptions=dict(assumed_expiry={}, without_observations=[]),
                    source_versions=dict(specifications=dict(approved_through="2026-12-01")))
        data.update(changes)
        return json.dumps(data).encode()

    def test_exports_stubs_and_enums(self):
        expected = "SCHEMA_VERSION Exchange TradingStatus FeeKind FeeLeg ErrorCode FutureMetaError FeeSpec ContractHandle ContractInfo ContractState PreparedContract Cursors TradingDayCursors UnmappedSlot RebindOutcome FutureMeta DownloadConfig Client load parse_contract_symbol product_symbol".split()
        self.assertEqual(future_meta.__all__, expected)
        for name in "Contract ContractFee ContractSpec PreparedFee FeeCursors UpdateState SnapshotDiagnostics ArchiveSummary ContractCandidate CoverageReport".split():
            self.assertFalse(hasattr(future_meta, name), name)
        for name in "fee_on fee_at spec_on spec_at fee_history spec_history fees_on handles_on prepare_fees prepare_fees_partial".split():
            self.assertFalse(hasattr(future_meta.FutureMeta, name), name)
        self.assertEqual(len(future_meta.ErrorCode), 23)
        import re
        rust_codes=set(re.findall(r'=> "([A-Z_]+)"', (ROOT / "crates/future-meta/src/error.rs").read_text().split('impl ErrorCode {')[1].split('impl fmt::Display')[0]))
        self.assertEqual(rust_codes,{code.value for code in future_meta.ErrorCode if code is not future_meta.ErrorCode.UNKNOWN})
        for enum in (future_meta.Exchange, future_meta.TradingStatus, future_meta.FeeKind, future_meta.FeeLeg, future_meta.ErrorCode, future_meta.ops.CoverageDateStatus):
            for value in enum:
                self.assertIsInstance(value, str)
                self.assertEqual(str(value), value.value)
        for path, module in [(PYI_PATH, future_meta), (PYI_PATH.with_name("ops.pyi"), future_meta.ops)]:
            tree = ast.parse(path.read_text(), feature_version=(3, 10))
            self.assertNotIn("Never", path.read_text())
            for node in tree.body:
                if isinstance(node, ast.ClassDef) and "_final" in [ast.unparse(d) for d in node.decorator_list]:
                    native = getattr(module, node.name)
                    with self.assertRaises(TypeError):
                        type("Sub", (native,), {})
                    expected_day = {"ContractInfo": {"is_active_on"}, "FutureMeta": {"resolve_on", "get_on", "all_on", "trading_day_cursors"}, "TradingDayCursors": {"advance_to", "advance_and_get", "advance_and_get_all"}, "UpdateState": {"is_date_covered", "check"}}.get(node.name,set())
                    for name in expected_day:
                        declarations=[m for m in node.body if isinstance(m,ast.FunctionDef) and m.name==name]
                        self.assertEqual(len(declarations),2)
                        self.assertEqual(ast.unparse(declarations[0].returns),"NoReturn")
                        self.assertTrue(any(isinstance(d,ast.Call) and ast.unparse(d.func)=="_deprecated" for d in declarations[0].decorator_list))
                    for member in node.body:
                        if isinstance(member, ast.FunctionDef):
                            self.assertTrue(hasattr(native, member.name), (node.name, member.name))
        err = future_meta.FutureMetaError("x", code="future", leg="OPEN", candidates=[] ,slot=0)
        self.assertIs(err.code, future_meta.ErrorCode.UNKNOWN)
        self.assertIs(err.leg, future_meta.FeeLeg.OPEN)
        self.assertEqual(err.candidates, ())
        self.assertIn("slot=0", repr(err))
        err_unknown_leg = future_meta.FutureMetaError("x", code="UNSUPPORTED_FEE_RULE", leg="FUTURE_LEG")
        self.assertIs(err_unknown_leg.leg, future_meta.FeeLeg.UNKNOWN)
        alias = future_meta.RebindOutcome[future_meta.Cursors]
        self.assertEqual(alias.__origin__, future_meta.RebindOutcome)
        self.assertEqual(alias.__args__, (future_meta.Cursors,))
        all_handles = self.meta.handles()
        self.assertEqual(len(all_handles), self.meta.diagnostics().contract_count)
        self.assertEqual([h.contract_id for h in all_handles], sorted(h.contract_id for h in all_handles))
        self.meta.validate_handle(all_handles[0])
        self.error("INVALID_HANDLE", lambda: self.meta2.validate_handle(all_handles[0]))

    def test_flat_state_prepared_and_history(self):
        h = self.meta2.resolve("SHFE.cu2701")
        state = self.meta2.get_on(h, "2026-12-10")
        self.assertEqual(state, self.meta2.get_on(state.symbol, dt.date(2026, 12, 10)))
        self.assertEqual(state.contract_id, h.contract_id)
        self.assertIs(state.exchange, future_meta.Exchange.SHFE)
        self.assertEqual(state.product, "SHFE.cu")
        self.assertEqual(state.lot_size, 5)
        self.assertEqual(state.tick_value, state.lot_size * state.tick_size)
        prepared = state.prepare()
        for name in "contract_id lot_size tick_size tick_value trading_status buy_margin_ratio sell_margin_ratio".split():
            self.assertEqual(getattr(state, name), getattr(prepared, name))
        for name in "buy_margin_amount sell_margin_amount open_amount close_yesterday_amount close_today_amount intraday_open_amount effective_intraday_open_amount".split():
            self.assertEqual(getattr(state, name)(100, 2), getattr(prepared, name)(100, 2))
        self.assertEqual(state.buy_margin_amount(100, 2), 100 * 2 * state.lot_size * state.buy_margin_percent / 100)
        self.assertIsInstance(state.open_fee, future_meta.FeeSpec)
        self.assertIn("ContractState", repr(state))
        self.assertIn("PreparedContract", repr(prepared))
        history = self.meta2.history(h)
        self.assertEqual(history, self.meta2.history(state.symbol))
        self.assertEqual(history[0].trading_date_from, min(x.trading_date_from for x in history))
        for a,b in zip(history,history[1:]):
            self.assertEqual(a.trading_date_to,b.trading_date_from)
            self.assertEqual(a.effective_to,b.effective_from)
        self.assertEqual(self.meta.history(self.meta.resolve_id(20)), [])
        for method,arg in [(self.meta2.all_on,"2026-12-10"),(self.meta2.all_at,"2026-12-10T09:00:00+08:00")]:
            states=method(arg)
            self.assertEqual([x.contract_id for x in states], sorted(x.contract_id for x in states))
            self.assertEqual(method(arg,product="SHFE.cu"), [x for x in states if x.product=="SHFE.cu"])
            self.assertTrue(any(x.symbol.endswith("F") for x in self.meta2.all_on("2026-06-01")))
            self.error("UNKNOWN_PRODUCT",lambda:method(arg,product="SHFE.zz"))
            self.error("PARSE_SYMBOL",lambda:method(arg,product="bad"))
        self.error("BEFORE_HISTORY",lambda:self.meta2.all_on("2010-01-01"))
        self.error("BEFORE_HISTORY",lambda:self.meta2.all_at("2010-01-01T00:00:00+08:00"))
        self.assertEqual(self.meta2.get_at(h,"2026-12-10T13:00:00Z").lot_size,10)

    def test_suspension_gap_and_resumption_error_mapping(self):
        # DCE.l2611F (contract_id=30) in V2_BYTES has a real fee gap on 2026-01-07..2026-01-11
        # (2026-01-06T21:00..2026-01-09T21:00+08:00) followed by resumption on 2026-01-12.
        h = self.meta2.resolve("DCE.l2611F")
        self.assertEqual(self.meta2.contract(h).contract_id, 30)
        self.assertTrue(self.meta2.contract(h).is_active_on("2026-01-08"))
        self.assertEqual(len(self.meta2.history(h)), 3)

        # Inside gap: get_on and get_at raise NO_VERSION_AT; all_on and all_at exclude contract.
        err_day = self.error("NO_VERSION_AT", lambda: self.meta2.get_on(h, "2026-01-08"))
        self.assertEqual(err_day.contract_id, 30)
        self.assertEqual(err_day.symbol, "DCE.l2611F")
        err_inst = self.error(
            "NO_VERSION_AT",
            lambda: self.meta2.get_at(h, "2026-01-08T10:00:00+08:00"),
        )
        self.assertEqual(err_inst.contract_id, 30)
        self.assertEqual(err_inst.symbol, "DCE.l2611F")
        self.assertFalse(any(s.symbol == "DCE.l2611F" for s in self.meta2.all_on("2026-01-08")))
        self.assertFalse(
            any(s.symbol == "DCE.l2611F" for s in self.meta2.all_at("2026-01-08T10:00:00+08:00"))
        )

        # Cursors traverse across active -> gap (NO_VERSION_AT) -> resumed cleanly.
        day_cursor = self.meta2.trading_day_cursors([h], "2026-01-04")
        self.assertEqual(day_cursor.current(0).open_amount(100, 1), 2.0)
        self.assertAlmostEqual(day_cursor.current(0).buy_margin_ratio, 0.08)
        day_cursor.advance_to("2026-01-08")
        self.assertIs(day_cursor.current_all()[0].code, future_meta.ErrorCode.NO_VERSION_AT)
        self.error("NO_VERSION_AT", lambda: day_cursor.current(0))
        day_cursor.advance_to("2026-01-12")
        self.assertEqual(self.meta2.get_on(h, "2026-01-12").buy_margin_percent, 9.0)
        self.assertIs(day_cursor.current_all()[0].code, future_meta.ErrorCode.UNSUPPORTED_FEE_RULE)

        inst_cursor = self.meta2.cursors([h], "2026-01-04T09:00:00+08:00")
        self.assertEqual(inst_cursor.current(0).open_amount(100, 1), 2.0)
        inst_cursor.advance_to("2026-01-08T10:00:00+08:00")
        self.assertIs(inst_cursor.current_all()[0].code, future_meta.ErrorCode.NO_VERSION_AT)
        inst_cursor.advance_to("2026-01-09T21:00:00+08:00")
        self.assertEqual(
            self.meta2.get_at(h, "2026-01-09T21:00:00+08:00").buy_margin_percent,
            9.0,
        )
        self.assertIs(inst_cursor.current_all()[0].code, future_meta.ErrorCode.UNSUPPORTED_FEE_RULE)

    def test_contract_metadata_and_universe(self):
        h = self.meta.resolve("SHFE.cu2701")
        info = self.meta.contract("SHFE.cu2701")
        self.assertIsInstance(info, future_meta.ContractInfo)
        self.assertEqual(info, self.meta.contract(h))
        self.assertEqual(hash(info), hash(self.meta.contract(h)))
        self.assertIn("ContractInfo", repr(info))
        self.assertEqual(info.contract_id, h.contract_id)
        self.assertEqual(info.handle, h)
        self.assertIs(info.exchange, future_meta.Exchange.SHFE)
        self.assertEqual(info.product, "SHFE.cu")
        self.assertEqual(info.symbol, "SHFE.cu2701")
        self.assertFalse(info.is_monthly_average)
        self.assertEqual(info.listing_date, dt.date(2026, 1, 16))
        self.assertIsNone(info.expiry_date)
        self.assertFalse(info.is_active_on("2026-01-15"))
        self.assertTrue(info.is_active_on(dt.date(2026, 1, 16)))
        self.assertTrue(info.is_active_on("2099-12-31"))

        # DCE monthly-average F contract
        f_info = self.meta.contract("DCE.l2611F")
        self.assertIs(f_info.exchange, future_meta.Exchange.DCE)
        self.assertEqual(f_info.product, "DCE.l")
        self.assertTrue(f_info.is_monthly_average)
        self.assertIsNotNone(f_info.listing_date)
        self.assertIsNotNone(f_info.expiry_date)
        self.assertTrue(f_info.is_active_on(f_info.listing_date))
        self.assertTrue(f_info.is_active_on(f_info.expiry_date))
        self.assertFalse(f_info.is_active_on(f_info.listing_date - dt.timedelta(days=1)))
        self.assertFalse(f_info.is_active_on(f_info.expiry_date + dt.timedelta(days=1)))

        # Pending-listing contract (empty fee history) is still inspectable via contract() and contracts()
        pending = self.meta.resolve_id(20)
        self.assertIsNotNone(pending)
        self.assertEqual(self.meta.history(pending), [])
        pending_info = self.meta.contract(pending)
        self.assertEqual(pending_info.contract_id, 20)
        self.assertEqual(pending_info.handle, pending)
        self.assertEqual(pending_info.symbol, "CZCE.SR801")
        self.assertIs(pending_info.exchange, future_meta.Exchange.CZCE)
        self.assertEqual(pending_info.product, "CZCE.SR")
        self.assertFalse(pending_info.is_monthly_average)
        self.assertIsNotNone(pending_info.listing_date)
        self.assertIsNotNone(pending_info.expiry_date)
        self.assertTrue(pending_info.is_active_on(pending_info.listing_date))
        self.assertFalse(pending_info.is_active_on(pending_info.listing_date - dt.timedelta(days=1)))

        # Multi-generation symbol string raises AMBIGUOUS_CONTRACT; handle disambiguates
        err = self.error("AMBIGUOUS_CONTRACT", lambda: self.meta.contract("CZCE.SR801"))
        self.assertEqual(len(err.candidates or ()), 2)
        gen1 = self.meta.resolve_on("CZCE.SR801", "2018-01-02")
        self.assertEqual(self.meta.contract(gen1).symbol, "CZCE.SR801")
        self.assertNotEqual(self.meta.contract(gen1).contract_id, pending_info.contract_id)

        # Error paths and cross-snapshot inequality
        self.error("PARSE_SYMBOL", lambda: self.meta.contract("SHFE.au2004C308"))
        self.error("UNKNOWN_CONTRACT", lambda: self.meta.contract("SHFE.cu2999"))
        self.error("INVALID_HANDLE", lambda: self.meta2.contract(h))
        self.error("INVALID_TRADING_DATE", lambda: info.is_active_on("2026-02-30"))
        with self.assertRaises(TypeError):
            info.is_active_on(dt.datetime(2026, 12, 10, tzinfo=TZ8))
        self.assertNotEqual(info, self.meta2.contract("SHFE.cu2701"))

        # Universe enumeration matches handles() 1:1 in ascending contract_id order
        all_infos = self.meta.contracts()
        all_handles = self.meta.handles()
        self.assertEqual(len(all_infos), len(all_handles))
        self.assertEqual([c.handle for c in all_infos], all_handles)
        self.assertEqual([c.contract_id for c in all_infos], sorted(c.contract_id for c in all_infos))
        self.assertIn(pending_info, all_infos)

    def test_errors_and_symbols(self):
        err=self.error("AMBIGUOUS_CONTRACT",lambda:self.meta.resolve("CZCE.SR801"))
        self.assertIsInstance(err.candidates,tuple)
        self.assertEqual(len(err.candidates),2)
        for c in err.candidates:
            self.assertIsInstance(c,future_meta.ops.ContractCandidate)
            self.assertEqual(hash(c),hash(c))
            self.assertLess(c.listing_date,c.expiry_date)
        err=self.error("INVALID_ARCHIVE",lambda:future_meta.FutureMeta.from_encoded_bytes(NONCANONICAL_FEE_BYTES))
        self.assertIs(err.leg,future_meta.FeeLeg.OPEN)
        old=self.meta.resolve("SHFE.cu2701")
        err=self.error("INVALID_HANDLE",lambda:self.meta2.get_on(old,"2026-12-10"))
        self.assertEqual(err.contract_id,old.contract_id)
        self.assertEqual(err.symbol,"SHFE.cu2701")
        self.assertEqual(err.handle_token,self.meta.diagnostics().handle_token)
        self.assertEqual(err.current_token,self.meta2.diagnostics().handle_token)
        state=self.meta2.get_on("DCE.l2611F","2026-06-01")
        err=self.error("UNSUPPORTED_FEE_RULE",state.prepare)
        self.assertIsInstance(err.leg,future_meta.FeeLeg)
        self.assertIsNotNone(err.contract_id)
        self.assertEqual(future_meta.parse_contract_symbol("DCE.l2611F"),(future_meta.Exchange.DCE,"l2611F"))
        self.assertEqual(future_meta.product_symbol("DCE.l2611F"),"DCE.l")
        for symbol, kind in [
            ("SHFE.au2004C308", "OPTION"),
            ("DCE.m1807-C-2450", "OPTION"),
            ("DCE.SP a1709&a1801", "SPREAD"),
        ]:
            err = self.error("PARSE_SYMBOL", lambda s=symbol: future_meta.parse_contract_symbol(s))
            self.assertEqual(err.subcode, "NOT_CONCRETE_CONTRACT")
            self.assertEqual(err.non_contract_kind, kind)
        err = self.error("PARSE_SYMBOL", lambda: future_meta.parse_contract_symbol("UNKNOWN.cu2701"))
        self.assertEqual(err.subcode, "UNKNOWN_EXCHANGE")
        self.assertIsNone(err.non_contract_kind)
        self.error("INVALID_ARCHIVE",lambda:future_meta.FutureMeta.from_encoded_bytes(NULL_MARGIN_BYTES))
        self.error("INVALID_ARCHIVE",lambda:future_meta.FutureMeta.from_encoded_bytes(INVALID_HISTORY_RANGE_ZST_BYTES))
        self.error("INVALID_ARCHIVE",lambda:future_meta.FutureMeta.from_encoded_bytes(MISSING_SPEC_ZST_BYTES))
        self.error("UNSUPPORTED_SCHEMA_VERSION",lambda:future_meta.FutureMeta.from_encoded_bytes(V4_ZST_BYTES))
        self.error("UNSUPPORTED_SCHEMA_VERSION",lambda:future_meta.FutureMeta.from_encoded_bytes(V6_ZST_BYTES))
        self.error("CORRUPT_ARCHIVE",lambda:future_meta.FutureMeta.from_encoded_bytes(b"bad"))

    def test_cursors_rebind_slots_and_peek(self):
        h=self.meta2.resolve("SHFE.cu2701")
        for cursor in [self.meta2.cursors([h,None,h],"2026-12-10T20:59:59+08:00"),self.meta2.trading_day_cursors([h,None,h],"2026-12-10")]:
            self.assertEqual(cursor.handles,(h,None,h))
            self.assertEqual(len(cursor),3)
            items=cursor.current_all()
            self.assertIsInstance(items,tuple)
            self.assertEqual(items[0],items[2])
            self.assertEqual(cursor[-1],cursor[0])
            self.assertIs(items[1].code,future_meta.ErrorCode.UNMAPPED_SLOT)
            self.assertEqual(items[1].slot,1)
            self.assertIsNone(items[1].contract_id)
            err=self.error("INVALID_FEE_SLOT",lambda:cursor.current(9))
            self.assertEqual(err.slot,9)
            out=cursor.rebind_to(self.meta)
            self.assertIsInstance(out,future_meta.RebindOutcome)
            self.assertTrue(out.has_unmapped)
            self.assertIsInstance(out.unmapped,tuple)
            self.assertEqual(out.unmapped[0].slot,1)
            self.assertIsNone(out.cursors.handles[1])
            self.assertEqual(out.unmapped[0],out.unmapped[0])
            self.assertIn("RebindOutcome",repr(out))
            self.assertIn("UnmappedSlot",repr(out.unmapped[0]))
        other=future_meta.FutureMeta.from_encoded_bytes(OTHER_ID_BYTES)
        for original in [self.meta2.cursors([h,None,h],"2026-12-10T21:00:00+08:00"),self.meta2.trading_day_cursors([h,None,h],"2026-12-10")]:
            out=original.rebind_to(other)
            self.assertEqual([u.slot for u in out.unmapped],[0,1,2])
            self.assertEqual(out.cursors.handles,(None,None,None))
            self.assertEqual(out.unmapped[0].contract_id,h.contract_id)
            self.assertEqual(out.unmapped[0].symbol,"SHFE.cu2701")
            error=out.cursors.current_all()[2]
            self.assertEqual((error.slot,error.contract_id,error.symbol),(2,h.contract_id,"SHFE.cu2701"))
            restored=out.cursors.rebind_to(self.meta2)
            self.assertEqual(restored.cursors.handles,(h,None,h))
        cursor=self.meta2.cursors([h],"2026-12-10T21:00:00+08:00")
        position=cursor.position
        self.assertEqual(cursor.get_or_peek(0,"2026-12-10T20:59:59+08:00").lot_size,5)
        self.assertEqual(cursor.position,position)
        self.assertEqual(cursor.current(0).lot_size,10)
        self.assertIsInstance(cursor.advance_and_get_all(position),tuple)
        self.error("INVALID_FEE_SLOT",lambda:cursor.get_or_peek(9,"not-a-timestamp"))
        self.error("NON_MONOTONIC_TIMESTAMP",lambda:cursor.advance_to("2026-12-10T20:59:59+08:00"))
        days=self.meta2.trading_day_cursors([h],"2026-12-10")
        self.assertEqual(days.next_change,dt.date(2026,12,11))
        self.assertEqual(days.advance_and_get(0,"2026-12-11").lot_size,10)
        self.assertIsInstance(days.advance_and_get_all(date="2026-12-11"),tuple)
        self.error("NON_MONOTONIC_TRADING_DATE",lambda:days.advance_to("2026-12-10"))
        self.assertEqual(self.meta.remap_handles([h]),[self.meta.remap_handle(h)])

    def test_boundaries_and_buffers(self):
        import array
        import mmap
        class Index:
            def __init__(self,value):self.value=value
            def __index__(self):return self.value
        h=self.meta.resolve("SHFE.cu2701")
        self.assertEqual(self.meta.resolve_id(Index(h.contract_id)),h)
        cursor=self.meta.cursors([h],"2026-12-10T09:00:00+08:00")
        self.assertEqual(cursor.current(Index(0)),cursor[0])
        self.assertEqual(cursor.get_or_peek(Index(0),Index(cursor.position_unix_nanos)),cursor[0])
        day=dt.datetime(2026,12,10,tzinfo=TZ8)
        checkpoint=future_meta.ops.UpdateState.from_json_bytes(self.checkpoint())
        for fn in [lambda:self.meta.resolve_on("SHFE.cu2701",day),lambda:self.meta.get_on(h,day),lambda:self.meta.all_on(day),lambda:self.meta.trading_day_cursors([h],day),lambda:checkpoint.is_date_covered(day),lambda:checkpoint.check(self.meta,h,day)]:
            with self.assertRaises(TypeError):fn()
        days=self.meta.trading_day_cursors([h],"2026-12-10")
        for fn in [lambda:days.advance_to(day),lambda:days.advance_and_get(0,day),lambda:days.advance_and_get_all(day),lambda:self.meta.resolve_id(True),lambda:cursor.current(True),lambda:cursor.get_or_peek(True,day),lambda:cursor.get_or_peek(0,True),lambda:self.meta.get_at(h,False),lambda:self.meta.get_at(h,1.2),lambda:self.meta.get_at(h,dt.date(2026,12,10))]:
            with self.assertRaises(TypeError):fn()
        for value in [dt.datetime(2026,12,10),"2026-12-10T09:00:00",2**63]:
            with self.assertRaises(ValueError):self.meta.get_at(h,value)
        for value in [b"abc", "abc", {h},[123],iter([h])]:
            with self.assertRaises(TypeError):self.meta.cursors(value,cursor.position)
        for data in [self.v1_bytes,bytearray(self.v1_bytes),memoryview(self.v1_bytes),array.array('B',self.v1_bytes)]:
            self.assertEqual(future_meta.FutureMeta.from_encoded_bytes(data).diagnostics().archive_sha256,hashlib.sha256(self.v1_bytes).digest())
            self.assertEqual(future_meta.ops.validate_archive_bytes(data).archive_sha256,hashlib.sha256(self.v1_bytes).digest())
        with tempfile.TemporaryDirectory() as temp:
            path=Path(temp)/"archive";path.write_bytes(self.v1_bytes)
            with path.open('rb') as source,mmap.mmap(source.fileno(),0,access=mmap.ACCESS_READ) as data:
                future_meta.FutureMeta.from_encoded_bytes(data)
                future_meta.ops.validate_archive_bytes(data)
            self.assertEqual(future_meta.ops.validate_archive_file(path),future_meta.ops.validate_archive_bytes(self.v1_bytes))
        for fn in [future_meta.FutureMeta.from_encoded_bytes,future_meta.ops.validate_archive_bytes,future_meta.ops.UpdateState.from_json_bytes]:
            with self.assertRaises(TypeError):fn(array.array('I',[1,2]))
        dst=future_meta.FutureMeta.from_encoded_bytes(DST_1990_ZST_BYTES)
        self.assertEqual(dst.get_at("SHFE.cu9009",dt.datetime(1990,6,1,tzinfo=TZ8)).lot_size,5)

    def test_ops_diagnostics_and_checkpoint(self):
        ops=future_meta.ops
        diag=self.meta.diagnostics()
        self.assertIsInstance(diag,ops.SnapshotDiagnostics)
        self.assertEqual(diag,self.meta.diagnostics())
        summary=ops.validate_archive_bytes(self.v1_bytes)
        for name in "schema_version archive_sha256 archive_sha256_hex contract_count generated_at generated_at_unix_nanos history_start history_start_instant history_start_instant_unix_nanos last_fee_change_date".split():
            self.assertEqual(getattr(diag,name),getattr(summary,name))
        self.assertEqual(diag.archive_sha256_hex,hashlib.sha256(self.v1_bytes).hexdigest())
        self.assertEqual(diag.generated_at,self.meta.generated_at)
        self.assertIn("ArchiveSummary",repr(summary))
        self.assertIn("SnapshotDiagnostics",repr(diag))
        data=self.checkpoint()
        for buffer in [data,bytearray(data),memoryview(data)]:
            state=ops.UpdateState.from_json_bytes(buffer)
            self.assertEqual(state.schema,2)
            self.assertEqual(state.archive_sha256,diag.archive_sha256)
            self.assertEqual(state.last_success_at_unix_nanos,int(state.last_success_at.timestamp())*10**9)
            self.assertEqual(state.specs_approved_through,dt.date(2026,12,1))
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/"state.json";path.write_bytes(data)
            state=ops.UpdateState.from_file(path)
        self.assertTrue(state.matches_snapshot(self.meta))
        self.assertFalse(state.matches_snapshot(self.meta2))
        self.assertTrue(state.is_date_covered("2026-12-10"))
        self.assertFalse(state.is_date_covered("2026-12-11"))
        report=state.check(self.meta,"SHFE.cu2701","2026-12-10")
        self.assertIs(report.date_status,ops.CoverageDateStatus.COVERED)
        self.assertTrue(report.is_fully_verified)
        self.assertEqual(report,state.check(self.meta,self.meta.resolve("SHFE.cu2701"),"2026-12-10"))
        self.assertIsNone(report.history_start)
        self.assertIsNone(report.checked_through)
        before=state.check(self.meta,"SHFE.cu2701","2010-01-01")
        self.assertIs(before.date_status,ops.CoverageDateStatus.BEFORE_HISTORY)
        self.assertEqual(before.history_start,self.meta.history_start)
        beyond=state.check(self.meta,"SHFE.cu2701","2026-12-11")
        self.assertEqual(beyond.checked_through,state.checked_through)
        self.assertFalse(hasattr(state, "check_state"))
        self.assertIn("CoverageReport",repr(beyond))
        self.assertIn("UpdateState",repr(state))
        labelled=ops.UpdateState.from_json_bytes(self.checkpoint(exceptions=dict(assumed_expiry={"SHFE.cu2701@2026-01-16":"label"},without_observations=["SHFE.cu2701@2026-01-16"])))
        report=labelled.check(self.meta,"SHFE.cu2701","2026-12-10")
        self.assertTrue(report.assumed_expiry)
        self.assertTrue(report.without_observations)
        self.assertFalse(report.is_fully_verified)
        self.error("INVALID_UPDATE_STATE",lambda:ops.UpdateState.from_json_bytes(b"{}"))

    def test_download_config_client_refresh_isolation_and_gil_detachment(self) -> None:
        old_env = os.environ.get("FUTURE_META_CACHE_DIR")
        try:
            os.environ["FUTURE_META_CACHE_DIR"] = "/tmp/custom-future-meta-cache"
            default_cfg = future_meta.DownloadConfig()
            self.assertEqual(default_cfg.cache_dir, "/tmp/custom-future-meta-cache")
            self.assertEqual(default_cfg.timeout_seconds, 20.0)
            self.assertIsNone(default_cfg.update_state_url)
            self.assertTrue((default_cfg.effective_update_state_url or "").endswith("/update-state.json"))
            query_cfg = future_meta.DownloadConfig(manifest_url="https://example.invalid/data/manifest.json/?v=1")
            self.assertEqual(query_cfg.effective_update_state_url, "https://example.invalid/data/update-state.json")
            self.assertTrue(default_cfg.manifest_url.endswith("/manifest.json"))
            self.assertEqual(default_cfg, future_meta.DownloadConfig())
        finally:
            if old_env is None:
                os.environ.pop("FUTURE_META_CACHE_DIR", None)
            else:
                os.environ["FUTURE_META_CACHE_DIR"] = old_env

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            delay_event = threading.Event()
            state = {
                "etag": '"v1"',
                "archive": self.v1_bytes,
                "history_end": "2026-12-10T00:00:00+08:00",
                "generated_at": "2026-12-10T10:50:43.459459+00:00",
                "delay_manifest": False,
            }

            checkpoint_bytes = self.checkpoint()

            class Handler(http.server.BaseHTTPRequestHandler):
                def do_GET(self) -> None:
                    if self.path == "/update-state.json":
                        if self.headers.get("If-None-Match") == '"state"':
                            state["state_304"] = True
                            self.send_response(304)
                            self.end_headers()
                            return
                        body = checkpoint_bytes
                        self.send_response(200)
                        self.send_header("ETag", '"state"')
                        self.send_header("Content-Length",str(len(body)))
                        self.end_headers()
                        self.wfile.write(body)
                        return
                    if self.path == "/manifest.json":
                        if state["delay_manifest"]:
                            delay_event.wait(timeout=2.0)
                        if self.headers.get("If-None-Match") == state["etag"]:
                            self.send_response(304)
                            self.send_header("ETag", str(state["etag"]))
                            self.end_headers()
                            return
                        archive = state["archive"]
                        assert isinstance(archive, bytes)
                        body = _make_manifest(
                            archive,
                            f"http://127.0.0.1:{self.server.server_address[1]}/latest.fmeta.zst",
                            generated_at=str(state["generated_at"]),
                            history_end=str(state["history_end"]),
                        )
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(body)))
                        self.send_header("ETag", str(state["etag"]))
                        self.end_headers()
                        self.wfile.write(body)
                    elif self.path == "/latest.fmeta.zst":
                        archive = state["archive"]
                        assert isinstance(archive, bytes)
                        self.send_response(200)
                        self.send_header("Content-Type", "application/octet-stream")
                        self.send_header("Content-Length", str(len(archive)))
                        self.end_headers()
                        self.wfile.write(archive)
                    else:
                        self.send_response(404)
                        self.end_headers()

                def log_message(self, format: str, *args: object) -> None:
                    return

            try:
                server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)
            except PermissionError:
                self.skipTest("local socket bind not permitted in sandbox")
            with server:
                port = server.server_address[1]
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    try:
                        with socket.create_connection(("127.0.0.1", port), timeout=1.0):
                            pass
                    except OSError:
                        self.skipTest("loopback socket connect not permitted in sandbox")

                    cfg = future_meta.DownloadConfig(
                        manifest_url=f"http://127.0.0.1:{port}/manifest.json",
                        cache_dir=tmp_path / "cache",
                        timeout_seconds=10.0,
                        update_state_url=f"http://127.0.0.1:{port}/update-state.json",
                    )
                    loaded_meta = future_meta.load(cfg)
                    self.assertEqual(loaded_meta.last_fee_change_date, dt.date(2026, 12, 10))

                    client = future_meta.Client.load(cfg)
                    self.assertEqual(client.config, cfg)
                    checkpoint = client.fetch_update_state()
                    self.assertTrue(checkpoint.matches_snapshot(client.snapshot()))
                    self.assertEqual(client.fetch_update_state().archive_sha256,checkpoint.archive_sha256)
                    self.assertTrue(state.get("state_304"))
                    self.assertEqual(client.config.update_state_url,cfg.update_state_url)
                    snap1 = client.snapshot()
                    h1 = snap1.resolve("SHFE.cu2701")
                    self.assertFalse(client.refresh())
                    self.assertIsNone(client.refresh_snapshot())

                    # Update to v2 with delayed manifest to verify py.detach releases the GIL
                    state["etag"] = '"v2"'
                    state["archive"] = self.v2_bytes
                    state["history_end"] = "2026-12-11T00:00:00+08:00"
                    state["generated_at"] = "2026-12-11T10:50:43.459459+00:00"
                    state["delay_manifest"] = True

                    refresh_result: list[future_meta.FutureMeta | None] = []

                    def _bg_refresh() -> None:
                        refresh_result.append(client.refresh_snapshot())

                    bg = threading.Thread(target=_bg_refresh)
                    bg.start()
                    time.sleep(0.05)

                    # Main thread continues running snapshot queries freely while refresh waits on I/O
                    t0 = time.monotonic()
                    for _ in range(1_000):
                        _ = snap1.get_on(h1, "2026-12-10")
                    query_elapsed = time.monotonic() - t0
                    self.assertLess(query_elapsed, 0.25)

                    delay_event.set()
                    bg.join(timeout=5.0)
                    self.assertEqual(len(refresh_result), 1)
                    self.assertIsInstance(refresh_result[0], future_meta.FutureMeta)
                    self.assertEqual(refresh_result[0].last_fee_change_date, dt.date(2026, 12, 11))

                    snap2 = client.snapshot()
                    self.assertEqual(snap2.last_fee_change_date, dt.date(2026, 12, 11))
                    self.assertEqual(snap1.last_fee_change_date, dt.date(2026, 12, 10))

                    # Old handle still works on old snapshot, rejected on new snapshot
                    self.assertEqual(snap1.get_on(h1, "2026-12-10").open_fee.value, 0.5)
                    with self.assertRaises(future_meta.FutureMetaError) as ctx:
                        snap2.get_on(h1, "2026-12-10")
                    self.assertIs(ctx.exception.code, future_meta.ErrorCode.INVALID_HANDLE)
                finally:
                    delay_event.set()
                    server.shutdown()

    def test_load_native_reraises_import_error_outside_checkout_and_shallow_paths(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            pkg_dir = Path(temp) / "future_meta"
            pkg_dir.mkdir()
            copy_init = pkg_dir / "__init__.py"
            copy_init.write_text(INIT_PATH.read_text(encoding="utf-8"), encoding="utf-8")

            def _import_isolated(pkg_name: str) -> None:
                spec = importlib.util.spec_from_file_location(
                    pkg_name,
                    copy_init,
                    submodule_search_locations=[str(pkg_dir)],
                )
                assert spec is not None and spec.loader is not None
                mod = importlib.util.module_from_spec(spec)
                sys.modules[pkg_name] = mod
                try:
                    spec.loader.exec_module(mod)
                finally:
                    sys.modules.pop(pkg_name, None)

            with patch("subprocess.run") as run_mock:
                with self.assertRaises(ImportError):
                    _import_isolated("_tmp_future_meta_non_checkout")
                run_mock.assert_not_called()

                original_resolve = Path.resolve
                with patch.object(
                    Path,
                    "resolve",
                    autospec=True,
                    side_effect=lambda self, *a, **kw: (
                        Path("/a/future_meta/__init__.py")
                        if self.name == "__init__.py"
                        else original_resolve(self, *a, **kw)
                    ),
                ):
                    with self.assertRaises(ImportError):
                        _import_isolated("_tmp_future_meta_shallow")
                run_mock.assert_not_called()



if __name__ == "__main__":
    unittest.main()
