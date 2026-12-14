# future-meta

[![Crates.io](https://img.shields.io/crates/v/future-meta.svg)](https://crates.io/crates/future-meta)
[![PyPI](https://img.shields.io/pypi/v/future-meta.svg)](https://pypi.org/project/future-meta/)
[![CI](https://github.com/zynthium/future-meta/actions/workflows/ci.yml/badge.svg)](https://github.com/zynthium/future-meta/actions/workflows/ci.yml)
[![update-fee-data](https://github.com/zynthium/future-meta/actions/workflows/update-fee-data.yml/badge.svg)](https://github.com/zynthium/future-meta/actions/workflows/update-fee-data.yml)
[![Rust 2024](https://img.shields.io/badge/Rust-2024%20(MSRV%201.89)-orange.svg)](https://www.rust-lang.org/)
[![Python 3.10+](https://img.shields.io/badge/Python-3.10%2B-3776AB.svg)](https://www.python.org/)
[![Data](https://img.shields.io/badge/GitHub-data-222222.svg)](https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

中国六大期货交易所（SHFE / INE / DCE / CZCE / CFFEX / GFEX）历史手续费、保证金与合约规格的高性能本地查询 SDK（支持 **Rust** 与 **Python**）。

`future-meta` 从六所官方结算参数与规则原件维护具体期货合约的手续费、买卖保证金率和合约规格（合约乘数、最小变动价位）变更历史。客户端通过独立 `data` 分支的固定索引拉取经过 SHA-256 校验的不可变压缩数据包（Wire Schema 5），在本地内存中完成零网络依赖、零热路径堆分配的按交易日与精确时刻查询。

> [!IMPORTANT]
> **SDK 0.10+ 与 Wire Schema 5 兼容性**：Wire Schema 5 需要 `future-meta` `0.10+` SDK（`0.10.x` 为 `1.0` 冻结前的试运行系列，`0.9.x` 读取时会返回 `UnsupportedSchemaVersion`）。一旦接入 Schema 5，每日业务数据继续作为 `data-*` Release 附件与 [manifest.json](https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json) 独立发布，无需因日常数据更新升级 SDK。六所日度参数最新尝试、成功时间与完整核验截止交易日（`checked_through`）请以 [update-state.json](https://raw.githubusercontent.com/zynthium/future-meta/data/update-state.json) 为准，不以 archive 生成时间或 `last_fee_change_date` 代替核验进度。

---

## 核心特性

- **具体合约粒度与交割身份消歧**：手续费与规格严格绑定具体交割合约（`ContractId`）与 TqSdk 风格 symbol（如 `SHFE.cu2701`、`CZCE.SR701`、`DCE.l2611F`）；主连/指数/期权/价差（`KQ.m@...`、`KQ.i@...`）直接返回 `NotConcreteContract`。针对郑商所三位年份跨十年复用的同代码合约（如 2018 与 2028 的 `CZCE.SR801`），提供 `resolve_on(symbol, date)`、`fee_on_by_symbol`、`spec_on_by_symbol` 与 `spec_at_by_symbol` 精确消歧，绝不以“最近年份”猜测。
- **支持大商所月均价合约**：完整支持 `DCE.l2611F`、`DCE.pp2611F`、`DCE.v2611F` 等月均价合约，保留大写 `F` 尾缀及独立费率、规格和生命周期；品种批量查询 `fees_on`（`DCE.l`、`DCE.pp`、`DCE.v`）同时覆盖普通与月均价合约。
- **交易日与精确切换时刻双轴查询**：
  - 手续费与保证金按**交易日**查询（`fee_on` / `fee_on_by_symbol` / `fees_on` / `prepare_fees`）；
  - 合约规格支持按**交易日**（`spec_on*`）与按**精确切换时刻**（`spec_at*`）查询；
  - 纯 Rust 暴露零第三方依赖的原语 `TradingDate` 与 `#[repr(transparent)] Timestamp`（`i64` Unix 纳秒），避免公开签名绑定任何 pre-1.0 日期库，也不提供将夜盘时刻错误映射为日历日的隐式推导。
- **高频回测跨日拥有型游标**：`FeeCursors` 内部持有 `FutureMeta` 快照、按 `[effective_from, effective_to)` 追踪费率与规格（无切换热路径仅做一次 `i64` 纳秒比较与连续槽位读取，零字符串解析、零哈希、零堆内存分配），且 Rust 与 Python 共享同一份拥有型状态机。
- **纯同步、极简依赖与安全缓存**：`future-meta` 公开 API 全同步且 `#![forbid(unsafe_code)]`，纯离线默认构建仅依赖 `bincode`、`serde`、`thiserror`、`time`（私有实现）、`zstd` 5 个直接 crate；启用 `download` feature 使用 `ureq 3`（`rustls` + `ring`，无需 `tokio`/`reqwest`/`openssl`/`aws-lc-rs`）与内容寻址多进程文件锁缓存（MSRV Rust `1.89`）。
- **Python 3.10+ 原生扩展**：`crates/future-meta-py` 基于 `PyO3 0.29 + maturin`（`abi3-py310`）构建 `future_meta` 包，阻塞下载/解码经 `py.detach` 释放 GIL，内置完整 `.pyi` 类型桩、+08:00 `datetime` 转换及结构化 `FutureMetaError.code` / `subcode` 错误载荷。

---

## 安装

### Rust（MSRV 1.89）

通过 [crates.io](https://crates.io/crates/future-meta) 安装：

```bash
cargo add future-meta --features download
```

或在 `Cargo.toml` 中添加：

```toml
[dependencies]
future-meta = { version = "0.10", features = ["download"] }
```

> 若仅需加载本地离线 `.fmeta.zst` 文件而无需在线下载，可省略 `features = ["download"]`；若要在 `tokio` 等异步运行时中调用，直接包在 `tokio::task::spawn_blocking` 内即可。

### Python

通过 [PyPI](https://pypi.org/project/future-meta/) 安装预编译 Wheel（支持 Linux `x86_64`/`aarch64`、macOS `x86_64`/`arm64`、Windows `x86_64`，Python 3.10+）：

```bash
pip install future-meta
```

如需在源码仓库本地编译安装：

```bash
maturin develop --release
```

---

## 快速开始

### Rust 示例

```rust
use future_meta::{
    Client, DownloadConfig, FutureMetaError, ProductSymbol, Timestamp, TradingDate,
};

fn main() -> Result<(), FutureMetaError> {
    // 1. 同步拉取最新 manifest 与 Wire Schema 5 数据包并缓存到本地
    let client = Client::load(DownloadConfig::default())?;
    let meta = client.snapshot();

    // 2. 按交易日解析唯一交割身份（同名跨年代合约也可精确消歧）并查合约元数据
    let day = TradingDate::parse("2026-10-30")?;
    let handle = meta.resolve_on("SHFE.cu2701", day)?;
    let contract = meta.contract(handle)?;
    println!("id={}, active_on_day={}", contract.id, contract.is_active_on(day));

    // 3. 按精确时刻查询合约规格，按交易日查询手续费与保证金率
    let spec = meta.spec_at_by_symbol(
        "DCE.p2605",
        Timestamp::parse("2026-04-09T10:00:00+08:00")?,
    )?;
    println!(
        "lot_size={}, tick_size={}, tick_value={}",
        spec.lot_size,
        spec.tick_size,
        spec.tick_value()
    );

    let fee = meta.fee_on(handle, day)?;
    println!(
        "open={:?}, close_today={:?}, intraday_open={:?}, buy_margin={:?}",
        fee.open_fee, fee.close_today_fee, fee.intraday_open_fee, fee.buy_margin_rate
    );

    // 4. 品种批量查询（按合约 ID 升序，自动包含普通与 DCE 月均价 F 合约，排除 NotTrading）
    let product = ProductSymbol::parse("DCE.l")?;
    for (c, f) in meta.fees_on(&product, day)? {
        println!("{} open={:?}", c.symbol, f.open_fee);
    }

    // 5. 长驻服务条件刷新（Client 支持 Arc<Client> 跨线程共享；仅返回 true 时重建句柄/游标）
    if client.refresh()? {
        let _updated = client.snapshot();
    }

    Ok(())
}
```

也可以直接运行内置在线示例验证（第二个参数为交易日 `YYYY-MM-DD`）：

```bash
cargo run -p future-meta --features download --example online_smoke \
  SHFE.cu2701 2026-10-30
```

### Python 示例

```python
import datetime as dt
import future_meta

# 1. 在线加载（或使用 future_meta.load() / FutureMeta.from_encoded_file(...)）
client = future_meta.Client.load()
meta = client.snapshot()

# 2. 按交易日解析句柄并查询合约、规格（支持日期或精确时刻）及手续费
day = dt.date(2026, 10, 30)
cu = meta.resolve_on("SHFE.cu2701", day)
contract = meta.contract(cu)
spec = meta.spec_at("DCE.p2605", "2026-04-09T10:00:00+08:00")
fee = meta.fee_on(cu, day)
print(contract.id, spec.lot_size, spec.tick_size, spec.tick_value, fee.open_fee.kind, fee.open_fee.value)

# 3. 高频回测跨日拥有型游标（传偏移时刻字符串、带时区 datetime 或 Unix 纳秒 int）
cursors = meta.cursors([cu], "2026-10-30T09:00:00+08:00")
prepared = cursors.advance_and_get(0, "2026-10-30T10:00:00+08:00")
print("open 2 lots @ 75000:", prepared.open_amount(75000.0, 2.0))

# 4. 结构化错误分支（ErrorCode 枚举与字符串兼容，不依赖错误消息文本）
try:
    meta.resolve("KQ.m@SHFE.cu")
except future_meta.FutureMetaError as exc:
    print(exc.code, exc.subcode, exc.non_contract_kind)

# 5. 条件刷新（HTTP 304 或 SHA 未变返回 False）
if client.refresh():
    meta = client.snapshot()
```

> Python 接口要点：规格查询拆分为 `spec_on(target, date)` 与 `spec_at(target, at)`；所有精确时刻接口均要求带时区 `datetime`（naive `datetime` 抛 `ValueError`）、带偏移 RFC 3339 字符串或 64 位 Unix 纳秒 `int`；`Contract` 可哈希并提供 `.exchange` / `.local`；游标只读状态（`position`、`handles`、`next_change`、`next_change_unix_nanos` 等）与 `Client.config` 均为 `@property`，支持 `cursors[slot]` 索引与迭代；`FutureMeta.from_encoded_bytes` 支持 `bytes`、`bytearray`、`memoryview`、`mmap` 等一维字节缓冲区；包版本见 `future_meta.__version__`。详见 [客户端查询 API 说明](docs/client-api.md)。

---

## 高频回测热路径

跨多日 Tick 回测推荐在循环外预先将目标交割身份解析为 `ContractHandle` 并映射为连续整数槽位（`slot`），通过 `meta.cursors(handles, start)` 构建拥有型 `FeeCursors` 状态机：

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

    let fee = cursors.current(tick.fee_slot)?;
    let _amount = fee.open_amount(tick.price, tick.lots);
}
```

- 也可直接调用 `cursors.advance_and_get(tick.fee_slot, Timestamp::from_unix_nanos(tick.unix_nanos))?` 合并推进与读取。
- 无切换热路径仅执行一次 `i64` 纳秒比较与一次连续切片读取，**零堆分配、零日历查找、零 `Result` 构造之外的分支**。
- 如果调用方已按交易日切分行情，可用 `meta.prepare_fees(handles, trading_date)` 一次批量编译当日全部槽位的 `PreparedFee`。

---

## 查询 API 与边界语义速查

完整数据结构、方法签名与 Python 类型分发矩阵详见 [客户端查询 API 说明](docs/client-api.md)。

| API（Rust） | 说明 |
| --- | --- |
| `resolve` / `resolve_on` | 将具体合约代码解析为当前快照句柄；同名多代时 `resolve` 报 `AmbiguousContract`，`resolve_on` 按生命周期消歧 |
| `contract` / `contracts` | 读取合约元数据（`id`、`symbol`、`listing_date`、`expiry_date`、`is_active_on(date)`） |
| `fee_on` / `fee_on_by_symbol` | 按交易日读取原始 `ContractFee`（含四腿 `FeeSpec`、双向保证金与 `TradingStatus`） |
| `spec_on` / `spec_on_by_symbol` | 按交易日读取唯一定期规格 `ContractSpec`（含 `lot_size`、`tick_size`、`tick_value()`） |
| `spec_at` / `spec_at_by_symbol` | 按精确 `Timestamp` 读取 `[effective_from, effective_to)` 有效规格；`spec_at_by_symbol` 直接在同名各代时刻区间中定位 |
| `fees_on` | 查询某 `ProductSymbol` 在指定交易日非 `NotTrading` 的全部 `(Contract, ContractFee)`（按 ID 升序） |
| `prepare_fees` | 为一批句柄编译指定交易日的 `Vec<PreparedFee>` 系数快照（自动采用当日历史乘数） |
| `cursors` | 构建跨日拥有型 `FeeCursors`（同时跟踪费率与规格边界 `effective_from/to`） |

### 切换时刻与夜盘集合竞价说明

- **纯日历切换边界**：无显式官方时刻的版本边界统一按交易日历确定：若 `T` 的下一工作日就是适用交易日 `D`，则于 `T 21:00:00+08:00` 切换（包括周五→下周一取周五 `21:00:00+08:00`）；跨多日节假日停盘（如国庆前后）于 `D 00:00:00+08:00` 切换；有官方明确时刻的规格更改（如 `2026-04-09T21:00:00+08:00`）保留官方原瞬间；已知到期日 `E` 的末版区间在 `E 21:00:00+08:00` / `E.next_day()` 同步封口。
- **夜盘集合竞价注意**：国内夜盘集合竞价时间为 `20:55–20:59`，早于连续竞价 `21:00:00+08:00` 边界 1 分钟；为严格对齐交易所官方 `21:00:00` 规格生效瞬间，`FeeCursors` 与 `spec_at` 在 `21:00:00+08:00` 切换。若回测需要按交易所归属交易日计算 `20:55–20:59` 集合竞价费率，请显式使用按交易日查询的 `fee_on` / `prepare_fees`。

### 手续费与保证金字段语义

- `open_fee` / `close_yesterday_fee` / `close_today_fee` / `intraday_open_fee`：类型为规范化的 `FeeSpec`（`CnyPerLot { amount }` 元/手、`TurnoverRatePerTenThousand { rate }` 成交额万分比、`Zero` 已知零值、`Unknown { raw_text }` 公布但不可编译）；其中 `intraday_open_fee = None` 表示来源未公布。
- `buy_margin_rate` / `sell_margin_rate`：买/卖投机保证金率（百分点，`12.0` 表示 12%）。
- `trading_date` / `trading_date_to` 与 `effective_from` / `effective_to`：分别表示半开交易日区间 `[trading_date, trading_date_to)` 与半开精确时刻区间 `[effective_from, effective_to)`；`None` 表示当前版本无已知后继上限。

---

## 架构与工作区结构

```mermaid
flowchart LR
    archive[上一版 Schema 5 archive] --> daemon[future-meta-daemon]
    exchange[六所官方缺失交易日参数] --> daemon
    rules[已审阅规则配置与准入日历] --> daemon
    state["data 分支: manifest (v5) 与 update-state (schema=2)"] --> daemon
    daemon --> releases[GitHub Release: 不可变 data-* 附件]
    daemon --> state
    state --> client["future-meta SDK (Rust / Python)"]
    releases --> client
    client --> app[量化交易 / 回测与研究系统]
```

| 路径 | 说明 |
| --- | --- |
| `crates/future-meta` | 纯安全 Rust 客户端核心库：公开模型、`TradingDate`/`Timestamp`、Wire Schema 5 编解码、多代消歧查询、拥有型 `FeeCursors` 及可选同步 `ureq` `download` 缓存 |
| `crates/future-meta-py` | 基于 `PyO3 0.29 + maturin`（`abi3-py310`）的独立 Python 扩展绑定 `future_meta`，释放 GIL 并复用核心 Rust `FeeCursors` |
| `crates/future-meta-daemon` | 默认构建为纯 archive 增量合并与校验核心（`inspect-archive` / `update-archive` / `extend-archive`），可选 `--features sqlite-tools` 提供本地离线 SQLite 重建与导出工具 |
| `config/` | 经审阅的官方轻量规则配置（`official-rules.json`）与交易日历准入配置（`update-calendar.json`） |
| `scripts/` | 生产自动更新、跨 runner 故障转移采集、新品种按需接入与独立手动规则审阅工具 |

### 自动更新与时间语义

- **默认索引地址**：`https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json`（可通过环境变量 `FUTURE_META_CACHE_DIR` 覆盖本地缓存目录）。
- **无 SQLite 在线增量**：GitHub Actions（`.github/workflows/update-fee-data.yml`）以每日 `18:30` 结算定稿为切日线，通过幂等 `checked_through` 短路与失败冷却/重试上限护栏，直接以既有 Schema 5 客户端 archive 为基线补齐缺失交易日；仅当业务字段发生变化时发布新的 `data-*` Release 附件，无业务变化时保持 archive 字节与 SHA-256 不变，仅推进状态检查点。
- **时间字段区分**：
  - `manifest.generated_at` / `data_version`：当前 archive 生成时间（无损纳秒）；
  - `manifest.history_end` 与 `FutureMeta::last_fee_change_date`：数据包中最后一条费率版本的起始交易日（**不是**核验截止日）；
  - `update-state.json`（`schema = 2`，例外使用 `symbol@listing_date` 稳定键）中的 `checked_through` 与 `last_success_at`：六所日度参数完整核验到的交易日与最近成功检查时间。

---

## 文档导航

| 文档 | 内容说明 |
| --- | --- |
| [客户端查询 API 说明](docs/client-api.md) | Rust 与 Python 0.10+（1.0 目标契约）完整 API、类型矩阵、错误码与 0.9→0.10 迁移指南 |
| [Archive 格式说明](docs/archive-format.md) | Wire Schema 5 二进制帧规范、13 条不变量、共享字典与增量编码 |
| [自动更新与部署说明](docs/deployment.md) | 定时调度与防重准入机制、`update-state.json`（`schema=2`）、跨 runner 接续与排障 |
| [版本与发布规则](docs/releasing.md) | 提交、CI 验证、SDK 版本升级判定与 crates.io / PyPI / GitHub Release 发布流程 |
| [官方数据重建说明](docs/official-rebuild.md) | 本地从零重建 SQLite 维护库与历史参数导入说明 |
| [官方历史证据流程](docs/official-evidence.md) | 本地历史公告/参数原件暂存、SHA-256 复核与证据配对规范 |
| [维护脚本说明](scripts/README.md) | 采集与规则审阅脚本命令行说明 |

---

## 开发与验证

常用本地离线检查命令：

```bash
python3 scripts/check_docs.py
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test --workspace
cargo test -p future-meta --features download
cargo test -p future-meta-daemon --features sqlite-tools
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo build -p future-meta-py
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

日更会严格报错并阻断推进 `checked_through`，绝不从旧合约、邻近月份或品种默认值猜测补齐。对于真正未知的新品种，`new_product_admission.py` 会按需从官方目录、合约原件及上市通知完整解析确认后再原子接入；无法解释的规则变化由人工审阅更新 `config/official-rules.json` 后恢复。

**成功下载最新 archive 是否代表数据已核验到今天？**

不一定。无费率变化时不会重新生成 archive，请查看 [update-state.json](https://raw.githubusercontent.com/zynthium/future-meta/data/update-state.json) 的 `checked_through`（完整核验交易日）、`last_success_at`（最近成功检查时间）以及 `exceptions`（已知例外声明）。

---

## 许可证

本开源项目基于 [MIT License](LICENSE) 授权。
