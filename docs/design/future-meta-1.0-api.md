# future-meta 1.0 公开接口设计（无向后兼容）

状态：2026-12-13 设计提案，未实现（同日按审查意见修订：双维度区间与到期截止、历史转码交易日历、游标含 spec 边界、瞬时历史下界、错误类型去第三方化等）。结论已经用户确认的前提：**新版本不做任何向后兼容**（含 archive schema 旧版本）、API 继续收敛、以同步 API 为唯一形态。本设计取代 PR #8（公共接口收敛）的大部分表面变更；PR #8 中同步构造入口、非穷举枚举、文档与测试等可迁移部分在 1.0 实施时吸收，其余（`ArchivePayload` 密封 trait、async loader、`AsOfError` 别名等）由本设计直接取代，建议关闭 PR #8 而非合并后再次 breaking。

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
- **删除 schema 1–4 的公开解码路径**：公开 wire 只剩 `pack(FeeArchive) / unpack() -> FeeArchive` 一对，legacy DTO（`FeeArchiveV1/V2/V3`、`LegacyContractFee`）与 `From` 转换链从公开面全部移除；内部 v4 仅解码路径按下一条分阶段迁移暂留，首个 schema 5 基线发布后删除。旧 fixture 字节仅用于离线等价验证，解码能力不再公开承诺。
- **compact 规范二进制 wire（私有 `wire.rs`）**：保留手续费/保证金/规格字典与按合约差分编码（控制发布体积），但利用无向后兼容彻底去掉历史包袱——日期存 `i32`（Julian day）、时刻存 `i64`（Unix 秒），删除 `date_pool` 字符串池与加载期 RFC3339 解析；`encode` 强制按 `(contract_id, trading_date)` 规范排序，删除 `original_order` 置换数组与加载期重排。schema 常量沉入私有模块，不再是公开 API。原 `archive.rs` 与 `compact_archive.rs` 合并为单一 `wire.rs`。
- **生产基线迁移（一次性桥接，正式代码零历史包袱）**：daemon 日更的基线是上一版已发布 archive。当前基线是 schema 4，由一次性的 CI 转码运行转为 schema 5 并发布（见 §10 第 0 步）。转码所需的 v4 解码器、迁移边界表与 workflow 入口放在独立的 `migrate_schema5` 模块/脚本中，不被日更、导出或 SDK 引用；首个 schema 5 基线发布并读回通过后，下一个提交**整体删除**这三者。同步修改 `scripts/data_branch.py` 中 `manifest["schema_version"] != 4` 的校验为只接受 5（注意它同时校验的 `state["schema"] != 1` 是检查点格式版本，与 archive schema 无关，不要混改）。
- `FeeArchive::validate()` 作为唯一校验收口，`encode` 与 `from_archive` 共用：lot/tick 为正且有限、区间有序、contract_id 存在、symbol 可解析、`FeeSpec` 为规范形（见 §3）。
- **发布顺序与旧客户端行为**：0.9.x 在 manifest 校验处即以 `UnsupportedSchemaVersion` 失败——长驻 `DownloadClient::refresh` 报错并保留已加载快照，新进程的 `load_or_fetch` 直接失败。固定索引 URL 不变、不另设 v4 冻结索引（无向后兼容已确认），因此必须**先**发布 SDK 1.0（crates.io/PyPI/GitHub Release 全部可用），**后**切换数据分支 manifest 到 schema 5；发版说明须写明该时序与旧客户端症状。

## 3. 领域类型（强类型、字段公开、校验收口、根目录平铺）

公开模块只剩 crate root（内部模块全部私有）。核心类型：

