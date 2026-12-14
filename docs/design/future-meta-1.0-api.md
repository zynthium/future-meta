# future-meta 1.0 公开接口设计（无向后兼容）

状态：2026-12-13 审查修订稿，**尚未实施，接口未冻结**。本文描述目标契约，不代表当前 SDK 或生产流程。先按 §10 验证合约身份、时间证据和真实基线迁移，再决定是否冻结 1.0。本文不授权合并、发版或数据切流。与 0.10 预发布实现的已知分歧（冻结 1.0 前统一）：`spec()` 已拆为 `spec_on`/`spec_at`、naive `datetime` 抛 `ValueError` 而非按 +08:00 解释、`next_change`/`next_change_unix_nanos` 为只读属性而非方法；当前可运行契约以 `docs/client-api.md` 为准。

**范围**：1.0 不兼容 0.x API 或 schema 1–4；只提供同步 API，不在公开签名中暴露第三方 pre-1.0 依赖。沿用 PR #8 的同步入口、非穷举枚举、文档与测试思路，其余以本文为准。放弃旧接口不等于放弃历史合约、原始证据或迁移可复现性。

## 1. 场景划分与设计原则

工作区实际调用方分为四类，接口需求边界清晰：

| 场景 | 代表 | 实际需要的接口 |
| --- | --- | --- |
| A. 低频研究查询 | `online_smoke`、README 主示例 | 一次性 `load` / 离线加载、按交易日查费率与规格 |
| B. 高频 tick 回测 | `perf_smoke` | `resolve_on`、handle 版查询、拥有型 `FeeCursors`、`PreparedFee` 金额方法 |
| C. Python SDK 用户 | `future_meta` Python 包 | 一次性加载、长驻 `Client.refresh`、按日期/时刻查询、游标、symbol 校验（0.9 `.pyi` 镜像了 104 个 `def` + 14 个类，公开面无 `*_at`） |
| D. daemon（内部，不发布） | `archive_update.rs`、`export.rs`、采集模块 | **不使用查询热路径**；需要解码基线、原地修订、校验并编码 `FeeArchive` |

设计原则：

1. **公开面按用途划分**：查询是默认使用路径。Rust 也正式支持对本地 `FeeArchive` 的构造、校验与编解码，daemon 复用同一契约；这不代表自建数据经过官方核验。Python 只读，不提供归档生产接口。原件、证据、数据发布和私有 wire DTO 不属于 SDK API。
2. **身份不等于代码**：`ContractId` 表示一个真实交割合约，symbol 是可跨年代复用的交易所代码。任何查询都不能以“最近年份”消除歧义。
3. **时间有三种语义**：交易日、版本查询切换时刻、信息可知时刻。只存前两种；时间查询不是开市判断，也不证明当时可获得该数据。客户端不推导交易日历。
4. **无静默回退**：非法状态在解析或 `FeeArchive::validate()` 边界失败。未知规则、未公布与零不同；不根据邻近合约或当前时间补值。
5. **1.x 稳定性**：公开记录和枚举使用 `#[non_exhaustive]`；枚举级标注只为新增变体预留空间，既有变体的字段形状默认冻结。需要扩展载荷时在 1.0 前单独标注变体并提供构造入口。保留既有 `new` 参数、返回类型和语义，新增字段须有明确默认含义或另设入口；不能仅凭属性改变构造器。`time 0.3` 保持私有。Rust 源码、Python 契约和 wire 兼容性分别验收。

## 2. 版本、Wire v5 与兼容性策略

- **版本号**：先以 **0.10.0**（Beta 试运行系列，沿用 `Development Status :: 4 - Beta`）完成 Schema 5 切流、线上日更与实战验证，待零破坏稳定后直接晋升至 **1.0.0**（同步升级为 `Development Status :: 5 - Production/Stable`，Wire Schema 5 不变、无需再次数据切流）。仅在正式发版时同步两个 SDK crate 与 `Cargo.lock`；`pyproject.toml` 保持动态版本，不另写固定版本。
- **Schema 版本**：archive wire schema 升为 **5**（单调递增，不重置）。crate root 保留 `pub const SCHEMA_VERSION: u32 = 5;` 与 `pub const VERSION: &str = env!("CARGO_PKG_VERSION");`。0.9.x 客户端读到 schema 5 时在 manifest 校验与原始文件解码两处均返回 `UnsupportedSchemaVersion { found: 5, supported: 4 }`。
- **删除 schema 1–4 公开路径**：移除 `FeeArchiveV1/V2/V3`、`LegacyContractFee`、`archive` 公开模块、`encode_archive_bytes`、`decode_archive_bytes` 与 `sha256_hex`；公开编解码统一收口为 `FeeArchive::encode(&self)` 与 `FeeArchive::decode(&[u8])`。一次性迁移所需的 v4 只读解码器仅放在 daemon 临时 `migrate_schema5` 模块中，不进入 SDK 包；清理门禁见 §10.6。
- **Wire v5 二进制规范（私有 `wire.rs`，合并原 `archive.rs` + `compact_archive.rs`）**：
  - **帧头顺序与判序**：首个 bincode 字段固定为 `schema_version: u32 = 5`（确保 0.9.x 解码原始 `.fmeta.zst` 时可靠触发 `UnsupportedSchemaVersion`），紧接 `magic: [u8; 4] = *b"FMET"` 与 `flags: u32 = 0`（非零未知位报 `CorruptArchive`）。1.0 解码判序：`1..=4` 直接报 `UnsupportedSchemaVersion { found, supported: 5 }`；`>= 5` 先验 `magic == *b"FMET"`（不匹配报 `CorruptArchive`，避免任意 zstd 字节被误判为新版本），匹配且 `!= 5` 再报 `UnsupportedSchemaVersion`。
  - **解压与反序列化上限**：`zstd` 解压使用有界流式读取（默认上限 `64 MiB`，`from_encoded_file` 直接流式解压 `File` 而不无上限 `fs::read`），`bincode` 使用 `bincode::config::standard().with_limit::<MAX_DECOMPRESSED_BYTES>()`，防止恶意/损坏字节触发解压炸弹或长度前缀 OOM。
  - **私有协议**：固定 wire 字段顺序、枚举编号、字典索引和差分编码，保留独立的 `WireFeeSpec` 与 `WireTradingStatus`。不得直接序列化公开枚举。公开面新增变体不等于旧解码器能读新数据；只有既有 wire 能无损表达时才允许继续发布 v5，否则先做协议升级评审。保留固定 v5 样本做跨版本读回，拒绝尾随数据、非法索引、越界日期及差分溢出（wire 层结构非法均报 `CorruptArchive`）。
  - **时间精度**：日期为 `i32` Unix epoch days（值域 `0001-01-01..=9999-12-31`，解码越界报 `CorruptArchive`）；业务边界 `history_start_instant`、`effective_from/to` 为 `i64` Unix 整秒，拒绝非整秒，不取整。唯有生成元数据 `generated_at` 用 `i64` Unix 纳秒，保留源精度。删去日期字符串池和加载期 RFC 3339 解析。查询输入仍支持纳秒。
  - **规范序与往返**：`contracts` 按 `id` 升序，`specs`、`fees` 各按 `(contract_id, effective_from)` 升序。构造方或 daemon 显式调用 `canonicalize()` 仅排序，不合并、改值或分配 ID；`new` 不隐式排序。`validate()` 拒绝乱序，`encode()`、`decode()`、`from_archive()` 不替调用方修复（`from_encoded_bytes`/`from_encoded_file` 内部走单次校验，避免重复扫描 6.5 万行）。对任意校验通过的 `a`，`FeeArchive::decode(&a.encode()?)? == a`，不保证任意输入顺序或跨压缩器版本字节相同。去掉 `original_order`，保留规格、费率、保证金字典；`specs` 采用平铺索引记录，`fees` 按合约分组，每组存有符号首项 `(first_day: i32, first_sec: i64)` 加无符号增量 `(u32, u64)`（`checked_add`），两轴独立记录 `end_overrides`。
- **私有 manifest**：下载端与 daemon 各持私有 DTO，使用同一 JSON 样本做契约测试。`schema_version = 5`，删除 `fee_effective_from`，保留 `mirrors`。`generated_at` 以 RFC 3339 无损表达同一瞬间，`data_version` 沿用生成时间标识；`history_start`/`history_end` 仍为 `YYYY-MM-DDT00:00:00+08:00`，分别对应首、末费率版本起始交易日（仅为交换格式，不表示午夜生效）。数据包与 manifest 的版本、生成时间、历史范围须相符——其中 `generated_at` 按解析后的 `Timestamp` 瞬间相等比对（不作原始字符串比对，兼容 UTC `+00:00`/`Z` 与 `+08:00` 写法）。
- **核验进度不进入归档**：Rust/Python 查询端暴露 `last_fee_change_date`，不引入易被误读的 `history_end()`。即使连续数日核验无变化，最后费率起始日也不变。需要新鲜度时，另读 `data` 分支同一提交的 manifest 和 `update-state.json`，核对 `archive_sha256` 与实际包、六所 `checked_through` 一致性及 `last_attempt`。离线包本身不证明查询日已核验，`refresh() == false` 也不证明日更成功。

## 3. 领域类型、时间与 Symbol 体系

公开模块全部平铺在 crate root，内部模块全部私有。

### 3.1 时间类型（零第三方公开依赖）

为遵循 Rust 1.0 稳定性准则（不把 pre-1.0 的 `time 0.3` 暴露到公开签名），`time` 降为私有实现细节，crate root 暴露两个 8/4 字节 `Copy` 领域原语：

```rust
/// 交易所交易日（公历日期，值域 0001-01-01..=9999-12-31，与日历日类型隔离）。
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct TradingDate(i32); // Unix epoch days (1970-01-01 = 0)

impl TradingDate {
    pub fn from_ymd(year: i32, month: u8, day: u8) -> Result<Self, FutureMetaError>;
    pub fn parse(raw: &str) -> Result<Self, FutureMetaError>; // 严格 YYYY-MM-DD
    pub const fn year(self) -> i32;
    pub const fn month(self) -> u8;
    pub const fn day(self) -> u8;
    // 相邻公历日，不是相邻交易日；只用于显式日历运算。
    pub fn next_day(self) -> Result<Self, FutureMetaError>;
    pub fn prev_day(self) -> Result<Self, FutureMetaError>;
}
// 同时实现 Display (YYYY-MM-DD), FromStr<Err = FutureMetaError>, Serialize/Deserialize (ISO 字符串)

/// 精确时刻（Unix 纳秒，覆盖 UTC 1677-09-21T00:12:43.145224192Z..=2262-04-11T23:47:16.854775807Z，
/// 对应 +08:00 1677-09-21..=2262-04-12；展示固定 +08:00，解析接受任意带时区偏移的 RFC 3339）。
#[repr(transparent)]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_unix_nanos(nanos: i64) -> Self;
    pub fn from_unix_secs(secs: i64) -> Result<Self, FutureMetaError>;
    /// 解析带时区偏移的 RFC 3339（含 Z / +00:00 / +08:00 等）；拒绝无偏移或超过 9 位小数。
    pub fn parse(raw: &str) -> Result<Self, FutureMetaError>;
    pub const fn unix_nanos(self) -> i64;
    /// 欧几里得地板除秒数（`self.0.div_euclid(1_000_000_000)`）。
    pub const fn unix_secs(self) -> i64;
    /// 欧几里得非负纳秒余数（`self.0.rem_euclid(1_000_000_000) as u32`，范围 0..1_000_000_000）。
    pub const fn subsec_nanos(self) -> u32;
}
// 同时实现 Display (固定 +08:00 RFC 3339；整秒省小数，非整秒去尾零输出), FromStr<Err = FutureMetaError>, Serialize/Deserialize (RFC 3339 字符串)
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
} // + Display, FromStr, 自定义 Serialize("EXCHANGE.code" 字符串) 与自定义 Deserialize(经 parse 校验)

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum NonContractKind { MainContinuous, Index, Option, Spread }
```

