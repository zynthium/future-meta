# future-meta 1.0 公开接口设计（无向后兼容）

状态：2026-12-13 定稿设计，待实施。核心前提：**1.0 不做任何向后兼容**（含 archive schema 1–4 与 0.x API）、公开面最小化、同步 API 为唯一形态、不暴露第三方 pre-1.0 依赖。本设计取代 PR #8（其中同步入口、非穷举枚举、文档与测试思路已吸收，其余表面直接废弃，建议关闭 PR #8）。

## 1. 场景划分与设计原则

工作区实际调用方分为四类，接口需求边界清晰：

| 场景 | 代表 | 实际需要的接口 |
| --- | --- | --- |
| A. 低频研究查询 | `online_smoke`、README 主示例 | 一次性 `load` / 离线加载、按交易日查费率与规格 |
| B. 高频 tick 回测 | `perf_smoke` | `resolve`、handle 版查询、拥有型 `FeeCursors`、`PreparedFee` 金额方法 |
| C. Python SDK 用户 | `future_meta` Python 包 | 一次性加载、长驻 `Client.refresh`、按日期/时刻查询、游标、symbol 校验（0.9 `.pyi` 镜像了 104 个 `def` + 14 个类，公开面无 `*_at`） |
| D. daemon（内部，不发布） | `archive_update.rs`、`export.rs`、采集模块 | **不使用查询热路径**；需要解码基线、原地修订、校验并编码 `FeeArchive` |

设计原则：

1. **1.0 SemVer 护城河**：所有公开枚举与领域记录结构体均为 `#[non_exhaustive]`，1.x 新增字段或变体不破坏下游；`time 0.3` 保持私有，不进入公开类型签名。
2. **数据与查询粒度对齐**：手续费本质按交易日生效，规格官方生效带时刻，游标面向单调 tick 流；存储层显式双存交易日区间与时刻区间，客户端不做夜盘或交易日历推导。
3. **无静默截断与隐式回退**：日期、时刻、未知费率与零值在类型层面严格区分；非法状态在 `FeeArchive::validate()` 或解析边界立即失败。

## 2. 版本、Wire v5 与兼容性策略

- **版本号**：直接发布 **1.0.0**（同步更新 `crates/future-meta/Cargo.toml`、`crates/future-meta-py/Cargo.toml`、`Cargo.lock` 与 `pyproject.toml`）。
- **Schema 版本**：archive wire schema 升为 **5**（单调递增，不重置）。crate root 保留 `pub const SCHEMA_VERSION: u32 = 5;` 与 `pub const VERSION: &str = env!("CARGO_PKG_VERSION");`。0.9.x 客户端读到 schema 5 时在 manifest 校验与原始文件解码两处均返回 `UnsupportedSchemaVersion { found: 5, supported: 4 }`。
- **删除 schema 1–4 公开路径**：移除 `FeeArchiveV1/V2/V3`、`LegacyContractFee`、`archive` 公开模块、`encode_archive_bytes`、`decode_archive_bytes` 与 `sha256_hex`；公开编解码统一收口为 `FeeArchive::encode(&self)` 与 `FeeArchive::decode(&[u8])`。一次性迁移所需的 v4 只读解码器独立放在临时 `migrate_schema5` 模块中，切流读回验收后在下一提交整体删除。
- **Wire v5 二进制规范（私有 `wire.rs`，合并原 `archive.rs` + `compact_archive.rs`）**：
  - **帧头顺序**：首个 bincode 字段固定为 `schema_version: u32 = 5`（确保 0.9.x 解码原始 `.fmeta.zst` 时可靠触发 `UnsupportedSchemaVersion`），紧接 `magic: [u8; 4] = *b"FMET"` 与 `flags: u32 = 0`（非零未知位报 `CorruptArchive`）。
  - **解压与反序列化上限**：`zstd` 解压使用有界读取（默认上限 `64 MiB`），`bincode` 使用 `bincode::config::standard().with_limit::<MAX_DECOMPRESSED_BYTES>()`，防止恶意/损坏字节触发解压炸弹或长度前缀 OOM。
  - **私有 wire 枚举**：`wire.rs` 定义独立的 `WireFeeSpec` 与 `WireTradingStatus`，与公开枚举解耦，确保 1.x 公开枚举扩展不影响 wire v5 二进制兼容性。
  - **原生时间编码**：日期存 `i32`（Unix epoch days，自 `1970-01-01` 起的日数），时刻存 `i64`（Unix 整秒），删除 `date_pool` 字符串池与加载期 RFC 3339 解析。`validate()` 强制归档内所有 `Timestamp` 为整秒，保证 `FeeArchive::decode(&a.encode()?)? == a` 精确往返。
  - **规范排序与双维差分**：`encode` 强制规范排序——`contracts` 按 `id` 升序，`specs` 与 `fees` 按 `(contract_id, effective_from)` 升序，删除 `original_order` 置换数组。保留规格/费率/保证金字典；`fees` 按合约分组并对 `trading_date` 轴与 `effective_from` 轴分别差分编码，两维度各自的 `end_overrides` 独立记录。
- **`Manifest` 移出公开 API**：无任何 `future-meta` 公开查询方法接收或返回 `Manifest`。`Manifest` 改为 `download.rs` 私有（`#[cfg(feature = "download")]`）与 `future-meta-daemon` 内部 DTO 各自持有。JSON 契约变化：`schema_version` 升为 `5`，**删除冗余字段 `fee_effective_from`**（原为 `history_end` 副本且与新的 `effective_from` 时刻语义冲突），保留 `mirrors`；时间戳字段维持整秒 RFC 3339 字符串（`history_start`/`history_end` 维持 `YYYY-MM-DDT00:00:00+08:00` 格式以兼容脚本字典序比较）。

## 3. 领域类型、时间与 Symbol 体系

公开模块全部平铺在 crate root，内部模块全部私有。

### 3.1 时间类型（零第三方公开依赖）

为遵循 Rust 1.0 稳定性准则（不把 pre-1.0 的 `time 0.3` 暴露到公开签名），`time` 降为私有实现细节，crate root 暴露两个 8/4 字节 `Copy` 领域原语：

```rust
/// 交易所交易日（公历日期，与日历日类型隔离）。
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct TradingDate(i32); // Unix epoch days (1970-01-01 = 0)

impl TradingDate {
    pub fn from_ymd(year: i32, month: u8, day: u8) -> Result<Self, FutureMetaError>;
    pub fn parse(raw: &str) -> Result<Self, FutureMetaError>; // 严格 YYYY-MM-DD
    pub const fn year(self) -> i32;
    pub const fn month(self) -> u8;
    pub const fn day(self) -> u8;
    pub fn next_day(self) -> Result<Self, FutureMetaError>;
    pub fn prev_day(self) -> Result<Self, FutureMetaError>;
}
// 同时实现 Display (YYYY-MM-DD), FromStr<Err = FutureMetaError>, Serialize/Deserialize (ISO 字符串)

/// 精确时刻（Unix 纳秒，覆盖 1677-09-22..=2262-04-11；展示与解析统一按固定 +08:00）。
#[repr(transparent)]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_unix_nanos(nanos: i64) -> Self;
    pub fn from_unix_secs(secs: i64) -> Result<Self, FutureMetaError>;
    pub fn parse(raw: &str) -> Result<Self, FutureMetaError>; // RFC 3339（须带时区偏移）
    pub const fn unix_nanos(self) -> i64;
    pub const fn unix_secs(self) -> i64;
    pub const fn subsec_nanos(self) -> u32;
}
// 同时实现 Display (RFC 3339 +08:00), FromStr<Err = FutureMetaError>, Serialize/Deserialize (RFC 3339 字符串)
```

