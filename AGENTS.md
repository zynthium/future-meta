# AGENTS.md

## 项目与分发

`future-meta` 是 Rust 2024（MSRV `1.89`）工作区，提供中国期货手续费、保证金和规格历史的本地按交易日与精确时刻查询。

- `crates/future-meta`：纯安全 Rust（`#![forbid(unsafe_code)]`）公开模型、`TradingDate`/`Timestamp` 原语、Wire Schema 5 archive 编解码、多代消歧查询、拥有型 `FeeCursors` 及纯同步 `ureq 3`（`rustls` + `ring`）`download` 缓存；archive 不随 crate 分发，故 `download` 默认启用（新用户无 `.fmeta.zst` 时经 `load_default()` 拉取校验），纯离线构建须显式 `default-features = false`（无第三方公开类型泄露）。
- `crates/future-meta-tools`：默认构建为纯 archive 核心（`inspect-archive` / `update-archive` / `extend-archive`，零内置 SQLite、零网络/HTML/XML/CSV 依赖；对 `future-meta` 显式 `default-features = false` 以免被默认 `download` 拖入 TLS 栈），负责基于 Schema 5 archive 的业务历史增量与到期修订；本地离线 SQLite 工具（`rebuild-collected`、`verify-collected`、`update-collected`、`compact-seed`、`export`、`inspect`、`audit-coverage`）置于可选 `--features sqlite-tools` 之后。
- `crates/future-meta-py`：基于 `PyO3 0.30 + maturin`（`abi3-py310`）的独立 Python 扩展绑定 `future_meta`（`py.detach` 释放 GIL），保持 `crates/future-meta` 纯 Rust 零 Python 依赖与 `#![forbid(unsafe_code)]`。
- 自动更新只使用上一版客户端 archive、轻量检查点和小规则配置，不使用线上 SQLite 或原件 bootstrap。
- 客户端文件作为不可变 `data-*` Release 附件；固定索引为 `https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json`。
- 独立 `data` 分支只存 `manifest.json` 与 `update-state.json`。独立 `calendar` 分支只存经双所核验的 `update-calendar.json`（与 `main` 基线合并生效）。数据 Release 使用 `--latest=false`，不改变 SDK Latest。
- 不再使用 Pages。历史证据与维护 SQLite 只在本地保存，不重新引入线上维护包或兼容旧托管地址。

## 数据硬约束

- 合约标识只用规范 `EXCHANGE.local` 具体交割期货合约代码（大写交易所代码 + 交易所官方合约代码，保留大小写及 `CZCE` 三位年月），例如 `SHFE.cu2701`、`CZCE.SR701`；非具体合约不返回手续费或规格。
- 支持 DCE 的 `l/pp/v` 月均价合约，保留大写 `F` 尾缀。SDK 品种标识统一为 `DCE.l/pp/v`（不带 `F`），内部规则使用 `l-F/pp-F/v-F`，不得借用普通合约规则或删除尾缀。日更从同一 DCE 响应获取其费率，不增加官网请求。
- 不把可派生的品种/交易所名称、展示价格、每手保证金、每跳盈亏等字段写入客户端 archive。
- 手续费和保证金只接受六所官方参数。日期错误、反爬页、空表、不完整交易日或元数据必须失败，不能以旧值冒充当日数据。
- archive 是已批准业务历史基线；保留合约 ID 和既有版本，仅在业务变化时追加/关闭区间。
- 缺失交易日必须按顺序补齐，不能只比较最新截面而漏掉中间变化与恢复。
- 新合约使用明确适用的官方规则，不能借用邻近合约或品种默认值。未知费率与零值严格区分。
- 规格、生命周期及已授权假期假设必须保留标签。日更复用已批准规格，不声称全量当日重新核验；仅真正未知品种允许按需读取对应官方目录、合约原件和上市通知，完整确认规格、合约月份范围、适用合约和生命周期后自动接入；首批仍有效合约必须全数出现在日表。缺失、冲突或无法解析时整轮失败；不得覆盖已有品种规则缺口/冲突。全量原件/规格目录仍由独立手动审阅入口核对。
- 中金所可在核对官方目录及现有快照 SHA 后延用有效参数；历史同日期原文修订不得忽略。
- 原件正文与完整逐日观测不属于在线检查点。CI 原件只作本次临时输入，不作为长期 artifact 上传。

