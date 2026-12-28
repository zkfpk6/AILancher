//! 模板的一键部署：Git 克隆到程序数据目录 → 释放模板自带资源 → 执行准备命令 → 自动回填实例路径与字段。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::models::ServiceDef;
use crate::paths::AppPaths;

const PANSou_GATEWAY: &[u8] = include_bytes!("../assets/pansou-gateway.exe");

pub fn apps_root(paths: &AppPaths) -> PathBuf {
    paths.data_dir().join("apps")
}

/// 校验并规范化模板里的相对落盘路径：拒绝绝对路径、盘符与任意 `..` 段（不只看开头）。
fn safe_rel_path(rel: &str, allow_dot: bool) -> Option<String> {
    let s = rel.replace('/', "\\");
    let s = s.trim_matches('\\');
    if s.is_empty() || s.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('\\') {
        let seg = seg.trim();
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return if allow_dot { Some(".".into()) } else { None };
    }
    Some(parts.join("\\"))
}

fn safe_join(dir: &Path, rel: &str) -> Option<PathBuf> {
    let safe = safe_rel_path(rel, true)?;
    if safe == "." {
        Some(dir.to_path_buf())
    } else {
        Some(dir.join(safe))
    }
}

/// 去掉 Windows `\\?\` verbatim 前缀（UNC 的 `\\?\UNC\` 还原为 `\\`）。
fn strip_verbatim_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{}", rest));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p
}

/// 模板的目标安装目录（位于 AILancher 自己的 data/apps 下）。
pub fn target_dir(def: &ServiceDef, paths: &AppPaths) -> PathBuf {
    let rel = def
        .deploy
        .as_ref()
        .and_then(|d| d.dir.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&def.id);
    // 只允许相对目录名，拒绝盘符、绝对路径，以及内部包含 `..` 的路径穿越。
    match safe_rel_path(rel, false) {
        Some(safe) if !safe.contains('\\') => apps_root(paths).join(safe),
        _ => {
            let fallback = safe_rel_path(&def.id, false)
                .filter(|s| !s.contains('\\'))
                .unwrap_or_else(|| "service".into());
            apps_root(paths).join(fallback)
        }
    }
}

pub fn repo_of(def: &ServiceDef) -> Option<String> {
    let raw = def
        .deploy
        .as_ref()
        .and_then(|d| d.repo.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| def.update.as_ref().and_then(|u| u.repo.clone()))?;
    if raw.starts_with('-') {
        return None;
    }
    if raw.starts_with("http://") || raw.starts_with("https://") || raw.ends_with(".git") {
        Some(raw)
    } else {
        Some(format!("https://github.com/{}.git", raw.trim_matches('/')))
    }
}

/// 主进程是否还没有可用的本机安装（据此在版本弹窗把「安装」默认转为克隆部署）。
pub fn needs_deploy(def: &ServiceDef, paths: &AppPaths) -> bool {
    if def.deploy.is_none() && repo_of(def).is_none() {
        return false;
    }
    let target = target_dir(def, paths);
    let cloned = target.join(".git").exists();
    let p0_exe = def.processes.first().map(|p| p.exe.trim()).unwrap_or("");
    let dep_exe = def.deploy.as_ref().and_then(|d| d.exe.as_deref()).map(str::trim).filter(|s| !s.is_empty());
    // 实例/模板声明了具体可执行文件路径（含目录分隔符或绝对路径）时，只要该文件不存在就仍未部署完成；
    // 这样即使克隆成功但编译/准备步骤失败，也还能再次点「安装」重试。
    let looks_like_path = |s: &str| {
        !s.is_empty() && (Path::new(s).is_absolute() || s.contains('\\') || s.contains('/'))
    };
    let p0_path = looks_like_path(p0_exe).then_some(p0_exe);
    let dep_path = dep_exe.filter(|s| looks_like_path(s));
    if let Some(exe) = p0_path.or(dep_path) {
        let p = PathBuf::from(crate::command::expand_env_vars(exe));
        if p.is_absolute() {
            return !p.is_file();
        }
        let cwd = def
            .processes
            .first()
            .and_then(|p0| p0.cwd.clone())
            .or_else(|| def.cwd.clone())
            .unwrap_or_default();
        let cwd = cwd.trim();
        let base = if !cwd.is_empty() {
            PathBuf::from(crate::command::expand_env_vars(cwd))
        } else {
            target.clone()
        };
        return !base.join(&p).is_file();
    }
    // 没有具体 exe 路径（如依赖 PATH 里的 node.exe 或用户稍后再选）：克隆完成即视为已部署。
    !cloned
}

