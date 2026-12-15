# Security Policy / 安全策略

## Supported Versions / 支持版本

| Component | Version / Branch | Security Updates |
| --- | --- | --- |
| `future-meta` (Rust & Python SDK) | `0.10.x` / `0.11.x` / upcoming `1.x` | Supported |
| `future-meta` (Rust & Python SDK) | `<= 0.9.x` (Wire Schema <= 4) | End of life |
| Data distribution & updater | `data` branch / `main` workflows | Supported |

## Reporting a Vulnerability / 漏洞报告方式

**Please do not report security vulnerabilities in public GitHub Issues or Pull Requests.**

**请勿在公开 Issue 或 Pull Request 中披露安全漏洞。**

1. **Primary Channel (Recommended)**: Use GitHub **Private Vulnerability Reporting** via the repository **Security** tab (`Security Advisories -> Report a vulnerability`).
2. **Scope**:
   - SDK memory/parser safety, Wire Schema 5 decoding, cache/path handling, and download TLS/checksum verification (`crates/future-meta`, `crates/future-meta-py`).
   - GitHub Actions workflows, release pipeline, and `infra/cron-dispatcher` authentication/input validation.
   - Credential/secret handling in scripts.
3. **Out of Scope**:
   - Corrections or omissions in exchange fee/margin/specification figures — please open a regular GitHub Issue with the official exchange notice link.

## Response Timeline / 响应时间目标

- **Acknowledgement / 确认接收**: Within **72 hours**
- **Initial Triage / 初步评估**: Within **7 days**
- **Fix & Disclosure / 修复与协调披露**: Coordinated with the reporter prior to public advisory publication