- **不提供 `Timestamp -> TradingDate` 推导**，也**不公开 `TradingDate::midnight_instant()`**：+08 日历日 ≠ 交易日（夜盘归属次一交易日），公开午夜转换只会诱导调用方将午夜传入 `spec_at`/`cursors`。
- **`Timestamp` 统一热路径与冷路径**：`#[repr(transparent)]` 包装 `i64` 纳秒，使 tick 级回测可直接传 `Timestamp::from_unix_nanos(ns)`，零额外开销，消除 `i128 -> i64` 溢出与 `_instant`/`_unix_nanos` 重复方法。

### 3.2 Symbol 体系

放弃泛化的 TqSdk 符号库抽象（移除未使用的 `SymbolKind::Unsupported` 与 4 个冗余包装结构体），只保留期货费率领域所需的精确类型：

```rust
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum Exchange { SHFE, INE, DCE, CZCE, GFEX, CFFEX }
impl Exchange { pub const fn as_str(self) -> &'static str; } // + Display, FromStr, Serialize, Deserialize

#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct ContractId(u32);
impl ContractId {
    pub const fn new(id: u32) -> Self;
    pub const fn get(self) -> u32;
} // + Display, Serialize, Deserialize

/// 已校验的具体期货合约（如 SHFE.cu2701、CZCE.SR701、DCE.l2611F）。
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct ContractSymbol(String);
impl ContractSymbol {
    pub fn parse(raw: &str) -> Result<Self, ParseSymbolError>;
    pub fn exchange(&self) -> Exchange;
    pub fn local(&self) -> &str;
    pub fn as_str(&self) -> &str;
    pub fn product(&self) -> ProductSymbol;
    pub fn is_monthly_average(&self) -> bool; // DCE l/pp/v 大写 F 尾缀
} // + Deref<Target = str>, AsRef<str>, Display, FromStr, Serialize, 自定义 Deserialize(经 parse 校验)

/// 已校验的品种标识（如 SHFE.cu、DCE.l）。字段私有，不可绕过校验构造。
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct ProductSymbol { exchange: Exchange, code: String }
impl ProductSymbol {
    pub fn parse(raw: &str) -> Result<Self, ParseSymbolError>;
    pub fn new(exchange: Exchange, code: &str) -> Result<Self, ParseSymbolError>;
    pub const fn exchange(&self) -> Exchange;
    pub fn code(&self) -> &str;
} // + Display, FromStr, Serialize, 自定义 Deserialize(经 parse 校验)

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum NonContractKind { MainContinuous, Index, Option, Spread }
```

- 合约合法性校验规则与测试矩阵完整继承现行 `symbol.rs`（含 CZCE 三位月份与 DCE `l/pp/v` 月均价 `F` 后缀）。
- 非具体合约（`KQ.m@...`、`KQ.i@...`、期权、价差）在 `ContractSymbol::parse` 与 `FutureMeta::resolve` 中均返回 `ParseSymbolError::NotConcreteContract { raw, kind }`（经 `FutureMetaError::ParseSymbol` 透出）。
- 删除自由函数 `normalize_futures_symbol`（工作区 daemon 0 调用；CZCE 4 位→3 位归一化从公开 SDK 移除，调用方传入规范 TqSdk 3 位代码如 `CZCE.SR609`）与 `derive_underlying_symbol`（daemon 约 10 处调用迁移至 `ContractSymbol::parse(s)?.product()`）。

### 3.3 核心领域模型

所有领域结构体均标 `#[non_exhaustive]`，字段保持 `pub` 以便读取和 daemon 原地更新，新建记录通过 `new(...)` 构造（保护 1.x 加字段不构成破坏性变更，同时不引入 Builder 样板）：

```rust
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug)]
pub struct FeeArchive {
    pub generated_at: Timestamp,
    pub history_start: TradingDate,
    pub history_end: TradingDate,
    pub history_start_instant: Timestamp, // history_start 的上一交易日 21:00+08:00
    pub contracts: Vec<Contract>,
    pub specs: Vec<ContractSpec>,
    pub fees: Vec<ContractFee>,
}
impl FeeArchive {
    pub fn new(
        generated_at: Timestamp,
        history_start: TradingDate,
        history_end: TradingDate,
        history_start_instant: Timestamp,
        contracts: Vec<Contract>,
        specs: Vec<ContractSpec>,
        fees: Vec<ContractFee>,
    ) -> Self;
    pub fn validate(&self) -> Result<(), FutureMetaError>;
    pub fn encode(&self) -> Result<Vec<u8>, FutureMetaError>; // 内部先 validate()
    pub fn decode(bytes: &[u8]) -> Result<Self, FutureMetaError>; // 解码后执行 validate()
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Contract {
    pub id: ContractId,
    pub symbol: ContractSymbol,
    pub listing_date: Option<TradingDate>,
    pub expiry_date: Option<TradingDate>,
}
impl Contract {
    pub fn new(
        id: ContractId,
        symbol: ContractSymbol,
        listing_date: Option<TradingDate>,
        expiry_date: Option<TradingDate>,
    ) -> Self;
    /// 纯日期边界判断：None 视为该端无限制（行为变更见下方说明）。
    pub fn is_active_on(&self, date: TradingDate) -> bool;
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug)]
pub struct ContractSpec {
    pub contract_id: ContractId,
    pub lot_size: f64,
    pub tick_size: f64,
    pub trading_date: TradingDate,            // 生效交易日（含）
    pub trading_date_to: Option<TradingDate>, // 结束交易日（不含）；None = 开放
    pub effective_from: Timestamp,            // 生效时刻（含）
    pub effective_to: Option<Timestamp>,      // 结束时刻（不含）；与 trading_date_to 同步开闭
}
impl ContractSpec {
    pub fn new(/* 全部字段 */) -> Self;
    pub const fn tick_value(&self) -> f64;
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug)]
pub struct ContractFee {
    pub contract_id: ContractId,
    pub buy_margin_rate: Option<f64>,
    pub sell_margin_rate: Option<f64>,
    pub open_fee: FeeSpec,
    pub close_yesterday_fee: FeeSpec,
    pub close_today_fee: FeeSpec,
    pub intraday_open_fee: Option<FeeSpec>,   // None = 来源未公布；公布但不可解析 = Some(FeeSpec::Unknown { .. })
    pub trading_status: TradingStatus,
    pub trading_date: TradingDate,            // 生效交易日（含）
    pub trading_date_to: Option<TradingDate>, // 结束交易日（不含）
    pub effective_from: Timestamp,            // 生效时刻（含，通常为上一交易日 21:00+08:00）
    pub effective_to: Option<Timestamp>,      // 结束时刻（不含）；与 trading_date_to 同步开闭
}
impl ContractFee { pub fn new(/* 全部字段 */) -> Self; }

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug)]
pub enum FeeSpec {
    CnyPerLot { amount: f64 },
    TurnoverRatePerTenThousand { rate: f64 },
    Zero,
    Unknown { raw_text: Option<String> },
}
impl FeeSpec {
    /// 0.0 / -0.0 规范化为 Some(Zero)；有限正数返回对应变体；负数/NaN/Inf 返回 None。
    pub fn cny_per_lot(amount: f64) -> Option<Self>;
    pub fn turnover_rate_per_ten_thousand(rate: f64) -> Option<Self>;
    pub const fn zero() -> Self;
    pub fn unknown(raw_text: Option<String>) -> Self;
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum FeeLeg { Open, CloseYesterday, CloseToday, IntradayOpen }

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum TradingStatus { Trading, NotTrading, Unknown }
```