## 更新时间语义

`update-state.json` 区分：

- `last_attempt`：最近开始/结束、结果、时段和 run URL；硬终止可能留 `running`。
- `last_success_at`：最近日度参数检查成功，无业务变化也推进，不表示规格文档重新核验。
- `checked_through`：六所日度参数完整核验到的交易日，原子推进。
- `archive_sha256` 和当前/上一版 Release：检查点对应的业务基线。
- `exceptions` / `source_versions`：必要未知、假设和当前来源版本。
- `source_versions.specifications`：静态规则配置 SHA、批准截止日与 `live_check_performed=false`；独立规则审阅时间写在本地报告，不随日更推进。
- `source_versions.new_products`：自动接入的小规则、官方来源 URL/SHA、上市批次、生命周期及绑定校验；仅随完整六所批次成功原子持久化，失败候选不进入检查点，不包含原文；复用及发布前均核对对应 archive，不允许 handoff 丢失规则或重写原始来源。

无业务变化时 archive 字节、SHA、生成时间、manifest 和数据 Release 不变，只更新状态。失败只记录尝试，不推进成功检查点。`manifest.history_end` 不是核验截止日。

## 入口与文件

- `crates/future-meta-tools/src/archive_update.rs`：完整六所批次校验及 archive 版本合并。
- `crates/future-meta-py/src/lib.rs`、`crates/future-meta-py/python/future_meta/__init__.pyi` 与仓库根 `pyproject.toml`：Python SDK（`future_meta`）FFI 绑定、PEP 561 类型桩与 `maturin` 构建配置。
- `scripts/update_admission.py`：离线日历目标计算与 `{normal, republish_current, offline_smoke, health_only}` 1-of-4 模式准入校验。
- `scripts/update_official.py`：时段复核、状态、采集、合并与发布。
- `scripts/runner_update.py`：同一 workflow 的准备、主/备用 runner 接续与唯一发布。
- `scripts/collection_transport.py`：跨 runner 共享请求预算、客户端选择及有界健康统计。
- `scripts/runner_smoke.py`：禁止官网访问和生产写入的跨 runner 故障转移烟测。
- `scripts/incremental_inputs.py`：日期、规格、生命周期及官方采集适配。
- `scripts/new_product_discovery.py`、`new_product_rules.py`、`new_product_admission.py`：未知品种按需官方目录发现、证据解析、私有候选规则与跨轮复用。
- `scripts/official_documents.py`：HTML、DOCX、PDF、DOC 官方原件解析；原始字节 SHA 不因转换改变。
- `scripts/audit_official_rules.py`：独立手动规则审阅，调用 `catalog_guard.py` 检查现行入口；不由日更触发，不发布，不推进日更检查点。不能用旧附件仍可访问证明没有新规则。
- `scripts/official_access.py`：HTTP 重定向及浏览器逐请求截止控制。
- `scripts/data_branch.py`：同一 commit 读取索引/状态，Git API 非强制提交。
- `scripts/calendar_branch.py`：独立 `calendar` 分支的只读合并（`materialize`）与单文件 Git API 非强制原子提交（`commit`）。
- `scripts/publish_data.py`：不可变附件发布、公开 SHA 验证和退役数据清理。
- `scripts/collect_settle_params.py`：六所官方采集，可供独立本地历史采集。
- `scripts/update_schedule.py`：离线准入日历与 18:30 切日线核心逻辑，被 `update_admission.py`、`update_official.py`、`runner_update.py`、`audit_official_rules.py`、`sync_update_calendar.py` 共用。
- `scripts/sync_update_calendar.py` 与 `.github/workflows/sync-calendar.yml`：每年 11 月 15–30 日与 12 月的工作日同步下一年度交易所日历并经 `GITHUB_TOKEN` 原子提交到独立 `calendar` 分支（见 `docs/deployment.md`）。
- `scripts/check_docs.py`、`scripts/ci_scope.py`、`scripts/check_sdk_release.py`：CI 文档/链接检查、变更范围判定与 SDK 发版校验。
- `config/official-rules.json`：已批准且有适用范围的轻量规则及来源。
- `config/update-calendar.json`：已核验官方准入日历离线基线（运行期与 `calendar` 分支合并生效）。
- `.github/workflows/update-fee-data.yml`：生产更新；`.github/workflows/ci.yml`：普通 push/PR 离线验证；`.github/workflows/release-sdk.yml`：显式 SDK 标签发布（见 `docs/releasing.md`）。

