//! 本地路径探测、服务定义规范化 / 校验 / 保存 / 删除与配置文件管理（对应现役 `ServiceCreator.cs`）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::ConfigStore;
use crate::models::{
    ConfigFileSpec, FieldSpec, OptionSpec, OverridesFile, ProcSpec, ServiceDef, ServiceOverride,
    StatusSpec, UpdateSpec,
};
use crate::paths::AppPaths;
use crate::winutil;

pub const ALLOWED_ICONS: &[&str] = &[
    "cube", "chat", "key", "cloud", "search", "play", "network", "bolt", "stop", "power", "restart", "refresh",
    "external", "tune", "copy", "folder", "terminal", "doc", "grid", "palette", "shield", "history", "save", "exit",
    "gauge", "download", "plus", "trash", "arrowup", "arrowdown", "chip", "gpu", "board", "memory", "monitor",
    "disk", "windows", "code", "info", "warn", "check", "chevron",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceCandidate {
    pub path: String,
    pub label: String,
    pub kind: String,
    pub exe: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceProbeResult {
    pub path: String,
    pub kind: String,
    pub name: String,
    pub id: String,
    pub icon: String,
    pub cwd: String,
    pub exe: String,
    pub args: Vec<String>,
    pub subtitle: Option<String>,
    pub version: Option<String>,
    pub product: Option<String>,
    pub repo_url: Option<String>,
    pub homepage: Option<String>,
    pub hint: Option<String>,
    pub candidates: Vec<ServiceCandidate>,
    pub files: Vec<String>,
    pub doc_excerpts: BTreeMap<String, String>,
}

pub fn slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for c in raw.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let mut s = out.trim_matches('-').to_string();
    if s.is_empty() {
        s = "service".into();
    }
    if s.len() > 40 {
        s = s[..40].trim_matches('-').to_string();
    }
    if !s.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false) {
        s = format!("s-{s}");
    }
    s
}

pub fn readable_name(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return crate::i18n::tr("新服务").into();
    }
    let parts: Vec<String> = s
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|x| !x.is_empty())
        .map(|p| {
            let mut ch = p.chars();
            let first = ch.next().unwrap();
            if first.is_ascii_lowercase() {
                format!("{}{}", first.to_ascii_uppercase(), ch.as_str())
            } else {
                p.to_string()
            }
        })
        .collect();
    if parts.is_empty() { s.to_string() } else { parts.join(" ") }
}

pub fn suggest_unique_id(raw: &str, existing: &[ServiceDef], paths: &AppPaths) -> String {
    let base = slug(raw);
    let mut used: HashSet<String> = existing.iter().map(|d| d.id.to_lowercase()).collect();
    if let Ok(rd) = fs::read_dir(paths.services_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("json") {
                if let Some(stem) = p.file_stem().and_then(|x| x.to_str()) {
                    used.insert(stem.to_lowercase());
                }
            }
        }
    }
    if !used.contains(&base) {
        return base;
    }
    for i in 2..1000 {
        let cand = format!("{base}-{i}");
        if !used.contains(&cand) {
            return cand;
        }
    }
    format!("{base}-{}", std::process::id())
}

fn resolve_from_path(exe_name: &str) -> String {
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(';').map(str::trim).filter(|d| !d.is_empty()) {
            let p = Path::new(dir).join(exe_name);
            if p.is_file() {
                return p.to_string_lossy().into_owned();
            }
        }
    }
    exe_name.to_string()
}

fn com_spec() -> String {
    std::env::var("ComSpec")
        .ok()
        .filter(|c| Path::new(c).exists())
        .unwrap_or_else(|| {
            let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            format!(r"{sys}\System32\cmd.exe")
        })
}

fn powershell_exe() -> String {
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let p = format!(r"{sys}\System32\WindowsPowerShell\v1.0\powershell.exe");
    if Path::new(&p).is_file() { p } else { resolve_from_path("powershell.exe") }
}

fn find_venv_python(dir: &str) -> String {
    for rel in [r".venv\Scripts\python.exe", r"venv\Scripts\python.exe", r"env\Scripts\python.exe"] {
        let p = Path::new(dir).join(rel);
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }
    String::new()
}

fn launch_for_file(full: &str, dir: &str) -> (String, Vec<String>, Option<String>) {
    let ext = Path::new(full).extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
    match ext.as_str() {
        "exe" => (full.to_string(), vec![], None),
        "bat" | "cmd" => (com_spec(), vec!["/c".into(), full.to_string()], None),
        "ps1" => (
            powershell_exe(),
            vec!["-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), full.to_string()],
            None,
        ),
        "py" | "pyw" => {
            let mut py = find_venv_python(dir);
            if py.is_empty() {
                py = resolve_from_path("python.exe");
            }
            let note = if py == "python.exe" {
                Some(crate::i18n::tr("未在 PATH 中找到 python.exe，可改成完整路径或虚拟环境解释器").into())
            } else {
                None
            };
            (py, vec![full.to_string()], note)
        }
        "js" | "mjs" | "cjs" => {
            let node = resolve_from_path("node.exe");
            let note = if node == "node.exe" { Some(crate::i18n::tr("未在 PATH 中找到 node.exe，可改成完整路径").into()) } else { None };
            (node, vec![full.to_string()], note)
        }
        "jar" => {
            let java = resolve_from_path("java.exe");
            let note = if java == "java.exe" { Some(crate::i18n::tr("未在 PATH 中找到 java.exe，可改成完整路径").into()) } else { None };
            (java, vec!["-jar".into(), full.to_string()], note)
        }
        _ => (full.to_string(), vec![], None),
    }
}

fn exe_version(path: &str) -> Option<String> {
    winutil::file_version_info(path).and_then(|v| {
        let s = v.product_version.filter(|s| !s.trim().is_empty()).or(v.version)?;
        let t = s.trim();
        if t.is_empty() { None } else { Some(t.chars().take(40).collect()) }
    })
}

fn exe_product(path: &str) -> Option<String> {
    winutil::file_version_info(path).and_then(|v| {
        let s = v.product_name.filter(|s| !s.trim().is_empty()).or(v.description)?;
        let t = s.trim();
        if t.is_empty() { None } else { Some(t.to_string()) }
    })
}

fn similar(a: &str, b: &str) -> i32 {
    let clean = |s: &str| s.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
    let a = clean(a);
    let b = clean(b);
    if a.is_empty() || b.is_empty() { return 0; }
    if a == b { return 100; }
    if a.starts_with(&b) || b.starts_with(&a) || a.contains(&b) || b.contains(&a) { return 60; }
    b.chars().filter(|c| a.contains(*c)).count() as i32
}

fn read_text_limited(path: &Path, max: usize) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > 4_000_000 { return None; }
    let s = fs::read_to_string(path).ok()?;
    Some(if s.chars().count() > max { s.chars().take(max).collect() } else { s })
}