- **`Contract::is_active_on` 语义变更（明确声明）**：现行 `export.rs` 生成 `Contract.active` 时要求存在 `contract_lifecycle_evidence` 且 `listing_date`/`expiry_date` 均非 `None`（否则为 `false`）；1.0 改为纯日期边界判断，`listing_date = None` 表示不限开始、`expiry_date = None` 表示不限结束，仅已知且越界时返回 `false`。
- **`FeeSpec` 规范形与 `raw_text`**：已知单位不再保存 `raw_text`，且零值唯一表示为 `FeeSpec::Zero`（与 daemon 等值合并和本地 SQLite `rule_hash` 语义一致）。

### 3.4 `FeeArchive::validate()` 不变量表

`encode`、`decode` 与 `FutureMeta::from_archive` 共用同一校验入口，所有不变量一一映射到 `InvalidArchiveError`：

| # | 不变量 | 错误变体 |
| --- | --- | --- |
| 1 | `contracts` 内 `id` 唯一、`symbol` 唯一 | `DuplicateContractId` / `DuplicateSymbol` |
| 2 | 存在 `listing_date` 与 `expiry_date` 时满足 `listing_date <= expiry_date` | `InvalidLifecycle { contract }` |
| 3 | `specs`/`fees` 的 `contract_id` 均存在于 `contracts` | `UnknownContractId` |
| 4 | `lot_size`/`tick_size` 有限且 `> 0.0`；`buy/sell_margin_rate` 为 `Some(v)` 时有限、非负零（`!v.is_sign_negative()`）且 `<= 100.0` | `InvalidNumber { contract, field }` |
| 5 | 所有 `FeeSpec` 为规范形（无 `amount/rate == 0.0`、`NaN`、`Inf` 或负数） | `NonCanonicalFeeSpec { contract, leg }` |
| 6 | 归档内全部 `Timestamp` 均为整秒（`subsec_nanos() == 0`） | `SubsecondTimestamp { field }` |
| 7 | `history_start <= history_end`；当 `fees` 非空时 `min(fees.effective_from) <= history_start_instant <= history_start 当日 00:00+08:00` | `InvalidHistoryRange` / `InvalidHistoryStartInstant` |
| 8 | 每条 `spec`/`fee` 满足 `trading_date_to.is_some() == effective_to.is_some()`，且闭合时 `trading_date < trading_date_to`、`effective_from < effective_to`（同合约同交易日最多一条起始版本） | `InvalidVersionRange { contract, kind }` |
| 9 | 同一合约的版本按 `effective_from` 排序后，两维度均严格递增且不重叠（`prev.to <= next.from`，允许停牌空档，不允许跨维度倒序） | `OverlappingVersions { contract, kind }` |
| 10 | 每条 `ContractFee` 的完整区间 `[trading_date, trading_date_to)` 与 `[effective_from, effective_to)` 均被同合约 `ContractSpec` 集合**完整覆盖**（无中段缺口） | `MissingSpecCoverage { contract }` |

> 注：`Contract.symbol` 已在类型层面由 `ContractSymbol` 保证合法，wire 解码非法符号直接归入 `CorruptArchive`。

## 4. 查询 API、夜盘与游标状态机

### 4.1 `FutureMeta` 完整签名

`FutureMeta` 内部基于 `Arc`，实现 `Clone + Send + Sync`；构造与查询全部同步：

```rust
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ContractHandle { /* private token + index + contract_id */ }
impl ContractHandle { pub const fn contract_id(self) -> ContractId; }

impl FutureMeta {
    // 构造（全部同步）
    pub fn from_archive(archive: FeeArchive) -> Result<Self, FutureMetaError>;
    pub fn from_encoded_bytes(bytes: &[u8]) -> Result<Self, FutureMetaError>;
    pub fn from_encoded_file(path: impl AsRef<Path>) -> Result<Self, FutureMetaError>;

    // 元数据与解析
    pub fn resolve(&self, symbol: impl AsRef<str>) -> Result<ContractHandle, FutureMetaError>;
    pub fn resolve_symbol(&self, symbol: &ContractSymbol) -> Option<ContractHandle>; // 编译期已校验合法合约
    pub fn contract(&self, handle: ContractHandle) -> Result<&Contract, FutureMetaError>;
    pub fn contracts(&self) -> &[Contract];
    pub fn history_start(&self) -> TradingDate;
    pub fn history_end(&self) -> TradingDate;
    pub fn history_start_instant(&self) -> Timestamp;
    pub fn generated_at(&self) -> Timestamp;

    // 日频 / 瞬时查询
    pub fn fee_on(&self, handle: ContractHandle, date: TradingDate) -> Result<&ContractFee, FutureMetaError>;
    pub fn fee_on_by_symbol(&self, symbol: impl AsRef<str>, date: TradingDate) -> Result<&ContractFee, FutureMetaError>;
    pub fn spec_at(&self, handle: ContractHandle, at: Timestamp) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_at_by_symbol(&self, symbol: impl AsRef<str>, at: Timestamp) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_on(&self, handle: ContractHandle, date: TradingDate) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_on_by_symbol(&self, symbol: impl AsRef<str>, date: TradingDate) -> Result<&ContractSpec, FutureMetaError>;

    // 品种批量查询（Rust 2024 显式 + use<'_>，避免捕获 product 借用生命周期）
    pub fn fees_on(&self, product: &ProductSymbol, date: TradingDate)
        -> Result<impl Iterator<Item = &ContractFee> + use<'_>, FutureMetaError>;

    // 高频回测热路径
    pub fn prepare_fees(&self, handles: impl IntoIterator<Item = ContractHandle>, date: TradingDate)
        -> Result<Vec<PreparedFee>, FutureMetaError>;
    pub fn cursors(&self, handles: impl IntoIterator<Item = ContractHandle>, start: Timestamp)
        -> Result<FeeCursors, FutureMetaError>;
}
```

