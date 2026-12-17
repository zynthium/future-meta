# 提交、验证与发布规则

采用自动验证、显式发布。提交、推送、SDK 发版和数据更新是独立动作；是否发布按实际行为及交付产物判断，不仅看文件后缀或 Conventional Commit 类型。

## 默认操作

- “提交”只创建当前任务的 commit。
- “提交推送”创建 commit 并推送远端，不创建 SDK 标签或 Release。
- “提交并发布”先判断交付对象。纯文档推送到 `main` 即完成文档更新，并说明无需 SDK 发版；有待交付的 SDK 变化时才准备 SDK 版本；数据变化走独立数据发布流程。
- 用户明确要求创建 SDK Release，即使只有文档变化，也可作为一次明确例外执行。不把一次发布授权当成之后所有任务的发版授权。
- 普通提交不修改版本号。正式准备 SDK 发版时，才同时修改 `crates/future-meta/Cargo.toml`、`crates/future-meta-py/Cargo.toml` 和 `Cargo.lock`。

## 按影响选择发布对象

| 改动 | 默认处理 | SDK 版本 |
| --- | --- | --- |
| README、文档、AGENTS、技能说明或提示词 | 提交，按要求推送；运行相关轻量检查 | 不变 |
| 测试、格式、行为不变的内部重构 | 提交推送，运行对应检查 | 不变 |
| 采集脚本、daemon、官方规则、交易日历、数据发布流程 | 提交推送；在合法调度或获授权验证时应用 | 通常不变 |
| 手续费、保证金、规格、生命周期等业务数据真实变化 | 发布不可变 `data-*` 附件，原子切换 manifest 与检查点 | 客户端仍可读取时不变 |
| 日度检查成功但业务数据未变 | 仅更新状态，保留 archive、manifest 和数据 Release | 不变 |
| 需要交付给客户端的 SDK 修复、性能、安全或依赖修复 | 发布 SDK | 升补丁版本 |
| 新增兼容 SDK API 或扩展能力（`1.x`） | 发布 SDK | 升次版本 |
| 破坏公共 API、移除接口或升级 Archive Wire Schema（`0.x` 试运行如 `0.10.0` / Schema 5；`1.x+` 正式冻结） | 发布 SDK，兼容性变化附迁移说明与阶段切流门禁 | `0.x` 升次版本；`1.x+` 升主版本 |

`0.10.x` 为 `1.0.0` 冻结前的 Schema 5 试运行系列（`pyproject.toml` 保留 `Development Status :: 4 - Beta`）：兼容修复升补丁版本（如 `0.10.1`），公开契约调整升次版本（如 `0.11.0`），试运行验收稳定且零 wire 破坏即可直接升至 `1.0.0`（同步升级 `5 - Production/Stable`）。`1.x` 起严格遵守 SemVer 2.0：兼容修复升补丁版本（如 `1.0.1`），向后兼容新增功能升次版本（如 `1.1.0`），破坏公开契约或提升最低 Wire Schema 时升主版本（如 `1.0.0` -> `2.0.0`）。注意在 `0.10.0` 切流完成并进入 `main` 历史后，`check_sdk_release.py` 会要求后续 SDK 版本严格单调递增（不得回退发 `0.9.x`）。

发版判断覆盖最近 SDK 标签到待发布提交的累计变化，不只看最后一次提交。纯重构也可能改变性能、错误或构建兼容性；依赖、配置和生成输入变化同样需要判断实际影响。Conventional Commits 记录意图，不自动决定发版。

## 1.0 冻结判定（0.x 试运行期间）

`v0.11.0` 起承载相对 `v0.10.0` 收敛后的 pre-1.0 公开契约（`v0.12.0` 起默认启用 `download` 并移除 `KQ.*` 非合约别名变体，详见 [client-api.md](client-api.md)），但在正式冻结 `v1.0.0` 前仍属于试运行阶段。正式冻结公开契约并发布 `v1.0.0` 前，以下条件须分别签收，未满足时保持试运行状态，不能把计划写成已验收结果：