fn collect_repo_hints(res: &mut ServiceProbeResult, dir: &str) {
    let mut cur = Some(PathBuf::from(dir));
    let url_re = Regex::new(r"(?im)^\s*url\s*=\s*(.+?)\s*$").unwrap();
    for _ in 0..3 {
        let Some(d) = cur.clone() else { break };
        let git_cfg = d.join(".git").join("config");
        if let Some(txt) = read_text_limited(&git_cfg, 20_000) {
            for c in url_re.captures_iter(&txt) {
                if res.repo_url.is_some() { break; }
                if let Some(r) = crate::lookup::normalize_repo(c.get(1).unwrap().as_str()) {
                    res.repo_url = Some(format!("https://github.com/{r}"));
                }
            }
        }
        cur = d.parent().map(|p| p.to_path_buf());
    }
    let set_repo = |res: &mut ServiceProbeResult, raw: &str| {
        if res.repo_url.is_none() {
            if let Some(r) = crate::lookup::normalize_repo(raw) {
                res.repo_url = Some(format!("https://github.com/{r}"));
            }
        }
    };
    if let Some(txt) = read_text_limited(&Path::new(dir).join("package.json"), 120_000) {
        if let Ok(v) = serde_json::from_str::<Value>(&txt) {
            if res.version.as_deref().unwrap_or("").is_empty() {
                if let Some(ver) = v.get("version").and_then(|x| x.as_str()) {
                    res.version = Some(ver.trim().to_string());
                }
            }
            if let Some(repo) = v.get("repository") {
                if let Some(s) = repo.as_str() {
                    set_repo(res, s);
                } else if let Some(s) = repo.get("url").and_then(|x| x.as_str()) {
                    set_repo(res, s);
                }
            }
            if res.homepage.is_none() {
                if let Some(hp) = v.get("homepage").and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty()) {
                    res.homepage = Some(hp.to_string());
                }
            }
        }
    }
    let kv_url_re = Regex::new(r#"(?im)^\s*(?:repository|homepage|url)\s*=\s*"([^"]+)""#).unwrap();
    let ver_re = Regex::new(r#"(?im)^\s*version\s*=\s*"([^"]+)""#).unwrap();
    for fn_name in ["pyproject.toml", "Cargo.toml"] {
        if let Some(txt) = read_text_limited(&Path::new(dir).join(fn_name), 120_000) {
            for c in kv_url_re.captures_iter(&txt) {
                let u = c.get(1).unwrap().as_str();
                set_repo(res, u);
                if res.homepage.is_none() && u.to_lowercase().starts_with("http") {
                    res.homepage = Some(u.to_string());
                }
            }
            if res.version.is_none() {
                if let Some(vm) = ver_re.captures(&txt) {
                    res.version = Some(vm.get(1).unwrap().as_str().trim().to_string());
                }
            }
        }
    }
    if let Some(txt) = read_text_limited(&Path::new(dir).join("go.mod"), 20_000) {
        if let Some(m) = Regex::new(r"(?im)^\s*module\s+(github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)").unwrap().captures(&txt) {
            set_repo(res, &format!("https://{}", m.get(1).unwrap().as_str()));
        }
    }
    if res.repo_url.is_none() {
        if let Ok(rd) = fs::read_dir(dir) {
            let doc_name_re = Regex::new(r"(?i)^(readme|install|deploy|docker-compose|compose)").unwrap();
            let gh_re = Regex::new(r"https?://(?:www\.)?github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+").unwrap();
            let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| {
                p.is_file() && p.file_name().and_then(|n| n.to_str()).map(|n| doc_name_re.is_match(n)).unwrap_or(false)
            }).collect();
            files.sort();
            for f in files.into_iter().take(4) {
                if let Some(txt) = read_text_limited(&f, 40_000) {
                    if let Some(m) = gh_re.find(&txt) {
                        set_repo(res, m.as_str());
                        if res.repo_url.is_some() { break; }
                    }
                }
            }
        }
    }
}

