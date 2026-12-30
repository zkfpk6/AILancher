//! AILancher 手机控制台（F-26）的 PC 侧桥。
//!
//! 手机通过已经完成 E2E 握手的 WebSocket 发 `ctl` 请求，`remote::server` 把
//! 请求转到这里。这里只复用 AILancher 自己的运行器/监控/设置，不复制业务逻辑，
//! 也不引入任何外部后端。

use std::sync::{Arc, RwLock};

use ail_core::models::AppSettings;
use ail_core::monitor::Monitor;
use ail_core::remote::MobileHost;
use ail_core::runner::ServiceRunner;
use serde_json::{json, Value};

pub struct MobileHostImpl {
    runner: Arc<ServiceRunner>,
    monitor: Arc<Monitor>,
    settings: Arc<RwLock<AppSettings>>,
}

impl MobileHostImpl {
    pub fn new(
        runner: Arc<ServiceRunner>,
        monitor: Arc<Monitor>,
        settings: Arc<RwLock<AppSettings>>,
    ) -> Self {
        Self { runner, monitor, settings }
    }

    fn svc_json(&self, id: &str) -> Option<Value> {
        let def = self.runner.def(id)?;
        Some(json!({
            "id": def.id,
            "name": def.name,
            "subtitle": def.subtitle.unwrap_or_default(),
            "icon": def.icon,
            "accent": def.accent.unwrap_or_default(),
            "web": def.web.unwrap_or_default(),
            "port": def.status.as_ref().map(|s| s.port).unwrap_or(0),
            "fields": def.fields.iter().map(|f| json!({
                "key": f.key, "label": f.label, "kind": f.kind,
                "default": f.default.clone().unwrap_or_default(),
                "group": f.group, "desc": f.desc.clone().unwrap_or_default(),
            })).collect::<Vec<_>>(),
            "notes": def.notes.unwrap_or_default(),
            "configFiles": def.config_files.as_ref().map(|v| v.len()).unwrap_or(0),
            "updateKind": def.update.as_ref().map(|u| u.kind.clone()).unwrap_or_else(|| "none".into()),
        }))
    }
}

impl MobileHost for MobileHostImpl {
    fn snapshot(&self) -> Value {
        let snap = self.monitor.snapshot();
        let statuses = self.runner.statuses();
        let svc_usage: std::collections::HashMap<&str, &ail_core::monitor::SvcSnap> =
            snap.services.iter().map(|s| (s.id.as_str(), s)).collect();
        let status_map: std::collections::HashMap<&str, &ail_core::runner::ServiceStatus> =
            statuses.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut services = Vec::new();
        for def in self.runner.defs() {
            let st = status_map.get(def.id.as_str()).copied();
            let usage = svc_usage.get(def.id.as_str()).copied();
            let mut item = self.svc_json(&def.id).unwrap_or_default();
            let (state, message, pids, uptime, log_path) = match st {
                Some(s) => (
                    s.state.as_str(),
                    s.message.clone().unwrap_or_default(),
                    s.pids.clone(),
                    s.uptime_secs,
                    s.log_path.clone().unwrap_or_default(),
                ),
                None => ("stopped", String::new(), Vec::new(), 0, String::new()),
            };
            item["state"] = json!(state);
            item["message"] = json!(message);
            item["pids"] = json!(pids);
            item["uptime"] = json!(uptime);
            item["logPath"] = json!(log_path);
            item["cpu"] = json!(usage.map(|u| u.cpu).unwrap_or(0.0));
            item["mem"] = json!(usage.map(|u| u.mem).unwrap_or(0));
            item["gpu3d"] = json!(usage.map(|u| u.gpu_3d).unwrap_or(0.0));
            services.push(item);
        }
        let running = services.iter().filter(|s| s["state"] == "running").count();
        let mut procs: Vec<Value> = snap
            .procs
            .iter()
            .map(|p| {
                json!({
                    "pid": p.pid, "name": p.name, "exe": p.exe,
                    "svc": p.svc.clone().unwrap_or_default(),
                    "cpu": p.cpu, "mem": p.mem,
                    "gpu3d": p.gpu_3d,
                    "netDown": p.net_down, "netUp": p.net_up,
                    "disk": p.disk, "diskRead": p.disk_read, "diskWrite": p.disk_write,
                })
            })
            .collect();
        // 手机屏幕只放得下 Top N；先按 CPU 降序，客户端仍可自行重排。
        procs.sort_by(|a, b| {
            b["cpu"].as_f64().unwrap_or(0.0).partial_cmp(&a["cpu"].as_f64().unwrap_or(0.0)).unwrap()
        });
        procs.truncate(80);
        let disks: Vec<Value> = snap
            .disks
            .iter()
            .map(|d| {
                json!({
                    "name": d.name, "model": d.model.clone().unwrap_or_default(),
                    "media": d.media.clone().unwrap_or_default(),
                    "total": d.total, "free": d.free, "pct": d.pct,
                    "active": d.active, "read": d.read, "write": d.write,
                    "temp": d.temp,
                })
            })
            .collect();
        let gpu = snap.gpu.as_ref().map(|g| {
            json!({
                "name": g.name, "memUsed": g.mem_used, "memTotal": g.mem_total,
                "sharedUsed": g.shared_used, "sharedTotal": g.shared_total,
                "threeD": g.three_d, "temp": g.temp, "power": g.power,
            })
        });
        let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-PC".into());
        json!({
            "t": "snapshot",
            "host": host,
            "version": env!("CARGO_PKG_VERSION"),
            "os": "Windows",
            "ts": snap.ts,
            "uptime": snap.uptime,
            "stats": {
                "cpu": snap.cpu, "cores": snap.cores, "cpuName": snap.cpu_name,
                "memUsed": snap.mem_used, "memTotal": snap.mem_total, "memPct": snap.mem_pct,
                "netUp": snap.net_up, "netDown": snap.net_down,
                "netUpTotal": snap.net_up_total, "netDownTotal": snap.net_down_total,
                "gpu": gpu, "disks": disks,
                "cpuTemp": snap.cpu_temp,
            },
            "counts": { "total": services.len(), "running": running },
            "services": services,
            "procs": procs,
        })
    }

