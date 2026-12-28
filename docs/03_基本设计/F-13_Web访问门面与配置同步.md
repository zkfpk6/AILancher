# F-13 Web访问门面与配置同步 — 基本设计

| 项目 | 内容 |
|---|---|
| 文档ID | F13-BD |
| 版本 | 1.0（2026-12-28） |
| 上游要件 | `02_要件定义/F-13_Web访问门面与配置同步.md` |
| 下游细化 | `04_详细设计/F-13_Web访问门面与配置同步.md` |

## 1. 构成与职责

支持 Web 的服务（含 Basalt）把地址与端口抽象到启动参数最上方，实例网页地址只读展示；保存/启动时同步写入引擎配置文件。

```text
UI 层（crates/app/src）
  ├─ 页面/弹窗/抽屉/悬浮窗渲染与交互
  ├─ 后台任务与消息回收（jobs.rs / spawn_bg）
  └─ 只读快照与状态显示
核心层（crates/core/src）
  ├─ 配置/模板/实例/覆盖读写
  ├─ 运行器/部署/更新/AI/监控数据源
  └─ 纯函数校验、清洗与持久化
本地磁盘（程序目录）
  ├─ config/（schemas、services、release-notes）
  ├─ data/（settings.json、overrides.json、apps、sample-history、缓存）
  └─ logs/
```

## 2. 设计要点

- `web.rs` 提供 `field_value/raw_field_value/host_value/port_value/effective_url/sync_def/apply_config`。
- `ConfigStore::load_services` 合并后调用 `sync_def` 计算 web 与状态端口；`command::build` 将 host/port 字段放在最前并提供对应 env/arg。
- PanSou 由 `portProcess`/`portEnv` 注入后端端口环境变量。

## 3. 主要数据流

1. 输入/配置：用户在界面修改草稿 → 保存动作校验/规范化 → 原子写 JSON（失败保留原文件并回显错误）。
2. 运行态：后台线程执行耗时操作（部署/更新/服务启停/AI）→ 通过消息队列或状态对象回传 → UI 更新并 toast。
3. 展示：页面只读 `Root` 中缓存的数据与快照，不在绘制函数里做阻塞 IO。

## 4. 与其它机能的接点

| 接点 | 说明 |
|---|---|
| F-07 模板与实例 | 所有服务配置读取/保存均经过模板合并与实例覆盖 |
| F-10 运行器 | 服务操作与状态查询统一由 ServiceRunner 提供 |
| F-14/F-15/F-16 | 更新、AI 解析、PanSou 部署复用同一套配置与服务定义模型 |
| F-19/F-20 | 设置持久化、窗口与主题状态集中管理 |

## 5. 失败姿态

| 情形 | 表现 |
|---|---|
| 配置文件损坏/缺失 | 跳过坏文件或回落默认值，保留错误原因，不崩溃 |
| 后台任务失败 | 界面恢复可操作状态，toast/面板显示具体错误，不静默吞掉 |
| 外部网络不可用 | 提示网络/限流/超时原因；不影响本地服务管理 |
| 硬件/传感器缺失 | 显示占位或省略，不写虚假数值 |