fn collect_docs(res: &mut ServiceProbeResult, dir: &str, selected_file: Option<&str>) {
    collect_repo_hints(res, dir);
    let mut total = 0usize;
    macro_rules! add_doc {
        ($res:expr, $title:expr, $text:expr, $cap:expr) => {{
            if total < 7000 && !$text.trim().is_empty() {
                let remain = ($cap).min(7000 - total);
                let mut body: String = $text.chars().take(remain).collect();
                if $text.chars().count() > remain { body.push_str(crate::i18n::tr("\n…（已截断）")); }
                total += body.chars().count();
                $res.doc_excerpts.insert($title, body);
            }
        }};
    }
    if let Some(sf) = selected_file {
        let ext = Path::new(sf).extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
        if matches!(ext.as_str(), "py" | "pyw" | "js" | "mjs" | "cjs" | "ps1" | "bat" | "cmd" | "sh") {
            if let Ok(text) = fs::read_to_string(sf) {
                let fname = Path::new(sf).file_name().and_then(|n| n.to_str()).unwrap_or("script").to_string();
                add_doc!(res, fname, text, 1600);
            }
        }
    }
    let name_re = Regex::new(r"(?i)^(readme|readme\.md|readme\.txt|package\.json|pyproject\.toml|requirements\.txt|go\.mod|cargo\.toml|docker-compose\.ya?ml|compose\.ya?ml|\.env\.example|config\.example\..+|config\.sample\..+|config\.ya?ml|config\.json)$").unwrap();
    if let Ok(rd) = fs::read_dir(dir) {
        let mut docs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| {
            p.is_file() && p.file_name().and_then(|n| n.to_str()).map(|n| name_re.is_match(n)).unwrap_or(false)
        }).collect();
        docs.sort_by_key(|p| {
            let n = p.file_name().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
            (if n.contains("readme") { 0 } else { 1 }, n)
        });
        for f in docs.into_iter().take(6) {
            if total >= 7000 { break; }
            if let Ok(text) = fs::read_to_string(&f) {
                let fname = f.file_name().and_then(|n| n.to_str()).unwrap_or("doc").to_string();
                add_doc!(res, fname, text, 1800);
            }
        }
    }
}

pub fn probe(raw_path: &str, existing: &[ServiceDef], paths: &AppPaths) -> Result<ServiceProbeResult, String> {
    let cleaned = winutil::expand_env(raw_path.trim().trim_matches('"'));
    if cleaned.trim().is_empty() {
        return Err(crate::i18n::tr("路径为空").into());
    }
    let p = PathBuf::from(&cleaned);
    let abs = if p.is_absolute() { p } else { paths.exe_dir().join(p) };
    let abs_str = abs.to_string_lossy().replace('/', "\\");
    let is_dir = abs.is_dir();
    let is_file = abs.is_file();
    if !is_dir && !is_file {
        return Err(crate::tf!("找不到路径：{abs_str}"));
    }
    let mut res = ServiceProbeResult {
        path: abs_str.clone(),
        kind: if is_dir { "dir".into() } else { "file".into() },
        icon: "cube".into(),
        ..Default::default()
    };
    let dir = if is_dir {
        abs_str.clone()
    } else {
        abs.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| paths.exe_dir().to_string_lossy().into_owned())
    };
    res.cwd = dir.clone();

    let mut entries: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            if let Some(n) = e.file_name().to_str() {
                entries.push(n.to_string());
            }
        }
    }
    entries.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    res.files = entries.iter().take(80).cloned().collect();

    if is_file {
        let fname = abs.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let stem = abs.file_stem().and_then(|n| n.to_str()).unwrap_or("");
        let generic = ["start", "run", "main", "index", "server", "app", "serve", "launch", "entry"];
        let is_generic = generic.iter().any(|g| g.eq_ignore_ascii_case(stem));
        let folder_name = Path::new(&dir).file_name().and_then(|n| n.to_str()).unwrap_or("");
        let base_for_name = if is_generic { readable_name(folder_name) } else { readable_name(stem) };
        let product = exe_product(&abs_str);
        res.name = base_for_name.clone();
        res.id = suggest_unique_id(if !stem.is_empty() && !is_generic { stem } else { folder_name }, existing, paths);
        res.subtitle = product.as_ref().filter(|p| !p.eq_ignore_ascii_case(&base_for_name)).cloned();
        res.product = product;
        res.version = exe_version(&abs_str);
        res.icon = if abs_str.to_lowercase().ends_with(".exe") { "cube" } else { "terminal" }.into();
        let (exe, args, note) = launch_for_file(&abs_str, &dir);
        res.exe = exe.clone();
        res.args = args.clone();
        res.hint = note.clone();
        res.candidates.push(ServiceCandidate {
            path: abs_str.clone(),
            label: fname.to_string(),
            kind: if abs_str.to_lowercase().ends_with(".exe") { "exe".into() } else { "script".into() },
            exe,
            args,
            cwd: dir.clone(),
            note: res.version.clone().or(note),
        });
        collect_docs(&mut res, &dir, Some(&abs_str));
        return Ok(res);
    }

    // 目录
    let folder_name = Path::new(&dir).file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    res.name = readable_name(&folder_name);
    res.id = suggest_unique_id(&folder_name, existing, paths);
    let mut top: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            if e.path().is_file() {
                if let Some(n) = e.file_name().to_str() {
                    top.push(n.to_string());
                }
            }
        }
    }
    let find_one = |names: &[&str]| -> Option<String> {
        top.iter().find(|x| names.iter().any(|n| x.eq_ignore_ascii_case(n))).cloned()
    };
    let mut candidates: Vec<ServiceCandidate> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    macro_rules! add_cand {
        ($file:expr, $label:expr, $kind:expr, $exe:expr, $args:expr, $note:expr $(,)?) => {{
            let f: String = $file;
            if !f.trim().is_empty() && used.insert(f.to_lowercase()) {
                candidates.push(ServiceCandidate { path: f, label: $label, kind: $kind.into(), exe: $exe, args: $args, cwd: dir.clone(), note: $note });
            }
        }};
    }
    let bad_words = ["unins", "uninstall", "setup", "install", "updat", "crash", "repair", "vcredist", "dxwebsetup", "7z"];
    let mut exes: Vec<String> = top.iter().filter(|x| {
        let low = x.to_lowercase();
        low.ends_with(".exe") && !bad_words.iter().any(|w| low.contains(w))
    }).cloned().collect();
    exes.sort_by_key(|x| {
        let stem = Path::new(x).file_stem().and_then(|s| s.to_str()).unwrap_or("");
        (-similar(stem, &folder_name), x.len())
    });
    for x in exes.into_iter().take(4) {
        let full = Path::new(&dir).join(&x).to_string_lossy().into_owned();
        let ver = exe_version(&full);
        let note = ver.as_ref().map(|v| crate::tf!("版本 {v}"));
        add_cand!(full.clone(), x, "exe", full, vec![], note);
    }
    for x in find_one(&["start.bat", "run.bat", "start.cmd", "run.cmd", "start.ps1", "run.ps1", "launch.bat", "launch.cmd"]).into_iter() {
        let full = Path::new(&dir).join(&x).to_string_lossy().into_owned();
        let (exe, args, note) = launch_for_file(&full, &dir);
        add_cand!(full, x, "script", exe, args, note);
    }
    if let Some(pkg) = find_one(&["package.json"]) {
        if let Some(txt) = fs::read_to_string(Path::new(&dir).join(&pkg)).ok() {
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                let scripts = v.get("scripts");
                let script_name = if scripts.and_then(|s| s.get("start")).is_some() {
                    Some("start")
                } else if scripts.and_then(|s| s.get("dev")).is_some() {
                    Some("dev")
                } else { None };
                if let Some(sn) = script_name {
                    add_cand!(
                        Path::new(&dir).join(&pkg).to_string_lossy().into_owned(),
                        format!("package.json → npm run {sn}"),
                        "npm",
                        com_spec(),
                        vec!["/c".into(), "npm".into(), "run".into(), sn.into()],
                        Some(crate::i18n::tr("使用系统 PATH 里的 npm").into()),
                    );
                }
            }
        }
    }
    for entry in [
        find_one(&["server.js", "main.js", "index.js", "app.js", "server.mjs", "main.mjs", "index.mjs", "server.cjs", "main.cjs", "index.cjs", "main.py", "app.py", "server.py", "start.py", "run.py"]),
        find_one(&["main.go"]),
        find_one(&["main.rs"]),
    ].into_iter().flatten() {
        if entry.to_lowercase().ends_with(".go") || entry.to_lowercase().ends_with(".rs") {
            let go = entry.to_lowercase().ends_with(".go");
            let full = Path::new(&dir).join(&entry).to_string_lossy().into_owned();
            add_cand!(
                full,
                crate::tf!("{entry}（需要先编译或 go run）"),
                "command",
                if go { resolve_from_path("go.exe") } else { resolve_from_path("cargo.exe") },
                if go { vec!["run".into(), dir.clone()] } else { vec!["run".into()] },
                Some(crate::i18n::tr("源码入口，需安装工具链").into()),
            );
            continue;
        }
        let full = Path::new(&dir).join(&entry).to_string_lossy().into_owned();
        let (exe, args, note) = launch_for_file(&full, &dir);
        add_cand!(full, entry, "script", exe, args, note);
    }
    for x in &top {
        if candidates.len() >= 8 { break; }
        let ext = Path::new(x).extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        if matches!(ext.as_str(), "bat" | "cmd" | "ps1" | "js" | "mjs" | "py" | "jar") {
            let full = Path::new(&dir).join(x).to_string_lossy().into_owned();
            let (exe, args, note) = launch_for_file(&full, &dir);
            add_cand!(full, x.clone(), "script", exe, args, note);
        }
    }
    candidates.truncate(8);
    res.candidates = candidates;
    if let Some(p0) = res.candidates.first().cloned() {
        res.exe = p0.exe;
        res.args = p0.args;
        res.icon = if p0.kind == "exe" { "cube" } else { "terminal" }.into();
        res.hint = p0.note;
    } else {
        res.hint = Some(crate::i18n::tr("目录里没有找到可执行文件或常见启动脚本，可手动填写可执行文件，或让 AI 结合说明分析").into());
    }
    collect_docs(&mut res, &dir, None);
    Ok(res)
}