    fn service_action(&self, id: &str, action: &str) -> Result<Value, String> {
        if self.runner.def(id).is_none() {
            return Err(format!("service-not-found:{id}"));
        }
        match action {
            "start" => self.runner.start(id)?,
            "stop" => self.runner.stop(id)?,
            "restart" => self.runner.restart(id)?,
            _ => return Err(format!("unknown-action:{action}")),
        }
        Ok(json!({ "ok": true, "id": id, "action": action }))
    }

    fn service_logs(&self, id: &str, from: usize) -> Result<Value, String> {
        if self.runner.def(id).is_none() {
            return Err(format!("service-not-found:{id}"));
        }
        let (next, lines) = self.runner.logs(id, from);
        Ok(json!({ "next": next, "lines": lines }))
    }

    fn release_memory(&self, mode: &str) -> Result<Value, String> {
        let full = match mode {
            "full" => true,
            "trim" => false,
            _ => return Err(format!("unknown-mode:{mode}")),
        };
        let keep = self
            .settings
            .read()
            .map(|s| s.memory_keep_processes.clone())
            .unwrap_or_default();
        let r = ail_core::memrel::run_with_whitelist(&self.runner, full, &keep);
        serde_json::to_value(r).map_err(|e| e.to_string())
    }

    fn kill_process(&self, pid: u32) -> Result<Value, String> {
        if pid == 0 || pid == std::process::id() {
            return Err("protected-pid".into());
        }
        // 手机端“结束进程”只允许普通应用进程；系统关键进程与外壳直接拒绝，
        // 避免误触导致电脑蓝屏/注销。服务进程请走 service stop（有优雅停止与回收）。
        let image = ail_core::proc::process_image(pid).ok_or_else(|| "process-not-found".to_string())?;
        let base = std::path::Path::new(&image)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if base.is_empty() || protected_process(&base) {
            return Err(format!("protected-process:{base}"));
        }
        ail_core::proc::kill_pid(pid);
        Ok(json!({ "ok": true, "pid": pid, "name": base }))
    }
}

fn protected_process(base: &str) -> bool {
    const PROTECTED: &[&str] = &[
        "system", "system idle process", "registry", "smss.exe", "csrss.exe",
        "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "svchost.exe",
        "dwm.exe", "explorer.exe", "fontdrvhost.exe", "sihost.exe", "ctfmon.exe",
        "taskhostw.exe", "audiodg.exe", "memory compression",
    ];
    PROTECTED.iter().any(|x| *x == base)
}

#[cfg(test)]
mod tests {
    use super::protected_process;

    #[test]
    fn refuses_windows_critical_images_but_allows_normal_apps() {
        for name in ["system", "lsass.exe", "csrss.exe", "winlogon.exe", "explorer.exe", "dwm.exe"] {
            assert!(protected_process(name), "{name} 应被拒绝");
        }
        for name in ["doubao.exe", "chrome.exe", "ailauncher.exe", "code.exe"] {
            assert!(!protected_process(name), "{name} 应允许");
        }
    }
}
