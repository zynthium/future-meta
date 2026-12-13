# GitHub 增量更新与数据发布

代码提交、普通 CI、SDK 版本选择与标签发布见 [提交和发布规则](releasing.md)。本文描述独立的数据日更与线上分发。

## 分发结构

- 客户端 archive：同仓库不可变 `data-<UTC时间>-<SHA前缀>` Release 附件 `latest.fmeta.zst`。
- 固定索引：`https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json`。
- 检查状态：同目录 `update-state.json`。
- `data` 为独立根提交的数据分支，只存上述两个 JSON。`main` 保存代码及 `config/official-rules.json`，不提交 archive、SQLite 或原件。

数据 Release 设置 `--latest=false`，SDK Release 的 Latest 独立保留。Pages 和线上维护包不再使用。历史原件、逐日观测、审计队列与 SQLite 只在本地留存，日更不依赖它们。

## SDK 与检查状态

archive 保持 schema 4。月均价合约支持需要 SDK v0.7.0 或更新版本，旧客户端会因不识别 F 尾缀而拒绝加载。升级一次后，SDK 版本不随每日数据更新。新版本默认使用当前入口，也可显式配置：

```rust
let config = future_meta::DownloadConfig {
    manifest_url: "https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json".into(),
    ..Default::default()
};
let meta = future_meta::load_or_fetch(config).await?;
```