pub fn probe_for_def(def: &ServiceDef, path_hint: Option<&str>, existing: &[ServiceDef], paths: &AppPaths) -> ServiceProbeResult {
    let mut tries: Vec<String> = Vec::new();
    if let Some(h) = path_hint.map(str::trim).filter(|h| !h.is_empty()) {
        tries.push(h.trim_matches('"').to_string());
    }
    let exe_raw = def.processes.first().map(|p| p.exe.as_str()).unwrap_or("");
    if !exe_raw.trim().is_empty() {
        tries.push(winutil::expand_env(exe_raw));
    }
    let cwd_raw = def.cwd.as_deref().unwrap_or("");
    if !cwd_raw.trim().is_empty() {
        tries.push(winutil::expand_env(cwd_raw));
    }
    let mut seen = HashSet::new();
    for p in tries.into_iter().filter(|s| !s.trim().is_empty()) {
        if !seen.insert(p.to_lowercase()) { continue; }
        if Path::new(&p).exists() {
            if let Ok(r) = probe(&p, existing, paths) {
                return r;
            }
        }
    }
    let exe = winutil::expand_env(exe_raw);
    let mut cwd = winutil::expand_env(cwd_raw);
    if cwd.is_empty() && !exe.is_empty() {
        cwd = Path::new(&exe).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    }
    ServiceProbeResult {
        path: path_hint.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| if !cwd.is_empty() { cwd.clone() } else { exe.clone() }),
        kind: if exe.to_lowercase().ends_with(".exe") { "file".into() } else { "dir".into() },
        name: def.name.clone(),
        id: def.id.clone(),
        icon: if def.icon.trim().is_empty() { "cube".into() } else { def.icon.clone() },
        cwd,
        exe,
        args: def.processes.first().map(|p| p.args.clone()).unwrap_or_default(),
        subtitle: def.subtitle.clone(),
        version: def.update.as_ref().and_then(|u| u.current_version.clone()),
        repo_url: def.update.as_ref().and_then(|u| u.repo.as_ref()).map(|r| format!("https://github.com/{r}")),
        homepage: def.web.clone(),
        ..Default::default()
    }
}

pub fn normalize_hex(s: Option<&str>) -> Option<String> {
    let mut v = s.unwrap_or("").trim().to_string();
    if v.is_empty() { return None; }
    if !v.starts_with('#') { v = format!("#{v}"); }
    let chars: Vec<char> = v.chars().collect();
    if chars.len() == 4 {
        // 按字符数而不是字节数判断，避免非 ASCII 输入触发越界 panic。
        return Some(format!("#{}{}{}{}{}{}", chars[1], chars[1], chars[2], chars[2], chars[3], chars[3]).to_uppercase());
    }
    if chars.len() != 7 || !chars[1..].iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(v.to_uppercase())
}