- 合约合法性校验规则与测试矩阵完整继承现行 `symbol.rs`（含 CZCE 三位月份与 DCE `l/pp/v` 月均价 `F` 后缀）。
- 非具体合约（`KQ.m@...`、`KQ.i@...`、期权、价差）在 `ContractSymbol::parse` 与 `FutureMeta::resolve` 中均返回 `ParseSymbolError::NotConcreteContract { raw, kind }`（经 `FutureMetaError::ParseSymbol` 透出）。
- 删除自由函数 `normalize_futures_symbol`（工作区 daemon 0 调用；CZCE 4 位→3 位归一化从公开 SDK 移除，调用方传入规范 TqSdk 3 位代码如 `CZCE.SR609`）与 `derive_underlying_symbol`（daemon 约 10 处调用迁移至 `ContractSymbol::parse(s)?.product()`）。

#### 合约身份及消歧

- 在同一官方历史谱系中，`ContractId` 永久唯一，既有 ID 不删除、不重新编号、不复用。`ContractHandle` 是单一快照内的访问凭证，不能把 ID 当作跨快照可用的 handle。
- 例如历史 `CZCE.SR801`（ID `2062`，2017-01-17 至 2018-01-15）与 2028 年 1 月同代码合约是不同身份。实盘风险迫在眉睫：基线已含 **16 个 2017–2018 年 `CZCE.*801` 合约**，而 `CZCE.ZC701` 于 `2027-01-08` 到期（2028 年 `CZCE.ZC801` 将于 **`2027-01-11`** 上市），其余 15+ 个撞号 `CZCE.*801` 于 **`2027-01-18`** 上市；且现行 schema 4 解码器（`compact_archive.rs`）硬性禁止重复 symbol。因此不能将其视为远期假设，对外仍保持三位 CZCE 代码、不发明带年代后缀的 symbol，切流排期与前置状态升级见 §10.1 / §10.5。
- `symbol → 按生命周期排序的 ID 列表`。同名记录必须具备完整且互不相交的闭区间 `[listing_date, expiry_date]`；同名的瞬时版本也不得跨身份重叠。缺少足以区分身份的证据时拒绝接入，不能按数组顺序、最新年份或当前日期选一个。
- 生产侧先用来源所指交割年月、观测交易日和经核准生命周期确认身份。既有合约的到期修订不得新建 ID；确认不同交割批次后才分配新 ID。校验前禁止按 symbol 覆写旧生命周期。规则、异常标签和本地证据绑定到明确的交割批次或 ID，不能让后一代继承前一代假设。

### 3.3 核心领域模型

记录字段保持 `pub` 便于读取与 daemon 修订，并统一实现 `Serialize`/`Deserialize`（供 `inspect-archive` 导出 v5 JSON 及 daemon 本地序列化，wire v5 仍走 §2 私有协议不耦合公开 serde；`FeeSpec` 冻结为默认 externally tagged 形态：`{"CnyPerLot":{"amount":...}}`、`{"TurnoverRatePerTenThousand":{"rate":...}}`、`"Zero"`、`{"Unknown":{"raw_text":...}}`）。`new(...)` 是构造原始记录的唯一公开构造入口，不代表已经校验；以下 `/* 全部字段 */` 严格按结构体声明顺序传入，后续不得原地增加必填参数（不另增公开 `*Init` 辅助结构体，保持 crate root 极简）。

```rust
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct FeeArchive {
    pub generated_at: Timestamp,
    pub history_start: TradingDate,
    pub last_fee_change_date: TradingDate,
    pub history_start_instant: Timestamp, // §4.3 的全局查询下界
    pub contracts: Vec<Contract>,
    pub specs: Vec<ContractSpec>,
    pub fees: Vec<ContractFee>,
}
impl FeeArchive {
    pub fn new(
        generated_at: Timestamp,
        history_start: TradingDate,
        last_fee_change_date: TradingDate,
        history_start_instant: Timestamp,
        contracts: Vec<Contract>,
        specs: Vec<ContractSpec>,
        fees: Vec<ContractFee>,
    ) -> Self;
    pub fn canonicalize(&mut self); // 只调整三个数组的顺序
    pub fn validate(&self) -> Result<(), FutureMetaError>;
    pub fn encode(&self) -> Result<Vec<u8>, FutureMetaError>; // 内部先 validate()
    pub fn decode(bytes: &[u8]) -> Result<Self, FutureMetaError>; // 解码后执行 validate()
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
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
    /// 只排除越过已知边界的日期，不能证明当天开市或数据完整。
    pub fn is_active_on(&self, date: TradingDate) -> bool;
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContractSpec {
    pub contract_id: ContractId,
    pub lot_size: f64,
    pub tick_size: f64,
    pub trading_date: TradingDate,            // 生效交易日（含）
    pub trading_date_to: Option<TradingDate>, // 结束交易日（不含）；None = 开放
    pub effective_from: Timestamp,            // 查询切换时刻（含，见 §4.3）
    pub effective_to: Option<Timestamp>,      // 结束时刻（不含）；与 trading_date_to 同步开闭
}
impl ContractSpec {
    pub fn new(/* 全部字段，按声明顺序 */) -> Self;
    pub const fn tick_value(&self) -> f64;
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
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
    pub effective_from: Timestamp,            // 查询切换时刻（含，见 §4.3）
    pub effective_to: Option<Timestamp>,      // 结束时刻（不含）；与 trading_date_to 同步开闭
}
impl ContractFee { pub fn new(/* 全部字段，按声明顺序 */) -> Self; }

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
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
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum FeeLeg { Open, CloseYesterday, CloseToday, IntradayOpen }

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum TradingStatus { Trading, NotTrading, Unknown }
```

- **`Contract::is_active_on` 语义变更（明确声明）**：现行 `export.rs` 生成 `Contract.active` 时要求存在 `contract_lifecycle_evidence` 且 `listing_date`/`expiry_date` 均非 `None`（否则为 `false`）；1.0 改为纯日期边界判断，`None` 表示该端未知，只在已知且越界时返回 `false`。返回 `true` 仅表示未被已知日期排除，不是上市或可交易的证明。生产新增合约仍要求两端完整。
- **`FeeSpec` 规范形与 `raw_text`**：已知单位不再保存 `raw_text`，且零值唯一表示为 `FeeSpec::Zero`（与 daemon 等值合并和本地 SQLite `rule_hash` 语义一致）。

### 3.4 `FeeArchive::validate()` 不变量表

`encode`、`decode` 与 `FutureMeta::from_archive` 共用同一校验入口，所有不变量一一映射到 `InvalidArchiveError`：

| # | 不变量 | 错误变体 |
| --- | --- | --- |
| 1 | `id` 唯一；同名合约两端完整、日期范围不交叠，跨身份的 fee/spec 时刻范围不交叠 | `DuplicateContractId` / `ConflictingIdentity { symbol }` |
| 2 | 存在 `listing_date` 与 `expiry_date` 时满足 `listing_date <= expiry_date`，且 `expiry_date` 对应的 `E 21:00+08:00` 落在 `Timestamp` 值域内 | `InvalidLifecycle { contract }` |
| 3 | `specs`/`fees` 的 `contract_id` 均存在于 `contracts` | `UnknownContractId` |
| 4 | `lot_size`/`tick_size` 有限且 `> 0.0`；`buy/sell_margin_rate` 为 `Some(v)` 时有限、非负零（`!v.is_sign_negative()`）且 `<= 100.0` | `InvalidNumber { contract, field }` |
| 5 | 所有 `FeeSpec` 为规范形（无 `amount/rate == 0.0`、`NaN`、`Inf` 或负数） | `NonCanonicalFeeSpec { contract, leg }` |
| 6 | 业务边界为整秒（`subsec_nanos() == 0`）；生成时间保留完整纳秒 | `SubsecondTimestamp { contract, field }` |
| 7 | `fees` 非空，`history_start`、`last_fee_change_date` 等于最小、最大费率起始交易日；全局时刻下界符合 §4.3，且全部 `fees` 均满足 `effective_from >= history_start_instant` | `InvalidHistoryRange` / `InvalidHistoryStartInstant` |
| 8 | 每条 `spec`/`fee` 满足 `trading_date_to.is_some() == effective_to.is_some()`，闭合时 `trading_date < trading_date_to`、`effective_from < effective_to`（同合约同交易日最多一条起始版本），且满足粗粒度防漂移边界：`(trading_date - 31d) 00:00+08:00 <= effective_from < trading_date.next_day() 00:00+08:00` | `InvalidVersionRange { contract, kind }` |
| 9 | 同一合约的版本按 `effective_from` 排序后，两维度均严格递增且不重叠（`prev.to <= next.from`，允许停牌空档，不允许跨维度倒序） | `OverlappingVersions { contract, kind }` |
| 10 | 每条 `ContractFee` 的完整区间 `[trading_date, trading_date_to)` 与 `[effective_from, effective_to)` 均被同合约 `ContractSpec` 集合**完整覆盖**（无中段缺口） | `MissingSpecCoverage { contract }` |
| 11 | 三个数组满足 §2 规范非降序（验 `prev <= next`，仅 `prev > next` 报乱序，确保重复 ID 与重叠时刻按 #1/#9 报错） | `NonCanonicalOrder { field }` |
| 12 | 两类版本均满足 `listing_date.is_none_or(|l| trading_date >= l)`；已知到期日 `E` 时不得开放，且 `trading_date_to <= Some(E.next_day())`、`effective_to <= Some(E 21:00+08:00)`，到期封口充要匹配：`(trading_date_to == Some(E.next_day())) == (effective_to == Some(E 21:00+08:00))` | `OutsideLifecycle { contract, kind }` |
| 13 | 每个合约均有规格；无手续费仅允许上市日已知且晚于 `last_fee_change_date` 的待观测合约，不能用 `Zero` 填补 | `MissingSpec { contract }` / `MissingFee { contract }` |