```rust
pub struct FeeArchive {
    pub generated_at: OffsetDateTime,
    pub history_start: TradingDate, pub history_end: TradingDate,
    pub history_start_instant: OffsetDateTime,   // history_start 的上一交易日 21:00，瞬时查询的历史下界（见 §4）
    pub contracts: Vec<Contract>, pub specs: Vec<ContractSpec>, pub fees: Vec<ContractFee>,
}
impl FeeArchive {
    pub fn encode(&self) -> Result<Vec<u8>, FutureMetaError>;   // 同步，内部先 validate()
    pub fn validate(&self) -> Result<(), FutureMetaError>;
}

pub struct Contract {          // 仅存非派生生命周期字段（见 §7）
    pub id: ContractId, pub symbol: ContractSymbol,
    pub listing_date: Option<TradingDate>, pub expiry_date: Option<TradingDate>,
}
impl Contract {
    pub fn is_active_on(&self, date: TradingDate) -> bool;   // 替代冗余的 active: bool
}
pub struct ContractSpec {      // 取代 ContractSpecVersion：区间本身即版本语义
    pub contract_id: ContractId, pub lot_size: f64, pub tick_size: f64,
    pub trading_date: TradingDate,              // 官方生效交易日（含），spec_on 的键
    pub trading_date_to: Option<TradingDate>,   // 结束交易日（不含）；None = 开放
    pub effective_from: OffsetDateTime,         // 官方生效时刻（含），spec_at/游标的键
    pub effective_to: Option<OffsetDateTime>,   // 结束时刻（不含）
}
impl ContractSpec { pub fn tick_value(&self) -> f64; }
pub struct ContractFee {       // 仅存官方非派生业务字段（见 §7）
    pub contract_id: ContractId,
    pub buy_margin_rate: Option<f64>, pub sell_margin_rate: Option<f64>,
    pub open_fee: FeeSpec, pub close_yesterday_fee: FeeSpec, pub close_today_fee: FeeSpec,
    pub intraday_open_fee: Option<FeeSpec>,     // None = 来源未公布该腿；公布但无法解析为 Some(FeeSpec::Unknown)
    pub trading_status: TradingStatus,
    pub trading_date: TradingDate,              // 本版本首个交易日（含），fee_on 的键
    pub trading_date_to: Option<TradingDate>,   // 结束交易日（不含）；None = 开放
    pub effective_from: OffsetDateTime,         // 上一交易日 21:00（生产端写入），游标的键
    pub effective_to: Option<OffsetDateTime>,   // 结束时刻（不含）
}
pub enum FeeSpec {             // 非法 kind/value 组合不可表示
    CnyPerLot { amount: f64 },
    TurnoverRatePerTenThousand { rate: f64 },
    Zero,
    Unknown { raw_text: Option<String> },
}
```

**区间双维度**：每个版本同时持有交易日区间 `[trading_date, trading_date_to)` 与时刻区间 `[effective_from, effective_to)`，两个维度都由存储显式给出，查询不做相互换算。daemon 关闭旧版本时**同时**写两个结束字段；合约到期截止沿用现行 `after_expiry`：`trading_date_to = 到期日次日`、`effective_to = 到期日次日 00:00+08:00`（到期合约无当晚夜盘，该时刻落在无交易间隙内）。缺少 `trading_date_to` 会让到期后的 `fee_on` 持续返回最后版本，因此不能只靠相邻版本推断区间。

**`FeeSpec` 规范形**：零值只有 `Zero` 一种写法——`CnyPerLot { amount: 0.0 }`、`TurnoverRatePerTenThousand { rate: 0.0 }` 在构造辅助函数中规范化为 `Zero`，`validate()` 拒绝非规范零值；非零数值须有限且为正。这与现行 `equal_fee`“任意已知单位值为 0 即视为零”的等值语义一致，保证 daemon 等值合并与本地 SQLite 的 `rule_hash` 不因表示差异漂移。已知单位不再保留 `raw_text`（现行 `FeeSpec.raw_text` 对已知单位仅为展示冗余），转码时丢弃并在迁移说明中写明。

构造直接用结构体字面量，不提供 `FeeArchiveBuilder`：领域记录（`Contract`/`ContractSpec`/`ContractFee`）与 `FeeArchive` 字段全部公开，daemon 的真实工作流是解码基线后**原地关闭上一版本、追加新版本**，测试/工具直接写结构体字面量比维护额外 builder 类型更简洁。合法性统一在 `validate()` 边界收口（`encode` 与 `from_archive` 共用）：数值有限且为正、`FeeSpec` 规范形、区间有序、contract_id 存在、symbol 可解析。`trading_date` 与 `effective_from` 之间**不做等式校验**（周五 21:00 对周一交易日、spec 盘中生效等情形都合法），只校验各自维度内区间有序：`trading_date < trading_date_to`、`effective_from < effective_to`，同一合约相邻版本在两个维度上都递增且不重叠（允许不相接的空档，如停牌后恢复）。`encode_archive_bytes`、`sha256_hex`、`archive` 模块整体删除；sha256 由 daemon 侧自备。`ContractFee` 去掉冗余字段后已足够精简，不再另设 `FeeQuote` 双类型。

`Manifest` 是唯一例外，仍公开：它是 daemon 写入、客户端下载读取的共享 JSON 契约，改名并注明其 wire DTO 身份，字段保持字符串。字符串格式契约保持不变：时间戳类字段维持 `YYYY-MM-DDTHH:MM:SS+08:00` 形态（daemon 在导出边界把 `TradingDate` 格式化为当日 00:00+08:00，脚本侧的字典序比较不受影响），`schema_version` 随 wire 升为 5。**删除 `fee_effective_from`**：两处生产端（`export.rs`、`archive_update.rs`）都把它写成 `history_end` 的副本，属纯冗余且名字与新的 `effective_from` 时刻语义冲突；客户端与 Python 对它的引用仅在测试中，随测试重写一并移除。`mirrors` 保留（下载与发布脚本均实际使用）。

