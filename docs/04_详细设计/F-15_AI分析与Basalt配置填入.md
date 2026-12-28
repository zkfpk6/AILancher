# F-15 AI分析与Basalt配置填入 — 详细设计

| 项目 | 内容 |
|---|---|
| 文档ID | F15-DD |
| 版本 | 1.0（2026-12-28） |
| 上游设计 | `03_基本设计/F-15_AI分析与Basalt配置填入.md` |
| 主要代码 | ``crates/core/src/ai.rs``、``crates/core/src/lookup.rs``、``crates/app/src/settings_page.rs``、``crates/app/src/svc_modal.rs`` |

## 1. 实现要点

- `ai.rs`：`normalize_ai_base`、`ai_chat_endpoint`、`ai_models_endpoint`、`extract_json`、`coerce_service_json`、`parse_ai_models`（按 loaded/loading/其他/unloaded/failed 排序去重）；`build_prompt` 对未含 `{{online}}` 的自定义模板自动追加联网资料。
- `analyze` 保留当前 id/order/configFiles/多进程，合并 lookup 结果并调用 `svcgen::normalize_for_save`；`read_basalt_pack_name` 检查 `BASALTMF` 并限制读取头部大小避免大文件内存占用。

## 2. 关键文件与函数

- ``crates/core/src/ai.rs``
- ``crates/core/src/lookup.rs``
- ``crates/app/src/settings_page.rs``
- ``crates/app/src/svc_modal.rs``

具体函数名与行为以源码为准；修改行为必须同步更新本文件与 `05_追溯总表/F-00_追溯总表.md`。

## 3. 边界条件与错误处理

| 场景 | 处理规则 |
|---|---|
| 空输入/非法字符 | 先 trim/清洗/规范化；非法值返回中文错误或回落默认，不 panic |
| 文件写入 | 临时文件 + 原子替换（失败回退保留原文件）；写后权限/占用失败需回滚 |
| 并发/重复点击 | 操作互斥（installing/deploying/checking 标志或按钮禁用），后台线程不阻塞 UI |
| 未配置/缺文件 | 返回明确原因（如“未配置…”/“找不到…”），不偷偷使用当前目录或空值 |
| 路径安全 | 安装/部署路径限制在程序数据目录；拒绝绝对路径、`..`、`-` 开头仓库参数 |

## 4. 测试接缝与验收缺口

- full_suite::ai_endpoint_and_json_extraction / lookup_repo_and_version_cleaning
- UI-M-11 AI 设置页与连接测试状态
- 集成 E2E 本地模拟 OpenAI 服务测试连接/模型列表/生成

**已知缺口/说明**：无。

## 5. 写作与变更义务

- 改代码同次提交更新本文件；改要求同时更新 `02_要件定义/F-15_AI分析与Basalt配置填入.md` 与 `05_追溯总表/F-00_追溯总表.md`。
- 产生实现裁定追加到 `07_决策记录/F-00_决策记录.md`。