本地历史工具和约束见 `scripts/README.md`、`docs/official-rebuild.md`、`docs/official-evidence.md`。更新与分发见 `docs/deployment.md`。

## 交易所访问

- 定时调度保持克制且仅工作日触发：主要由 Cloudflare Worker 准点触发 `workflow_dispatch`（`18:50` 为盘后主采集、`19:25` 为晚间自动兜底、`08:05` 为工作日早晨幂等兜底补采、`20:17` 为只读健康检查）；GitHub Actions 仅保留 `20:17` 只读健康检查 `schedule` 兜底，即使延迟也不会采集。
- 定时触发与准入时刻解耦：不再限制仅两个窄时段才能开始官方请求，而是按北京时间 `18:30` 作为当日结算定稿切日线（`18:30` 前目标截断到前一个已完成交易日，`18:30` 起推进到当日若为交易日），先验明 `config/update-calendar.json` 覆盖当前年份（缺少年份立刻停止，不能把生命周期假期假设当成采集日历）。
- 五层防重与限流护栏：
  1. 轻量 `admission` 先纯离线计算 `target_through` 并读取 GitHub `update-state.json`；若 `checked_through >= target_through`，直接返回 `already_checked`（零官网请求、零 CI 检查、不装 Chrome/Rust），即使传 `force_retry=true` 也跳过；
  2. 工作流级全局串行锁（`cancel-in-progress: false`）；
  3. 同一未完成目标发生 `failed` 或异常残留 `running` 后强制进入 30 分钟冷却期（从 `started_at` 起算，旧失败记录缺失时回退 `finished_at`；`cooldown_active`），且同一目标自动重试上限为 3 次（`retry_budget_exhausted`，更换到下一交易日目标时自动重置计数）；仅手工排障可显式传入 `force_retry=true` 绕过冷却与次数上限；
  4. 仍须校验匹配当前执行代码的完整 `verified_ci`，且更新结束后由 `verify` job 二次核验六所均已达到 `target_through`；`health_only` 按交易日 `20:10`（含节前最后交易日）判断漏更；
  5. 单轮设置 `now + 30 分钟` 硬截止（`FUTURE_META_ACCESS_DEADLINE`），每次 HTTP 重定向和浏览器网络请求均复核剩余预算。
