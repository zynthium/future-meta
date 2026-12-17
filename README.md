# future-meta

[![Crates.io](https://img.shields.io/crates/v/future-meta.svg)](https://crates.io/crates/future-meta)
[![docs.rs](https://docs.rs/future-meta/badge.svg)](https://docs.rs/future-meta)
[![PyPI](https://img.shields.io/pypi/v/future-meta.svg)](https://pypi.org/project/future-meta/)
[![CI](https://github.com/zynthium/future-meta/actions/workflows/ci.yml/badge.svg)](https://github.com/zynthium/future-meta/actions/workflows/ci.yml)
[![update-fee-data](https://github.com/zynthium/future-meta/actions/workflows/update-fee-data.yml/badge.svg)](https://github.com/zynthium/future-meta/actions/workflows/update-fee-data.yml)
[![Rust 2024](https://img.shields.io/badge/Rust-2024%20(MSRV%201.89)-orange.svg)](https://www.rust-lang.org/)
[![Python 3.10+](https://img.shields.io/badge/Python-3.10%2B-3776AB.svg)](https://www.python.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/zynthium/future-meta/blob/main/LICENSE)

**中国六大期货交易所历史手续费、保证金与合约规格的高性能本地查询 SDK（Rust & Python）。**

[快速开始](#快速开始) · [数据覆盖范围](#数据覆盖范围) · [高频回测与长驻服务](#高频回测与长驻服务) · [API 速查](#api-速查与边界语义) · [文档导航](#文档导航) · [常见问题](#常见问题)

---

`future-meta` 从中国六大期货交易所官方结算参数与规则原件持续维护具体交割合约的手续费、买卖保证金率和合约规格（合约乘数、最小变动价位）变更历史。客户端通过独立 `data` 分支拉取经 SHA-256 校验的不可变压缩快照（Wire Schema 5），加载后在本地内存中完成零网络依赖、零热路径堆分配的按交易日（`TradingDate`）与精确时刻（`Timestamp`）查询。

## 数据覆盖范围

| 交易所 | 代码 | 合约代码格式示例 | 特殊支持 |
| --- | --- | --- | --- |
| 上海期货交易所 | `SHFE` | `SHFE.cu2701` | 全品种具体交割合约 |
| 上海国际能源交易中心 | `INE` | `INE.sc2606` | 全品种具体交割合约 |
| 大连商品交易所 | `DCE` | `DCE.p2605`、`DCE.l2611F` | 独立日内开仓费（`intraday_open_fee`）与 `l/pp/v` 月均价 `F` 合约 |
| 郑州商品交易所 | `CZCE` | `CZCE.SR701`、`CZCE.SR801` | 跨十年三位年份同名合约自动交割代际消歧 |
| 中国金融期货交易所 | `CFFEX` | `CFFEX.IF2606`、`CFFEX.T2606` | 股指与国债全品种 |
| 广州期货交易所 | `GFEX` | `GFEX.si2605` | 独立日内开仓费（`intraday_open_fee`） |

- **历史区间**：`2016-01-04` 至今，工作日盘后自动增量核验并发布更新。
- **单包体积**：全量压缩快照仅约 ~190 KB（zstd），毫秒级加载入内存。
- **合约粒度**：严格采用 `EXCHANGE.local` 具体交割期货合约代码（大写交易所代码 + 交易所官方合约代码，保留大小写、`CZCE` 三位年月及 `DCE` 月均价 `F` 尾缀）；格式与 TqSdk 具体合约代码直接兼容，也可方便对接 CTP、vn.py 等中国期货量化生态。不接受主连/指数等非具体交割合约（需先映射为具体交割合约），交易所期权与价差合约返回 `NotConcreteContract`。

---

## 核心特性

- **按场景分层 API（L1–L4）**：L1 扁平 `ContractState` 覆盖单合约、全市场/品种截面与完整历史；L2 `PreparedContract` + `Cursors` / `TradingDayCursors` 专攻零堆分配高频回测；L3 `ops` 提供覆盖度核查与离线校验；L4 `authoring` 隔离归档构建。
- **精确交割身份与跨十年消歧**：每个具体交割合约拥有永久 `ContractId`；遇到郑商所三位年份跨十年复用的同代码合约（如 2018 与 2028 的 `CZCE.SR801`），`resolve` 返回携带全部候选的 `AmbiguousContract`，`resolve_on` / `get_on` / `get_at` 按日期精确消歧。
- **完整支持大商所月均价合约**：原生保留 `DCE.l2611F`、`DCE.pp2611F`、`DCE.v2611F` 大写 `F` 尾缀及独立费率、规格与生命周期，按品种查询同时涵盖普通与月均价合约。
- **纯同步、零 `unsafe` 与轻量依赖**：Rust 核心采用 `#![forbid(unsafe_code)]`；`download` 默认启用，在线下载基于同步 `ureq 3`（`rustls` + `ring`）与多进程文件锁内容寻址缓存，不绑定任何异步运行时。纯离线构建（`default-features = false`）仅 6 个纯 Rust 直接依赖。
- **Python 3.10+ 原生扩展**：基于 `PyO3 0.30 + maturin`（`abi3-py310`）提供多平台预编译 Wheel；阻塞 I/O 与解压经 `py.detach` 释放 GIL，内置 Python 3.10+ 兼容 `.pyi` 类型桩与 `__index__` 纳秒时间戳支持（兼容 `numpy.int64`）。
- **可复现的不可变数据分发**：数据发布与 SDK 版本完全解耦，仅在业务参数发生变化时发布新 `data-*` Release 附件，保障回测输入确定可复现。

---

## 安装

### Rust（MSRV 1.89）

```bash
cargo add future-meta
```

或在 `Cargo.toml` 中添加：

```toml
[dependencies]
future-meta = "0.13"
```

数据 archive 不随源码或二进制分发，因此 `download` 默认启用：新用户无需先持有项目专用 `.fmeta.zst` 即可用 `load_default()` 拉取并校验最新快照。纯离线/嵌入式用户设置 `default-features = false` 退出（仅 6 个纯 Rust 直接依赖），再按需启用 `update-state`。

| Feature | 默认启用 | 说明 |
| --- | :---: | --- |
| `default` | 是 | 同 `download`，开箱即用在线拉取、条件刷新与多进程本地缓存 |
| `update-state` | 是（随 `download`） | 启用 `ops::UpdateState` 对 `update-state.json` 的离线 JSON 解析；`default-features = false` 后可单独启用，仅额外引入 `serde_json` |
| `download` | 是 | 含 `update-state`，启用 `load_default` / `Client` 在线拉取、条件刷新与多进程本地缓存 |

> 在 `tokio` 等异步运行时中使用在线加载或刷新时，直接包在 `tokio::task::spawn_blocking` 内调用即可。

### Python（3.10+）

通过 [PyPI](https://pypi.org/project/future-meta/) 安装预编译 Wheel（支持 Linux `x86_64`/`aarch64`、macOS `x86_64`/`arm64`、Windows `x86_64`）：

```bash
pip install future-meta
```

从源码本地构建安装：

```bash
maturin develop --release
```

---

## 快速开始

### Rust

```rust
use future_meta::prelude::*;

fn main() -> Result<(), FutureMetaError> {
    // 1. 拉取最新 manifest 与 Wire Schema 5 快照并自动缓存到本地
    let meta = load_default()?;

    // 2. 单合约全量查询：一次获取合约规格、手续费与买卖保证金
    let day = TradingDate::parse("2026-10-30")?;
    let state = meta.get_on("SHFE.cu2701", day)?;
    println!(
        "id={}, lot_size={}, tick_value={}, buy_margin={}%",
        state.contract_id,
        state.lot_size,
        state.tick_value(),
        state.buy_margin_percent,
    );
    println!(
        "open 2 lots @ 75000 = {:.2} CNY, buy_margin = {:.2} CNY",
        state.open_amount(75_000.0, 2.0)?,
        state.buy_margin_amount(75_000.0, 2.0),
    );

    // 3. 按精确时刻或按品种截面查询
    let at = Timestamp::parse("2026-04-09T10:00:00+08:00")?;
    let p_state = meta.get_at("DCE.p2605", at)?;
    println!("DCE.p2605 lot_size={}", p_state.lot_size);

    for item in meta.product_on("DCE.l", day)? {
        println!("{} open={:?}", item.symbol, item.open_fee);
    }
    Ok(())
}
```

也可以直接运行内置在线示例验证（可选参数为合约代码与交易日 `YYYY-MM-DD`，缺省为 `SHFE.cu2701` 与 `2026-10-30`）：

```bash
cargo run -p future-meta --example quick_query -- \
  SHFE.cu2701 2026-10-30
```

### Python

```python
import datetime as dt
import future_meta

# 1. 拉取并缓存最新快照（离线文件可使用 FutureMeta.from_encoded_file(...)）
meta = future_meta.load()

# 2. 单合约按交易日查询并估算手续费与保证金
day = dt.date(2026, 10, 30)
state = meta.get_on("SHFE.cu2701", day)
print(state.contract_id, state.lot_size, state.buy_margin_percent)
print("open 2 lots @ 75000:", state.open_amount(75_000.0, 2.0))
print("buy margin:", state.buy_margin_amount(75_000.0, 2.0))

# 3. 按品种截面查询（同时包含普通与月均价 F 合约）
dce_l = meta.all_on(day, product="DCE.l")
print("DCE.l active contracts:", len(dce_l))
```

---

## 高频回测与长驻服务

### Tick / 日频回测热路径（L2）

跨多日逐笔回测推荐在循环外将目标合约解析为 `ContractHandle` 并映射为连续槽位（`slot`），通过拥有型 `Cursors` 在热循环中实现零堆分配查询：

```rust
use future_meta::{Client, DownloadConfig, Timestamp};

let meta = Client::load(DownloadConfig::default())?.snapshot();
let cu = meta.resolve("SHFE.cu2701")?;
let mut cursors = meta.cursors([cu], Timestamp::from_unix_nanos(first_unix_nanos))?;

for tick in ticks {
    let at = Timestamp::from_unix_nanos(tick.unix_nanos);
    if cursors.next_change().is_some_and(|nc| at >= nc) {
        cursors.advance_to(at)?;
    }

    let prepared = cursors.current(tick.fee_slot)?;
    let _amount = prepared.open_amount(tick.price, tick.lots);
}
```

- **单步推进与乱序容错**：可用 `cursors.advance_and_get(slot, at)?` 合并推进与读取；多所合并逐笔流遇毫秒级时钟微幅抖动时，调用 `cursors.get_or_peek(slot, at)?`（不破坏单调水位线）。
- **按交易日驱动**：若行情源自带交易日归属（含夜盘 `20:55–20:59` 集合竞价场景），使用 `meta.trading_day_cursors(handles, start_day)`。
- **Python 批量热循环**：使用 `cursors.current_all()` / `cursors.advance_and_get_all(unix_nanos)` 一次性返回不可变 `tuple[PreparedContract | FutureMetaError, ...]`，避免每笔 tick 跨越 FFI 边界。

### 长驻服务热刷新与覆盖度核查（L2 / L3）

交易系统或常驻服务可通过 `Client` 执行条件刷新（`ETag` / `304`）、原子迁移现有游标槽位，并核对六所最新核验截止日与例外声明：

```rust
use future_meta::prelude::*;

let client = Client::load(DownloadConfig::default())?;
let day = TradingDate::parse("2026-10-30")?;
let handle = client.snapshot().resolve_on("SHFE.cu2701", day)?;
let mut cursors = client
    .snapshot()
    .cursors([handle], Timestamp::parse("2026-10-29T21:00:00+08:00")?)?;

// 条件刷新并在快照变更时原子重绑游标（保留全部槽位下标）
if let Some(new_meta) = client.refresh_snapshot()? {
    let outcome = cursors.rebind_to(&new_meta)?;
    cursors = outcome.cursors;
}

// L3：核查六所核验进度、快照 SHA 与例外标签
let update_state = client.fetch_update_state()?;
let report = update_state.check(&client.snapshot(), "SHFE.cu2701", day)?;
println!("fully_verified={}", report.is_fully_verified());
```

```python
import datetime as dt
import future_meta

client = future_meta.Client.load()
meta = client.snapshot()
day = dt.date(2026, 10, 30)
handle = meta.resolve_on("SHFE.cu2701", day)
cursors = meta.cursors([handle], "2026-10-29T21:00:00+08:00")

# 条件刷新与原子重绑
if (updated := client.refresh_snapshot()) is not None:
    cursors = cursors.rebind_to(updated).cursors
    meta = updated

# L3：核查六所核验进度与例外标签
update_state = client.fetch_update_state()
report = update_state.check(meta, "SHFE.cu2701", day)
print(report.date_status, report.assumed_expiry, report.is_fully_verified)
```

---

## API 速查与边界语义

完整数据结构、方法签名、错误码与迁移指南详见 [客户端查询 API 说明](https://github.com/zynthium/future-meta/blob/main/docs/client-api.md)。

| API（Rust / Python） | 层级 | 说明 |
| --- | :---: | --- |
| `get_on` / `get_at` | L1 | 单合约按交易日或精确时刻查询扁平 `ContractState`（内置算费/算保证金方法） |
| `all_on` / `all_at` / `product_on` / `product_at` | L1 | 全市场或按品种截面查询（Python 合并为 `all_on(date, product=None)` / `all_at(at, product=None)`） |
| `history(target)` | L1 | 返回单合约按费率与规格联合切分点展开的全部 `ContractState` 历史切片 |
| `contract(target)` / `contracts()` | L1 | O(1) 读取单合约或枚举全库静态身份与生命周期元数据 `ContractInfo`（含预上市、停牌与已到期合约） |
| `resolve` / `resolve_on` / `resolve_id` / `handles` | L1 | 解析具体合约或枚举全库句柄；同名多代时 `resolve` / `contract` 返回带 `candidates` 的 `AmbiguousContract` |
| `cursors` / `trading_day_cursors` | L2 | 构建支持 `Option<ContractHandle>` 槽位的 `Cursors` / `TradingDayCursors` |
| `Cursors::get_or_peek` / `rebind_to` | L2 | 乱序单次回溯查询；快照热切换后保留全部槽位下标的原子迁移 |
| `Client::refresh_snapshot` / `remap_handles` | L2 | 长驻服务条件刷新与等长句柄重映射 |
| `ops::UpdateState` / `Client::fetch_update_state` | L3 | 条件拉取并核对 `update-state.json` 的 `checked_through`、例外标签与快照 SHA |
| `ops::validate_archive_bytes` / `validate_archive_file` / `diagnostics` | L3 | 离线校验 `.fmeta.zst` 并读取 `ArchiveSummary` / `SnapshotDiagnostics` |

### 关键语义说明

- **切换时刻边界**：无显式官方时刻的版本边界按交易日历确定：相邻工作日（含周五→下周一）于 `T 21:00:00+08:00` 切换；跨工作日休市于 `D 00:00:00+08:00` 切换；已知到期日 `E` 在 `E 21:00:00+08:00` / `E.next_day()` 同步封口。夜盘集合竞价 `20:55–20:59` 位于 `21:00:00+08:00` 之前，按归属交易日计费请使用 `trading_day_cursors` 或 `get_on` / `all_on`。
- **浮点估算与清结算边界**：`*_amount` 方法采用 IEEE 754 `f64` 估算算术（`FeeSpec::Zero` 对任意有限输入返回精确 `+0.0`），不包含交易所或期货公司分位舍入规则；需要盘后定点清结算请直接读取 `ContractState` 原始参数并配合定点小数库计算。
- **字段语义与单位**：`open_fee` / `close_yesterday_fee` / `close_today_fee` 为规范化 `FeeSpec`（`CnyPerLot` / `TurnoverRatePerTenThousand` / `Zero` / `Unknown`）；`intraday_open_fee` 为 `Option<FeeSpec>`（SHFE/INE/CZCE/CFFEX 为 `None`，DCE/GFEX 独立公布）；`buy_margin_percent` / `sell_margin_percent` 为必填非空百分点（`12.0` 表示 12%），`buy_margin_ratio()` / `sell_margin_ratio()` 返回小数比例（`0.12`）。

---

## 架构与数据更新机制

```mermaid
flowchart LR
    archive[上一版 Schema 5 archive] --> daemon[future-meta-tools]
    exchange[六所官方缺失交易日参数] --> daemon
    rules[已审阅规则配置与准入日历] --> daemon
    state["data 分支: manifest (v5) 与 update-state (schema=2)"] --> daemon
    daemon --> releases[GitHub Release: 不可变 data-* 附件]
    daemon --> state
    state --> client["future-meta SDK (Rust / Python)"]
    releases --> client
    client --> app[量化交易 / 回测与研究系统]
```

### 工作区结构

| 路径 | 说明 |
| --- | --- |
| `crates/future-meta` | 纯安全 Rust 客户端核心库：查询模型、Wire Schema 5 编解码、`Cursors`、`ops`、`authoring` 及默认启用的 `download` 缓存（纯离线可经 `default-features = false` 关闭） |
| `crates/future-meta-py` | 基于 `PyO3 0.30 + maturin`（`abi3-py310`）的独立 Python 扩展 `future_meta` 与 `future_meta.ops` |
| `crates/future-meta-tools` | 纯 archive 增量合并与校验核心；可选 `--features sqlite-tools` 提供本地离线 SQLite 重建与导出工具 |
| `config/` | 经审阅的官方轻量规则配置（`official-rules.json`）与交易日历准入配置（`update-calendar.json`） |
| `scripts/` | 生产自动更新、跨 runner 故障转移采集、新品种按需接入与独立手动规则审阅工具 |

### 自动更新、时间语义与兼容性

- **固定索引与缓存**：默认索引为 [manifest.json](https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json)，可通过环境变量 `FUTURE_META_CACHE_DIR` 覆盖本地缓存目录。
- **无 SQLite 在线增量**：每日以北京时间 `18:30` 结算定稿为切日线，直接以既有 Schema 5 客户端 archive 为基线补齐缺失交易日；仅当业务字段变化时发布新的 `data-*` Release 附件，无变化时保持 archive 字节与 SHA-256 不变，仅推进状态检查点。
- **数据版本保留与不可变语义**：每次生成的 `latest.fmeta.zst` 按 `data-<UTC时间>-<SHA前缀>` Tag 发布，协议上不覆盖既有附件，并配合仓库级 GitHub Immutable Releases 保证平台侧不可篡改；为控制发布体量，自动清理仅保留 `current_release`（当前最新）与 `previous_release`（上一版本），并在公开索引 CDN 读回一致后删除更早的已退役 `data-*` Release（每个归档文件均完整包含 `2016-01-04` 至今的全量历史）。需要长期对特定历史发布字节级复现的用户请在本地归档对应 `.fmeta.zst` 文件。
- **时间字段区分**：
  - `manifest.generated_at` / `data_version`：当前 archive 生成时间（无损纳秒）；
  - `manifest.history_end` 与 `FutureMeta::last_fee_change_date`：数据包中最后一条费率版本的起始交易日（**不是**核验截止日）；
  - [update-state.json](https://raw.githubusercontent.com/zynthium/future-meta/data/update-state.json)（`schema = 2`）中的 `checked_through` 与 `last_success_at`：六所日度参数完整核验到的交易日与最近成功检查时间。
- **Wire Schema 5 兼容性**：Wire Schema 5 需要 `future-meta` `0.10+` SDK（`0.13.0` 为承载收敛后公开 API、只读 `ContractInfo` 元数据查询与默认 `download` 的最新试运行版本；旧版 `0.10.0` 对应收敛前 API，`0.9.x` 读取时返回 `UnsupportedSchemaVersion`）。接入 Schema 5 后，日常数据更新无需升级 SDK。

---

## 文档导航

| 文档 | 内容说明 |
| --- | --- |
| [客户端查询 API 说明](https://github.com/zynthium/future-meta/blob/main/docs/client-api.md) | Rust 与 Python 完整 API（`0.11+` 契约，L1–L4）、类型矩阵、错误码与迁移指南 |
| [Archive 格式说明](https://github.com/zynthium/future-meta/blob/main/docs/archive-format.md) | Wire Schema 5 二进制帧规范、13 条不变量、共享字典与增量编码 |
| [自动更新与部署说明](https://github.com/zynthium/future-meta/blob/main/docs/deployment.md) | 定时调度与防重准入机制、`update-state.json`（`schema=2`）、跨 runner 接续与排障 |
| [版本与发布规则](https://github.com/zynthium/future-meta/blob/main/docs/releasing.md) | 提交、CI 验证、SDK 版本升级判定与 crates.io / PyPI / GitHub Release 发布流程 |
| [官方数据重建说明](https://github.com/zynthium/future-meta/blob/main/docs/official-rebuild.md) | 本地从零重建 SQLite 维护库与历史参数导入说明 |
| [官方历史证据流程](https://github.com/zynthium/future-meta/blob/main/docs/official-evidence.md) | 官方证据分级、原件保存与 SHA-256 复核原则（旧导入命令已退役） |
| [维护脚本说明](https://github.com/zynthium/future-meta/blob/main/scripts/README.md) | 采集与规则审阅脚本命令行说明 |

---

## 开发与贡献

欢迎提交 Issue 反馈数据异常或提 Pull Request 改进代码与文档。提交前请确保以下离线检查通过：

```bash
# 1. 文档与代码格式
python3 scripts/check_docs.py
cargo fmt --all -- --check

# 2. Rust 全工作区与全特性检查（download 默认启用）
cargo check --workspace --all-targets
cargo check -p future-meta --no-default-features --all-targets
cargo test -p future-meta --no-default-features
cargo test -p future-meta --no-default-features --features update-state
cargo test -p future-meta-tools
cargo test --workspace
cargo test -p future-meta-tools --features sqlite-tools
cargo clippy --workspace --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p future-meta --no-deps --no-default-features

# 3. Python 绑定与测试（如使用虚拟环境，请显式指定 PYO3_PYTHON）
PYO3_PYTHON="$(which python3)" cargo build -p future-meta-py
python3 -m unittest discover -s tests
```

性能基准 smoke test：

```bash
cargo run --release -p future-meta --example perf_smoke -- path/to/latest.fmeta.zst 1000000 100
```

---

## 常见问题

**为什么客户端只下载不可变 archive 附件，而不直接请求交易所？**

交易所官方页面存在时段限制、反爬策略及历史格式差异。维护端集中完成多源采集、完整性核验与规则对齐后生成带 SHA-256 校验的快照，客户端即可在本地获得可复现、确定性的回测与交易查询输入。

**新上市合约缺少参数或规格元数据时会怎样？**

日更会严格报错并阻断推进 `checked_through`，绝不从旧合约、邻近月份或品种默认值猜测补齐。对于真正未知的新品种，系统会按需从官方目录、合约原件及上市通知完整解析确认后再原子接入；无法解释的规则变化由人工审阅更新 `config/official-rules.json` 后恢复。

**成功下载最新 archive 是否代表数据已核验到今天？**

不一定。无费率变化时不会重新生成 archive，请通过 `Client::fetch_update_state()` 或 `ops::UpdateState` 读取 [update-state.json](https://raw.githubusercontent.com/zynthium/future-meta/data/update-state.json) 的 `checked_through`（完整核验交易日）、`last_success_at`（最近成功检查时间）以及 `exceptions`（已知例外声明）。

---

## 数据声明与许可证

- **代码许可证**：本项目的 Rust / Python SDK、工具源码与文档基于 [MIT License](https://github.com/zynthium/future-meta/blob/main/LICENSE) 授权。
- **数据声明与许可边界**：发布的 `manifest.json`、`update-state.json`、`latest.fmeta.zst`、`data-*` Release 附件及 `config/` 中的交易所参数数据**不适用 MIT 许可证**，使用与再分发边界见 [DATA_LICENSE.md](https://github.com/zynthium/future-meta/blob/main/DATA_LICENSE.md)。本项目的手续费、保证金与合约规格数据整理自中国六大期货交易所公开结算参数与规则文件，仅供研究、回测与开发参考；`*_amount` 为 IEEE 754 `f64` 估算值，不构成交易建议或清结算依据，实际结算金额请以交易所及期货公司结算单为准。
- **安全漏洞报告**：请勿通过公开 Issue 披露安全漏洞，报告渠道见 [SECURITY.md](https://github.com/zynthium/future-meta/blob/main/SECURITY.md)。
