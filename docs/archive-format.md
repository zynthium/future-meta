# Archive Wire Schema 5 与历史编码规范

`future-meta` `0.10+` 起采用 **Archive Wire Schema 5**（`SCHEMA_VERSION = 5`），不向后兼容 Schema 1–4。

## 二进制帧头与编解码边界

Schema 5 的私有传输规范实现在 `crates/future-meta/src/wire.rs`（`FeeArchive::encode(&self)` 与 `FeeArchive::decode(&[u8])` 为唯一公开入口）：

1. **压缩外层**：bincode (`bincode::config::standard()`) 编码字节经 **zstd level 19** 压缩。
2. **解压安全上限**：`zstd` 解压与 `bincode` 反序列化均施加 **`64 MiB`（`67,108,864` 字节）** 有界流式读取上限；`FutureMeta::from_encoded_file` 流式读取 `File`，拒绝解压炸弹或超限输入。
3. **帧头与判序**：
   - 第一个字段固定为 `schema_version: u32 = 5`，保证 `0.9.x` 客户端读取 Schema 5 字节流时可靠触发 `UnsupportedSchemaVersion { found: 5, supported: 4 }`；
   - 紧接 `magic: [u8; 4] = *b"FMET"` 与 `flags: u32 = 0`（任意非零未知 flag 报 `CorruptArchive`）。
   - 解码判序：`1..=4` 直接返回 `UnsupportedSchemaVersion { found, supported: 5 }`；`>= 5` 先校验 `magic == *b"FMET"`（防止将随机 zstd 数据误判为更高版本），再校验 `schema_version == 5`。
4. **独立 Wire 枚举与表结构**：
   - 保留独立 `WireFeeSpec` 与 `WireTradingStatus`，与公开类型解耦；
   - 删除日期字符串池、`original_order`、`rule_hash`、`is_main_contract`、`source_updated_at` 与 `Contract.{lot_size, tick_size, active}`；
   - 日期编码为 `i32` Unix epoch days（值域 `0001-01-01..=9999-12-31`），业务瞬间（`history_start_instant`、`effective_from/to`）编码为 `i64` Unix 整秒（拒绝非整秒），仅 `generated_at` 编码为 `i64` Unix 纳秒保留微秒/纳秒源精度；
   - 规格、费率、保证金按位模式去重入字典；`specs` 采用平铺字典引用记录，`fees` 按合约分组并存储首项 `(first_day: i32, first_sec: i64)` 加无符号增量 `(u32, u64)`（全部采用 `checked_add`），交易日与切换时刻两轴分别独立存储显式 `end_overrides`。
   - 拒绝尾随字节、非法字典索引、越界日期与算术溢出（统一返回 `CorruptArchive`）。

## 规范序与 13 条模型不变量

`FeeArchive::canonicalize()` 将 `contracts` 按 `id` 升序、`specs` 与 `fees` 按 `(contract_id, effective_from)` 升序排列。`encode`、`decode` 与 `FutureMeta::from_archive` 共用 `FeeArchive::validate()` 强不变量检查，主要校验规则（完整枚举见 `InvalidArchiveError` 16 个变体）：

