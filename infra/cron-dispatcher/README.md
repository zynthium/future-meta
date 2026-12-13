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

```bash
cd infra/cron-dispatcher

# 1. 写入 GitHub Token 密钥 (具有 repo 及 workflow 权限)
echo "<YOUR_GITHUB_TOKEN>" | wrangler secret put GH_TOKEN

# 2. (可选) 写入 HTTP 触发密钥
echo "<CUSTOM_SECRET>" | wrangler secret put DISPATCH_SECRET

# 3. 部署
wrangler deploy
```

## HTTP 测试接口

部署完成后，支持通过 HTTP 端点进行状态检查与烟测触发：

- `GET /`：查看服务运行状态与定时计划
- `POST /dispatch?smoke=true` 或 `GET /dispatch?smoke=true`：触发一次离线烟测（合成数据，不触碰交易所）
