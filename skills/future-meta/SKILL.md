---
name: future-meta
description: 指导 Rust 与 Python 客户端使用 future-meta 0.10+（Wire Schema 5 / 1.0 目标契约）同步下载刷新中国期货元数据，按交易日与精确时刻查询历史手续费、多空保证金、日内开仓费及合约规格，处理同名多代合约消歧与数据覆盖，并优化高频拥有型游标热路径。
---

# future-meta 0.10+ 客户端手续费、保证金与合约规格指南

这个 skill 用于帮助客户端用户把 `future-meta` `0.10+`（Wire Schema 5，遵循 `1.0` 目标契约）接入 Rust 或 Python 程序、回测引擎、交易系统或研究工具。回答时优先解决“该用哪个 API、代码怎么写、如何做同名多代消歧、按交易日还是精确时刻查询、数据是否覆盖目标日期、热路径怎么放置拥有型游标”。

## 选择 API

根据用户场景选择最小可用路径：

| 场景 | Rust 0.10+ 推荐 | Python 0.10+ 推荐 |
| --- | --- | --- |
| 一次性加载并查某个合约 | `load` + `resolve_on` / `fee_on` / `spec_on` | `load()` + `resolve_on` / `fee_on` / `spec_on` / `spec_at` |
| 查询历史多空保证金率 | `ContractFee.buy_margin_rate` / `sell_margin_rate` | 同左（百分点） |
| 查询日内开仓费或算金额 | `ContractFee.intraday_open_fee` / `PreparedFee::intraday_open_amount` | `fee.intraday_open_fee` / `prepared.intraday_open_amount(price, lots)` |
| 同名跨年代合约消歧（如 `CZCE.SR801`） | `resolve_on(symbol, trading_date)` / `*_by_symbol` | `resolve_on(symbol, trading_date)` |
| 回测按交易日查合约规格 | `spec_on` / `spec_on_by_symbol` | `meta.spec_on(target, date_or_str)` |
| 按精确时刻查合约规格 | `spec_at` / `spec_at_by_symbol` | `meta.spec_at(target, aware_dt_or_rfc3339_or_nanos)` |
| 查某品种全部活跃合约费率 | `fees_on(&ProductSymbol, trading_date)` | `fees_on(product_str, trading_date)` |
| 按行情源已切分交易日准备费用 | `prepare_fees(handles, trading_date)` | `prepare_fees(handles, trading_date)` |
| 高频 tick / 跨日热路径 | `FutureMeta::cursors(handles, start)` -> `FeeCursors` | `meta.cursors(handles, start)` -> `FeeCursors` |
| 长驻服务定期条件刷新 | `Arc<Client>` + `client.refresh()` / `client.snapshot()` | `Client.load()` + `client.refresh()` / `client.snapshot()` |
| 判断历史是否覆盖目标日期 | 另读 `update-state.json`（`schema=2`）的 `checked_through` 与 `exceptions` | 同左 |
| 本地离线 `.fmeta.zst` | `FutureMeta::from_encoded_file` / `from_encoded_bytes` | `FutureMeta.from_encoded_file` / `from_encoded_bytes` |

如果用户提到 tick、高频、回测循环、逐笔、性能、跨日、多合约或 CPU cache，先核对行情时间戳与切换时刻边界；逐笔时间单调递增时直接用拥有型 `FeeCursors`。若需要计算夜盘集合竞价 `20:55–20:59` 按归属交易日计费，使用按交易日查询的 `fee_on` / `prepare_fees`。

## 安装和加载

### Rust（MSRV 1.89，纯同步，无 `tokio` / `time` 公开依赖）

在线下载启用 `download` feature（基于 `ureq 3` + `rustls`/`ring` 与 `File::try_lock` 磁盘缓存；若调用方在 Tokio 中运行，放入 `tokio::task::spawn_blocking`）：

```toml
[dependencies]
future-meta = { version = "0.10", features = ["download"] }
```

