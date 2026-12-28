# 交易所官方数据采集

采集脚本独立生成官方结算参数、合约元数据和规格历史，供从零重建或短区间日更使用。采集链路不读取 `future-meta.sqlite`，也不使用第三方手续费数据补值。

## 来源与输出

- `collect_settle_params.py`：六所手续费和保证金；输出各所逐日 CSV、CFFEX 变更快照及可选逐日展开表。
- `build_lifecycles.py`：根据交易所官方日历与法定交割细则，生成 CFFEX、GFEX、DCE、CZCE 的全量官方合约生命周期清单（`*-lifecycle-*.tsv`）。
- `collect_contract_specs.py`：交易所合约基础信息、产品规格和真实变更依据；输出 `contracts_meta.csv`、`contract_spec_versions.csv`、来源映射和缺口报告。
- `raw/` 与 `data/official-evidence/`：保留交易所响应原文、官方 URL、请求日期和 SHA-256。可以复用经校验的官方原件，不用旧 SQLite 或未经证实的 CSV 补值。

期货使用规范 `EXCHANGE.local` 合约代码，包含 DCE 的 `l/pp/v` 月均价 F 合约。`--futures-only` 排除期权月份，不排除月均价期货。内部规格、生命周期规则分别使用 `l-F/pp-F/v-F`，与普通合约分开；不得去掉 F 尾缀后借用普通合约的值。期权不属于当前重建范围。

## 结算参数采集

在线采集示例：

```bash
python3 scripts/collect_settle_params.py   --start-date 2020-01-01 --end-date 2026-10-15   --output-dir /tmp/future-meta-rebuild/settle_params   --raw-dir /tmp/future-meta-rebuild/raw   --evidence-dir data/official-evidence   --overwrite --futures-only --forward-fill-cffex
```

`--offline` 只读取校验通过的官方原始缓存；缺少所需原件时失败，不回退现有 CSV。所有模式均从官方原件构建本次指定日期范围，不读取旧 CSV 保留其他日期。输出目录不能遗留本次没有请求生成的参数 CSV（包括未启用逐日展开时的旧 CFFEX 日表）；这种情况会中止并要求使用空目录或请求对应输出。目标文件已存在时必须提供 `--overwrite`；完整采集成功后才替换目标文件，本轮源数据不存在的旧行不会留下。

交易日从官方日历来源确定，不能把已有 SHFE CSV 的日期集合当作完整交易日历；HTTP 错误不能当作休市证明。CFFEX 只在变更时发布完整参数快照，目录抓取成功且原始快照完整后才能逐日展开。目录或分页请求失败必须中止，不能用旧快照掩盖采集失败。

### CSV 字段与单位

|字段|含义|
|---|---|
|`date`|参数对应的交易日|
|`exchange`, `symbol`|实际交易所和本地合约代码|
|`buy_margin_percent`, `sell_margin_percent`|投机多空保证金率，`10.0` 表示 10%|
|`hedge_buy_margin_percent`, `hedge_sell_margin_percent`|套保多空保证金率，单位同上|
|`open_fee`, `close_yesterday_fee`, `close_today_fee`|普通开仓、平昨、平今手续费|
|`intraday_open_fee`|日内开仓手续费；不能与平今字段混用|
|`fee_type`|`cny_per_lot` 为元/手，`rate_per_10k` 为成交额万分比|
|`settle_price`, `delivery_fee`|原始官方参数的辅助字段，不直接作为客户端 archive 发布字段|

缺失值和数值零必须区分。现有 Rust 导入器是否支持所有字段，需要在实际重建入口中另外落实，不能因 CSV 已采到值就声称 archive 已完整表达。

### 各所语义

- **SHFE/INE**：共同手续费源为 `https://www.shfe.com.cn/data/busiparamdata/future/SettlementYYYYMMDD.dat`。`TRADEFEEUNIT` 是元/手；`TRADEFEERATION` 为成交额绝对比例，乘 10000 为万分比；平今为普通费乘 `DISCOUNTRATE`，保留 0 和大于 1 的乘数。`HTRADE*` / `TTRADE*` 为套保费用，不能作为投机平今费用。按实际交易所分开 `sc/nr/lu/bc/ec`，不能照抄源内统一的 SHFE 标记。