pub fn normalize_for_save(def: &mut ServiceDef, probe: Option<&ServiceProbeResult>, existing: &[ServiceDef]) -> Vec<String> {
    let mut warnings = Vec::new();
    def.id = def.id.trim().to_lowercase();
    def.name = def.name.trim().to_string();
    def.subtitle = def.subtitle.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    def.icon = {
        let ic = def.icon.trim().to_lowercase();
        if ALLOWED_ICONS.contains(&ic.as_str()) { ic } else { "cube".into() }
    };
    def.notes = def.notes.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let accent = normalize_hex(def.accent.as_deref());
    def.accent = accent.clone();
    let am = def.accent_mode.as_deref().unwrap_or("").trim().to_lowercase();
    def.accent_mode = Some(if !am.is_empty() {
        if am == "manual" { "manual".into() } else { "auto".into() }
    } else if accent.is_some() { "manual".into() } else { "auto".into() });

    def.logo_url = def.logo_url.take().map(|s| s.trim().to_string()).filter(|s| {
        !s.is_empty() && (s.to_lowercase().starts_with("http://") || s.to_lowercase().starts_with("https://"))
    });
    def.cwd = def.cwd.take().map(|s| winutil::expand_env(s.trim())).filter(|s| !s.is_empty());
    if def.cwd.is_none() {
        if let Some(p) = probe.filter(|p| Path::new(&p.cwd).is_dir()) {
            def.cwd = Some(p.cwd.clone());
        }
    }
    def.web = def.web.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if let Some(w) = def.web.clone() {
        if !w.contains("://") {
            if Regex::new(r"(?i)^(localhost|127\.0\.0\.1|\d{1,3}(\.\d{1,3}){3})(:\d+)?").unwrap().is_match(&w) {
                def.web = Some(format!("http://{w}"));
            } else {
                warnings.push(crate::i18n::tr("web 不是有效的 http/https 地址，已忽略").into());
                def.web = None;
            }
        }
    }

    def.processes.retain(|p| !p.exe.trim().is_empty());
    if def.processes.is_empty() {
        if let Some(p) = probe.filter(|p| !p.exe.trim().is_empty()) {
            def.processes.push(ProcSpec {
                exe: p.exe.clone(),
                args: p.args.clone(),
                env: BTreeMap::new(),
                elevated: false,
                shell: false,
                cwd: None,
            });
            warnings.push(crate::i18n::tr("AI 没有给出可执行文件，已使用探测到的启动项").into());
        }
    }
    for (i, p) in def.processes.iter_mut().enumerate() {
        let exe = winutil::expand_env(p.exe.trim().trim_matches('"'));
        let looks_path = Path::new(&exe).is_absolute() || exe.contains('\\') || exe.contains('/');
        if looks_path && !Path::new(&exe).is_file() {
            let mut fixed_exe: Option<String> = None;
            let mut fixed_args: Option<Vec<String>> = None;
            let fname = Path::new(&exe).file_name().and_then(|s| s.to_str()).unwrap_or("");
            let base_dir = probe.map(|pr| pr.cwd.clone()).filter(|c| Path::new(c).is_dir())
                .or_else(|| def.cwd.clone().filter(|c| Path::new(c).is_dir()));
            if let Some(bd) = base_dir {
                let in_dir = Path::new(&bd).join(fname);
                if in_dir.is_file() {
                    fixed_exe = Some(in_dir.to_string_lossy().into_owned());
                }
            }
            if fixed_exe.is_none() {
                if let Some(pr) = probe {
                    if let Some(hit) = pr.candidates.iter().find(|c| {
                        Path::new(&c.path).file_name().and_then(|s| s.to_str()).map(|f| f.eq_ignore_ascii_case(fname)).unwrap_or(false)
                    }) {
                        fixed_exe = Some(hit.exe.clone());
                        fixed_args = Some(hit.args.clone());
                    }
                }
            }
            if fixed_exe.is_none() && i == 0 {
                if let Some(pr) = probe.filter(|pr| Path::new(&pr.exe).is_file()) {
                    fixed_exe = Some(pr.exe.clone());
                    fixed_args = Some(pr.args.clone());
                }
            }
            if let Some(fe) = fixed_exe {
                warnings.push(crate::tf!("可执行文件 {exe} 不存在，已改为 {fe}"));
                p.exe = fe;
                if let Some(fa) = fixed_args { p.args = fa; }
            } else {
                warnings.push(crate::tf!("可执行文件不存在：{exe}"));
                p.exe = exe;
            }
        } else {
            p.exe = exe;
        }
        p.elevated = false;
        p.cwd = p.cwd.take().map(|s| winutil::expand_env(s.trim())).filter(|s| !s.is_empty());
    }

    let st = def.status.take().unwrap_or_else(|| StatusSpec { kind: "none".into(), ..Default::default() });
    let st_kind = st.kind.trim().to_lowercase();
    def.status = Some(match st_kind.as_str() {
        "port" => {
            if st.port < 1 || st.port > 65535 {
                warnings.push(crate::i18n::tr("状态检测的端口不在 1–65535 范围内，已改为 none").into());
                StatusSpec { kind: "none".into(), ..Default::default() }
            } else {
                StatusSpec { kind: "port".into(), port: st.port, cmd_match: st.cmd_match.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()), process_name: None }
            }
        }
        "process" => {
            let mut pn = st.process_name.unwrap_or_default().trim().to_string();
            if pn.is_empty() {
                if let Some(p0) = def.processes.first() {
                    pn = Path::new(&p0.exe).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
                }
            }
            if pn.is_empty() {
                warnings.push(crate::i18n::tr("进程名称为空，状态检测已改为 none").into());
                StatusSpec { kind: "none".into(), ..Default::default() }
            } else {
                if pn.to_lowercase().ends_with(".exe") { pn = pn[..pn.len() - 4].to_string(); }
                StatusSpec { kind: "process".into(), process_name: Some(pn), port: 0, cmd_match: None }
            }
        }
        _ => StatusSpec { kind: "none".into(), ..Default::default() },
    });

    let mut fields: Vec<FieldSpec> = Vec::new();
    let mut keys: HashSet<String> = HashSet::new();
    for mut f in def.fields.drain(..) {
        let mut key = f.key.trim().to_string();
        let arg = f.arg.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let env = f.env.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if key.is_empty() {
            if let Some(a) = &arg {
                key = a.trim_start_matches('-').to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_");
            } else if let Some(e) = &env {
                key = e.to_lowercase();
            }
        }
        if key.is_empty() || !keys.insert(key.to_lowercase()) { continue; }
        if arg.is_none() && env.is_none() {
            warnings.push(crate::tf!("字段 {key} 没有 arg 或 env，已忽略"));
            continue;
        }
        let kind = f.kind.trim().to_lowercase();
        f.kind = if matches!(kind.as_str(), "text" | "number" | "bool" | "select" | "path" | "folder" | "password") { kind } else { "text".into() };
        f.key = key.clone();
        f.label = if f.label.trim().is_empty() { key } else { f.label.trim().to_string() };
        f.arg = arg;
        f.env = env;
        f.group = if f.group.eq_ignore_ascii_case("advanced") { "advanced".into() } else { "basic".into() };
        f.options = f.options.take().map(|opts| opts.into_iter().filter(|o| !o.value.trim().is_empty()).collect::<Vec<OptionSpec>>()).filter(|v| !v.is_empty());
        fields.push(f);
    }
    def.fields = fields;

    if let Some(cfs) = def.config_files.take() {
        let mut clean: Vec<ConfigFileSpec> = cfs.into_iter().filter(|c| !c.key.trim().is_empty() && !c.path.trim().is_empty()).collect();
        for c in &mut clean {
            if c.label.trim().is_empty() { c.label = c.key.clone(); } else { c.label = c.label.trim().to_string(); }
            c.desc = c.desc.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
        if !clean.is_empty() { def.config_files = Some(clean); }
    }

    if let Some(mut u) = def.update.take() {
        u.kind = u.kind.trim().to_lowercase();
        match u.kind.as_str() {
            "github-release" | "github-commits" | "github-tags" => {
                let raw_repo = u.repo.clone().unwrap_or_default();
                let nr = crate::lookup::normalize_repo(&raw_repo);
                if raw_repo.trim().is_empty() {
                    warnings.push(crate::i18n::tr("update.repo 为空，已忽略更新配置").into());
                } else if let Some(nr) = nr {
                    u.repo = Some(nr);
                    if u.current_type.trim().is_empty() { u.current_type = "exe".into(); }
                    u.current_type = u.current_type.trim().to_lowercase();
                    if u.current_type == "exe" && u.current_path.as_deref().unwrap_or("").trim().is_empty() {
                        if let Some(p0) = def.processes.first().filter(|p| p.exe.to_lowercase().ends_with(".exe")) {
                            u.current_path = Some(p0.exe.clone());
                        }
                    }
                    if let Some(it) = u.install_type.take() {
                        let t = it.trim().to_lowercase();
                        u.install_type = if t.is_empty() { None } else { Some(t) };
                    }
                    def.update = Some(u);
                } else {
                    warnings.push(crate::i18n::tr("update.repo 不是有效的 GitHub 仓库（需要 owner/repo 或 GitHub 链接），已忽略更新配置").into());
                }
            }
            "pypi" => {
                if u.package.as_deref().unwrap_or("").trim().is_empty() {
                    warnings.push(crate::i18n::tr("update.package 为空，已忽略更新配置").into());
                } else {
                    def.update = Some(u);
                }
            }
            "none" => {
                if u.current_version.as_deref().unwrap_or("").trim().is_empty() {
                    // 也允许 currentVersion 保留在 update kind none 中：C# 此处丢弃；与 C# 一致
                } else {
                    def.update = Some(u);
                }
            }
            _ => warnings.push(crate::i18n::tr("update.kind 不受支持，已忽略更新配置").into()),
        }
    }

    if def.order <= 0.0 {
        let max_order = existing.iter().map(|s| s.order).fold(0.0_f64, f64::max);
        def.order = max_order + 10.0;
    }
    warnings
}