**生产侧追加校验**（需要检查点与证据，不交给离线 SDK）：无费率合约还须 `listing_date > checked_through` 且列入 `exceptions.without_observations`，到上市日须有对应官方记录并同步移除例外。核对上市前一晚的合法归属、结束时刻、非到期提前结束的证据、假设标签及 §4.3 的日历依据；禁止简单拿 `listing_date` 午夜比较瞬时下界。无法证明则整轮失败。单独的历史增补也须有实际费率版本才构成可查询的独立 archive。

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
    pub fn resolve_on(&self, symbol: impl AsRef<str>, date: TradingDate)
        -> Result<ContractHandle, FutureMetaError>;
    pub fn contract(&self, handle: ContractHandle) -> Result<&Contract, FutureMetaError>;
    pub fn contracts(&self) -> &[Contract];
    pub fn history_start(&self) -> TradingDate;
    pub fn last_fee_change_date(&self) -> TradingDate;
    pub fn history_start_instant(&self) -> Timestamp;
    pub fn generated_at(&self) -> Timestamp;

    // 日频 / 瞬时查询
    pub fn fee_on(&self, handle: ContractHandle, date: TradingDate) -> Result<&ContractFee, FutureMetaError>;
    pub fn fee_on_by_symbol(&self, symbol: impl AsRef<str>, date: TradingDate) -> Result<&ContractFee, FutureMetaError>;
    pub fn spec_at(&self, handle: ContractHandle, at: Timestamp) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_at_by_symbol(&self, symbol: impl AsRef<str>, at: Timestamp) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_on(&self, handle: ContractHandle, date: TradingDate) -> Result<&ContractSpec, FutureMetaError>;
    pub fn spec_on_by_symbol(&self, symbol: impl AsRef<str>, date: TradingDate) -> Result<&ContractSpec, FutureMetaError>;

    // 品种批量查询（Rust 2024 显式 + use<'a>，避免捕获 product 借用生命周期）
    pub fn fees_on<'a>(&'a self, product: &ProductSymbol, date: TradingDate)
        -> Result<impl Iterator<Item = (&'a Contract, &'a ContractFee)> + use<'a>, FutureMetaError>;

    // 高频回测热路径
    pub fn prepare_fees(&self, handles: impl IntoIterator<Item = ContractHandle>, date: TradingDate)
        -> Result<Vec<PreparedFee>, FutureMetaError>;
    pub fn cursors(&self, handles: impl IntoIterator<Item = ContractHandle>, start: Timestamp)
        -> Result<FeeCursors, FutureMetaError>;
}
```

**解析与查询**：

- `resolve` 在整个快照仅有一个身份时成功，即使已到期或尚未上市；同名多代返回 `AmbiguousContract`。`resolve_on` 选择指定交易日落在其生命周期内（按 `is_active_on(date)`）的身份，不要求该日有费率，已知代码但当日无身份覆盖返回 `NoVersionAt { contract_id: None, .. }`。两者都接受 `ContractSymbol` 的字符串视图，不再另设会把歧义抹成 `None` 的 `resolve_symbol`。跨年代回测按交割批次分别解析 handle；游标不会自动换身份。
- `fee_on_by_symbol`、`spec_on_by_symbol` 按 `resolve_on` 选身份；`spec_at_by_symbol` 直接按同名各代的规格时刻区间选择，不从时刻求交易日。已知代码但无身份或版本覆盖返回 `NoVersionAt`（已定位到单代时携带 `contract_id: Some(id)`，未命中任一代为 `None`）；同名的两个身份不允许命中同一时刻。handle 查询严格限定到其 ID，不跨代补值。
- Rust 侧删除 `fee_at`、`*_asof(&str)`、`TradingDayMeta`、`PreparedFeeBook` 与 `contract(&str)`（Python 侧 `contract(target: str | ContractHandle)` 保留便捷分发，见 §8.1）。有时间参数的查询先校验参数（`ParseSymbol`、`InvalidHandle`、`UnknownContract`、`UnknownProduct`），再检查 `BeforeHistory`，再匹配生命周期与区间。`resolve_on` 遵守同一下界。
- `fees_on` 直接返回合约与费率的借用对，无需调用方反查 ID。按 ID 升序，仅返回生命周期内有费率覆盖且状态非 `NotTrading` 的合约，保留 `Unknown` 与 DCE 月均价 `F` 合约。已知品种在下界内无匹配时返回空迭代器。`fee_on` 是单合约原始规则读取，不过滤状态。

**金额准备**：`PreparedFee`（`Copy + Clone + PartialEq + Debug`）是拥有型系数快照，字段私有。`lot_size() -> f64`；`open_amount`、`close_yesterday_amount`、`close_today_amount` 均接收 `(price: f64, lots: f64)` 返回 `f64`，`intraday_open_amount` 同参返回 `Option<f64>`。每手金额乘手数；万分比按 `price × lot_size × lots × rate / 10000` 计算；不代做交易端舍入。`intraday_open_fee = None` 才返回 `None`，已知零为 `Some(0.0)`。

`prepare_fees` 先按输入顺序校验所有 handle，再校验日期，最后按输入顺序匹配并编译；保留重复项，合法日期空输入返回空向量。每槽依次检查开仓、平昨、平今、日内开仓；任一已公布腿为 `Unknown`，即使调用方暂不用该腿，也按首个失败返回 `UnsupportedFeeRule`，不返回部分向量。需要查看局部已知值用 `fee_on`，需要槽位隔离用游标。

### 4.2 查询语义表

| 方法 | 参数粒度 | 匹配区间 | 下界比较 |
| --- | --- | --- | --- |
| `fee_on` / `fee_on_by_symbol` | `TradingDate` | `trading_date <= date < trading_date_to` | `date < history_start` |
| `spec_on` / `spec_on_by_symbol` | `TradingDate` | `trading_date <= date < trading_date_to` | `date < history_start` |
| `spec_at` / `spec_at_by_symbol` | `Timestamp` | `effective_from <= at < effective_to` | `at < history_start_instant` |
| `prepare_fees` | `TradingDate` | `fee_on(date)` × `spec_on(date).lot_size` | `date < history_start` |
| `FeeCursors` | `Timestamp` | fee 与 spec 均按 `[effective_from, effective_to)` 定位 | `at < history_start_instant` |

### 4.3 查询切换边界与纯日历索引约定（daemon 规则）

设 `D` 为适用交易日，`T` 为其前一交易日，均以批准交易日历为准；`weekday_neighbor(T, 1)` 表示 `T` 的下一工作日（周一至周四为次日、周五为下周一，与现行[准入逻辑](../../scripts/update_schedule.py)完全同源）。下表全部时刻使用固定 `+08:00`。`effective_from/to` 是**纯交易日历驱动的离线查询切换点**，既不是品种报价时段表，也不是公告发布时间或首次观测时间。`fee_on` 接受调用方提供的交易日；SDK 不识别休市日，不根据 `Timestamp` 推断交易日。休市时的 `spec_at` 或游标命中只代表区间覆盖，不能据此断言发生过交易。

| 场景 | 适用交易日 | 时刻边界 | 依据及限制 |
| --- | --- | --- | --- |
| 规格原件明确给出切换时刻与所属交易日 | 显式 `valid_from_trade_date` | 保留官方瞬间 | 须与该日唯一可用规格一致；不把日历日期直接当作所属交易日 |
| 按日生效且无工作日节假间隔（`weekday_neighbor(T, 1) == D`） | `D` | `T 21:00:00+08:00` | 统一盘后交易日索引约定（**不**以品种/疫情/首日做分支，不宣称无夜盘品种开夜盘；周五→周一取周五 21:00） |
| 按日生效且跨工作日休市（`weekday_neighbor(T, 1) < D`） | `D` | `D 00:00:00+08:00` | 节前无夜盘，避免在多日休市期间提前切到节后参数（如 `2026-09-30 -> 2026-10-08` 取 `10-08 00:00`，`2017-12-29 -> 2018-01-02` 取 `01-02 00:00`） |
| 已知到期日 `E` 的末版封口 | `E.next_day()`（公历日，不含） | `E 21:00:00+08:00`（不含） | fee/spec 同步封口，防止到期日晚间误命中；不是实际收盘时间。到期修订须联动两轴并保留假设标签 |

**生产约束与边界说明**：

1. **零品种夜盘证据负担，所有真实成交 tick 结果一致**：对无夜盘品种、2020 疫情停夜盘期间或无前夜的新上市合约，`(T 15:15, D 09:00)` 内无任何真实成交 tick，因此统一按 `weekday_neighbor(T, 1) == D` 决定 `T 21:00` 或 `D 00:00` 在全部真实交易 tick 上与“逐品种证明”完全等价，同时避免新增 9 年×92 品种夜盘元数据并保障现网 `GFEX.li` 与自动新品准入不中断。日度 fee 与无官方瞬间的 spec 共用同一公式，保证两轴自然对齐；若官方 spec 瞬间晚于该日 fee 起点导致无法完整覆盖，停止并审阅，不得倒填或推迟。
2. **夜盘集合竞价边界声明**：国内夜盘集合竞价为 `20:55–20:59`，在 `21:00:00` 连续竞价开始前 1 分钟；为与交易所官方 `21:00:00` 规格生效瞬间严格对齐（满足不变量 #10），按日切换统一定在 `21:00:00+08:00`，文档须明确告知集合竞价 tick 归属此界之前（如需查开盘前竞价费率请使用 `fee_on(handle, trading_day)`）。
3. **具体案例校验**：[准入逻辑](../../scripts/update_schedule.py)与[批准日历](../../config/update-calendar.json)中 `2026-09-30` 后首个交易日为 `2026-10-08`，因 `weekday_neighbor(09-30, 1) = 10-01 < 10-08`，自动落到 `2026-10-08T00:00:00+08:00`，不在节前切换；[首批 DCE 月均价合约](../official-rebuild.md)上市日为 `2025-10-29`、`T = 2025-10-28`，因 `weekday_neighbor(10-28, 1) == 10-29`，其 fee 自动落到 `2025-10-28T21:00:00+08:00`，与官方 spec 瞬间 `2025-10-28T21:00:00+08:00` 精确对齐，首发夜盘 `21:30` `FeeCursors` 与 `spec_at` 均正常命中（且不把 `effective_from` 宣称为费率公告发布时间）。
4. **多日补采与 Python 输入**：多日补采从有序 `[previous_through, ...batch.trading_days]` 定位各 `D` 的前一项 `T`（不得取上一份交易所快照）；仅当 `D` 属于本批次才这样查 `T`，更早的上市或补录边界须另有核准日历依据。Python 只传适用日与已知官方 spec 瞬间，不预填午夜。daemon 同时写入两轴，新版本开始点同时关闭连续前版；有证据的空档保留，不强行衔接。
5. **1.0 不支持同一交易日内出现两套可交易规格**：`spec_on` 返回该日唯一规格；`prepare_fees` 的乘数在该日所有真实 tick 上必须与游标相同。原件指向盘中切换、同日多次变更或不能证明整日唯一时，在接入阶段拒绝整批并转人工审阅，不回填至开盘也不推迟至次日。将来支持该场景需另行设计日频歧义与协议演进。
6. **`history_start_instant` 计算**：取 `history_start` 当日 **`00:00:00+08:00`** 与所有**起始交易日等于 `history_start`** 的 fee/spec 起点中的最早值（如 `2018-01-02` 跨元旦，全部首日版本为 `00:00:00+08:00`，故下界即 `2018-01-02T00:00:00+08:00`）。早年规格不会把可查询历史提前到上市年；`last_fee_change_date` 不是查询上界，越过已核验日期的区间命中不证明参数仍有效。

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

1. **构造 `cursors(handles, start)`**：按 §4.1 统一顺序先校验全部 `handles` 有效（非法句柄报 `InvalidHandle`），再校验 `start >= history_start_instant`（否则报 `BeforeHistory`）；允许空 `handles` 或重复句柄。某槽位在 `start` 尚未上市、处于空档或已到期时**构造仍成功**，该槽位记为 `NoVersion`，并将其首个 `effective_from > start` 计入 `next_change`（支持跨月多合约滚动回测）。
2. **槽位隔离**：每槽位缓存 `Prepared(PreparedFee) | NoVersion | UnsupportedRule { leg, spec }`。任一槽位遇空档、到期或 `FeeSpec::Unknown`（含 `intraday_open_fee = Some(Unknown)`）仅在访问该槽位的 `current`/`advance_and_get` 时返回 `NoVersionAt` 或 `UnsupportedFeeRule`（均携带 `contract_id`），不毒化其他槽位，也不破坏 `advance_to` 原子性。
3. **推进顺序**：`advance_and_get(slot, at)` 先验 `slot < self.len()`（越界直接报 `InvalidFeeSlot(slot)` 且不推进时间）；再验单调性 `at >= self.last`（倒退报 `NonMonotonicTimestamp { previous, requested }` 且不修改状态）。参数合法则先提交推进、再读槽位；此时槽位错误不回滚时间。`advance_to` 同样拒绝倒退。
4. **快路径与重建**：若 `self.next_change.is_none_or(|nc| at < nc)`，仅更新 `self.last = at` 后 O(1) 返回；若 `at >= nc`，对全部槽位分别按 fee/spec 的 `effective_from` 二分定位当前版本并重算系数，同时令 `next_change = min(所有槽位下一个 fee.effective_from、下一个 spec.effective_from、当前有效 fee.effective_to、当前有效 spec.effective_to 中严格大于 at 的最小值)`（无则 `None`）。
5. **动态错误时刻**：`NoVersionAt { contract_id: Some(id), symbol, when: TemporalQuery::Instant(self.last) }` 始终使用当前查询时刻 `self.last`。

## 5. 同步下载、并发 `Client` 与安全缓存

- **只公开同步接口**：crate 删除全部公开 `async fn` 和直接 `tokio` 依赖（含 `[dev-dependencies]`），首选方案移除 `reqwest`。async 调用方通过 `tokio::task::spawn_blocking` 封装，文档给示例。
- **HTTP 客户端（`download` feature）**：选用 **`ureq 3.x`** 同步客户端，锁定 `rustls` + **`ring`** 加密后端（禁用 `aws-lc-rs`，避免 CMake/NASM 破坏 `manylinux 2_28` aarch64 与 Windows wheel 构建）。在实现下载模块前须完成一次最小实验并记录结果：
  1. GitHub Release 资产 302 重定向链与重定向次数；
  2. rustls 证书源（`webpki-roots` / `platform-verifier`）；
  3. `HTTPS_PROXY` / `NO_PROXY`（`Proxy::try_from_env()`）；
  4. 全局超时语义、独立的 manifest 与压缩包大小上限；先检查 `size` 合法且不超过预算，再安全计算 `size + 1` 做有界读取并要求实际长度严格相等；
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

#[derive(Debug)] // Send + Sync（外部用 Arc<Client> 共享，不实现 Clone）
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
- **刷新事务与校验错误映射**：先校验 manifest（包括同 SHA 的响应），再比较内容。仅有上次成功请求的 validator 才能接受 304，首次 304 报错。304 或同 SHA 不碰磁盘、不换快照或 token，可更新已验证的 ETag。新 SHA 依次完成长度、散列、解码、归档/manifest 一致性和缓存提交，最后一起提交快照、SHA、ETag；失败三者均不变。旧快照和其游标仍可独立使用。`refresh` 返回的是内容是否切换，不是核验日期是否变化。
  - 错误映射：`manifest.schema_version != 5` → `UnsupportedSchemaVersion`；JSON 非法、SHA 非 64 位小写 hex、`size == 0` 或超上限、镜像列表空或非 `http`/`https`、或归档与 manifest 的 `generated_at`（按 `Timestamp` 瞬间）/ `history_start` / `last_fee_change_date` 不一致 → `InvalidManifest`；下载长度不等于 `manifest.size` 或 SHA-256 不符 → `ChecksumMismatch`；网络/超时/非预期状态码/`Duration::ZERO` → `Download`；字节损坏 → `CorruptArchive`。任一镜像一旦 SHA-256 匹配但后续解码或归档/manifest 一致性失败，立即中止报错、不再重试其他镜像。
- **内容寻址缓存**：`<sha256>.fmeta.zst`，只允许规范 SHA 文件名。读时直接处理 `NotFound`，命中须核对长度、SHA 与解码；损坏时重新下载并修复，不因同名文件存在就视为成功。先在同目录排他创建唯一临时文件 `<sha256>.<pid>.<seq>.tmp`，再原子安装。并发写入目标已存在时（含 Windows `AlreadyExists`）重新验证胜出文件，合法才复用；无法安全替换坏文件则报错，保留旧快照，允许重试。网络、下载与解码均不占用快照写锁。
- **跨进程协调与回收（MSRV = Rust 1.89）**：在 `unsafe_code = "forbid"` 且不新增外部锁 crate 的前提下，工作区声明 `rust-version = "1.89"`，使用标准库 `std::fs::File::try_lock` 对专用缓存子目录下的 `.cache.lock` 做非阻塞目录级协调，并维护原子写入的 `.registry.json`（记录已登记的 `{ sha256, last_used_unix_secs }`）。默认只管理 SDK 专用缓存子目录，不遍历删除用户文件。读者持有已打开文件或已读入内存的内容，遇并发回收导致未命中可重新下载。成功安装后保留本次包与最近一次其他成功包；只清理 `.registry.json` 已登记的旧包，以及在目录锁下对临时文件本身 `try_lock` 成功（确认无活跃写入者）的遗留 `.tmp` 文件。无法获取锁或 `.registry.json` 损坏/缺失时跳过回收并在下次安装时重建登记表；回收失败不回滚已成功的刷新。验证多进程并发、写入中断、损坏同名缓存、磁盘失败与 Windows 行为。

## 6. 错误类型

单一顶层 `FutureMetaError`（`#[non_exhaustive]` + `thiserror`），所有业务与校验载荷类型化，第三方依赖错误（`ureq`/`reqwest`、`serde_json`、`bincode`、`zstd`）一律装箱为 `#[source]` 不进入公开签名：

