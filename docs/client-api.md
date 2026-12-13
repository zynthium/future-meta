# future-meta 0.10+ Client API (Rust & Python)

`future-meta` `0.10+` (implementing the target `1.0` Schema 5 contract) loads a Wire Schema 5 archive into an immutable `FutureMeta` query snapshot. Once loaded, all lookups and cursor traversals run locally in memory with zero network access and zero hot-path heap allocations.

For migrating existing 0.9 codebases, see the [0.9 -> 0.10 Migration Table](#09---010-migration-table) below and the full specification in [future-meta-1.0-api.md](design/future-meta-1.0-api.md).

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
- **Records (`#[non_exhaustive]` with `::new(...)` constructors)**:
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
- `spec_at_by_symbol` searches spec `[effective_from, effective_to)` intervals across generations matching that symbol without converting `Timestamp` to a calendar date.

## Queries & Query Boundary Semantics

| Method (Rust) | Axis | Lower Bound |
| --- | --- | --- |
| `fee_on` / `fee_on_by_symbol` | `TradingDate` (`[trading_date, trading_date_to)`) | `date < history_start` -> `BeforeHistory` |
| `spec_on` / `spec_on_by_symbol` | `TradingDate` (`[trading_date, trading_date_to)`) | `date < history_start` -> `BeforeHistory` |
| `spec_at` / `spec_at_by_symbol` | `Timestamp` (`[effective_from, effective_to)`) | `at < history_start_instant` -> `BeforeHistory` |
| `fees_on(product, date)` | `TradingDate` (ID ascending, excludes `NotTrading`) | `date < history_start` -> `BeforeHistory` |
| `prepare_fees(handles, date)` | `TradingDate` (`fee_on` * `spec_on.lot_size`) | `date < history_start` -> `BeforeHistory` |
| `cursors(handles, start)` | `Timestamp` (both fee & spec `[effective_from, effective_to)`) | `start < history_start_instant` -> `BeforeHistory` |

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
- Night-session call auctions (`20:55-20:59`) occur 1 minute before the `21:00:00+08:00` transition; if you need the call-auction fee for trading day `D`, call `fee_on(handle, d)` or `prepare_fees([handle], d)` with your feed's trading day.

## Python Bindings (`future_meta`)

`crates/future-meta-py` builds `future_meta` via `PyO3 0.29 + maturin` (`abi3-py310`, Python 3.10+), releasing the GIL (`py.detach`) for I/O and decompression, and exposing typed PEP 561 stubs ([__init__.pyi](../crates/future-meta-py/python/future_meta/__init__.pyi)) and `py.typed`.

```python
import datetime as dt
import future_meta

meta = future_meta.load(future_meta.DownloadConfig())
cu = meta.resolve_on("SHFE.cu2701", dt.date(2026, 10, 30))

# Trading-day queries accept str ("YYYY-MM-DD") or datetime.date (NOT datetime.datetime)
fee = meta.fee_on(cu, dt.date(2026, 10, 30))
spec_day = meta.spec(cu, dt.date(2026, 10, 30))

# Instant queries accept RFC 3339 str (with offset), datetime.datetime (naive treated as +08:00), or i64 unix_nanos (cursors)
spec_inst = meta.spec(cu, "2026-10-29T21:00:00+08:00")
cursors = meta.cursors([cu], "2026-10-29T21:00:00+08:00")
prepared = cursors.advance_and_get(0, 1793278800_000_000_000)
cost = prepared.open_amount(75000.0, 2.0)
```

### Python Type & Error Contract

- **Date/Instant Type Matrix**:
  - `resolve_on`, `fee_on`, `fees_on`, `prepare_fees`, and `Contract.is_active_on` accept `"YYYY-MM-DD"` strings or `datetime.date` (excluding `datetime.datetime`, which raises `TypeError`).
  - `spec(target, when)` dispatches `"YYYY-MM-DD"` / `datetime.date` to `spec_on`, and offset-aware RFC 3339 strings / `datetime.datetime` to `spec_at` (offsetless time strings raise `ValueError`; naive `datetime` assumes fixed `+08:00`).
  - `cursors(handles, start)` and `advance_to` / `advance_and_get` accept offset-aware RFC 3339 strings, `datetime.datetime`, or signed 64-bit `int` Unix nanoseconds (`bool` raises `TypeError`; out-of-range `i64` raises `ValueError`).
- **Enums & Error Properties**:
  - `Exchange`, `TradingStatus`, and `FeeKind` subclass `str, enum.Enum` with `str(e) == e.value`.
  - All SDK errors raise `future_meta.FutureMetaError` with `.code` (all 19 Rust variants), `.subcode` (`PARSE_SYMBOL` / `INVALID_ARCHIVE`), `.non_contract_kind`, `.contract_id`, `.symbol`, and `.leg`.

## 0.9 -> 0.10 Migration Table

| 0.9.x API | 0.10+ Replacement |
| --- | --- |
| `load_or_fetch(cfg).await` / `DownloadClient::load(cfg).await` | `load(cfg)` / `Client::load(cfg)` (synchronous; use `spawn_blocking` in async contexts) |
| `client.meta()` | `client.snapshot()` |
| `meta.resolve_contract(sym)` | `meta.resolve(sym)` or `meta.resolve_on(sym, date)` |
| `meta.contract(sym)` | Rust: `meta.contract(meta.resolve*(...)?)`; Python: `meta.contract(target)` |
| `meta.contract_fee_on(sym, d)` / `contract_fee_for_handle_on(h, d)` | `meta.fee_on_by_symbol(sym, d)` / `meta.fee_on(h, d)` |
| `meta.contract_fee_asof` / `contract_fee_at` | `fee_on*` (trading-day keyed) or `cursors` (tick streams) |
| `meta.contract_spec_on` / `contract_spec_for_handle_at` | `meta.spec_on_by_symbol` / `meta.spec_at` |
| `meta.underlying_fees_on(prod, d)` | `meta.fees_on(&ProductSymbol::parse(prod)?, d)` -> `(contract, fee)` |
| `meta.for_trading_day(d)?.prepare_fee_book(hs)` | `meta.prepare_fees(hs, d)` |
| `meta.prepare_fee_cursors(hs, d, ns)` | `meta.cursors(hs, Timestamp::from_unix_nanos(ns))` |
| `meta.contract(s).lot_size` / `.tick_size` / `.active` | `meta.spec_on(h, d)?.lot_size` & `.tick_size` / `contract.is_active_on(d)` |
| `archive.history_end` (v4 metadata) | `meta.last_fee_change_date()` (checkpoint verification uses `update-state.json`) |
| `AsOfError` / `UnsupportedSymbolKind` | `FutureMetaError` / `ParseSymbolError::NotConcreteContract` |
| Python `from_file` / `from_compressed_bytes` | `FutureMeta.from_encoded_file` / `FutureMeta.from_encoded_bytes` |
| Python `.to_dict()` on model objects | Direct `@property` attribute reads |