- **删除项与替代**：删除 `fee_at` 全家桶、`*_asof(&str)` 全家桶、`TradingDayMeta`、`PreparedFeeBook` 与 `contract(&str)`；查询错误优先级统一为：先参数校验（`ParseSymbol` / `InvalidHandle` / `UnknownContract` / `UnknownProduct`），再历史下界（`BeforeHistory`），最后区间匹配（`NoVersionAt`）。
- **`fees_on` 约定**：沿用现行语义（排除 `TradingStatus::NotTrading`、保留 `Unknown`，含 DCE 月均价 `F` 合约），按 `ContractId` 升序返回；已知品种在 `date >= history_start` 当日无在交易合约时返回空迭代器 `Ok(empty)`，不报 `NoVersionAt`。
- **`PreparedFee`**：保持私有字段，提供 `lot_size(&self) -> f64`、`open_amount(price, lots) -> f64`、`intraday_open_amount(price, lots) -> Option<f64>`、`close_yesterday_amount(price, lots) -> f64`、`close_today_amount(price, lots) -> f64`。`intraday_open_fee = None` 时 `intraday_open_amount` 返回 `None`；任一存在腿（含 `Some(FeeSpec::Unknown { .. })`）不可编译时返回 `UnsupportedFeeRule`（与 `fee_on` 可直接返回 `ContractFee` 的不对称性须写入 crate 文档）。

### 4.2 查询语义表

| 方法 | 参数粒度 | 匹配区间 | 下界比较 |
| --- | --- | --- | --- |
| `fee_on` / `fee_on_by_symbol` | `TradingDate` | `trading_date <= date < trading_date_to` | `date < history_start` |
| `spec_on` / `spec_on_by_symbol` | `TradingDate` | `trading_date <= date < trading_date_to` | `date < history_start` |
| `spec_at` / `spec_at_by_symbol` | `Timestamp` | `effective_from <= at < effective_to` | `at < history_start_instant` |
| `prepare_fees` | `TradingDate` | `fee_on(date)` × `spec_on(date).lot_size` | `date < history_start` |
| `FeeCursors` | `Timestamp` | fee 与 spec 均按 `[effective_from, effective_to)` 定位 | `at < history_start_instant` |

### 4.3 夜盘、到期与边界生产矩阵（daemon 规则）

夜盘归属下一交易日（周五 21:00 归周一、长假前夜盘归节后首日）。SDK 不做任何 `Timestamp -> TradingDate` 推导，双维度边界全部由 daemon 在生产时写入：

| 场景 | `trading_date` | `effective_from` | 关闭前版本 / 截止规则 |
| --- | --- | --- | --- |
| 日更 `ContractFee` 新增/变更（交易日 `D`） | `D` | `prev_trading_day(D) 21:00+08:00` | 关闭前版本：`trading_date_to = D`、`effective_to = prev_trading_day(D) 21:00+08:00`；新建且已知 `expiry_date` 时立即设到期截止 |
| 日更 `ContractSpec` 无官方时刻（新上市/按日规则） | `D` | `prev_trading_day(D) 21:00+08:00` | 新建且已知 `expiry_date` 时立即设到期截止；`scripts/incremental_inputs.py` **不得**合成 `D 00:00+08:00` |
| 日更 `ContractSpec` 有官方时刻（21:00 或盘中） | 须由 `config/official-rules.json` 的 `valid_from_trade_date`（`spec_trade_date`）显式给出 | 官方时刻原值 | 关闭前版本：`trading_date_to = 新版本 trading_date`、`effective_to = 新版本 effective_from` |
| 合约到期截止（`expiry_date = E`，含到期日调整联动） | — | — | `trading_date_to = E.next_day()`、`effective_to = E 21:00+08:00`（到期日无当晚夜盘，避免 `spec_at(E 21:30)` 误命中；fee 与 spec 保持一致） |

- 多日补采中，`prev_trading_day(D)` 从有序列表 `[previous_through, ...batch.trading_days]` 查前一项（不得用 `snapshots[i - 1]`，因每日含 6 个交易所快照）。
- 显式要求非午夜 spec 在规则表中提供 `valid_from_trade_date`，避免 daemon 用固定 15:00（忽略国债期货 15:15 收盘）或在无未来交易日历时猜测下一交易日。

### 4.4 拥有型 `FeeCursors` 状态机

`FeeCursors` **不带借用生命周期**（内部持有一个 `FutureMeta` 的 `Arc` 克隆），使 Rust 结构体存储与 PyO3 `#[pyclass]` 共享同一份零复制状态机：

```rust
#[derive(Clone, Debug)]
pub struct FeeCursors { /* meta: FutureMeta, handles, last: Timestamp, next_change: Option<Timestamp>, slots */ }

impl FeeCursors {
    pub fn advance_to(&mut self, at: Timestamp) -> Result<(), FutureMetaError>;
    pub fn advance_and_get(&mut self, slot: usize, at: Timestamp) -> Result<&PreparedFee, FutureMetaError>;
    pub fn current(&self, slot: usize) -> Result<&PreparedFee, FutureMetaError>;
    pub fn next_change(&self) -> Option<Timestamp>;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}
```

状态机规则：

1. **构造 `cursors(handles, start)`**：校验 `start >= history_start_instant` 且全部 `handles` 有效（非法句柄报 `InvalidHandle`）；允许空 `handles` 或重复句柄。某槽位在 `start` 尚未上市、处于空档或已到期时**构造仍成功**，该槽位记为 `NoVersion`，并将其首个 `effective_from > start` 计入 `next_change`（支持跨月多合约滚动回测）。
2. **槽位隔离**：每槽位缓存 `Prepared(PreparedFee) | NoVersion | UnsupportedRule { leg, spec }`。任一槽位遇空档、到期或 `FeeSpec::Unknown`（含 `intraday_open_fee = Some(Unknown)`）仅在访问该槽位的 `current`/`advance_and_get` 时返回 `NoVersionAt` 或 `UnsupportedFeeRule`，不毒化其他槽位，也不破坏 `advance_to` 原子性。
3. **推进顺序**：`advance_and_get(slot, at)` 先验 `slot < self.len()`（越界直接报 `InvalidFeeSlot(slot)` 且不推进时间）；再验单调性 `at >= self.last`（倒退报 `NonMonotonicTimestamp { previous, requested }` 且不修改状态）。
4. **快路径与重建**：若 `self.next_change.is_none_or(|nc| at < nc)`，仅更新 `self.last = at` 后 O(1) 返回；若 `at >= nc`，对全部槽位分别按 fee/spec 的 `effective_from` 二分定位当前版本并重算系数，同时令 `next_change = min(所有槽位下一个 fee.effective_from、下一个 spec.effective_from、当前有效 fee.effective_to、当前有效 spec.effective_to 中严格大于 at 的最小值)`（无则 `None`）。
5. **动态错误时刻**：`NoVersionAt { symbol, when: TemporalQuery::Instant(self.last) }` 始终使用当前查询时刻 `self.last`。

