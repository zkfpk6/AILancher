//! 模板的一键部署：Git 克隆 / 发布包安装到程序数据目录 → 释放模板自带资源 → 执行准备命令 → 自动回填实例路径与字段。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use crate::http::HttpClient;
use crate::models::{AppSettings, ServiceDef, UpdateSpec};
use crate::paths::AppPaths;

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
    if !matches!(it.as_str(), "file" | "zip" | "targz") {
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

fn run_step_step(cmd: &str, cwd: &Path) -> Result<String, String> {
    let mut c = if let Some(ps) = cmd.strip_prefix("ps:") {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps]);
        c
    } else {
        let mut c = Command::new("cmd.exe");
        c.args(["/D", "/C", cmd]);
        c
    };
    hide_console(&mut c);
    let out = c
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| crate::tf!("执行失败：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let detail = match (stderr.is_empty(), stdout.is_empty()) { (false, false) => format!("{stderr}\n{stdout}"), (false, true) => stderr, (true, false) => stdout, (true, true) => String::new() };
        Err(crate::tf!(
            "准备命令失败（{}）：{}",
            out.status.code().unwrap_or(-1),
            detail.chars().rev().take(1200).collect::<String>().chars().rev().collect::<String>()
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
        if let Some((inst_path, wrapped)) = crate::svcgen::find_service_file(&self.def.id, self.paths) {
            let text = fs::read_to_string(&inst_path).map_err(|e| e.to_string())?;
            let cleaned = crate::config::sanitize_json(&text);
            let mut inst: ServiceDef = if wrapped {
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
            crate::svcgen::save_service_definition(&self.def.id, &inst, self.paths)?;
        }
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
fn ensure_uv(paths: &AppPaths, settings: &AppSettings) -> Result<PathBuf, String> {
    if let Some(p) = find_program("uv.exe") {
        return Ok(p);
    }
    let root = apps_root(paths).join(".tools").join("uv");
    let exe = root.join("uv.exe");
    if exe.is_file() {
        return Ok(exe);
    }
    let tmp = apps_root(paths).join(".deploy-tmp").join(format!("uv-{}", now_ms()));
    let _ = fs::create_dir_all(&tmp);
    let zip = tmp.join("uv.zip");
    let url = "https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-pc-windows-msvc.zip";
    let http = HttpClient::new(settings);
    let cancel = AtomicBool::new(false);
    http.download(url, &zip, 300_000, &cancel, &|_, _| {})
        .map_err(|e| crate::tf!("下载 uv 失败：{e}"))?;
    fs::create_dir_all(&root).map_err(|e| crate::tf!("创建 uv 目录失败：{e}"))?;
    let r = crate::updates::extract_archive(&zip, &root, false);
    let _ = fs::remove_dir_all(&tmp);
    r?;
    find_named_file_simple(&root, "uv.exe").ok_or_else(|| crate::i18n::tr("uv 压缩包中找不到 uv.exe").to_string())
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
) -> Result<String, String> {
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
    let tmp_root = apps_root(paths).join(".deploy-tmp").join(format!("{}-{}", def.id, now_ms()));
    fs::create_dir_all(&tmp_root).map_err(|e| crate::tf!("创建下载目录失败：{e}"))?;
    let safe_asset = safe_rel_path(&asset_name, false).unwrap_or_else(|| format!("{}.bin", def.id));
    let asset_path = tmp_root.join(safe_asset);
    let http = HttpClient::new(settings);
    let cancel = AtomicBool::new(false);
    if let Err(e) = http.download(asset_url, &asset_path, 900_000, &cancel, &|_, _| {}) {
        let _ = fs::remove_dir_all(&tmp_root);
        return Err(crate::tf!("下载发布包失败：{e}"));
    }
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
        let uv = ensure_uv(paths, settings)?;
        let mut cmd = std::process::Command::new(&uv);
        cmd.arg("sync").arg("--project").arg(dir).current_dir(dir);
        hide_console(&mut cmd);
        cmd.stdin(std::process::Stdio::null());
        let out = cmd.output().map_err(|e| crate::tf!("运行 uv sync 失败：{e}"))?;
        if !out.status.success() || !dir.join(".venv").join("Scripts").join("python.exe").is_file() {
            let tail: String = String::from_utf8_lossy(&out.stderr).chars().rev().take(400).collect::<String>().chars().rev().collect();
            return Err(crate::tf!("Basalt Python 环境初始化失败：{}", tail.trim()));
        }
        log_lines.push("已创建 Basalt Python 环境 (.venv)".into());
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
    let dir = target_dir(def, paths);
    fs::create_dir_all(apps_root(paths)).map_err(|e| crate::tf!("无法创建程序安装目录：{e}"))?;
    let mut log_lines: Vec<String> = Vec::new();

    // 发布包型模板：直接下载并安装到 data/apps/<dir>，不需要 git 克隆源码。
    if let Some(upd) = release_update_spec(def) {
        if dir.join(".git").is_dir() {
            return Err(crate::tf!(
                "目标目录已存在旧的源码克隆，无法覆盖安装：{}",
                dir.display()
            ));
        }
        if dir.is_dir() {
            let non_empty = fs::read_dir(&dir).map(|mut it| it.next().is_some()).unwrap_or(false);
            if non_empty && !dir.join(".ail-deployed").is_file() {
                return Err(crate::tf!("目标目录已存在且非空：{}", dir.display()));
            }
        }
        return deploy_release(def, paths, settings, &dir, upd, &mut log_lines);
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
        let mut c = Command::new("git");
        c.arg("clone").arg("--depth").arg("1");
        if let Some(br) = def.deploy.as_ref().and_then(|d| d.branch.as_deref()).map(str::trim).filter(|s| !s.is_empty()) {
            c.arg("--branch").arg(br);
        }
        c.arg(&repo).arg(&dir);
        c.env("GIT_TERMINAL_PROMPT", "0");
        hide_console(&mut c);
        let out = c.output().map_err(|e| crate::tf!("无法执行 git（请确认已安装 Git）：{e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let _ = fs::remove_dir_all(&dir);
            return Err(crate::tf!("git clone 失败：{}", err.chars().take(500).collect::<String>()));
        }
    }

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
}