```rust
use future_meta::{DownloadConfig, FutureMetaError, Timestamp, TradingDate, load};

fn main() -> Result<(), FutureMetaError> {
    let meta = load(DownloadConfig::default())?;
    let spec = meta.spec_at_by_symbol(
        "DCE.p2605",
        Timestamp::parse("2026-04-09T10:00:00+08:00")?,
    )?;
    let fee = meta.fee_on_by_symbol("SHFE.cu2701", TradingDate::parse("2026-10-30")?)?;

    println!(
        "lot_size={}, tick_size={}, tick_value={}, open={:?}",
        spec.lot_size,
        spec.tick_size,
        spec.tick_value(),
        fee.open_fee,
    );
    Ok(())
}
```

要点：

- 默认 manifest 为 `https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json`，可通过 `FUTURE_META_CACHE_DIR` 或 `DownloadConfig::with_cache_dir` 指定缓存目录。
- Wire Schema 5（`SCHEMA_VERSION = 5`）不兼容 `0.9.x` 及更早客户端（读取 Schema 5 返回 `UnsupportedSchemaVersion`）。升至 `0.10+`（包括后续 `1.0+`）后共享同一 Wire Schema 5 协议，兼容的每日数据更新不要求升级 SDK。
- 纯离线加载时省略 `download` feature（仅 5 个直接依赖：`bincode`、`serde`、`thiserror`、`time` 私有、`zstd`）：

```rust
let meta = future_meta::FutureMeta::from_encoded_file("latest.fmeta.zst")?;
// 或先解码 FeeArchive 再校验加载：
// let archive = future_meta::FeeArchive::decode(&std::fs::read("latest.fmeta.zst")?)?;
// let meta = future_meta::FutureMeta::from_archive(archive)?;
```

### Python（`future_meta`，`PyO3 0.29 + abi3-py310`）

```bash
pip install future-meta
# 或在仓库根目录构建：
maturin develop --release
```

```python
import datetime as dt
import future_meta

meta = future_meta.load()
spec = meta.spec_at("DCE.p2605", "2026-04-09T10:00:00+08:00")
fee = meta.fee_on("SHFE.cu2701", dt.date(2026, 10, 30))
print(spec.lot_size, spec.tick_size, spec.tick_value, fee.open_fee.kind, fee.open_fee.value)

offline_meta = future_meta.FutureMeta.from_encoded_file("latest.fmeta.zst")
```

Python `load` / `Client.load` / `Client.refresh` / `from_encoded_file` / `from_encoded_bytes` 在原生扩展 I/O 与解压期间通过 `py.detach` 释放 GIL。

## 长期运行和实盘刷新

`FutureMeta` 是不可变只读快照（内部 `Arc`）。长驻服务保留单个 `Client` 实例（Rust 用 `Arc<Client>` 共享），平时调用零失败、零 panic 的 `client.snapshot()` 查询，在安全调度点调用 `client.refresh()`：

- HTTP `304 Not Modified` 或 archive SHA-256 未变时返回 `Ok(false)` / `False`：不写磁盘、不解码、不更换 `handle_token`，旧快照、句柄与 `FeeCursors` 继续可用；
- archive SHA-256 变化时，在写锁外完成下载、长度/SHA 校验、Schema 5 解码、manifest 一致性核对与多进程加锁缓存提交，最后原子切换快照返回 `Ok(true)` / `True`；此时必须用新快照重新解析 `ContractHandle` 并重建 `FeeCursors`；
- 下载、校验、解码或写缓存失败返回 `FutureMetaError`，完整保留旧快照、有效磁盘缓存与已验证 ETag。

```rust
use std::sync::Arc;
use future_meta::{Client, DownloadConfig, TradingDate};

let client = Arc::new(Client::load(DownloadConfig::default())?);
let day = TradingDate::parse("2026-10-30")?;
let mut cu = client.snapshot().resolve_on("SHFE.cu2701", day)?;

if client.refresh()? {
    cu = client.snapshot().resolve_on("SHFE.cu2701", day)?;
}
let fee = client.snapshot().fee_on(cu, day)?;
```

## 普通查询与同名多代消歧

