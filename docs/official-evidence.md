# Official historical-fee evidence

本文仅保留仍有效的官方证据原则。早期的期货公司公告爬虫（`scan-announcements`）、独立证据暂存/应用/导入命令（`stage-official`、`retain-official-snapshot`、`apply-verified-official`、`import-*`、`repair-review-history`、`migrate-contract-specs` 等）已在 Phase 8 清理中退役，命令块与历史审计快照（候选计数、SC/LU 缺口与积压、SHFE 发现记录）已删节，全文见 git 历史。当前覆盖以线上 `update-state.json`（`docs/deployment.md`）为准，不得以本文历史快照推断；当前本地 SQLite 重建、导出与核验使用启用 `--features sqlite-tools` 的 `rebuild-collected` / `export` / `verify-collected`（见 [官方数据重建说明](official-rebuild.md)）。

历史费率变更在退役前的暂存流程中先暂存于本地 `data/official-evidence.sqlite`（与维护库分离，从未导出到 Pages）；候选证据库不影响生产日更的官方参数更新。

## 证据原则

- **原始 URL 与摘要**：`canonical_url` 只接受交易所原始 URL。HTTPS 为必需，除非 CFFEX、DCE、GFEX 主域名仅提供 HTTP——这类历史公告与参数文件保留其 `http://` URL 原样，不虚构 HTTPS 等价地址；其他交易所拒绝 HTTP。`mirror_url` 仅便于取回。SHA-256 必须按从 `canonical_url` 取回的精确字节计算，不得抄自其他页面或第三方转载。
- **HTTP 例外的边界**：CFFEX/DCE/GFEX 的 HTTP 证据没有传输层真实性保证。须保留精确下载字节，并在暂存或晋级前人工复核内容、URL 与摘要。该例外只允许隔离的证据暂存，不允许直接用于生产晋级。
- **文档配对**：每条暂存调整至少包含一个费率字段；`verified` 还须同时具备两份第一方文档——生效日期公告（`notice`）与费率表或生效日参数文件（`fee_schedule` 或 `settlement_parameter`）。`verified` 只表示文档配对齐全，不表示 daemon 已 OCR 或推断文档内容。原件按 SHA-256 保存在本地未跟踪目录，晋级审阅前须人工复核费率、单位、生效时间与合约清单。
- **只证明原文所述字段**：省略未变化或未声明的字段，不得推断。已暂存的调整不是完整费率规则，不能导出。

## 证据分级

两级证据可在审阅副本中物化为完整费率元组：

- `paired_official`：生效公告与费率表/参数文件配对；
- `official_parameter`：保留的第一方参数表直接列明完整开仓、平昨、平今三腿与明确单位。

`official_parameter` 置信度更低，仅在没有配对公告时适用，并须在导入器校验交易所 URL、原文 SHA-256、完整元组与单位后使用；它不能覆盖 `paired_official` 版本。相邻观测仅在后一版本无保留证据时合并，已有证据的版本保持可追溯；保留区间内与第三方冲突的行原子移除。同一生效时点费率元组相同则追加证据链接，不同元组为硬冲突。不得为使导出通过而删除孤立证据或改动 `first_seen_at`/`last_seen_at`。

交易所字段映射（物化时适用）：CZCE 将「交易手续费」映射为开仓与平昨、「平今仓手续费/日内平今仓交易手续费」映射为平今；「绝对值」为元/手，「比例值」为成交额万分比，早期无模式列的页面在其说明中明确为元/手。GFEX 将 `openFee`、`offsetFee`、`shortOffsetFee` 分别映射为开仓、平昨、平今；「绝对值」为元/手、「比例值」为成交额万分比，显式数值零保留为 `FeeSpec::Zero`。这类费率页不声明乘数与最小变动价位，不能据此提升规格历史的官方溯源等级。

只有 manifest 中 `ok` 的行构成证据；`official_empty` 或 `pending` 行仍属覆盖缺口，不能据此声称完整。

生命周期与规格证据独立于费率证据，仍遵循同一原则：逐合约保留带 URL/摘要的生命周期与规格原件，区间须覆盖完整上市生命且无缺口，具体当前导入路径见 [官方数据重建说明](official-rebuild.md) 与 `scripts/collect_contract_specs.py`（见 `scripts/README.md`）。
