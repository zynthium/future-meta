# future-meta 1.0 公开接口设计（无向后兼容）

状态：2026-12-13 设计提案，未实现。结论已经用户确认的前提：**新版本不做任何向后兼容**（含 archive schema 旧版本）、API 继续收敛、以同步 API 为唯一形态。本设计取代 PR #8（公共接口收敛）的大部分表面变更；PR #8 中同步构造入口、非穷举枚举、文档与测试等可迁移部分在 1.0 实施时吸收，其余（`ArchivePayload` 密封 trait、async loader、`AsOfError` 别名等）由本设计直接取代，建议关闭 PR #8 而非合并后再次 breaking。

## 1. 证据与场景划分

工作区实际调用方只有四类，接口需求重叠很小：

| 场景 | 代表 | 实际需要的接口 |
| --- | --- | --- |
| A. 低频研究查询 | `online_smoke`、README 主示例 | 一次性下载/加载、按交易日查费率 |
| B. 高频 tick 回测 | `perf_smoke` 示例 | `resolve_contract`、handle 版日期查询、游标推进三件套、`PreparedFee` 金额方法 |
| C. Python SDK 用户 | `test_python_bindings.py` | 当前镜像了 Rust 全部 105 个定义，但其中 `*_at` 变体在 Python 侧出现 0 次；镜像测试不代表真实需求 |
| D. daemon（内部） | `export.rs`、`archive_update.rs`、交易所采集模块 | **不用任何查询接口**；需要模型构造、编码、symbol 解析 |

外部用户没有遥测数据；以下收敛判断基于这四类场景原型。删除项逐项给出替代路径，不存在“删掉后做不到”的能力。

## 2. 版本与 wire

- 版本直接发布 **1.0.0**，不再经 0.10 过渡。
- archive wire schema 定为 **5** 并保持单调递增（不重置回 1，避免旧客户端误走其 legacy 解码）。0.9.x 客户端读到 schema 5 时以 `UnsupportedSchemaVersion` 明确失败，升级一次 SDK 是预期行为（v0.7 的 F 合约升级已有先例）。
- **删除 schema 1–4 的公开解码路径**：wire 只剩 `pack(FeeArchive) / unpack() -> FeeArchive` 一对，legacy DTO（`FeeArchiveV1/V2/V3`、`LegacyContractFee`）与 `From` 转换链全部移除。旧 fixture 字节仅用于离线等价验证，解码能力不再公开承诺。
- compact 池化打包保留在私有 wire 层（控制发布体积），schema 常量沉入私有模块，不再是公开 API。
- `FeeArchive::validate()` 作为唯一校验收口，`encode` 与 `from_archive` 共用：lot/tick 为正且有限、区间有序、contract_id 存在、symbol 可解析。

## 3. 领域类型（强类型、私有字段、根目录平铺）

公开模块只剩 crate root（内部模块全部私有）。核心类型：

```rust
pub struct FeeArchive { /* 私有字段 + getter，经 builder 构造 */ }
impl FeeArchive {
    pub fn builder() -> FeeArchiveBuilder;
    pub fn encode(&self) -> Result<Vec<u8>, FutureMetaError>;   // 同步
    // getter: generated_at / history_start / history_end / contracts / specs / fees
}

pub struct Contract {          // 注意：不再有 lot_size/tick_size 冗余副本（见 §7）
    id: ContractId, symbol: ContractSymbol,
    listing_date: Option<TradingDate>, expiry_date: Option<TradingDate>, active: bool,
}
pub struct ContractSpec {      // 取代 ContractSpecVersion：区间本身即版本语义
    contract_id: ContractId, lot_size: f64, tick_size: f64,
    trading_date: TradingDate,              // 官方生效交易日，spec_on 的键
    effective_from: OffsetDateTime,         // 官方生效时刻，spec_at 的键
    effective_to: Option<OffsetDateTime>,
}
impl ContractSpec { pub fn tick_value(&self) -> f64; }
pub struct ContractFee {
    contract_id: ContractId, rule_hash: String,
    buy_margin_rate: Option<f64>, sell_margin_rate: Option<f64>,
    open_fee: FeeSpec, close_yesterday_fee: FeeSpec, close_today_fee: FeeSpec,
    intraday_open_fee: Option<FeeSpec>,           // None = 未知，不是零
    trading_status: TradingStatus, is_main_contract: bool,
    source_updated_at: Option<OffsetDateTime>,
    trading_date: TradingDate,              // 本版本所属交易日，fee_on 的键
    effective_from: OffsetDateTime,         // 上一交易日 21:00（生产端写入），瞬时查询/游标的键
    effective_to: Option<OffsetDateTime>,
}
pub enum FeeSpec {             // 非法 kind/value 组合不可表示
    CnyPerLot { amount: f64 },
    TurnoverRatePerTenThousand { rate: f64 },
    Zero,
    Unknown { raw_text: Option<String> },
}
```