## 5. 同步下载、并发 `Client` 与安全缓存

- **彻底去异步**：crate 删除全部 `async fn`、`tokio`（含 `[dev-dependencies]`）与 `reqwest`。async 调用方通过 `tokio::task::spawn_blocking` 封装，文档给示例。
- **HTTP 客户端（`download` feature）**：选用 **`ureq 3.x`** 同步客户端，锁定 `rustls` + **`ring`** 加密后端（禁用 `aws-lc-rs`，避免 CMake/NASM 破坏 `manylinux 2_28` aarch64 与 Windows wheel 构建）。实施前须完成一次最小 spike 验证并记录结果：
  1. GitHub Release 资产 302 重定向链与重定向次数；
  2. rustls 证书源（`webpki-roots` / `platform-verifier`）；
  3. `HTTPS_PROXY` / `NO_PROXY`（`Proxy::try_from_env()`）；
  4. `timeout_global` 全局超时语义与 `manifest.size + 1` 显式响应体上限（突破 `ureq 3` 默认 10 MB 截断并防恶意镜像 OOM）；
  5. HTTP `304 Not Modified` ETag 条件请求与单连接 HTTP/1.1 keep-alive 复用（对齐 `tests/client_download.rs`）。
  若任一项无法满足，则退回 `reqwest::blocking`（公开 API 零变动）。
- **公开下载入口**：

```rust
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct DownloadConfig { /* private */ }
impl Default for DownloadConfig { /* 默认 manifest URL、FUTURE_META_CACHE_DIR 或 temp_dir、20s 超时 */ }
impl DownloadConfig {
    pub fn with_manifest_url(self, url: impl Into<String>) -> Self;
    pub fn with_cache_dir(self, dir: impl Into<PathBuf>) -> Self;
    pub fn with_timeout(self, timeout: Duration) -> Self;
    pub fn manifest_url(&self) -> &str;
    pub fn cache_dir(&self) -> &Path;
    pub fn timeout(&self) -> Duration;
}

pub fn load(config: DownloadConfig) -> Result<FutureMeta, FutureMetaError>;

pub struct Client { /* config, agent, refresh_lock: Mutex<RefreshState>, snapshot: RwLock<FutureMeta> */ }
impl Client {
    pub fn load(config: DownloadConfig) -> Result<Self, FutureMetaError>;
    /// 返回当前不可变快照的廉价 Arc 克隆；不可失败，永不 panic。
    pub fn snapshot(&self) -> FutureMeta;
    /// 串行检查远端变更：Ok(true) 已切换新快照；Ok(false) 无变化；Err 保留旧快照。
    pub fn refresh(&self) -> Result<bool, FutureMetaError>;
}
```

- **锁安全与句柄隔离**：`refresh` 的网络请求、manifest 校验、SHA-256 校验与解码全部在 `RwLock` 之外完成，仅在最后持写锁做不可 panic 的 `FutureMeta` 指针替换；`RwLock` 与 `Mutex` 均用 `unwrap_or_else(PoisonError::into_inner)` 恢复，确保 `snapshot()` 真正不可失败且零 panic。每个快照持有独立 `handle_token`，旧句柄不跨快照复用。`Duration::ZERO` 在 `load` 时返回 `Download` 错误。
- **多进程与 Windows 安全磁盘缓存**：缓存文件改为内容寻址 `<sha256>.fmeta.zst`；读缓存直接 `std::fs::read` 捕获 `NotFound`（消除 `try_exists` TOCTOU）；写缓存先落盘至 `<sha256>.<pid>.<seq>.tmp` 唯一临时文件再 `rename`，目标已存在时（含 Windows `AlreadyExists`）直接复用并清理临时文件。

## 6. 错误类型

单一顶层 `FutureMetaError`（`#[non_exhaustive]` + `thiserror`），所有业务与校验载荷类型化，第三方依赖错误（`ureq`/`reqwest`、`serde_json`、`bincode`、`zstd`）一律装箱为 `#[source]` 不进入公开签名：

```rust
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum FutureMetaError {
    ParseSymbol(#[from] ParseSymbolError),
    UnknownContract(ContractSymbol),
    InvalidHandle,
    InvalidFeeSlot(usize),
    UnknownProduct(ProductSymbol),
    NoVersionAt { symbol: ContractSymbol, when: TemporalQuery },
    BeforeHistory {
        requested: TemporalQuery,
        history_start: TradingDate,
        history_start_instant: Timestamp,
    },
    NonMonotonicTimestamp { previous: Timestamp, requested: Timestamp },
    UnsupportedFeeRule { symbol: ContractSymbol, leg: FeeLeg, spec: FeeSpec },
    InvalidArchive(#[from] InvalidArchiveError),
    CorruptArchive(#[source] Box<dyn Error + Send + Sync>),
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    InvalidTimestamp(#[source] Box<dyn Error + Send + Sync>),
    InvalidTradingDate(#[source] Box<dyn Error + Send + Sync>),
    #[cfg(feature = "download")]
    InvalidManifest(#[source] Box<dyn Error + Send + Sync>),
    #[cfg(feature = "download")]
    ChecksumMismatch { path: String, expected: String, actual: String },
    #[cfg(feature = "download")]
    Download(#[source] Box<dyn Error + Send + Sync>),
    Io(#[from] std::io::Error),
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TemporalQuery { Date(TradingDate), Instant(Timestamp) }

#[non_exhaustive]
#[derive(Clone, Eq, PartialEq, Debug, Error)]
pub enum ParseSymbolError {
    Empty,
    UnknownExchange(String),
    NotConcreteContract { raw: String, kind: NonContractKind },
    Malformed { raw: String, reason: &'static str },
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum VersionKind { Spec, Fee }

#[non_exhaustive]
#[derive(Clone, Eq, PartialEq, Debug, Error)]
pub enum InvalidArchiveError {
    DuplicateContractId(ContractId),
    DuplicateSymbol(ContractSymbol),
    UnknownContractId(ContractId),
    InvalidLifecycle { contract: ContractId },
    InvalidNumber { contract: ContractId, field: &'static str },
    NonCanonicalFeeSpec { contract: ContractId, leg: FeeLeg },
    SubsecondTimestamp { field: &'static str },
    InvalidHistoryRange,
    InvalidHistoryStartInstant,
    InvalidVersionRange { contract: ContractId, kind: VersionKind },
    OverlappingVersions { contract: ContractId, kind: VersionKind },
    MissingSpecCoverage { contract: ContractId },
}
```

