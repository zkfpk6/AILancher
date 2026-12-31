//! AILancher 手机控制台（F-26）的 PC 侧桥。
//!
//! 手机通过已经完成 E2E 握手的 WebSocket 发 `ctl` 请求，`remote::server` 把
//! 请求转到这里。这里只复用 AILancher 自己的运行器/监控/设置，不复制业务逻辑，
//! 也不引入任何外部后端。

use std::sync::{Arc, RwLock};

use ail_core::models::AppSettings;
use ail_core::monitor::Monitor;
use ail_core::paths::AppPaths;
use ail_core::remote::MobileHost;
use ail_core::runner::ServiceRunner;
use ail_core::config::ConfigStore;
use ail_core::updates::UpdateManager;
use ail_core::history::SampleHistoryStore;
use serde_json::{json, Value};

use crate::app_update::SelfUpdateController;

pub struct MobileHostImpl {
    runner: Arc<ServiceRunner>,
    monitor: Arc<Monitor>,
    settings: Arc<RwLock<AppSettings>>,
    store: ConfigStore,
    paths: AppPaths,
    update_mgr: Arc<UpdateManager>,
    app_update: Arc<SelfUpdateController>,
}

impl MobileHostImpl {
    pub fn new(
        runner: Arc<ServiceRunner>,
        monitor: Arc<Monitor>,
        settings: Arc<RwLock<AppSettings>>,
        store: ConfigStore,
        paths: AppPaths,
        update_mgr: Arc<UpdateManager>,
        app_update: Arc<SelfUpdateController>,
    ) -> Self {
        Self { runner, monitor, settings, store, paths, update_mgr, app_update }
    }

    fn svc_json(&self, id: &str) -> Option<Value> {
        let def = self.runner.def(id)?;
        let upd = self.update_mgr.get(&def.id);
        let template_version = def.template_version(upd.current.as_deref().or(upd.latest.as_deref()));
        Some(json!({
            "id": def.id,
            "name": def.name,
            "subtitle": def.subtitle.unwrap_or_default(),
            "icon": def.icon,
            "accent": def.accent.unwrap_or_default(),
            "web": def.web.unwrap_or_default(),
            "port": def.status.as_ref().map(|s| s.port).unwrap_or(0),
            "updateKind": def.update.as_ref().map(|u| u.kind.clone()).unwrap_or_else(|| "none".into()),
            "templateVersion": template_version,
        }))
    }
}

impl MobileHostImpl {
    fn snapshot_with_limit(&self, proc_limit: usize) -> Value {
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
            let upd = self.update_mgr.get(&def.id);
            item["update"] = json!({
                "current": upd.current, "latest": upd.latest, "latestTag": upd.latest_tag,
                "available": upd.available, "checked": upd.checked, "checking": upd.checking,
                "installing": upd.installing, "canInstall": upd.can_install,
                "kind": upd.kind, "note": upd.note, "error": upd.error,
            });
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
                    "gpu3d": p.gpu_3d, "gpuMem": p.gpu_mem, "gpuShared": p.gpu_shared,
                    "netDown": p.net_down, "netUp": p.net_up,
                    "disk": p.disk, "diskRead": p.disk_read, "diskWrite": p.disk_write,
                })
            })
            .collect();
        // 手机端「进程」页与电脑端同源：全量候选进程（各维度 Top 40 去重），先按 CPU 降序，客户端可任意列排序/搜索。
        // 快照带 procs 参数：概览 5 条、服务页 0 条、资源页 80 条，避免每 3 秒把无关进程列表全量传一遍。
        procs.sort_by(|a, b| {
            b["cpu"].as_f64().unwrap_or(0.0).partial_cmp(&a["cpu"].as_f64().unwrap_or(0.0)).unwrap()
        });
        procs.truncate(proc_limit.min(200));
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
        let host = ail_core::remote::server::host_name();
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
}

impl MobileHost for MobileHostImpl {
    fn snapshot(&self) -> Value {
        self.snapshot_with_limit(80)
    }

    fn snapshot_limited(&self, proc_limit: usize) -> Value {
        self.snapshot_with_limit(proc_limit)
    }

    fn app_update_check(&self) -> Result<Value, String> {
        self.app_update.check()
    }

    fn app_update_install(&self) -> Result<Value, String> {
        self.app_update.install()
    }