### 日期与时刻类型

经过 `time` / `chrono` / `jiff` 对比后定为：

- 继续使用 **`time` crate**：已是依赖（workspace 开启 formatting/parsing/serde），py crate 也直接使用；`OffsetDateTime` 正合固定 +08:00 偏移的领域（无夏令时、无多时区），jiff 的 IANA 时区数据库优势用不上，且其 `Zoned` 序列化（`…+08:00[Asia/Shanghai]`）与现有 wire/Python 字符串格式冲突。chrono 的生态优势不足以抵消给全员用户新增依赖与绑定层 churn。
- **Instant 直接用库类型** `OffsetDateTime`，从 crate root re-export（连同 `Date` 作为日历算术的逃生口），不造 wrapper。**代价须明确接受**：`time` 由此成为 1.0 的公开依赖，而 `time` 自身仍是 0.3.x；若将来 `time` 发布不兼容的 0.4/1.0，跟进即是 future-meta 的破坏性升级（2.0）。在 `time` 稳定之前不跟进其不兼容大版本。
- **TradingDate 做薄 wrapper**（`time::Date` 之上）：它是领域概念而非库概念。提供 `parse`（ISO）、`midnight_instant`、`to_date`、`From<Date>`、`Display`。**不提供 instant→TradingDate 的自动推导**：+08 日历日期 ≠ 交易日期（夜盘归属次一交易日，见 §4 夜盘一节），此类推导需要交易日历与品种时段表，由调用方行情源给出交易日。wrapper 只保证 `*_on(TradingDate)` 签名在换库时不变；瞬时类签名直接暴露 `OffsetDateTime`，不享受该隔离。
- `parse_instant(&str) -> Result<OffsetDateTime>` 是唯一公开的字符串→时刻转换函数。

### Symbol 类型

```rust
pub enum Symbol {
    Contract(ContractSymbol), MainContinuous(MainContinuousSymbol),
    Index(IndexSymbol), OptionContract(OptionSymbol), Spread(SpreadSymbol), Unsupported(String),
}
pub struct ContractSymbol(String);                       // 已校验具体合约，Deref<str>
pub struct ProductSymbol { exchange: Exchange, code: String }  // 如 SHFE.cu
pub enum Exchange { SHFE, INE, DCE, CZCE, GFEX, CFFEX }
pub struct ContractId(u32);
```

变体不叫 `Option`，避免 `use Symbol::*` 遮蔽 `std::option::Option`。`resolve` 为便利接受字符串，内部 `Symbol::parse` 后只放行 `Symbol::Contract`；`KQ.m@…`/`KQ.i@…` 等非具体合约在**运行时**以 `NotConcreteContract(Symbol)` 明确拒绝（类型化错误，不再是字符串）。需要编译期保证的调用方使用 `resolve_symbol(&ContractSymbol)`：`ContractSymbol` 只能经解析得到，持有即代表已校验的具体合约。删除自由函数 `normalize_futures_symbol` 与 `derive_underlying_symbol`：统一为 `Symbol::parse` 与 `symbol.product()`。daemon 约 17 处 `derive_underlying_symbol` 调用点机械迁移。`Exchange` 标 `#[non_exhaustive]`（未知交易所走解析错误）。各所合约格式校验（CZCE 老式三位月份、DCE 月均价 F 后缀、GFEX 等）整体迁移现行 `symbol.rs` 的规则与测试向量，不重新设计规则：公开 `parse_instant` 之外，symbol 解析的合法性矩阵以现有测试为规范。

## 4. 查询 API（扁平化，删除投影重复）