- 删除 `AsOfError` 别名；`UnsupportedFeeRule` 统一携带 `ContractSymbol`（与 `UnknownContract`、`NoVersionAt` 保持一致）；`InvalidManifest`、`ChecksumMismatch`、`Download` 同受 `#[cfg(feature = "download")]` 门控。

## 7. 瘦身与依赖精简

1. **删除 6 个 archive 冗余/死字段**：
   - `Contract.lot_size` / `Contract.tick_size`（归位至 `ContractSpec`，`tick_value()` 仅保留在 `ContractSpec`）；
   - `Contract.active`（替换为 `Contract::is_active_on(date)`，避免到期日触发无业务变化的 archive 重发）；
   - `ContractFee.rule_hash`（daemon SQLite 与 `hash.rs` 保留，`export.rs` 停止导出）；
   - `ContractFee.is_main_contract`（生产硬编码 `false`，同步清理 `archive_update.rs::equal_state` 与 fixture）；
   - `ContractFee.source_updated_at`（`official_history.rs` 与 `shfe/dce/czce/ine/gfex.rs` 的 `AllowedRow` 内部保留，`export.rs` 停止导出）。
2. **依赖树最小化（`crates/future-meta/Cargo.toml`）**：
   - `sha2`、`serde_json` 移入 `download` optional feature；删除 `hex`（`download.rs` 用 3 行十六进制格式化替代）；删除 `tokio`（含 `[dev-dependencies]`）与 `reqwest`（根 `Cargo.toml` 仍为 daemon 保留 `reqwest`）。
   - 纯离线默认构建仅保留 **5 个直接依赖**：`bincode`、`serde`、`thiserror`、`time`（启用 `formatting`/`parsing`/`serde-well-known`）、`zstd`。
3. **清理死模块与旧示例**：
   - 删除 `crates/future-meta/src/fee.rs`（0 调用）、`examples/archive_storage_trial.rs`、`examples/archive_upgrade.rs`、`examples/inspect_archive.rs`；仅保留更新后的 `examples/online_smoke.rs` 与 `examples/perf_smoke.rs`。
   - `crates/future-meta/src` 收敛为 8 个聚焦文件：`lib.rs`、`time.rs`、`symbol.rs`、`model.rs`、`wire.rs`、`query.rs`、`error.rs`、`download.rs`（feature-gated）。
4. **内部去重**：`query.rs` 用私有 `TimedVersion` trait 统一 `ContractFee` 与 `ContractSpec` 的日期/时刻二分查找；`FeeCursors` 直接复用 `FutureMeta` 索引。

## 8. Python 绑定（PyO3 0.29 + `abi3-py310`）

- **去 tokio 与释放 GIL**：删除全局 tokio runtime 及 `crates/future-meta-py/Cargo.toml` 的 `tokio`/`serde_json` 依赖；阻塞下载、刷新与文件解码统一使用 PyO3 0.29 的 **`py.detach(...)`**（非已移除的 `py.allow_threads`）。
- **`abi3-py310` 与 Python 3.10 兼容实现**：
  - `abi3-py310` 下不依赖 PyDateTime C-API，绑定层在初始化时缓存 Python `datetime.date`、`datetime.datetime`、`datetime.timezone` 对象，通过 `isinstance` 与构造调用完成转换；
  - 领域结构体在 `future-meta-py` 保留薄包装类型并手写必要 `#[getter]`（避免对外部 crate 与 `TradingDate`/`Timestamp` 直接套 `#[pyclass(get_all)]` 导致编译失败），删除冗余 `to_dict()` 样板；
  - 枚举使用 Python 3.10 兼容的 `class FeeKind(str, enum.Enum)`、`TradingStatus(str, enum.Enum)`、`Exchange(str, enum.Enum)`（不依赖 Python 3.11+ `StrEnum`）。
- **直接包装拥有型 `FeeCursors`**：Rust 侧 `FeeCursors` 已为 `'static`，Python 直接封装单字段 `struct FeeCursors(rust::FeeCursors)`，彻底消除 0.9 重复实现状态机的问题。
- **时区与类型分发矩阵**（所有返回 `datetime` 均带固定 `UTC+08:00` = `datetime.timezone(datetime.timedelta(hours=8))`；naive `datetime` 按固定 `UTC+08:00` 解释，不走 `ZoneInfo("Asia/Shanghai")` 以避开 1986–1991 夏令时与 Windows `tzdata` 依赖）：

| Python 方法 | `str` 输入 | `datetime.date`（非 `datetime`） | `datetime.datetime`（须先于 `date` 判别） |
| --- | --- | --- | --- |
| `fee_on(target, date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`**（提示传入行情源交易日，禁止 `.date()`） |
| `fees_on(product, date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`** |
| `prepare_fees(handles, date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`** |
| `Contract.is_active_on(date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`** |
| `spec(target, when)` | `YYYY-MM-DD` → `spec_on`；带偏移 RFC 3339 → `spec_at`；无偏移时刻串抛 `ValueError` | 走 `spec_on` | 走 `spec_at`（naive 按 `+08:00`，aware 按自身偏移换算） |
| `cursors(handles, start)` / `advance_*` | 带偏移 RFC 3339 → `Timestamp` | **抛 `TypeError`** | 转 `Timestamp`（同上）；`advance_*` 亦接受 `int`（Unix 纳秒） |

- **公开导出与异常映射**：
  - `__all__` 收敛为：`SCHEMA_VERSION`、`Exchange`、`TradingStatus`、`FeeKind`、`FeeSpec`（`kind: FeeKind`、`value: float | None`（`Zero` 为 `0.0`，`Unknown` 为 `None`）、`raw_text: str | None`）、`Contract`、`ContractSpec`、`ContractFee`、`ContractHandle`、`PreparedFee`、`FeeCursors`、`FutureMeta`、`DownloadConfig`、`Client`、`FutureMetaError`、`load`、`parse_contract_symbol`。
  - 离线加载入口保留 `FutureMeta.from_encoded_bytes(data: bytes)` 与 `FutureMeta.from_encoded_file(path: str | os.PathLike[str])`（替代旧 `from_compressed_bytes`/`from_file`/`load_file`）。
  - 所有 Rust `FutureMetaError` 变体统一映射为 `future_meta.FutureMetaError`；仅 Python 参数类型错误抛内置 `TypeError`/`ValueError`。
  - 删除公开的 `encode_archive_json`、`sha256_hex`、`TradingDayMeta`、`PreparedFeeBook`；`tests/test_python_bindings.py` 改用由 daemon/测试辅助生成的 schema 5 fixture（或私有 `_encode_archive_json`，不入 `__all__` 与 `.pyi`），按场景重写。

## 9. 0.9 → 1.0 迁移速查表