```rust
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum FutureMetaError {
    ParseSymbol(#[from] ParseSymbolError),
    UnknownContract(ContractSymbol),
    AmbiguousContract { symbol: ContractSymbol },
    InvalidHandle,
    InvalidFeeSlot(usize),
    UnknownProduct(ProductSymbol),
    NoVersionAt {
        contract_id: Option<ContractId>,
        symbol: ContractSymbol,
        when: TemporalQuery,
    },
    BeforeHistory {
        requested: TemporalQuery,
        history_start: TradingDate,
        history_start_instant: Timestamp,
    },
    NonMonotonicTimestamp { previous: Timestamp, requested: Timestamp },
    UnsupportedFeeRule {
        contract_id: ContractId,
        symbol: ContractSymbol,
        leg: FeeLeg,
        spec: FeeSpec,
    },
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
    ConflictingIdentity { symbol: ContractSymbol },
    UnknownContractId(ContractId),
    InvalidLifecycle { contract: ContractId },
    InvalidNumber { contract: ContractId, field: &'static str },
    NonCanonicalFeeSpec { contract: ContractId, leg: FeeLeg },
    SubsecondTimestamp { contract: Option<ContractId>, field: &'static str },
    InvalidHistoryRange,
    InvalidHistoryStartInstant,
    InvalidVersionRange { contract: ContractId, kind: VersionKind },
    OverlappingVersions { contract: ContractId, kind: VersionKind },
    MissingSpecCoverage { contract: ContractId },
    NonCanonicalOrder { field: &'static str },
    OutsideLifecycle { contract: ContractId, kind: VersionKind },
    MissingSpec { contract: ContractId },
    MissingFee { contract: ContractId },
}
```

- 删除 `AsOfError` 别名；`NoVersionAt` 与 `UnsupportedFeeRule` 同时携带 `ContractId`（后者非可选，前者在未定位到单代时为 `None`）与 `ContractSymbol`，避免同名跨代回测无法分辨出错批次；`InvalidManifest`、`ChecksumMismatch`、`Download` 同受 `#[cfg(feature = "download")]` 门控。

## 7. 瘦身与依赖精简

1. **删除 6 个 archive 冗余/死字段**：
   - `Contract.lot_size` / `Contract.tick_size`（归位至 `ContractSpec`，`tick_value()` 仅保留在 `ContractSpec`）；
   - `Contract.active`（替换为 `Contract::is_active_on(date)`，避免到期日触发无业务变化的 archive 重发）；
   - `ContractFee.rule_hash`（daemon SQLite 与 `hash.rs` 保留，`export.rs` 停止导出）；
   - `ContractFee.is_main_contract`（生产硬编码 `false`，同步清理 `archive_update.rs::equal_state` 与 fixture）；
   - `ContractFee.source_updated_at`（`official_history.rs` 与 `shfe/dce/czce/ine/gfex.rs` 的 `AllowedRow` 内部保留，`export.rs` 停止导出）。
2. **依赖树最小化（`crates/future-meta/Cargo.toml`）**：
   - `sha2`、`serde_json` 移入 `download` optional feature；删除 `hex`（使用标准格式化）；删除 `tokio`（含 `[dev-dependencies]`），按 §5 选型结果决定是否仅在 `download` 下保留 `reqwest::blocking`（工作区仍为 daemon 保留 `reqwest`）。
   - 纯离线默认构建仅保留 **5 个直接依赖**：`bincode`、`serde`、`thiserror`、`time`（仅启用 `formatting`/`parsing`，`time` 为私有实现且 `Rfc3339` 已在其中，无需 `serde-well-known`）、`zstd`。工作区声明 `rust-version = "1.89"`（支持标准库 `File::try_lock`）。
3. **清理死模块与旧示例**：
   - 删除 `crates/future-meta/src/fee.rs`（0 调用）、`examples/archive_storage_trial.rs`、`examples/archive_upgrade.rs`、`examples/inspect_archive.rs`；仅保留更新后的 `examples/online_smoke.rs` 与 `examples/perf_smoke.rs`。
   - `crates/future-meta/src` 收敛为 8 个聚焦文件：`lib.rs`、`time.rs`、`symbol.rs`、`model.rs`、`wire.rs`、`query.rs`、`error.rs`、`download.rs`（feature-gated）。
4. **内部去重**：`query.rs` 用私有 `TimedVersion` trait 统一 `ContractFee` 与 `ContractSpec` 的日期/时刻二分查找；`FeeCursors` 直接复用 `FutureMeta` 索引。

## 8. Python 绑定（PyO3 0.29 + `abi3-py310`）