```rust
impl FutureMeta {
    pub fn resolve(&self, symbol: impl AsRef<str>) -> Result<ContractHandle, FutureMetaError>;
    pub fn resolve_symbol(&self, symbol: &ContractSymbol) -> Result<ContractHandle, FutureMetaError>;
    pub fn contract(&self, handle: ContractHandle) -> Result<&Contract, FutureMetaError>;
    pub fn contracts(&self) -> &[Contract];
    pub fn history_start(&self) -> TradingDate;
    pub fn history_start_instant(&self) -> OffsetDateTime;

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
| `fee_on` | 交易日（本质） | `trading_date ≤ date < trading_date_to`（`None` 为开放） |
| `spec_at` | 瞬时（本质） | `effective_from ≤ instant < effective_to`（OffsetDateTime 比较） |
| `spec_on` | 交易日 | `trading_date ≤ date < trading_date_to`；与 `spec_at` 的差别仅在变更当日的盘中时段 |
| `prepare_fees` | 交易日 | `fee_on(date)` 的费率 × `spec_on(date)` 的 lot_size |
| 游标 | 瞬时 | fee 与 spec 均按 `effective_from` 定位，金额系数由二者共同决定 |

**历史下界**：日期查询与 `history_start` 比较；瞬时查询（`spec_at`、游标）与 `history_start_instant` 比较。后者是 `history_start` 的上一交易日 21:00，由 daemon 写入 archive——若用 `history_start` 当日午夜比较，首个交易日前一晚的合法夜盘 tick 会被误判为 `BeforeHistory`，重新引入本设计要消除的夜盘错位。

查询参数粒度与数据粒度对齐，不强行统一：fee 是按日发布的结算参数，公开面只有日期入口；spec 官方生效带时刻，保留日期与时刻两个入口；游标是 tick 流，用时刻/nanos。把所有查询都改成时刻会给日频用户引入“选哪个时刻”的新错误空间（午夜、21:00、正午语义各不相同），存储层统一为时刻不等于查询层也要统一。

### 夜盘与变更点

夜盘归属**下一个交易日**：交易日 D 的完整时段为 D−1 日历日晚间夜盘、D 日历日凌晨至 15:00 的日盘；周五夜盘归属周一，长假前夜盘归属节后首个交易日。现行代码按 +08 日历日期推导（`exchange_date`）会在 21:00–23:59 段错位一天，游标的午夜边界校验会直接拒绝合法的夜盘 tick。处理规则：

- **变更点双存，生产端定时刻**：fee/spec 版本同时保存交易日区间与时刻区间。fee 的 `effective_from` 由 daemon 在生产时按**上一交易日 21:00**写入；spec 有官方生效时刻时用官方时刻，无官方时刻（规则合成）时同样用上一交易日 21:00（现行 daemon spec 默认边界是合成午夜，夜盘时段 `spec_at` 会错位，必须同步改）。日更中“上一交易日”在归并循环中可得：增量区间内取前一快照的交易日，区间首日取检查点 `previous_through`（本身即上一交易日）。**历史版本在迁移桥接中一次性转码**，所需交易日历见 §10 第 0 步；转码不得以“前一自然日 21:00”代替——变更点落在周一时边界会变成周日 21:00，周五夜盘 tick 将命中旧版本。合约首个版本落在历史起点之前时，其 `effective_from` 只需不晚于 `history_start_instant`。长假情形下上一交易日 21:00 仍落在“上一交易日收盘后至本交易日夜盘开始前”的无交易间隙内（实际夜盘开始更晚也无碍，间隙内任何边界对真实 tick 等价）。无夜盘品种同理成立。SDK 内不做 instant→交易日推导，不硬编码夜盘时段表（存在性、收盘时刻、历史变更都不可靠）。
- **查询各用其键**：`fee_on`/`spec_on` 按交易日区间；`spec_at` 按时刻区间；游标以 fee 与 spec 的 `effective_from` 为切换边界，只校验单调性，不接收交易日参数、不做午夜边界校验。tick 的交易日以行情源给出的 `trading_day` 为准，只在调用方自身需要日频查询时使用。
- daemon 现有合成午夜边界（`archive_update.rs` 的 fee/spec `valid_from` 生成）改为上述规则，关闭旧版本时同步写 `trading_date_to` 与 `effective_to`；SDK 侧删除 `exchange_date` 的一切索引期推导，交易日区间一律改由存储字段直接提供。

验收场景：周五 21:30、周六 01:00 命中周一版本；周二 01:00 命中周二版本、21:30 命中周三版本；长假前夜盘命中节后首个交易日版本；无夜盘品种次日 09:00 命中当日版本；游标在 21:00 而非午夜切换且不拒绝跨午夜 tick；首个交易日前一晚夜盘 tick 不报 `BeforeHistory`；到期合约在到期日次日的 `fee_on`/`spec_on` 返回 `NoVersionAt`；仅 spec 变更（fee 不变）时游标在 spec `effective_from` 切换金额。

`fees_on` 语义沿用现行 `underlying_fees_*`：排除 `TradingStatus::NotTrading`、保留 `Unknown`；某品种集合包含普通合约与该品种月均价_F 合约（如 `DCE.l` 含 `lxxxxF`）。

### 游标

只保留两个推进入口加一个热路径逃生口：

```rust
impl FeeCursors<'_> {
    pub fn advance_to_instant(&mut self, at: OffsetDateTime) -> Result<(), FutureMetaError>;
    pub fn advance_and_get_instant(&mut self, slot: usize, at: OffsetDateTime) -> Result<&PreparedFee, FutureMetaError>;
    pub fn advance_and_get_unix_nanos(&mut self, slot: usize, unix_nanos: i64) -> Result<&PreparedFee, FutureMetaError>; // 同日热循环
    pub fn current(&self, slot: usize) -> Result<&PreparedFee, FutureMetaError>;
    pub fn next_change_instant(&self) -> Option<OffsetDateTime>;
    pub fn next_change_unix_nanos(&self) -> Option<i64>;
}
```

状态机：`advance_*` 在 `at < next_change` 时只做单调性校验后返回当前槽位；越过边界时对全部槽位分别按 fee 与 spec 的 `effective_from` 二分定位当前版本并重建系数（`PreparedFee` 已乘入 lot_size，故 spec 变更同样改变金额；各合约版本生效时刻不同，按槽位逐个定位，不存在全局“交易日”概念）。`next_change` 为所有槽位下一次 fee `effective_from`、下一次 spec `effective_from` 以及当前版本 `effective_to`（到期截止）中的最小值；越过某槽位的 `effective_to` 且无后续版本时，该槽位的 `current`/`advance_and_get_*` 返回 `NoVersionAt`，其余槽位不受影响；全部槽位均无下一边界时返回 `None`（热循环只查单调性）。游标构造与推进对 `at < history_start_instant` 报 `BeforeHistory`。删除现行 `current_trading_date()`：tick 的交易日由行情源提供，游标不再持有全局交易日概念。删除 `(Date, i64)` 双参的 `advance_to` / `advance_and_get`（双参数必须自洽是冗余状态）。`PreparedFee` 保持私有字段 + 四个 amount 方法（场景 B 的真实热路径）；`fee_on` 可正常返回但 `prepare_fees` 拒绝编译的规则（如 `FeeSpec::Unknown` 腿）以 `UnsupportedFeeRule` 报错，该不对称性在文档中明示。

## 5. 同步 API 与下载

- crate **不再有任何 `async fn`，不依赖 tokio**。`from_archive` / `from_encoded_bytes` / `from_encoded_file` 全部同步且无条件可用（std::fs）。
- download 改用 **`ureq` 同步 blocking** 客户端（ETag 条件请求足够），删掉 reqwest/tokio。保留唯一 feature `download`（TLS 依赖栈对纯离线用户是负担），开启后接口仍全同步。async 用户用 `tokio::task::spawn_blocking` 包一层，文档给出示例。**实施前先验证 ureq 的三项**：GitHub Release 资产的 302 跳转与默认重定向次数、rustls 证书源、是否支持 `HTTPS_PROXY` 环境变量（现行 reqwest 支持）；任一不满足则退回 `reqwest::blocking`（公开 API 不变，仅依赖变重），不因单项不合而改接口形态。
- 入口只剩两个：自由函数 `load(config) -> Result<FutureMeta>`（一次性）与长驻 `Client`（`load` / `snapshot() -> FutureMeta` / `refresh(&self) -> Result<bool, FutureMetaError>`，内部 `RwLock` 快照，`Arc<Client>` 可共享；`refresh` 内部以 Mutex 串行化，防并发重复下载）。`refresh` 返回 `Ok(true)` 表示已切换新快照、`Ok(false)` 表示无变化；网络、校验和解码失败返回 `Err` 且保留旧快照，不吞错误。删除 `load_or_fetch`、`load_file`（async）、`DownloadClient::meta()`（被 `snapshot()` 取代）。
- `DownloadConfig`：`#[non_exhaustive]` + builder 方法（`manifest_url()` / `cache_dir()` / `timeout()`）；`Default` 读 `FUTURE_META_CACHE_DIR` 的行为写入文档。

