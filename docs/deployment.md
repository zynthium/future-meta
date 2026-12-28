# GitHub 增量更新与数据发布

代码提交、普通 CI、SDK 版本选择与标签发布见 [提交和发布规则](releasing.md)。本文描述独立的数据日更、Schema 5 索引结构与线上分发机制。

## 分发结构

- 客户端 archive：同仓库不可变 `data-<UTC时间>-<SHA前缀>` Release 附件 `latest.fmeta.zst`（Wire **Schema 5**）。
- 固定索引：`https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json`。
- 检查状态：同目录 `update-state.json`（`schema = 2`）。
- `data` 为独立根提交的数据分支，只存上述两个 JSON。`calendar` 为独立根提交的已核验日历分支，只存 `update-calendar.json`（由 `sync-calendar.yml` 每年经 `GITHUB_TOKEN` 非强制快进更新，不改写 `main`）。`main` 保存代码、`config/official-rules.json` 与离线日历基线 `config/update-calendar.json`，不提交 archive、SQLite 或原件。

数据 Release 设置 `--latest=false`，SDK Release 的 Latest 独立保留。历史原件、逐日观测、审计队列与 SQLite 只在本地留存，日更不依赖它们。

## SDK 与检查状态

Wire Schema 5 archive 需要 `future-meta` `0.10+` SDK（`0.10.x` 为 `1.0` 冻结前的试运行系列；旧 `0.x` 客户端会因 `schema_version = 5` 返回 `UnsupportedSchemaVersion`）。升级到 `0.10+` 后，每日兼容数据更新不再要求升级 SDK。客户端默认使用固定索引，也可显式配置：

```rust
let config = future_meta::DownloadConfig::default()
    .with_manifest_url("https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json");
let meta = future_meta::load(config)?;
```

长驻进程使用 `future_meta::Client::load(config)` 并在显式刷新点调用 `client.refresh_snapshot()`（或 `client.refresh()`）：HTTP `304` 或 SHA 未变时返回 `Ok(None)` / `Ok(false)` 并保留现有快照、连接池与句柄；SHA 变化时先完成 SHA 校验、Schema 5 解码、manifest 一致性核对与内容寻址缓存提交，再原子切换快照并返回 `Ok(Some(new_meta))` / `Ok(true)`（此时应调用 `cursors.rebind_to(&new_meta)` 原子迁移游标或重新映射 `ContractHandle`）。核查六所覆盖度与例外标签可调用 `client.fetch_update_state()`（条件 ETag 缓存，不更换快照）。详见 [客户端 API](client-api.md)。

`manifest.generated_at` 是当前 archive 的生成时刻；`manifest.history_end` 表示最后一条费率版本的起始交易日（对应 `FutureMeta::last_fee_change_date()`），**不表示**最后核验日期。核验进度读取 `update-state.json`（`schema = 2`）：

- `last_attempt`：时段标识、开始/结束时间、结果、Actions run URL。硬终止可能留下 `running`，须查看对应 run。
- `last_success_at`：最近日度参数检查成功时刻；无业务变化也更新，不表示规格文档重新核验。
- `checked_through`：六所日度参数完整核验到的交易日，原子推进。
- `archive_sha256`、`current_release`、`previous_release`：检查点对应的数据。
- `exceptions`：`assumed_expiry` 与 `without_observations` 均使用跨年代稳定键 `"{symbol}@{listing_date}"`（如 `"CFFEX.IC2702@2026-12-21"`）绑定具体交割批次与日历假设，避免同名跨年代合约复用错误假设。
- `source_versions.cffex_snapshot`：已核对的有效中金所参数快照。
- `source_versions.new_products`：按需自动接入的官方新品种规则、原件 URL/SHA、明确上市批次、生命周期和绑定校验；不含原文，仅随六所完整批次成功推进。
- `source_versions.specifications`：静态规格采用 `approved_rules` 模式，记录配置 SHA、`approved_through` 和 `live_check_performed=false`。日更不会推进规格批准日期；独立规则审阅时间保存在本地 `rule-audit.json`。
- `retired_releases`：已被替换且待清理的旧数据版本，不包含未发布完成的上传。
- `transport_health`：六所主机、三种 runner、三种客户端的有界成功/失败/耗时统计（不含公开代理出口的尝试，其仍计入请求账本预算），仅用于后续选择，不保存响应正文、Cookie 或逐日观测。

## 日更流程

工作流 `.github/workflows/update-fee-data.yml` 使用内置 `GITHUB_TOKEN` 的 `contents: write`；checkout 不持久化凭据。生产 workflow 全程串行，旧任务不取消。