构造收敛为一个公开路径：`FeeArchive::builder()`。daemon 是真实构造方（从 SQLite 本地证据组装 archive），保留 builder 作为内部向公开表面，其余外部用户不关心构造。`encode_archive_bytes`、`sha256_hex`、`archive` 模块整体删除；sha256 由 daemon 侧自备。

`Manifest` 是唯一例外，仍公开：它是 daemon 写入、客户端下载读取的共享 JSON 契约，改名并注明其 wire DTO 身份，字段保持字符串（格式由发布脚本共同遵守）。

### 日期与时刻类型

经过 `time` / `chrono` / `jiff` 对比后定为：

- 继续使用 **`time` crate**：已是依赖（workspace 开启 formatting/parsing/serde），py crate 也直接使用；`OffsetDateTime` 正合固定 +08:00 偏移的领域（无夏令时、无多时区），jiff 的 IANA 时区数据库优势用不上，且其 `Zoned` 序列化（`…+08:00[Asia/Shanghai]`）与现有 wire/Python 字符串格式冲突。chrono 的生态优势不足以抵消给全员用户新增依赖与绑定层 churn。
- **Instant 直接用库类型** `OffsetDateTime`，从 crate root re-export（连同 `Date` 作为日历算术的逃生口），不造 wrapper。
- **TradingDate 做薄 wrapper**（`time::Date` 之上）：它是领域概念而非库概念。提供 `parse`（ISO）、`midnight_instant`、`to_date`、`From<Date>`、`Display`。**不提供 instant→TradingDate 的自动推导**：+08 日历日期 ≠ 交易日期（夜盘归属次一交易日，见 §4 夜盘一节），此类推导需要交易日历与品种时段表，由调用方行情源给出交易日。将来若换库，只换内部一行，`*_on(TradingDate)` 签名不变。
- `parse_instant(&str) -> Result<OffsetDateTime>` 是唯一公开的字符串→时刻转换函数。

### Symbol 类型

```rust
pub enum Symbol {
    Contract(ContractSymbol), MainContinuous(MainContinuousSymbol),
    Index(IndexSymbol), Option(OptionSymbol), Spread(SpreadSymbol), Unsupported(String),
}
pub struct ContractSymbol(String);                       // 已校验具体合约，Deref<str>
pub struct ProductSymbol { exchange: Exchange, code: String }  // 如 SHFE.cu
pub enum Exchange { SHFE, INE, DCE, CZCE, GFEX, CFFEX }
pub struct ContractId(u32);
```

`resolve` 只接受具体合约，`KQ.m@…`/`KQ.i@…` 在编译期传不进来，不再靠运行时报错。删除自由函数 `normalize_futures_symbol` 与 `derive_underlying_symbol`：统一为 `Symbol::parse` 与 `symbol.product()`。daemon 约 17 处 `derive_underlying_symbol` 调用点机械迁移。

## 4. 查询 API（扁平化，删除投影重复）

