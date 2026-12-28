# F-16 PanSou部署与网关资产 — 详细设计

| 项目 | 内容 |
|---|---|
| 文档ID | F16-DD |
| 版本 | 1.0（2026-12-28） |
| 上游设计 | `03_基本设计/F-16_PanSou部署与网关资产.md` |
| 主要代码 | ``crates/core/src/deploy.rs``、``crates/core/src/command.rs``、``crates/core/src/schemas.rs``、``config/schemas/pansou.json`` |

## 1. 实现要点

- `config/schemas/pansou.json`、`crates/core/assets/pansou-gateway.exe`：内置资产大小 6,375,936 字节并随二进制嵌入。
- `deploy.rs`：`safe_join` 限制 bundled.path 在目标目录内；`command.rs`：PanSou 的 `GATEWAY_LISTEN` 只在附加进程设置，避免污染其他服务。

## 2. 关键文件与函数

- ``crates/core/src/deploy.rs``
- ``crates/core/src/command.rs``
- ``crates/core/src/schemas.rs``
- ``config/schemas/pansou.json``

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

- full_suite::builtin_schemas_invariants / command_shapes_and_pansou_secondary_env / deploy_local_git_end_to_end_and_cwd
- E2E 本地模拟 PanSou 仓库全链路

**已知缺口/说明**：无。

## 5. 写作与变更义务

- 改代码同次提交更新本文件；改要求同时更新 `02_要件定义/F-16_PanSou部署与网关资产.md` 与 `05_追溯总表/F-00_追溯总表.md`。
- 产生实现裁定追加到 `07_决策记录/F-00_决策记录.md`。