| 0.9.x 写法 | 1.0 替代写法 |
| --- | --- |
| `load_or_fetch(cfg).await` / `DownloadClient::load(cfg).await` | `load(cfg)` / `Client::load(cfg)`（全同步；async 环境用 `spawn_blocking`） |
| `client.meta()` | `client.snapshot()` |
| `meta.contract_fee_on(sym, d)` / `contract_fee_for_handle_on(h, d)` | `meta.fee_on_by_symbol(sym, d)` / `meta.fee_on(h, d)` |
| `meta.contract_fee_asof(sym, s)` / `contract_fee_at(sym, t)` | 按行情源交易日改用 `fee_on*`；tick 流改用 `cursors` |
| `meta.contract_spec_on(sym, d)` / `contract_spec_for_handle_at(h, t)` | `meta.spec_on_by_symbol(sym, d)` / `meta.spec_at(h, t)` |
| `meta.underlying_fees_on(prod, d)` | `meta.fees_on(&ProductSymbol::parse(prod)?, d)` |
| `meta.for_trading_day(d)?.prepare_fee_book(hs)` | `meta.prepare_fees(hs, d)` |
| `meta.prepare_fee_cursors(hs, d, ns)` / `advance_to(d, ns)` | `meta.cursors(hs, Timestamp::from_unix_nanos(ns))` / `advance_to(ts)` |
| `meta.contract(sym)` | `meta.contract(meta.resolve(sym)?)` |
| `contract.active` / `contract.lot_size` / `contract.tick_size` | `contract.is_active_on(d)` / `meta.spec_on(h, d)?.lot_size` & `tick_size` |
| `FeeSpec { kind, value, raw_text }` | `FeeSpec::CnyPerLot { amount }` / `TurnoverRatePerTenThousand { rate }` / `Zero` / `Unknown { raw_text }` |
| `AsOfError` | `FutureMetaError` |
| `derive_underlying_symbol(s)` | `ContractSymbol::parse(s)?.product()` |

## 10. 实施、Schema 4→5 迁移与切流计划

按严格时间顺序分四阶段执行，避免合入 `main` 与发版、切流之间的竞态与死锁。

### 阶段 1：代码实现、生产脚本适配与临时迁移桥接（未切流）

1. **Rust 客户端（`crates/future-meta`）**：落地 `time.rs`、`symbol.rs`、`model.rs`、`wire.rs`、`query.rs`、`error.rs`、`download.rs`（先完成 `ureq 3.x` spike）；更新 `examples/online_smoke.rs`（CLI 第二参数改为 `TradingDate`）与 `examples/perf_smoke.rs`；删除死模块与旧示例。
2. **Daemon 与本地工具（`crates/future-meta-daemon`）**：
   - 适配 `FeeArchive::decode`/`encode`、`ContractId`/`ContractSymbol`/`ProductSymbol`（覆盖 8 个文件的 `parse_symbol`/`SymbolKind` 与 10 处 `derive_underlying_symbol`）、`FeeSpec` 枚举（覆盖 11 个文件及 `hash.rs` 单元测试）与 `examples/replay_archive_delta.rs`；
   - `archive_update.rs` 全面升级：`apply_snapshot` 按 `[previous_through, ...batch.trading_days]` 查 `prev_trading_day`、新建合约的 fee 与 spec 同步设到期截止并在 `expiry_date` 变更时联动更新双方两维截止字段、删除 `equal_state` 对 `is_main_contract` 的比较；同步更新 `extend()` / `validate_supplement()` 与 `history_start_instant` 传递；
   - 本地 SQLite 重建链路（`rebuild.rs`、`update_collected.rs`、`db.rs`、`export.rs` 及各所解析器）同步支持 `FeeSpec::Zero` 规范化、fee/spec 双维度边界列与 `history_start_instant` 导出（存量本地 SQLite 需一次性迁移或重建），`export.rs` 停止导出 `rule_hash`/`is_main_contract`/`source_updated_at` 与 `fee_effective_from`；
   - `inspect-archive` 输出 schema 5 JSON（含 ISO/RFC 3339 字符串与枚举 `FeeSpec`）。
3. **生产 Python 脚本与工作流适配**：
   - 更新 `scripts/incremental_inputs.py` 与 `scripts/new_product_admission.py`：从 `archive["specs"]` 获取合约当前 `(lot_size, tick_size)`（替代已删 `contract["lot_size/tick_size"]`，保护现网活跃的 `GFEX.li` 等新品校验）、将 `cffex_baseline` 适配为 `archive["fees"]` 与 `FeeSpec` 枚举格式、`batch.json` 输出规范 `FeeSpec`（`0.0` 输出 `Zero`）、停止在 Python 侧为新合约或按日规则合成 `T00:00:00+08:00`；
   - 更新 `scripts/data_branch.py`：`validate(manifest, state, *, allowed_schemas=(5,))` 与 `read(repo, *, allowed_schemas=(5,))`；普通日更与健康检查默认只接受 `5`，且在 `scripts/update_admission.py` 写 `last_attempt` 之前拦截 `schema_version != 5`，防止槽位毒化；仅 `migrate_schema5` 以 `allowed_schemas=(4,)` 读取旧基线并以 `(5,)` 提交；
   - 更新 `.github/workflows/update-fee-data.yml`：新增一次性 `workflow_dispatch` 输入 `migrate_schema5=true`，在 `admission`、`update`、`download-artifact` 与 `verify` 四个位置与 `republish_current` 同等待遇（跳过采集、跳过 handoff 下载、跳过 `--verify-through`、不推进 `checked_through`/`last_success_at`）。