Settlement 与 CBI 共用 `fetch_with_browser_fallback`：先最多两次 HTTP，仍失败时仅尝试一次 Chrome 读取同一官方 URL。HTTP 成功或缓存命中时不启动浏览器；原始字节和缓存 SHA 保持原有语义。截止后停止，浏览器网络请求也受截止控制。HTTP/Chrome 失败不等于当日文件未发布；必须结合实际 HTTP 状态和响应日期判断，错误日期、反爬页面和不完整数据不能作为当日参数。
- **INE**：保证金和结算价使用能源中心独立日表，核对响应日期。部分 EC 到期日交易保证金与共同结算表口径不同，不能用共同表的零值覆盖独立交易参数。
- **DCE/GFEX**：`openFee` 为普通开仓，`offsetFee` 为普通平仓，`shortOpenFee` 为日内开仓，`shortOffsetFee` 为平今。套保费不替代投机费。

大商所浏览器只对初始化传输/导航失败做一次会话重建，先关闭失败浏览器再等待和重试。导航阶段最多 30 秒，并受剩余窗口约束；成功后复用会话。API、日期和内容校验失败直接停止，不重新请求已完成日期或重跑六所批次。

GFEX 的 Chrome 客户端使用真实页面会话：首页优先 HTTP、失败回退 HTTPS，执行 EdgeOne JavaScript challenge 并取得 `EO-Bot-*` token；数据请求优先由共享浏览器 cookie 的 Playwright 请求上下文提交，即使返回 5xx，也会在同一逻辑尝试内转入受限顶层表单请求；其他 challenge/HTML/非 200 响应同样走顶层表单，命中 challenge 时等待 token 后只重放一次同一方法、URL 与表单。API 请求设置 GFEX 业务页 `Referer`、`Origin` 和 `Accept-Language`。请求上下文与顶层表单分别记录状态、耗时、响应类型、`Server` 与 `EO-LOG-UUID`，不记录正文或 Cookie。仅允许 GFEX 官方域名和 `captcha.eo.gtimg.com` challenge SDK，第三方分析资源中止；API 响应只读字节，不执行。GFEX API 当前仅 HTTP 可用，HTTPS 证书主机名不匹配。该握手与重放属于同一逻辑尝试，仍受跨 runner 槽位预算和 `FUTURE_META_ACCESS_DEADLINE` 约束。所有走 HTTP 客户端（`requests` / `curl_cffi`）的交易所及规则/目录请求，在单个 runner 上先直连 1 次，失败后经 `proxy_pool.py` 的进程内缓存代理池（`proxy-scraper` 公开 HTTP 代理，中性 canary 校验出口 IP，HTTPS 请求要求通过 `https` 检查）最多轮换 3 个不同出口代理，仍不通再交接下一个 runner；所有响应均须先通过正文/结构校验才计成功或写入原件缓存，代理地址不写入日志或状态。线上只读验证可手动触发独立 `gfex-diagnostic.yml` 工作流；它强制执行 Chrome 顶层表单请求但不改 data 分支、检查点或 Release，该只读诊断按 Ubuntu 与 Windows runner 并行执行，分别保留不含响应正文的传输元数据，用于对比两种出口；报告明确区分真实 HTTP 522 与人为强制进入回退路径。同一工作流另含 `proxy-probe` job，在两个 runner 上各经一个 canary 校验的 `proxy-scraper` HTTP 代理只读请求 GFEX 结算参数，仅记录状态、内容类型、条数与耗时，不记录代理地址或正文。
- **CZCE**：旧表没有收取方式列时按官方旧表的绝对额语义解析；新表按“绝对值/比例值”识别，未知类型失败。
- **CFFEX**：按完整快照进行 forward-fill，不将无变更日期判为缺日。快照必须包含目标区间起点所需的最近一次基准；不能用区间内首次快照向过去回填。

## 合约与规格采集

```bash
python3 scripts/collect_contract_specs.py   --offline   --evidence-dir data/official-evidence   --settle-dir /tmp/future-meta-rebuild/settle_params   --out /tmp/future-meta-rebuild/contracts_meta.csv   --versions-out /tmp/future-meta-rebuild/contract_spec_versions.csv
```

脚本不接受 `--db`。默认只处理留存官方原件；显式 `--cbi-date YYYY-MM-DD` 才联网抓取指定日期的合约基础信息，不能与 `--offline` 同用。合约生命周期来自官方 ContractBaseInfo 或官方生命周期清单；产品规格来自带原件摘要的官方规格清单。