- 生产以一次 workflow 为一轮，最多三个 GitHub 托管 runner 依次接续：主 runner 从 `requests`、`curl_cffi` 中按 `(host, runner, client)` 有界先验健康评分选一个客户端；仅报告可恢复传输失败后，备用 runner 再从 `requests`、`curl_cffi`、`chrome` 中按同一健康评分选一个本轮尚未用过的客户端，Windows 固定为第三候选并按同样规则接续（客户端全轮去重，每 runner 只用一个）。同一方法、URL、表单/JSON 日期每 runner 最多 1 次直连，HTTP 客户端直连失败后再加最多 3 次不同代理出口，Chrome 不走代理；因此单个逻辑请求全轮最多三个 runner、实际命中交易所上限 9 次（两个 HTTP 客户端各 1 直连 + 3 代理，加 1 次 Chrome；GFEX challenge 握手与单次重放属同一逻辑尝试）。未访问文件在后续 runner 仍共用同一账本预算，不重新计数；尝试之间不额外等待。代理尝试计入账本预算但不计入 `transport_health`。默认 Ubuntu/macOS 由历史统计择定主、备，积累足够实际成功率/耗时后择优，不额外请求官网探测；不能指定或保证更换公网 IP。本地历史 CLI 保留原有重试行为。
- 本轮已成功原件及发出前持久化的请求账本通过临时 handoff 接续，绑定 run ID、run attempt、源码/规则 SHA、业务基线及截止时间，禁止跨轮复用（继续校验 `deadline <= started_at + 31m` 与 `days[-1] <= target_through`）。临时 artifact 结束即删，硬中断最多留一天；不写入 `data` 分支、Release 或后续 bootstrap。长期仅保留有界 `transport_health` 汇总。
- 生产 Chrome 回退默认仅在本地履行的同源空白文档执行受限 fetch（`referrerPolicy: 'no-referrer'`，不发送空白占位路径 `Referer`），禁用 Service Worker；只允许一次目标 GET/POST，阻止跳转、favicon 和其他源站资源。源站响应只读字节，不作为页面执行，可处理 CSV 下载附件。本地历史 CLI 的静态导航路径仍禁用 JavaScript。大商所交互页面正常加载所需资源。
- GFEX 的 EdgeOne WAF 会对部分数据中心客户端返回 200 HTML JavaScript challenge，普通受限 fetch 无法执行。GFEX 的 Chrome 客户端改用真实页面会话：先 HTTP 首页（失败回退 HTTPS）完成 challenge 并取得 `EO-Bot-*` token；数据请求优先由共享该浏览器 cookie 的 Playwright 请求上下文提交，5xx 也会在同一逻辑尝试内转入受限顶层表单请求；其他 challenge/HTML/非 200 响应同样使用顶层表单，命中 challenge 时等待 token、回到官方页面并只重放一次同一方法、URL 与表单。API 请求沿用已观测的官方业务页 `Referer`，并设置 `Origin`、`Accept-Language`。两条数据请求路径分别记录状态、耗时、响应类型、Server 和 `EO-LOG-UUID`，不得记录正文或 Cookie。只读在线诊断通过独立 `.github/workflows/gfex-diagnostic.yml` 执行，权限仅 `contents: read`，不读写 data 分支或检查点、不发布 archive；诊断会强制 APIRequestContext 后的真实 Chrome 顶层表单请求，且将实际 HTTP 522 与诊断模式强制回退明确区分。challenge 握手和重放属于同一逻辑尝试，不增加跨 runner 槽位预算。浏览器只允许 GFEX 官方域名与 `captcha.eo.gtimg.com` challenge SDK，其余第三方分析资源全部中止；API 响应不作为页面执行。GFEX 数据 API 的 HTTPS 目前证书主机名不匹配，故数据请求使用 HTTP。其他交易所仍走空白文档受限 fetch。所有走 HTTP 客户端（`requests` / `curl_cffi`）的交易所及规则/目录请求，在单个 runner 上先直连 1 次；直连失败后，在当前 runner 内经 `scripts/proxy_pool.py` 的进程内缓存代理池（`proxy-scraper` 公开 IPv4 HTTP 代理，按非机房、`uptime_7d`/`uptime_24h` 高与低延迟排序，HTTPS 请求要求通过 `https` 检查，先经中性 canary 校验出口 IP）最多轮换 3 个不同出口代理（失败代理按主机拉黑，列表不可用或无可用代理时立即结束代理轮换），仍不通再交接给下一个 runner；代理地址不写入健康摘要、状态或日志，所有响应仍须通过各自正文与结构校验后才计成功或写入原件缓存。DCE 交互浏览器与 Chrome 回退不走代理轮换。
- 大商所主 runner 最多初始化一次，备用接续剩余会话，全轮最多两个会话；导航单阶段上限 30 秒并受剩余 `FUTURE_META_ACCESS_DEADLINE` 约束。初始化成功后复用会话，API 网络/HTTP 失败可在备用机接续未完成日期；反爬正文、日期或字段校验错误硬失败，不重采成功日期。
- 实际采集包含多份官方文件和浏览器资源，不能把一轮更新说成一个 HTTP 请求。
- 日更不检查全量规则文档/规格目录；未知品种按需官方接入复用同一每轮截止、RawStore 和跨 runner 预算，后续轮次复用小规则；非首批新合约须有明确官方上市日期，不以首次观测日推算。中金所日度参数目录及基准快照校验仍必需。独立手动规则审阅同样校验批准日历覆盖与单轮 30 分钟截止控制。

