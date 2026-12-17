# future-meta Client API（`0.13` 契约，面向 1.0 冻结）

`future-meta` implements the Wire Schema 5 immutable-snapshot contract, converging the entire reader surface onto two core models—**flat `ContractState`** (L1) and **compact `PreparedContract` + `Cursors`** (L2)—plus dedicated **operational diagnostics & checkpoint verification** (`ops`, L3) and **archive authoring** (`authoring`, L4). Once loaded, all queries and cursor traversals execute locally in memory with zero network access and zero hot-path heap allocations.

For migrating existing `0.9.x`, `0.10.0`, `0.11.0`, or `0.12.0` codebases, see the [Version Migration Appendix](#8-version-migration-appendix). This document describes the `0.13` contract (`future-meta = "0.13"`): the older `0.10.0` release still shipped the pre-convergence API (`PreparedFee`, `fee_on`, `prepare_fees`, `Contract` re-exported at the crate root), `0.11.0` did not enable `download` by default, and `0.12.0` did not include `ContractInfo` queries or `TradingDate::epoch_days()`. The 1.0 freeze checklist lives in [提交和发布规则](releasing.md#10-冻结判定0x-试运行期间).

## API Layers & Choose Your Path

| Layer | Target Scenario | Rust Export | Python Export | Core Symbols |
| --- | --- | --- | --- | --- |
| **L1 Core Queries** | Single-contract lookup, pre-market cross-sections, contract metadata, service loading | `future_meta::prelude::*` | Top-level `future_meta` | `load_default` / `load`, `Client`, `FutureMeta`, `ContractState`, `ContractInfo`, `ContractHandle`, `TradingDate`, `Timestamp`, `FeeSpec`, `FeeLeg`, `Exchange`, `TradingStatus`, `FutureMetaError`, `ErrorCode`; `resolve`, `resolve_on`, `contract`, `contracts`, `get_on`, `get_at`, `all_on`, `all_at`, `product_on`, `product_at`, `history` |
| **L2 Hot Path** | Tick backtests, multi-symbol live engines, atomic snapshot rebind | `future_meta::*` | Top-level `future_meta` | `PreparedContract`, `Cursors`, `TradingDayCursors`, `RebindOutcome`, `UnmappedSlot`; `cursors`, `trading_day_cursors`, `remap_handle(s)`, `rebind_to`, `get_or_peek` |
| **L3 Operations** | Six-exchange verification status, offline CI checks, diagnostics | `future_meta::ops::*` | `future_meta.ops` | `UpdateState`, `CoverageReport`, `CoverageDateStatus`, `SnapshotDiagnostics`, `ArchiveSummary`, `ContractCandidate`, `validate_archive_bytes`, `validate_archive_file`, `FutureMeta::diagnostics`, `Client::fetch_update_state` |
| **L4 Authoring** | Daemon & custom offline archive builders | `future_meta::authoring::*` | *(Rust only)* | `FeeArchive`, `Contract`, `ContractSpec`, `ContractFee`, `*Builder` |

```text
Need fee, margin, and spec for one contract on a trading date or instant (L1):
  Rust:   let meta = future_meta::load_default()?;
          let state = meta.get_on("SHFE.cu2701", day)?;
          let fee_cny = state.open_amount(75_000.0, 2.0)?;
  Python: meta = future_meta.load()
          state = meta.get_on("SHFE.cu2701", day)
          fee_cny = state.open_amount(75_000.0, 2.0)

Need full-market or per-product cross-sections (L1):
  Rust:   meta.all_on(day)? / meta.product_on("DCE.l", day)?
  Python: meta.all_on(day) / meta.all_on(day, product="DCE.l")

Need tick or daily backtest hot path (L2):
  Monotonic timestamps  -> Cursors (advance_and_get / advance_and_get_all / get_or_peek)
  Feed trading dates    -> TradingDayCursors (advance_and_get / advance_and_get_all)

Running a long-lived service with periodic updates (L2):
  Client::load(...) -> client.refresh_snapshot() -> cursors.rebind_to(&new_meta)?

Checking six-exchange verification or validating archives offline (L3):
  Rust:   future_meta::ops::{UpdateState, validate_archive_file} / client.fetch_update_state()?
  Python: future_meta.ops.{UpdateState, validate_archive_file} / client.fetch_update_state()
```

---

## 1. Quick Start (L1)

### Rust (`future_meta::prelude::*`)

The `download` feature is enabled by default: the archive is not bundled with the crate, so a new user has no `.fmeta.zst` until `load_default()` / `Client` fetches, verifies, and caches it (`ureq 3` + `rustls`/`ring`, zero `tokio` dependency; wrap in `tokio::task::spawn_blocking` inside async runtimes). For pure offline `.fmeta.zst` loading, set `default-features = false` (6 pure-Rust direct deps: `bincode`, `serde`, `sha2`, `thiserror`, `time`, `zstd`) and use `FutureMeta::from_encoded_file` / `from_encoded_bytes` / `from_reader`; add `features = ["update-state"]` (implied by `download`) to parse `update-state.json` offline without pulling in HTTP/TLS.

```rust
use future_meta::prelude::*;

fn main() -> Result<(), FutureMetaError> {
    let meta = load_default()?;
    let day = TradingDate::parse("2026-10-30")?;

    // One call returns a flat, owned ContractState with contract, spec, margin, and fee rules:
    let state = meta.get_on("SHFE.cu2701", day)?;
    println!(
        "id={}, lot_size={}, tick_value={}, buy_margin={}%",
        state.contract_id,
        state.lot_size,
        state.tick_value(),
        state.buy_margin_percent,
    );

    // Estimate fees and margin directly on ContractState:
    let open_fee = state.open_amount(75_000.0, 2.0)?;
    let buy_margin = state.buy_margin_amount(75_000.0, 2.0);
    println!("open 2 lots = {open_fee:.2} CNY, buy margin = {buy_margin:.2} CNY");
    Ok(())
}
```

Runnable examples:
- Quick start: `cargo run -p future-meta --example quick_query -- SHFE.cu2701 2026-10-30` (symbol/date arguments optional; defaults shown)
- Connectivity smoke test: `cargo run -p future-meta --example online_smoke -- SHFE.cu2701 2026-10-30`
- High-frequency cursor benchmark: `cargo run --release -p future-meta --example perf_smoke -- path/to/latest.fmeta.zst 1000000 100`

### Python (`future_meta`)

`crates/future-meta-py` builds `future_meta` via `PyO3 0.30 + maturin` (`abi3-py310`, Python 3.10+), releasing the GIL (`py.detach`) during I/O and decompression, and shipping PEP 561 stubs ([__init__.pyi](../crates/future-meta-py/python/future_meta/__init__.pyi) and [ops.pyi](../crates/future-meta-py/python/future_meta/ops.pyi)).

```python
import datetime as dt
import future_meta

meta = future_meta.load()
state = meta.get_on("SHFE.cu2701", dt.date(2026, 10, 30))
print(state.contract_id, state.lot_size, state.buy_margin_percent)
print("open 2 lots @ 75000:", state.open_amount(75_000.0, 2.0))
print("buy margin 2 lots @ 75000:", state.buy_margin_amount(75_000.0, 2.0))
```

---

## 2. Full-State Queries, Cross-Sections & Disambiguation (L1)

### Flat `ContractState`

`get_on(target, date)` and `get_at(target, at)` return an owned, flat `ContractState` combining contract identity, specification, margins, fee legs, and the **joint intersection interval** `[trading_date_from, trading_date_to)` / `[effective_from, effective_to)` of the matched fee and specification versions:

- **Unified target**: Rust uses sealed traits `ContractTarget` (`ContractHandle`, `&ContractHandle`, `&str`, `&String`, `&ContractSymbol`) and `ProductTarget` (`&str`, `&String`, `ProductSymbol`, `&ProductSymbol`); Python accepts `str | ContractHandle`.
- **Direct estimation methods**: `tick_value()`, `buy_margin_ratio()`, `sell_margin_ratio()`, `buy_margin_amount(price, lots)`, `sell_margin_amount(price, lots)`, `open_amount(price, lots)`, `close_yesterday_amount(price, lots)`, `close_today_amount(price, lots)`, `intraday_open_amount(price, lots)`, `effective_intraday_open_amount(price, lots)`, plus `prepare() -> Result<PreparedContract, FutureMetaError>`.
- **Unknown fee rules**: `get_on` / `get_at` / `all_on` / `all_at` succeed even when a fee leg is `FeeSpec::Unknown { raw_text }`; calling the corresponding `*_amount(...)` leg or `prepare()` returns `UnsupportedFeeRule` so unknown rules never silently calculate as `0.0`.
- **Exact `+0.0` zero-fee invariant**: Any leg with `FeeSpec::Zero` returns exact `+0.0` (never `-0.0`) for all finite `(price, lots)` inputs.
- **Clearing-house escape hatch**: All `*_amount` methods use IEEE 754 `f64` estimation arithmetic without exchange/broker rounding rules. For settlement reconciliation, read raw fields (`open_fee`, `close_yesterday_fee`, `close_today_fee`, `intraday_open_fee`, `lot_size`, `tick_size`, `buy_margin_percent`, `sell_margin_percent`) and calculate with decimal arithmetic (`rust_decimal` / `decimal.Decimal`).

### Full-Market, Product & Timeline Queries

- **Full-market cross-section**: `all_on(date)` / `all_at(at)` return `Result<Vec<ContractState>, FutureMetaError>` (`list[ContractState]` in Python) in ascending `ContractId` order for all fee-covered contracts with `trading_status != TradingStatus::NotTrading` (retaining `TradingStatus::Unknown` and DCE monthly-average `F` contracts). Both reject dates/instants before history with `BeforeHistory`.
- **Per-product cross-section**:
  - Rust: `product_on(product, date)` and `product_at(product, at)` (checks `ParseSymbol` -> `UnknownProduct` -> `BeforeHistory`).
  - Python: `all_on(date, product="DCE.l")` and `all_at(at, product="DCE.l")`.
- **Contract timeline**: `history(target)` returns all piecewise-constant joint `(fee, spec)` `ContractState` intervals for one contract identity in ascending order (empty for pending-listing contracts with no fee versions yet; returns `AmbiguousContract` if given a multi-generation symbol string).

### Multi-Generation Disambiguation

A concrete `ContractSymbol` can recur across decades (for example, `CZCE.SR801` listed `2017-01-17..=2018-01-15` vs. `2027-01-18..=2028-01-14`):

- `meta.resolve(symbol)` succeeds only when a single generation exists; otherwise it returns `AmbiguousContract { symbol, candidates }` where `candidates` carries each generation's `ContractCandidate { contract_id, listing_date, expiry_date }` in lifecycle order.
- `meta.resolve_on(symbol, date)` selects the unique generation active on `date` (`listing_date..=expiry_date`).
- `meta.resolve_id(contract_id)` resolves a permanent `ContractId` directly (`Option<ContractHandle>` / `ContractHandle | None`).
- `get_on(symbol, date)` disambiguates via `resolve_on(symbol, date)`; `get_at(symbol, at)` searches `[effective_from, effective_to)` across generations without converting `Timestamp` to a calendar date.

### Contract Lifecycle Metadata (`listing_date` / `expiry_date`)

- Every `ContractInfo`, `ContractState`, and `ContractCandidate` exposes optional `listing_date` (first tradable exchange trading day / listing date) and `expiry_date` (last tradable exchange trading day; the delisting / non-tradable boundary). A contract remains active on `expiry_date` itself; archived fee/spec versions are capped at `expiry_date.next_day()` `21:00:00+08:00`.
- The lifecycle interval is inclusive `[listing_date, expiry_date]` and drives `resolve_on`, `ContractInfo::is_active_on(date)`, and multi-generation disambiguation. Multi-generation symbols have complete disjoint bounds (archive invariant 1), so `resolve(symbol)` and `contract(symbol)` return `AmbiguousContract { candidates }` carrying `ContractCandidate { contract_id, listing_date, expiry_date }` for each generation.
- **Standalone metadata lookup (`ContractInfo`)**: call `meta.contract(target)` (accepting a `ContractHandle` or unique concrete symbol) for O(1) static metadata (`contract_id`, `handle`, `symbol`, `exchange`, `product`, `is_monthly_average`, `listing_date`, `expiry_date`, and `is_active_on(date)`), or `meta.contracts()` to enumerate all contracts in ascending `ContractId` order. Both work without a fee-covered date—including pending-listing contracts with empty fee history (allowed by invariant 13), `NotTrading` contracts, and expired contracts—and are not subject to `BeforeHistory`. For multi-generation symbols, resolve a generation handle first via `resolve_on(symbol, date)` or `resolve_id(contract_id)`.
- **On temporal queries**: `get_on` / `get_at` / `history` / `all_on` / `all_at` / `product_on` / `product_at` also carry `listing_date` / `expiry_date` on each `ContractState` (Python: `datetime.date | None`), while `ContractHandle` stays compact (`contract_id` only) and `PreparedContract` omits lifecycle dates for hot-path compactness.
- `expiry_date` may be rule-derived rather than observed per contract. Labeled calendar assumptions (for example the authorized 2027 holiday assumption) live in `update-state.json` `exceptions.assumed_expiry` and are surfaced by `CoverageReport.assumed_expiry` through `UpdateState.check`; they are not stored in the archive.
- **Not included**: delivery dates (first/last delivery day) are neither in Wire Schema 5 nor exposed by the SDK. Locally, `collect_contract_specs.py` records `last_delivery_date` only for SHFE/INE from official ContractBaseInfo `ENDDELIVDATE`; other exchanges have no per-contract official delivery date in the daily parameters and remain empty rather than being inferred.

### Query Boundary Semantics

| Method (Rust / Python) | Axis | Lower Bound |
| --- | --- | --- |
| `get_on` / `all_on` / `product_on` | `TradingDate` (`[trading_date_from, trading_date_to)`) | `date < history_start` -> `BeforeHistory` |
| `get_at` / `all_at` / `product_at` | `Timestamp` (`[effective_from, effective_to)`) | `at < history_start_instant` -> `BeforeHistory` |
| `cursors(handles, start)` | `Timestamp` (both fee & spec `[effective_from, effective_to)`) | `start < history_start_instant` -> `BeforeHistory` |
| `trading_day_cursors(handles, start)` | `TradingDate` (both fee & spec intervals) | `start < history_start` -> `BeforeHistory` |

---

## 3. High-Frequency Backtest Cursors & `PreparedContract` (L2)

Both `Cursors` (timestamp-keyed) and `TradingDayCursors` (trading-day-keyed) are owned (`'static`), accept `ContractHandle` or `Option<ContractHandle>` (`ContractHandle | None` in Python) per slot, track fee and specification transitions simultaneously, preserve caller slot order (including duplicates), and isolate per-slot `NoVersionAt`, `UnsupportedFeeRule`, and `UnmappedSlot` errors without aborting other slots.

`PreparedContract` is a compact, heap-free, `Copy` snapshot exposing `contract_id()`, `lot_size()`, `tick_size()`, `tick_value()`, `trading_status()`, `buy_margin_ratio()`, `sell_margin_ratio()`, and the pre-multiplied `*_amount(price, lots)` methods.

### Rust `Cursors` Hot Path & `get_or_peek`

```rust
use future_meta::{Cursors, Timestamp, TradingDate};

let day = TradingDate::parse("2026-10-30")?;
let handles = [
    meta.resolve_on("SHFE.cu2701", day)?,
    meta.resolve_on("DCE.m2701", day)?,
];
let mut cursors: Cursors = meta.cursors(handles, Timestamp::parse("2026-10-29T21:00:00+08:00")?)?;

for &(unix_nanos, slot, price, lots) in ticks {
    let at = Timestamp::from_unix_nanos(unix_nanos);
    if cursors.next_change().is_some_and(|nc| at >= nc) {
        cursors.advance_to(at)?;
    }
    let prepared = cursors.current(slot)?;
    let _cost = prepared.open_amount(price, lots);
}

// For merged multi-exchange tick feeds with rare millisecond clock jitter:
let jitter_prepared = cursors.get_or_peek(0, slightly_earlier_ts)?;
```

### Rust `TradingDayCursors` (Feed-Supplied Trading Day)

```rust
let day = TradingDate::parse("2026-10-30")?;
let pool: Vec<_> = meta.product_on("SHFE.cu", day)?.into_iter().map(|s| s.handle).collect();
let mut cursors = meta.trading_day_cursors(pool, day)?;
let prepared = cursors.advance_and_get(0, day)?;
let opening_fee = prepared.effective_intraday_open_amount(75_000.0, 2.0);
let margin = prepared.buy_margin_amount(75_000.0, 2.0);
```

### Python Hot Loop with `advance_and_get_all`

Cache prepared values per slot in Python loops and refresh all slots in a single call only when crossing `next_change_unix_nanos`. Both `current_all()` and `advance_and_get_all(at)` return an immutable `tuple[PreparedContract | FutureMetaError, ...]`, keeping per-tick reads (`prepared[slot]`) purely inside CPython without crossing FFI:

```python
cursors = meta.cursors(handles, first_unix_nanos)
prepared = cursors.current_all()
nc = cursors.next_change_unix_nanos

for unix_nanos, slot, price, lots in ticks:
    if nc is not None and unix_nanos >= nc:
        prepared = cursors.advance_and_get_all(unix_nanos)
        nc = cursors.next_change_unix_nanos
    item = prepared[slot]
    if not isinstance(item, future_meta.FutureMetaError):
        cost += item.open_amount(price, lots)
```

### Cursor Semantics & Night-Session Call Auction

- `advance_to` / `advance_and_get` / `advance_and_get_all` reject backward movement with `NonMonotonicTimestamp` (or `NonMonotonicTradingDate`) without modifying cursor state.
- `Cursors::get_or_peek(slot, at)` advances normally when `at >= position()`; when `at < position()` (and `at >= history_start_instant()`), it evaluates `at` via binary search without mutating `position()` or cached slot state.
- `advance_and_get` checks `slot < len()` before monotonicity; once both pass, the new position is committed even if that slot yields `NoVersionAt`, `UnsupportedFeeRule`, or `UnmappedSlot`.
- **Night-session call auctions (`20:55–20:59`)**: Pure calendar transitions switch at `T 21:00:00+08:00` between consecutive weekdays (or `D 00:00:00+08:00` across multi-day weekday holidays). If you need call-auction fees keyed by the feed's trading day `D`, use `trading_day_cursors(handles, d)` or `get_on(target, d)` / `all_on(d)`.

---

## 4. Long-Running Service Refresh & Atomic `rebind_to` (L2)

`Client` is `Send + Sync` (share across Rust threads with `Arc<Client>`; deliberately not `Clone`). `Client::snapshot()` returns a cheap `Arc` clone of the active `FutureMeta` and never panics or fails.

Handles are bound to the snapshot generation that produced them; passing a stale handle to another snapshot fails with `InvalidHandle { handle_token, current_token, contract_id, symbol }`. For cursor-driven engines, **prefer `cursors.rebind_to(&new_meta)`** over manually filtering `remap_handles(...)` (never `.flatten()` a slot-indexed `Vec<Option<ContractHandle>>`, which silently shifts slot indices):

```rust
use std::sync::Arc;
use future_meta::prelude::*;

let client = Arc::new(Client::load(DownloadConfig::default())?);
let mut meta = client.snapshot();
let day = TradingDate::parse("2026-10-30")?;
let handles = [meta.resolve_on("SHFE.cu2701", day)?];
let mut cursors = meta.cursors(handles, Timestamp::parse("2026-10-29T21:00:00+08:00")?)?;

// At an explicit refresh boundary (never inside a tick loop):
if let Some(new_meta) = client.refresh_snapshot()? {
    let outcome = cursors.rebind_to(&new_meta)?;
    if outcome.has_unmapped() {
        eprintln!("unmapped slots: {:?}", outcome.unmapped);
    }
    cursors = outcome.cursors; // exact same length & slot indices preserved
    meta = new_meta;
}
```

```python
client = future_meta.Client.load()
meta = client.snapshot()
handles = [meta.resolve_on("SHFE.cu2701", "2026-10-30")]
cursors = meta.cursors(handles, "2026-10-29T21:00:00+08:00")

updated = client.refresh_snapshot()
if updated is not None:
    outcome = cursors.rebind_to(updated)
    if outcome.has_unmapped:
        print("unmapped:", [(u.slot, u.contract_id, u.symbol) for u in outcome.unmapped])
    cursors = outcome.cursors
    meta = updated
```

- `Client::refresh_snapshot()` returns `Ok(None)` (`None` in Python) on HTTP `304 Not Modified` or unchanged archive SHA-256 without touching disk or replacing `handle_token`. `Client::refresh() -> Result<bool>` remains available.
- `FutureMeta::remap_handle(old)` has an O(1) fast path when `old` already belongs to `self`, and otherwise resolves `old.contract_id()` in `self`.
- `DownloadConfig::default()` reads `FUTURE_META_CACHE_DIR` on each construction (falling back to `std::env::temp_dir().join("future-meta-cache")`). Custom mirror servers can configure `with_update_state_url(...)` alongside `with_manifest_url(...)`.

---

## 5. Operations, Diagnostics & Verification Checkpoints (`ops`, L3)

Verification progress (`checked_through`, `exceptions`) is deliberately decoupled from immutable `FutureMeta` snapshots so daily no-change checks preserve archive SHA-256 and HTTP `304` stability.

### Archive Validation & Snapshot Diagnostics (100% Offline)

- `meta.diagnostics()` returns `SnapshotDiagnostics { schema_version, archive_sha256, handle_token, contract_count, generated_at, history_start, history_start_instant, last_fee_change_date }` (`archive_sha256` is `Some([u8; 32])` when decoded from bytes/file/reader/download, and `None` for in-memory `FutureMeta::from_archive`).
- `ops::validate_archive_bytes(bytes)` and `ops::validate_archive_file(path)` stream-decode, verify all Schema 5 invariants, and return `ArchiveSummary` (including compressed `archive_sha256` / `archive_sha256_hex()`).

### `UpdateState` & `CoverageReport`

`UpdateState` parses schema-2 `update-state.json` (via `Client::fetch_update_state()` using conditional ETag caching without touching `Client::snapshot()`, or offline via `UpdateState::from_file` / `from_json_bytes` under the `update-state` or `download` feature):

```rust
use future_meta::ops::CoverageDateStatus;

let update_state = client.fetch_update_state()?;
let report = update_state.check(&meta, "SHFE.cu2701", day)?;
println!(
    "date_status={:?}, assumed_expiry={}, without_observations={}, archive_matches={:?}, fully_verified={}",
    report.date_status,
    report.assumed_expiry,
    report.without_observations,
    report.archive_matches,
    report.is_fully_verified(),
);
```

```python
from future_meta import ops

update_state = client.fetch_update_state()
report = update_state.check(meta, "SHFE.cu2701", "2026-10-30")
print(report.date_status, report.assumed_expiry, report.without_observations, report.is_fully_verified)
```

- Because pending contracts in production frequently carry **both** `assumed_expiry` and `without_observations` simultaneously, `CoverageReport` exposes them as independent booleans alongside `date_status` (`BeforeHistory` / `Covered` / `BeyondCheckedThrough`) and `archive_matches` (`Option<bool>`).
- `report.is_fully_verified()` is `true` only when `date_status == Covered`, `!assumed_expiry`, `!without_observations`, and `archive_matches == Some(true)`. When starting from a `ContractState`, pass `state.handle` into `update_state.check(&meta, state.handle, date)` so both `history_start` and snapshot digest verification are included. For multi-generation reused symbols (e.g. `CZCE.SR801`) on a non-active date, pass a resolved `ContractHandle` so the target generation is unambiguous.
- `DownloadConfig::effective_update_state_url()` (Python `config.effective_update_state_url`) returns either the explicit `update_state_url` override or the sibling `.../update-state.json` URL derived from a `.../manifest.json` manifest URL. Call `client.refresh_snapshot()` before comparing `archive_matches` if you want the snapshot synchronized with the latest checkpoint.

---

## 6. Types, Time Axes, Units & Error Codes Reference

### Core Primitives & Units

- **`TradingDate`**: `Copy` calendar date (`0001-01-01..=9999-12-31`, `from_ymd`, `parse`, `FromStr`, `year`, `month`, `day`, `epoch_days`, `next_day() -> Option<TradingDate>`, `prev_day() -> Option<TradingDate>`). Never derived implicitly from `Timestamp`.
- **`Timestamp`**: `#[repr(transparent)]` `Copy` wrapper over signed `i64` Unix nanoseconds (`from_unix_nanos`, `from_unix_secs`, `parse`, `FromStr`, `unix_nanos`, `unix_secs`, `subsec_nanos`, `Display` in fixed `+08:00`). Rejects missing offsets or > 9 fractional digits.
- **Interop with `chrono` / `time` / `jiff`**: `future-meta` neither depends on nor leaks those crates' types in its public API; convert at your boundary with the integer bridges below (`TradingDate::epoch_days()` is Unix epoch days with `1970-01-01 = 0`). The reverse direction goes through the components (`from_ymd`, needs `chrono::Datelike` for `NaiveDate`) or, for any library, through the ISO string both sides already speak (`TradingDate` `Display`/`FromStr`/`serde` are `YYYY-MM-DD`).

  ```rust
  use chrono::Datelike;
  use future_meta::{TradingDate, Timestamp};

  let d = TradingDate::parse("2026-01-19")?;

  // TradingDate -> chrono::NaiveDate (719_163 = CE day count of 1970-01-01)
  let nd = chrono::NaiveDate::from_num_days_from_ce_opt(d.epoch_days() + 719_163).unwrap();
  // TradingDate -> time::Date (Julian day number)
  let td = time::Date::from_julian_day(d.epoch_days() + 2_440_588).unwrap();
  // TradingDate -> jiff::civil::Date (components; TradingDate ranges make the casts exact)
  let jd = jiff::civil::Date::new(d.year() as i16, d.month() as i8, d.day() as i8).unwrap();

  // chrono::NaiveDate / time::Date / jiff::civil::Date -> TradingDate
  let _ = TradingDate::from_ymd(nd.year(), nd.month() as u8, nd.day() as u8)?;
  let _ = TradingDate::from_ymd(td.year(), td.month() as u8, td.day())?;
  let _ = TradingDate::from_ymd(jd.year().into(), jd.month() as u8, jd.day() as u8)?;

  // Timestamp <-> common instant types via signed Unix nanoseconds (instant-preserving)
  let ts = Timestamp::parse("2026-01-19T09:30:00.123456789+08:00")?;
  let cdt = chrono::DateTime::from_timestamp_nanos(ts.unix_nanos()); // DateTime<Utc>
  let odt = time::OffsetDateTime::from_unix_timestamp_nanos(ts.unix_nanos() as i128).unwrap();
  let jt = jiff::Timestamp::from_nanosecond(ts.unix_nanos() as i128).unwrap();
  let _ = Timestamp::from_unix_nanos(cdt.timestamp_nanos_opt().unwrap());
  let _ = Timestamp::from_unix_nanos(i64::try_from(odt.unix_timestamp_nanos()).unwrap());
  let _ = Timestamp::from_unix_nanos(i64::try_from(jt.as_nanosecond()).unwrap());
  ```

  Note that `Timestamp` displays in fixed `+08:00`: converting to e.g. `chrono::DateTime<Utc>` preserves the instant but changes the displayed wall clock; re-apply the `+08:00` offset in the target library if you need exchange-local time. There is no `TradingDate::weekday()`; obtain weekday/day-of-year from the converted target type (e.g. `Datelike::weekday`, `time::Date::weekday`, `jiff::civil::Date::weekday`).
- **Concrete Symbols**: `Exchange` (`Exchange::ALL`, `AsRef<str>`), `ContractId` (`From<u32>`, `u32::from`), `ContractSymbol` (`as_str()`, `AsRef<str>`, `Borrow<str>`, `TryFrom<&str>`, `TryFrom<String>`, `is_monthly_average()`), `ProductSymbol`, `NonContractKind`. Uses canonical `EXCHANGE.local` concrete futures codes (preserving exchange casing, 3-digit CZCE months, and uppercase `F` for DCE monthly-average futures such as `DCE.l2611F`, `DCE.pp2611F`, `DCE.v2611F`); exchange option and spread symbols fail with `ParseSymbolError::NotConcreteContract` (`Option` / `Spread`).
- **Margins**: `ContractState.buy_margin_percent` / `sell_margin_percent` are mandatory non-optional percentages in `0.0..=100.0` (e.g., `12.0` for 12%; unlike fees, margins do not have an `Unknown` sentinel and `FeeArchive::validate()` rejects missing margins). `buy_margin_ratio()` / `sell_margin_ratio()` return decimal ratios (`0.12`). `PreparedContract` stores pre-converted decimal ratios.
- **Universe Enumeration & Snapshot-Scoped Equality**: `meta.handles()` and `meta.contracts()` enumerate all contracts in the snapshot in ascending `ContractId` order (including not-yet-listed, `NotTrading`, and expired contracts), `meta.contract(target)` reads static `ContractInfo` in O(1), and `meta.validate_handle(handle)` verifies snapshot ownership in O(1). By contrast, `all_on` / `all_at` / `product_on` / `product_at` filter out `NotTrading` and uncovered contracts, while `get_on` / `get_at` return the target contract even if `NotTrading`. Derived equality on `ContractState` and `ContractInfo` (`PartialEq` / `==`) includes `handle` (with its snapshot token); compare `contract_id`, business fields, or `PreparedContract` across snapshots.
- **Fees & Intraday Open Fee**: `open_fee`, `close_yesterday_fee`, `close_today_fee: FeeSpec`; `intraday_open_fee: Option<FeeSpec>` (`None` on SHFE/INE/CZCE/CFFEX where exchanges do not publish a separate intraday open fee; `Some(...)` on DCE/GFEX). A separately published `intraday_open_fee` **replaces** the ordinary opening fee (never added); `effective_intraday_open_amount` falls back to `open_amount` when `None`.
- **Trading Status**: `TradingStatus` (`Trading` / `NotTrading` / `Unknown`). Note that the six exchanges' daily settlement parameter tables do not publish a uniform halted flag, so current official daily-update archives populate `TradingStatus::Unknown`; do not treat it as an exchange market-open indicator.

### Error Codes (Rust & Python Aligned)

- Rust: `FutureMetaError::code(&self) -> ErrorCode` returns a stable `#[non_exhaustive]` `ErrorCode` enum with `as_str() -> &'static str` and `Display`. All 22 variants (including `UnmappedSlot` and `InvalidUpdateState`) are unconditionally available regardless of enabled features.
- Python: All domain errors raise `future_meta.FutureMetaError` with `.code: ErrorCode` (22 Rust codes + `ErrorCode.UNKNOWN` fallback = 23 values), `.subcode`, `.non_contract_kind`, `.contract_id`, `.symbol`, `.leg: FeeLeg | None` (with `FeeLeg.UNKNOWN` fallback), `.candidates: tuple[ContractCandidate, ...] | None`, `.handle_token`, `.current_token`, and `.slot`. `Exchange`, `TradingStatus`, `FeeKind`, `FeeLeg`, `ErrorCode`, and `ops.CoverageDateStatus` subclass `str, enum.Enum` with `str(e) == e.value`.

### Python Input Type Matrix & Buffer Protocol

- **Trading-day arguments** (`ContractInfo.is_active_on`, `resolve_on`, `get_on`, `all_on`, `trading_day_cursors`, `TradingDayCursors.advance_*`, `ops.UpdateState.{is_date_covered, check}`): accept `"YYYY-MM-DD"` or `datetime.date`; reject `datetime.datetime` statically (via `@overload` + `@deprecated -> NoReturn` in `.pyi`, Python 3.10+ compatible) and at runtime (`TypeError`).
- **Instant arguments** (`get_at`, `all_at`, `cursors`, `Cursors.{advance_*, get_or_peek}`): accept offset-aware RFC 3339 strings, timezone-aware `datetime.datetime`, or signed 64-bit Unix nanoseconds implementing `__index__` (e.g., `int`, `numpy.int64`). Reject `bool`, `float`, and `datetime.date` with `TypeError`; reject naive `datetime`, offsetless strings, and out-of-range `i64` with `ValueError`.
- **Integer slot / ID arguments** (`resolve_id`, `cursors.current`, `cursors[slot]`, `advance_and_get`, `get_or_peek`): accept any `__index__` integer while explicitly rejecting `bool`.
- **Buffer protocol**: `FutureMeta.from_encoded_bytes`, `ops.validate_archive_bytes`, and `ops.UpdateState.from_json_bytes` accept `bytes`, `bytearray`, `memoryview`, `mmap.mmap`, and any 1D byte-wide PEP 688 `Buffer`. Native classes are `@final`. For local editable builds, pass `PYO3_PYTHON="$PWD/.venv/bin/python" cargo build -p future-meta-py` (or use `maturin develop`) so the compiled extension matches the active interpreter.

---

## 7. Archive Authoring (L4, Rust Only)

Raw Schema 5 archive records and builders live under `future_meta::authoring` (with `FeeArchive` also re-exported at the crate root for `FutureMeta::from_archive`):

```rust
use future_meta::authoring::{
    Contract, ContractFee, ContractSpec, FeeArchive,
};
use future_meta::{ContractId, ContractSymbol, FeeSpec, Timestamp, TradingDate, TradingStatus};
```

- `Contract`, `ContractSpec`, `ContractFee`, and `FeeArchive` are `#[non_exhaustive]` and constructed via `::builder(...)` followed by named setters (`maybe_*` sets/clears optional fields; `until(trading_date_to, effective_to)` sets both exclusive interval endpoints) and `.build()`.
- Omitted fee legs default to `FeeSpec::Unknown { raw_text: None }` (never `Zero`), omitted margins default to `None` (rejected by `FeeArchive::validate()` with `InvalidArchiveError::InvalidNumber` until explicitly set to finite `0.0..=100.0`), and `ContractSpec` lot/tick sizes default to `0.0` (rejected until set).
- Builders do not sort or validate: call `archive.canonicalize()` and `archive.validate()?` before use. Derived `Deserialize` on `FeeArchive` does **not** call `validate()`.

---

## 8. Version Migration Appendix

### 0.10.0 -> 0.11.0 Convergence Changes（面向 1.0 冻结）

- **Flat `ContractState` & read-only `ContractInfo` replace single-axis authoring readers**: `fee_on`, `fee_at`, `spec_on`, `spec_at`, `fee_history`, `spec_history`, `fees_on`, `handles_on`, `prepare_fees`, and `prepare_fees_partial` are removed, and raw `authoring::Contract` is no longer returned from queries. Use `get_on`, `get_at`, `all_on`, `all_at`, `product_on` / `product_at` (Python `all_on(..., product=...)`), `contract` / `contracts` (returning read-only `ContractInfo`), `handles`, `history`, and `trading_day_cursors` / `cursors`.
- **Authoring records moved to `future_meta::authoring` (Rust) and removed from Python**: `Contract`, `ContractSpec`, `ContractFee`, and `*Builder` are no longer exported at the Rust crate root or in Python; `FutureMeta::diagnostics()` reports `contract_count` and snapshot metadata.
- **Mandatory non-optional margins on `ContractState` & `PreparedContract`**: Wire Schema 5 binary encoding is unchanged, while `FeeArchive::validate()` now requires both `buy_margin_percent` and `sell_margin_percent` to be present (`0.0..=100.0`), making margin getters and `*_margin_amount` return plain `f64` / `float`.
- **Hot-path renames & upgrades**: `PreparedFee` -> `PreparedContract` (now carrying `contract_id()`), `FeeCursors` -> `Cursors`, cursor constructors accept `Option<ContractHandle>` slots, `rebind_to` replaces manual `.flatten()` remapping, `Cursors::get_or_peek` handles out-of-order clock jitter, and Python `current_all()` / `advance_and_get_all()` return `tuple[PreparedContract | FutureMetaError, ...]`.
- **Structured errors & `ops` module**: `AmbiguousContract` includes `candidates`, `InvalidHandle` includes `handle_token` / `current_token` / `contract_id` / `symbol`, new `UnmappedSlot` & `InvalidUpdateState` error codes, and operational verification lives in `future_meta::ops` / `future_meta.ops`.

### 0.11.0 -> 0.12.0

- **`download` enabled by default**: `default` changes from `[]` to `["download"]`. Downstream crates that relied on the pure-offline default build must set `default-features = false` to keep avoiding the `ureq` / `rustls` / `ring` TLS stack — and add `features = ["update-state"]` if they still need offline `ops::UpdateState` parsing. Wire Schema 5 is unchanged, so snapshots fetched either way decode identically.
- **Canonical concrete contract symbols only**: removed `NonContractKind::MainContinuous`, `NonContractKind::Index`, and special-case `KQ.*` alias parsing (`KQ.*` now fails with `UnknownExchange` like any other unknown exchange prefix).

### 0.12.0 -> 0.13.0

- **Read-only static metadata queries (Rust & Python)**: added `ContractInfo` and `FutureMeta::contract(target)` / `FutureMeta::contracts()` for O(1) lookup and full-universe enumeration of static contract identity and lifecycle bounds (`listing_date`, `expiry_date`, `is_active_on`), including pre-listed, suspended, and expired contracts without fee versions.
- **Rust date interop**: added `TradingDate::epoch_days() -> i32` (Unix epoch days with `1970-01-01 = 0`) for zero-dependency conversion with `chrono`, `time`, and `jiff`.
- **Dependency updates & Wire Schema 5 compatibility**: upgraded internal SDK dependencies (`pyo3 0.30`, `sha2 0.11`, `zstd 0.14.5`) with zero breaking API or wire changes.

### 0.9.x -> 1.0 Migration Table

| 0.9.x API | 1.0 Replacement |
| --- | --- |
| `load_or_fetch(cfg).await` / `DownloadClient::load(cfg).await` | `load_default()` / `load(cfg)` / `Client::load(cfg)` (synchronous; use `spawn_blocking` in async contexts) |
| `client.meta()` | `client.snapshot()` |
| `meta.resolve_contract(sym)` | `meta.resolve(sym)` or `meta.resolve_on(sym, date)` |
| `meta.contract_fee_on(sym, d)` / `contract_spec_on(sym, d)` | `meta.get_on(sym, d)` (flat `ContractState` with direct `*_amount` methods) |
| `meta.contract_fee_asof` / `contract_spec_for_handle_at` | `meta.get_at(target, at)` or `meta.cursors(handles, start)` |
| `meta.underlying_fees_on(prod, d)` | Rust `meta.product_on(prod, d)` / Python `meta.all_on(d, product=prod)` |
| `meta.for_trading_day(d)?.prepare_fee_book(hs)` | `meta.trading_day_cursors(hs, d)` or `meta.all_on(d)` |
| `meta.prepare_fee_cursors(hs, d, ns)` | `meta.cursors(hs, Timestamp::from_unix_nanos(ns))` |
| `archive.history_end` (v4 metadata) | `meta.last_fee_change_date()` (verification status via `ops::UpdateState`) |
| `AsOfError` / `UnsupportedSymbolKind` | `FutureMetaError` (`code() -> ErrorCode`) / `ParseSymbolError::NotConcreteContract` |
| Python `from_file` / `from_compressed_bytes` | `FutureMeta.from_encoded_file` / `FutureMeta.from_encoded_bytes` |
| Python `.to_dict()` on model objects | Direct `@property` attribute reads |
