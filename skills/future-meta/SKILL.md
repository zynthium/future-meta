---
name: future-meta
description: 查询中国期货（SHFE/INE/DCE/CZCE/CFFEX/GFEX）历史手续费、保证金与合约规格的 future-meta（Rust/Python）SDK 接入指南。当用户需要获取国内期货元数据或接入 future-meta 时使用。
---

# future-meta 客户端手续费、保证金与合约规格指南

这个 skill 用于帮助客户端用户把 `future-meta`（Wire Schema 5，`0.13` 契约，面向 1.0 冻结）接入 Rust 或 Python 程序、回测引擎、交易系统或研究工具。回答时优先解决：选哪一层 API（L1–L4）、合约代码规范、Rust/Python 写法、同名多代消歧、按交易日还是精确时刻查询、长驻服务如何安全 `rebind_to`，以及如何用 `ops::UpdateState` 核查六所覆盖。

## 选择 API

| 场景 | 层级 | Rust 推荐 | Python 推荐 |
| --- | :---: | --- | --- |
| 一次性加载并查单合约全量状态与算费 | L1 | `load_default()` + `get_on(sym, day)` + `state.open_amount(...)` | `load()` + `get_on(sym, day)` + `state.open_amount(...)` |
| 按精确时刻查单合约全量状态 | L1 | `get_at(target, at)` | `meta.get_at(target, aware_dt_or_rfc3339_or_nanos)` |
| 全市场或按品种截面查询 | L1 | `all_on(day)` / `all_at(at)` / `product_on(prod, day)` / `product_at(prod, at)` | `all_on(day, product=None)` / `all_at(at, product=None)` |
| 查单合约或全库静态身份与生命周期（`listing_date` / `expiry_date`） | L1 | `contract(target)` / `contracts()` 返回 `ContractInfo`（含预上市无费率合约） | `meta.contract(target)` / `meta.contracts()` |
| 查单合约历史参数调整时间线 | L1 | `history(target)` | `meta.history(target)` |
| 同名跨年代合约消歧（如 `CZCE.SR801`） | L1 | `resolve_on(symbol, date)` / `get_on` / `get_at`（`resolve` 返回带 `candidates` 的 `AmbiguousContract`） | 同左 |
| 高频 tick / 跨日热路径 | L2 | `meta.cursors` / `trading_day_cursors` + `PreparedContract` | `meta.cursors` / `trading_day_cursors` + `advance_and_get_all`（返回 `tuple`） |
| 跨交易所合并流偶发乱序兜底 | L2 | `cursors.get_or_peek(slot, at)` | `cursors.get_or_peek(slot, at)` |
| 长驻服务条件刷新与游标原子迁移 | L2 | `Arc<Client>` + `refresh_snapshot()` + `cursors.rebind_to(&new_meta)` | `Client.load()` + `refresh_snapshot()` + `cursors.rebind_to(new_meta)` |
| 核查六所覆盖截止日与例外声明 | L3 | `client.fetch_update_state()` + `update_state.check(&meta, target, day)` | `from future_meta import ops`; `client.fetch_update_state().check(meta, target, day)` |
| 离线校验 `.fmeta.zst` 与快照诊断 | L3 | `ops::validate_archive_file` / `meta.diagnostics()` | `ops.validate_archive_file` / `meta.diagnostics()` |
| 构造或修改 Schema 5 Archive | L4 | `future_meta::authoring::*` | *(仅 Rust)* |

如果用户提到 tick、高频、回测循环、逐笔、性能、跨日、多合约或 CPU cache，优先使用拥有型 `Cursors` / `TradingDayCursors`；若需要夜盘集合竞价 `20:55–20:59` 按归属交易日计费，使用 `trading_day_cursors` 或 `get_on` / `all_on`。

## 合约代码规范

- 仅接受规范 `EXCHANGE.local` 具体交割期货合约代码（大写交易所 + 保留交易所官方大小写），例如 `SHFE.cu2701`、`INE.sc2606`、`DCE.p2605`、`CZCE.SR701`、`CFFEX.IF2606`、`GFEX.si2605`。
- **郑商所三位年月**：保留官方三位年月（如 `CZCE.SR801`）；跨十年同名合约通过 `resolve_on(symbol, date)`、`get_on`、`get_at` 或永久 `resolve_id(contract_id)` 消歧。
- **大商所月均价 `F` 合约**：保留大写 `F` 尾缀（如 `DCE.l2611F`、`DCE.pp2611F`、`DCE.v2611F`）；按品种查询统一传 `DCE.l` / `DCE.pp` / `DCE.v`（同时涵盖普通与 `F` 合约，切勿传 `DCE.l-F`）。
- **非具体合约**：不接受主连/指数等非具体交割合约（调用方需先映射为具体合约）；交易所期权与价差合约返回 `NotConcreteContract`。

