# F-13 Web访问门面与配置同步 — 详细设计

| 项目 | 内容 |
|---|---|
| 文档ID | F13-DD |
| 版本 | 1.0（2026-12-28） |
| 上游设计 | `03_基本设计/F-13_Web访问门面与配置同步.md` |
| 主要代码 | ``crates/core/src/web.rs``、``crates/core/src/command.rs``、``crates/core/src/config.rs``、``crates/app/src/svc_modal.rs`` |

## 1. 实现要点

- `web.rs`：`set_json_path` 按点分路径创建中间对象；`apply_config` 先检查配置文件存在，端口非法返回错误，使用 `.json.tmp` 临时文件原子替换。
- `sync_def` 仅在 `portIsStatus` 默认 true 且状态类型为 port 时同步状态端口；Basalt 通过 configField 写 `server.host/server.port`。

## 2. 关键文件与函数

- ``crates/core/src/web.rs``
- ``crates/core/src/command.rs``
- ``crates/core/src/config.rs``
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

- web.rs 单测 computes_url_from_fields / apply_config_writes_server_host_port
- full_suite::web_ipv6_url_and_apply_config / sync_def_status_port_exception
- UI-M-10 Web 字段在参数最上方且网址只读

**已知缺口/说明**：无。

## 5. 写作与变更义务

- 改代码同次提交更新本文件；改要求同时更新 `02_要件定义/F-13_Web访问门面与配置同步.md` 与 `05_追溯总表/F-00_追溯总表.md`。
- 产生实现裁定追加到 `07_决策记录/F-00_决策记录.md`。
