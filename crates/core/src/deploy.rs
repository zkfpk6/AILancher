//! 模板的一键部署：Git 克隆 / 发布包安装到程序数据目录 → 释放模板自带资源 → 执行准备命令 → 自动回填实例路径与字段。

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crate::http::HttpClient;
use crate::models::{AppSettings, ServiceDef, UpdateSpec};
use crate::paths::AppPaths;
use crate::task::TaskEvent;

const PANSOU_GATEWAY: &[u8] = include_bytes!("../assets/pansou-gateway.exe");
const PANSOU_UPDATE_PS1: &[u8] = include_bytes!("../assets/pansou-update.ps1");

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
    // 仅用于版本检查、由包管理器/uvx 直接运行的模板（没有 deploy 配置且安装方式为 command，如 Open WebUI）
    // 不需要也不能 git clone 部署；其 update.repo 仅供更新检查使用。
    if def.deploy.is_none()
        && def
            .update
            .as_ref()
            .and_then(|u| u.install_type.as_deref())
            .map(|t| t.eq_ignore_ascii_case("command"))
            .unwrap_or(false)
    {
        return None;
    }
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

/// 是否属于「下载并安装发布包」型模板（区别于 git clone + 构建型，如 PanSou）。
fn release_update_spec(def: &ServiceDef) -> Option<&UpdateSpec> {
    let dep = def.deploy.as_ref()?;
    if !dep.steps.is_empty() {
        return None;
    }
    let u = def.update.as_ref()?;
    let kind = u.kind.to_lowercase();
    if kind != "github-release" && kind != "feed" {
        return None;
    }
    let it = u.install_type.as_deref().unwrap_or("").to_lowercase();
    if !matches!(it.as_str(), "file" | "zip" | "targz" | "command") {
        return None;
    }
    if it == "command" && u.command_exe.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none() {
        return None;
    }
    if u.asset_regex.as_deref().unwrap_or("").trim().is_empty() && kind != "feed" {
        return None;
    }
    Some(u)
}