1. 离线日历目标计算与准入校验（`update_admission.py`）：在 `republish_current != true` 时先由 `calendar_branch.py materialize` 将 `main` 的 `config/update-calendar.json` 基线与 `calendar` 分支增量合并（`offline_smoke` 仅用本地基线、零网络请求），写入本轮临时 `data/official-update/calendar.json` 并通过 `FUTURE_META_CALENDAR_PATH` 与 `session.json` 中的 `calendar_sha256` 绑定跨 runner 复用（禁止覆盖已有基线年份，远端新增年份须带双所 `verification_sources`）；严格校验 `{normal, republish_current, offline_smoke, health_only}` 1-of-4 互斥，且禁止在非 `normal` 模式传入 `force_retry`；先按合并后的准入日历校验当前年份覆盖，并以北京时间 `18:30` 为切日线计算 `target_through`（`18:30` 前仅到前一个已完成交易日，`18:30` 起包含当日若为交易日）。准备阶段通过后才提交一次 `running`（`slot` 形如 `YYYY-MM-DD:aN`）；所有 runner 使用同一轮身份。
2. 普通 `data_branch.read` 只接受 Schema 5 `manifest` 与 `schema = 2` `update-state.json`（先于写 `last_attempt` 失败阻断）。若 `checked_through >= target_through`，直接返回 `already_checked`（零官网请求、即使传 `force_retry=true` 也跳过）；若同一/最近未完成尝试处于 `failed` / `running`，默认从 `started_at` 起算强制 30 分钟冷却（旧失败记录缺失时回退 `finished_at`；`cooldown_active`）且同目标自动重试最多 3 次（`retry_budget_exhausted`），仅手动排障可传入 `force_retry=true` 绕过；通过后才校验匹配执行代码的完整 `verified_ci`，随后安装 Chrome、准备 Rust 并启动更新。
3. 下载并验证上一版 Schema 5 客户端 archive，以历史统计选择 Ubuntu/macOS 主、备用 runner；Windows 固定为第三候选，只在前两阶段报告可恢复传输失败后启动。硬中断不能证明预算完整时直接失败。
4. 主机串行获取六所参数及日期匹配的 CBI，每个逻辑请求跨最多三个 runner 接续：主 runner 在两个 HTTP 客户端中按健康评分择优，后续 runner 从尚未尝试的客户端中择优；走 HTTP 客户端（`requests` / `curl_cffi`）的请求在当前 runner 先直连 1 次，失败后从本 runner 缓存的 `proxy-scraper` 代理池最多轮换 3 个不同出口代理，仍不通再交接下一个 runner（Chrome 回退与 DCE 浏览器会话不走代理轮换）。每次 handoff 携带原始官方响应缓存和已消费账本，成功缓存直接复用，不重取已成功文件；所有交易所完成后统一执行六所业务校验，随后发布。GFEX 的 Chrome 客户端先 HTTP 首页（失败回退 HTTPS）完成 EdgeOne challenge，再优先以共享浏览器 cookie 的 Playwright 请求上下文提交数据表单；即使返回 5xx，也在同一逻辑尝试内转入受限顶层表单请求；其他 challenge/HTML/非 200 响应同样使用顶层表单，challenge 最多重放一次，不额外消耗跨 runner 槽位。GFEX API 请求设置业务页 `Referer`、`Origin` 和 `Accept-Language`；请求上下文与表单路径分别记录状态、耗时、响应类型、`Server` 和 `EO-LOG-UUID`，不记录响应正文或 Cookie。浏览器仅允许官方域名与 challenge SDK。
5. `incremental_inputs.py` 按 `(symbol, listing_date)` 交割身份和适用区间定位 `archive["specs"]`、传播已有合约的官方到期日修订，并将四腿费率以 Schema 5 externally tagged JSON（`0.0` 输出 `"Zero"`）写入 `batch.json`（仅官方明确时刻写入 `spec_effective_at`，其余传 `null`）。中金所基线由 `archive["fees"]` 恢复并核对目录及历史快照 SHA。
6. 未知新品种只在官方合约原件与上市通知完整一致时通过 `new_product_admission.py` 自动接入；既有已知品种规则缺口或冲突仍停止整批。
7. Rust `update-archive` 验证完整六所快照、按 `(symbol, listing_date)` 匹配或校验不重叠新代、按 §4.3 纯交易日历边界计算两轴并联动更新到期封口，在 `changed == true` 时调用 `canonicalize()`、`validate()` 并保留纳秒级 `generated_at` 编码为 Schema 5 archive。`without_observations` 集合必须精确等于 `archive` 中无费率且 `listing_date > checked_through` 的待上市合约。
8. 无变化只更新状态，archive 字节、SHA、`generated_at`、manifest 和数据 Release 不变。有变化先上传不可变附件并公开读回验证，再一次提交切换 manifest 和成功检查点。
9. 固定 raw 入口可能有 CDN 延迟。公开读回一致后，自动清理仅保留 `current_release`（当前最新）与 `previous_release`（上一版本），并删除更早记录为已退役的受管旧数据版本（保留未完成发布的上传及所有 SDK Release）。注意区分**协议不可变**（每个 `data-*` Release 附件按内容 SHA 前缀命名且不覆盖）与**平台不可变**（在 GitHub 仓库设置开启 Immutable Releases，使已发布 Tag 与资产受平台强制锁定，删除旧版后 Tag 亦不可复用）；因为更早的 `data-*` Release 会被自动清理，每个新 archive 虽已包含 `2016-01-04` 至今全量历史，但需要长期字节级复现特定历史发布的下游用户应在本地保存对应 `.fmeta.zst` 快照。
10. 更新任务结束后用 Git API 重新读取六所检查点，必须达到 admission 记录的目标交易日。

