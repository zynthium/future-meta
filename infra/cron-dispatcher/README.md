# future-meta Cron Dispatcher (Cloudflare Worker)

用于替代受 GitHub Actions 高峰期排队延迟影响的内置 cron 定时器，在官方准入时间点准时触发 `update-fee-data.yml` 采集工作流。

## 定时计划（Asia/Shanghai 时间）

| 表达式 (UTC) | 北京时间 | 业务作用 |
| :--- | :--- | :--- |
| `50 10 * * MON-FRI` | 18:50 | 盘后日度参数采集主定时 |
| `25 11 * * MON-FRI` | 19:25 | 盘后日度参数采集兜底定时 |
| `5 0 * * MON-FRI` | 08:05 | 工作日早晨幂等兜底补采（前晚已追平则零请求退出） |
| `17 12 * * MON-FRI` | 20:17 | 晚间只读健康检查 |

Cloudflare 的星期编号是 1=星期日、7=星期六，`1-5` 会遗漏星期五。使用明确的 `MON-FRI`；GitHub Actions 的 `1-5` 则是周一至周五，不能直接在两处复制数字范围。参见[官方 cron 语义](https://developers.cloudflare.com/workers/configuration/cron-triggers/#supported-cron-expressions)。

离线回归使用 Node.js 22.18+，不需要 npm 依赖或网络；从仓库根目录执行：

```bash
node --experimental-strip-types --test infra/cron-dispatcher/tests/*.test.mjs
```

## 配置与部署

推荐使用**单仓最小权限 GitHub App**（私钥永不过期，每次触发按需换取仅含 `actions: write` 的 1 小时短效安装 Token，零第三方运行时依赖）：

1. 在 GitHub `Settings → Developer settings → GitHub Apps → New GitHub App` 创建私有 App：
   - 取消勾选 `Webhook → Active`
   - `Repository permissions` 仅开启 **`Actions: Read and write`**（其余全部 `No access`）
   - `Where can this GitHub App be installed?` 选 `Only on this account`
2. 创建后记下 **App ID**，并点击 `Generate a private key` 下载 `.pem` 私钥（Worker 直接支持 GitHub 导出的 PKCS#1 与 PKCS#8 PEM）。
3. 点击左侧 `Install App`，仅选择 **`Only select repositories → zynthium/future-meta`** 完成安装；从安装后页面 URL `.../settings/installations/<INSTALLATION_ID>` 记下 **Installation ID**。
4. 写入 Cloudflare Worker Secrets 并部署（若此前配置过旧的 `GH_TOKEN` PAT，确认新方式触发成功后再删掉旧 Secret）：

```bash
cd infra/cron-dispatcher

# 1. 写入最小权限 GitHub App 凭证（三项需同时配置；私钥支持直接传 GitHub 下载的 .pem）
printf '%s' "<APP_ID>" | pnpm exec wrangler secret put GH_APP_ID
printf '%s' "<INSTALLATION_ID>" | pnpm exec wrangler secret put GH_APP_INSTALLATION_ID
pnpm exec wrangler secret put GH_APP_PRIVATE_KEY < /path/to/your-app.private-key.pem

# 2. (必需) 写入 HTTP 触发密钥（未配置时 /dispatch 与 /trigger fail-closed 返回 500）
printf '%s' "<CUSTOM_SECRET>" | pnpm exec wrangler secret put DISPATCH_SECRET

# 3. 可复现安装与部署（锁定 wrangler 4.162.0）
pnpm install --frozen-lockfile
pnpm exec wrangler deploy

# 4. 触发一次 health_only 验证成功后，可删除过渡期遗留的旧 Fine-grained PAT（若存在）
# pnpm exec wrangler secret delete GH_TOKEN
```

> 过渡兼容：未配置 `GH_APP_*` 三项时，Worker 会回退读取旧的 `GH_TOKEN`（Fine-grained PAT，最长 366 天有效期）；若仅配置了部分 `GH_APP_*` 变量，Worker 会 fail-closed 拒绝回退，避免静默使用错误身份。

## HTTP 触发与健康接口

部署完成后，支持通过以下受控 HTTP 端点进行状态检查与有限触发（禁止 `GET`、`?secret=` 查询参数以及 `force_retry` / `republish_current` 等特权输入）：

- `GET /` 或 `GET /status`：查看服务运行状态与定时计划（不暴露凭据状态）
- `POST /dispatch?smoke=true`（需 `Authorization: Bearer <CUSTOM_SECRET>`）：触发一次离线烟测（合成数据，不触碰交易所）
- `POST /dispatch` 或 `POST /trigger`（需 `Authorization: Bearer <CUSTOM_SECRET>`）：可选 JSON 请求体 `{"inputs": {"health_only": true}}` 或 `{"inputs": {"offline_smoke": true}}`（互斥，仅允许这两个布尔白名单字段）