    fn app_update_status(&self) -> Result<Value, String> {
        Ok(self.app_update.status())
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

    fn settings_summary(&self) -> Value {
        let s = self.settings.read().map(|g| g.clone()).unwrap_or_default();
        let mirrors: Vec<Value> = s
            .github_mirrors
            .mirrors
            .iter()
            .map(|m| json!({ "name": m.name, "prefix": m.prefix, "enabled": m.enabled }))
            .collect();
        json!({
            "githubToken": s.github_token.unwrap_or_default(),
            "githubMirrorEnabled": s.github_mirror_enabled,
            "mirrors": mirrors,
            "language": s.language,
            "autoCheckSelfUpdate": s.auto_check_self_update,
            "theme": s.theme,
            "seed": s.seed,
        })
    }

    fn service_detail(&self, id: &str) -> Result<Value, String> {
        let def = self.runner.def(id).ok_or_else(|| format!("service-not-found:{id}"))?;
        let ovs = self.store.load_overrides();
        let ov = ovs.service(id).cloned().unwrap_or_default();
        let fields: Vec<Value> = def.fields.iter().map(|f| {
            let value = ov.fields.get(&f.key).cloned().flatten()
                .unwrap_or_else(|| f.default.clone().unwrap_or_default());
            json!({
                "key": f.key, "label": f.label, "kind": f.kind, "group": f.group,
                "desc": f.desc.clone().unwrap_or_default(), "unit": f.unit.clone().unwrap_or_default(),
                "default": f.default.clone().unwrap_or_default(), "value": value,
                "options": f.options.clone().unwrap_or_default(),
                "arg": f.arg.clone().unwrap_or_default(), "env": f.env.clone().unwrap_or_default(),
            })
        }).collect();
        let cfs = ail_core::svcgen::merged_config_files(&def, Some(&ov));
        let configs: Vec<Value> = cfs
            .iter()
            .map(|c| json!({ "key": c.key, "label": c.label, "path": c.path, "desc": c.desc.clone().unwrap_or_default() }))
            .collect();
        // 当前启动配置：`config` 字段（或 --config 参数）指向的配置文件标签。
        let cfg_field_val = ov
            .fields
            .get("config")
            .cloned()
            .flatten()
            .or_else(|| def.fields.iter().find(|f| f.key.eq_ignore_ascii_case("config")).and_then(|f| f.default.clone()))
            .unwrap_or_default();
        let active_config = cfs
            .iter()
            .find(|c| !cfg_field_val.is_empty() && c.path.replace('\\', "/").eq_ignore_ascii_case(&cfg_field_val.replace('\\', "/")))
            .or_else(|| cfs.first())
            .map(|c| c.label.clone())
            .unwrap_or_default();
        // 生效的命令行（含 override 展开）与程序/工作目录（手机端只读展示）。
        let first = ail_core::command::build(&def, Some(&ov));
        let mut commands: Vec<String> = Vec::new();
        for i in 0..def.processes.len() {
            let c = if i == 0 {
                first.clone()
            } else {
                ail_core::command::build_secondary(&def, i, Some(&ov))
            };
            let d = c.display();
            if !d.trim().is_empty() {
                commands.push(d);
            }
        }
        let upd = self.update_mgr.get(&def.id);
        let template_version = def.template_version(upd.current.as_deref().or(upd.latest.as_deref()));
        Ok(json!({
            "id": def.id, "name": def.name, "subtitle": def.subtitle.clone().unwrap_or_default(),
            "icon": def.icon, "accent": def.accent.clone().unwrap_or_default(), "web": def.web.clone().unwrap_or_default(),
            "templateVersion": template_version,
            "exe": first.exe.clone(), "cwd": first.cwd.clone().unwrap_or_default(),
            "commands": commands, "activeConfig": active_config,
            "fields": fields, "configFiles": configs,
            "extraArgs": ov.extra_args, "extraEnv": ov.extra_env,
            "configField": def.fields.iter().find(|f| f.arg.as_deref().map(|a| a == "--config" || a.starts_with("--config=")).unwrap_or(false) || f.key.eq_ignore_ascii_case("config")).map(|f| f.key.clone()),
            "update": {
                "current": upd.current, "latest": upd.latest, "latestTag": upd.latest_tag,
                "available": upd.available, "checked": upd.checked, "checking": upd.checking,
                "installing": upd.installing, "canInstall": upd.can_install, "kind": upd.kind, "note": upd.note, "error": upd.error,
            },
        }))
    }

    fn service_save(&self, id: &str, payload: &Value) -> Result<Value, String> {
        let def = self.runner.def(id).ok_or_else(|| format!("service-not-found:{id}"))?;
        let mut ovs = self.store.load_overrides();
        let mut ov = ovs.service(id).cloned().unwrap_or_default();
        if let Some(vals) = payload.get("fields").and_then(|x| x.as_object()) {
            for (k, v) in vals {
                let Some(f) = def.fields.iter().find(|f| f.key.eq_ignore_ascii_case(k)) else { continue };
                // 电脑本机路径（path / folder）在手机端只读：即使客户端误传也不落盘。
                if f.kind.eq_ignore_ascii_case("path") || f.kind.eq_ignore_ascii_case("folder") {
                    continue;
                }
                let s = if v.is_null() { None } else if let Some(t) = v.as_str() { Some(t.to_string()) } else { Some(v.to_string()) };
                ov.fields.insert(k.clone(), s);
            }
        }
        if let Some(args) = payload.get("extraArgs").and_then(|x| x.as_array()) {
            ov.extra_args = args.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect();
        }
        if let Some(envs) = payload.get("extraEnv").and_then(|x| x.as_object()) {
            ov.extra_env = envs.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect();
        }
        // 找到原 key 大小写并写回
        let key = ovs.services.keys().find(|k| k.eq_ignore_ascii_case(id)).cloned().unwrap_or_else(|| id.to_string());
        ovs.services.insert(key, ov);
        self.store.save_overrides(&ovs).map_err(|e| e.to_string())?;
        self.runner.set_overrides(ovs);
        Ok(json!({ "ok": true, "id": id }))
    }

    fn templates(&self) -> Value {
        let list = ail_core::schemas::load_schemas(&self.paths);
        let templates: Vec<Value> = list.iter().map(|s| {
            json!({
                "id": s.id, "name": s.name, "subtitle": s.subtitle.clone().unwrap_or_default(),
                "icon": s.icon, "notes": s.notes.clone().unwrap_or_default(),
                "fields": s.fields.len(),
                "official": ail_core::schemas::is_official_schema_id(&s.id),
                "templateVersion": s.template_version(None),
                "repo": s.update.as_ref().and_then(|u| u.repo.clone()).or_else(|| s.update.as_ref().and_then(|u| u.package.clone())).unwrap_or_default(),
            })
        }).collect();
        json!({ "templates": templates })
    }

    fn template_instantiate(&self, id: &str) -> Result<Value, String> {
        let schemas = ail_core::schemas::load_schemas(&self.paths);
        let schema = schemas.iter().find(|s| s.id.eq_ignore_ascii_case(id))
            .ok_or_else(|| format!("template-not-found:{id}"))?;
        let existing = self.runner.defs();
        let inst = ail_core::schemas::create_instance_from_schema(schema, &existing, &self.paths)?;
        let defs = self.store.load_services();
        self.runner.sync_defs(defs.clone());
        self.update_mgr.sync_defs(defs);
        Ok(json!({ "ok": true, "id": inst.id, "name": inst.name }))
    }

    fn check_updates(&self) -> Result<Value, String> {
        self.update_mgr.start_check(true, true);
        Ok(json!({ "ok": true, "started": true }))
    }

    fn install_update(&self, id: &str) -> Result<Value, String> {
        self.install_update_tag(id, None)
    }

    fn install_update_tag(&self, id: &str, tag: Option<&str>) -> Result<Value, String> {
        if self.runner.def(id).is_none() {
            return Err(format!("service-not-found:{id}"));
        }
        if let Some(t) = tag.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let st = self.update_mgr.get(id);
            if !st.releases.iter().any(|r| r.tag.eq_ignore_ascii_case(t) || r.version.eq_ignore_ascii_case(t)) {
                return Err(format!("release-not-found:{t}"));
            }
            self.update_mgr.install(id, Some(t.to_string()));
        } else {
            self.update_mgr.install(id, None);
        }
        Ok(json!({ "ok": true, "started": true }))
    }