```rust
impl FutureMeta {
    pub fn resolve(&self, symbol: impl AsRef<str>) -> Result<ContractHandle, FutureMetaError>;
    pub fn contract(&self, handle: ContractHandle) -> Result<&Contract, FutureMetaError>;
    pub fn contracts(&self) -> &[Contract];
    pub fn history_start(&self) -> TradingDate;

    pub fn fee_on(&self, handle: ContractHandle, date: TradingDate) -> Result<&ContractFee, FutureMetaError>;
    pub fn fee_on_by_symbol(&self, symbol: impl AsRef<str>, date: TradingDate) -> Result<&ContractFee, FutureMetaError>;
    pub fn spec_at(&self, handle: ContractHandle, at: OffsetDateTime) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_on(&self, handle: ContractHandle, date: TradingDate) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_on_by_symbol(&self, symbol: impl AsRef<str>, date: TradingDate) -> Result<&ContractSpec, FutureMetaError>;

    pub fn fees_on(&self, product: &ProductSymbol, date: TradingDate)
        -> Result<impl Iterator<Item = &ContractFee>, FutureMetaError>;

    pub fn prepare_fees(&self, handles: impl IntoIterator<Item = ContractHandle>, date: TradingDate)
        -> Result<Vec<PreparedFee>, FutureMetaError>;
    pub fn cursors(&self, handles: impl IntoIterator<Item = ContractHandle>, start: OffsetDateTime)
        -> Result<FeeCursors<'_>, FutureMetaError>;
}
```

删除依据：

- **`fee_at` 全家桶删除**：手续费本质按交易日生效，公开面只保留 `fee_on`（见下方夜盘一节对时刻查询的取舍）；时刻维度的费率选择仅存在于游标内部。`underlying_fees_at`、`contract_spec_at`（symbol+instant 版，工作区调用为 0）同理删除。
- **`*_asof(&str)` 全家桶删除**：字符串时间只保留 `parse_instant` 一个边界；Python 层在绑定内解析字符串，对外保持便利入口。
- **`TradingDayMeta` 与 `PreparedFeeBook` 整体删除**：真实调用仅 Python 镜像测试与一处基准对比；单日批量由 `prepare_fees -> Vec<PreparedFee>` 覆盖，tick 循环由游标覆盖。连带删除其 12 个短名重复方法。
- **`contract(symbol)` 删除**：由 `resolve` + `contract(handle)` 替代。

### 语义表（写进 crate 文档，消除 `_at/_on` 猜测）

| 方法 | 粒度 | 语义 |
| --- | --- | --- |
| `fee_on` | 交易日（本质） | 按版本 `trading_date` 区间查找（区间由相邻版本的 `trading_date` 界定） |
| `spec_at` | 瞬时（本质） | `effective_from ≤ instant < effective_to`（OffsetDateTime 比较） |
| `spec_on` | 交易日 | 按版本 `trading_date` 区间查找；与 `spec_at` 的差别仅在变更当日的盘中时段 |

查询参数粒度与数据粒度对齐，不强行统一：fee 是按日发布的结算参数，公开面只有日期入口；spec 官方生效带时刻，保留日期与时刻两个入口；游标是 tick 流，用时刻/nanos。把所有查询都改成时刻会给日频用户引入“选哪个时刻”的新错误空间（午夜、21:00、正午语义各不相同），存储层统一为时刻不等于查询层也要统一。

### 夜盘与变更点

夜盘归属**下一个交易日**：交易日 D 的完整时段为 D−1 日历日晚间夜盘、D 日历日凌晨至 15:00 的日盘；周五夜盘归属周一，长假前夜盘归属节后首个交易日。现行代码按 +08 日历日期推导（`exchange_date`）会在 21:00–23:59 段错位一天，游标的午夜边界校验会直接拒绝合法的夜盘 tick。处理规则：