- 所有缓存原件校验 SHA-256 和官方域名；同一合约按源报告日期选择最新记录，网络请求顺序不能覆盖较新的缓存。
- 规格清单可用 `delivery_month_from` / `delivery_month_to` 指定包含端点的 `YYYY-MM` 交割月份范围，独立于 `valid_from` / `valid_to` 的生效时间。日期与月份范围必须同时匹配；重叠冲突也同时检查两种范围。范围会写入来源账本。该范围用于四位 YYMM 合约；郑商所三位代码应使用 `full_symbol` 清单明确适用合约。
- 例如大商所发〔2019〕437号的新纤维板规格仅适用 FB2001 及以后合约：新规格填写 `delivery_month_from=2020-01`；FB1912 及更早合约的旧规格填写 `delivery_month_to=2019-12` 并覆盖至其到期，不能在新规格启用日一起切换。
- `listing_date` / `expiry_date` 只写官方明确日期。`first_observed_date` / `last_observed_date` 为参数观测范围，不能冒充挂牌或到期日期。
- `last_delivery_date` 仅来自上期所/上期能源官方 ContractBaseInfo 的 `ENDDELIVDATE`（逐合约字段）；其他交易所日度参数不提供逐合约交割日，当前也不按规则推算，保持为空。该字段只保留在本地元数据输出中，不进入客户端 archive 或日更检查点，也不因此新增官网请求。
- 经用户明确授权，可执行 `python3 scripts/build_lifecycles.py --assume-2027-holidays`，按用户提供的2027假期区间推算尚未公布的到期日：1月1—3日、2月4—12日、4月3—5日、5月1—5日、6月9日、9月15日、10月1—7日休市，周末不交易。该开关默认关闭，不修改已明确的官方日期；适用规则仍引用交易所原件，假期假设另记为 `calendar_assumption`。
- 这些日期标记为 `user_assumed_holiday_calendar`，规格范围为 `assumed_lifecycle`；来源账本保留完整假设。报告中的 `assumed_expiry_symbols` 给出数量，`official_only=false` 明确表示含假设日期，不能把 `complete=true` 解释成全部日期均由交易所确认。官方日历公布后，应更新官方日历采集范围、停用该开关并重新生成，以实际官方安排替换推算结果。
- 未知规格不默认填 `10/1`，不使用硬编码规格表补齐历史，不把当前快照无限向历史回填。
- 规格区间使用原件确认的适用范围；“结算时起”等边界必须保留阶段语义，不编造零点生效时间。边界当天的日度观测会单列歧义，不把全天都套用新规则。
- 缺少官方规格、生命周期或确定生效依据时，保留合约并列出缺口，不能删除合约来制造完整率。默认返回非零状态；`--allow-incomplete` 仅用于保存明确标记为不完整的候选数据，不能作为完整重建的成功证明。

### 官方清单

默认发现官方原件目录内的 `*-product-spec-*.tsv`、`cffex-product-metadata.tsv`、`*-contract-base-info-*.tsv` 和 `*-lifecycle-*.tsv`。其他交易所可通过 `--spec-manifest` / `--lifecycle-manifest` 指定带官方原件的清单；`--spec-manifest` 可以重复指定，显式提供时替换默认清单；如需保留其他交易所，需同时传入它们；生命周期清单的显式参数同样替换默认发现结果。具体字段以脚本 `--help` 和缺口报告为准。

清单中的 `lot_size` 是与报价单位一致的金额乘数。例如官方交易单位为 5 吨、报价为元/500 千克时，乘数为 10；不能只填物理吨数。

规格文本与生效公告可以分别引用：`boundary_canonical_url` / `boundary_sha256` / `boundary_raw_path` 记录生效依据；从官方日历推导下一交易日时，用 `application_calendar_*` 保存日历证据。 `listing_*`、`publication_*`、`additional_*` 同样验证并保存上市公告、发布通知和补充规格原件。`coverage_basis` 说明历史版本如何覆盖目标观察窗口，不把窗口起点冒称规则最早生效日。

`valid_from_trade_date` / `valid_to_trade_date` 是有官方依据的日度交易日适用边界；实际生效时点仍保存在 `valid_from` / `valid_to` 和 phase 中。例如周五 21:00 的夜盘属于下一交易日，不能把两种日期轴混为一谈。输出同时保留两者，逐日覆盖按明确交易日核验。
若交易日映射后的原规则边界恰好等于合约区间上限，仍保留原规则的实际时间和 `settlement` / `instant` 阶段；只有真正按合约范围截短时才使用普通日期边界。