- **去 tokio 与释放 GIL**：删除全局 tokio runtime 及 `crates/future-meta-py/Cargo.toml` 的 `tokio`/`serde_json` 依赖；阻塞下载、刷新与文件解码统一使用 PyO3 0.29 的 **`py.detach(...)`**。
- **`abi3-py310` 与 Python 3.10 兼容实现**：
  - `abi3-py310` 下不依赖 PyDateTime C-API，绑定层在初始化时缓存 Python `datetime.date`、`datetime.datetime`、`datetime.timezone` 对象，通过 `isinstance` 与构造调用完成转换；
  - 领域结构体在 `future-meta-py` 保留薄包装类型并手写必要 `#[getter]`（避免对外部 crate 与 `TradingDate`/`Timestamp` 直接套 `#[pyclass(get_all)]` 导致编译失败），删除冗余 `to_dict()` 样板；
  - 枚举定义在纯 Python 模块（先于 `_native` 加载，避免 PyO3 `#[pyclass]` 无法继承 `enum.Enum`），采用 Python 3.10 兼容的 `class Exchange/TradingStatus/FeeKind(str, enum.Enum)`，并显式覆写 `def __str__(self) -> str: return self.value`（确保 Python 3.11–3.14 中 `f"{Exchange.SHFE}"` 保持 `"SHFE"` 而非 `"Exchange.SHFE"`）；`_native` 侧通过 `PyOnceLock` 缓存枚举单例。
  - `FutureMetaError` 定义为纯 Python `Exception` 子类（由 `_native` 实例化并返回），以确保在 PyO3 0.29 + `abi3-py310` 下完整支持只读 `@property` 结构化载荷属性。
- **直接包装拥有型 `FeeCursors`**：Rust 侧 `FeeCursors` 已为 `'static`，Python 直接封装单字段 `struct FeeCursors(rust::FeeCursors)`，彻底消除 0.9 重复实现状态机的问题。
- **时区与类型分发矩阵**（所有返回 `datetime` 均带固定 `UTC+08:00` = `datetime.timezone(datetime.timedelta(hours=8))`；naive `datetime` 按固定 `UTC+08:00` 解释，不走 `ZoneInfo("Asia/Shanghai")` 以避开 1986–1991 夏令时与 Windows `tzdata` 依赖）：

| Python 方法 | `str` 输入 | `datetime.date`（非 `datetime`） | `datetime.datetime`（须先于 `date` 判别） |
| --- | --- | --- | --- |
| `resolve_on(symbol, date)` / `fee_on(target, date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`**（提示传入行情源交易日，禁止 `.date()`） |
| `fees_on(product, date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`** |
| `prepare_fees(handles, date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`** |
| `Contract.is_active_on(date)` | `YYYY-MM-DD` → `TradingDate` | 直接转 `TradingDate` | **抛 `TypeError`** |
| `spec(target, when)` | `YYYY-MM-DD` → `spec_on`；带偏移 RFC 3339 → `spec_at`；无偏移时刻串抛 `ValueError` | 走 `spec_on` | 走 `spec_at`（naive 按 `+08:00`，aware 按自身偏移换算） |
| `cursors(handles, start)` / `advance_*` | 带偏移 RFC 3339 → `Timestamp` | **抛 `TypeError`** | 转 `Timestamp`（同上）；`cursors` 的 `start` 与 `advance_*` 均接受有符号 64 位 `int`（Unix 纳秒，拒 `bool`） |

### 8.1 Python 公开契约（目标 `.pyi`）

以下非下划线名称构成 `__all__`（不含导入项）。只读属性在下表列全，正式桩使用 `@property`，不暴露记录构造器。`str` 目标按 §4 消歧，handle 必须属于当前快照；`contract` 的字符串目标等价于不带日期的 `resolve`，需要消歧时传 `resolve_on` 的结果。

```python
import datetime as _dt
from enum import Enum as _Enum
from os import PathLike as _PathLike
from typing import Sequence as _Sequence

SCHEMA_VERSION: int
_Day = str | _dt.date
_Instant = str | _dt.datetime
_Path = str | _PathLike[str]

class Exchange(str, _Enum):
    SHFE = "SHFE"
    INE = "INE"
    DCE = "DCE"
    CZCE = "CZCE"
    GFEX = "GFEX"
    CFFEX = "CFFEX"
    def __str__(self) -> str: ...

class TradingStatus(str, _Enum):
    TRADING = "Trading"
    NOT_TRADING = "NotTrading"
    UNKNOWN = "Unknown"
    def __str__(self) -> str: ...

class FeeKind(str, _Enum):
    CNY_PER_LOT = "CnyPerLot"
    TURNOVER_RATE_PER_TEN_THOUSAND = "TurnoverRatePerTenThousand"
    ZERO = "Zero"
    UNKNOWN = "Unknown"
    def __str__(self) -> str: ...

class FutureMetaError(Exception): ...
class FeeSpec: ...
class ContractSpec: ...
class ContractFee: ...
class ContractHandle: ...
_Target = str | ContractHandle

class Contract:
    def is_active_on(self, date: _Day) -> bool: ...

class PreparedFee:
    def open_amount(self, price: float, lots: float) -> float: ...
    def close_yesterday_amount(self, price: float, lots: float) -> float: ...
    def close_today_amount(self, price: float, lots: float) -> float: ...
    def intraday_open_amount(self, price: float, lots: float) -> float | None: ...

class FeeCursors:
    def __len__(self) -> int: ...
    def current(self, slot: int) -> PreparedFee: ...
    def advance_to(self, at: _Instant | int) -> None: ...
    def advance_and_get(self, slot: int, at: _Instant | int) -> PreparedFee: ...
    def next_change(self) -> _dt.datetime | None: ...
    def next_change_unix_nanos(self) -> int | None: ...

class FutureMeta:
    @staticmethod
    def from_encoded_bytes(data: bytes) -> FutureMeta: ...
    @staticmethod
    def from_encoded_file(path: _Path) -> FutureMeta: ...
    def resolve(self, symbol: str) -> ContractHandle: ...
    def resolve_on(self, symbol: str, date: _Day) -> ContractHandle: ...
    def contract(self, target: _Target) -> Contract: ...
    def contracts(self) -> list[Contract]: ...
    def fee_on(self, target: _Target, date: _Day) -> ContractFee: ...
    # 注意：datetime 为 date 子类，静态联合写作 _Day 避免 pyright 冗余联合警告；运行时按 §8 矩阵先判 datetime 再判 date
    def spec(self, target: _Target, when: _Day) -> ContractSpec: ...
    def fees_on(self, product: str, date: _Day) -> list[tuple[Contract, ContractFee]]: ...
    def prepare_fees(self, handles: _Sequence[ContractHandle], date: _Day) -> list[PreparedFee]: ...
    def cursors(self, handles: _Sequence[ContractHandle], start: _Instant | int) -> FeeCursors: ...

class DownloadConfig:
    def __init__(self, *, manifest_url: str | None = ..., cache_dir: _Path | None = ...,
                 timeout_seconds: float | None = ...) -> None: ...

class Client:
    @staticmethod
    def load(config: DownloadConfig | None = ...) -> Client: ...
    def snapshot(self) -> FutureMeta: ...
    def refresh(self) -> bool: ...

def load(config: DownloadConfig | None = ...) -> FutureMeta: ...
def parse_contract_symbol(raw: str) -> tuple[Exchange, str]: ...
def product_symbol(raw: str) -> str: ...
```

| 类型 | 只读属性、值契约及含义 |
| --- | --- |
| `FutureMeta` | `history_start`, `last_fee_change_date`: `date`；`history_start_instant`: `datetime`；`generated_at`: `datetime`（固定 `+08:00` 微秒便捷视图）；`generated_at_unix_nanos`: `int`（无损原始纳秒） |
| `ContractHandle` / `Contract` | handle（`frozen, eq, hash`，`==` 异类型返回 `False`）的 `contract_id: int`；合约（`frozen, eq, __repr__`）的 `id: int`, `symbol: str`, `product: str`（如 `"DCE.l"`）, `listing_date`, `expiry_date`: `date` 或 `None` |
| `ContractSpec`、`ContractFee` 共有 | 均 `frozen, eq, __repr__`；`contract_id: int`, `trading_date: date`, `trading_date_to: date` 或 `None`, `effective_from: datetime`, `effective_to: datetime` 或 `None` |
| `ContractSpec` | `lot_size`, `tick_size`, `tick_value`: `float` |
| `ContractFee` | `buy_margin_rate`, `sell_margin_rate`: `float` 或 `None`；`open_fee`, `close_yesterday_fee`, `close_today_fee`: `FeeSpec`；`intraday_open_fee`: `FeeSpec` 或 `None`；`trading_status: TradingStatus` |
| `FeeSpec` | `frozen, eq, __repr__`；`kind: FeeKind`, `value`: `float` 或 `None`（零为 `0.0`，未知为 `None`），`raw_text`: `str` 或 `None` |
| `PreparedFee` | `frozen, eq, __repr__`；`lot_size: float` |
| `DownloadConfig` | `frozen, eq, __repr__`；`manifest_url: str`, `cache_dir: str`, `timeout_seconds: float`，返回实际配置；默认与 Rust 一致，超时须有限且大于零 |
| `FutureMetaError` | `code: str`, `subcode: str | None`, `non_contract_kind: str | None`, `contract_id: int | None`, `symbol: str | None`, `leg: str | None`；无对应载荷时为 `None` |

### 8.2 行为、值契约与异常矩阵

- `parse_contract_symbol("DCE.l2611F")` 返回 `(Exchange.DCE, "l2611F")`，不丢后缀或推断交割年代；`product_symbol("DCE.l2611F")` 返回 `"DCE.l"`（可直接传给 `fees_on`，亦可通过 `contract.product` 读取）。`fees_on` 按 Rust 顺序物化为列表。记录和 `PreparedFee` 在原游标继续推进、旧客户端刷新或被释放后仍可读取原值；不能向 Python 暴露可失效的 Rust 借用。`next_change()` 与 `next_change_unix_nanos()` 返回相同整秒业务边界（纳秒热循环优先用 `next_change_unix_nanos()`，不经浮点转换）；`cursors` 的 `start` 与 `advance_*` 均接受有符号 64 位 Unix 纳秒整数，先拦截 `bool` 抛 `TypeError`，越界 `i64` 拦截 PyO3 默认 `OverflowError` 转为 `ValueError`。
- **异常边界与优先级**：
  1. **参数类型错误 → `TypeError`**：包含 `bool` 传给 `timeout_seconds`/`start`/`advance_*`、`datetime` 传给 `_Day` 参数（含 `Contract.is_active_on`）、`date`（非 `datetime`）传给 `cursors`/`advance_*`、`handles` 非句柄序列等；
  2. **Python 侧范围/格式错 → `ValueError`**：超 `i64` 纳秒、负槽位、`timeout_seconds` 非有限/`<= 0`/超出 `Duration` 上限、`spec`/`cursors` 收到无时区偏移的时刻字符串；
  3. **绑定校验顺序对齐 Rust §4.1**：先校验 `symbol`/`handle`/`product`，再解析日期/时刻字符串；非法日期或 RFC 3339 语法串（如 `"2026-02-30"`、`"2026-06-10T25:00:00+08:00"`）交由 Rust `TradingDate::parse`/`Timestamp::parse` 统一抛 `FutureMetaError(code="INVALID_TRADING_DATE" | "INVALID_TIMESTAMP")`；
  4. **全部 19 个 Rust 顶层错误码与载荷矩阵**（调用方严格按 `code`/`subcode` 分支，不得解析错误文本）：

