//! AILancher 核心（Rust 重写版）。
//!
//! 模块划分对应现役 C# 的 `src/Core`：
//! - [`models`]   ← ServiceModels.cs（服务定义、字段、覆盖、设置）
//! - [`paths`]    ← AppPaths.cs（全部路径由程序自身位置推导）
//! - [`config`]   ← ConfigStore.cs（服务扫描、覆盖、设置读写）
//! - [`command`]  ← CommandBuilder.cs（字段 + 覆盖 → 可执行命令行）
//! - [`runner`]   ← ServiceRunner.cs（Job Object、日志、状态机）
//! - [`monitor`]  ← MonitorService.cs（CPU / 内存 / 显卡 / 磁盘 / 网络 / 进程）
//! - [`temps`]    ← HardwareTemps.cs（磁盘温度、CPU ACPI 热区兜底）
//! - [`netproc`]  ← NetProcMonitor.cs（内核 ETW 每进程网速）
//! - [`history`]  ← SampleHistory.cs（按天 JSONL 采样历史）
//! - [`memrel`]   ← MemoryReleaser.cs（一键释放内存）
//! - [`logs`]     ← LogRetention.cs（日志保留）
//! - [`autostart`]← AutoStart.cs（计划任务开机自启，仅用户开关触发）
//! - [`hwinfo`]   ← HardwareInfoService.cs（SMBIOS + 注册表 + GDI + NVML，零 WMI）
//! - [`proc`]、[`pdh`]、[`nvml`]、[`sys`]：底层数据源封装

pub mod autostart;
pub mod i18n;
pub mod command;
pub mod config;
pub mod history;
pub mod hwinfo;
pub mod logs;
pub mod memrel;
pub mod models;
pub mod monitor;
pub mod netproc;
pub mod nvml;
pub mod paths;
pub mod pdh;
pub mod proc;
pub mod runner;
pub mod sys;
pub mod temps;
pub mod winutil;
pub mod http;
pub mod logos;
pub mod updates;
pub mod svcgen;
pub mod schemas;
pub mod lookup;
pub mod ai;
pub mod web;
pub mod deploy;
pub mod task;
pub mod cache;
pub mod mirror;
pub mod templates;
pub mod applog;
pub mod remote;