/// 主进程是否还没有可用的本机安装（据此在版本弹窗把「安装」默认转为部署/安装）。
pub fn needs_deploy(def: &ServiceDef, paths: &AppPaths) -> bool {
    if def.deploy.is_none() && repo_of(def).is_none() {
        return false;
    }
    let target = target_dir(def, paths);
    let marker = target.join(".ail-deployed");
    let p0_exe = def.processes.first().map(|p| p.exe.trim()).unwrap_or("");
    let dep_exe = def
        .deploy
        .as_ref()
        .and_then(|d| d.exe.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let looks_like_path = |s: &str| {
        !s.is_empty() && (Path::new(s).is_absolute() || s.contains('\\') || s.contains('/'))
    };
    // 已配置具体可执行文件路径：文件存在即视为已部署（涵盖用户自己指定的程序路径）。
    if looks_like_path(p0_exe) {
        let p = PathBuf::from(crate::command::expand_env_vars(p0_exe));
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
    // 发布包型模板：部署完成会写 .ail-deployed 标记。
    if release_update_spec(def).is_some() {
        if !marker.is_file() {
            return true;
        }
        if let Some(exe) = dep_exe.filter(|s| looks_like_path(s)) {
            let rel = safe_rel_path(exe, false).unwrap_or_else(|| exe.replace('/', "\\"));
            return !find_release_exe(&target, &rel).is_file();
        }
        return false;
    }
    let cloned = target.join(".git").exists();
    if let Some(exe) = dep_exe.filter(|s| looks_like_path(s)) {
        let rel = safe_rel_path(exe, false).unwrap_or_else(|| exe.replace('/', "\\"));
        return !target.join(rel).is_file();
    }
    if marker.is_file() {
        return false;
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
            "pansou-gateway.exe" => PANSOU_GATEWAY,
            "pansou-update.ps1" => PANSOU_UPDATE_PS1,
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

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

fn quote_arg(a: &str) -> String {
    if a.is_empty() || a.contains(' ') || a.contains('\t') || a.contains('"') {
        format!("\"{}\"", a.replace('"', "\\\""))
    } else {
        a.to_string()
    }
}

fn display_cmd(exe: &str, args: &[String]) -> String {
    let mut s = quote_arg(exe);
    for a in args {
        s.push(' ');
        s.push_str(&quote_arg(a));
    }
    s
}

fn flush_stream_line(
    raw: &mut Vec<u8>,
    sink: &Mutex<String>,
    emit: &(dyn Fn(TaskEvent) + Sync),
) {
    if raw.is_empty() {
        return;
    }
    let line = crate::runner::decode_console_bytes(raw);
    raw.clear();
    let line = line.trim_end_matches(['\r', '\n']).to_string();
    if line.trim().is_empty() {
        return;
    }
    {
        let mut g = sink.lock().unwrap();
        g.push_str(&line);
        g.push('\n');
        if g.len() > 200_000 {
            let keep = g.len() - 150_000;
            let mut cut = keep;
            while cut < g.len() && !g.is_char_boundary(cut) {
                cut += 1;
            }
            g.drain(..cut);
        }
    }
    emit(TaskEvent::Log(line));
}

fn pump_stream<R: Read>(
    mut reader: R,
    sink: Arc<Mutex<String>>,
    emit: &(dyn Fn(TaskEvent) + Sync),
) {
    let mut buf = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\n' || b == b'\r' {
                        flush_stream_line(&mut pending, &sink, emit);
                    } else {
                        pending.push(b);
                        if pending.len() >= 8192 {
                            flush_stream_line(&mut pending, &sink, emit);
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    flush_stream_line(&mut pending, &sink, emit);
}

/// 执行命令并把完整命令行、stdout/stderr 实时写入任务详情。
fn stream_command(
    mut cmd: Command,
    cwd: Option<&Path>,
    display: &str,
    emit: &(dyn Fn(TaskEvent) + Sync),
) -> Result<(i32, String, String), String> {
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    emit(TaskEvent::Log(format!("$ {display}")));
    let mut child = cmd.spawn().map_err(|e| crate::tf!("启动命令失败：{e}"))?;
    let out_buf = Arc::new(Mutex::new(String::new()));
    let err_buf = Arc::new(Mutex::new(String::new()));
    let (code, stdout, stderr) = std::thread::scope(|scope| {
        let out_h = child.stdout.take().map(|r| {
            let sink = out_buf.clone();
            scope.spawn(move || pump_stream(r, sink, emit))
        });
        let err_h = child.stderr.take().map(|r| {
            let sink = err_buf.clone();
            scope.spawn(move || pump_stream(r, sink, emit))
        });
        let code = match child.wait() {
            Ok(st) => st.code().unwrap_or(-1),
            Err(_) => -1,
        };
        if let Some(h) = out_h {
            let _ = h.join();
        }
        if let Some(h) = err_h {
            let _ = h.join();
        }
        let stdout = out_buf.lock().unwrap().clone();
        let stderr = err_buf.lock().unwrap().clone();
        (code, stdout, stderr)
    });
    Ok((code, stdout, stderr))
}

fn run_step_step(cmd: &str, cwd: &Path, emit: &(dyn Fn(TaskEvent) + Sync)) -> Result<String, String> {
    let (mut c, display) = if let Some(ps) = cmd.strip_prefix("ps:") {
        let mut c = Command::new("powershell.exe");
        let args = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps];
        c.args(args);
        let disp = display_cmd(
            "powershell.exe",
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
        (c, disp)
    } else {
        let mut c = Command::new("cmd.exe");
        let args = ["/D", "/C", cmd];
        c.args(args);
        let disp = display_cmd("cmd.exe", &args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        (c, disp)
    };
    hide_console(&mut c);
    let (code, stdout, stderr) = stream_command(c, Some(cwd), &display, emit)
        .map_err(|e| crate::tf!("执行失败：{e}"))?;
    let stdout = stdout.trim().to_string();
    let stderr = stderr.trim().to_string();
    if code == 0 {
        Ok(stdout)
    } else {
        let detail = match (stderr.is_empty(), stdout.is_empty()) {
            (false, false) => format!("{stderr}\n{stdout}"),
            (false, true) => stderr,
            (true, false) => stdout,
            (true, true) => String::new(),
        };
        Err(crate::tf!(
            "准备命令失败（{code}）：{}",
            detail
                .chars()
                .rev()
                .take(1200)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>()
        ))
    }
}

fn copy_dir_contents(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| crate::tf!("创建目录失败：{e}"))?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_contents(&from, &to)?;
        } else {
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).ok();
            }
            fs::copy(&from, &to).map_err(|e| crate::tf!("复制文件失败：{e}"))?;
        }
    }
    Ok(())
}

/// 在 PATH 与常见安装目录里解析裸命令名（node.exe / uvx.exe 等）。
fn find_program(name: &str) -> Option<PathBuf> {
    let raw = crate::command::expand_env_vars(name.trim());
    let p = Path::new(&raw);
    if p.is_absolute() || raw.contains('\\') || raw.contains('/') {
        return p.is_file().then(|| p.to_path_buf());
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(path) = std::env::var("PATH") {
        for part in path.split(';').filter(|s| !s.trim().is_empty()) {
            dirs.push(PathBuf::from(part.trim_matches('"')));
        }
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        dirs.push(PathBuf::from(&pf).join("nodejs"));
        dirs.push(PathBuf::from(&pf).join("uv"));
        dirs.push(PathBuf::from(&pf).join("Git").join("cmd"));
    }
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        dirs.push(PathBuf::from(&pf86).join("nodejs"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        dirs.push(PathBuf::from(&local).join("Programs").join("nodejs"));
        dirs.push(PathBuf::from(&local).join("Programs").join("uv"));
        dirs.push(PathBuf::from(&local).join("Microsoft").join("WinGet").join("Links"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        dirs.push(PathBuf::from(&profile).join(".local").join("bin"));
        dirs.push(PathBuf::from(&profile).join("go").join("bin"));
    }
    for d in dirs {
        let cand = d.join(&raw);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// 写入实例文件并保存用户字段；供 git 部署与发布包部署共用。
struct InstanceWriter<'a> {
    def: &'a ServiceDef,
    paths: &'a AppPaths,
}

impl<'a> InstanceWriter<'a> {
    fn write(
        &self,
        dir: &Path,
        cwd: &Path,
        exe_abs: Option<&str>,
        secondary_abs: &[String],
        version_path: Option<&str>,
        to_path: Option<&str>,
        to_dir: Option<&str>,
    ) -> Result<(), String> {
        let dir_s = dir.to_string_lossy().to_string();
        let found = crate::svcgen::find_service_file(&self.def.id, self.paths);
        let mut inst: ServiceDef = if let Some((inst_path, wrapped)) = found {
            let text = fs::read_to_string(&inst_path).map_err(|e| e.to_string())?;
            let cleaned = crate::config::sanitize_json(&text);
            if wrapped {
                let v: serde_json::Value = serde_json::from_str(&cleaned).map_err(|e| crate::tf!("读取服务实例失败：{e}"))?;
                let el = v
                    .get("services")
                    .and_then(|a| a.as_array())
                    .and_then(|arr| {
                        arr.iter().find(|el| {
                            el.get("id")
                                .and_then(|s| s.as_str())
                                .map(|s| s.eq_ignore_ascii_case(&self.def.id))
                                .unwrap_or(false)
                        })
                    })
                    .ok_or_else(|| crate::i18n::tr("原服务文件中找不到该服务实例").to_string())?;
                serde_json::from_value(el.clone()).map_err(|e| crate::tf!("读取服务实例失败：{e}"))?
            } else {
                serde_json::from_str(&cleaned).map_err(|e| crate::tf!("读取服务实例失败：{e}"))?
            }
        } else {
            // 实例文件丢失时部署曾成功但服务不出现；这里自动补建实例，保证部署结果可见。
            let existing = crate::config::ConfigStore::new(self.paths.clone()).load_services();
            let order = existing.iter().map(|d| d.order).fold(0.0_f64, f64::max) + 10.0;
            let inst = ServiceDef {
                id: self.def.id.clone(),
                schema: Some(
                    self.def
                        .schema
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| self.def.id.clone()),
                ),
                order,
                ..Default::default()
            };
            let dir_svc = self.paths.services_dir();
            fs::create_dir_all(&dir_svc).map_err(|e| e.to_string())?;
            let json = serde_json::to_string_pretty(&inst).map_err(|e| e.to_string())?;
            fs::write(dir_svc.join(format!("{}.json", inst.id)), json).map_err(|e| e.to_string())?;
            inst
        };
        inst.cwd = Some(cwd.to_string_lossy().to_string());
        if inst.processes.is_empty() {
            inst.processes.push(Default::default());
        }
        if let Some(exe) = exe_abs {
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
        if let Some(vp) = version_path.filter(|s| !s.trim().is_empty()) {
            let vp_path = safe_join(dir, vp).ok_or_else(|| crate::i18n::tr("模板 deploy.versionPath 路径不合法").to_string())?;
            let u = inst.update.get_or_insert_with(Default::default);
            u.current_path = Some(vp_path.to_string_lossy().to_string());
        } else if let Some(exe) = exe_abs {
            let u = inst.update.get_or_insert_with(Default::default);
            if u.current_path.as_deref().unwrap_or("").trim().is_empty() {
                u.current_path = Some(exe.to_string());
            }
        }
        {
            let u = inst.update.get_or_insert_with(Default::default);
            if let Some(p) = to_path.filter(|s| !s.is_empty()) {
                u.to_path = Some(p.to_string());
            }
            if let Some(d) = to_dir.filter(|s| !s.is_empty()) {
                u.to_dir = Some(d.to_string());
            }
            if let Some(args) = self.def.update.as_ref().and_then(|t| t.command_args.as_ref()) {
                let resolved: Vec<String> = args
                    .iter()
                    .map(|a| a.replace("{DIR}", &dir_s).replace("{TAG}", "{tag}"))
                    .collect();
                if resolved.iter().any(|a| a.contains(&dir_s) || a.contains("{tag}")) {
                    u.command_args = Some(resolved);
                }
            }
        }
        crate::svcgen::save_service_definition(&self.def.id, &inst, self.paths)?;
        let field_tpl: BTreeMap<String, String> = self
            .def
            .deploy
            .as_ref()
            .map(|d| d.fields.clone())
            .unwrap_or_default();
        let store = crate::config::ConfigStore::new(self.paths.clone());
        let mut ovs = store.load_overrides();
        let mut entry = ovs.service(&self.def.id).cloned().unwrap_or_default();
        for (k, v) in &field_tpl {
            let val = v.replace("{DIR}", &dir_s);
            let val = if val.contains("://") { val } else { val.replace('/', "\\") };
            entry.fields.insert(k.clone(), Some(val));
        }
        ovs.put_service(&self.def.id, entry);
        store.save_overrides(&ovs).map_err(|e| crate::tf!("保存用户字段失败：{e}"))?;
        Ok(())
    }
}

/// 查找 uv；找不到时把官方独立版下载到 data/apps/.tools/uv。
fn ensure_uv(
    paths: &AppPaths,
    settings: &AppSettings,
    emit: &(dyn Fn(TaskEvent) + Sync),
) -> Result<PathBuf, String> {
    if let Some(p) = find_program("uv.exe") {
        emit(TaskEvent::Log(format!("使用已有 uv：{}", p.display())));
        return Ok(p);
    }
    let root = apps_root(paths).join(".tools").join("uv");
    let exe = root.join("uv.exe");
    if exe.is_file() {
        emit(TaskEvent::Log(format!("使用已有 uv：{}", exe.display())));
        return Ok(exe);
    }
    let url = "https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-pc-windows-msvc.zip";
    let uv_name = "uv-x86_64-pc-windows-msvc.zip";
    let cache_key = crate::cache::key(&["uv", url]);
    let zip = crate::cache::cache_path(paths.exe_dir(), &cache_key, uv_name);
    let http = HttpClient::new(settings);
    let cancel = AtomicBool::new(false);
    emit(TaskEvent::Stage {
        text: crate::i18n::tr("正在下载 uv 工具链").into(),
        percent: Some(0.0),
    });
    let zip_log = zip.clone();
    let dl = crate::cache::download_cached_traced(
        &http,
        paths.exe_dir(),
        &cache_key,
        uv_name,
        url,
        0,
        300_000,
        &cancel,
        &|done, total| {
            emit(TaskEvent::Progress { done, total });
        },
        &|cand| {
            emit(TaskEvent::Log(format!("$ GET {cand} -> {}", zip_log.display())));
        },
    )
    .map_err(|e| crate::tf!("下载 uv 失败：{e}"))?;
    if dl.from_cache {
        emit(TaskEvent::Log(crate::tf!(
            "命中下载缓存：{}（{:.2} MB）",
            dl.path.display(),
            dl.size as f64 / 1_048_576.0
        )));
    } else {
        emit(TaskEvent::Log(crate::tf!(
            "uv 工具链下载完成（{:.2} MB）",
            dl.size as f64 / 1_048_576.0
        )));
    }
    emit(TaskEvent::Stage {
        text: crate::i18n::tr("正在解压 uv 工具链").into(),
        percent: None,
    });
    emit(TaskEvent::Log(format!(
        "$ tar.exe -xf {} -C {}",
        quote_arg(&dl.path.to_string_lossy()),
        quote_arg(&root.to_string_lossy())
    )));
    fs::create_dir_all(&root).map_err(|e| crate::tf!("创建 uv 目录失败：{e}"))?;
    crate::updates::extract_archive(&dl.path, &root, false)?;
    let uv_exe = find_named_file_simple(&root, "uv.exe")
        .ok_or_else(|| crate::i18n::tr("uv 压缩包中找不到 uv.exe").to_string())?;
    crate::cache::remove_cached(&dl.path);
    emit(TaskEvent::Log(crate::tf!("已删除下载缓存：{}", dl.path.display())));
    Ok(uv_exe)
}

fn find_named_file_simple(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case(name)).unwrap_or(false) {
                return Some(p);
            }
        }
    }
    None
}

fn deploy_release(
    def: &ServiceDef,
    paths: &AppPaths,
    settings: &AppSettings,
    dir: &Path,
    upd: &UpdateSpec,
    log_lines: &mut Vec<String>,
    emit: &(dyn Fn(TaskEvent) + Sync),
) -> Result<String, String> {
    emit(TaskEvent::Stage {
        text: crate::i18n::tr("正在获取最新发布版本").into(),
        percent: Some(2.0),
    });
    let rel = crate::updates::fetch_latest_release(settings, upd)?;
    let asset_url = rel
        .asset_url
        .as_deref()
        .ok_or_else(|| crate::i18n::tr("发布源没有可下载的附件").to_string())?;
    let asset_name = rel
        .asset_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{}.bin", def.id));
    emit(TaskEvent::Log(crate::tf!(
        "发布版本：{}（{}），附件：{}",
        rel.version,
        rel.tag,
        asset_name
    )));
    let tmp_root = apps_root(paths).join(".deploy-tmp").join(format!("{}-{}", def.id, now_ms()));
    fs::create_dir_all(&tmp_root).map_err(|e| crate::tf!("创建下载目录失败：{e}"))?;
    let size_s = rel.asset_size.to_string();
    let cache_key = crate::cache::key(&[
        "service-release",
        asset_url,
        &rel.version,
        &rel.tag,
        &asset_name,
        &size_s,
    ]);
    let http = HttpClient::new(settings);
    let cancel = AtomicBool::new(false);
    emit(TaskEvent::Stage {
        text: crate::tf!("正在下载 {}", asset_name),
        percent: Some(0.0),
    });
    let cache_display = crate::cache::cache_path(paths.exe_dir(), &cache_key, &asset_name);
    let dl = match crate::cache::download_cached_traced(
        &http,
        paths.exe_dir(),
        &cache_key,
        &asset_name,
        asset_url,
        rel.asset_size.max(0) as u64,
        900_000,
        &cancel,
        &|done, total| {
            emit(TaskEvent::Progress { done, total });
        },
        &|cand| {
            emit(TaskEvent::Log(format!(
                "$ GET {} -> {}",
                cand,
                cache_display.display()
            )));
        },
    ) {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp_root);
            return Err(crate::tf!("下载发布包失败：{e}"));
        }
    };
    let asset_path = dl.path;
    if dl.from_cache {
        emit(TaskEvent::Log(crate::tf!(
            "命中下载缓存：{}（{:.2} MB）",
            asset_path.display(),
            dl.size as f64 / 1_048_576.0
        )));
    } else {
        emit(TaskEvent::Log(crate::tf!(
            "已下载 {}（{:.2} MB）",
            asset_name,
            dl.size as f64 / 1_048_576.0
        )));
    }
    emit(TaskEvent::Stage {
        text: crate::i18n::tr("正在解压并安装发布包").into(),
        percent: None,
    });
    let inst_type = upd.install_type.as_deref().unwrap_or("").to_lowercase();
    let dep_exe = def
        .deploy
        .as_ref()
        .and_then(|d| d.exe.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| def.processes.first().map(|p| p.exe.trim().to_string()).filter(|s| !s.is_empty()))
        .ok_or_else(|| crate::i18n::tr("模板缺少 deploy.exe，无法判断部署后的可执行文件").to_string())?;

    let apply_res: Result<PathBuf, String> = (|| match inst_type.as_str() {
        "file" => {
            let rel_exe = safe_rel_path(&dep_exe, false)
                .ok_or_else(|| crate::i18n::tr("模板 deploy.exe 路径不合法").to_string())?;
            let dest = dir.join(&rel_exe);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| crate::tf!("创建安装目录失败：{e}"))?;
            }
            fs::copy(&asset_path, &dest).map_err(|e| crate::tf!("写入程序文件失败：{e}"))?;
            Ok(dest)
        }
        "zip" => {
            fs::create_dir_all(dir).map_err(|e| crate::tf!("创建安装目录失败：{e}"))?;
            if upd.zip_strip_root {
                let stage = tmp_root.join("unzipped");
                fs::create_dir_all(&stage).ok();
                crate::updates::extract_archive(&asset_path, &stage, false)?;
                let entries: Vec<_> = fs::read_dir(&stage)
                    .map(|rd| rd.filter_map(|e| e.ok()).collect())
                    .unwrap_or_default();
                let src_root = if entries.len() == 1 && entries[0].path().is_dir() {
                    entries[0].path()
                } else {
                    stage.clone()
                };
                copy_dir_contents(&src_root, dir)?;
            } else {
                crate::updates::extract_archive(&asset_path, dir, false)?;
            }
            let rel_exe = safe_rel_path(&dep_exe, false)
                .ok_or_else(|| crate::i18n::tr("模板 deploy.exe 路径不合法").to_string())?;
            Ok(find_release_exe(dir, &rel_exe))
        }
        "targz" => {
            fs::create_dir_all(dir).map_err(|e| crate::tf!("创建安装目录失败：{e}"))?;
            crate::updates::extract_archive(&asset_path, dir, true)?;
            let rel_exe = safe_rel_path(&dep_exe, false)
                .ok_or_else(|| crate::i18n::tr("模板 deploy.exe 路径不合法").to_string())?;
            Ok(find_release_exe(dir, &rel_exe))
        }
        "command" => {
            fs::create_dir_all(dir).map_err(|e| crate::tf!("创建安装目录失败：{e}"))?;
            let dir_s = dir.to_string_lossy().to_string();
            let asset_s = asset_path.to_string_lossy().to_string();
            let tmp_s = tmp_root.to_string_lossy().to_string();
            let repl = |s: &str| {
                s.replace("{asset}", &asset_s)
                    .replace("{DIR}", &dir_s)
                    .replace("{version}", &rel.version)
                    .replace("{tag}", &rel.tag)
                    .replace("{tmp}", &tmp_s)
            };
            let raw_exe = repl(upd.command_exe.as_deref().unwrap_or(""));
            let exe = crate::updates::resolve_command_path(&raw_exe);
            if exe.trim().is_empty() {
                return Err(crate::i18n::tr("未配置 install.commandExe").to_string());
            }
            let args: Vec<String> = upd
                .command_args
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|a| repl(&a))
                .collect();
            let display = display_cmd(&exe, &args);
            emit(TaskEvent::Log(format!("$ {display}")));
            let mut cmd = std::process::Command::new(&exe);
            cmd.args(&args);
            hide_console(&mut cmd);
            let (code, out, err) = stream_command(cmd, Some(dir), &display, emit)
                .map_err(|e| crate::tf!("执行安装命令失败：{e}"))?;
            if code != 0 {
                let detail: String = format!("{err}\n{out}")
                    .trim()
                    .chars()
                    .rev()
                    .take(500)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                return Err(crate::tf!("安装命令失败（退出码 {code}）：{}", detail.trim()));
            }
            let rel_exe = safe_rel_path(&dep_exe, false)
                .ok_or_else(|| crate::i18n::tr("模板 deploy.exe 路径不合法").to_string())?;
            Ok(find_release_exe(dir, &rel_exe))
        }
        other => Err(crate::tf!("不支持的发布包安装方式：{other}")),
    })();
    let _ = fs::remove_dir_all(&tmp_root);
    let exe_path = match apply_res {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_file(dir.join(".ail-deployed"));
            return Err(e);
        }
    };
    emit(TaskEvent::Log(crate::tf!(
        "已安装文件到 {}：{}",
        dir.display(),
        exe_path.display()
    )));
    // LibreTV 等依赖裸命令的模板：部署后补齐 start.js 并解析 Node 绝对路径。
    let is_libretv = def.id.eq_ignore_ascii_case("libretv")
        || def.schema.as_deref().map(|s| s.eq_ignore_ascii_case("libretv")).unwrap_or(false);
    let mut main_exe = exe_path.to_string_lossy().to_string();
    if is_libretv {
        let start_js = dir.join("start.js");
        if !start_js.is_file() {
            fs::write(
                &start_js,
                "process.env.HOSTNAME = process.env.HOSTNAME || '0.0.0.0';\r\n\
process.env.PORT = process.env.PORT || '8081';\r\n\
require('./server.js');\r\n",
            )
            .map_err(|e| crate::tf!("写入 start.js 失败：{e}"))?;
        }
        if let Some(node) = find_program(&dep_exe).or_else(|| find_program("node.exe")) {
            main_exe = node.to_string_lossy().to_string();
        } else {
            let _ = fs::remove_file(dir.join(".ail-deployed"));
            return Err(crate::i18n::tr("未找到 Node.js，请先安装 Node.js 后重新部署 LibreTV").to_string());
        }
    }
    // Basalt 发布包不自带 .venv：部署时用 uv sync 安装 Python 依赖，否则首次启动会缺 jinja2 等模块。
    let is_basalt = def.id.eq_ignore_ascii_case("basalt")
        || def.schema.as_deref().map(|s| s.eq_ignore_ascii_case("basalt")).unwrap_or(false);
    if is_basalt && !dir.join(".venv").join("Scripts").join("python.exe").is_file() {
        emit(TaskEvent::Stage {
            text: crate::i18n::tr("正在初始化 Basalt Python 环境").into(),
            percent: None,
        });
        let uv = ensure_uv(paths, settings, emit)?;
        let args = vec![
            "sync".to_string(),
            "--project".to_string(),
            dir.to_string_lossy().to_string(),
        ];
        let mut cmd = std::process::Command::new(&uv);
        cmd.args(&args);
        hide_console(&mut cmd);
        let display = display_cmd(&uv.to_string_lossy(), &args);
        let (code, out, err) = stream_command(cmd, Some(dir), &display, emit)
            .map_err(|e| crate::tf!("运行 uv sync 失败：{e}"))?;
        if code != 0 || !dir.join(".venv").join("Scripts").join("python.exe").is_file() {
            let tail: String = format!("{err}\n{out}")
                .trim()
                .chars()
                .rev()
                .take(400)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            return Err(crate::tf!("Basalt Python 环境初始化失败：{}", tail.trim()));
        }
        log_lines.push("已创建 Basalt Python 环境 (.venv)".into());
        emit(TaskEvent::Log("已创建 Basalt Python 环境 (.venv)".into()));
    }
    if !Path::new(&main_exe).is_file() {
        let _ = fs::remove_file(dir.join(".ail-deployed"));
        return Err(crate::tf!(
            "发布包已下载，但没有找到可执行文件 {}（目录 {}）",
            main_exe,
            dir.display()
        ));
    }
    let cwd = safe_join(dir, def.deploy.as_ref().and_then(|d| d.cwd.as_deref()).unwrap_or("."))
        .ok_or_else(|| crate::i18n::tr("模板 deploy.cwd 路径不合法").to_string())?;
    let cwd = cwd.canonicalize().map(strip_verbatim_prefix).unwrap_or(cwd);
    let dir_s = dir.to_string_lossy().to_string();
    let (to_path, to_dir) = if inst_type == "file" {
        (Some(main_exe.clone()), None)
    } else {
        (None, Some(dir_s.clone()))
    };
    let version_path = if is_libretv && dir.join("package.json").is_file() {
        Some("package.json".to_string())
    } else {
        def.deploy.as_ref().and_then(|d| d.version_path.clone())
    };
    let writer = InstanceWriter { def, paths };
    writer.write(
        dir,
        &cwd,
        Some(&main_exe),
        &[],
        version_path.as_deref(),
        to_path.as_deref(),
        to_dir.as_deref(),
    )?;
    let marker = dir.join(".ail-deployed");
    fs::write(
        &marker,
        format!(
            "{{\"version\":\"{}\",\"asset\":\"{}\",\"installType\":\"{}\",\"installedAt\":{}}}",
            rel.version.replace('"', ""),
            asset_name.replace('"', ""),
            inst_type,
            now_ms()
        ),
    )
    .map_err(|e| crate::tf!("写入部署标记失败：{e}"))?;
    log_lines.push(crate::tf!("已安装发布包 {}", rel.version));
    crate::cache::remove_cached(&asset_path);
    emit(TaskEvent::Log(crate::tf!(
        "已删除下载缓存：{}",
        asset_path.display()
    )));
    Ok(crate::tf!("已安装 {} 到 {}", rel.version, dir.display()))
}