源码默认地址已切换。旧 SDK tag 不改写，旧 Pages 地址不提供兼容入口。SDK v0.8.0 提供 `DownloadClient::refresh()`：HTTP 304 或 SHA 未变时保留当前 `FutureMeta` 和索引，SHA 变化时校验并替换缓存及实例，此时需重新解析句柄和构建预计算表。`load_or_fetch` 仍用于一次性加载。详见 [客户端 API](client-api.md#periodic-download-refresh)。

`manifest.generated_at` 是当前 archive 的生成时刻。`history_end` 保留业务版本边界的既有语义，不表示最后核验日期。核验进度读取状态文件：

- `last_attempt`：时段标识、开始/结束时间、结果、Actions run URL。硬终止可能留下 `running`，须查看对应 run。
- `last_success_at`：最近日度参数检查成功时刻；无业务变化也更新，不表示规格文档重新核验。
- `checked_through`：六所日度参数完整核验到的交易日，原子推进。
- `archive_sha256`、`current_release`、`previous_release`：检查点对应的数据。
- `exceptions`：既有未知、无观测合约及明确日历假设；不作为已确认历史补值。`update-state.json` `schema: 2` 将 `exceptions.assumed_expiry` 与 `exceptions.without_observations` 统一以 `EXCHANGE.local@YYYY-MM-DD`（`symbol@listing_date`）为键，避免同名跨年代合约撞号时继承旧假设。
- `source_versions.cffex_snapshot`：已核对的有效中金所参数快照。
- `source_versions.new_products`：按需自动接入的官方新品种规则、原件 URL/SHA、明确上市批次、生命周期和绑定校验；不含原文，仅随六所完整批次成功推进。
- `source_versions.specifications`：静态规格采用 `approved_rules` 模式，记录配置 SHA、`approved_through` 和 `live_check_performed=false`。日更不会推进规格批准日期；独立规则审阅时间保存在本地 `rule-audit.json`。
- `retired_releases`：已被替换且待清理的旧数据版本，不包含未发布完成的上传。
- `transport_health`：六所主机、两种 runner、三种客户端的有界成功/失败/耗时统计，仅用于后续选择，不保存响应正文、Cookie 或逐日观测。

迁移继承已核验截止日；无法从既有资料确定的尝试和成功时间初始化为 `null`，不以迁移时间冒充交易所检查时间。

## 日更流程

工作流 `.github/workflows/update-fee-data.yml` 使用内置 `GITHUB_TOKEN` 的 `contents: write`；checkout 不持久化凭据。生产 workflow 全程串行，旧任务不取消。

1. 纯离线日历准入；轻量 admission 先只读取 GitHub。周末不读取状态。准入通过后准备阶段才提交一次 `running`；所有 runner 使用同一轮身份。
2. 从 `data` 分支的同一 commit 读取 manifest 与状态，验证 SHA 绑定。无缺失交易日时提前跳过；同一时段已失败或中断且仍缺数据时直接报错，不重试采集。只有需要采集且执行代码已通过完整 CI 时才安装 Chrome、准备 Rust 并启动更新。
3. 下载并验证上一版客户端 archive，以实际历史统计选择主、备用 GitHub 托管 runner。默认 Ubuntu 主、`macos-15-intel` 备。备用只在主机传输失败或确定尚未开始采集的环境准备失败后启动；无法恢复预算的硬中断直接失败。
4. 主机串行获取六所参数及日期匹配的 CBI，普通请求尝试 `requests` 和 `curl_cffi`；传输失败时把本轮原件缓存及已消费预算交接给备用机，剩余尝试由 Chrome 完成。已成功文件不重新请求，尚未访问文件仍使用同一总预算。大商所复用浏览器会话并只接续未完成日期。两机只有读取源码/状态的权限，最终 Ubuntu 发布 job 统一校验和写入状态。
5. 离线应用已批准的小规则配置。日更不请求全量规则文档或规格目录；乘数、最小变动价位和部分生命周期依赖独立维护的规则，并非每个交易日重新核验。真正未知品种进入按需官方发现；已知品种的规则缺口或冲突仍停止整批。
6. 中金所先核对官方目录及既有基准快照 SHA。只有确认发布状态后，才可将仍有效的参数规则延用到后续交易日；历史同日期原文修订需人工核对。
7. 新品种只在官方合约原件与上市通知完整一致时自动接入，候选规则先留在本轮私有内存，Rust 完整批次验证通过后才与检查点原子发布。首批合约使用通知的明确上市日期；以后的新合约要求官方上市元数据，不能猜日期。已有自动规则从 `source_versions.new_products` 复用，无新增品种/合约时不增加目录请求。未知字段、冲突、无法解析或不完整日表停止整批，不跳过合约、不用邻近值补齐。详见[新品种接入](design/automatic-new-products.md)。
8. Rust `update-archive` 验证完整六所快照、生命周期、参数及区间，保留合约 ID 和既有业务历史。按真实变更追加版本，保留“变化后恢复”的中间记录。未知费率不当作零值。
9. 无变化只更新状态，archive、SHA、manifest 和数据 Release 不变。有变化先上传不可变附件并公开读回验证，再一次提交切换 manifest 和成功检查点。
10. 固定 raw 入口可能有 CDN 延迟。公开读回一致后，仅删除记录为已替换的受管旧数据版本；保留当前、上一版、未完成发布的上传及所有 SDK Release。
11. 更新任务结束后用 Git API 重新读取六所检查点，必须达到 admission 记录的目标交易日。准备耗时跨出窗口后，采集程序即使安全跳过，也不能显示为本轮更新成功。

完整离线测试由普通 `ci.yml` 执行，生产采集不重复运行整套测试。admission 要求 `main` 的成功 push CI 包含成功的 `code` job，且该 commit 是当前代码的祖先、到当前 commit 只含文档变化。纯文档 CI 不能掩盖未经验证的执行代码；找不到匹配的完整 CI 时阻止采集，等待 CI 通过后的下次候选唤醒。该检查只使用 GitHub API 和本地 Git，不新增线上维护包。

请求失败、反爬页、旧日期、缺少日表/合约/元数据均不能推进检查点。失败只更新本次尝试状态；下一个合法时段继续补缺失日期。交接 artifact 绑定 workflow run ID、run attempt、代码/规则 SHA、archive SHA 和原访问截止，仅供本轮使用；任务结束按精确名称删除，硬中断最多保留一天。原件不进入检查点、Release 或下轮 bootstrap，不保存浏览器 Cookie。三天诊断 artifact 只含日志和摘要，不含原件。

## 交易所访问窗口

主要由 Cloudflare Worker（`infra/cron-dispatcher`）在北京时间工作日 18:50、19:25、08:05（仅法定休市后首个早晨）以及 20:17（只读健康检查）准点触发；GitHub Actions 仅保留 20:17 只读健康检查 `schedule` 兜底，避免双套定时重复触发。离线官方日历仅准入夜盘前或法定休市后首个早晨；周末、普通早晨、调休工作周末和节前无夜盘均不采集。候选唤醒增加 GitHub 上的只读检查次数，不增加同一时段的采集轮次。

Cloudflare cron 使用 `MON-FRI`：其星期数字 1 代表星期日，直接使用 GitHub 的 `1-5` 会漏掉星期五。工作日 20:17 唤醒只读健康检查；即使任务延迟至采集窗口，也不启动采集器。健康检查按官方日历寻找最近已结束至少十分钟的合法时段，并核对它应覆盖的交易日。假期前最后一日留待假期后首个早晨补齐，普通周一早晨只要求上周五检查点。无业务变化也以 `checked_through` 判断成功，不要求 archive 或 manifest 改变。漏更、失败或中断留下的旧检查点会使 Actions 报错并在步骤摘要中显示目标、实际截止日和最近尝试。

[GitHub 的定时事件可能延迟甚至丢弃](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#schedule)。Cloudflare 调度与 GitHub 托管 runner 可降低漏触发概率、暴露漏更，但不能保证任一次候选或健康检查准时启动；全部唤醒均丢失时，要等下一次实际启动才能报告。不得为了补偿调度延迟而放宽交易所窗口。

窗口为 18:30–20:00、08:00–08:20。每时段只启动一轮，主、备 job 属于同一轮，重复 cron 不访问交易所。普通逻辑请求按方法、URL、表单/JSON（包含日期）识别，全轮最多三次，主机 `requests`、`curl_cffi` 各一次，备用机使用剩余 Chrome 尝试。客户端顺序及两种 runner 顺序在积累足够实际记录后按成功率、耗时选择，不额外探测。GitHub 分配出口，重新分配 VM 不保证新 IP，也不能指定公网 IP。截止后不开始官方请求，每次 HTTP 跳转和浏览器网络请求仍复核截止，备用环境准备后再次准入。一次更新仍包含多个文件、目录及必要浏览器资源。

生产 Chrome 的 GET/POST 都从本地履行的同源空白文档发出一次受限 fetch，不先请求官网首页；远端响应只读字节，不作为页面执行，因此 CSV 下载附件也能处理，不执行站点脚本或加载附带资源。来源、POST 参数和字节保持不变，SHFE 与 INE 复用 Settlement。错误日期、反爬 HTML、空表和缺失字段仍停止整批，不能靠换 runner 放宽业务校验。

大商所初始化单阶段上限 30 秒，并受剩余窗口约束。主机最多初始化一次，备用机接续剩余预算，全轮最多两个会话。成功后在同一会话串行请求日期；API 网络或 HTTP 失败可交接未完成日期，已保存日期只读缓存。反爬正文、日期和字段错误直接停止，不转成网络重试。本地独立历史 CLI 继续保留原先的两次初始化行为。

CBI 优先使用上期所当日官方文件；该文件也包含能源中心合约。只有它完整覆盖当日 SHFE/INE 参数表中的全部合约，且日期和上市/到期字段均有效时，才省略能源中心独立 CBI 请求；否则仍请求独立文件补齐，缺失或冲突继续失败。`source_versions.contract_base_info` 记录最新核验日实际读取的 URL 和 SHA，不宣称读取了被省略的原件。

准入日历目前只核验至 2026 年；缺少年份停止，不把明确标注的生命周期假期假设用作采集日历。

## 独立规则维护

已留存的 2026-10-30 六所日度原文均只提供手续费、保证金等参数，不提供乘数或最小变动价位；上期所、能源中心的日期匹配 CBI 提供上市与到期日。日更沿用已批准规格，不能自动发现既有产品的规格修订。规则维护需要另行发起；未知新产品会硬失败，但不能将此视为覆盖已知产品变更的自动监控。

需要审阅交易所规格公告或更新规则配置时，显式运行独立检查；它没有定时触发，不读写 GitHub 数据分支，不发布 archive，也不推进日度检查点：

```bash
python3 scripts/audit_official_rules.py
# 可复用上一份成功报告的条件请求校验及目录选择绑定：
python3 scripts/audit_official_rules.py \
  --previous data/rule-audits/2026-11-02-evening/rule-audit.json
```

独立检查也先执行离线日历及实际时段门禁，周末或窗口外跳过，不创建工作目录。报告固定写入 `data/rule-audits/<日期>-<时段>/rule-audit.json`，原子创建目录占用该时段；运行中、失败后再次触发均跳过，不重复访问。保留目录作为尝试记录。完整检查约涉及 76 份文档、91 个规格入口（7 个复用文档核验），即约 160 个请求，另计重定向和重试。此为配置静态估算，不是线上计量；条件请求的 304 仍算请求。

报告单独记录开始、结束、配置 SHA 与成功/失败，失败不生成成功版本。旧附件 SHA 不变不能证明没有新规则：检查同时核对现行入口及其品种绑定。新文档、正文/目录变化、空目录或无法解析均失败；须本地核对生效时间、适用合约后更新配置，不能自动批准。已审阅的目录选择用 `approved_selection` 明确记录。审阅后按真实生效时间维护规格版本及 `approved_through`，不能用检查时间代替生效时间。报告和历史原件留在本地；日更不会将其作为维护包下载。

## 验证与故障诊断

验证真实 GitHub 跨 runner 的交接与预算，但不访问交易所、不写生产状态：

```bash
gh workflow run update-fee-data.yml --ref main -f offline_smoke=true
gh run watch <run-id> --exit-status
```

此模式故意让主机在缓存一个文件后发生两次模拟 HTTP 失败，再由另一 runner 模拟 Chrome 恢复，校验成功文件只有一次尝试、失败文件全轮三次，并删除临时交接件。它验证编排、身份、预算和缓存接续；真实传输使用本地 HTTP/Chrome fixture 测试，不能将烟测宣称为六所官网实测。

只读检查最近已完成时段（不请求交易所、不写数据分支）：

```bash
python3 scripts/update_admission.py --repo zynthium/future-meta --health-only
# 核对一次运行明确要求的截止日：
python3 scripts/update_admission.py --repo zynthium/future-meta --verify-through 2026-11-02
```

漏更返回非零退出码。检查 Actions 摘要中的 `target_through`、`checked_through`、`last_attempt`；失败时段内不重新采集，下个合法时段按顺序补齐。`ci_not_verified` 表示当前执行代码尚无匹配的完整 CI，先处理普通 CI，而不是绕过检查。

普通运行始终执行时段门禁。数据分发链路、发布权限或索引流程有实际变化且已有验证授权，或用户明确要求线上数据发布验证时，可手动验证当前公开数据，并写入内容不变的 Git 提交实测内置令牌权限；不启动采集器、不重生成 archive，也不推进交易所检查点。纯文档、技能同步和普通 SDK 改动使用普通 CI/SDK 工作流：

```bash
gh workflow run update-fee-data.yml --ref main -f republish_current=true
gh run watch <run-id> --exit-status
curl --fail --location https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json
curl --fail --location https://raw.githubusercontent.com/zynthium/future-meta/data/update-state.json
```

`update-state.json` 从 `schema: 1` 升级至 `schema: 2` 同样通过无交易所访问的显式入口（仅限 `main` 通过完整 `ci.yml` 后执行），原子提交状态升版并读回固定 URL，不改写 `manifest.json`、archive、检查点或既有时间戳：

```bash
gh workflow run update-fee-data.yml --ref main -f upgrade_state_schema2=true
gh run watch <run-id> --exit-status
```

本地直接执行会真实写数据分支，并可能创建数据 Release，仅在已获更新/发布授权时使用：

```bash
xvfb-run -a python3 scripts/update_official.py \
  --repo zynthium/future-meta --work-dir /tmp/future-meta-update
```

`--work-dir` 必须不存在。交易所采集失败时查 run 日志；硬终止时以 Actions 结果为准。原件或现行目录变化时，在本地独立采集、核对规则内容、真实生效时间与合约范围，再更新 `config/official-rules.json`。不把抓取时间当作生效时间，不越过窗口反复试探源站。

首次迁移工具 `migrate_archive_state.py` 只读取已校验本地封存，生成小状态和规则，不联网、不发布。原始 SQLite 和重建、官方证据审阅工具仍供本地诊断。不得将其重新接为自动更新 fallback。