完整离线测试由普通 `ci.yml` 执行，生产采集不重复运行整套测试。admission 要求 `main` 的成功 push CI 包含成功的 `code` job，且该 commit 是当前代码的祖先、到当前 commit 只含文档变化。纯文档 CI 不能掩盖未经验证的执行代码。

所有走 HTTP 客户端（`requests` / `curl_cffi`）的交易所及规则/目录请求，在单个 runner 上先直连 1 次；直连失败后，可通过 `proxy-scraper`（`scripts/proxy_pool.py`）的进程内缓存代理池轮换最多 3 个不同出口 IP 的公开 IPv4 HTTP 代理：只接受每小时列表中 `basic`/`confirm`/`content` 检查均通过且未标记 `blocklisted` 的候选，HTTPS 目标同时要求通过 `https` 检查；优先非机房、7 天/24 小时在线率高、低延迟并去重出口 IP；使用前先从本 runner 经中性 canary 确认代理仍可用且出口 IP 与列表一致，已验证代理在本 runner 进程内复用，对某主机失败的代理按主机拉黑不再复用。列表不可用或无可用代理时立即结束本 runner 代理轮换并交接下一个 runner；所有代理响应同样须通过各自正文/结构校验（HTTPS 由本地校验证书，GFEX 明文 HTTP 由 `require_gfex_settlement` 完整 JSON、`code`、`trade_date` 与行解析校验保护），代理地址不写入公开检查点、健康摘要或日志。DCE 浏览器会话与 Chrome 回退不走代理轮换；Windows runner 继续作为第三候选。

## 交易所访问窗口

主要由 Cloudflare Worker（`infra/cron-dispatcher`）在北京时间工作日 `18:50`（盘后主采集）、`19:25`（晚间自动兜底）、`08:05`（工作日早晨幂等兜底补采——若前晚已追平则零请求退出）以及 `20:17`（只读健康检查）准点触发；GitHub Actions 仅保留 `20:17` 只读健康检查 `schedule` 兜底，避免双套定时重复触发，且周末与凌晨不设自动定时。