pub fn validate_for_save(def: &mut ServiceDef, existing: &[ServiceDef], allow_existing_id: Option<&str>, paths: &AppPaths) -> Option<String> {
    let id_re = Regex::new(r"^[a-z0-9][a-z0-9_-]{0,47}$").unwrap();
    if !id_re.is_match(&def.id) {
        return Some(crate::i18n::tr("标识 id 只能使用小写字母、数字、- 和 _，以字母或数字开头，最多 48 个字符").into());
    }
    if existing.iter().any(|x| !allow_existing_id.map(|a| a.eq_ignore_ascii_case(&x.id)).unwrap_or(false) && x.id.eq_ignore_ascii_case(&def.id)) {
        return Some(crate::tf!("已经存在标识为「{}」的服务，请换一个 id", def.id));
    }
    let target = paths.services_dir().join(format!("{}.json", def.id));
    let self_edit = allow_existing_id.map(|a| a.eq_ignore_ascii_case(&def.id)).unwrap_or(false);
    if target.is_file() && !self_edit {
        return Some(crate::tf!("配置文件已存在：{}", target.display()));
    }
    if def.name.trim().is_empty() { return Some(crate::i18n::tr("服务名称不能为空").into()); }
    if def.name.chars().count() > 80 { return Some(crate::i18n::tr("服务名称不能超过 80 个字符").into()); }
    if def.processes.is_empty() || def.processes.iter().all(|p| p.exe.trim().is_empty()) {
        return Some(crate::i18n::tr("至少要填写一个可执行文件（processes[0].exe）").into());
    }
    for p in &mut def.processes {
        let exe = p.exe.trim().to_string();
        if exe.is_empty() { continue; }
        let looks_path = Path::new(&exe).is_absolute() || exe.contains('\\') || exe.contains('/');
        if looks_path {
            let exp = PathBuf::from(winutil::expand_env(&exe));
            let full = if exp.is_absolute() {
                exp
            } else {
                let base = def.cwd.as_deref().filter(|c| Path::new(c).is_dir()).map(PathBuf::from).unwrap_or_else(|| paths.exe_dir().to_path_buf());
                base.join(exp)
            };
            if !full.is_file() {
                return Some(crate::tf!("可执行文件不存在：{exe}"));
            }
            p.exe = full.to_string_lossy().into_owned();
        }
    }
    if let Some(cwd) = def.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
        if !Path::new(cwd).is_dir() {
            return Some(crate::tf!("工作目录不存在：{cwd}"));
        }
    }
    if let Some(st) = &def.status {
        let k = st.kind.to_lowercase();
        if k == "port" && (st.port < 1 || st.port > 65535) {
            return Some(crate::i18n::tr("状态检测选了「监听端口」，请填写 1–65535 之间的端口号（或改选「不检测」）").into());
        }
        if k == "process" && st.process_name.as_deref().unwrap_or("").trim().is_empty() {
            return Some(crate::i18n::tr("状态检测选了「进程名」，请填写进程名（例如 cloudflared，不带 .exe）").into());
        }
    }
    None
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).or_else(|_| -> Result<(), std::io::Error> {
        fs::copy(&tmp, path).map(|_| ())?;
        let _ = fs::remove_file(&tmp);
        Ok(())
    }).map_err(|e| e.to_string())
}