- **领域与协议**：同名跨代、按交易日与精确时刻、日内费率冲突、生命周期和生成精度的反例都有明确结果，所有迁移边界均有可审计依据。
- **历史迁移**：Schema 4→5 一次性迁移已完成生产切流与首次真实日更验收（迁移桥已按阶段 8 清理移除）；锁定源 SHA 的迁移结果业务身份不变、预期差异可逐项解释。后续 wire 变更须另行评审。
- **发布准入**：在接口与协议校验基础上另行验证正式 SDK 三渠道发布、性能预算、生产链路与失败恢复；无发布授权或无合法时段，不执行相应操作。`v0.10.0` 已完成 Schema 5 切流发布，`v0.11.0` – `v0.13.0` 承载收敛后的 pre-1.0 公开契约；待试运行验收稳定且零 wire 破坏后，即可直接晋升 `v1.0.0`。

技能文件可跟随 `main` 或固定 commit 获取；示例固定到提供相应 API 的已发布 SDK。后续正式 SDK Release 自然包含之前积累的文档，不为同步技能而专门升级 SDK。

## 普通 CI

`.github/workflows/ci.yml` 在 `main` 的 push 和面向 `main` 的 pull request 上运行，只有读取仓库的权限（要求 Rust MSRV `1.89`）：

- Markdown 文件链接（含 `blob/main` 绝对仓内链接）、`crates/future-meta/LICENSE` 一致性、代码块及技能 YAML/元数据检查始终运行，不访问外部链接。
- 所有工作流使用 actionlint 检查语法；所有第三方 Action 与 Python 工具依赖均锁定 SHA/哈希。
- CI 范围判定和发版前检查的回归测试始终运行。
- 完整变更范围仅包含已识别文档路径时，跳过 Rust、Node、MSRV、审计和采集器测试，`ci-gate` 汇总门禁仍照常通过。混合改动、程序输入、工作流和未知路径运行完整离线套件。
- 完整套件包括 Cloudflare cron/dispatcher 单测、Rust 格式、工作区与 `-p future-meta-tools` 默认纯 archive 核心及 `--features sqlite-tools` 构建与测试、`-p future-meta` 默认（`download`）与 `--no-default-features`（含 `--features update-state` 中间组合）离线构建/测试/Clippy 守卫、`cargo doc -D warnings`（覆盖 `--all-features` 与 `--no-default-features`）、`cargo build -p future-meta-py`、三方许可校验、Rust `1.89` MSRV 检查（覆盖 `--all-features` 与 `--no-default-features`）、`cargo-deny` 依赖审计，以及 Python `unittest`。安装测试依赖不启动采集器或浏览器，不读取线上数据。

这里的离线验证指测试不访问交易所或生产数据；工具链和依赖安装仍会访问各自分发站。

本地检查：

```bash
python -m pip install PyYAML
python scripts/check_docs.py
python -m unittest discover -s tests -p 'test_release_rules.py'
python scripts/ci_scope.py --base HEAD~1
```

文档内代码示例变化时，按需将受影响示例放入临时项目并编译。文字或链接修订不因此运行整个 Rust 工作区。链接检查只验证本地文件存在，未检查外部 URL 或页面锚点。

## SDK 标签发布

SDK 通过 Git 标签触发 `.github/workflows/release-sdk.yml`，自动同步发布到 **crates.io**、**PyPI** 和 **GitHub Release**；不由普通提交触发，也不处理 `data-*`。