fn extract_bundled(def: &ServiceDef, dir: &Path) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let Some(dep) = def.deploy.as_ref() else {
        return Ok(done);
    };
    for b in &dep.bundled {
        let bytes: &[u8] = match b.asset.trim() {
            "pansou-gateway.exe" => PANSou_GATEWAY,
            other => return Err(crate::tf!("模板引用了未知的内置资源：{other}")),
        };
        let dest = dir
            .join(safe_rel_path(&b.path, false).ok_or_else(|| crate::i18n::tr("内置资源落盘路径不合法").to_string())?);
        if !dest.starts_with(dir) {
            return Err(crate::i18n::tr("内置资源落盘路径不合法").into());
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| crate::tf!("创建资源目录失败：{e}"))?;
        }
        fs::write(&dest, bytes).map_err(|e| crate::tf!("释放 {} 失败：{e}", b.asset))?;
        done.push(dest.to_string_lossy().to_string());
    }
    Ok(done)
}

fn run_step_step(cmd: &str, cwd: &Path) -> Result<String, String> {
    let out = if let Some(ps) = cmd.strip_prefix("ps:") {
        Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps])
            .current_dir(cwd)
            .output()
    } else {
        Command::new("cmd.exe").arg("/C").arg(cmd).current_dir(cwd).output()
    }
    .map_err(|e| crate::tf!("执行失败：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(crate::tf!("准备命令失败（{}）：{}", out.status.code().unwrap_or(-1), detail.chars().take(400).collect::<String>()))
    }
}