| `code`（全 19 项） | `subcode` | 填充载荷（其余为 `None`） |
| --- | --- | --- |
| `PARSE_SYMBOL` | `EMPTY` / `UNKNOWN_EXCHANGE` / `NOT_CONCRETE_CONTRACT` / `MALFORMED` | `NOT_CONCRETE_CONTRACT` 填 `non_contract_kind`（`MAIN_CONTINUOUS`/`INDEX`/`OPTION`/`SPREAD`）与 `symbol`（原始串） |
| `UNKNOWN_CONTRACT` / `AMBIGUOUS_CONTRACT` | `None` | `symbol` |
| `UNKNOWN_PRODUCT` | `None` | `symbol`（品种串，如 `"SHFE.cu"`） |
| `NO_VERSION_AT` | `None` | `contract_id`（已定代为 `int`，未命中任一代为 `None`）、`symbol` |
| `UNSUPPORTED_FEE_RULE` | `None` | `contract_id`、`symbol`、`leg`（`OPEN`/`CLOSE_YESTERDAY`/`CLOSE_TODAY`/`INTRADAY_OPEN`） |
| `INVALID_ARCHIVE` | `InvalidArchiveError` 大写下划线子变体名（如 `MISSING_SPEC_COVERAGE`、`NON_CANONICAL_ORDER`） | 有 `contract` 字段的子变体填 `contract_id` |
| `INVALID_HANDLE` / `INVALID_FEE_SLOT` / `BEFORE_HISTORY` / `NON_MONOTONIC_TIMESTAMP` / `CORRUPT_ARCHIVE` / `UNSUPPORTED_SCHEMA_VERSION` / `INVALID_TIMESTAMP` / `INVALID_TRADING_DATE` / `INVALID_MANIFEST` / `CHECKSUM_MISMATCH` / `DOWNLOAD` / `IO` | `None` | 均为 `None` |

- 删除 `encode_archive_json`、`sha256_hex`、`TradingDayMeta`、`PreparedFeeBook` 等公开入口。`tests/test_python_bindings.py` 由 daemon/测试辅助生成 v5 fixture，对照桩、运行时导出、错误码与同一 Rust 样本逐项验收，不在生产包内保留测试编码器。

## 9. 0.9 → 1.0 迁移速查表

| 0.9.x 写法 | 1.0 替代写法 |
| --- | --- |
| `load_or_fetch(cfg).await` / `DownloadClient::load(cfg).await` | `load(cfg)` / `Client::load(cfg)`（全同步；async 环境用 `spawn_blocking`） |
| `client.meta()` | `client.snapshot()` |
| `meta.contract_fee_on(sym, d)` / `contract_fee_for_handle_on(h, d)` | `meta.fee_on_by_symbol(sym, d)` / `meta.fee_on(h, d)` |
| `meta.contract_fee_asof(sym, s)` / `contract_fee_at(sym, t)` | 按行情源交易日改用 `fee_on*`；tick 流改用 `cursors` |
| `meta.contract_spec_on(sym, d)` / `contract_spec_for_handle_at(h, t)` | `meta.spec_on_by_symbol(sym, d)` / `meta.spec_at(h, t)` |
| `meta.underlying_fees_on(prod, d)` | `meta.fees_on(&ProductSymbol::parse(prod)?, d)`，迭代项改为 `(contract, fee)` |
| `meta.for_trading_day(d)?.prepare_fee_book(hs)` | `meta.prepare_fees(hs, d)` |
| `meta.prepare_fee_cursors(hs, d, ns)` / `advance_to(d, ns)` | `meta.cursors(hs, Timestamp::from_unix_nanos(ns))` / `advance_to(ts)` |
| `meta.resolve_contract(sym)` | `meta.resolve(sym)`；要指定交割批次时用 `meta.resolve_on(sym, d)` |
| `meta.contract(sym)` | Rust：代码唯一时 `meta.contract(meta.resolve(sym)?)`，跨年代用 `resolve_on(sym, d)`；Python：`meta.contract(target)` 保留便捷分发 |
| `archive.history_end`（v4 元数据） | `meta.last_fee_change_date()`；核验截止日另读同版本检查点 |
| Python `load_file` / `from_compressed_bytes` | `FutureMeta.from_encoded_file` / `FutureMeta.from_encoded_bytes` |
| Python `contract_fee_on` / `contract_spec_asof` | `fee_on(target, date)` / `spec(target, when)`；错误分支用 `exc.code` / `exc.subcode` |
| Python `cursors.len()` / `cursors.is_empty()` | `len(cursors)` / `not cursors` |
| `contract.active` / `contract.lot_size` / `contract.tick_size` | `contract.is_active_on(d)` / `meta.spec_on(h, d)?.lot_size` & `tick_size` |
| `FeeSpec { kind, value, raw_text }` | `FeeSpec::CnyPerLot { amount }` / `TurnoverRatePerTenThousand { rate }` / `Zero` / `Unknown { raw_text }` |
| `AsOfError` | `FutureMetaError` |
| `derive_underlying_symbol(s)` | Rust：`ContractSymbol::parse(s)?.product()`；Python：`product_symbol(s)` 或 `contract.product` |

## 10. 实施顺序、Schema 4→5 迁移与切流门禁

以下是后续工作计划，**不是已完成的迁移或发布记录**。在阶段 0、1 通过前，不冻结 SDK、不改生产读取路径。离线演练、SDK 发布、数据发布和实际日更分别验收；任何阶段都不得越过官方访问窗口或以旧观测补新交易日。

### 10.1 阶段 0：前置解耦、锁定输入与领域边界

**实盘日历与撞号前置窗口（须先于阶段 7 独立完成）**：

1. **2027 准入日历（`2027-01-01` 硬前置）**：先合入经官方核验的 2027 休市日历到 `config/update-calendar.json`，避免跨年停更。
2. **`update-state.json` `exceptions` 键升级（独立前置 PR，先于 Schema 5 切流落盘）**：现网 `exceptions.assumed_expiry`（538 条，含 231 条 CZCE、0 条 `*801`）与 `exceptions.without_observations`（8 条）均以裸 `symbol` 字符串为键，当前每条唯一对应既有合约及其 `listing_date`。由于新上市合约在 Python `collect_interval` 阶段尚无 Rust 分配的 `ContractId`，统一采用 **`"{symbol}@{listing_date}"`**（`YYYY-MM-DD`，如 `"CZCE.ZC801@2027-01-11"`、`"CFFEX.IC2702@2026-12-21"`）作为稳定跨年代键：`assumed_expiry` 为 `dict[str, str]`（`symbol@listing_date -> assumption_key`），`without_observations` 为 `list[str]`（`symbol@listing_date`），并将 `update-state.json` 的 `schema` 升为 **`2`**（由 `data_branch.py` 机械校验键格式 `EXCHANGE.local@YYYY-MM-DD`；同步更新 `incremental_inputs.py`、`migrate_archive_state.py` 及相关单测）。在阶段 7 之前单独合入并经生产验证落盘，将状态结构升版与 Schema 5 切流彻底解耦，确保阶段 7 切流真正做到零改写 `exceptions` 且在 `2027-01-11` 新一代 `CZCE.*801` 上市时不继承旧假设。
3. **排期目标与超期兜底**：目标在 **`2027-01-09`~`10` 周末**（`2027-01-11` `CZCE.ZC801` 撞号前 1 天）前完成 Schema 5 切流；若门禁未就绪导致延期，**不在 Schema 4 上发一次性 `0.10.0` 补丁、不降低门禁、不截断历史**——自 `2027-01-11` 起暂停 v4 线上日更（必要时本地留存官方原件），待切流完成后按顺序一次性补齐缺失交易日。在全部门禁通过前提下，允许先以 **`v0.10.0`**（Schema 5）完成真实切流、日更与实战试运行，再零切流升至 **`v1.0.0`**。

从 `data` 分支同一 commit 读取 manifest 与状态，核对六所 `checked_through`、当前/上一版 Release、例外和来源绑定，下载不可变附件并验证长度与 SHA。记录代码、规则、日历、输入数据及状态的版本。核定同名身份规则、§4.3 纯日历切换规则、盘中变更的拒绝条件与假设标签。不用本地 SQLite、旧原件包或任意历史快照替代发布基线。

**已审查的固定样本，不是永久生产计数**：schema 4，`generated_at = 2026-12-10T10:50:43.459459+00:00`，272,579 字节，SHA-256 `ff71c90be31cf51caf5e0d35bd24b7abcb2219dc42094679629edb00bf95c6a2`。基于已校验附件的 `inspect-archive` 输出，按 ID 分组、组内按 `valid_from` 排序后统计版本，原始相邻逆序数在排序前统计：

| 项目 | 固定样本结果 | 处理要求 |
| --- | --- | --- |
| 合约 / fee / spec | 7,177 / 57,440 / 7,588 | 身份不丢失；仅明确白名单允许改变版本数 |
| fee 末版开放、已知到期且 spec 有对应到期封口 | 880 | 两轴封口；例如 ID 108 `CFFEX.IC2612` 到期日为 2026-12-18 |
| 非规范零费率 | 22,921（按手 13,837，按万分比 9,084） | 按费率腿统计，以实际输入重新计算，不把计数写死在日更中 |
| fee 数组合约 ID 相邻降序 | 45 处 | 显式规范化，不能用数组位置作为业务身份 |
| 21:00 规格边界 | 61 条：DCE 53、SHFE 8 | 2019-12-09、2021-10-29、2025-10-28、2026-04-09 分别 8、24、9、20 条；其中 9 条是首批 F 合约初始规格 |
| 2023-04-02 SHFE 非交易周日同值分裂 | 143 处 | 按合约逐条核实、限定白名单合并（因 `2023-04-02` 为非交易周日异常）；另存 **158 处正常交易日同值规格分裂**（分布于 `2018-04-27` INE.sc 等 8 个交易日）原样保留，不并入白名单 |
| 历史起点前规格 | 490 条、67 个不同起点 | 区分记录数与去重边界数 |
| 历史起点后从午夜开始的首版 | fee 6,672、spec 6,671 | 不存在前版本，不能仅为首批 F 合约做特殊处理 |
| 待上市且无 fee 的 CFFEX 合约 | 8 个 | 对照 `exceptions.without_observations`，不得生成零费率 |

切流时重扫实际基线：固定样本数字只做回归对照。基线变化必须重新生成差异集、核准例外并重跑验证；不得放宽白名单来匹配新总数。重点核对同名多代模拟样本（`CZCE.SR801` 2018/2028）、跨工作日休市边界（`2026-09-30 -> 2026-10-08`、`2017-12-29 -> 2018-01-02`）与首批 `DCE.*F` 对齐；缺少交易日历证据时停在本阶段，不以推测填表。

### 10.2 阶段 1：先做独立离线迁移原型

仅用临时 daemon 桥与隔离输出目录验证目标模型。原型不发布、不访问交易所、不改动输入或检查点。先验证完整历史能否转换，再投入正式 SDK 开发。

#### 转码顺序