1. 合约 `id` 唯一；同名多代合约必须具备完整且互不重叠的 `[listing_date, expiry_date]` 闭区间，跨代 `specs`/`fees` 的时刻范围不得重叠；
2. 若存在 `listing_date` 与 `expiry_date`，须满足 `listing_date <= expiry_date` 且 `expiry_date` 的 `21:00:00+08:00` 落在 `Timestamp` 值域内；
3. 所有 `specs`/`fees` 引用的 `contract_id` 均存在于 `contracts`；
4. `lot_size` / `tick_size` 有限且 `> 0.0`；`buy_margin_percent` / `sell_margin_percent` 均须存在（非 `None`）、有限、非负（排除 `-0.0`）且 `<= 100.0`（Wire Schema 5 `margins_dict` 保持 `Vec<(Option<f64>, Option<f64>)>` 线格式不变，兼容现网数据包）；
5. 所有 `FeeSpec` 为规范形式（正/负零费率统一为 `FeeSpec::Zero`，不允许 `CnyPerLot(0.0)` 等冗余零腿或负数/`NaN`/`Inf`）；
6. 全部业务边界均为整秒（`subsec_nanos() == 0`），仅 `generated_at` 可带亚秒；
7. `fees` 非空，`history_start` 与 `last_fee_change_date` 精确等于全库最小/最大费率起始交易日，且 `history_start_instant` 不晚于 `history_start 00:00:00+08:00` 且不早于首个起始日的任一版本；
8. 每条版本的起止区间两轴同步开闭、严格递增，且 `effective_from` 满足交易日防漂移边界；
9. 同合约按 `effective_from` 排序后两轴均严格不重叠（`prev.to <= next.from`，允许真实停牌空档）；
10. 每条 `ContractFee` 的完整 `[trading_date, trading_date_to)` 与 `[effective_from, effective_to)` 均被同合约 `ContractSpec` 连续覆盖，不得出现规格缺口；
11. `contracts`、`specs`、`fees` 满足非降序规范顺序（`encode` / `decode` 不隐式重排调用方输入）；
12. 所有版本起始交易日不早于 `listing_date`；已知到期日 `E` 时版本必须同步在 `(E.next_day(), E 21:00:00+08:00)` 封口或提前封口（禁止开放到无穷）；
13. 所有合约必须有规格；仅允许 `listing_date > last_fee_change_date` 的预上市待观测合约暂时没有 `fees`。

### 合约生命周期字段语义

- `Contract.listing_date` 是挂牌/首个可交易日；`Contract.expiry_date` 是最后可交易日（退市/不可交易边界），该日仍可交易，版本区间最晚封口到 `expiry_date.next_day()` 的 `21:00:00+08:00`。两者构成闭区间 `[listing_date, expiry_date]`，驱动不变量 1/2/12 与 `resolve_on` 选代；`None` 表示该端未限制（仅单代合约在构造时允许，生产快照两端均有值）。
- Wire Schema 5 的 `Contract` 刻意只保留 `id`、`symbol` 与生命周期边界，不包含交割日期（首个/最后交割日），也不包含可派生的展示字段；如需加入需新的 wire schema 主版本。本地 `collect_contract_specs.py` 仅在 SHFE/INE 的官方 CBI `ENDDELIVDATE` 上保留 `last_delivery_date`，其余交易所保持为空，不按规则推算。
- 到期日若来自规则与已授权假期假设，假设不写入 archive，而记录在 `update-state.json` 的 `exceptions.assumed_expiry`，由 `CoverageReport.assumed_expiry` 暴露。

## Schema 5 `manifest.json` 规范

```json
{
  "schema_version": 5,
  "data_version": "2026-12-10T18:50:43.459459+08:00",
  "generated_at": "2026-12-10T18:50:43.459459+08:00",
  "history_start": "2018-01-02T00:00:00+08:00",
  "history_end": "2026-12-10T00:00:00+08:00",
  "artifact": "latest.fmeta.zst",
  "sha256": "<64-char lowercase hex>",
  "size": 160967,
  "mirrors": [
    "https://github.com/zynthium/future-meta/releases/download/data-.../latest.fmeta.zst"
  ]
}
```

- 删除 `fee_effective_from` 字段；
- 客户端校验 `manifest.schema_version == 5`、`artifact == "latest.fmeta.zst"`、`mirrors` 非空且仅含 `http`/`https`、下载字节长度与 SHA-256 精确匹配，并在解码后核对 `manifest.generated_at`（按 `Timestamp` 瞬间等价）、`history_start` 与 `last_fee_change_date` 一致。

## Daemon 导出与离线检查工具

维护库迁移与 Schema 5 导出命令如下（使用隔离副本或测试输出目录）：

```bash
cargo run --release -p future-meta-tools --features sqlite-tools -- export \
  --db data/rebuilt.sqlite --out data/exported-v5

cargo run --release -p future-meta-tools -- inspect-archive \
  --archive data/exported-v5/latest.fmeta.zst --out data/exported-v5/inspect.json
```

历史一次性 Schema 4 → 5 迁移命令 `migrate-schema5` 与等价门禁 `verify-schema5-equivalence` 已完成生产切流与首次日更验收，并已随阶段 8 清理移除（迁移桥设计与清理清单见 git 历史）。