1. 明确决定发布 SDK，检查自上一 SDK 标签以来的用户可见变化并选择版本。
2. 更新 `crates/future-meta/Cargo.toml`、`crates/future-meta-py/Cargo.toml` 和 `Cargo.lock`，完成必要的代码、文档、技能与迁移说明；验证后提交推送到 `main`。
3. 创建稳定版本的 annotated tag，先在本地检查，再推送该标签。推送 SDK 版本标签就是正式发版指令。
4. 工作流校验稳定 `vX.Y.Z` 格式、Cargo 与锁文件版本（含 `future-meta` 与 `future-meta-py`）、标签与 checkout 一致、提交已进入 `main`、版本递增，再执行完整离线检查、`cargo doc -D warnings`、`cargo-deny` 审计、Rust `1.89` MSRV 检查、`cargo package`（含 `LICENSE` 检查），随后构建跨平台 Python Wheel（`abi3-py310`；Linux `x86_64` 为 manylinux auto、`aarch64` 为 `manylinux_2_28`，另含 macOS `x86_64`/`arm64` 与 Windows `x86_64`）与源码包（使用 `ureq` + `rustls`/`ring`，无 `cmake`/`nasm` 依赖），校验所有 Wheel `.dist-info/licenses/` 含 `LICENSE` 与 `THIRD_PARTY_LICENSES.txt`、在原生平台执行 Wheel 导入烟测，并用 `twine check --strict` 校验产物元数据。
5. 验证通过并经 `release` environment 审批后，拆分三个幂等发布 job：`publish-crates` 使用 `id-token: write` 与 `rust-lang/crates-io-auth-action` OIDC 临时令牌发布 `future-meta` 到 crates.io；`publish-pypi` 使用 `id-token: write` 与 `pypa/gh-action-pypi-publish`（`skip-existing: true`）发布 Wheel/sdist 到 PyPI；`publish-github-release` 使用内置 `GITHUB_TOKEN` 以草稿创建上传后再公开切换为 Latest（不覆盖已发布资产，兼容 GitHub Immutable Releases）。说明从前一个稳定 SDK 标签生成，排除独立的数据标签比较范围。checkout 不持久化凭据。
6. 观察 Actions 完成并读回 Release，确认 SDK Latest 和标签 commit。正式发布报告给出 commit、版本、验证命令和 Actions URL。

示例版本仅作演示，需按待交付变化选择：

```bash
git tag -a v0.10.0 -m 'v0.10.0'
python scripts/check_sdk_release.py v0.10.0
git push origin refs/tags/v0.10.0
gh run list --workflow release-sdk.yml
gh run watch <run-id> --exit-status
gh release view v0.10.0
```

当前自动流程仅支持稳定版本标签；不隐式发布预览版。一次完成一个 SDK 版本的发布，再创建下一版本标签；SDK 工作流串行且不取消运行中的发布。SDK 发布不调用 `update_official.py`、不写数据分支、不访问交易所。发布失败先核对 Actions 和 Release 实际状态，保留原标签并重试对应工作流；已创建的正式 Release 仅做读回验证，不重复创建，不改写已发布标签或旧版内容。

## 数据更新与生产验证

生产日更继续使用 `.github/workflows/update-fee-data.yml` 的既有时段、日历、串行采集和原子发布规则，见 [部署说明](deployment.md)。数据 Release 保持 `--latest=false`，与 SDK 版本独立；自动清理仅保留 `current_release` 与 `previous_release` 并在公开读回一致后删除更早的已退役 `data-*` Release，配合 GitHub 平台 Immutable Releases 防止已发布资产与 Tag 被篡改。

若新数据需要旧 SDK 不支持的 Wire Schema（如从 Schema 4 切换到 Schema 5），必须先完成候选演练与目标 Schema 5 SDK（如首切 `v0.10.0`）在 crates.io / PyPI / GitHub Release 三渠道正式发布，再切换 `data` 分支固定索引，不生成旧客户端兼容包。

`republish_current=true` 会验证线上 archive，并在数据分支写内容不变的 commit 来测试发布权限。仅在数据分发链路、发布权限或线上索引流程发生实际变化且已有相应授权时，或用户明确要求线上发布验证时使用。

纯文档、技能同步或普通 SDK 改动使用普通 CI/SDK 工作流，不为了获得 Actions URL 而运行生产日更或 `republish_current`。在未获授权执行真实官方采集时，只做离线检查或无采集验证，不能宣称真实官方采集成功。

参考：[Semantic Versioning](https://semver.org/lang/zh-CN/)、[Conventional Commits](https://www.conventionalcommits.org/zh-hans/v1.0.0/)。