    fn install_all(&self) -> Result<Value, String> {
        let ids: Vec<String> = self
            .update_mgr
            .list()
            .into_iter()
            .filter(|s| s.available && s.can_install && !s.installing)
            .map(|s| s.id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(json!({ "ok": true, "started": 0 }));
        }
        let mgr = self.update_mgr.clone();
        let list = ids.clone();
        std::thread::spawn(move || {
            for id in list {
                mgr.install(&id, None);
                // 单个装完（installing=false）再装下一个，避免并发解压/替换互相踩踏。
                for _ in 0..7200 {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if !mgr.get(&id).installing {
                        break;
                    }
                }
            }
        });
        Ok(json!({ "ok": true, "started": ids.len() }))
    }

    fn progress(&self, id: &str) -> Result<Value, String> {
        if id.trim().is_empty() {
            let mut map = serde_json::Map::new();
            for st in self.update_mgr.list() {
                let p = self.update_mgr.progress(&st.id);
                if st.installing || p.is_some() {
                    map.insert(st.id.clone(), json!({
                        "installing": st.installing,
                        "phase": p.as_ref().map(|x| x.phase.clone()).unwrap_or_default(),
                        "percent": p.as_ref().map(|x| x.percent).unwrap_or(0),
                        "message": p.as_ref().map(|x| x.message.clone()).unwrap_or_default(),
                    }));
                }
            }
            return Ok(json!({ "services": map }));
        }
        let st = self.update_mgr.get(id);
        let p = self.update_mgr.progress(id);
        Ok(json!({
            "installing": st.installing,
            "phase": p.as_ref().map(|x| x.phase.clone()).unwrap_or_default(),
            "percent": p.as_ref().map(|x| x.percent).unwrap_or(0),
            "message": p.as_ref().map(|x| x.message.clone()).unwrap_or_default(),
            "downloaded": p.as_ref().map(|x| x.downloaded).unwrap_or(0),
            "total": p.as_ref().map(|x| x.total).unwrap_or(0),
        }))
    }

