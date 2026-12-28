# F-24 GitHub 镜像站与远端模板/图标同步 — 基本设计

| 项目 | 内容 |
|---|---|
| 文档ID | F24-BD |
| 版本 | 1.0（2026-12-28） |
| 适用发行版 | v1.6.18 |

## 1. 组成

- `crates/core/src/mirror.rs`：镜像 JSON 读取/默认生成/清洗、GitHub 域名识别、URL 改写、候选顺序（镜像+直连兜底）、逐项测试。
- `crates/core/src/http.rs`：`HttpClient::request` / `download` 统一接入候选循环，非 2xx 或网络错误自动回退；走镜像时过滤 `Authorization`；新增 `get_raw` 供镜像测试绕过改写。
- `crates/core/src/templates.rs`：读取仓库 `config/schemas/index.json`（失败回退 GitHub Contents API），下载模板 JSON 原子写入 `config/schemas/`，再用 `LogoService` 下载图标到 `config/schemas/icons/`。
- `crates/core/src/paths.rs`：`logos_dir() = config/schemas/icons`；`migrate_legacy_logos()` 把旧 `data/logos` 移入新目录并清理空旧目录。
- `crates/app/src/jobs.rs` / `shell.rs` / `settings_page.rs` / `svc_modal.rs`：首次启动无模板自动后台同步；设置页「网络与启动」镜像开关/配置/测试；模板选择器与设置页文件页「刷新模板与图标」；日志 `logs/templates-sync.log`。

## 2. 配置

`config/github-mirrors.json`（首次缺省自动生成默认 4 个前缀型镜像）：

```json
{
  "mirrors": [
    { "name": "gh-proxy.org", "prefix": "https://gh-proxy.org/", "enabled": true }
  ]
}
```

- `prefix` 默认拼在完整原始 GitHub URL 前；含 `{url}` 时替换占位符。
- 顶层也兼容纯数组；条目/前缀非法会被过滤；重复前缀去重。
- 总开关 `githubMirrorEnabled` 在 `data/settings.json`，默认 `false`。

## 3. 数据流

1. 设置页开关保存到 settings；镜像列表保存到独立 JSON，可由用户追加。
2. 任何 GitHub 请求经 `mirror::candidates` 生成「启用镜像（按顺序）+ 原 URL」，逐个尝试直到收到 2xx；全失败返回最后一次响应/错误。
3. 首次启动（`schemas` 为空且非 `AIL_NO_NET`）后台调用 `sync_from_github`：拉清单 → 拉模板 → 校验 → 原子写入 → 拉图标 → UI 重载服务并刷新服务实例图标。
4. 用户点刷新时带 `force_icons=true` 重新拉取模板与图标；只覆盖清单内模板，自建模板保留。
5. `git clone` 部署按相同候选顺序克隆，失败清掉半成品目录再试下一个地址。

## 4. 测试接缝

- 单测：镜像配置生成/追加、域名识别、URL 改写与顺序、本地 HTTP 模拟 502→200 回退及请求头无 Token、模板清单解析、路径迁移。
- 实网验证（手动/发布前）：开启镜像站逐项测试 4 个镜像；空沙盒首次启动自动拉取 8 模板与 8 图标（16 个图标文件）。