## 6. 错误类型

单一 `FutureMetaError`（`#[non_exhaustive]` + thiserror），载荷类型化，不以字符串传递结构化信息：

```rust
#[non_exhaustive]
pub enum FutureMetaError {
    ParseSymbol(ParseSymbolError),                    // Empty / UnknownExchange / Malformed
    NotConcreteContract(Symbol),                      // resolve 收到 KQ.m@/KQ.i@/期权/价差等
    UnknownContract(ContractSymbol),
    InvalidHandle,
    InvalidFeeSlot(usize),
    UnknownProduct(ProductSymbol),
    NoVersionAt { symbol: ContractSymbol, when: TemporalQuery },   // Instant(OffsetDateTime) | Date(TradingDate)
    BeforeHistory { requested: TemporalQuery, history_start: TradingDate },
    UnsupportedFeeRule { contract: ContractId, reason: String },
    InvalidArchive(String),                           // 领域校验（encode/from_archive 边界）
    CorruptArchive(#[source] Box<dyn Error + Send + Sync>),
    InvalidManifest(#[source] Box<dyn Error + Send + Sync>),   // JSON 解析或字段校验失败
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    ChecksumMismatch { expected: String, actual: String },
    #[cfg(feature = "download")] Download(#[source] Box<dyn Error + Send + Sync>),
    Io(#[from] std::io::Error),
}
```