/// 执行一键部署并直接写回实例与用户字段。返回给用户看的结果摘要。
pub fn deploy_service(def: &ServiceDef, paths: &AppPaths) -> Result<String, String> {
    let dir = target_dir(def, paths);
    let repo = repo_of(def).ok_or_else(|| crate::i18n::tr("模板没有配置 Git 仓库地址，无法克隆部署").to_string())?;
    fs::create_dir_all(apps_root(paths)).map_err(|e| crate::tf!("无法创建程序安装目录：{e}"))?;

    let already_cloned = dir.join(".git").is_dir();
    if !already_cloned {
        if dir.is_dir() {
            let non_empty = fs::read_dir(&dir).map(|mut it| it.next().is_some()).unwrap_or(false);
            if non_empty {
                return Err(crate::tf!("目标目录已存在且非空：{}", dir.display()));
            }
        }
        let mut c = Command::new("git");
        c.arg("clone").arg("--depth").arg("1");
        if let Some(br) = def.deploy.as_ref().and_then(|d| d.branch.as_deref()).map(str::trim).filter(|s| !s.is_empty()) {
            c.arg("--branch").arg(br);
        }
        c.arg(&repo).arg(&dir);
        let out = c.output().map_err(|e| crate::tf!("无法执行 git（请确认已安装 Git）：{e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let _ = fs::remove_dir_all(&dir);
            return Err(crate::tf!("git clone 失败：{}", err.chars().take(500).collect::<String>()));
        }
    }

    let dir_s = dir.to_string_lossy().to_string();
    let mut log_lines: Vec<String> = Vec::new();
    let bundled = extract_bundled(def, &dir)?;
    if !bundled.is_empty() {
        log_lines.push(crate::tf!("已释放 {} 个内置文件", bundled.len()));
    }
    let steps = def.deploy.as_ref().map(|d| d.steps.clone()).unwrap_or_default();
    for st in &steps {
        let line = run_step_step(st, &dir)?;
        if !line.is_empty() {
            log_lines.push(line.lines().last().unwrap_or("").to_string());
        }
    }

    let (rel_exe, rel_cwd, rel_secondaries, field_tpl, version_path) = match def.deploy.as_ref() {
        Some(dep) => (
            dep.exe.clone(),
            dep.cwd.clone(),
            dep.secondary_exes.clone(),
            dep.fields.clone(),
            dep.version_path.clone(),
        ),
        None => (None, None, Vec::new(), BTreeMap::new(), None),
    };
    let cwd = safe_join(&dir, rel_cwd.as_deref().unwrap_or("."))
        .ok_or_else(|| crate::i18n::tr("模板 deploy.cwd 路径不合法").to_string())?;
    // canonicalize 在 Windows 上会返回 `\\?\C:\...` 形式；去掉 verbatim 前缀，避免实例/界面显示异常路径。
    let cwd = cwd.canonicalize().map(strip_verbatim_prefix).unwrap_or(cwd);
    let exe_path = match rel_exe.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => Some(safe_join(&dir, p).ok_or_else(|| crate::i18n::tr("模板 deploy.exe 路径不合法").to_string())?),
        None => None,
    };
    let exe_abs = exe_path.map(|p| p.to_string_lossy().to_string());
    let mut secondary_abs: Vec<String> = Vec::new();
    for p in &rel_secondaries {
        if p.trim().is_empty() {
            continue;
        }
        let sp = safe_join(&dir, p).ok_or_else(|| crate::i18n::tr("模板 deploy.secondaryExes 路径不合法").to_string())?;
        secondary_abs.push(sp.to_string_lossy().to_string());
    }

    // 回填实例文件（config/services/<id>.json），不改模板。实例文件可能是多服务包装格式。
    if let Some((inst_path, wrapped)) = crate::svcgen::find_service_file(&def.id, paths) {
        let text = fs::read_to_string(&inst_path).map_err(|e| e.to_string())?;
        let cleaned = crate::config::sanitize_json(&text);
        let mut inst: ServiceDef = if wrapped {
            let v: serde_json::Value = serde_json::from_str(&cleaned).map_err(|e| crate::tf!("读取服务实例失败：{e}"))?;
            let el = v
                .get("services")
                .and_then(|a| a.as_array())
                .and_then(|arr| {
                    arr.iter().find(|el| {
                        el.get("id").and_then(|s| s.as_str()).map(|s| s.eq_ignore_ascii_case(&def.id)).unwrap_or(false)
                    })
                })
                .ok_or_else(|| crate::i18n::tr("原服务文件中找不到该服务实例").to_string())?;
            serde_json::from_value(el.clone()).map_err(|e| crate::tf!("读取服务实例失败：{e}"))?
        } else {
            serde_json::from_str(&cleaned).map_err(|e| crate::tf!("读取服务实例失败：{e}"))?
        };
        inst.cwd = Some(cwd.to_string_lossy().to_string());
        if inst.processes.is_empty() {
            inst.processes.push(Default::default());
        }
        if let Some(exe) = exe_abs.as_deref() {
            inst.processes[0].exe = exe.to_string();
        }
        inst.processes[0].cwd = Some(cwd.to_string_lossy().to_string());
        for (i, exe) in secondary_abs.iter().enumerate() {
            let idx = i + 1;
            if inst.processes.len() <= idx {
                inst.processes.push(Default::default());
            }
            inst.processes[idx].exe = exe.clone();
            inst.processes[idx].cwd = Some(cwd.to_string_lossy().to_string());
        }
        if let Some(vp) = version_path.as_deref().filter(|s| !s.trim().is_empty()) {
            let vp_path = safe_join(&dir, vp).ok_or_else(|| crate::i18n::tr("模板 deploy.versionPath 路径不合法").to_string())?;
            let u = inst.update.get_or_insert_with(Default::default);
            u.current_path = Some(vp_path.to_string_lossy().to_string());
        } else if let Some(exe) = exe_abs.as_deref() {
            let u = inst.update.get_or_insert_with(Default::default);
            if u.current_path.as_deref().unwrap_or("").trim().is_empty() {
                u.current_path = Some(exe.to_string());
            }
        }
        crate::svcgen::save_service_definition(&def.id, &inst, paths)?;
    }

    // 回填用户字段（如 PanSou 缓存/日志目录、Basalt 配置路径）。
    let store = crate::config::ConfigStore::new(paths.clone());
    let mut ovs = store.load_overrides();
    let mut entry = ovs.service(&def.id).cloned().unwrap_or_default();
    for (k, v) in &field_tpl {
        let val = v.replace("{DIR}", &dir_s);
        let val = if val.contains("://") { val } else { val.replace('/', "\\") };
        entry.fields.insert(k.clone(), Some(val));
    }
    ovs.put_service(&def.id, entry);
    store.save_overrides(&ovs).map_err(|e| crate::tf!("保存用户字段失败：{e}"))?;

    let mut summary = crate::tf!("已克隆到 {}", dir.display());
    if let Some(exe) = exe_abs {
        summary.push_str(&crate::tf!("，可执行文件 {}", exe));
    }
    if !log_lines.is_empty() {
        summary.push_str(&format!("（{}）", log_lines.join(" · ")));
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{DeploySpec, FieldSpec};

    #[test]
    fn target_dir_stays_under_apps_root() {
        let paths = AppPaths::with_dir(std::env::temp_dir().join("ail-deploy-test"));
        let mut def = ServiceDef { id: "pansou".into(), ..Default::default() };
        assert_eq!(target_dir(&def, &paths).file_name().unwrap(), "pansou");
        def.deploy = Some(DeploySpec { dir: Some("../evil".into()), ..Default::default() });
        assert!(target_dir(&def, &paths).starts_with(apps_root(&paths)));
    }
}