# 从官方采集输出重建 SQLite

`rebuild-collected` 只接受采集输出、来源账本和保留原件；不接受旧 SQLite 作为输入。输出文件必须不存在，完成校验后才从临时文件重命名。

## 生成可追溯的结算输入

```sh
python3 scripts/collect_settle_params.py --offline \
  --start-date 2020-01-01 --end-date 2026-10-15 \
  --output-dir data/rebuild-20261018/settle_params \
  --raw-dir data/settle_params/raw --evidence-dir data/official-evidence \
  --futures-only --forward-fill-cffex \
  --provenance-dir data/rebuild-20261018/evidence
```

采集器保留实际解析的官方响应字节、URL、SHA-256、报告日期及输出 CSV 摘要。CFFEX 的日表引用对应日期之前最近的完整变更快照；INE 分别引用共同手续费源和独立保证金源。原始缓存缺失或摘要不符时中止，不补旧 CSV。

合约元数据及规格使用 `collect_contract_specs.py` 的当前输出。调用者应先完成其来源和覆盖复核。用户授权的2027年推算到期日保留 `calendar_assumption`，不作为交易所确认日期。

## 新建数据库

```sh
cargo run --release -p future-meta-daemon --features sqlite-tools -- rebuild-collected \
  --metadata-dir data --settle-dir data/rebuild-20261018/settle_params \
  --settlement-sources data/rebuild-20261018/evidence/settlement_sources.json \
  --out data/rebuilt-20261018.sqlite
```

导入投机多空保证金率、普通开仓、平昨、平今、日内开仓费。任一已发布费率或投机保证金变化都会创建新版本，价格变化不创建版本。零值与未知值区分；来源未提供日内开仓费时保留 `None`，不擅自等同普通开仓费。费率单位沿用采集 CSV：金额元/手、比例万分比、保证金百分点。

`official_observations` 逐交易日关联版本、输入文件行号、手续费与保证金原件；`rebuild_inputs`、`retained_parameter_documents` 记录保留文件摘要。套保率等额外原始字段仍可由该原件及输入行定位，不冒充客户端已有的投机费率字段。

`rebuild_contract_provenance` 保留每字段来源和推算假设；`rebuild_spec_provenance` 保留完整原始规格行，包含结算阶段、夜盘实际瞬间和适用交易日。明确的瞬间保持原时间；只有“结算后”且无精确时间的规格边界，按原件给出的下一适用交易日进入日度查询索引，不伪造结算钟点。原阶段可从来源表读取。

历史费率按官方参数的交易日观察构建，以北京时间当日零点作为日度索引，不声称恢复了未提供的盘中调整时刻。已到期版本截止于到期日后一天；在采集截止日仍存续的合约保留最新开放版本，后续新数据才关闭该版本。数据的实际观测截止日记录在 `rebuild_summary`。

输出通过 SQLite 完整性、外键约束、版本区间及原件关联检查后才写入目标路径。构建成功不自动替换原库，也不部署。

## 客户端 archive Schema 5 与本地导出

Wire Schema 5 采用共享规格/费率/保证金字典、分合约时间戳与交易日增量编码以及规范排序（按 ID / `(contract_id, effective_from)`），不向后兼容 Schema 1–4；详见 [格式说明](archive-format.md)。

`ContractFee` 保留多空投机保证金率与独立 `intraday_open_fee: Option<FeeSpec>`，`PreparedFee::intraday_open_amount` 返回 `Option<f64>`（未知费率不返回假零值）。`db::ensure_schema` 在旧维护库上自动把 `contracts` 从 `UNIQUE(symbol)` 迁移到部分唯一索引 `idx_contracts_symbol_listing(symbol, listing_date) WHERE listing_date IS NOT NULL` 以支持同名跨年代合约。

发布 Schema 5 artifact 需要客户端升级至 SDK `0.10+`（`0.9.x` 会返回 `UnsupportedSchemaVersion`）。本次本地重建不会自动发布。