## 常用检查

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo check -p future-meta --no-default-features --all-targets --locked
cargo check -p future-meta --no-default-features --features update-state --all-targets --locked
cargo test -p future-meta --no-default-features --locked
cargo test -p future-meta --no-default-features --features update-state --locked
cargo test -p future-meta-tools --locked
cargo test --workspace --locked
cargo test -p future-meta-tools --features sqlite-tools --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo clippy -p future-meta --no-default-features --all-targets --locked -- -D warnings
cargo clippy -p future-meta --no-default-features --features update-state --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p future-meta --no-deps --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc -p future-meta --no-deps --no-default-features --locked
cargo deny check
PATH="$HOME/.cargo/bin:$PATH" cargo +1.89.0 check --workspace --all-targets --locked
PATH="$HOME/.cargo/bin:$PATH" cargo +1.89.0 check -p future-meta --no-default-features --all-targets --locked
cargo build -p future-meta-py --locked
python3 scripts/generate_third_party_licenses.py --check
python3 -m unittest discover -s tests
```

Python 官方采集测试需 `requests`、`playwright`、`curl_cffi`、`pypdf>=7,<8`；DOC 解析使用 macOS `textutil` 或 Linux `antiword`；Linux 在线大商所需要 Chrome 与 `xvfb-run`。普通 Rust 构建不依赖它们。

定向验证：

```bash
cargo test -p future-meta-tools --test archive_incremental
cargo test -p future-meta-tools --features sqlite-tools --test daemon_pipeline
cargo test -p future-meta --test model_wire
cargo test -p future-meta --test client_query
cargo test -p future-meta --test client_download
```

SDK smoke test：

```bash
cargo run -p future-meta --example online_smoke \
  SHFE.cu2701 2026-10-30
