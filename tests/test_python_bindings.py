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

# Compact verified zstd-compressed Wire v5 payloads for error/DST boundary tests.
V4_ZST_BYTES = base64.b64decode(
    "KLUv/QBoPQoAVhA/KzBZBw70k4IVnbwE44cL9vguJfwOTLTiuWDOUnLrdWkiqGVFe/c4anvLlAI0ADYAMwAthmsGY81aNMS/rrX215jrx651PHBA/IgPmGz88JfYK/oO4uYdd5ZYkUlNUUTrumkT4sABEgllEtMQFkJ5/qDywDvMr7vML4lYSCXIJoPKEAhw/IgbzogVAP2Yq7+vdStmqzFarpnqtboFW97//Jy8gyA9TVXl/VEf07cw6E80fuT9wy3VNy/hDvsPW5nYVpANp1MqOIKe+X+g+TkB7g7D0QlQfp9Hg7z//yed/1+/rwdkoy14rf3UjGyN/7vrHXf215/Opbz1C9UGHyCgTGbsYh8pxNUJzwwGA9AcwA9wOGKJAPoAgTrPwNZGwdUDDWOzYjtAch9YV/sR0e0SEH4yHZz5Gp4WxifaA6kwBv5gruIE"
)
V6_ZST_BYTES = base64.b64decode(
    "KLUv/QBoNQoAVtA+KzBZBw70k4IVnbwE44cLFt7vUsLvwEQrngvmLCW3XpcmglpWtHePa37LlAI0ADYAMgCuxosWa9FctcS/rrX215nrw641TPAADIERmSwM8ZfoK/qWczOPO0+syOSmOKp1/cQRdQQBk0mFItsUGMJ4flmJ6CHm32Hmn0guJVOEo0lpCgUADIEd3oAXAf2Zq7+vtUt2szVcL9oKxsIFO97/fF285ZCeqqrx/uiP6Vso+xONoHj/cEv13VO4AxyItVBurAin4zEZHvJnfmBo/k7uDgBEKcH4fR4P8f5/oHT+f/2+LpiR9uC1dlRTsjf+76553NlffzqX8dYvVBsfIKBMZuxiHynE1QnPDAYD0BzAD3A4YokA+gCBOs/A1kbB1QMNY7NiO0ByH1hX+xHR7RIQfjIdnPkanhbGJ9oDqTAG/mCu4gQ="
)
INVALID_HISTORY_RANGE_ZST_BYTES = base64.b64decode(
    "KLUv/QBoTQIAxAMFRk1FVAD9cE+2RMa93zH71J/71J/8AB210gEAFEAkAQELU0hGRS5jdTI2MDUB+9SfAAEAAPwAHbXSAAAEAFSCBuC+g7mAEw=="
)
MISSING_SPEC_ZST_BYTES = base64.b64decode(
    "KLUv/QBoHQMA0oQSHaBrOPFdaBtDnS7ufwTfFR7p/eOoqhU2TosutkwB/3+//VaBRzmbGAtyVYXzQFNQ2A4hLEPMCJfDhr0oZ5Tz6LStySTrm3KiBwgJAGjQdOGAig1oV83ILBrIpANu0AIn"
)
DST_1990_ZST_BYTES = base64.b64decode(
    "KLUv/QBovQIAIsQPFsA9fHv77H/Ubvsglg1J0Vq3A+xISwH//+D/wbO2wUpp2Yrcg3MA8CEE0M638iDm+5y1zdom2mCk/vtTJ58ICABYM7aCZgkHqlhm2UBncXCDFjgB"
)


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


class PythonBindingsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.v1_bytes = FIXTURE_V1_PATH.read_bytes()
        self.v2_bytes = FIXTURE_V2_PATH.read_bytes()
        self.meta = future_meta.FutureMeta.from_encoded_bytes(self.v1_bytes)
        self.meta2 = future_meta.FutureMeta.from_encoded_bytes(self.v2_bytes)

    def test_python_contract_closeout(self) -> None:
        import array
        import mmap
        import re

        version = re.search(r'^version = "([^"]+)"', (ROOT / "crates/future-meta-py/Cargo.toml").read_text(), re.M)
        self.assertIsNotNone(version)
        self.assertEqual(future_meta.__version__, version.group(1))
        self.assertIn("__version__: str", PYI_PATH.read_text())
        self.assertFalse(hasattr(future_meta.FutureMeta, "spec"))
        tree = ast.parse(PYI_PATH.read_text())
        native = "FeeSpec ContractSpec ContractFee ContractHandle Contract PreparedFee FeeCursors TradingDayCursors FutureMeta DownloadConfig Client".split()
        for node in tree.body:
            if isinstance(node, ast.ClassDef) and node.name in native:
                self.assertIn("_final", [ast.unparse(d) for d in node.decorator_list])
                for member in node.body:
                    if isinstance(member, ast.FunctionDef) and any(ast.unparse(d) == "property" for d in member.decorator_list):
                        self.assertTrue(hasattr(getattr(future_meta, node.name), member.name))
                        self.assertFalse(callable(getattr(getattr(future_meta, node.name), member.name)))
        # The stub `@_final` markers must match runtime behavior.
        for native_cls in (future_meta.FutureMeta, future_meta.FeeCursors, future_meta.PreparedFee):
            with self.assertRaises(TypeError):
                class _Sub(native_cls):  # type: ignore[misc,valid-type]
                    pass

        h = self.meta2.resolve("SHFE.cu2701")
        contract = self.meta2.contract(h)
        self.assertIs(contract.exchange, future_meta.Exchange.SHFE)
        self.assertEqual(contract.local, "cu2701")
        self.assertEqual({contract: 1}[self.meta2.contract(h)], 1)
        self.assertEqual(len({contract, self.meta2.contract(h)}), 1)
        cur = self.meta2.cursors([h, h], "2026-12-10T20:59:59+08:00")
        day = self.meta2.trading_day_cursors([h, h], "2026-12-10")
        for cursor in (cur, day):
            self.assertIsInstance(cursor.handles, tuple)
            self.assertEqual(cursor[0], cursor.current(0))
            self.assertEqual(cursor[-1], cursor[1])
            self.assertEqual(cursor[-2], cursor[0])
            self.assertEqual(list(cursor), [cursor[0], cursor[1]])
            for idx in (2, -3, 2**100, -(2**100)):
                with self.assertRaises(IndexError):
                    cursor[idx]
            for idx in (True, False, slice(None), "0", 1.0):
                with self.assertRaises(TypeError):
                    cursor[idx]
            with self.assertRaises(ValueError):
                cursor.current(-1)
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                cursor.current(2)
            self.assertIs(ctx.exception.code, future_meta.ErrorCode.INVALID_FEE_SLOT)
        for make_cursor, start, unsupported in (
            (self.meta2.cursors, "2026-01-08T09:00:00+08:00", "2026-06-01T09:00:00+08:00"),
            (self.meta2.trading_day_cursors, "2026-01-08", "2026-06-01"),
        ):
            isolated = make_cursor([self.meta2.resolve("DCE.l2611F")], start)
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                isolated[0]
            self.assertIs(ctx.exception.code, future_meta.ErrorCode.NO_VERSION_AT)
            isolated.advance_to(unsupported)
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                isolated[-1]
            self.assertIs(ctx.exception.code, future_meta.ErrorCode.UNSUPPORTED_FEE_RULE)
        self.assertEqual(list(self.meta2.cursors([], cur.position)), [])
        self.assertEqual(list(self.meta2.trading_day_cursors([], day.position)), [])
        for call, code in (
            (lambda: self.meta2.spec_on("INVALID", "2026-02-30"), "PARSE_SYMBOL"),
            (lambda: self.meta2.spec_on("SHFE.cu9999", "2026-02-30"), "UNKNOWN_CONTRACT"),
            (lambda: self.meta2.spec_on(h, "2026-02-30"), "INVALID_TRADING_DATE"),
            (lambda: self.meta2.spec_at(h, "2026-12-10T25:00:00+08:00"), "INVALID_TIMESTAMP"),
        ):
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                call()
            self.assertEqual(ctx.exception.code, code)
        for key in ("lot_size=", "tick_size=", "trading_status=", "buy_margin_ratio=", "sell_margin_ratio="):
            self.assertIn(key, repr(cur[0]))
        naive = dt.datetime(2026, 12, 10, 21)
        for call in (lambda: self.meta2.fee_at(h, naive), lambda: self.meta2.spec_at(h, naive),
                     lambda: self.meta2.cursors([h], naive), lambda: cur.advance_to(naive),
                     lambda: cur.advance_and_get(0, naive)):
            with self.assertRaisesRegex(ValueError, "timezone-aware"):
                call()

        class _NoneOffsetTZ(dt.tzinfo):
            def utcoffset(self, dtm):
                return None

            def dst(self, dtm):
                return None

            def tzname(self, dtm):
                return "NONE"

        with self.assertRaisesRegex(ValueError, "timezone-aware"):
            self.meta2.fee_at(h, dt.datetime(2026, 12, 10, 21, tzinfo=_NoneOffsetTZ()))
        dst = future_meta.FutureMeta.from_encoded_bytes(DST_1990_ZST_BYTES)
        with self.assertRaises(ValueError):
            dst.spec_at("SHFE.cu9009", dt.datetime(1990, 6, 1))
        self.assertEqual(self.meta2.spec_at(h, cur.position_unix_nanos), self.meta2.spec_at(h, cur.position))
        for value in (True, dt.date(2026, 12, 10)):
            with self.assertRaises(TypeError):
                self.meta2.spec_at(h, value)
        with self.assertRaises(TypeError):
            self.meta2.spec_on(h, naive)
        for value in (2**63, -(2**63)-1, "2026-12-10T21:00:00"):
            with self.assertRaises(ValueError):
                self.meta2.spec_at(h, value)
        foreign = self.meta.resolve("SHFE.cu2701")
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta2.spec_at(foreign, "bad timestamp")
        self.assertIs(ctx.exception.code, future_meta.ErrorCode.INVALID_HANDLE)
        self.assertEqual(ctx.exception.code, "INVALID_HANDLE")
        self.assertIn("code=", repr(ctx.exception))
        err = future_meta.FutureMetaError("bad", code="PARSE_SYMBOL", subcode="X", non_contract_kind="index", contract_id=1, symbol="x", leg="open")
        for field in ("bad", "PARSE_SYMBOL", "subcode=", "non_contract_kind=", "contract_id=", "symbol=", "leg="):
            self.assertIn(field, repr(err))
        self.assertEqual(len(future_meta.ErrorCode), 21)
        self.assertEqual(str(future_meta.ErrorCode.IO), "IO")
        # Unknown code strings degrade to UNKNOWN instead of masking the error.
        unknown_code = future_meta.FutureMetaError("boom", code="NOT_A_CODE")
        self.assertIs(unknown_code.code, future_meta.ErrorCode.UNKNOWN)
        self.assertEqual(str(unknown_code), "boom")
        mutable = bytearray(self.v1_bytes)
        interleaved = bytearray(2 * len(self.v1_bytes))
        interleaved[0::2] = self.v1_bytes
        for buffer in (self.v1_bytes, mutable, memoryview(self.v1_bytes), memoryview(b"x" + self.v1_bytes)[1:], array.array("B", self.v1_bytes), memoryview(interleaved)[0::2]):
            self.assertEqual(future_meta.FutureMeta.from_encoded_bytes(buffer).history_start, self.meta.history_start)
        mutable.extend(b"x")
        with mmap.mmap(-1, len(self.v1_bytes)) as buffer:
            buffer.write(self.v1_bytes)
            self.assertEqual(future_meta.FutureMeta.from_encoded_bytes(buffer).history_start, self.meta.history_start)
        for bad in (array.array("i", [1, 2]), "bytes", 1, memoryview(bytearray(4)).cast("B", (2, 2))):
            with self.assertRaises(TypeError):
                future_meta.FutureMeta.from_encoded_bytes(bad)
        broken = bytearray(b"bad archive")
        with self.assertRaises(future_meta.FutureMetaError):
            future_meta.FutureMeta.from_encoded_bytes(broken)
        broken.extend(b"still resizable")

    def test_public_exports_pyi_parity_enums_and_removed_apis(self) -> None:
        expected_all = {
            "SCHEMA_VERSION",
            "Exchange",
            "TradingStatus",
            "FeeKind",
            "ErrorCode",
            "FutureMetaError",
            "FeeSpec",
            "ContractSpec",
            "ContractFee",
            "ContractHandle",
            "Contract",
            "PreparedFee",
            "FeeCursors",
            "TradingDayCursors",
            "FutureMeta",
            "DownloadConfig",
            "Client",
            "load",
            "parse_contract_symbol",
            "product_symbol",
        }
        self.assertEqual(len(expected_all), 20)
        self.assertEqual(set(future_meta.__all__), expected_all)
        self.assertEqual(len(future_meta.__all__), len(expected_all))

        pyi_tree = ast.parse(PYI_PATH.read_text(encoding="utf-8"))
        pyi_top: set[str] = set()
        pyi_classes: dict[str, set[str]] = {}
        for node in pyi_tree.body:
            if isinstance(node, ast.ClassDef) and not node.name.startswith("_"):
                pyi_top.add(node.name)
                members = set()
                for item in node.body:
                    if isinstance(item, ast.FunctionDef):
                        members.add(item.name)
                pyi_classes[node.name] = members
            elif isinstance(node, ast.FunctionDef) and not node.name.startswith("_"):
                pyi_top.add(node.name)
            elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
                if not node.target.id.startswith("_"):
                    pyi_top.add(node.target.id)
        self.assertEqual(pyi_top, expected_all)

        init_tree = ast.parse(INIT_PATH.read_text(encoding="utf-8"))
        init_all_node = next(
            node.value
            for node in init_tree.body
            if isinstance(node, ast.Assign)
            and any(isinstance(t, ast.Name) and t.id == "__all__" for t in node.targets)
        )
        init_all_names = set(ast.literal_eval(init_all_node))
        self.assertEqual(init_all_names, expected_all)

        for cls_name, members in pyi_classes.items():
            runtime_cls = getattr(future_meta, cls_name)
            for member in members:
                if member == "__init__" and cls_name in {"FutureMetaError", "DownloadConfig"}:
                    continue
                self.assertTrue(
                    hasattr(runtime_cls, member),
                    f"stub member {cls_name}.{member} missing at runtime",
                )

        self.assertEqual(future_meta.SCHEMA_VERSION, 5)
        self.assertEqual(str(future_meta.Exchange.SHFE), "SHFE")
        self.assertEqual(f"{future_meta.Exchange.DCE}", "DCE")
        self.assertEqual(str(future_meta.FeeKind.ZERO), "Zero")
        self.assertEqual(f"{future_meta.FeeKind.ZERO}", "Zero")
        self.assertEqual(str(future_meta.TradingStatus.TRADING), "Trading")
        self.assertEqual(f"{future_meta.TradingStatus.TRADING}", "Trading")

        # Non-constructible runtime types raise TypeError
        for cls_name in (
            "FeeSpec",
            "ContractSpec",
            "ContractFee",
            "ContractHandle",
            "Contract",
            "PreparedFee",
            "FeeCursors",
            "TradingDayCursors",
            "FutureMeta",
            "Client",
        ):
            with self.assertRaises(TypeError, msg=f"{cls_name} must not be constructible"):
                getattr(future_meta, cls_name)()

        # Removed 0.9 APIs must not exist
        for old_top in (
            "encode_archive_json",
            "sha256_hex",
            "TradingDayMeta",
            "PreparedFeeBook",
            "DownloadClient",
            "ParsedSymbol",
            "ContractSpecVersion",
            "PreparedFeeCursors",
            "load_or_fetch",
            "parse_symbol",
            "normalize_futures_symbol",
            "derive_underlying_symbol",
        ):
            self.assertFalse(hasattr(future_meta, old_top), f"removed symbol {old_top} leaked")

        for old_meta_method in (
            "from_file",
            "load_file",
            "from_compressed_bytes",
            "resolve_contract",
            "contract_for_handle",
            "contract_fee_on",
            "contract_fee_asof",
            "contract_spec_asof",
            "underlying_fees_on",
            "for_trading_day",
            "prepare_fee_cursors",
        ):
            self.assertFalse(hasattr(future_meta.FutureMeta, old_meta_method))

        self.assertFalse(hasattr(future_meta.Client, "meta"))
        self.assertFalse(hasattr(future_meta.Contract, "to_dict"))
        self.assertFalse(hasattr(future_meta.ContractFee, "to_dict"))
        self.assertFalse(hasattr(future_meta.ContractSpec, "to_dict"))
        self.assertFalse(hasattr(future_meta.FeeSpec, "to_dict"))

    def test_symbols_metadata_multi_generation_and_dce_monthly_average(self) -> None:
        self.assertEqual(
            future_meta.parse_contract_symbol("DCE.l2611F"),
            (future_meta.Exchange.DCE, "l2611F"),
        )
        self.assertEqual(future_meta.product_symbol("DCE.l2611F"), "DCE.l")

        from_file_str = future_meta.FutureMeta.from_encoded_file(str(FIXTURE_V1_PATH))
        from_file_path = future_meta.FutureMeta.from_encoded_file(FIXTURE_V1_PATH)
        self.assertEqual(
            from_file_str.generated_at_unix_nanos,
            from_file_path.generated_at_unix_nanos,
        )

        self.assertEqual(self.meta.history_start, dt.date(2018, 1, 2))
        self.assertEqual(self.meta.last_fee_change_date, dt.date(2026, 12, 10))
        self.assertEqual(
            self.meta.history_start_instant,
            dt.datetime(2018, 1, 2, 0, 0, tzinfo=TZ8),
        )
        self.assertEqual(
            self.meta.generated_at,
            dt.datetime(2026, 12, 10, 18, 50, 43, 459459, tzinfo=TZ8),
        )
        self.assertEqual(self.meta.generated_at_unix_nanos, 1_796_899_843_459_459_000)

        # Multi-generation CZCE.SR801
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.resolve("CZCE.SR801")
        _assert_error(ctx.exception, code="AMBIGUOUS_CONTRACT", symbol="CZCE.SR801")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.contract("CZCE.SR801")
        _assert_error(ctx.exception, code="AMBIGUOUS_CONTRACT", symbol="CZCE.SR801")

        h10 = self.meta.resolve_on("CZCE.SR801", "2018-01-02")
        h20 = self.meta.resolve_on("CZCE.SR801", dt.date(2027, 1, 18))
        self.assertEqual(h10.contract_id, 10)
        self.assertEqual(h20.contract_id, 20)

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.resolve_on("CZCE.SR801", "2020-01-02")
        _assert_error(
            ctx.exception,
            code="NO_VERSION_AT",
            contract_id=None,
            symbol="CZCE.SR801",
        )

        c20 = self.meta.contract(h20)
        self.assertEqual(c20.id, 20)
        self.assertEqual(c20.symbol, "CZCE.SR801")
        self.assertEqual(c20.product, "CZCE.SR")
        self.assertEqual(c20.listing_date, dt.date(2027, 1, 18))
        self.assertEqual(c20.expiry_date, dt.date(2028, 1, 17))
        self.assertTrue(c20.is_active_on("2027-01-18"))
        self.assertFalse(c20.is_active_on("2027-01-17"))

        self.assertEqual([c.id for c in self.meta.contracts()], [10, 20, 30, 35])
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fee_on(h20, "2027-02-01")
        _assert_error(
            ctx.exception,
            code="NO_VERSION_AT",
            contract_id=20,
            symbol="CZCE.SR801",
        )
        self.assertEqual(self.meta.spec_on(h20, "2027-02-01").lot_size, 10.0)
        self.assertEqual(
            self.meta.spec_at("CZCE.SR801", "2018-01-02T10:00:00+08:00").contract_id,
            10,
        )
        self.assertEqual(
            self.meta.spec_at("CZCE.SR801", "2027-01-18T10:00:00+08:00").contract_id,
            20,
        )
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.spec_at("CZCE.SR801", "2020-01-01T10:00:00+08:00")
        _assert_error(
            ctx.exception,
            code="NO_VERSION_AT",
            contract_id=None,
            symbol="CZCE.SR801",
        )

        # DCE.l2611F lifecycle, gap, NotTrading, and Unknown
        f_oct = self.meta.fee_on("DCE.l2611F", "2025-10-29")
        self.assertEqual(f_oct.open_fee.kind, future_meta.FeeKind.CNY_PER_LOT)
        self.assertEqual(f_oct.open_fee.value, 2.0)
        self.assertIsNone(f_oct.open_fee.raw_text)
        self.assertEqual(
            f_oct.close_yesterday_fee.kind,
            future_meta.FeeKind.TURNOVER_RATE_PER_TEN_THOUSAND,
        )
        self.assertEqual(f_oct.close_yesterday_fee.value, 0.5)
        self.assertEqual(f_oct.close_today_fee.kind, future_meta.FeeKind.ZERO)
        self.assertEqual(f_oct.close_today_fee.value, 0.0)
        assert f_oct.intraday_open_fee is not None
        self.assertEqual(f_oct.intraday_open_fee.value, 1.0)
        self.assertEqual(f_oct.trading_status, future_meta.TradingStatus.TRADING)

        f_nt = self.meta.fee_on("DCE.l2611F", "2026-01-05")
        self.assertEqual(f_nt.trading_status, future_meta.TradingStatus.NOT_TRADING)
        self.assertIsNone(f_nt.buy_margin_rate)
        self.assertEqual(self.meta.fees_on("DCE.l", "2026-01-05"), [])

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fee_on("DCE.l2611F", "2026-01-08")
        _assert_error(
            ctx.exception,
            code="NO_VERSION_AT",
            contract_id=30,
            symbol="DCE.l2611F",
        )

        f_unk = self.meta.fee_on("DCE.l2611F", "2026-06-01")
        self.assertEqual(f_unk.open_fee.kind, future_meta.FeeKind.UNKNOWN)
        self.assertIsNone(f_unk.open_fee.value)
        self.assertEqual(f_unk.open_fee.raw_text, "pending exchange rule")
        assert f_unk.intraday_open_fee is not None
        self.assertIsNone(f_unk.intraday_open_fee.raw_text)
        self.assertEqual(f_unk.trading_status, future_meta.TradingStatus.UNKNOWN)
        l_fees = self.meta.fees_on("DCE.l", "2026-06-01")
        self.assertEqual(len(l_fees), 1)
        self.assertEqual(l_fees[0][0].id, 30)
        self.assertEqual(l_fees[0][1].open_fee.raw_text, "pending exchange rule")

        # SHFE.cu2701 handle equality, hashing, tick_value property, intraday Some(0.0)
        h35 = self.meta.resolve("SHFE.cu2701")
        h35_dup = self.meta.resolve_on("SHFE.cu2701", "2026-12-10")
        self.assertEqual(h35, h35_dup)
        self.assertFalse(h35 == 35)
        self.assertFalse(h35 == "SHFE.cu2701")
        self.assertEqual({h35: "ok"}[h35_dup], "ok")
        with self.assertRaises(AttributeError):
            h35.contract_id = 99  # type: ignore[misc]

        spec35 = self.meta.spec_on(h35, "2026-12-10")
        self.assertIsInstance(spec35.tick_value, float)
        self.assertEqual(spec35.tick_value, 50.0)
        c35 = self.meta.contract(h35)
        self.assertFalse(c35.is_active_on("2026-01-15"))
        self.assertTrue(c35.is_active_on("2026-01-16"))
        self.assertTrue(c35.is_active_on(dt.date(2035, 1, 1)))

        pf_list = self.meta.prepare_fees([h35], "2026-12-10")
        self.assertEqual(len(pf_list), 1)
        self.assertEqual(pf_list[0].intraday_open_amount(70_000.0, 2.0), 0.0)

    def test_batch2_lookup_snapshot_and_trading_day_cursors(self) -> None:
        h = self.meta2.resolve("SHFE.cu2701")
        self.assertEqual(self.meta2.resolve_id(35), h)
        self.assertIsNone(self.meta2.resolve_id(999))
        for value, error in ((True, TypeError), (-1, ValueError), (2**32, ValueError)):
            with self.assertRaises(error):
                self.meta2.resolve_id(value)
        for product, date in (("DCE.l", "2026-01-05"), ("DCE.l", "2026-06-01"),
                              ("SHFE.cu", "2026-12-10")):
            self.assertEqual([x.contract_id for x in self.meta2.handles_on(product, date)],
                             [c.id for c, _ in self.meta2.fees_on(product, date)])
        # Error priority: product parsing/unknown product outrank a bad date;
        # a valid product with a bad or pre-history date reports the date error.
        for product, date, code, subcode, symbol in (
            ("INVALID", "2026-02-30", "PARSE_SYMBOL", "MALFORMED", None),
            ("SHFE.zz", "2026-02-30", "UNKNOWN_PRODUCT", None, "SHFE.zz"),
            ("SHFE.cu", "2026-02-30", "INVALID_TRADING_DATE", None, None),
            ("SHFE.cu", "1900-01-01", "BEFORE_HISTORY", None, None),
        ):
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                self.meta2.handles_on(product, date)
            _assert_error(ctx.exception, code=code, subcode=subcode, symbol=symbol)
        for cid in (10, 20):
            self.assertEqual(self.meta.resolve_id(cid).contract_id, cid)
        self.assertEqual(self.meta.fee_history(self.meta.resolve_id(20)), [])
        self.assertTrue(self.meta.spec_history(self.meta.resolve_id(20)))
        fees = self.meta2.fee_history(h)
        self.assertEqual(fees, self.meta2.fee_history("SHFE.cu2701"))
        self.assertEqual([f.trading_date for f in fees], sorted(f.trading_date for f in fees))
        self.assertEqual(self.meta2.spec_history(h), self.meta2.spec_history("SHFE.cu2701"))
        before = "2026-12-10T20:59:59+08:00"
        after = "2026-12-10T21:00:00+08:00"
        self.assertEqual(self.meta2.fee_at(h, before), fees[-2])
        self.assertEqual(self.meta2.fee_at("SHFE.cu2701", after), fees[-1])
        with self.assertRaises(TypeError):
            self.meta2.fee_at(h, dt.date(2026, 12, 10))
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta2.fee_history(self.meta.resolve("SHFE.cu2701"))
        _assert_error(ctx.exception, code="INVALID_HANDLE")
        instant = self.meta2.cursors([h], before)
        self.assertEqual(instant.handles, (h,))
        self.assertEqual(instant.position, dt.datetime(2026, 12, 10, 20, 59, 59, tzinfo=TZ8))
        self.assertEqual(instant.position_unix_nanos, int(instant.position.timestamp()) * 10**9)
        for date in ("2026-12-10", "2026-12-11"):
            pf = self.meta2.prepare_fees([h], date)[0]
            spec = self.meta2.spec_on(h, date)
            fee = self.meta2.fee_on(h, date)
            self.assertEqual(pf.tick_size, spec.tick_size)
            self.assertEqual(pf.tick_value, spec.tick_value)
            self.assertEqual(pf.trading_status, fee.trading_status)
            for side in ("buy", "sell"):
                percent = getattr(fee, side + "_margin_rate")
                ratio = None if percent is None else percent / 100
                self.assertEqual(getattr(pf, side + "_margin_ratio"), ratio)
                self.assertEqual(getattr(pf, side + "_margin_amount")(100, 2),
                                 None if ratio is None else 2 * 100 * spec.lot_size * ratio)
            amount = pf.intraday_open_amount(100, 2)
            self.assertEqual(pf.effective_intraday_open_amount(100, 2),
                             pf.open_amount(100, 2) if amount is None else amount)
        days = self.meta2.trading_day_cursors([h, h], "2026-12-10")
        self.assertIsInstance(days, future_meta.TradingDayCursors)
        self.assertEqual(len(days), 2)
        self.assertEqual(days.handles, (h, h))
        self.assertEqual(days.position, dt.date(2026, 12, 10))
        self.assertEqual(days.next_change, dt.date(2026, 12, 11))
        self.assertEqual(days.advance_and_get(1, "2026-12-11"),
                         self.meta2.prepare_fees([h], "2026-12-11")[0])
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            days.advance_to("2026-12-10")
        _assert_error(ctx.exception, code="NON_MONOTONIC_TRADING_DATE")
        self.assertEqual(days.position, dt.date(2026, 12, 11))
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            days.advance_and_get(99, "2026-12-10")
        _assert_error(ctx.exception, code="INVALID_FEE_SLOT")
        with self.assertRaises(TypeError):
            days.advance_to(dt.datetime(2026, 12, 12))
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta2.trading_day_cursors([self.meta.resolve("SHFE.cu2701")], "2026-02-30")
        _assert_error(ctx.exception, code="INVALID_HANDLE")

    def test_time_type_dispatch_value_errors_and_validation_order(self) -> None:
        h35 = self.meta.resolve("SHFE.cu2701")
        c35 = self.meta.contract(h35)
        cur = self.meta.cursors([h35], "2026-12-10T09:00:00+08:00")

        # datetime.datetime rejected on _Day APIs (must check datetime before date)
        now_dt = dt.datetime(2026, 12, 10, 9, 0)
        with self.assertRaises(TypeError):
            self.meta.resolve_on("SHFE.cu2701", now_dt)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            self.meta.fee_on(h35, now_dt)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            self.meta.fees_on("SHFE.cu", now_dt)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            self.meta.prepare_fees([h35], now_dt)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            c35.is_active_on(now_dt)  # type: ignore[arg-type]

        # datetime.date rejected on instant-only cursor APIs
        day_d = dt.date(2026, 12, 10)
        with self.assertRaises(TypeError):
            self.meta.cursors([h35], day_d)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            cur.advance_to(day_d)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            cur.advance_and_get(0, day_d)  # type: ignore[arg-type]

        # bool rejected on numeric/timestamp arguments
        for b in (True, False):
            with self.assertRaises(TypeError):
                future_meta.DownloadConfig(timeout_seconds=b)  # type: ignore[arg-type]
            with self.assertRaises(TypeError):
                self.meta.cursors([h35], b)  # type: ignore[arg-type]
            with self.assertRaises(TypeError):
                cur.advance_to(b)  # type: ignore[arg-type]
            with self.assertRaises(TypeError):
                cur.advance_and_get(0, b)  # type: ignore[arg-type]
            with self.assertRaises(TypeError):
                cur.current(b)  # type: ignore[arg-type]
            with self.assertRaises(TypeError):
                cur.advance_and_get(b, "2026-12-10T09:01:00+08:00")  # type: ignore[arg-type]

        # Invalid handles sequences & non-str paths
        for bad_seq in ("SHFE.cu2701", b"abc", {h35}, [123], (x for x in [h35])):
            with self.assertRaises(TypeError):
                self.meta.prepare_fees(bad_seq, "2026-12-10")  # type: ignore[arg-type]
            with self.assertRaises(TypeError):
                self.meta.cursors(bad_seq, 1_796_864_400_000_000_000)  # type: ignore[arg-type]

        with self.assertRaises(TypeError):
            future_meta.FutureMeta.from_encoded_file(b"sample.fmeta.zst")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            future_meta.DownloadConfig(cache_dir=b"cache")  # type: ignore[arg-type]

        # Explicit trading dates and timezone-aware instants.
        h35_v2 = self.meta2.resolve("SHFE.cu2701")
        self.assertEqual(self.meta2.spec_on(h35_v2, "2026-12-10").lot_size, 5.0)
        self.assertEqual(self.meta2.spec_on(h35_v2, dt.date(2026, 12, 11)).lot_size, 10.0)
        self.assertEqual(self.meta2.spec_at(h35_v2, "2026-12-10T20:59:59+08:00").lot_size, 5.0)
        self.assertEqual(self.meta2.spec_at(h35_v2, "2026-12-10T13:00:00Z").lot_size, 10.0)
        self.assertEqual(
            self.meta2.spec_at(h35_v2, dt.datetime(2026, 12, 10, 21, 0, 0, tzinfo=TZ8)).lot_size,
            10.0,
        )
        tz_plus230 = dt.timezone(dt.timedelta(hours=2, minutes=30))
        self.assertEqual(
            self.meta2.spec_at(
                h35_v2, dt.datetime(2026, 12, 10, 15, 30, 0, tzinfo=tz_plus230)
            ).lot_size,
            10.0,
        )

        # 1990 China DST guard: explicit offsets are honored; naive datetimes are rejected.
        dst_meta = future_meta.FutureMeta.from_encoded_bytes(DST_1990_ZST_BYTES)
        dst_h = dst_meta.resolve("SHFE.cu9009")
        self.assertEqual(
            dst_meta.spec_at(dst_h, dt.datetime(1990, 6, 1, 0, 0, 0, tzinfo=TZ8)).lot_size,
            5.0,
        )
        tz9 = dt.timezone(dt.timedelta(hours=9))
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            dst_meta.spec_at(dst_h, dt.datetime(1990, 6, 1, 0, 0, 0, tzinfo=tz9))
        _assert_error(ctx.exception, code="BEFORE_HISTORY")

        # ValueError cases: offsetless timestamp strings, out-of-range i64 nanos/datetimes, negative slot, invalid timeouts
        for raw_ts in ("2026-12-10T09:00:00", "2026-12-10 09:00:00", "2026-12-10T09:00:00.5"):
            with self.assertRaises(ValueError):
                self.meta.spec_at(h35, raw_ts)
            with self.assertRaises(ValueError):
                self.meta.cursors([h35], raw_ts)
            with self.assertRaises(ValueError):
                cur.advance_to(raw_ts)

        for bad_int in (2**63, -(2**63) - 1):
            with self.assertRaises(ValueError):
                self.meta.cursors([h35], bad_int)
            with self.assertRaises(ValueError):
                cur.advance_to(bad_int)

        for bad_dt in (
            dt.datetime(1, 1, 1, tzinfo=dt.timezone.utc),
            dt.datetime(9999, 12, 31, tzinfo=dt.timezone.utc),
        ):
            with self.assertRaises(ValueError):
                self.meta.cursors([h35], bad_dt)

        with self.assertRaises(ValueError):
            cur.current(-1)
        with self.assertRaises(ValueError):
            cur.advance_and_get(-1, "2026-12-10T09:01:00+08:00")

        for bad_timeout in (0.0, -1.0, float("nan"), float("inf"), 1e-12, 1e20):
            with self.assertRaises(ValueError):
                future_meta.DownloadConfig(timeout_seconds=bad_timeout)

        # Validation priority order (§8.2 item 3): target/slot errors precede invalid date/timestamp string
        other_meta = future_meta.FutureMeta.from_encoded_bytes(self.v1_bytes)
        other_h = other_meta.resolve("SHFE.cu2701")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.resolve_on("INVALID", "2026-02-30")
        _assert_error(ctx.exception, code="PARSE_SYMBOL", subcode="MALFORMED")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.resolve_on("SHFE.cu9999", "2026-02-30")
        _assert_error(ctx.exception, code="UNKNOWN_CONTRACT", symbol="SHFE.cu9999")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.resolve_on("CZCE.SR801", "2026-02-30")
        _assert_error(ctx.exception, code="INVALID_TRADING_DATE")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fee_on(other_h, "2026-02-30")
        _assert_error(ctx.exception, code="INVALID_HANDLE")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.spec_at("SHFE.cu9999", "2026-06-10T25:00:00+08:00")
        _assert_error(ctx.exception, code="UNKNOWN_CONTRACT", symbol="SHFE.cu9999")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fees_on("BAD", "2026-02-30")
        _assert_error(ctx.exception, code="PARSE_SYMBOL", subcode="MALFORMED")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fees_on("SHFE.zz", "2026-02-30")
        _assert_error(ctx.exception, code="UNKNOWN_PRODUCT", symbol="SHFE.zz")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.prepare_fees([other_h], "2026-02-30")
        _assert_error(ctx.exception, code="INVALID_HANDLE")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.cursors([other_h], "2026-06-10T25:00:00+08:00")
        _assert_error(ctx.exception, code="INVALID_HANDLE")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            cur.advance_and_get(99, "2026-06-10T25:00:00+08:00")
        _assert_error(ctx.exception, code="INVALID_FEE_SLOT")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            cur.advance_and_get(99, "2026-12-10T08:00:00+08:00")
        _assert_error(ctx.exception, code="INVALID_FEE_SLOT")

    def test_all_19_error_codes_subcodes_and_payloads(self) -> None:
        h30 = self.meta.resolve("DCE.l2611F")
        h35 = self.meta.resolve("SHFE.cu2701")
        other_h = future_meta.FutureMeta.from_encoded_bytes(self.v1_bytes).resolve("SHFE.cu2701")

        # 1. PARSE_SYMBOL (all 4 subcodes + all 4 non_contract_kind)
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            future_meta.parse_contract_symbol("")
        _assert_error(ctx.exception, code="PARSE_SYMBOL", subcode="EMPTY")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            future_meta.parse_contract_symbol("FOO.cu2701")
        _assert_error(ctx.exception, code="PARSE_SYMBOL", subcode="UNKNOWN_EXCHANGE")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            future_meta.parse_contract_symbol("CZCE.SR2701")
        _assert_error(ctx.exception, code="PARSE_SYMBOL", subcode="MALFORMED")

        for raw, kind in (
            ("KQ.m@SHFE.cu", "MAIN_CONTINUOUS"),
            ("KQ.i@SHFE.bu", "INDEX"),
            ("SHFE.au2004C308", "OPTION"),
            ("DCE.SP a1709&a1801", "SPREAD"),
        ):
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                future_meta.parse_contract_symbol(raw)
            _assert_error(
                ctx.exception,
                code="PARSE_SYMBOL",
                subcode="NOT_CONCRETE_CONTRACT",
                non_contract_kind=kind,
                symbol=raw,
            )

        # Read-only payload attributes on FutureMetaError
        with self.assertRaises(AttributeError):
            ctx.exception.code = "OTHER"  # type: ignore[misc]

        # 2. UNKNOWN_CONTRACT
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.resolve("SHFE.cu9999")
        _assert_error(ctx.exception, code="UNKNOWN_CONTRACT", symbol="SHFE.cu9999")

        # 3. AMBIGUOUS_CONTRACT
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.resolve("CZCE.SR801")
        _assert_error(ctx.exception, code="AMBIGUOUS_CONTRACT", symbol="CZCE.SR801")

        # 4. INVALID_HANDLE
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.contract(other_h)
        _assert_error(ctx.exception, code="INVALID_HANDLE")

        # 5. INVALID_FEE_SLOT
        cur = self.meta.cursors([h35], "2026-12-10T09:00:00+08:00")
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            cur.current(5)
        _assert_error(ctx.exception, code="INVALID_FEE_SLOT")

        # 6. UNKNOWN_PRODUCT
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fees_on("SHFE.zz", "2026-12-10")
        _assert_error(ctx.exception, code="UNKNOWN_PRODUCT", symbol="SHFE.zz")

        # 7. NO_VERSION_AT (with contract_id and None)
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fee_on(h30, "2026-01-08")
        _assert_error(ctx.exception, code="NO_VERSION_AT", contract_id=30, symbol="DCE.l2611F")

        # 8. BEFORE_HISTORY
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fee_on(h35, "2017-12-29")
        _assert_error(ctx.exception, code="BEFORE_HISTORY")

        # 9. NON_MONOTONIC_TIMESTAMP
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            cur.advance_to("2026-12-10T08:59:59+08:00")
        _assert_error(ctx.exception, code="NON_MONOTONIC_TIMESTAMP")

        # 10. UNSUPPORTED_FEE_RULE
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.prepare_fees([h30], "2026-06-01")
        _assert_error(
            ctx.exception,
            code="UNSUPPORTED_FEE_RULE",
            contract_id=30,
            symbol="DCE.l2611F",
            leg="OPEN",
        )

        # 11. INVALID_ARCHIVE (with and without contract_id)
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            future_meta.FutureMeta.from_encoded_bytes(INVALID_HISTORY_RANGE_ZST_BYTES)
        _assert_error(
            ctx.exception,
            code="INVALID_ARCHIVE",
            subcode="INVALID_HISTORY_RANGE",
            contract_id=None,
        )
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            future_meta.FutureMeta.from_encoded_bytes(MISSING_SPEC_ZST_BYTES)
        _assert_error(
            ctx.exception,
            code="INVALID_ARCHIVE",
            subcode="MISSING_SPEC",
            contract_id=1,
        )

        # 12. CORRUPT_ARCHIVE
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            future_meta.FutureMeta.from_encoded_bytes(b"corrupt-bytes")
        _assert_error(ctx.exception, code="CORRUPT_ARCHIVE")

        # 13. UNSUPPORTED_SCHEMA_VERSION
        for payload in (V4_ZST_BYTES, V6_ZST_BYTES):
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                future_meta.FutureMeta.from_encoded_bytes(payload)
            _assert_error(ctx.exception, code="UNSUPPORTED_SCHEMA_VERSION")

        # 14. INVALID_TIMESTAMP & 15. INVALID_TRADING_DATE
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.spec_at(h35, "2026-06-10T25:00:00+08:00")
        _assert_error(ctx.exception, code="INVALID_TIMESTAMP")

        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            self.meta.fee_on(h35, "2026-02-30")
        _assert_error(ctx.exception, code="INVALID_TRADING_DATE")

        # 19. IO
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(future_meta.FutureMetaError) as ctx:
                future_meta.FutureMeta.from_encoded_file(Path(tmp) / "missing.fmeta.zst")
            _assert_error(ctx.exception, code="IO")

            # 16. INVALID_MANIFEST, 17. CHECKSUM_MISMATCH, 18. DOWNLOAD
            self._verify_http_error_codes(Path(tmp))

    def _verify_http_error_codes(self, tmp_dir: Path) -> None:
        state: dict[str, object] = {"mode": "bad_json", "body": b"{not-json"}

        class ErrHandler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                mode = state["mode"]
                if self.path == "/manifest.json":
                    if mode == "http_500":
                        self.send_response(500)
                        self.end_headers()
                        return
                    body = state["body"]
                    assert isinstance(body, bytes)
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                elif self.path == "/archive.fmeta.zst":
                    self.send_response(200)
                    self.send_header("Content-Type", "application/octet-stream")
                    self.send_header("Content-Length", str(len(self.server.v1_bytes)))  # type: ignore[attr-defined]
                    self.end_headers()
                    self.wfile.write(self.server.v1_bytes)  # type: ignore[attr-defined]

            def log_message(self, format: str, *args: object) -> None:
                return

        try:
            server = socketserver.TCPServer(("127.0.0.1", 0), ErrHandler)
        except PermissionError:
            self.skipTest("local socket bind not permitted in sandbox")
        server.v1_bytes = self.v1_bytes  # type: ignore[attr-defined]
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
                    cache_dir=tmp_dir / "err-cache",
                    timeout_seconds=5.0,
                )

                # 16. INVALID_MANIFEST
                with self.assertRaises(future_meta.FutureMetaError) as ctx:
                    future_meta.load(cfg)
                _assert_error(ctx.exception, code="INVALID_MANIFEST")

                # 17. CHECKSUM_MISMATCH
                state["mode"] = "bad_sha"
                state["body"] = _make_manifest(
                    self.v1_bytes,
                    f"http://127.0.0.1:{port}/archive.fmeta.zst",
                    sha256="0" * 64,
                )
                with self.assertRaises(future_meta.FutureMetaError) as ctx:
                    future_meta.load(cfg)
                _assert_error(ctx.exception, code="CHECKSUM_MISMATCH")

                # 18. DOWNLOAD
                state["mode"] = "http_500"
                with self.assertRaises(future_meta.FutureMetaError) as ctx:
                    future_meta.load(cfg)
                _assert_error(ctx.exception, code="DOWNLOAD")
            finally:
                server.shutdown()

    def test_cursors_ownership_isolation_and_multi_slot(self) -> None:
        h35 = self.meta2.resolve("SHFE.cu2701")
        cur = self.meta2.cursors([h35], "2026-12-10T20:59:59+08:00")
        self.assertEqual(len(cur), 1)
        nc = cur.next_change
        nc_ns = cur.next_change_unix_nanos
        self.assertEqual(nc, dt.datetime(2026, 12, 10, 21, 0, 0, tzinfo=TZ8))
        assert nc is not None
        self.assertEqual(nc_ns, int(nc.timestamp()) * 1_000_000_000)

        pf_before = cur.current(0)
        self.assertEqual(pf_before.lot_size, 5.0)
        self.assertAlmostEqual(pf_before.open_amount(80_000.0, 2.0), 40.0)
        intraday_before = pf_before.intraday_open_amount(80_000.0, 2.0)
        self.assertIsNotNone(intraday_before)
        assert intraday_before is not None
        self.assertAlmostEqual(intraday_before, 0.0)

        pf_after = cur.advance_and_get(0, "2026-12-10T21:00:00+08:00")
        self.assertEqual(pf_after.lot_size, 10.0)
        self.assertAlmostEqual(pf_after.open_amount(80_000.0, 2.0), 25.0)
        self.assertAlmostEqual(pf_after.close_today_amount(80_000.0, 2.0), 50.0)
        intraday_after = pf_after.intraday_open_amount(80_000.0, 2.0)
        self.assertIsNotNone(intraday_after)
        assert intraday_after is not None
        self.assertAlmostEqual(intraday_after, 20.0)
        self.assertIsNone(cur.next_change)
        self.assertIsNone(cur.next_change_unix_nanos)

        # Owned PreparedFee retains prior values after cursor advance and even after cursor deletion
        del cur
        self.assertEqual(pf_before.lot_size, 5.0)
        self.assertAlmostEqual(pf_before.open_amount(80_000.0, 2.0), 40.0)

        # Backward timestamp leaves cursor unchanged
        cur2 = self.meta2.cursors([h35], "2026-12-10T20:00:00+08:00")
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            cur2.advance_to("2026-12-10T19:59:59+08:00")
        _assert_error(ctx.exception, code="NON_MONOTONIC_TIMESTAMP")
        self.assertEqual(cur2.current(0).lot_size, 5.0)

        # Multi-slot error isolation across DCE.l2611F (gap -> Unknown -> expired) & SHFE.cu2701
        h30 = self.meta2.resolve("DCE.l2611F")
        iso = self.meta2.cursors([h30, h35], "2026-01-08T09:00:00+08:00")
        self.assertEqual(len(iso), 2)
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            iso.current(0)
        _assert_error(ctx.exception, code="NO_VERSION_AT", contract_id=30, symbol="DCE.l2611F")
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            iso.current(1)
        _assert_error(ctx.exception, code="NO_VERSION_AT", contract_id=35, symbol="SHFE.cu2701")

        iso.advance_to("2026-06-01T09:00:00+08:00")
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            iso.current(0)
        _assert_error(
            ctx.exception,
            code="UNSUPPORTED_FEE_RULE",
            contract_id=30,
            symbol="DCE.l2611F",
            leg="OPEN",
        )
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            iso.current(1)
        _assert_error(ctx.exception, code="NO_VERSION_AT", contract_id=35, symbol="SHFE.cu2701")

        pf_s1 = iso.advance_and_get(1, "2026-12-10T09:00:00+08:00")
        self.assertEqual(pf_s1.lot_size, 5.0)
        with self.assertRaises(future_meta.FutureMetaError) as ctx:
            iso.current(0)
        _assert_error(ctx.exception, code="NO_VERSION_AT", contract_id=30, symbol="DCE.l2611F")

        # Empty handles
        empty = self.meta2.cursors([], "2026-12-10T09:00:00+08:00")
        self.assertEqual(len(empty), 0)
        self.assertFalse(empty)
        self.assertIsNone(empty.next_change)
        self.assertIsNone(empty.next_change_unix_nanos)

    def test_download_config_client_refresh_isolation_and_gil_detachment(self) -> None:
        old_env = os.environ.get("FUTURE_META_CACHE_DIR")
        try:
            os.environ["FUTURE_META_CACHE_DIR"] = "/tmp/custom-future-meta-cache"
            default_cfg = future_meta.DownloadConfig()
            self.assertEqual(default_cfg.cache_dir, "/tmp/custom-future-meta-cache")
            self.assertEqual(default_cfg.timeout_seconds, 20.0)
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

            class Handler(http.server.BaseHTTPRequestHandler):
                def do_GET(self) -> None:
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
                    )
                    loaded_meta = future_meta.load(cfg)
                    self.assertEqual(loaded_meta.last_fee_change_date, dt.date(2026, 12, 10))

                    client = future_meta.Client.load(cfg)
                    self.assertEqual(client.config, cfg)
                    snap1 = client.snapshot()
                    h1 = snap1.resolve("SHFE.cu2701")
                    self.assertFalse(client.refresh())

                    # Update to v2 with delayed manifest to verify py.detach releases the GIL
                    state["etag"] = '"v2"'
                    state["archive"] = self.v2_bytes
                    state["history_end"] = "2026-12-11T00:00:00+08:00"
                    state["generated_at"] = "2026-12-11T10:50:43.459459+00:00"
                    state["delay_manifest"] = True

                    refresh_result: list[bool] = []

                    def _bg_refresh() -> None:
                        refresh_result.append(client.refresh())

                    bg = threading.Thread(target=_bg_refresh)
                    bg.start()
                    time.sleep(0.05)

                    # Main thread continues running snapshot queries freely while refresh waits on I/O
                    t0 = time.monotonic()
                    for _ in range(1_000):
                        _ = snap1.fee_on(h1, "2026-12-10")
                    query_elapsed = time.monotonic() - t0
                    self.assertLess(query_elapsed, 0.25)

                    delay_event.set()
                    bg.join(timeout=5.0)
                    self.assertEqual(refresh_result, [True])

                    snap2 = client.snapshot()
                    self.assertEqual(snap2.last_fee_change_date, dt.date(2026, 12, 11))
                    self.assertEqual(snap1.last_fee_change_date, dt.date(2026, 12, 10))

                    # Old handle still works on old snapshot, rejected on new snapshot
                    self.assertEqual(snap1.fee_on(h1, "2026-12-10").open_fee.value, 0.5)
                    with self.assertRaises(future_meta.FutureMetaError) as ctx:
                        snap2.fee_on(h1, "2026-12-10")
                    _assert_error(ctx.exception, code="INVALID_HANDLE")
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