## 安装和加载

### Rust（MSRV 1.89，纯同步，零 `tokio` 公开依赖）

`download` 默认启用（archive 不随 crate 分发，新用户经 `load_default()` 拉取、校验并缓存到本地，可通过环境变量 `FUTURE_META_CACHE_DIR` 覆盖缓存目录；基于同步 `ureq 3` + `rustls`/`ring` 与多进程文件锁，在 Tokio 中使用时包在 `tokio::task::spawn_blocking` 内）：

```toml
[dependencies]
future-meta = "0.13"
```

> 仅 `0.10` 及更早版本为收敛前旧 API（`PreparedFee`、`fee_on`、`prepare_fees`）；`0.13` 含默认 `download` 与 `ContractInfo` 查询。

```rust
use future_meta::prelude::*;

fn main() -> Result<(), FutureMetaError> {
    let meta = load_default()?;
    let state = meta.get_on("SHFE.cu2701", TradingDate::parse("2026-10-30")?)?;
    println!(
        "lot_size={}, tick_value={}, margin={}%, open_2lots={:.2}",
        state.lot_size,
        state.tick_value(),
        state.buy_margin_percent,
        state.open_amount(75_000.0, 2.0)?,
    );
    Ok(())
}
```

- 纯离线加载设置 `default-features = false`（仅 6 个纯 Rust 直接依赖，前提是已有 `.fmeta.zst` 文件）：`FutureMeta::from_encoded_file("latest.fmeta.zst")?`。
- 纯离线解析 `update-state.json` 启用 `update-state` feature（仅额外增加 `serde_json`）。

### Python（3.10+，`future_meta` + `future_meta.ops`，`PyO3 0.30 + abi3-py310`）

```bash
pip install future-meta
```

```python
import datetime as dt
import future_meta
from future_meta import ops

meta = future_meta.load()
state = meta.get_on("SHFE.cu2701", dt.date(2026, 10, 30))
print(state.lot_size, state.tick_value, state.buy_margin_percent, state.open_amount(75_000.0, 2.0))

# 按品种或全市场截面（同时包含普通与月均价 F 合约）
dce_l = meta.all_on(dt.date(2026, 10, 30), product="DCE.l")

# 离线加载与校验
summary = ops.validate_archive_file("latest.fmeta.zst")
offline_meta = future_meta.FutureMeta.from_encoded_file("latest.fmeta.zst")
```

同样支持通过 `FUTURE_META_CACHE_DIR` 指定缓存目录；阻塞下载、刷新、解压与校验期间通过 `py.detach` 释放 GIL。

## 长期运行刷新与原子 `rebind_to`

`load_default()` / `future_meta.load()` 只返回一次性不可变快照（`FutureMeta` 内部为 `Arc`），无法刷新。长驻服务请持有单个 `Client`（Rust 用 `Arc<Client>`），平时调用零失败、零 panic 的 `client.snapshot()` 查询，在显式安全点调用 `client.refresh_snapshot()`：

- HTTP `304` 或 SHA-256 未变返回 `None`：不写磁盘、不更换 `handle_token`，旧句柄与游标继续有效；
- SHA-256 变化时返回 `Some(new_meta)`：用 **`cursors.rebind_to(&new_meta)?`** 原子迁移游标（严格保持槽位长度和下标，失效合约进入单槽 `UnmappedSlot` 隔离态并汇总在 `outcome.unmapped`），**切勿**对 `remap_handles` 结果直接 `.flatten()` 用于按 slot 下标寻址的引擎。

```rust
use std::sync::Arc;
use future_meta::prelude::*;

let client = Arc::new(Client::load(DownloadConfig::default())?);
let mut meta = client.snapshot();
let cu = meta.resolve_on("SHFE.cu2701", TradingDate::parse("2026-10-30")?)?;
let mut cursors = meta.cursors([cu], Timestamp::parse("2026-10-29T21:00:00+08:00")?)?;

if let Some(new_meta) = client.refresh_snapshot()? {
    let outcome = cursors.rebind_to(&new_meta)?;
    if outcome.has_unmapped() {
        eprintln!("unmapped slots: {:?}", outcome.unmapped);
    }
    cursors = outcome.cursors;
    meta = new_meta;
}
```

## 高频回测热路径：`Cursors` 与 `PreparedContract`

`Cursors` 与 `TradingDayCursors` 内部持有 `FutureMeta` 的 `Arc` 克隆，原生接受 `ContractHandle` 或 `Option<ContractHandle>`，单槽隔离 `NoVersionAt`、`UnsupportedFeeRule` 与 `UnmappedSlot`。

注意返回类型区分：Rust 中 `ContractState::*_amount(...)` 返回 `Result<f64, FutureMetaError>`（因费率腿可能是 `Unknown`），而 `PreparedContract::*_amount(...)` 已在构建/推进时校验过费率规则，**直接返回 `f64`**（不要加 `?`）。

