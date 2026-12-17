"""Chinese futures fee, margin, and contract specification as-of query client."""

from enum import Enum as _Enum
from typing import TYPE_CHECKING as _TYPE_CHECKING, Sequence as _Sequence

if _TYPE_CHECKING:
    from .ops import ContractCandidate as _ContractCandidate


class Exchange(str, _Enum):
    SHFE = "SHFE"
    INE = "INE"
    DCE = "DCE"
    CZCE = "CZCE"
    GFEX = "GFEX"
    CFFEX = "CFFEX"

    def __str__(self) -> str:
        return self.value


class TradingStatus(str, _Enum):
    TRADING = "Trading"
    NOT_TRADING = "NotTrading"
    UNKNOWN = "Unknown"

    def __str__(self) -> str:
        return self.value


class FeeKind(str, _Enum):
    CNY_PER_LOT = "CnyPerLot"
    TURNOVER_RATE_PER_TEN_THOUSAND = "TurnoverRatePerTenThousand"
    ZERO = "Zero"
    UNKNOWN = "Unknown"

    def __str__(self) -> str:
        return self.value


class FeeLeg(str, _Enum):
    OPEN = "OPEN"
    CLOSE_YESTERDAY = "CLOSE_YESTERDAY"
    CLOSE_TODAY = "CLOSE_TODAY"
    INTRADAY_OPEN = "INTRADAY_OPEN"
    UNKNOWN = "UNKNOWN"

    def __str__(self) -> str:
        return self.value


class ErrorCode(str, _Enum):
    PARSE_SYMBOL = "PARSE_SYMBOL"
    UNKNOWN_CONTRACT = "UNKNOWN_CONTRACT"
    AMBIGUOUS_CONTRACT = "AMBIGUOUS_CONTRACT"
    INVALID_HANDLE = "INVALID_HANDLE"
    INVALID_FEE_SLOT = "INVALID_FEE_SLOT"
    UNKNOWN_PRODUCT = "UNKNOWN_PRODUCT"
    NO_VERSION_AT = "NO_VERSION_AT"
    BEFORE_HISTORY = "BEFORE_HISTORY"
    NON_MONOTONIC_TIMESTAMP = "NON_MONOTONIC_TIMESTAMP"
    NON_MONOTONIC_TRADING_DATE = "NON_MONOTONIC_TRADING_DATE"
    UNSUPPORTED_FEE_RULE = "UNSUPPORTED_FEE_RULE"
    INVALID_ARCHIVE = "INVALID_ARCHIVE"
    CORRUPT_ARCHIVE = "CORRUPT_ARCHIVE"
    UNSUPPORTED_SCHEMA_VERSION = "UNSUPPORTED_SCHEMA_VERSION"
    INVALID_TIMESTAMP = "INVALID_TIMESTAMP"
    INVALID_TRADING_DATE = "INVALID_TRADING_DATE"
    INVALID_MANIFEST = "INVALID_MANIFEST"
    CHECKSUM_MISMATCH = "CHECKSUM_MISMATCH"
    DOWNLOAD = "DOWNLOAD"
    IO = "IO"
    UNMAPPED_SLOT = "UNMAPPED_SLOT"
    INVALID_UPDATE_STATE = "INVALID_UPDATE_STATE"
    UNKNOWN = "UNKNOWN"

    def __str__(self) -> str:
        return self.value


class FutureMetaError(Exception):
    def __init__(
        self,
        message: str,
        *,
        code: ErrorCode | str,
        subcode: str | None = None,
        non_contract_kind: str | None = None,
        contract_id: int | None = None,
        symbol: str | None = None,
        leg: FeeLeg | str | None = None,
        candidates: _Sequence["_ContractCandidate"] | None = None,
        handle_token: int | None = None,
        current_token: int | None = None,
        slot: int | None = None,
    ) -> None:
        super().__init__(message)
        if isinstance(code, ErrorCode):
            self._code = code
        else:
            # Unknown strings (e.g. a newer Rust error code than this Python
            # enum knows) degrade to UNKNOWN instead of raising ValueError
            # and masking the original domain error.
            try:
                self._code = ErrorCode(code)
            except ValueError:
                self._code = ErrorCode.UNKNOWN
        self._subcode = subcode
        self._non_contract_kind = non_contract_kind
        self._contract_id = contract_id
        self._symbol = symbol
        if leg is None:
            self._leg = None
        elif isinstance(leg, FeeLeg):
            self._leg = leg
        else:
            try:
                self._leg = FeeLeg(leg)
            except ValueError:
                self._leg = FeeLeg.UNKNOWN
        self._candidates = tuple(candidates) if candidates is not None else None
        self._handle_token = handle_token
        self._current_token = current_token
        self._slot = slot

    def __repr__(self) -> str:
        fields = [f"code={self.code!r}"]
        for name in ("subcode", "non_contract_kind", "contract_id", "symbol", "leg", "candidates", "handle_token", "current_token", "slot"):
            value = getattr(self, name)
            if value is not None:
                fields.append(f"{name}={value!r}")
        return f"FutureMetaError({str(self)!r}, {', '.join(fields)})"

    @property
    def code(self) -> ErrorCode:
        return self._code

    @property
    def subcode(self) -> str | None:
        return self._subcode

    @property
    def non_contract_kind(self) -> str | None:
        return self._non_contract_kind

    @property
    def contract_id(self) -> int | None:
        return self._contract_id

    @property
    def symbol(self) -> str | None:
        return self._symbol

    @property
    def leg(self) -> FeeLeg | None:
        return self._leg


    @property
    def candidates(self) -> tuple["_ContractCandidate", ...] | None:
        return self._candidates

    @property
    def handle_token(self) -> int | None:
        return self._handle_token

    @property
    def current_token(self) -> int | None:
        return self._current_token

    @property
    def slot(self) -> int | None:
        return self._slot