```

Wire Schema 5 archive 需要 SDK `0.10+`（`0.10.x` 为 `1.0` 冻结前试运行系列，`1.0+` 冻结长期稳定契约）；`0.9.x` 及更早版本读到 Schema 5 时在 manifest 校验与字节解码两处均返回 `UnsupportedSchemaVersion`。一旦切入 Schema 5，兼容的每日业务数据与 DCE `F` 月均价合约继续使用同一 wire 协议，不要求升级 SDK；不维护旧客户端兼容包，不改写旧 tag。`update-state.json` 使用 `schema = 2` 与 `symbol@listing_date` 稳定例外键。

## 提交与发版判定

完整规则见 `docs/releasing.md`。自动验证、显式发布；提交、推送、SDK Release 和数据更新分别判断。

- “提交”只创建 commit；“提交推送”不创建 SDK 标签或 Release。“提交并发布”按实际交付对象执行：纯文档推送 `main` 后说明无需 SDK 发版；只有用户明确要求文档也创建 SDK Release 时例外执行。一次发布授权不延续为后续任务的发版授权。
- 文档、AGENTS、技能说明/提示词、测试、格式和行为不变的重构默认不升级 SDK。普通提交不改版本；正式 SDK 发版时才同步更新 `crates/future-meta/Cargo.toml`、`crates/future-meta-py/Cargo.toml` 和 `Cargo.lock`。
- SDK 修复/性能/安全交付升补丁版本；`1.x` 起遵循 SemVer 2.0，兼容新增 API 升次版本，破坏公开契约或提升最低 wire schema 升主版本并说明迁移边界。按最新 SDK 标签到待发布提交的累计实际变化判断，不仅看最后一次提交或 commit 类型。
- 采集器、daemon、规则配置和日历不因自身改动升级 SDK。业务数据变化走独立 `data-*` 发布；无变化只更新状态。
- `.github/workflows/ci.yml` 对普通 push/PR 做只读离线验证（含 Rust `1.89` MSRV、`cargo-deny` 审计、`cargo doc -D warnings`、三方许可校验与 `ci-gate` 汇总检查）；纯文档走轻量检查。SDK Release 仅由显式推送的 `vX.Y.Z` 标签触发 `release-sdk.yml`，通过版本、main 归属、MSRV、依赖审计和完整离线检查后构建跨平台 Python Wheel/sdist（验证 `.dist-info/licenses/` 及原生平台导入烟测、`twine check --strict`），并通过 `release` environment 与 OIDC Trusted Publishing 幂等发布至 crates.io、PyPI，最后以草稿转正式方式发布 GitHub Release（兼容 Immutable Releases）。数据日更保持独立。

## 更新和发布授权

`update_official.py` 会真实写数据分支，并可能创建 Release，须已有数据更新/发布授权。仅数据分发链路、权限或索引流程有实际变化，或用户明确要求线上数据发布验证时，使用无交易所访问的同一入口：

```bash
gh workflow run update-fee-data.yml --ref main -f republish_current=true
gh run watch <run-id> --exit-status
```

此模式下载并验证现有 archive 与公开索引，并写入内容不变的 Git 提交实测发布权限；不启动采集器、不重新生成 archive、不推进交易所检查点。源码检查不等于生产成功，必须观察 Actions 完成并读回固定入口。

纯文档、技能同步和普通 SDK 改动使用普通 CI 或 SDK 标签工作流，不触发生产日更/`republish_current` 来代替验证。修改工作流但尚未提交执行时，如实报告本地验证，不能冒称已完成线上验证；未实际运行成功一轮六所官方采集前，也不得宣称已验证官方采集。

GitHub raw 存在 CDN 延迟，固定 URL 读回采用有界退避等待，最多累计等待 305 秒、单次不超过 60 秒。先验证附件，再原子切换索引/检查点；固定 URL 读回通过后才清理记录为已退役的受管数据版本。保留当前、上一版及未完成发布的上传，不触碰 SDK Release。不能按创建时间猜上一版。

## 风格、生成物与协作

- Rust 2024、禁止 unsafe，遵循现有 crate 边界。抓取与维护逻辑留在 daemon/Python。
- 解析优先结构化 parser。保持 archive 加载后的低分配本地查询定位。
- Wire Schema 5 和公开客户端模型变更必须有测试及迁移说明。
- `data/`、`public/`、`target/`、`dist/`、`.venv/`、`.env`、`.codex/`、`.mcp.json` 不提交；不得删除本地历史证据作为清理代码的副作用。
- `config/official-rules.json` 是经审阅的小配置，允许随规则更新提交；大 archive 和原件不进入源码分支。
- 只 stage 当前任务文件，保留无关脏工作；使用简洁 conventional commit。
- 不提交 token、Cookie、代理凭据或密钥。数据发布只使用内置 `GITHUB_TOKEN` 的 `contents: write`；SDK 发布通过 `release` environment 与 OIDC Trusted Publishing（`rust-lang/crates-io-auth-action` 与 `pypa/gh-action-pypi-publish`，`id-token: write`）免长期令牌发布到 crates.io 与 PyPI，checkout 不持久化凭据。
- 已执行 SDK/数据发布或线上数据发布验证的最终报告包含实际验证命令和对应 Actions run URL；仅本地改动不要求制造线上运行。未经过授权实际跑完的官方采集，不得冒称已验证。