1. **保留身份和来源**。保留原 ID、规范 symbol（含大写 `F`）、生命周期、未知值与全部证据绑定。按 ID 和版本起点建立工作序列，不把 symbol 当作永久主键。保留源 `generated_at` 的微秒精度，以无损纳秒编码，不用迁移执行时间冒充业务更新时间。
2. **先处理到期封口**。逐合约分别检查 fee/spec 末版。已知 `E` 且末版 `valid_to` 为 `None` 或恰为 `E.next_day() 00:00+08:00` 时，统一设 `trading_date_to = E.next_day()`、`effective_to = E 21:00+08:00`，不纳入普通交易日映射。其他截止值不得自动延长或截短，须有逐项审阅依据；未知到期不凭邻近合约补齐。保留 `exceptions.assumed_expiry` 与对应假设原文绑定，不能把推算值变成官方确认。
3. **只合并批准的非交易周日冗余分裂**。对 `2023-04-02`（周日）的 143 处 SHFE 规格，逐条核对 ID、相邻区间严格衔接、`lot_size` 和 `tick_size` 相等，保留原首尾，验证集合而非只验数量。该样本转换后应有 7,445 条规格、57,440 条费率；其余 158 处正常交易日同值规格分裂及其他版本均不得新增、删除或合并。
4. **规范值**。已知单位的正负零统一为 `FeeSpec::Zero`，只舍弃已知单位的 `raw_text` 和 §7 明列的字段。未公布与 `Unknown` 分别保留；未知原文、非零数值、费率单位、保证金、交易状态不可变化。
5. **映射其余边界**。按 §4.3 处理起止两侧；连续变更使用同一个映射结果关闭前版并打开后版，已有空档则分别核对两侧，不跨缺口填充。官方明确瞬间按原值和明确适用交易日转换，不一律取次一交易日。先处理首版、历史下界和到期例外，再计算 `history_start_instant`。显式规范排序、执行 §3.4 校验和 v5 编解码往返；任何未解释差异均失败。

#### 边界证据与可复现性

临时 `config/migration-boundaries.json` 按**版本种类、原始边界及方向**定位（遵循 §4.3 纯交易日历公式，不再要求按品种×时期证明夜盘），记录适用交易日 `D`、前交易日 `T`、切换时刻（`weekday_neighbor(T, 1) == D` 为 `T 21:00+08:00`，跨工作日休市为 `D 00:00+08:00`，或官方原瞬间）、依据类型（官方瞬间、常规盘后索引或跨节假日期索引）、跳过的工作日及休市依据、来源标识与 SHA。精确覆盖全部需映射的起止边界；已单独处理的到期封口与白名单另列审计，不混入普通边界表。

- 历史起点前的初始规格按已批准上市/生效日及对应交易日历映射；不要求 2016–2017 本地日度参数原件，也不能用历史下界覆盖其原始起点。
- 2018-01-02 至 2026-10-30 的交易日在场证明可取任一当日活跃国内期货交易所的官方日度原件（六所共享证监会交易日历）；2017-12-29 可取官方日历或休市公告。相邻性须覆盖中间所有非交易工作日。
- 2026-10-30 后已完成日更的日期核对批准日历及检查点；待上市合约按已核准日历与批次规则处理，不宣称未来已观测。年份缺失不得使用生命周期假期假设代替。第三方日历仅用于发现分歧，不作为官方证据。
- 本地保留证据与迁移报告；CI 只校验小型映射、来源绑定、覆盖、顺序、冲突及与批准日历的一致性，不上传原件或完整逐日观测，不把迁移表放入长期检查点。

#### 等价性门禁

对 `history_start` 至六所共同 `checked_through` 的每个已核准交易日、每个合约，按 ID 比较查询命中、缺失类别、三腿及日内费率、保证金、状态、乘数和最小变动价位。先把两端投影到同一业务语义，再核对规范化、白名单合并、21:00 归属及到期差异。对迁移后的每条边界 `B` 另用独立证据表生成预期，不用被测映射函数生成答案。

| 边界 | `B - 1 ns` | `B` 与 `B + 1 ns` |
| --- | --- | --- |
| 全局历史下界 | `BeforeHistory` | 按各自版本覆盖，未覆盖报 `NoVersionAt` |
| 首次出现 | `NoVersionAt` | 首版本 |
| 连续变更 | 前版 | 后版 |
| 进入空档 / 到期 | 末个有效版本 | `NoVersionAt` |
| 空档结束 | `NoVersionAt` | 恢复版本 |

全局下界优先；早于下界的探针按 `BeforeHistory` 验证，历史前规格另核对归档本身。按真实情形补充周五夜盘、周六凌晨、无夜盘、节前至节后、首批 F 合约、到期日白天与 21:30 的业务探针。盘中变更用拒绝样本验收。日期查询用实际交易日，不能用日历日替换夜盘所属交易日。**未批准差异必须为零**，并输出逐项差异及预期原因。

### 10.3 阶段 2–4：正式接口、性能与跨语言验证

1. **阶段 2：模型和 wire**。实施 §2–3 与 §6；覆盖 13 项不变量的正反例、非规范序拒绝与显式排序往返、微秒生成时间、非整秒业务边界拒绝、固定协议样本、越界和损坏输入。外部 crate 编译样例验证构造、匹配与公开签名；不把私有依赖引入公开类型。
2. **阶段 3：查询和游标**。验证同名跨代、空档、日期与时刻双轴、重复及空句柄集、已知零与未知、批量首错、仅规格切换、等于 `next_change`、跳过多个版本、上市后激活、到期、错误槽位隔离、时间倒退不变与旧快照隔离。逐 tick 对照独立区间查找，确保顺序、金额与错误一致。更新 `online_smoke` 的交易日参数及 `perf_smoke`，完成 §7 的清理。
3. **阶段 4：下载和 Python**。先完成 §5 客户端选型实验，再做下载、并发、缓存故障回归与 §8 的 Python 3.10+ 类型、异常、快照所有权测试；用实际候选 wheel 和纯 Rust 消费者读取同一份候选数据。检查 `__all__`、`.pyi` 和运行时签名，不让 Python 另写一套游标。

**性能门禁**：用 0.9.1 与候选版在同一机器、同一优化配置、同一业务基线及确定的查询序列上对照。先核对结果与排序；预期行为变化单独成组，不作为可比吞吐。记录 CPU、编译器、输入 SHA、冷/热缓存及预热方式。每组至少 5 次独立运行，报告中位数和离散程度；分段计时、内存分析与无插桩整体计时分开。

| 场景 | 对照指标 |
| --- | --- |
| 同一业务历史的 v4 / v5 | 压缩字节、解压/解码/校验/索引各阶段、端到端加载时间、峰值内存 |
| 单合约与品种批量查询 | symbol、handle、品种迭代的吞吐、分配及结果顺序 |
| 游标 1 / 10 / 100 / 1,000 槽 | 无切换快路径、单槽变化、同时变化的耗时和尾延迟；无切换热路径不得新增堆分配 |
| Python | 单次查询、连续推进与批量准备的端到端耗时 |

先取得旧版基线与噪声范围，在评估候选前记录各指标的预算和复测条件。没有基线不能声称优化，超预算先定位和优化，不以放宽阈值掩盖退化。

### 10.4 阶段 5：生产链路离线重放

- **daemon**：适配 `archive_update.rs`、`extend()`、`validate_supplement()`、`inspect-archive`、`examples/replay_archive_delta.rs` 及各所解析器。按 §3.2 识别交割身份，按 §4.3 生成、修订和封口两轴；`archive_update::update()`/`extend()` 在 `changed == true` 时须显式调用 `payload.canonicalize()` 后再 `validate()`/`encode()`；区分真正变更和仅 `active` 变化；补齐到期日修订传播（覆盖 `without_observations` 预上市合约及 DCE/CZCE/GFEX/CFFEX 既有 `assumed_expiry` 合约，联动两轴并拒绝违背 #8/#10/#12 的修订）与 §3.4 的无费率合约集合校验（精确等于 `exceptions.without_observations` 且 `listing_date > checked_through`）。`inspect-archive` 输出 v5 JSON，冻结日期、时刻、枚举与 ID 的跨语言样本。更新本地 `rebuild.rs`、`update_collected.rs`、`db.rs`、`export.rs` 和 `hash.rs`；先备份再在副本迁移或由本地原件重建，移除仅按 symbol 唯一的假设，不覆盖原始证据。
- **采集适配**：`incremental_inputs.py`、`new_product_admission.py` 按交割身份 `(symbol, listing_date)` 和适用区间取 `archive["specs"]`，不得取同名末条；`incremental_inputs.py` 支持既有合约的官方到期修订传播（替代 `elif previous` 永久冻结旧假设）。`cffex_baseline` 从 `archive["fees"]` 恢复已批准状态，不从零值猜非零腿的单位。`batch.json` 保持现行 `Parameter`（`row`、`spec_effective_at`、`spec_trade_date`）与 `AllowedRow` 字段名不变，仅将四条费率腿切换为 §3.3 的 externally tagged `FeeSpec` JSON（`0.0` 输出 `"Zero"`），且非官方 spec 瞬间传 `spec_effective_at: null`（不预填午夜）。保留 DCE `F` 独立规则、CFFEX 快照锚点、`GFEX.li` 等新品的绑定校验与假设标签。单 runner 和接续路径均不得截断生成时间。
- **索引、工作流与准入**：普通 `data_branch.read/validate/commit` 只接受 v5，读取不符须在 `runner_update.py` 写 `last_attempt` 之前失败。临时迁移路径拆分为两步显式模式，均只能在 `GITHUB_REF == "refs/heads/main"` 运行，并在 `update_admission.py` 中走独立准入分支——严格执行 `{normal, republish_current, offline_smoke, health_only, stage_schema5_candidate, migrate_schema5}` 1-of-N 互斥、**绕过周末早退强制校验 `verified_ci(repository)`**，并显式排除日更 `primary`/`backup`/`verify`/`cleanup-handoff` job：
  1. `stage_schema5_candidate=true`：仅读锁定的 v4 基线（校验 `expected_data_commit` 与 `expected_v4_sha256`）→ 转码并运行等价门禁 → 上传不可变 `latest.fmeta.zst` 至受管 Release `data-<stamp>-<v5sha12>`（`--latest=false`）→ 将隔离的候选 `manifest.json` 作为 workflow artifact 输出，**不修改 `data` 分支**；
  2. `migrate_schema5=true`（附显式输入 `expected_data_commit`、`expected_v4_sha256`、`candidate_release_tag`、`candidate_v5_sha256`）：下载 Step 2 已发布的候选附件并验证精确 SHA（**不重新编码**）→ 对照锁定 v4 复跑只读语义等价校验 → 核对 SDK 发布结果 → 非强制原子提交 `data` 分支 `manifest.json` 与 `update-state.json` → 执行专门的切流读回。禁止其他调用放宽 `data_branch.py` 校验，不借用会写空提交的 `republish_current`。
- **重放**：在隔离目录验证无变化时 archive 字节、生成时间及 manifest 完全不变；验证多日缺口中间变化又恢复、同名新一代与到期修订、首日补齐、失败不推进、跨 runner 接续和基线变化拒绝。日更成功才原子推进六所检查点；迁移不得改写 `last_attempt`、`last_success_at`、`checked_through`、`exceptions`、`source_versions` 或 `transport_health`（`exceptions` 的 `symbol@listing_date` 升键与 `state.schema = 2` 已按 §10.1 前置独立完成并落盘，切流阶段严禁夹带修改）。
- **配套交付**：完成工作区离线检查，覆盖 `tests/test_data_branch.py`、`tests/test_incremental_inputs.py`、`tests/test_release_rules.py`、Python 绑定及工作流模式互斥。届时再同步 `README.md`、`AGENTS.md`、客户端和 archive 文档、部署/发版及历史重建说明、示例与 `skills/future-meta/SKILL.md`。本设计稿本身不改变当前运行规则。

### 10.5 阶段 6–7：候选演练、授权发布与索引切换