```sh
cargo run -p future-meta-daemon --features sqlite-tools -- export --db data/rebuilt-20261018.sqlite --out data/rebuild-20261018/public
cargo run -p future-meta-daemon -- inspect-archive --archive data/rebuild-20261018/public/latest.fmeta.zst --out data/rebuild-20261018/public/inspect.json
```

普通 Rust 构建检查不需要 Python；Python 用于官方在线/离线采集、元数据生成及增量更新。上述本地 SQLite 命令（`rebuild-collected`、`export`、`verify-collected` 等）需显式启用 `--features sqlite-tools`，仅供本地历史重建与诊断；日常自动更新仅编译并使用默认纯 archive 核心（`update-archive` 等），不使用维护库，见 [部署说明](deployment.md)。

## 月均价合约的离线历史增补

大商所 `l/pp/v` 的 F 合约使用独立的官方规则：5 吨/手、最小变动价位 1 元/吨，最后交易日为合约月份前一个月的最后交易日。规格来自各自合约原件；挂牌周期与首批合约见[上市通知](http://www.dce.com.cn/dce/content/2025/ywggytz/18623631.html)。内部规则键为 `l-F/pp-F/v-F`，不能匹配普通合约规则。每次日更从同一份 DCE 响应保留这些参数，不新增请求。

首批合约实际从 2025-10-28 21:00 开始交易，归属 2025-10-29 交易日。规格原始瞬间（`2025-10-28T21:00:00+08:00`）与适用交易日（`2025-10-29`）在 Schema 5 中双轴精确对齐；手续费从首条官方日度观测 2025-10-29 开始，按纯交易日历边界映射到 `2025-10-28T21:00:00+08:00`，不推测盘中费率。SDK 的 `fee_on*` / `spec_on*` 接收显式交易日，`spec_at*` / `FeeCursors` 接收精确 `Timestamp`。

先用保留原文生成新增合约的规格、生命周期、参数及来源账本，再通过 `rebuild-collected` 和 `verify-collected` 构建仅包含新增合约的本地增补 archive。合并时绑定当前线上 archive SHA 和检查点：

```bash
cargo run -p future-meta-daemon -- extend-archive \
  --archive data/current/latest.fmeta.zst \
  --supplement data/supplement/latest.fmeta.zst \
  --baseline-sha256 <当前manifest中的SHA> \
  --checked-through <当前checked_through> \
  --out data/extended-public
```

`extend-archive` 只处理本地已审阅 archive，不采集、不发布。它拒绝同代码重叠生命周期、错误基线和检查点之后的手续费；只为新增合约分配新 ID，既有合约、手续费和规格版本保持原值，并对修改后的 archive 显式执行 `canonicalize()`、`validate()` 与 Schema 5 编码。此操作不代表一次新的六所检查，发布时不得推进 `last_success_at` 或 `checked_through`。2027 年生命周期假期假设继续保留标签。

客户端升级至 SDK `0.10+` 后，Schema 5 下每日兼容数据与月均价合约继续使用同一 wire 协议，不维护旧版本兼容包。

## 发布校验及覆盖边界

```sh
cargo run -p future-meta-daemon --features sqlite-tools -- verify-collected --db data/rebuilt-20261018.sqlite --out data/rebuild-20261018/public/coverage.json
```

0.4.0 使用 schema 3，0.5.0 导出 schema 4。当前流程验证采集库关联，失败时保留诊断，不恢复旧第三方基线。

以下数字是 2026-10-18 发布的历史快照，当前完整核验日期以数据分支 `update-state.json` 为准，历史覆盖缺口不能据此消除：
2026-10-18 发布含 1,199,203 条观测、47,055 个参数版本；16 个合约在上市日至首条
官方参数观测前留有空档，147 个合约无日记录。2020-01-01 为休市日，首条观测为
2020-01-02。原严格覆盖审计仍可报告缺口；本发布不宣称所有合约自上市起完整覆盖。