删除 `AsOfError` 别名，错误只有一个名字。第三方错误类型（`ureq`/`reqwest`、`serde_json`）一律装箱为 `#[source]`，不进入公开类型签名：保证 §5 的 `reqwest::blocking` 回退与后续依赖升级不构成 SemVer 破坏。调用方如需具体类型可 `downcast_ref`，但该类型不属于稳定契约。

## 7. 极致瘦身（无损功能）

在不损失任何查询与维护能力的前提下，把模型、wire、依赖树与代码量同时压到最小：

1. **删除 6 个冗余/死字段与 1 个冗余 builder**：
   - `Contract.lot_size` / `Contract.tick_size`：易被误用为“当前规格”，与 `spec_on` 重复；`tick_value()` 归位到 `ContractSpec`。
   - `Contract.active`：完全由 `listing_date <= date <= expiry_date` 派生（且作为存储字段会在合约到期日触发无业务变化的 archive 重发）；替换为纯方法 `Contract::is_active_on(date)`，同时对历史 as-of 查询更有意义。
   - `ContractFee.rule_hash`：客户端与 `archive_update.rs` 均不读取（合并靠 `equal_state` 直接比字段），属 64 字节派生冗余；daemon 本地 SQLite 保留自有 `hash.rs` 不受影响。
   - `ContractFee.is_main_contract`：六所解析器与 `scripts/incremental_inputs.py` 全量硬编码 `false`，无数据来源。
   - `ContractFee.source_updated_at`：`archive_update.rs` 与 `scripts/incremental_inputs.py` 全量硬编码 `None`，无查询使用。
   - `FeeArchiveBuilder`：`FeeArchive` 字段全公开，结构体字面量即唯一构造方式，省去整套 builder 样板。
2. **wire v5 规范二进制化**（`compact_archive.rs` 384 行 → `wire.rs` ~120 行）：
   - 日期用 `i32`（Julian day）、时刻用 `i64`（Unix 秒），去掉 `date_pool` 字符串池与加载期全部 RFC3339 解析；
   - 编码期强制规范排序，去掉 `original_order` 置换数组与 `from_archive` 重排，加载退化为解压 → 反序列化 → 建索引。
3. **依赖树最小化**（`crates/future-meta/Cargo.toml`）：
   - `sha2`、`serde_json` 移入 `download` optional feature（core 既无 `sha256_hex` 也无 `Error::Json`）；
   - 删除 `hex` 依赖（`download.rs` 校验 SHA-256 用 3 行十六进制格式化替代）；
   - 纯离线默认构建仅剩 **5 个直接依赖**：`bincode`、`serde`、`thiserror`、`time`、`zstd`（零异步运行时、零 HTTP、零 JSON、零加密）。
4. **删除死模块与历史试验代码**（直接删 ~1,000 行）：
   - 删除 `crates/future-meta/src/fee.rs`（175 行，`parse_fee_spec`/`parse_optional_f64` 工作区 0 调用）；
   - 删除 `crates/future-meta/examples/archive_storage_trial.rs`（735 行）、`archive_upgrade.rs`（73 行）、`inspect_archive.rs`（29 行），只保留 `online_smoke.rs` 与瘦身后的 `perf_smoke.rs`；
   - `crates/future-meta/src` 合并为 7 个小文件：`lib.rs`、`model.rs`、`symbol.rs`、`wire.rs`、`query.rs`、`error.rs`、`download.rs`（feature-gated）。
5. **查询与游标内部去重**（`query.rs` 1,476 行 → ~450 行）：
   - 私有 `TimedVersion` trait 统一 `ContractFee` 与 `ContractSpec` 的日期/时刻二分查找；
   - `FeeCursors` 的 `advance_to_instant` / `advance_and_get_instant` / `advance_and_get_unix_nanos` 共享单一内部 `advance_to_nanos(i64)` 状态机；
   - 预计 `crates/future-meta/src` 总行数由 ~3,385 行降至 ~1,100–1,300 行（约 −65%），`crates/future-meta-py/src/lib.rs` 由 ~1,221 行降至 ~400 行（约 −65%）。

## 8. Python 绑定