来源映射记录官方 URL、原件摘要和适用日期。`official` 标签不能替代原始证据。既有清单本身也需要核对原公告中的生效日期，不能把文档抓取日期当作规则生效日期。

## 从零重建的顺序

1. 在独立输出目录采集或从官方原件重新解析结算参数。
2. 使用这些参数的观测范围和官方合约/规格原件生成元数据与规格版本。
3. 检查来源映射和缺口报告；补齐真实官方来源，不调用旧 SQLite 补值。
4. 在新数据库中导入全部已确认字段，按手续费、日内开仓费和保证金共同判断历史版本变化。
5. 核对交易所原始参数与新库结果后，再决定替换现库。

`data/`、官方缓存与生成报告不提交到 Git。本脚本修复不自动替换数据库，也不发布 artifact。

完整新库导入入口为 daemon 启用 `--features sqlite-tools` 后的 `rebuild-collected`（`cargo run -p future-meta-tools --features sqlite-tools -- rebuild-collected`），会导入多空保证金与日内开仓费并按变化生成版本，见 [官方数据重建说明](../docs/official-rebuild.md)。旧的单所手续费审阅导入命令（`import-*`）现已退役。


## 基于 archive 的官方日更

`update_official.py` 从同一数据分支 commit 读取 Schema 5 `manifest.json` 和 `update-state.json`（`schema = 2`），下载上一版客户端 archive，串行补齐所有缺失交易日。`incremental_inputs.py` 按 `(symbol, listing_date)` 交割身份与适用区间选取已批准规格、支持已有合约官方到期日修订传播，并以 Schema 5 externally tagged `FeeSpec` JSON（`0.0` 输出 `"Zero"`，仅官方明确时刻写 `spec_effective_at`，其余传 `null`）写入 `batch.json`；`cffex_baseline` 直接从 Schema 5 `archive["fees"]` 恢复基线。日更只访问日度参数、CBI 和必要的中金所参数目录/快照，不检查全量规格文档。`update-archive` 验证并追加业务变化，不使用 SQLite 或 bootstrap。

```bash
xvfb-run -a python3 scripts/update_official.py \
  --repo zynthium/future-meta --work-dir /tmp/official-daily
```

该命令会真实写数据分支和发布数据，必须已有更新/发布授权；工作目录必须不存在。普通运行按北京时间 `18:30` 切日线执行有界补采准入（`18:30` 前目标截断到前一个已完成交易日，`18:30` 起推进到当日若为交易日），先校验离线日历覆盖；`checked_through` 已追平目标时以 `already_checked` 零官网请求短路。同一未完成目标失败后进入从 `started_at` 起算的 30 分钟冷却（旧失败记录缺失时回退 `finished_at`）并受自动重试上限约束，仅供排障针对冷却拦截的 `--force-retry` 参数可绕过冷却与自动重试上限（不绕过已追平短路）。是否开始采集不设固定窄时段门禁。Linux 需要 `requests`、Playwright Chrome 和 `xvfb-run`。

`data_branch.py` 原子校验并提交 Schema 5 `manifest` 与 `schema = 2` 状态（校验 `exceptions` 键为 `EXCHANGE.local@YYYY-MM-DD` 格式，拒绝仍带 `fee_effective_from` 的索引），记录尝试、成功和六所检查点。`publish_data.py` 上传并核验不可变附件、公开读回及安全清理。无变化保持原 archive 和 manifest。