pub fn save_new_service(def: &ServiceDef, paths: &AppPaths) -> Result<(), String> {
    let dir = paths.services_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.join(format!("{}.json", def.id));
    if target.exists() {
        return Err(crate::tf!("文件已存在：{}", target.display()));
    }
    let json = serde_json::to_string_pretty(def).map_err(|e| e.to_string())?;
    let tmp = target.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &target).map_err(|e| e.to_string())
}

pub fn find_service_file(id: &str, paths: &AppPaths) -> Option<(PathBuf, bool)> {
    let mut files: Vec<PathBuf> = fs::read_dir(paths.services_dir()).ok()?.flatten().map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json")).collect();
    files.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    let mut last: Option<(PathBuf, bool)> = None;
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else { continue };
        let clean = crate::config::sanitize_json(&text);
        let Ok(v) = serde_json::from_str::<Value>(&clean) else { continue };
        if let Some(arr) = v.get("services").and_then(|a| a.as_array()) {
            for el in arr {
                if el.get("id").and_then(|s| s.as_str()).map(|s| s.eq_ignore_ascii_case(id)).unwrap_or(false) {
                    last = Some((file.clone(), true));
                }
            }
        } else if v.get("id").and_then(|s| s.as_str()).map(|s| s.eq_ignore_ascii_case(id)).unwrap_or(false) {
            last = Some((file.clone(), false));
        }
    }
    last
}

pub fn save_service_definition(id: &str, def: &ServiceDef, paths: &AppPaths) -> Result<(), String> {
    let Some((file, wrapped)) = find_service_file(id, paths) else {
        return Err(crate::i18n::tr("找不到这个服务的配置文件，可能已被删除或移动").into());
    };
    if !wrapped {
        let json = serde_json::to_string_pretty(def).map_err(|e| e.to_string())?;
        return write_atomic(&file, &json);
    }
    let text = fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let mut v: Value = serde_json::from_str(&crate::config::sanitize_json(&text)).map_err(|e| e.to_string())?;
    if let Some(arr) = v.get_mut("services").and_then(|a| a.as_array_mut()) {
        let mut replaced = false;
        let def_val = serde_json::to_value(def).map_err(|e| e.to_string())?;
        for item in arr.iter_mut() {
            if item.get("id").and_then(|s| s.as_str()).map(|s| s.eq_ignore_ascii_case(id)).unwrap_or(false) {
                *item = def_val.clone();
                replaced = true;
            }
        }
        if !replaced { return Err(crate::i18n::tr("原文件中找不到该服务的条目").into()); }
        let json = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        return write_atomic(&file, &json);
    }
    Err(crate::i18n::tr("服务配置文件格式不支持编辑").into())
}

pub fn try_set_pinned_version(paths: &AppPaths, id: &str, version: &str) -> bool {
    let Some((file, wrapped)) = find_service_file(id, paths) else { return false };
    let Ok(text) = fs::read_to_string(&file) else { return false };
    let Ok(mut v) = serde_json::from_str::<Value>(&crate::config::sanitize_json(&text)) else { return false };
    let set_one = |o: &mut Value| -> bool {
        if o.get("id").and_then(|s| s.as_str()).map(|s| !s.eq_ignore_ascii_case(id)).unwrap_or(true) { return false; }
        if let Some(u) = o.get_mut("update").and_then(|u| u.as_object_mut()) {
            if u.get("currentVersion").and_then(|x| x.as_str()).unwrap_or("").trim().len() > 0 {
                u.insert("currentVersion".into(), Value::String(version.to_string()));
                return true;
            }
        }
        false
    };
    let changed = if wrapped {
        v.get_mut("services").and_then(|a| a.as_array_mut()).map(|arr| {
            for el in arr.iter_mut() {
                if set_one(el) { return true; }
            }
            false
        }).unwrap_or(false)
    } else {
        set_one(&mut v)
    };
    if !changed { return false; }
    let Ok(json) = serde_json::to_string_pretty(&v) else { return false };
    write_atomic(&file, &json).is_ok()
}