4. **一次性 Schema 4→5 转码桥接（独立模块 + `config/migration-boundaries.json`）**：
   - **真实基线核定（截至 2026-12 schema 4 基线）**：含 **61 个（合约, 21:00）组合（DCE 53、SHFE 8）、4 个时刻**（`2019-12-09T21:00`、`2021-10-29T21:00`、`2025-10-28T21:00`（9 个 DCE 月均价 F 合约初始 spec，无前版本）、`2026-04-09T21:00`），**143 处 `2023-04-02`（周日）SHFE 同规格冗余分裂**（前后 `lot_size`/`tick_size` 100% 相同），**`22,869` 条非规范 `0.0` 费率**，**67 个早于 `2018-01-02` 的初始 spec 边界**，以及 **8 个尚未到上市日的 0-fee CFFEX 合约**。实施前须对 `origin/data` 最新线上基线再跑一次只读全量扫描确认增量变化。
   - **转码规则**：
     - **`after_expiry` 先行单合约剥离**：凡 `is_last_version && expiry_date.is_some() && valid_to == expiry_date + 1d 00:00`，直接转为 `trading_date_to = expiry_date.next_day()`、`effective_to = expiry_date 21:00+08:00`，**不进入** `config/migration-boundaries.json`；
     - **`2023-04-02` 冗余分裂白名单合并**：仅对已核验的 143 处同规格周日分裂（逐合约核对前后 `(lot_size, tick_size)` 相等与精确计数 = 143）执行合并；除此之外**严禁**新增、删除或合并任何版本；
     - **非规范零值规范化**：全部已知单位 `0.0` 转为 `FeeSpec::Zero`，丢弃已知单位 `raw_text` 与 6 个废弃字段；
     - **其余边界映射**：午夜 `valid_from/valid_to = D 00:00` → `trading_date(_to) = D'`、`effective_from/to = prev_trading_day(D') 21:00+08:00`（禁止把 `valid_to` 直译为 `D 00:00`）；官方 21:00/盘中 `valid_from/valid_to` → `effective_from/to` 保持原时刻，`trading_date(_to)` 取规则对应下一交易日，且当存在前版本时校验 `前版本 trading_date_to == 新版本 trading_date`；`history_start_instant = prev_trading_day(history_start) 21:00+08:00`。
   - **分层证据模型（`config/migration-boundaries.json`）**：
     - **早于 `history_start` 的初始 spec 边界**：按其上市/生效日前一交易日（或官方日历）映射并确保 `effective_from <= history_start_instant`，不要求 2016–2017 本地日度参数原件；
     - **未到上市日的未来合约（0-fee）**：直接用 `config/update-calendar.json` 推算 `T`；
     - **历史内非到期边界与 `history_start`**：每条记录 `{ kind, boundary, trading_date: D', previous_trading_day: T, skipped_weekdays: [{ date, holiday_notice }], evidence_kind, evidence }`。`2018-01-02..=2026-10-30` 的 `T` 在场证明接受**任一活跃中国期货交易所**当日官方日度参数原件（六所共享证监会休市日历，解决 CFFEX 非变更日无文件问题）；`2017-12-29` 接受交易所官方休市/交易日历公告；`2026-10-30` 后由 CI 采集的日期以 `config/update-calendar.json` 与 `data` 分支 `checked_through` 检查点为依据；本地生成时以 TqSdk 公开中国期货假日表做独立交叉核对（分歧即停机人工裁决）。
   - **CI 机械校验与发布前等价校验**：CI 校验边界表精确覆盖剥离 `after_expiry` 后的全部不同边界加 `history_start`、表内跨条目自洽、与 2026 日历一致；等价校验对比历史内每个交易日每合约的日期查询（21:00 与 `2023-04-02` 白名单记录期望差异），并对每条边界运行时刻探针（`T 14:59` 命中旧版本、`T 21:00` 与 `D' 09:00` 命中新版本，无前版本的 9 个 F 合约仅探针 `T 14:59 -> NoVersionAt` 与 `T 21:00 -> 首版本`）。
5. **Python 绑定、测试与文档**：完成 `crates/future-meta-py`、`.pyi`、`__init__.py`、`pyproject.toml`（`5 - Production/Stable`）、全部 Rust/Python/脚本回归测试（含 `tests/test_data_branch.py`、`tests/test_incremental_inputs.py`、`tests/test_release_rules.py` 增加 `v1.0.0` 用例），同步重写 `README.md`、`AGENTS.md`（含 `online_smoke` CLI 参数、schema 5 与 1.x SemVer 规则）、`docs/client-api.md`、`docs/archive-format.md`、`docs/deployment.md`、`docs/releasing.md`、`docs/official-rebuild.md`（去除已删 `inspect_archive` example）、`docs/client-archive-trial.md`（去除已删 `archive_storage_trial` example）与 `skills/future-meta/SKILL.md`。
   - **核心回归验收场景**：wire v5 精确 roundtrip（含整秒约束与解压上限拒绝）、§3.4 全部 10 条 `validate()` 负向用例、夜盘跨日（周五 21:30 / 周六 01:00 归周一、长假前夜盘归节后首日、无夜盘品种 09:00 归当日）、首个交易日前一晚夜盘不报 `BeforeHistory`、到期截止（`fee_on`/`spec_on(到期日次日)` 与 `spec_at(到期日 21:30)` 均报 `NoVersionAt`）、游标全状态机（21:00 切换不拒跨午夜 tick、仅 spec 变更触发重建、`at == next_change` 边界重建、上市前槽位待上市自动激活、空档/到期/`Unknown` 槽位隔离不毒化、时间倒退报 `NonMonotonicTimestamp`）、`Client` 并发刷新锁安全与旧句柄隔离、Python 类型分发与固定 `+08:00` 行为，以及迁移专项（61 个 21:00 组合含 9 个无前版本 F 合约、143 处 `2023-04-02` 白名单合并、22,869 条零值规范化、`valid_to` 两侧映射）。

### 阶段 2：周末窗口合并与 SDK 1.0.0 发布

- 选择**北京时间周末**（Cloudflare Cron 不触发、日更门禁跳过，零 cron 竞态窗口）合入 `main` 并确认 `ci.yml` 全绿；
- 推送 `v1.0.0` annotated tag 触发 `release-sdk.yml`，确认 **crates.io**、**PyPI**、**GitHub Release** 全部发布且可下载后，再进入阶段 3（先 SDK、后数据）。

### 阶段 3：执行一次性 Schema 5 切流与实盘验证

- 触发 `gh workflow run update-fee-data.yml --ref main -f migrate_schema5=true`（这是“无业务变化则 archive 字节不变”规则唯一的一次性例外）；
- 观察 Actions 完成并读回固定 raw URL；
- 用已发布的 SDK 1.0.0 运行 `online_smoke`（传 `TradingDate`）实测读回 schema 5 与新查询接口。

### 阶段 4：清理提交

- 立即提交后续清理 PR：整体删除 v4 解码器、`config/migration-boundaries.json`、`migrate_schema5` workflow 输入及相关测试，并移除 `scripts/data_branch.py` 的 `allowed_schemas=(4,)` 兼容分支；`source_versions` 不保留临时迁移表。此后仓库内零 schema 1–4 代码路径。

## 11. 风险与处置

- **`ureq 3.x` 依赖与跨平台 wheel 构建**：通过实施前 spike 实测 `ring` 后端、302、证书源、`HTTPS_PROXY`、304、keep-alive 与 `manifest.size + 1` 上限；不达标即切回 `reqwest::blocking`（公开 API 不变）。
- **无外部遥测的破坏性升级**：通过 §9 迁移对照表与 1.0.0 Release Notes 逐项说明旧客户端行为与替代写法。
- **切流窗口与不可删除的包仓库**：crates.io 与 PyPI 包不可删改；若阶段 2 出现半发布（如 crates.io 成功而 PyPI 失败），按 `docs/releasing.md` 保留原 tag 重试未完成发布；若切流后发现严重 SDK 缺陷，采用 `yank` + `1.0.1` forward-fix，不在发版说明中承诺不可执行的“回退已发布包”。
- **事后历史边界纠偏**：`migrate_schema5` 清理后若仍发现个别历史变更点的 `T` 偏移一天（仅影响该变更点邻近一个夜盘/日盘的瞬时查询与游标，不影响日期查询），通过一次独立审计的临时离线边界修正提交发布修订数据 Release，不触碰 SDK。
- **本地 SQLite 迁移**：daemon 本地 SQLite 存量库在 schema 5 升级时须执行一次性脚本迁移或由本地原件重建，不兼容直接以旧表结构导出。