- **具体合约与月均价 `F` 合约**：只接受具体期货 symbol（如 `SHFE.cu2701`、`CZCE.SR701`、`DCE.l2611F`、`DCE.pp2611F`、`DCE.v2611F`）；`DCE.*F` 保留大写 `F`，其品种标识仍为 `DCE.l`、`DCE.pp`、`DCE.v`。`KQ.m@...`、`KQ.i@...` 等非具体合约报 `ParseSymbol(NotConcreteContract)`。
- **跨年代同名消歧**：如历史 `CZCE.SR801`（2017–2018）与后续 `CZCE.SR801`（2027–2028）共享代码但 `ContractId` 不同。快照中存在同名多代时 `resolve(sym)` 报 `AmbiguousContract`，应使用 `resolve_on(sym, trading_date)`、`fee_on_by_symbol(sym, date)`、`spec_on_by_symbol(sym, date)` 或 `spec_at_by_symbol(sym, at)`。
- **品种视图**：`fees_on(&ProductSymbol::parse("DCE.l")?, day)`（Python `meta.fees_on("DCE.l", day)`）按 `ContractId` 升序返回非 `NotTrading` 的 `(Contract, ContractFee)`，保留 `Unknown` 与月均价 `F` 合约；`fee_on` 是单合约原始规则读取，不过滤状态。

## 合约规格与生命周期

`Contract` 不再保存冗余静态规格字段或 `active` 布尔；历史规格与每跳价值必须通过 `spec_on*` 或 `spec_at*` 读取 `ContractSpec`：

- `lot_size`、`tick_size`、`tick_value()`（`lot_size * tick_size`）；
- `trading_date` / `trading_date_to`（半开交易日区间）；`effective_from` / `effective_to`（半开精确时刻区间，`None` 表示开放）；
- `contract.is_active_on(trading_date)` 仅根据已知 `listing_date` / `expiry_date` 边界排除越界日期，不能证明当天开市。

## 保证金、`FeeSpec` 与日内开仓费

- `FeeSpec` 变体（Python 通过 `spec.kind: FeeKind` 与 `spec.value: float | None` 读取）：
  - `CnyPerLot { amount }`：元/手固定金额；
  - `TurnoverRatePerTenThousand { rate }`：成交金额万分比（已剔除 `0.0` 归一为 `Zero`）；
  - `Zero`：明确官方零值；
  - `Unknown { raw_text }`：公布但无法解析，与未公布的 `intraday_open_fee = None` 严格区分。
- `buy_margin_rate` / `sell_margin_rate` 为百分点（`12.0` = 12%）。

## 数据覆盖与更新状态边界

- `FutureMeta::last_fee_change_date()` 与 `manifest.history_end` 表示最后一条费率版本的起始交易日，**不是**六所检查截止日；无业务变化时 `archive` 与 `manifest` 不变。
- 检查实际六所完整核验进度请另读 `update-state.json`（`schema = 2`）：`checked_through`（六所同步推进）、`last_success_at`、`last_attempt`、`exceptions.assumed_expiry` / `exceptions.without_observations`（均以 `EXCHANGE.local@YYYY-MM-DD` 为稳定跨年代键）以及 `source_versions.specifications.approved_through`。
- 离线查询超出 `last_fee_change_date` 或开放版本之后，不代表官方参数尚未变化或当天开市。

## 高频回测热路径：拥有型 `FeeCursors`

`FeeCursors` 不带借用生命周期（Rust 与 Python 同一套实现），同时追踪 `ContractFee` 与 `ContractSpec` 两个维度的精确切换边界，并对各槽位独立隔离空档、未上市、到期或 `Unknown` 规则：

```rust
use future_meta::{FutureMeta, Timestamp};

let cu = meta.resolve("SHFE.cu2701")?;
let mut cursors = meta.cursors([cu], Timestamp::from_unix_nanos(ticks[0].0))?;

for &(unix_nanos, slot, price, lots) in ticks {
    let at = Timestamp::from_unix_nanos(unix_nanos);
    if cursors.next_change().is_some_and(|nc| at >= nc) {
        cursors.advance_to(at)?;
    }
    let fee = cursors.current(slot)?;
    let _cost = fee.open_amount(price, lots);
}
```