[GitHub 的定时事件可能延迟甚至丢弃](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#schedule)。工作流 `20:17` 只读健康检查即使延迟也不会启动采集，仅判断当前是否已过最近应结交易日的 `20:10`（含节前无夜盘的交易日）以及 `checked_through` 是否落后。

定时调度与准入边界已解耦：任何时刻触发均可按 `18:30` 切日线计算 `target_through` 并在确认确实滞后、未处于从尝试开始起算的 30 分钟冷却期且未耗尽同目标 3 次自动重试预算时发起有界补采（手动排障可通过 `workflow_dispatch` 输入 `force_retry=true` 跳过冷却与自动重试上限，但已追平仍严格返回 `already_checked`）。每轮采集共享 `FUTURE_META_ACCESS_DEADLINE = now + 30 分钟` 硬截止（交接复核要求当前仍在截止前且 `deadline <= started_at + 31m`、`days[-1] <= target_through`）。普通逻辑请求按方法、URL、表单/JSON（包含日期）识别跨最多三个 runner 接续（主机在 `requests`/`curl_cffi` 间按健康评分择优，后续 runner 在尚未尝试的客户端中择优；HTTP 客户端在当前 runner 直连失败后最多轮换 3 个经本 runner canary 校验的 `proxy-scraper` 代理，仍失败再切下一个 runner）；每次 HTTP 重定向与浏览器网络请求均复核截止时间。大商所初始化单阶段上限 30 秒并受剩余截止约束，全轮最多两个会话，不走代理轮换。GFEX 的 Chrome 会话只允许官方域名与 EdgeOne challenge SDK，首页优先 HTTP（失败回退 HTTPS）、数据表单使用当前可用的 HTTP；数据请求优先走共享浏览器 cookie 的 Playwright 请求上下文，5xx 与其他非 JSON/非 200 响应均在同一逻辑尝试内回退顶层表单，challenge 握手与一次同请求重放仍只计一个逻辑尝试。CBI 优先复用覆盖当日全量 SHFE/INE 合约的官方上期所文件，缺失时补充 INE 独立文件。准入日历由 `main` 的 `config/update-calendar.json`（离线基线，已核验至 2027 年）与独立 orphan `calendar` 分支上的 `update-calendar.json` 合并生效；缺少年份立即停止，不把明确标注的生命周期假期假设或国务院通用放假通知直接当作交易所准入日历。每年 11 月 15–30 日与 12 月的工作日由独立定时工作流 `.github/workflows/sync-calendar.yml` 运行：先通过 `scripts/calendar_branch.py materialize` 合并 `main` 基线与 `calendar` 分支，再以 `scripts/sync_update_calendar.py --check-needed` 纯离线判断下一年份是否缺失；缺失时在 30 分钟每轮预算内同步拉取中金所 12 个月交易日历 XML（`index_6782.xml`）与上期所官网同年《休市安排》公告并做严格交叉核验，双方完全一致并通过离线单测后，直接用内置 `GITHUB_TOKEN`（仅 `contents: write`）经 Git Data API 非强制快进提交至受保护的 `calendar` 分支（不修改 `main`、不创建 PR、不影响 `verified_ci`；未发布则在 12 月 26 日前安全跳过，12 月 26 日起仍缺失则失败告警）。

## 独立规则维护

日更沿用已批准规格，不能自动发现既有产品的规格修订。需要审阅交易所规格公告或更新规则配置时，显式运行独立检查（同样校验证明批准日历覆盖与单轮 30 分钟 `FUTURE_META_ACCESS_DEADLINE` 预算，不发布、不推进日更检查点）：

```bash
python3 scripts/audit_official_rules.py
# 可复用上一份成功报告的条件请求校验及目录选择绑定：
python3 scripts/audit_official_rules.py \
  --previous data/rule-audits/2026-11-02T184500/rule-audit.json
```

报告固定写入 `data/rule-audits/<时间戳>/rule-audit.json`；并发运行由原子 `.running` 锁保护，顺序重跑保留先前报告并创建新的时间戳目录；旧附件 SHA 不变不能证明没有新规则，须同时核对现行目录及 `approved_selection`。

## 验证与故障诊断

手动触发独立工作流 `.github/workflows/gfex-diagnostic.yml` 可启动只读诊断。可选 `trade_date=YYYY-MM-DD` 指定交易日（默认中国日期）。该入口不读写 data 分支、不推进检查点、不发布数据；它先经 Playwright request-context 发出数据请求：返回 JSON 200 时标记 `diagnostic_forced`，真实 5xx 标记 `real_http_5xx`，非 JSON 响应标记 `non_json_response`；随后无论触发原因（含请求上下文异常而未设置触发标记）都会强制通过 Chrome 向 GFEX 官方 API 发出顶层表单请求。报告会区分真实请求上下文状态与表单状态；若上下文没有真实返回 522，诊断结果不会把强制回退描述为真实 522。诊断仅在顶层表单实际执行（报告含 `top_level_form_status`）、状态为 200 且 `result` 为 `valid_official_json` 时成功，否则以明确信息（未进入表单路径、表单非 200、官方 JSON 无效）失败。该工作流使用独立并发组 `future-meta-gfex-diagnostic`（不与生产更新共用，避免互相挤掉 GitHub 每组仅保留的一个排队运行），因此可能与生产采集同时访问 GFEX；请避开 18:50/19:25/08:05 的生产窗口手动触发。

```bash
gh workflow run gfex-diagnostic.yml --ref main -f trade_date=2026-12-18
gh run watch <run-id> --exit-status
```

验证跨 runner 交接与预算（不访问交易所、不写生产状态）：

```bash
gh workflow run update-fee-data.yml --ref main -f offline_smoke=true
gh run watch <run-id> --exit-status
```

只读检查最近已完成时段或校验目标日期：

```bash
python3 scripts/update_admission.py --repo zynthium/future-meta --health-only
python3 scripts/update_admission.py --repo zynthium/future-meta --verify-through 2026-12-10
```

仅在数据分发链路、权限或索引流程有实际变化且获授权验证时，使用无采集校验入口（前提是 `data` 分支已处于可校验的 Schema 5 状态）：

```bash
gh workflow run update-fee-data.yml --ref main -f republish_current=true
gh run watch <run-id> --exit-status
curl --fail --location https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json
curl --fail --location https://raw.githubusercontent.com/zynthium/future-meta/data/update-state.json
```

本地维护工具（需显式启用 `--features sqlite-tools` 的本地 SQLite 命令 `rebuild-collected`、`update-collected`、`verify-collected`、`compact-seed`、`export`、`inspect`、`audit-coverage`）仅供本地离线诊断与重建使用，不得重新接入线上日更 fallback；生产日更仅编译默认纯 archive 核心。