- **变更点双存，生产端定时刻**：fee/spec 版本同时保存 `trading_date` 与 `effective_from`。fee 的 `effective_from` 由 daemon 在生产时按**上一交易日 21:00**写入（daemon 在采集时持有完整交易日列表，知道“上一交易日”是哪天；合约首个版本无前序交易日时该边界只早于全部可查时点，前一自然日 21:00 等同可用）；spec 的 `effective_from` 用官方生效时刻。无夜盘品种该边界落在无交易间隙内，同样成立。SDK 内不做 instant→交易日推导，不硬编码夜盘时段表（存在性、收盘时刻、历史变更都不可靠）。
- **查询各用其键**：`fee_on`/`spec_on` 按 `trading_date`；`spec_at` 按 `effective_from`；游标以 `effective_from` 为切换边界、仅以单调性与交易日变化（调用方传入）触发重建，不再用午夜边界校验。tick 的交易日以行情源给出的 `trading_day` 为准。
- daemon 现有两处合成午夜边界（`archive_update.rs` 的 fee/spec `valid_from` 生成）改为上述规则；SDK 侧删除 `exchange_date` 的一切索引期推导，`valid_from_date` 一律改由存储字段直接提供。

验收场景：周五 21:30、周六 01:00 命中周一版本；周二 01:00 命中周二版本、21:30 命中周三版本；长假前夜盘命中节后首个交易日版本；无夜盘品种次日 09:00 命中当日版本；游标在 21:00 而非午夜切换且不拒绝跨午夜 tick。

### 游标

只保留两个推进入口加一个热路径逃生口：

```rust
impl FeeCursors<'_> {
    pub fn advance_to_instant(&mut self, at: OffsetDateTime) -> Result<(), FutureMetaError>;
    pub fn advance_and_get_instant(&mut self, slot: usize, at: OffsetDateTime) -> Result<&PreparedFee, FutureMetaError>;
    pub fn advance_and_get_unix_nanos(&mut self, slot: usize, unix_nanos: i64) -> Result<&PreparedFee, FutureMetaError>; // 同日热循环
    pub fn current(&self, slot: usize) -> Result<&PreparedFee, FutureMetaError>;
    pub fn next_change_instant(&self) -> OffsetDateTime;
    pub fn next_change_unix_nanos(&self) -> i64;
}
```

删除 `(Date, i64)` 双参的 `advance_to` / `advance_and_get`（双参数必须自洽是冗余状态）。`PreparedFee` 保持私有字段 + 四个 amount 方法（场景 B 的真实热路径）。

## 5. 同步 API 与下载

- crate **不再有任何 `async fn`，不依赖 tokio**。`from_archive` / `from_encoded_bytes` / `from_encoded_file` 全部同步且无条件可用（std::fs）。
- download 改用 **`ureq` 同步 blocking** 客户端（ETag 条件请求足够），删掉 reqwest/tokio。保留唯一 feature `download`（TLS 依赖栈对纯离线用户是负担），开启后接口仍全同步。async 用户用 `tokio::task::spawn_blocking` 包一层，文档给出示例。
- 入口只剩两个：自由函数 `load(config) -> Result<FutureMeta>`（一次性）与长驻 `Client`（`load` / `snapshot() -> FutureMeta` / `refresh(&self) -> bool`，内部 `RwLock` 快照，`Arc<Client>` 可共享）。删除 `load_or_fetch`、`load_file`（async）、`DownloadClient::meta()`（被 `snapshot()` 取代）。
- `DownloadConfig`：`#[non_exhaustive]` + builder 方法（`manifest_url()` / `cache_dir()` / `timeout()`）；`Default` 读 `FUTURE_META_CACHE_DIR` 的行为写入文档。

## 6. 错误类型

单一 `FutureMetaError`（`#[non_exhaustive]` + thiserror），载荷类型化，不以字符串传递结构化信息：