Python 高频热循环优先传 `i64` Unix 纳秒并使用 `next_change_unix_nanos`；逐槽 `advance_and_get` 让单个槽位在边界处失效时只影响该槽，`list(cursors)` 仅在全部槽位全程有效时可用：

```python
cu = meta.resolve_on("SHFE.cu2701", "2026-10-30")
cursors = meta.cursors([cu], first_unix_nanos)
prepared = cursors.advance_and_get(0, first_unix_nanos)
nc = cursors.next_change_unix_nanos

for unix_nanos, slot, price, lots in ticks:
    if nc is not None and unix_nanos >= nc:
        prepared = cursors.advance_and_get(0, unix_nanos)
        nc = cursors.next_change_unix_nanos
    cost += prepared.open_amount(price, lots)
```

## 时间与夜盘集合竞价边界

- 无官方精确时刻的版本边界按纯交易日历决定：相邻交易工作日（含周五→周一）在 `T 21:00:00+08:00` 切换；跨工作日休市（如国庆、春节前后）在 `D 00:00:00+08:00` 切换；已知到期日 `E` 在 `E 21:00:00+08:00` 同步封口。
- `Timestamp` 不提供隐式 `to_trading_date`，也不公开 `TradingDate::midnight_instant()`，避免把夜盘时刻误当成交易日日历日。
- 夜盘集合竞价 `20:55–20:59` 落在 `21:00:00+08:00` 之前；若业务需要将集合竞价委托按归属交易日 `D` 计费，请使用按交易日推进的 `trading_day_cursors(handles, d)` 或显式调用 `fee_on(handle, d)` / `prepare_fees(handles, d)`。
- Python 类型与接口约定：
  - 按交易日接口（`resolve_on`、`fee_on`、`spec_on`、`fees_on`、`handles_on`、`prepare_fees`、`trading_day_cursors`、`TradingDayCursors.advance_*`、`Contract.is_active_on`）严禁传 `datetime.datetime`（抛 `TypeError`），须传 `datetime.date` 或 `"YYYY-MM-DD"`；
  - 按精确时刻接口（`fee_at`、`spec_at`、`cursors`、`FeeCursors.advance_*`）只接受带偏移的 RFC 3339 字符串、带时区的 `datetime.datetime`（naive `datetime` 抛 `ValueError`）或 64 位 Unix 纳秒 `int`（禁 `bool`）；
  - `Contract` 可哈希并提供 `.exchange` / `.local`；游标只读状态（`position`、`position_unix_nanos`、`handles`、`next_change`、`next_change_unix_nanos`）与 `Client.config` 均为 `@property`，支持 `cursors[slot]`（含负索引与迭代）；`FutureMeta.from_encoded_bytes` 支持 `bytes`、`bytearray`、`memoryview`、`mmap` 等一维字节缓冲区；包版本见 `future_meta.__version__`。

## 错误处理

- Rust 匹配 `FutureMetaError`、`InvalidArchiveError`、`ParseSymbolError`、`Exchange`、`FeeLeg`、`TradingStatus`、`FeeSpec` 等非穷举枚举时均须保留 `_` 通配分支。
- Python 统一捕获 `future_meta.FutureMetaError` 并检查结构化 `.code`（`ErrorCode` 字符串枚举，兼容 `== "CODE"` 与 `is ErrorCode.CODE`，覆盖 `PARSE_SYMBOL`、`AMBIGUOUS_CONTRACT`、`UNKNOWN_CONTRACT`、`UNKNOWN_PRODUCT`、`NO_VERSION_AT`、`UNSUPPORTED_FEE_RULE`、`INVALID_ARCHIVE`、`INVALID_HANDLE`、`INVALID_FEE_SLOT`、`BEFORE_HISTORY`、`NON_MONOTONIC_TIMESTAMP`、`NON_MONOTONIC_TRADING_DATE`、`UNSUPPORTED_SCHEMA_VERSION` 等全部 21 项）、`.subcode`、`.non_contract_kind`、`.contract_id`、`.symbol` 与 `.leg`，不得解析错误消息字符串。