- 删除全局 tokio runtime（同步化后不再需要）；
- 同步删除 `Contract.lot_size/tick_size/active`（新增 `Contract.is_active_on(date)`）及 `ContractFee.rule_hash/is_main_contract/source_updated_at`；用 `#[pyclass(get_all)]` 替代手工 getter 与冗余 `to_dict()` 样板；
- 日期返回真正的 `datetime.date` 对象（`listing_date`、`trading_date` 等），时刻返回 `datetime.datetime`（`effective_from` 等；现 `valid_from` 字符串属性拆为此二者，迁移清单列入 PR 描述），保留字符串入口参数在绑定内解析；查询参数同时接受 `date` 与 `datetime`，绑定内按类型分发到日期/时刻查询。**分发须先判 `datetime` 再判 `date`**（Python 中 `datetime` 是 `date` 的子类，反序会把时刻静默截断为日历日期）。仅有日期语义的入口（`fee_on`、`fees_on`、`prepare_fees`）收到 `datetime` 时抛 `TypeError`，提示传入行情源的交易日；不得取其 `.date()`（夜盘时段会错位一天）。spec 查询按类型分发到 `spec_on`/`spec_at`。**naive `datetime` 按 Asia/Shanghai 墙上时间解释**（与 +08 固定偏移一致），aware `datetime` 按其自身偏移换算；tz 解释不一致是 Python 侧最常见的误用，必须在 pyi docstring 写死；
- Rust 侧 `FeeKind` 已被 `FeeSpec` 枚举吸收、不再是公开类型；Python 侧 `FeeSpec.kind` 由变体名派生为字符串 enum，`TradingStatus` 改为 Python enum；
- 删除 `TradingDayMeta`/`PreparedFeeBook` 镜像，pyi 目标从约 105 个定义缩减到实际场景集（一次性查询、游标、Client refresh、symbol 解析）；
- `test_python_bindings.py` 按场景重写，不再逐方法镜像。

## 9. 不变的部分

`Arc` 快照 + token 句柄、PreparedFee/Cursors 热路径设计、compact wire 内部打包、固定 +08:00、`time` 库选型、ETag 下载缓存与校验和语义、daemon 的 archive 合并与发布链路（仅适配新 encode 入口）。

## 10. 迁移与验收

0. 迁移桥接（一次性，用完即删）：
   - **决策**：在 CI 中从已发布的 v4 archive 确定性转码，而不是用本地 SQLite 重建、也不是本地转码后手工上传。理由：archive 是已批准的业务历史基线，重建会引入与已发布数据的差异并需要全量重审；手工上传绕开唯一授权的 `GITHUB_TOKEN` 发布链路。CI 转码输入公开、可复现、走既有发布与读回校验。
   - **入口**：`update-fee-data.yml` 新增一次性 `workflow_dispatch` 输入 `migrate_schema5=true`，与 `republish_current` 同类：不访问交易所、不启动采集器、不推进 `checked_through`/`last_success_at`；下载并校验当前 v4 archive → 转码 → 作为新 `data-*` Release 发布 → 原子切换 manifest/检查点 → 固定 URL 读回。这是“无业务变化则 archive 字节不变”规则唯一的一次性例外。schema 4 基线下普通日更直接失败，必须先完成迁移。
   - **迁移边界表（只证明用得到的日子，不提交完整日历）**：现有版本边界均为合成午夜，换算为“上一交易日 21:00”只需要每个**不同变更日 D** 的上一交易日 T，而不是全部历史交易日。提交临时配置 `config/migration-boundaries.json`，每条为 `{ trading_date: D, previous_trading_day: T, skipped_weekdays: [{ date, holiday_notice }], evidence: { T 的六所官方日度参数原件 SHA } }`，另单列 `history_start` 一条。它把“完整交易日历是否正确”缩小为每条边界的双向证明：
     - **在场证明**：T 确为交易日——本地存有 T 日六所官方日度参数原件（与生产采集同一来源），记录其 SHA；
     - **缺席证明**：T 与 D 之间没有其他交易日——区间内每个工作日都列入 `skipped_weekdays` 并指向交易所官方休市公告；周末（含调休上班的周末，期货一律不开市）不单列；
     - **独立交叉核对（仅本地、生成时）**：生成工具同时用第二数据源核对——天勤 TqSdk 公开的中国期货假日表（TqSdk 自身交易日历所用）与本仓库 `config/update-calendar.json` 的 2026 部分；三方（本地原件在场、官方公告、第二数据源）任一不一致即停止生成并人工裁决，裁决结果写入该条的备注。第二数据源只用于发现分歧，不作为采信依据，也不在 CI 中访问。
     - **CI 机械校验**：转码入口先校验边界表与 archive 精确对应——表中 D 的集合等于 archive 内全部不同午夜边界日期加 `history_start`，不多不少；每条 `T < D`、T 为工作日、`(T, D)` 内工作日恰好等于 `skipped_weekdays`；若 T 本身也是某条的 D 或某条的 T，跨条目必须自洽（同一日期不得既被列为休市又被列为交易日）；且与 `config/update-calendar.json` 重叠的日期结论一致。任一不满足即整轮失败。
     - 它只服务这一次转码，**不是**长期交易日历，日更不读取它（日更仍用批次 `previous_through`/`trading_days` 定上一交易日，该来源本身即官方实际采集结果，不存在本风险）。
   - **转码规则**：午夜边界 `D 00:00` → `trading_date = D`、`effective_from = prev_trading_day(D) 21:00`（T 取自边界表）；官方非午夜 spec 时刻保持原时刻，`trading_date` 取日历日若时刻不晚于当日日盘收盘、否则取下一交易日，此类条目逐条列入转码报告；到期截止 `after_expiry` 生成 `trading_date_to = 到期日次日`；`history_start_instant = prev_trading_day(history_start) 21:00`。任一边界日期不在边界表中即整轮失败。转码不得新增/删除/合并版本（版本数、contract_id 一一对应），仅允许边界字段换算、`FeeSpec` 规范化、已知单位 `raw_text` 丢弃以及 §7 删除的 6 个冗余/死字段剔除。发布前离线等价校验：对历史内每个交易日、每个合约，旧 archive 的日期查询与新 archive 的 `fee_on`/`spec_on` 结果逐字段一致（`FeeSpec` 规范化差异除外）；另对每条边界生成时刻维度探针——`T 14:59`（T 日盘末）必须命中旧版本、`T 21:00` 与 `D 09:00` 必须命中新版本，以此把边界表与新 archive 的时刻区间绑定并写入转码报告。
   - **清理**：迁移读回通过后，下一个提交删除 v4 解码器、`config/migration-boundaries.json`、`migrate_schema5` 输入及其测试；`source_versions` 不记录该临时表。此后仓库内不存在任何 schema 1–4 代码或数据路径。