def _load_native():
    try:
        from . import _native as mod

        return mod
    except ImportError:
        import importlib.machinery
        import importlib.util
        import os
        from pathlib import Path
        import subprocess
        import sys

        parents = Path(__file__).resolve().parents
        if len(parents) <= 4:
            raise
        root = parents[4]
        py_manifest = root / "crates/future-meta-py/Cargo.toml"
        core_manifest = root / "crates/future-meta/Cargo.toml"
        if not (py_manifest.is_file() and core_manifest.is_file()):
            raise
        rust_sources = [
            *list((root / "crates/future-meta-py/src").glob("*.rs")),
            *list((root / "crates/future-meta/src").glob("*.rs")),
            py_manifest,
            core_manifest,
        ]
        candidates = [
            root / "target" / profile / name
            for profile in ("debug", "release")
            for name in (
                "libfuture_meta_py.dylib",
                "libfuture_meta_py.so",
                "future_meta_py.dll",
            )
        ]
        existing = [p for p in candidates if p.is_file()]
        latest_src_mtime = max(
            (p.stat().st_mtime for p in rust_sources if p.is_file()),
            default=0.0,
        )
        needs_build = bool(rust_sources) and (
            not existing
            or max(p.stat().st_mtime for p in existing) < latest_src_mtime
        )
        if needs_build:
            build_env = os.environ.copy()
            if not build_env.get("PYO3_PYTHON"):
                build_env["PYO3_PYTHON"] = sys.executable
            subprocess.run(
                ["cargo", "build", "-p", "future-meta-py", "--offline"],
                cwd=root,
                env=build_env,
                check=True,
            )
            existing = [p for p in candidates if p.is_file()]
        if not existing:
            raise
        lib_path = max(existing, key=lambda p: p.stat().st_mtime)
        loader = importlib.machinery.ExtensionFileLoader(
            "future_meta._native", str(lib_path)
        )
        spec = importlib.util.spec_from_loader("future_meta._native", loader)
        if spec is None:
            raise
        mod = importlib.util.module_from_spec(spec)
        sys.modules["future_meta._native"] = mod
        loader.exec_module(mod)
        return mod


_native = _load_native()
_native._init_python_types(Exchange, TradingStatus, FeeKind, FutureMetaError)

__version__ = _native.__version__
SCHEMA_VERSION = _native.SCHEMA_VERSION
FeeSpec = _native.FeeSpec
ContractHandle = _native.ContractHandle
ContractInfo = _native.ContractInfo
ContractState = _native.ContractState
PreparedContract = _native.PreparedContract
Cursors = _native.Cursors
TradingDayCursors = _native.TradingDayCursors
UnmappedSlot = _native.UnmappedSlot
RebindOutcome = _native.RebindOutcome
FutureMeta = _native.FutureMeta
DownloadConfig = _native.DownloadConfig
Client = _native.Client
load = _native.load
parse_contract_symbol = _native.parse_contract_symbol
product_symbol = _native.product_symbol

from . import ops

__all__ = ['SCHEMA_VERSION', 'Exchange', 'TradingStatus', 'FeeKind', 'FeeLeg', 'ErrorCode', 'FutureMetaError', 'FeeSpec', 'ContractHandle', 'ContractInfo', 'ContractState', 'PreparedContract', 'Cursors', 'TradingDayCursors', 'UnmappedSlot', 'RebindOutcome', 'FutureMeta', 'DownloadConfig', 'Client', 'load', 'parse_contract_symbol', 'product_symbol']