/// 发布包解压后的可执行文件定位：优先 deploy.exe 指定路径，其次同名文件在包内浅层目录里查找。
fn find_release_exe(dir: &Path, rel_exe: &str) -> PathBuf {
    let direct = dir.join(rel_exe);
    if direct.is_file() {
        return direct;
    }
    let name = Path::new(rel_exe)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| rel_exe.to_string());
    fn walk(dir: &Path, name: &str, depth: u8) -> Option<PathBuf> {
        if depth > 3 {
            return None;
        }
        let mut dirs = Vec::new();
        for e in fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p
                .file_name()
                .map(|s| s.to_string_lossy().eq_ignore_ascii_case(name))
                .unwrap_or(false)
            {
                return Some(p);
            }
        }
        for d in dirs {
            if let Some(p) = walk(&d, name, depth + 1) {
                return Some(p);
            }
        }
        None
    }
    walk(dir, &name, 0).unwrap_or(direct)
}

/// 执行一键部署并直接写回实例与用户字段。返回给用户看的结果摘要。
pub fn deploy_service(def: &ServiceDef, paths: &AppPaths, settings: &AppSettings) -> Result<String, String> {
    deploy_service_with_events(def, paths, settings, &|_| {})
}

/// 带实时进度与命令详情回调的一键部署；所有下载、git clone、构建命令都会通过 `emit` 上报。
pub fn deploy_service_with_events(
    def: &ServiceDef,
    paths: &AppPaths,
    settings: &AppSettings,
    emit: &(dyn Fn(TaskEvent) + Sync),
) -> Result<String, String> {
    let dir = target_dir(def, paths);
    fs::create_dir_all(apps_root(paths)).map_err(|e| crate::tf!("无法创建程序安装目录：{e}"))?;
    let mut log_lines: Vec<String> = Vec::new();
    let label = if def.name.trim().is_empty() { def.id.as_str() } else { def.name.as_str() };
    emit(TaskEvent::Stage {
        text: crate::tf!("准备部署 {}", label),
        percent: Some(0.0),
    });
    emit(TaskEvent::Log(crate::tf!("目标目录：{}", dir.display())));

    // 发布包型模板：直接下载并安装到 data/apps/<dir>，不需要 git 克隆源码。
    if let Some(upd) = release_update_spec(def) {
        if dir.join(".git").is_dir() {
            return Err(crate::tf!(
                "目标目录已存在旧的源码克隆，无法覆盖安装：{}",
                dir.display()
            ));
        }
        if dir.is_dir() && !dir.join(".ail-deployed").is_file() {
            emit(TaskEvent::Log(crate::i18n::tr("检测到上次部署遗留的目录（缺少部署标记），本次将直接覆盖重装").into()));
        }
        let fresh_dir = !dir.is_dir();
        match deploy_release(def, paths, settings, &dir, upd, &mut log_lines, emit) {
            Ok(msg) => {
                emit(TaskEvent::Stage {
                    text: crate::i18n::tr("部署完成").into(),
                    percent: Some(100.0),
                });
                emit(TaskEvent::Log(msg.clone()));
                return Ok(msg);
            }
            Err(e) => {
                // 首次部署失败时清掉半成品目录，保留下载缓存，方便直接重试。
                if fresh_dir {
                    let _ = fs::remove_dir_all(&dir);
                    emit(TaskEvent::Log(crate::tf!(
                        "部署失败，已清理半成品目录：{}",
                        dir.display()
                    )));
                }
                return Err(e);
            }
        }
    }

    let repo = repo_of(def).ok_or_else(|| crate::i18n::tr("模板没有配置 Git 仓库地址，无法克隆部署").to_string())?;
    let already_cloned = dir.join(".git").is_dir();
    if !already_cloned {
        if dir.is_dir() {
            let non_empty = fs::read_dir(&dir).map(|mut it| it.next().is_some()).unwrap_or(false);
            if non_empty {
                return Err(crate::tf!("目标目录已存在且非空：{}", dir.display()));
            }
        }
        emit(TaskEvent::Stage {
            text: crate::i18n::tr("正在克隆代码仓库").into(),
            percent: None,
        });
        let clone_candidates = crate::mirror::candidates(
            settings.github_mirror_enabled,
            &settings.github_mirrors,
            &repo,
        );
        let total_candidates = clone_candidates.len();
        let mut last_fail = String::new();
        let mut cloned_ok = false;
        for (ci, candidate) in clone_candidates.iter().enumerate() {
            if ci > 0 {
                emit(TaskEvent::Log(crate::tf!("克隆失败，回退尝试：{}", candidate)));
            } else if candidate != &repo {
                emit(TaskEvent::Log(crate::tf!("启用 GitHub 镜像站，克隆地址：{}", candidate)));
            }
            let mut args: Vec<String> = vec!["clone".into(), "--depth".into(), "1".into()];
            if let Some(br) = def.deploy.as_ref().and_then(|d| d.branch.as_deref()).map(str::trim).filter(|s| !s.is_empty()) {
                args.push("--branch".into());
                args.push(br.to_string());
            }
            args.push(candidate.clone());
            args.push(dir.to_string_lossy().to_string());
            let mut c = Command::new("git");
            c.args(&args);
            c.env("GIT_TERMINAL_PROMPT", "0");
            hide_console(&mut c);
            let display = display_cmd("git", &args);
            let (code, _out, err_out) = stream_command(c, None, &display, emit)
                .map_err(|e| crate::tf!("无法执行 git（请确认已安装 Git）：{e}"))?;
            if code == 0 {
                cloned_ok = true;
                break;
            }
            let err = err_out.trim().to_string();
            let _ = fs::remove_dir_all(&dir);
            last_fail = crate::tf!(
                "退出码 {code}：{}",
                err.chars().take(500).collect::<String>()
            );
            if ci + 1 >= total_candidates {
                break;
            }
            emit(TaskEvent::Log(crate::tf!("git clone 失败（{last_fail}），准备尝试下一个地址")));
        }
        if !cloned_ok {
            return Err(crate::tf!("git clone 失败（{last_fail}）"));
        }        emit(TaskEvent::Log(crate::i18n::tr("代码仓库克隆完成").into()));
    } else {
        emit(TaskEvent::Log(crate::i18n::tr("检测到已有仓库克隆，跳过 git clone").into()));
    }

    emit(TaskEvent::Stage {
        text: crate::i18n::tr("正在释放内置资源").into(),
        percent: None,
    });
    let bundled = extract_bundled(def, &dir)?;
    if !bundled.is_empty() {
        let line = crate::tf!("已释放 {} 个内置文件", bundled.len());
        log_lines.push(line.clone());
        emit(TaskEvent::Log(line));
    }
    let steps = def.deploy.as_ref().map(|d| d.steps.clone()).unwrap_or_default();
    for (idx, st) in steps.iter().enumerate() {
        emit(TaskEvent::Stage {
            text: crate::tf!("正在执行准备命令（{}/{}）", idx + 1, steps.len()),
            percent: None,
        });
        let line = run_step_step(st, &dir, emit)?;
        if !line.is_empty() {
            log_lines.push(line.lines().last().unwrap_or("").to_string());
        }
    }

    emit(TaskEvent::Stage {
        text: crate::i18n::tr("正在写入服务配置").into(),
        percent: None,
    });

    let (rel_exe, rel_cwd, rel_secondaries, version_path) = match def.deploy.as_ref() {
        Some(dep) => (
            dep.exe.clone(),
            dep.cwd.clone(),
            dep.secondary_exes.clone(),
            dep.version_path.clone(),
        ),
        None => (None, None, Vec::new(), None),
    };
    let cwd = safe_join(&dir, rel_cwd.as_deref().unwrap_or("."))
        .ok_or_else(|| crate::i18n::tr("模板 deploy.cwd 路径不合法").to_string())?;
    let cwd = cwd.canonicalize().map(strip_verbatim_prefix).unwrap_or(cwd);
    let exe_path = match rel_exe.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => Some(safe_join(&dir, p).ok_or_else(|| crate::i18n::tr("模板 deploy.exe 路径不合法").to_string())?),
        None => None,
    };
    let exe_abs = exe_path.map(|p| p.to_string_lossy().to_string());
    if let Some(exe) = exe_abs.as_deref() {
        if !Path::new(exe).is_file() {
            return Err(crate::tf!("部署步骤已执行，但没有生成可执行文件：{exe}"));
        }
    }
    let mut secondary_abs: Vec<String> = Vec::new();
    for p in &rel_secondaries {
        if p.trim().is_empty() {
            continue;
        }
        let sp = safe_join(&dir, p).ok_or_else(|| crate::i18n::tr("模板 deploy.secondaryExes 路径不合法").to_string())?;
        secondary_abs.push(sp.to_string_lossy().to_string());
    }

    let writer = InstanceWriter { def, paths };
    writer.write(&dir, &cwd, exe_abs.as_deref(), &secondary_abs, version_path.as_deref(), None, None)?;
    fs::write(dir.join(".ail-deployed"), format!("{{\"installedAt\":{}}}", now_ms())).ok();

    let mut summary = crate::tf!("已克隆到 {}", dir.display());
    if let Some(exe) = exe_abs {
        summary.push_str(&crate::tf!("，可执行文件 {}", exe));
    }
    if !log_lines.is_empty() {
        summary.push_str(&format!("（{}）", log_lines.join(" · ")));
    }
    emit(TaskEvent::Stage {
        text: crate::i18n::tr("部署完成").into(),
        percent: Some(100.0),
    });
    emit(TaskEvent::Log(summary.clone()));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DeploySpec;

    #[test]
    fn target_dir_stays_under_apps_root() {
        let paths = AppPaths::with_dir(std::env::temp_dir().join("ail-deploy-test"));
        let mut def = ServiceDef { id: "pansou".into(), ..Default::default() };
        assert_eq!(target_dir(&def, &paths).file_name().unwrap(), "pansou");
        def.deploy = Some(DeploySpec { dir: Some("../evil".into()), ..Default::default() });
        assert!(target_dir(&def, &paths).starts_with(apps_root(&paths)));
    }

    #[test]
    fn command_only_template_uses_repo_for_update_check_but_not_git_deploy() {
        let paths = AppPaths::with_dir(std::env::temp_dir().join("ail-deploy-command-only"));
        let schema = ServiceDef {
            id: "webui".into(),
            update: Some(crate::models::UpdateSpec {
                kind: "github-release".into(),
                repo: Some("open-webui/open-webui".into()),
                install_type: Some("command".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(repo_of(&schema).is_none(), "没有 deploy 配方的 command 模板不能走 git clone");
        assert!(!needs_deploy(&schema, &paths));
        let cloned = ServiceDef {
            id: "pansou".into(),
            update: schema.update.clone(),
            deploy: Some(DeploySpec { repo: Some("fish2018/pansou".into()), ..Default::default() }),
            ..Default::default()
        };
        assert!(repo_of(&cloned).is_some());
        assert!(needs_deploy(&cloned, &paths));
    }
    #[test]
    fn deploy_emits_live_stage_command_and_output_events() {
        let base = std::env::temp_dir().join(format!("ail-deploy-events-{}", now_ms()));
        let repo = base.join("repo.git");
        fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let mut c = Command::new("git");
            c.args(args).current_dir(&repo);
            hide_console(&mut c);
            let out = c.output().unwrap();
            assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        fs::write(repo.join("hello.txt"), "hello").unwrap();
        run(&["add", "hello.txt"]);
        run(&["commit", "-q", "-m", "init"]);

        let paths = AppPaths::with_dir(base.join("appdata"));
        let def = ServiceDef {
            id: "eventtest".into(),
            name: "Event Test".into(),
            deploy: Some(DeploySpec {
                repo: Some(repo.to_string_lossy().to_string()),
                steps: vec!["echo HELLO_FROM_DEPLOY".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let events: Mutex<Vec<TaskEvent>> = Mutex::new(Vec::new());
        let emit = |ev: TaskEvent| events.lock().unwrap().push(ev);
        let res = deploy_service_with_events(&def, &paths, &AppSettings::default(), &emit);
        assert!(res.is_ok(), "deploy failed: {:?}", res.err());
        assert!(apps_root(&paths).join("eventtest").join("hello.txt").is_file());
        let got = events.lock().unwrap().clone();
        assert!(got.iter().any(|e| matches!(e, TaskEvent::Log(l) if l.contains("git clone") || l.contains("git"))));
        assert!(got.iter().any(|e| matches!(e, TaskEvent::Log(l) if l.starts_with("$ cmd.exe"))));
        assert!(got.iter().any(|e| matches!(e, TaskEvent::Log(l) if l.contains("HELLO_FROM_DEPLOY"))));
        assert!(got.iter().any(|e| matches!(e, TaskEvent::Stage { percent: Some(p), .. } if *p >= 100.0)));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn deploy_release_feed_emits_download_progress_and_logs() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let base = std::env::temp_dir().join(format!("ail-deploy-feed-{}", now_ms()));
        let stage = base.join("stage");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("dummy.exe"), b"MZ dummy").unwrap();
        fs::write(stage.join("index.html"), b"<h1>ok</h1>").unwrap();
        let zip_path = base.join("asset.zip");
        let mut arc = Command::new("tar");
        arc.args(["-a", "-cf"]).arg(&zip_path).arg("-C").arg(&stage).args(["dummy.exe", "index.html"]);
        let out = arc.output().expect("run tar");
        assert!(out.status.success(), "create zip failed: {}", String::from_utf8_lossy(&out.stderr));
        let zip_bytes = fs::read(&zip_path).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let zip_clone = zip_bytes.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while std::time::Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        continue;
                    }
                    Err(_) => break,
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (ctype, body) = if path.starts_with("/latest.yml") {
                    let yml = format!(
                        "version: 1.2.3\nfiles:\n  - url: asset.zip\n    size: {}\nreleaseNotes: test release\n",
                        zip_clone.len()
                    );
                    ("application/yaml", yml.into_bytes())
                } else {
                    ("application/zip", zip_clone.clone())
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    ctype,
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
                if path.starts_with("/asset.zip") {
                    break;
                }
            }
        });
        let paths = AppPaths::with_dir(base.join("appdata"));
        let def = ServiceDef {
            id: "feedtest".into(),
            name: "Feed Test".into(),
            deploy: Some(DeploySpec {
                exe: Some("dummy.exe".into()),
                ..Default::default()
            }),
            update: Some(crate::models::UpdateSpec {
                kind: "feed".into(),
                feed_url: Some(format!("http://127.0.0.1:{port}/latest.yml")),
                install_type: Some("zip".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut settings = AppSettings::default();
        settings.proxy_mode = "direct".into();
        let events: Mutex<Vec<TaskEvent>> = Mutex::new(Vec::new());
        let emit = |ev: TaskEvent| events.lock().unwrap().push(ev);
        let res = deploy_service_with_events(&def, &paths, &settings, &emit);
        let _ = server.join();
        assert!(res.is_ok(), "release deploy failed: {:?}", res.err());
        assert!(apps_root(&paths).join("feedtest").join("dummy.exe").is_file());
        let got = events.lock().unwrap().clone();
        assert!(got.iter().any(|e| matches!(e, TaskEvent::Progress { done, total } if *done > 0 && total.unwrap_or(0) > 0)));
        assert!(got.iter().any(|e| matches!(e, TaskEvent::Log(l) if l.contains("$ GET http://127.0.0.1"))));
        assert!(got.iter().any(|e| matches!(e, TaskEvent::Stage { percent: Some(p), .. } if *p >= 100.0)));
        let cached: Vec<PathBuf> = fs::read_dir(crate::cache::downloads_dir(paths.exe_dir()))
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect())
            .unwrap_or_default();
        assert!(cached.is_empty(), "successful install must remove cached asset: {cached:?}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn deploy_release_reuses_cached_asset_after_failure_and_deletes_after_success() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let base = std::env::temp_dir().join(format!("ail-deploy-cache-{}", now_ms()));
        let make_zip = |name: &str, with_exe: bool| -> Vec<u8> {
            let stage = base.join(format!("stage-{name}"));
            let _ = fs::remove_dir_all(&stage);
            fs::create_dir_all(&stage).unwrap();
            fs::write(stage.join("index.html"), b"<h1>ok</h1>").unwrap();
            if with_exe {
                fs::write(stage.join("dummy.exe"), b"MZ dummy").unwrap();
            }
            let zip = base.join(format!("{name}.zip"));
            let mut cmd = Command::new("tar");
            cmd.args(["-a", "-cf"]).arg(&zip).arg("-C").arg(&stage).arg("index.html");
            if with_exe {
                cmd.arg("dummy.exe");
            }
            let out = cmd.output().expect("run tar");
            assert!(out.status.success(), "create zip failed: {}", String::from_utf8_lossy(&out.stderr));
            fs::read(&zip).unwrap()
        };
        let bad_zip = make_zip("bad", false);
        let good_zip = make_zip("good", true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asset_hits = std::sync::Arc::new(AtomicUsize::new(0));
        let hits_c = std::sync::Arc::clone(&asset_hits);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_c = std::sync::Arc::clone(&stop);
        let bad_c = bad_zip.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while !stop_c.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        continue;
                    }
                    Err(_) => break,
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (ctype, body) = if path.starts_with("/latest.yml") {
                    // 不写 size：允许测试在失败后替换为同键的有效 zip，验证命中缓存。
                    ("application/yaml", b"version: 1.2.3\nfiles:\n  - url: asset.zip\n".to_vec())
                } else {
                    hits_c.fetch_add(1, Ordering::Relaxed);
                    ("application/zip", bad_c.clone())
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    ctype,
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        let paths = AppPaths::with_dir(base.join("appdata"));
        let def = ServiceDef {
            id: "feedcache".into(),
            name: "Feed Cache".into(),
            deploy: Some(DeploySpec {
                exe: Some("dummy.exe".into()),
                ..Default::default()
            }),
            update: Some(crate::models::UpdateSpec {
                kind: "feed".into(),
                feed_url: Some(format!("http://127.0.0.1:{port}/latest.yml")),
                install_type: Some("zip".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut settings = AppSettings::default();
        settings.proxy_mode = "direct".into();
        let noop = |_ev: TaskEvent| {};

        // 第一次下载后安装失败：缓存保留。
        let r1 = deploy_service_with_events(&def, &paths, &settings, &noop);
        assert!(r1.is_err(), "bad zip without exe should fail");
        assert_eq!(asset_hits.load(Ordering::Relaxed), 1);
        let cache_files: Vec<PathBuf> = fs::read_dir(crate::cache::downloads_dir(paths.exe_dir()))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        assert_eq!(cache_files.len(), 1, "failed install keeps cached download: {cache_files:?}");
        assert_eq!(fs::read(&cache_files[0]).unwrap(), bad_zip);

        // 第二次同样失败：直接复用缓存，不再请求 asset。
        let r2 = deploy_service_with_events(&def, &paths, &settings, &noop);
        assert!(r2.is_err());
        assert_eq!(asset_hits.load(Ordering::Relaxed), 1, "second deploy must hit cache");

        // 替换缓存为有效包后再部署：继续命中缓存并安装成功，成功后删除缓存。
        fs::write(&cache_files[0], &good_zip).unwrap();
        let r3 = deploy_service_with_events(&def, &paths, &settings, &noop);
        assert!(r3.is_ok(), "valid cached zip should deploy: {:?}", r3.err());
        assert_eq!(asset_hits.load(Ordering::Relaxed), 1, "valid deploy must reuse cache");
        assert!(apps_root(&paths).join("feedcache").join("dummy.exe").is_file());
        assert!(!cache_files[0].exists(), "successful install must delete cache");
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();
        let _ = fs::remove_dir_all(&base);
    }
}