```rust
#[non_exhaustive]
pub enum FutureMetaError {
    ParseSymbol(ParseSymbolError),                    // Empty / UnknownExchange / Malformed
    UnknownContract(ContractSymbol),
    InvalidHandle,
    InvalidFeeSlot(usize),
    UnknownProduct(ProductSymbol),
    NoVersionAt { symbol: ContractSymbol, when: TemporalQuery },   // Instant(OffsetDateTime) | Date(TradingDate)
    BeforeHistory { requested: TradingDate, history_start: TradingDate },
    UnsupportedFeeRule { contract: ContractId, reason: String },
    InvalidArchive(String),                           // 领域校验（encode/from_archive 边界）
    CorruptArchive(#[source] Box<dyn Error + Send + Sync>),
    #[cfg(feature = "download")] Download(#[source] ureq::Error),
    Io(#[from] std::io::Error),
    Json(#[from] serde_json::Error),
}
```

删除 `AsOfError` 别名，错误只有一个名字。

## 7. `Contract.lot_size/tick_size` 删除（采纳激进项）

该冗余副本容易被误用为“当前规格”，与 `spec_on(今天)` 重复。领域 `Contract` 只剩生命周期字段；wire 的 contracts 表如需保留该列仅作内部打包优化。`tick_value()` 归位到 `ContractSpec`。Python `Contract.lot_size/tick_size` 属性同步删除（迁移到 spec 查询）。

## 8. Python 绑定

- 删除全局 tokio runtime（同步化后不再需要）；
- 日期返回真正的 `datetime.date` 对象（`listing_date` 等），保留字符串入口参数在绑定内解析；查询参数同时接受 `date` 与 `datetime`，绑定内按类型分发到日期/时刻查询（Python 两种类型都原生，无构造负担；传 `datetime` 查询交易日时同样按夜盘规则由 `effective_from` 命中，不做日历推导）；
- `FeeKind`/`TradingStatus` 改为 Python enum；
- 删除 `TradingDayMeta`/`PreparedFeeBook` 镜像，pyi 目标从约 105 个定义缩减到实际场景集（一次性查询、游标、Client refresh、symbol 解析）；
- `test_python_bindings.py` 按场景重写，不再逐方法镜像。

## 9. 不变的部分

`Arc` 快照 + token 句柄、PreparedFee/Cursors 热路径设计、compact wire 内部打包、固定 +08:00、`time` 库选型、ETag 下载缓存与校验和语义、daemon 的 archive 合并与发布链路（仅适配新 encode 入口）。

## 10. 迁移与验收

1. crate：领域类型 → wire v5 单路径 → 查询扁平化 → 同步下载（ureq）；
2. daemon：`load_archive` 边界解析文本日期/JSON（`FeeSpec` 新枚举形状，存量 SQLite JSON 需一次性迁移或重建）、导出改用 `FeeArchive::encode()`、约 17 处 `derive_underlying_symbol` 迁移、两处合成午夜边界改为上一交易日 21:00 的 `effective_from`（依据采集交易日列表定上一交易日）；
3. py 绑定按 §8 适配；
4. 测试：旧 fixture 字节解码等价性（离线验证后删除 fixture)、新编码 roundtrip、fee/spec 语义表逐行用例、游标跨日与单调性、Client refresh 句柄语义、Python 场景测试，以及夜盘验收场景（周五 21:30/周六 01:00 归周一版本、长假前夜盘归节后首个交易日、无夜盘品种次日 09:00 归当日、游标在 21:00 切换且不拒绝跨午夜 tick）；
5. README 与 `docs/client-api.md` 按新 API 重写，发版说明点名“须升级 SDK 一次读 schema 5”。

## 11. 风险

- ureq 是新依赖（换来删除 tokio+reqwest，依赖树净变小）；同步调用在 async 上下文必须 `spawn_blocking`，属文档责任；
- 无外部用户遥测：删除项依据仓库内四类场景原型，crates.io 下游用户若存在需在 1.0 发布说明中逐项给出迁移写法（§4 每项均有等价替代）；
- daemon 存量 SQLite 中 `FeeSpec` JSON 是唯一的落盘格式迁移点，旧库不可直接读。