    fn check_status(&self) -> Result<Value, String> {
        serde_json::to_value(self.update_mgr.check_state()).map_err(|e| e.to_string())
    }

    fn stop_all(&self) -> Result<Value, String> {
        self.runner.stop_all();
        Ok(json!({ "ok": true }))
    }

    fn service_delete(&self, id: &str) -> Result<Value, String> {
        if self.runner.def(id).is_none() {
            return Err(format!("service-not-found:{id}"));
        }
        let _ = self.runner.stop(id);
        let msg = ail_core::svcgen::delete_service(id, &self.paths)?;
        let defs = self.store.load_services();
        self.runner.sync_defs(defs.clone());
        self.update_mgr.sync_defs(defs);
        Ok(json!({ "ok": true, "id": id, "message": msg }))
    }

    fn history(&self) -> Result<Value, String> {
        let store = SampleHistoryStore::new(&self.paths);
        let days = store.days();
        Ok(json!({ "days": days }))
    }

    fn history_day(&self, day: &str) -> Result<Value, String> {
        if !day.is_empty() && !day.chars().all(|c| c.is_ascii_digit() || c == '-') {
            return Err(format!("bad-day:{day}"));
        }
        let store = SampleHistoryStore::new(&self.paths);
        let d = if day.trim().is_empty() { None } else { Some(day) };
        let records = store.read_day(d);
        Ok(json!({ "day": day, "records": records }))
    }

    fn history_clear(&self, day: Option<&str>) -> Result<Value, String> {
        let store = SampleHistoryStore::new(&self.paths);
        let ok = match day.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            Some(d) => store.clear_day(Some(d)),
            None => store.clear_all(),
        };
        Ok(json!({ "ok": ok }))
    }

    fn hardware(&self, force: bool) -> Result<Value, String> {
        let info = ail_core::hwinfo::collect_with_db(&self.paths.hardware_db_file(), force);
        let summary = crate::page_hw::summary_text(&info);
        Ok(json!({ "info": info, "summary": summary }))
    }

    fn versions(&self, id: &str) -> Result<Value, String> {
        if self.runner.def(id).is_none() {
            return Err(format!("service-not-found:{id}"));
        }
        let st = self.update_mgr.get(id);
        let state = serde_json::to_value(&st).map_err(|e| e.to_string())?;
        let prog = self.update_mgr.progress(id);
        Ok(json!({
            "state": state,
            "progress": prog.map(|p| json!({
                "phase": p.phase, "percent": p.percent, "message": p.message,
            })),
        }))
    }

    fn config_read(&self, id: &str, key: &str) -> Result<Value, String> {
        let def = self.runner.def(id).ok_or_else(|| format!("service-not-found:{id}"))?;
        let ovs = self.store.load_overrides();
        let ov = ovs.service(id).cloned().unwrap_or_default();
        let cfs = ail_core::svcgen::merged_config_files(&def, Some(&ov));
        let cf = cfs
            .iter()
            .find(|c| c.key.eq_ignore_ascii_case(key))
            .ok_or_else(|| format!("config-not-found:{key}"))?;
        let text = crate::jobs::read_config_file_text(cf);
        Ok(json!({
            "key": cf.key, "label": cf.label, "path": cf.path,
            "desc": cf.desc.clone().unwrap_or_default(), "text": text,
        }))
    }

    fn config_save(&self, id: &str, key: &str, text: &str) -> Result<Value, String> {
        let def = self.runner.def(id).ok_or_else(|| format!("service-not-found:{id}"))?;
        let ovs = self.store.load_overrides();
        let ov = ovs.service(id).cloned().unwrap_or_default();
        let cfs = ail_core::svcgen::merged_config_files(&def, Some(&ov));
        let cf = cfs
            .iter()
            .find(|c| c.key.eq_ignore_ascii_case(key))
            .ok_or_else(|| format!("config-not-found:{key}"))?;
        let cleaned = ail_core::config::sanitize_json(text);
        let (ok, msg) = crate::jobs::write_config_checked(cf, &cleaned);
        if ok {
            Ok(json!({ "ok": true, "message": msg }))
        } else {
            Err(msg)
        }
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