生产 workflow 使用 `runner_update.py` 的 prepare/primary/backup/tertiary/finalize 阶段，依次可运行 Ubuntu、macOS 与 Windows 三种 runner。`collection_transport.py` 在三 runner 间共享请求预算（跨最多三个 runner 按 `(host, runner, client)` 有界先验健康评分选路；走 HTTP 客户端的请求在当前 runner 先直连 1 次，失败后最多轮换 3 个不同出口代理，仍失败再交接下一个 runner；代理返回的异常重定向视为该代理传输失败，代理尝试计入账本预算但不计入健康统计；Chrome 与 DCE 浏览器不走代理轮换）。GFEX 正常 JSON 外壳（`code` 为 `0`）内的交易日、费率类型或字段错误属于业务错误（`OfficialContentError`），首个 runner 即硬失败，不轮换代理也不交接；HTML/非 JSON/`code` 非 `0` 响应仍按传输失败重试。每次 handoff 携带原始官方响应缓存和已消费账本，因此已成功响应不会重新请求；失败阶段只接续未取回文件，最终统一发布。临时原件和账本只供本轮交接，结束即删，不作下轮维护包。`runner_smoke.py` 以模拟传输验证三 runner 接续，不访问交易所、不写生产状态；详见[部署说明](../docs/deployment.md#验证与故障诊断)。生产传输还需 `curl_cffi`；普通本地历史 CLI 的重试入口保持原行为。

`update_admission.py` 是无采集器依赖的只读前置检查：严格执行 `{normal, republish_current, offline_smoke, health_only}` 1-of-4 互斥；普通模式按北京时间 `18:30` 切日线计算 `target_through` 并校验准入日历覆盖当前年份，`checked_through >= target_through` 时以 `already_checked` 零官网请求短路（不安装 Chrome、不编译 Rust、不核对完整 CI），未追平时再核对同目标的失败冷却与自动重试上限（`cooldown_active` / `retry_budget_exhausted`）及匹配执行代码的完整 CI。`--health-only` 永不采集，按北京时间 `20:10` 截止判断最近应结交易日是否漏更；`--verify-through YYYY-MM-DD` 只核对一次运行明确要求的目标日期。

`calendar_branch.py` 管理独立 orphan `calendar` 分支上的 `update-calendar.json`：`materialize` 将 `main` 的 `config/update-calendar.json` 离线基线与 `calendar` 分支增量合并（拒绝篡改既有基线年份，且要求远端新增年份携带 `verification_sources`），供日更 workflow 通过 `FUTURE_META_CALENDAR_PATH` 与 `session.json` 中的 `calendar_sha256` 绑定复用；`commit` 使用 Git Data API 以非强制快进方式原子提交单文件。

`sync_update_calendar.py` 负责每年核验下一年度交易所日历：`--check-needed` 可在不联网、零第三方依赖下判断目标日历文件是否缺少下一年份；同步阶段遵循每轮 30 分钟 `FUTURE_META_ACCESS_DEADLINE` 硬截止约束，双源交叉校验中金所全年 12 份月度 `index_6782.xml` 与上期所官网同年休市公告，完全一致后才原子写入新一年休市安排及来源摘要，绝不使用国务院放假通知或生命周期假设替代交易所公告（未发布在 12 月 26 日前正常退出，12 月 26 日起未发布返回非零告警）。生产工作流 `.github/workflows/sync-calendar.yml` 在离线单测通过后直接通过 `calendar_branch.py commit` 写入 `calendar` 分支，不修改 `main`。

`audit_official_rules.py` 是独立手动维护入口：校验全量文档并调用 `catalog_guard.py` 检查现行合约入口，在 `data/rule-audits/<时间戳>/rule-audit.json` 写出报告，不发布、不推进日更检查点。并发运行由原子 `.running` 锁保护，活动运行占用时以 `audit_already_running` 跳过；顺序重跑保留先前报告并创建新的时间戳目录。可用 `--previous <成功报告>` 复用条件请求与目录选择绑定，仍校验已批准准入日历覆盖当前年份并受每轮 30 分钟 `FUTURE_META_ACCESS_DEADLINE` 硬截止约束。新文档、原文修订或无法解析目录均失败，需本地审阅。每日参数不含乘数/最小变动价位，日更状态明确记录规格为已批准规则复用；规格修订需另行维护。详见 [部署说明](../docs/deployment.md#独立规则维护)。

原始证据仅在本地保存；CI 临时原件不长期上传。

## 日更新品种自动接入

`collect_interval` 在六所日度记录校验后调用 `new_product_admission.stage`。只对静态配置与已持久化规则都不存在的新品种执行官方目录发现；既有规则缺口、冲突或缺失的历史基线规则仍失败。解析支持 HTML、DOCX、PDF 和 DOC，PDF 使用 `pypdf>=7,<8`，DOC 使用 macOS `textutil` 或 Linux `antiword`。不支持的表格/生命周期语义停止整轮，不能回退到行情门户。

小规则保存在 `source_versions.new_products`，原文仅留在本轮 RawStore/handoff。其绑定覆盖代码、规格、上市批次、生命周期和来源 URL/SHA。全部六所及 archive 验证通过后才发布，失败不写入候选规则。后续新合约须有官方上市日期；已有 archive 的明确生命周期和日历假设标签继续保留。默认从各所官网根目录按链接发现，也可用小配置 `new_product_catalogs` 指定各交易所官方入口 URL 列表；每次发现最多 32 份文档、4 层导航，不允许跨交易所或第三方跳转。