```rust
use future_meta::{Timestamp, TradingDate};

let cu = meta.resolve_on("SHFE.cu2701", TradingDate::parse("2026-10-30")?)?;
let mut cursors = meta.cursors([cu], Timestamp::from_unix_nanos(ticks[0].0))?;

for &(unix_nanos, slot, price, lots) in ticks {
    let at = Timestamp::from_unix_nanos(unix_nanos);
    if cursors.next_change().is_some_and(|nc| at >= nc) {
        cursors.advance_to(at)?;
    }
    let prepared = cursors.current(slot)?;
    let _cost = prepared.open_amount(price, lots);
}
```

Python 高频循环传支持 `__index__` 的 `i64` Unix 纳秒（含 `int`、`numpy.int64`），并在跨越 `next_change_unix_nanos` 时调用 `advance_and_get_all` 获取不可变 `tuple[PreparedContract | FutureMetaError, ...]`：

```python
cu = meta.resolve_on("SHFE.cu2701", "2026-10-30")
cursors = meta.cursors([cu], first_unix_nanos)
prepared = cursors.current_all()
nc = cursors.next_change_unix_nanos

for unix_nanos, slot, price, lots in ticks:
    if nc is not None and unix_nanos >= nc:
        prepared = cursors.advance_and_get_all(unix_nanos)
        nc = cursors.next_change_unix_nanos
    item = prepared[slot]
    if isinstance(item, future_meta.FutureMetaError):
        # 按 item.code（如 NO_VERSION_AT / UNSUPPORTED_FEE_RULE / UNMAPPED_SLOT）显式处理
        raise item
    cost += item.open_amount(price, lots)
```

跨交易所合并流出现偶发毫秒级乱序时，调用 `cursors.get_or_peek(slot, at)` 即可在不破坏游标单调水位线的前提下完成单次回溯读取。

## 字段语义、边界与 `ops::UpdateState`

- **保证金**：`buy_margin_percent` / `sell_margin_percent` 为必填非可选百分点（`12.0` = 12%）；`buy_margin_ratio` / `sell_margin_ratio`（Rust 为方法、Python 为属性）为小数比例（`0.12`）。
- **手续费与零费率**：`open_fee` / `close_yesterday_fee` / `close_today_fee` 为规范化 `FeeSpec`；`intraday_open_fee` 为 `Option<FeeSpec>`（仅 DCE/GFEX 独立公布，SHFE/INE/CZCE/CFFEX 为 `None`；`effective_intraday_open_amount` 未公布时回落 `open_amount`）；`FeeSpec::Zero` 对任意有限输入返回精确 `+0.0`。
- **生命周期与全集枚举**：`meta.contract(target)` 与 `meta.contracts()` 返回静态元数据 `ContractInfo`（含预上市/停牌/已到期合约，`listing_date` / `expiry_date` 为闭区间，不受 `BeforeHistory` 限制）；也可通过 `meta.handles()` 枚举全库句柄。
- **估算与清结算边界**：`*_amount` 为 IEEE 754 `f64` 估算算术，不含交易所/期货公司分位舍入；盘后对账请读取 `ContractState` 原始字段并用定点小数库计算。
- **交易状态**：六所日度结算参数表无统一停牌列，官方日更归档中 `trading_status` 默认为 `TradingStatus::Unknown`，不能当作开市判断。
- **时间与夜盘集合竞价**：相邻工作日（含周五→周一）于 `T 21:00:00+08:00` 切换，跨工作日休市于 `D 00:00:00+08:00` 切换，到期日 `E` 在 `E 21:00:00+08:00` / `E.next_day()` 封口。夜盘集合竞价 `20:55–20:59` 需按归属交易日计费请用 `trading_day_cursors` 或 `get_on` / `all_on`。
- **六所覆盖核查（勿误用 `history_end`）**：无费率变化时不会重新生成 archive，**不能**用 `manifest.history_end` 或 `last_fee_change_date` 判断数据是否已核验到今天。请通过 `client.fetch_update_state()`（条件 ETag 缓存，不更换快照）或 `ops::UpdateState::from_file` 获取 `UpdateState`，调用 `update_state.check(&meta, target, day)` 获得 `CoverageReport`（查看 `date_status`、`assumed_expiry`、`without_observations`、`archive_matches` 与 `is_fully_verified`，后者 Rust 为方法、Python 为属性；多代合约在非活跃日请传 `ContractHandle`）。
- **错误处理**：不要解析错误消息文本；Rust 匹配 `err.code()`，Python 捕获 `future_meta.FutureMetaError` 检查 `.code` 与结构化属性（如 `.subcode`、`.non_contract_kind`、`.candidates`、`.slot`、`.leg`）。