1. crate：领域类型（去 6 字段与 builder）→ 删死模块/旧 example → 精简依赖树（默认 5 依赖）→ wire v5 规范二进制单路径 → 查询扁平化与内部去重 → 同步下载（ureq，先验证重定向/证书/代理，不行退 reqwest::blocking）；
2. daemon：`load_archive` 边界解析文本日期/JSON（`FeeSpec` 新枚举形状，存量 SQLite JSON 需一次性迁移或重建）、导出改用 `FeeArchive::encode()`、约 17 处 `derive_underlying_symbol` 迁移、两处合成午夜边界改为上一交易日 21:00 的 `effective_from`（依据采集交易日列表定上一交易日）、关闭版本时同步写 `trading_date_to`、导出 `history_start_instant`；
3. py 绑定按 §8 适配；
4. 测试：旧 fixture 字节解码等价性（离线验证后删除 fixture)、新编码 roundtrip、fee/spec 语义表逐行用例、游标跨日与单调性、Client refresh 句柄语义、Python 场景测试，以及夜盘验收场景（周五 21:30/周六 01:00 归周一版本、长假前夜盘归节后首个交易日、无夜盘品种次日 09:00 归当日、游标在 21:00 切换且不拒绝跨午夜 tick）、到期截止、仅 spec 变更时游标切换、首日前夜盘不报 `BeforeHistory`、`FeeSpec` 零值规范化与转码版本数一一对应；
5. README、`docs/client-api.md`、`docs/archive-format.md`、`docs/deployment.md`、`docs/releasing.md` 与 `AGENTS.md`（“wire schema 保持 4”“当前 0.x 阶段”等条款）按新 API 与版本策略重写；发版说明点名“须升级 SDK 一次读 schema 5”并写明“先发 SDK、后切数据”的时序。

## 11. 风险

- ureq 是新依赖（换来删除 tokio+reqwest，依赖树净变小），其重定向/证书/代理行为须实施前实测，不合要求时以 `reqwest::blocking` 替代（接口不变）；同步调用在 async 上下文必须 `spawn_blocking`，属文档责任；
- 无外部用户遥测：删除项依据仓库内四类场景原型，crates.io 下游用户若存在需在 1.0 发布说明中逐项给出迁移写法（§4 每项均有等价替代）；
- daemon 存量 SQLite 中 `FeeSpec` JSON 是唯一的落盘格式迁移点，旧库不可直接读；
- 历史转码的时刻维度正确性取决于 `config/migration-boundaries.json`：某条 T 错一天会使该变更点前后约一个交易时段的夜盘/日盘归属错位（日期查询不受影响）。处置：① 风险面从“全部历史交易日”缩小到“变更日的上一交易日”；② 每条以官方原件在场 + 官方休市公告缺席双向证明，并与独立数据源交叉核对；③ CI 机械校验边界表与 archive 一一对应及跨条目自洽；④ 若发布后仍发现错误，修正只是一次不动 SDK 的数据修订发布（调整对应版本的 `effective_from`/`effective_to`），影响面限于该变更点邻近时段的时刻查询与游标。
- `time` 0.3 成为 1.0 的公开依赖（见 §3），其不兼容大版本只能随 future-meta 2.0 跟进。
