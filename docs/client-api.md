# future-meta 0.10+ Client API (Rust & Python)

`future-meta` `0.10+` (implementing the target `1.0` Schema 5 contract) loads a Wire Schema 5 archive into an immutable `FutureMeta` query snapshot. Once loaded, all lookups and cursor traversals run locally in memory with zero network access and zero hot-path heap allocations.

For migrating existing 0.9 codebases, see the [0.9 -> 0.10 Migration Table](#09---010-migration-table) below. The [future-meta-1.0-api.md](design/future-meta-1.0-api.md) document is the unfrozen target design for 1.0; where it differs from this document (notably the `spec()` dispatcher, naive-`datetime` handling, and `next_change` methods), this document describes the shipped contract.

## Batch 1 API migration

Date constructors and parsing (`TradingDate::from_ymd`, `TradingDate::parse`, and
`FromStr`) return `ParseDateError`; timestamp parsing and `from_unix_secs` return
`ParseTimestampError`. Both errors implement `Clone`, `Eq`, `Display`, and
`std::error::Error`, and convert into the existing `FutureMetaError` variants with `?`.
`TradingDate::next_day()` and `prev_day()` now return `Option<TradingDate>`:
`None` marks the Gregorian range boundary. Callers returning `Result` should map
`None` to their own boundary error. `TradingDate` and `ContractId` are transparent wrappers.

`ContractSymbol` no longer implements `Deref<Target = str>`; use `as_str()` or
`AsRef<str>` for string operations. `Borrow<str>` supports borrowed string lookups in
maps. Both symbol types implement `TryFrom<&str>` and `TryFrom<String>`.
`ContractId` supports `From<u32>` and `u32::from(id)`. `Exchange::ALL` lists the six
exchanges in canonical order, and `Exchange` implements `AsRef<str>`.
`NonContractKind`, `TemporalQuery`, `VersionKind`, and `FeeLeg` have readable `Display` output.

`FeeArchive::decode_reader(reader)` and `FutureMeta::from_reader(reader)` accept
any `std::io::Read`, retain the 64 MiB decompression guard, and validate the archive.
Derived `FeeArchive` deserialization alone does **not** call `validate()`.
`PreparedFee` makes no C layout guarantee. Archive, manifest, and download errors
preserve underlying error sources where available.

`FeeCursors::position()` returns its current timestamp, and `handles()` borrows the
handles in caller slot order. `Client::config()` borrows its download configuration.
Each `DownloadConfig::default()` reads `FUTURE_META_CACHE_DIR`: a non-empty value
selects that path, while an unset or empty value selects
`std::env::temp_dir().join("future-meta-cache")`. `with_cache_dir` overrides this default.

## Batch 2 trading snapshots and rolling pools

`PreparedFee` is a `Copy` snapshot of the effective fee and specification. Besides
`lot_size` and fee arithmetic it exposes `tick_size()`, `tick_value()` and
`trading_status()`. `buy_margin_ratio()` and `sell_margin_ratio()` return decimal
ratios (for example `Some(0.08)` for 8%), whereas `ContractFee::buy_margin_rate`
and `sell_margin_rate` store percentages (for example `Some(8.0)`).
`buy_margin_amount(price, lots)` and `sell_margin_amount(price, lots)` multiply
price, lots, lot size and that ratio. Unknown margins remain `None`; a known zero
margin remains `Some(0.0)`.

A separately published `intraday_open_fee` **replaces** the normal opening fee;
it is never added to it. `intraday_open_amount(price, lots)` returns only that
optional replacement, while `effective_intraday_open_amount(price, lots)` uses
it when present and otherwise falls back to `open_amount`. An unknown fee in any
of the four fee legs still rejects compilation with `UnsupportedFeeRule`.

`resolve_id(ContractId)` returns the exact generation's handle, or `None` when the
ID is absent. As with other handles, it is valid only for the snapshot that
created it (and clones of that snapshot). `fee_history(handle)` and
`spec_history(handle)` borrow the canonical ascending version slices; a pending
listing may have an empty fee history. `handles_on(product, date)` returns the
same ascending contract IDs as `fees_on`, excluding `NotTrading` and inactive
contracts while retaining unknown trading status and DCE monthly-average `F`
contracts. It is convenient for constructing a rolling contract pool.

`fee_at(handle, timestamp)` and `fee_at_by_symbol(symbol, timestamp)` query the
exact `[effective_from, effective_to)` interval. Like `spec_at`, they never
convert an instant to a trading date. Symbol queries search all generations;
handle queries stay within that handle's generation.

For a feed that supplies its trading day, use `trading_day_cursors(handles, start)`:

```rust
use future_meta::{ProductSymbol, TradingDate};

let day = TradingDate::parse("2026-10-30")?;
let pool = meta.handles_on(&ProductSymbol::parse("SHFE.cu")?, day)?;
let mut cursors = meta.trading_day_cursors(pool, day)?;
let prepared = cursors.advance_and_get(0, day)?;
let opening_fee = prepared.effective_intraday_open_amount(75_000.0, 2.0);
let margin = prepared.buy_margin_amount(75_000.0, 2.0);
```

`TradingDayCursors` owns its snapshot and tracks fee and specification trading-day
boundaries, including gaps, activation and expiry. This lets a night-session
call auction use the feed's next trading day even before the exact-instant
`21:00` boundary. Rebuild the pool at a chosen roll boundary with `handles_on`;
slots retain caller order, including duplicates. `position()` returns the current
trading day, `handles()` borrows the slot handles, and `next_change()` returns the
next trading-day boundary. `advance_to` skips rebuilding unchanged slots.
`advance_and_get` checks the slot first, then rejects backward movement with
`NonMonotonicTradingDate`; backward movement leaves state unchanged. A valid
advance commits its date even when the requested slot returns `NoVersionAt` or
`UnsupportedFeeRule`. Other slots remain usable.

Python exposes these methods with the same names; snapshots expose numeric values
and status as properties. `resolve_id(int)` rejects `bool`, negative values and
values above `u32::MAX`. `fee_history` / `spec_history` accept a handle or an
unambiguous symbol and return lists. `handles_on` returns a handle list.
`trading_day_cursors` and its advancement methods accept a date string or
`datetime.date`, never `datetime.datetime`; the `position` and `next_change` properties
return dates. `fee_at` accepts an instant string, a timezone-aware
`datetime.datetime`, or signed 64-bit Unix nanoseconds, never a plain date. `FeeCursors.position` returns a
`datetime.datetime`, `position_unix_nanos` returns the exact integer position,
and both cursor classes expose an immutable `handles` tuple. `Client.config` returns its
`DownloadConfig`.

## Batch 3 record builders

`Contract`, `ContractSpec`, `ContractFee`, and `FeeArchive` now use
`::builder(...)` followed by named setters and `.build()`. Their builder types
are exported at the crate root. Optional fields start as `None`; `maybe_*`
setters accept an `Option` and can clear a previously set value. Archive tables
start empty. Builders do not sort or validate: call `canonicalize()` as needed
and `validate()` before use.

Omitted fee legs default to `FeeSpec::Unknown { raw_text: None }`, never `Zero`,
and trading status defaults to `TradingStatus::Unknown`. Specification lot and
tick sizes default to `0.0`, deliberately rejected by `FeeArchive::validate()`
until valid values are supplied. For fee and specification versions,
`until(trading_date_to, effective_to)` sets both exclusive interval endpoints.

## Python 1.0 API closeout

`spec_on(target, date)` and `spec_at(target, at)` mirror the fee query methods;
the old `spec` dispatcher is removed. Every instant API requires a timezone-aware
`datetime` (naive values raise `ValueError`), an offset-aware RFC 3339 string, or
signed 64-bit Unix nanoseconds. `spec_on` rejects `datetime` with `TypeError`.

`Contract.exchange` returns an `Exchange`, `Contract.local` returns the local
symbol, and immutable contracts are hashable for dictionary/set use. Errors expose
`ErrorCode` enum members that also compare equal to their string values; their
repr includes the message and available structured fields. `future_meta.__version__`
reports the native package version. Native classes cannot be subclassed.

`FutureMeta.from_encoded_bytes` accepts `bytes`, `bytearray`, `memoryview`,
`mmap.mmap`, and other one-dimensional buffers whose items are one byte wide
(for example `array('B')` or a strided `memoryview`). It copies the bytes out
and releases the temporary view it created, even on failure, so a caller-owned
`bytearray` can be resized afterwards; views the caller holds itself still
count against resizing. Buffers that are not one-dimensional or whose items
are wider than one byte raise `TypeError`.

Both cursor classes support `cursors[slot]`, negative indices and sequence
iteration. Out-of-range indices raise `IndexError`; bools and slices raise
`TypeError`. A valid slot can still raise `NO_VERSION_AT` or
`UNSUPPORTED_FEE_RULE`. `current(slot)` retains its non-negative domain-index
contract. Cursor state (`position`, `handles`, `next_change`, and instant cursor
`position_unix_nanos` / `next_change_unix_nanos`) and `Client.config` are read-only
properties; `snapshot()` and `refresh()` remain methods.

Cache prepared values per slot in Python hot loops, refreshing only at a boundary.
Refresh slot by slot with `advance_and_get` so a slot that turns invalid at a
boundary (no version, unknown fee rule) fails only that slot instead of
aborting the whole tick loop; `list(cursors)` is only suitable when every
slot stays valid for the whole run:

```python
def refresh_prepared(cursors, unix_nanos):
    prepared = []
    for slot in range(len(cursors)):
        try:
            prepared.append(cursors.advance_and_get(slot, unix_nanos))
        except future_meta.FutureMetaError:
            prepared.append(None)
    return prepared

cursors = meta.cursors(handles, first_unix_nanos)
prepared = refresh_prepared(cursors, first_unix_nanos)
nc = cursors.next_change_unix_nanos
for unix_nanos, slot, price, lots in ticks:
    if nc is not None and unix_nanos >= nc:
        prepared = refresh_prepared(cursors, unix_nanos)
        nc = cursors.next_change_unix_nanos
    if prepared[slot] is not None:
        cost += prepared[slot].open_amount(price, lots)
```

## Synchronous Download & Refresh (`download` feature)

`future-meta` `0.10+` removes all `async fn` and `tokio` dependencies from the public API. Behind the optional `download` feature, it uses synchronous `ureq 3` with `rustls` + `ring` and standard library `File::try_lock` content-addressed disk caching (MSRV Rust `1.89`). Inside an async runtime such as Tokio, wrap `load` or `Client::load` / `Client::refresh` in `tokio::task::spawn_blocking`.

```rust
use std::sync::Arc;
use future_meta::{Client, DownloadConfig, TradingDate};

let client = Arc::new(Client::load(DownloadConfig::default())?);
let day = TradingDate::parse("2026-10-30")?;
let mut handle = client.snapshot().resolve_on("SHFE.cu2701", day)?;

// Run at an explicit refresh boundary (never inside a tick loop):
if client.refresh()? {
    handle = client.snapshot().resolve_on("SHFE.cu2701", day)?;
}
let meta = client.snapshot();
let contract = meta.contract(handle)?;
```

- `Client::snapshot()` returns a cheap `Arc` clone of the immutable `FutureMeta` and never panics or fails.
- `Client::refresh()` serializes network refresh work outside the snapshot read lock and returns `Ok(false)` on HTTP `304 Not Modified` or unchanged archive SHA-256 without touching disk or replacing the active snapshot token.
- `Client` is `Send + Sync` and does not implement `Clone`; share an instance via `Arc<Client>`. Handles are bound to the snapshot generation that produced them and cannot be reused across a changed `refresh()` snapshot.
- `load(DownloadConfig::default())` provides a one-shot convenience wrapper over `Client::load(config)?.snapshot()`.

## Core Primitives & Domain Model

All public symbols are re-exported flat from the crate root (`#![forbid(unsafe_code)]`; `time 0.3` is purely private):

- **`TradingDate`**: `Copy` calendar date primitive (`0001-01-01..=9999-12-31`, `from_ymd`, `parse`, `year`, `month`, `day`, `next_day`, `prev_day`). Does not convert implicitly from `Timestamp`.
- **`Timestamp`**: `#[repr(transparent)]` `Copy` wrapper over signed `i64` Unix nanoseconds (`from_unix_nanos`, `from_unix_secs`, `parse`, `unix_nanos`, `unix_secs`, `subsec_nanos`, `Display` in fixed `+08:00`). Rejects offsets missing timezone information or > 9 fractional digits.
- **Concrete Symbols**: `Exchange`, `ContractId`, `ContractSymbol`, `ProductSymbol`, and `NonContractKind`.
  - Concrete symbols (`SHFE.cu2701`, `CZCE.SR701`, `DCE.l2611F`, `DCE.pp2611F`, `DCE.v2611F`) retain uppercase `F` for monthly-average futures.
  - Main-continuous/index/option/spread aliases (`KQ.m@...`, `KQ.i@...`) fail with `ParseSymbolError::NotConcreteContract`.
- **Records (`#[non_exhaustive]` with `::builder(...)` constructors)**:
  - `Contract { id, symbol, listing_date, expiry_date }` + `Contract::is_active_on(date)` (date boundary check; `None` indicates unknown endpoint).
  - `ContractSpec { contract_id, lot_size, tick_size, trading_date, trading_date_to, effective_from, effective_to }` + `ContractSpec::tick_value()`.
  - `ContractFee { contract_id, buy_margin_rate, sell_margin_rate, open_fee, close_yesterday_fee, close_today_fee, intraday_open_fee, trading_status, trading_date, trading_date_to, effective_from, effective_to }`.
  - `FeeSpec` enum: `CnyPerLot { amount }`, `TurnoverRatePerTenThousand { rate }`, `Zero`, `Unknown { raw_text }`.
  - `FeeArchive`: holds `generated_at` (nanosecond precision preserved), `history_start`, `last_fee_change_date`, `history_start_instant`, `contracts`, `specs`, `fees`, plus `canonicalize()`, `validate()`, `encode()`, `decode()`.

## Contract Identity Disambiguation

A `ContractSymbol` can be reused across decades (for example, historical `CZCE.SR801` listed `2017-01-17..=2018-01-15` vs. `2027-01-18..=2028-01-14`).

- `meta.resolve(symbol)` succeeds only when the symbol uniquely identifies a single contract in the snapshot; if multiple generations exist, it returns `FutureMetaError::AmbiguousContract`.
- `meta.resolve_on(symbol, date)` selects the unique generation active on `date` (`Contract::is_active_on(date)`).
- `fee_on_by_symbol` and `spec_on_by_symbol` disambiguate via `resolve_on(symbol, date)`.
- `fee_at_by_symbol` and `spec_at_by_symbol` search `[effective_from, effective_to)` intervals across generations matching that symbol without converting `Timestamp` to a calendar date.

## Queries & Query Boundary Semantics

| Method (Rust) | Axis | Lower Bound |
| --- | --- | --- |
| `fee_on` / `fee_on_by_symbol` | `TradingDate` (`[trading_date, trading_date_to)`) | `date < history_start` -> `BeforeHistory` |
| `spec_on` / `spec_on_by_symbol` | `TradingDate` (`[trading_date, trading_date_to)`) | `date < history_start` -> `BeforeHistory` |
| `fee_at` / `fee_at_by_symbol`, `spec_at` / `spec_at_by_symbol` | `Timestamp` (`[effective_from, effective_to)`) | `at < history_start_instant` -> `BeforeHistory` |
| `fees_on(product, date)` / `handles_on(product, date)` | `TradingDate` (ID ascending, excludes `NotTrading`) | `date < history_start` -> `BeforeHistory` |
| `prepare_fees(handles, date)` | `TradingDate` (`fee_on` * `spec_on.lot_size`) | `date < history_start` -> `BeforeHistory` |
| `cursors(handles, start)` | `Timestamp` (both fee & spec `[effective_from, effective_to)`) | `start < history_start_instant` -> `BeforeHistory` |
| `trading_day_cursors(handles, start)` | `TradingDate` (fee and spec intervals) | `start < history_start` -> `BeforeHistory` |

### Owned `FeeCursors` Hot Path (Rust)

`FeeCursors` is `'static` (clones the internal `Arc` of `FutureMeta`), tracks both fee and specification version boundaries simultaneously, and isolates per-slot gaps or `Unknown` fee legs:

```rust
use future_meta::{FutureMeta, Timestamp, TradingDate};

let day = TradingDate::parse("2026-10-30")?;
let handles = [
    meta.resolve_on("SHFE.cu2701", day)?,
    meta.resolve_on("DCE.m2701", day)?,
];
let mut cursors = meta.cursors(handles, Timestamp::parse("2026-10-29T21:00:00+08:00")?)?;

for &(unix_nanos, slot, price, lots) in ticks {
    let at = Timestamp::from_unix_nanos(unix_nanos);
    if cursors.next_change().is_some_and(|nc| at >= nc) {
        cursors.advance_to(at)?;
    }
    let fee = cursors.current(slot)?;
    let _cost = fee.open_amount(price, lots);
}
```

- `advance_and_get(slot, at)` validates `slot < cursors.len()`, rejects backward movement (`NonMonotonicTimestamp`), advances `self.last = at`, rebuilds slots only when `at >= next_change`, and returns `&PreparedFee` for `slot`.
- Daily rule transitions occur at `T 21:00:00+08:00` when `T` and `D` are consecutive weekdays (`weekday_neighbor(T, 1) == D`), or `D 00:00:00+08:00` across multi-day weekday holidays.
- Night-session call auctions (`20:55-20:59`) occur 1 minute before the `21:00:00+08:00` transition; if you need the call-auction fee for trading day `D`, use `trading_day_cursors(handles, d)` with your feed's trading day, or call `fee_on(handle, d)` / `prepare_fees([handle], d)`.

## Python Bindings (`future_meta`)

`crates/future-meta-py` builds `future_meta` via `PyO3 0.29 + maturin` (`abi3-py310`, Python 3.10+), releasing the GIL (`py.detach`) for I/O and decompression, and exposing typed PEP 561 stubs ([__init__.pyi](../crates/future-meta-py/python/future_meta/__init__.pyi)) and `py.typed`.

```python
import datetime as dt
import future_meta

meta = future_meta.load(future_meta.DownloadConfig())
cu = meta.resolve_on("SHFE.cu2701", dt.date(2026, 10, 30))

# Trading-day queries accept str ("YYYY-MM-DD") or datetime.date (NOT datetime.datetime)
fee = meta.fee_on(cu, dt.date(2026, 10, 30))
spec_day = meta.spec_on(cu, dt.date(2026, 10, 30))

# Instant queries accept RFC 3339 str (with offset), timezone-aware datetime.datetime, or i64 unix_nanos
spec_inst = meta.spec_at(cu, "2026-10-29T21:00:00+08:00")
cursors = meta.cursors([cu], "2026-10-29T21:00:00+08:00")
prepared = cursors.advance_and_get(0, 1793278800_000_000_000)
cost = prepared.open_amount(75000.0, 2.0)
```

### Python Type & Error Contract

- **Date/Instant Type Matrix**:
  - `resolve_on`, `fee_on`, `fees_on`, `handles_on`, `prepare_fees`, `trading_day_cursors` (plus `TradingDayCursors.advance_to` / `advance_and_get`), and `Contract.is_active_on` accept `"YYYY-MM-DD"` strings or `datetime.date` (excluding `datetime.datetime`, which raises `TypeError`).
  - `spec_on(target, date)` accepts `"YYYY-MM-DD"` / `datetime.date`; `spec_at(target, at)` accepts offset-aware RFC 3339 strings, timezone-aware `datetime.datetime`, or signed 64-bit Unix nanoseconds. Naive `datetime` and offsetless time strings raise `ValueError`.
  - `fee_at`, `spec_at`, `cursors(handles, start)`, and `FeeCursors.advance_to` / `advance_and_get` accept offset-aware RFC 3339 strings, timezone-aware `datetime.datetime`, or signed 64-bit `int` Unix nanoseconds (`bool` and `datetime.date` raise `TypeError`; naive `datetime`, offsetless time strings, and out-of-range `i64` raise `ValueError`).
- **Enums & Error Properties**:
  - `Exchange`, `TradingStatus`, `FeeKind`, and `ErrorCode` subclass `str, enum.Enum` with `str(e) == e.value`.
  - All SDK errors raise `future_meta.FutureMetaError` with `.code: ErrorCode` (including `NON_MONOTONIC_TRADING_DATE`), `.subcode` (`PARSE_SYMBOL` / `INVALID_ARCHIVE`), `.non_contract_kind`, `.contract_id`, `.symbol`, and `.leg`.

## Unreleased breaking changes (next release)

The following changes ship with the next release (version bump and `CHANGELOG`
entry land at release time):

- Rust constructors `Contract::new` / `ContractSpec::new` / `ContractFee::new` /
  `FeeArchive::new` are removed; use `::builder(...).build()` (see Batch 3).
- `TradingDate::from_ymd` / `parse` and `Timestamp::parse` / `from_unix_secs`
  (and their `FromStr` impls) return `ParseDateError` / `ParseTimestampError`;
  `TradingDate::next_day()` / `prev_day()` return `Option<TradingDate>`.
- `ContractSymbol` no longer implements `Deref<Target = str>`; use `as_str()`
  or `AsRef<str>`. `PreparedFee` is no longer `#[repr(C)]` and gained
  tick-size, margin-ratio, and trading-status accessors.
- Error `Display` texts changed (variant and leg names render in display form
  instead of `Debug`); match on error variants/codes, not message text.
- Python: `FutureMeta.spec(...)` is removed (use `spec_on` / `spec_at`);
  `FeeCursors.next_change()` / `next_change_unix_nanos()` are now read-only
  properties; naive `datetime` values raise `ValueError` (pass a
  timezone-aware value); unknown `FutureMetaError(code="...")` strings
  degrade to `ErrorCode.UNKNOWN` instead of raising `ValueError`.

## 0.9 -> 0.10 Migration Table

| 0.9.x API | 0.10+ Replacement |
| --- | --- |
| `load_or_fetch(cfg).await` / `DownloadClient::load(cfg).await` | `load(cfg)` / `Client::load(cfg)` (synchronous; use `spawn_blocking` in async contexts) |
| `client.meta()` | `client.snapshot()` |
| `meta.resolve_contract(sym)` | `meta.resolve(sym)` or `meta.resolve_on(sym, date)` |
| `meta.contract(sym)` | Rust: `meta.contract(meta.resolve*(...)?)`; Python: `meta.contract(target)` |
| `meta.contract_fee_on(sym, d)` / `contract_fee_for_handle_on(h, d)` | `meta.fee_on_by_symbol(sym, d)` / `meta.fee_on(h, d)` |
| `meta.contract_fee_asof` / `contract_fee_at` | `fee_on*` (trading-day keyed), `fee_at*` (instant keyed), `cursors` / `trading_day_cursors` |
| `meta.contract_spec_on` / `contract_spec_for_handle_at` | `meta.spec_on_by_symbol` / `meta.spec_at` |
| `meta.underlying_fees_on(prod, d)` | `meta.fees_on(&ProductSymbol::parse(prod)?, d)` -> `(contract, fee)` |
| `meta.for_trading_day(d)?.prepare_fee_book(hs)` | `meta.prepare_fees(hs, d)` |
| `meta.prepare_fee_cursors(hs, d, ns)` | `meta.cursors(hs, Timestamp::from_unix_nanos(ns))` |
| `meta.contract(s).lot_size` / `.tick_size` / `.active` | `meta.spec_on(h, d)?.lot_size` & `.tick_size` / `contract.is_active_on(d)` |
| `archive.history_end` (v4 metadata) | `meta.last_fee_change_date()` (checkpoint verification uses `update-state.json`) |
| `AsOfError` / `UnsupportedSymbolKind` | `FutureMetaError` / `ParseSymbolError::NotConcreteContract` |
| Python `from_file` / `from_compressed_bytes` | `FutureMeta.from_encoded_file` / `FutureMeta.from_encoded_bytes` |
| Python `.to_dict()` on model objects | Direct `@property` attribute reads |