pub fn delete_service(id: &str, paths: &AppPaths) -> Result<String, String> {
    let Some((file, wrapped)) = find_service_file(id, paths) else {
        return Err(crate::i18n::tr("找不到这个服务的配置文件，可能已被删除或移动").into());
    };
    if !wrapped {
        fs::remove_file(&file).map_err(|e| e.to_string())?;
    } else {
        let text = fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let mut v: Value = serde_json::from_str(&crate::config::sanitize_json(&text)).map_err(|e| e.to_string())?;
        let mut remaining = 0usize;
        if let Some(arr) = v.get_mut("services").and_then(|a| a.as_array_mut()) {
            arr.retain(|el| {
                !el.get("id").and_then(|s| s.as_str()).map(|s| s.eq_ignore_ascii_case(id)).unwrap_or(false)
            });
            remaining = arr.len();
        } else {
            return Err(crate::i18n::tr("服务配置文件格式不支持删除").into());
        }
        if remaining == 0 {
            let _ = fs::remove_file(&file);
        } else {
            let json = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
            write_atomic(&file, &json)?;
        }
    }
    let store = ConfigStore::new(paths.clone());
    let mut ovs: OverridesFile = store.load_overrides();
    let key_to_remove = ovs.services.keys().find(|k| k.eq_ignore_ascii_case(id)).cloned();
    if let Some(k) = key_to_remove {
        ovs.services.remove(&k);
        let _ = store.save_overrides(&ovs);
    }
    if Regex::new(r"^[a-zA-Z0-9_-]+$").unwrap().is_match(id) {
        for ext in ["png", "json"] {
            let p = paths.logos_dir().join(format!("{id}.{ext}"));
            let _ = fs::remove_file(p);
        }
    }
    Ok(crate::i18n::tr("已删除服务定义及其参数覆盖/图标缓存").into())
}

/// 新增配置文件：只写 `overrides.json` 的 `extraConfigFiles`。
pub fn create_extra_config(paths: &AppPaths, service_id: &str, label: &str, path: &str, desc: Option<&str>, schema: Option<&str>, validate: Option<&str>) -> Result<ConfigFileSpec, String> {
    if label.trim().is_empty() || path.trim().is_empty() {
        return Err(crate::i18n::tr("名称与路径不能为空").into());
    }
    let mut ovs = ConfigStore::new(paths.clone()).load_overrides();
    let mut entry = ovs.service(service_id).cloned().unwrap_or_default();
    let mut list = entry.extra_config_files.clone().unwrap_or_default();
    let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let base_key = if stem.trim().is_empty() { slug(label) } else { slug(stem) };
    // 唯一 key 必须同时避开：1) 用户 extra 列表；2) 原始模板里的 configFiles（含已被删除/被过滤的），
    // 否则同 key 的 extra 在合并时会被模板同名项遮蔽，或取消删除后反而把模板原配置复活。
    let schema_keys: Vec<String> = {
        let defs = ConfigStore::new(paths.clone()).load_services();
        let schema_id = defs
            .iter()
            .find(|d| d.id.eq_ignore_ascii_case(service_id))
            .and_then(|d| d.schema.clone())
            .unwrap_or_else(|| service_id.to_string());
        crate::schemas::load_schemas(paths)
            .into_iter()
            .find(|s| s.id.eq_ignore_ascii_case(&schema_id))
            .and_then(|s| s.config_files)
            .map(|files| files.into_iter().map(|c| c.key).collect())
            .unwrap_or_default()
    };
    let mut key = base_key.clone();
    let mut n = 2;
    while list.iter().any(|c| c.key.eq_ignore_ascii_case(&key))
        || schema_keys.iter().any(|k| k.eq_ignore_ascii_case(&key))
    {
        key = format!("{base_key}-{n}");
        n += 1;
    }
    // validate 的每一项是一条完整命令（支持 {file}/{target} 占位与引号），不能按空白拆词。
    let validate_vec = validate
        .map(|v| {
            v.lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    let spec = ConfigFileSpec {
        key: key.clone(),
        label: label.trim().to_string(),
        path: path.trim().to_string(),
        schema: schema.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        schema_model: None,
        desc: desc.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        validate: validate_vec,
    };
    list.push(spec.clone());
    entry.extra_config_files = Some(list);
    // 若该 key 之前被删除（模板预置或用户新增），重新新增时取消删除标记，否则会被过滤掉。
    entry.deleted_config_files.retain(|k| !k.eq_ignore_ascii_case(&key));
    ovs.put_service(service_id, entry);
    ConfigStore::new(paths.clone()).save_overrides(&ovs).map_err(|e| e.to_string())?;
    Ok(spec)
}

pub fn delete_extra_config(paths: &AppPaths, service_id: &str, key: &str) -> Result<(), String> {
    let mut ovs = ConfigStore::new(paths.clone()).load_overrides();
    if let Some(entry) = ovs.service_mut(service_id) {
        if let Some(list) = entry.extra_config_files.as_mut() {
            list.retain(|c| !c.key.eq_ignore_ascii_case(key));
            if list.is_empty() { entry.extra_config_files = None; }
        }
    }
    ConfigStore::new(paths.clone()).save_overrides(&ovs).map_err(|e| e.to_string())?;
    Ok(())
}

/// 服务合并后的配置文件列表（静态 + overrides 的 extraConfigFiles）。
pub fn merged_config_files(def: &ServiceDef, ov: Option<&ServiceOverride>) -> Vec<ConfigFileSpec> {
    let deleted = ov.map(|o| o.deleted_config_files.as_slice()).unwrap_or(&[]);
    let is_deleted = |key: &str| deleted.iter().any(|k| k.eq_ignore_ascii_case(key));
    let mut list: Vec<ConfigFileSpec> = def
        .config_files
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !is_deleted(&c.key))
        .collect();
    if let Some(extra) = ov.and_then(|o| o.extra_config_files.as_ref()) {
        for c in extra {
            if is_deleted(&c.key) {
                continue;
            }
            if !list.iter().any(|x| x.key.eq_ignore_ascii_case(&c.key)) {
                list.push(c.clone());
            }
        }
    }
    list
}