**阶段 6，先证明可切换**。先在隔离环境用锁定基线完整重放迁移、发布中断与恢复。记录候选代码、源 `data` commit、v4/v5 SHA、候选 manifest、证据表 SHA、性能与等价报告。用按正式发布方式构建的 Rust 包和 Python wheel 离线及经候选 manifest 分别读回，覆盖新旧客户端的 schema 拒绝行为。正式渠道有任一项未就绪时不得开始维护窗口。

**阶段 7，仅在另行获得 SDK 与数据发布授权后执行**：

1. 选择北京时间周末，检查没有在途更新、队列或手动发布，使用同一生产互斥组。所有可能写入 `data` 的流程在维护期须遵守同一准入限制，不能只依赖周末无定时采集。事先记录窗口起止、负责人、上一可运行代码、下一合法更新时段及恢复演练耗时。硬截止须早于下一准入窗口并预留完整恢复和 CI 时间。没有足够余量则不开始。合入 `main` 并验证对应完整 CI，重新锁定基线；任一输入漂移均停止并重新演练。
2. 触发 `stage_schema5_candidate=true` 生成并校验不可变 v5 附件（受管 `data-*`、`--latest=false`），从其 workflow artifact 取隔离候选 `manifest.json` 做公开下载和双 SDK 读回，不提前改固定入口、状态或清理旧 Release。正式切换须通过 `candidate_release_tag` / `candidate_v5_sha256` 复用完全相同的候选字节和 SHA，不重新生成。无授权的离线演练不得创建线上附件。
3. 显式推送目标 Schema 5 SDK 标签（首切为 **`v0.10.0`**），确认 crates.io、PyPI 和 GitHub Release 的目标版本及产物实际可下载。**从首个包可安装到固定索引完成传播，`0.10+` 默认加载可能拒绝 v4**；单固定入口和零兼容约束下不承诺零停机。维护公告须说明影响、截止时刻及离线候选验证方法，不能用静默回退掩盖。后续试运行稳定升至 `v1.0.0` 时复用同一 Wire Schema 5，不再触发数据切流。
4. 触发一次性 `migrate_schema5=true`（传入 Step 2 的 `expected_data_commit`、`expected_v4_sha256`、`candidate_release_tag`、`candidate_v5_sha256` 与可选 `sdk_version`，默认 `0.10.0`），在同一流程核对源提交、原 SHA、候选附件、SDK 发布结果和审批记录。用非强制 Git 提交原子切换 manifest 与状态的归档 SHA、当前/上一版及受管退役记录。原 v4 当前版成为上一版。此转码是一次性允许无业务变化而改变字节的例外，不算一次日更。
5. 观察 Actions 完成；回读 Git 同一提交及两个固定 raw 入口，按现有有界退避等待（累计最多 305 秒、单次最多 60 秒），下载附件重验 SHA。用**已发布**的 Rust SDK 和 Python 包经默认入口运行真实查询，核对日期、时刻、历史 ID 与检查点不变。没有成功读回前不清理任何退役附件。

**失败路径**：

| 中断位置 | 动作与恢复条件 |
| --- | --- |
| 固定索引切换之前 | 保持 v4 索引与数据不动；不删除已上传候选。SDK 半发布按原 tag 重试缺失渠道。临近硬截止仍不能切换时：① 恢复能消费 v4 的生产代码并验证完整 CI 和准入（不能让仅支持 v5 的 `main` 错过下次日更）；② **若 Step 3 已发布 `v0.10.0`（或目标 `vX.Y.Z`）至 crates.io/PyPI**，立即执行 `cargo yank --vers <version>` 与 PyPI yank `<version>`（同步更新 GitHub Release 说明/Latest 标记），避免新安装用户长期直撞 v4 报错；③ 明确记录该标签已在 `main` 祖先历史中，`check_sdk_release.py` 将永久拒绝 `<= <version>` 标签（不可再发 `0.9.x`，后续任何修复须发更高版本如 `v0.10.1`） |
| 发布提交结果未知或 raw 读回超时 | 先读 `data` 分支权威提交。仍为锁定 v4 时才允许复用候选重试；恰为目标 v5 时仅补读回，不再执行转码；其他提交停止并人工核对。读回失败不自动反向切换、不清理 |
| 已切到 v5 后发现严重问题 | 暂停后续发布与清理，归档问题走经审阅的修订数据 Release；SDK 缺陷按发版规则处理撤回标记及补丁版。不得回写旧 tag 或单独切回 v4 破坏已安装的 `0.10+`；如需整体恢复，必须另行授权并重新核对代码、索引与检查点 |

### 10.6 阶段 8：真实日更与清理

只有在固定入口读回、双 SDK 查询及**至少一次合法窗口内真实六所日更成功**后，才允许清理临时桥。确认该轮目标交易日、`checked_through`、`last_success_at`、规则绑定与结果一致。无变化也可验收，但必须证明确实完成采集且 archive 未改变；健康检查、离线重放、重复触发跳过和 `republish_current` 都不能替代。

独立清理提交删除临时 v4 解码器、迁移表、工作流输入（`stage_schema5_candidate` 与 `migrate_schema5`）和只服务该桥的测试，保留 v5 固定样本、通用业务回归与验收报告。清理前确认本地审计记录可定位源/目标附件及 SHA、代码与规则 commit、证据表、转换计数、白名单、逐项差异、未批准差异数、发布和首次日更 run。迁移报告、证据表和原始输入在本地留存；临时表及原件不进入在线检查点；不依赖以后可能被退役的 Release 作为唯一审计副本。

**阶段 8 清理清单（按序执行，建议拆为两次独立 PR/提交）**：

1. **清单 1（必清，首次真实日更验收后立即可做）：Schema 4→5 临时迁移桥**
   - 删除 `crates/future-meta-daemon/src/migrate_schema5/`（`mod.rs`、`v4.rs`、`convert.rs`、`verify.rs`）、`crates/future-meta-daemon/tests/migrate_schema5.rs`，移除 `Command::MigrateSchema5` / `Command::VerifySchema5Equivalence`；
   - 移除 `crates/future-meta-daemon/Cargo.toml` 中仅服务 v4 桥的 `bincode`、`zstd` 及无直接引用的 `thiserror`；
   - 删除 `config/migration-boundaries.json`、`scripts/schema5_migration.py`、`tests/test_schema5_migration.py`；
   - 清理 `.github/workflows/update-fee-data.yml` 中的 `stage_schema5_candidate` / `migrate_schema5` 输入与 job，收口 `scripts/update_admission.py`、`scripts/data_branch.py`（移除 `_read_validated_v4` / `inspect_cutover_state` 等过渡分支）及对应单测。
2. **清单 2（daemon 减负）：退休早期券商公告爬虫、人工证据库与旧单所审阅导入器**
   - 删除已被 `rebuild-collected` 取代且不再服务生产链路的历史模块与测试：`announcement.rs`、`tests/announcement_pipeline.rs`、`official.rs`、`official_history.rs`、`official_metadata.rs`、`cffex_metadata.rs`、`czce.rs`、`czce_metadata.rs`、`dce.rs`、`gfex.rs`、`ine.rs`、`shfe.rs`、`contract_base_info.rs`、`product_spec.rs`，并移除对应 19 个历史子命令（`scan-announcements`、`stage-official`、`retain-official-snapshot`、`apply-verified-official`、`import-official-history`、`import-official-metadata`、`import-cffex-metadata`、`import-czce-metadata`、`import-czce-parameters`、`import-dce-parameters`、`import-dce-calendar`、`import-gfex-parameters`、`import-gfex-calendar`、`import-ine-parameters`、`import-shfe-parameters`、`import-contract-base-info`、`import-product-specs`、`repair-review-history`、`migrate-contract-specs`）；
   - 精简 `db.rs` 与 `tests/daemon_pipeline.rs`，移除仅服务上述历史命令的表、爬虫状态、审阅修复逻辑及对应测试；
   - 将 `rebuild.rs` 与 `update_collected.rs` 仍复用的 `validate_official_canonical_url` 从 `official.rs` 迁出，并将其中及 `update_collected.rs` 中的 `reqwest::Url::parse` 替换为轻量 `url` crate（或等价纯解析）；
   - 移除 `crates/future-meta-daemon/Cargo.toml` 中的 `reqwest`、`scraper` 以及工作区根 `Cargo.toml` 中已无任何 crate 引用的 `tokio`；
   - 同步更新/归档 `docs/official-evidence.md`、`docs/evidence-gated-update-validation.md`、`scripts/README.md` 与 `AGENTS.md`。
3. **清单 3（编译解耦）：将本地离线 SQLite 工具拆入可选 Cargo feature `sqlite-tools`**
   - `future-meta-daemon` 默认构建（无额外 feature）仅保留纯 archive 命令 `inspect-archive`、`update-archive`、`extend-archive`（核心模块 `archive_update.rs`、`model.rs`、`lib.rs`、`main.rs`，仅依赖 `future-meta`、`anyhow`、`clap`、`hex`、`serde`、`serde_json`、`sha2`、`time`，实现零 bundled SQLite、零网络库、零 HTML/XML/CSV）；
   - 将离线本地 SQLite 重建/维护命令 `rebuild-collected`、`verify-collected`、`update-collected`、`compact-seed`、`export`、`inspect`、`audit-coverage`（模块精简后的 `db.rs`、`rebuild.rs`、`update_collected.rs`、`compact.rs`、`compact_storage.rs`、`export.rs`、`coverage.rs`、`hash.rs` 及可选依赖 `rusqlite`、`csv`、`quick-xml`、`url`）置于默认关闭的 `sqlite-tools` feature 下；
   - `.github/workflows/update-fee-data.yml` 保持默认构建自动免去日更 runner 编译 bundled SQLite；`.github/workflows/ci.yml` 增加 `cargo test -p future-meta-daemon --features sqlite-tools --locked`（配合既有 `clippy --all-features`）确保持续双路径验证；同步更新 `docs/official-rebuild.md`、`docs/deployment.md` 与 `AGENTS.md` 中的本地命令说明（附加 `--features sqlite-tools`）。
4. **执行硬约束**：三项清理均不触碰 `crates/future-meta` / `crates/future-meta-py` 公开 API 与 wire 协议（不触发 SDK 发版）；不删除或覆写 `data/` 下任何本地历史证据、原件或 `data/future-meta.sqlite`；清单 1 与清单 2+3 建议分别提交并跑完全量离线检查（`fmt` / `check` / `test --workspace` / `test -p future-meta-daemon --features sqlite-tools` / `clippy --all-features` / `future-meta-py` / `unittest` / `check_docs.py`）。

## 11. 冻结判定

以下条件分别签收，未满足时保持修订稿状态，不能把计划写成已验收结果：

- **领域与协议**：同名跨代、按日与真实时刻、日内冲突、生命周期和生成精度的反例都有明确结果，所有迁移边界均有可审计依据。
- **历史迁移**：锁定源 SHA 的独立原型可以重复运行，业务身份不变，所有预期差异可逐项解释，未批准差异为零。此后才可冻结目标模型和签名。
- **发布准入**：在接口与协议校验基础上另行验证正式 SDK、性能预算、生产链路与失败恢复；无发布授权或无合法时段，不执行相应操作。切流先以 `v0.10.0` 承载试运行，§10.6 真实日更验收与阶段 8 清理完成后，再决定正式冻结公开契约并发布 `v1.0.0`。
