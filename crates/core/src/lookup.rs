//! GitHub 仓库在线资料补全（对应现役 `OnlineLookup.cs`）。
//!
//! 支持用户输入 `owner/repo`、完整 URL 或裸名称（按 Star 降序搜索最匹配仓库），
//! 查询仓库元数据、README、最新 Release / 回退版本 tags、最佳 Windows x64 资产、仓库内 Logo 路径与头像兜底。
//! 所有 HTTP 请求通过 WinHTTP 完成，不引入额外 TLS 依赖。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::paths::AppPaths;
use crate::http::HttpClient;
use crate::models::ServiceDef;
use crate::svcgen::{self, ServiceProbeResult};
use crate::updates::compare_versions;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OnlineAsset {
    pub name: String,
    pub url: String,
    pub size: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OnlineLookupResult {
    pub ok: bool,
    pub repo: Option<String>,
    pub repo_url: Option<String>,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub default_branch: Option<String>,
    pub owner_login: Option<String>,
    pub avatar_url: Option<String>,
    pub logo_url: Option<String>,
    pub logo_source: Option<String>,
    pub logo_path: Option<String>,
    pub latest_tag: Option<String>,
    pub latest_version: Option<String>,
    pub tags_only: bool,
    pub latest_release_name: Option<String>,
    pub latest_release_url: Option<String>,
    pub latest_download_url: Option<String>,
    pub latest_asset_name: Option<String>,
    pub releases_page_url: Option<String>,
    pub stars: i64,
    pub forks: i64,
    pub assets: Vec<OnlineAsset>,
    pub release_tags: Vec<String>,
    pub search_candidates: Vec<String>,
    pub readme_chars: i32,
    pub doc_files: i32,
    pub source: Option<String>,
    pub error: Option<String>,
}

fn re_set() -> &'static HashMap<&'static str, Regex> {
    static S: OnceLock<HashMap<&'static str, Regex>> = OnceLock::new();
    S.get_or_init(|| {
        let mut m = HashMap::new();
        let pairs: &[(&str, &str)] = &[
            ("gh_url", r"(?i)github\.com[/:]([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?($|[/?#\s，。；;])"),
            ("short_repo", r"^([A-Za-z0-9_.-]+)\s*/\s*([A-Za-z0-9_.-]+?)(?:\.git)?$"),
            ("name_ok", r"^[A-Za-z0-9_.-]+$"),
            ("ver_clean", r"\d+(?:\.\d+){1,3}(?:[-+][0-9A-Za-z.-]+)?"),
            ("ver_start", r"^[vV]?\d"),
            ("asset_bad", r"(?i)(\.sha\d*|checksums?|\.sig|\.asc|sbom|\.spdx|source\.zip|source\.tar)"),
            ("asset_x64", r"(amd64|x64|x86_64|win64)"),
            ("asset_win", r"(windows|win32|win\b|\.win\.)"),
            ("asset_other", r"(arm64|aarch64|linux|darwin|macos|freebsd|android|universal)"),
            ("asset_x86", r"(x86|i386|i686|386|32bit|win32|32-bit)"),
            ("asset_pkg", r"(setup|installer|portable)"),
            ("asset_junk", r"(\.sha\d*|checksums?|\.sig$|\.asc$|sbom|\.spdx|\.pdb$|\.txt$|\.json$)"),
            ("logo_bad", r"(?i)(screenshot|preview|banner|cover|demo|sample|mock|badge|social|og[-_]?image|test|example|template)"),
            ("logo_ext", r"(?i)\.(png|svg|ico|webp|jpg|jpeg)$"),
            ("logo_exact", r"^(logo|icon|appicon|app-icon|app_icon|favicon|favicon-32x32|favicon-16x16)$"),
            ("logo_good_dir", r"(?i)^(assets|public|static|resources|res|docs|\.github)/"),
            ("logo_bad_dir", r"(?i)(node_modules|vendor|dist|build|third_party|tests?)/"),
            ("ext_strip", r"\.[^.]+$"),
            ("docs_md", r"(?i)^docs?/.*\.md$"),
        ];
        for (k, pat) in pairs {
            m.insert(*k, Regex::new(pat).unwrap());
        }
        m
    })
}

fn reg(key: &str) -> &'static Regex {
    &re_set()[key]
}

fn urlenc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn escape_path(p: &str) -> String {
    p.split('/').map(urlenc).collect::<Vec<_>>().join("/")
}

pub fn normalize_repo(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    while !s.is_empty() && matches!(s.chars().next(), Some('"' | '\'' | '<' | '>' | '(' | ')')) {
        s = &s[1..];
    }
    while !s.is_empty() && matches!(s.chars().last(), Some('"' | '\'' | '<' | '>' | ')' | '/' | ' ')) {
        s = &s[..s.len() - 1];
    }
    if s.is_empty() {
        return None;
    }
    if let Some(c) = reg("gh_url").captures(s) {
        return Some(format!("{}/{}", c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()));
    }
    if let Some(c) = reg("short_repo").captures(s) {
        let owner = c.get(1).unwrap().as_str();
        let repo = c.get(2).unwrap().as_str();
        if owner.contains('.') || repo.contains('.') && !owner.chars().any(|x| x.is_ascii_alphabetic()) {
            return None;
        }
        if owner.eq_ignore_ascii_case("github.com") || owner.eq_ignore_ascii_case("www.github.com") {
            return None;
        }
        return Some(format!("{owner}/{repo}"));
    }
    None
}

pub fn clean_version(tag: &str) -> Option<String> {
    let mut v = tag.trim().trim_start_matches(['v', 'V']).to_string();
    if v.is_empty() {
        return None;
    }
    if let Some(m) = reg("ver_clean").find(&v) {
        return Some(m.as_str().to_string());
    }
    if v.len() > 40 {
        v.truncate(40);
    }
    Some(v)
}

fn asset_score(name: &str) -> i32 {
    let n = name.to_lowercase();
    let mut s: i32 = 50;
    if n.ends_with(".exe") { s -= 35; }
    else if n.ends_with(".msi") { s -= 25; }
    else if n.ends_with(".zip") { s -= 14; }
    else if n.ends_with(".tar.gz") || n.ends_with(".tgz") { s -= 8; }
    if reg("asset_x64").is_match(&n) { s -= 30; }
    if reg("asset_win").is_match(&n) { s -= 20; }
    if reg("asset_other").is_match(&n) { s += 40; }
    let x86_hit = if n.contains("x86_64") {
        let stripped = n.replace("x86_64", "");
        reg("asset_x86").is_match(&stripped)
    } else {
        reg("asset_x86").is_match(&n)
    };
    if x86_hit { s += 45; }
    if reg("asset_pkg").is_match(&n) { s -= 4; }
    if reg("asset_junk").is_match(&n) { s += 100; }
    s
}

fn pick_best_asset(assets: &[OnlineAsset]) -> Option<OnlineAsset> {
    let mut pool: Vec<OnlineAsset> = assets.iter().filter(|a| !reg("asset_bad").is_match(&a.name)).cloned().collect();
    if pool.is_empty() {
        return None;
    }
    pool.sort_by_key(|a| (asset_score(&a.name), a.name.len()));
    pool.into_iter().next()
}

fn pick_logo_path(paths: &[String]) -> Option<String> {
    let mut best: Option<String> = None;
    let mut best_score = 0i32;
    for p in paths {
        if !reg("logo_ext").is_match(p) || reg("logo_bad").is_match(p) {
            continue;
        }
        let file = p.rsplit('/').next().unwrap_or(p);
        let base = reg("ext_strip").replace(file, "").to_lowercase();
        let mut score = 0;
        if reg("logo_exact").is_match(&base) { score += 90; }
        else if base.contains("logo") { score += 55; }
        else if base.contains("icon") || base == "favicon" { score += 40; }
        else { continue; }
        let depth = p.matches('/').count() as i32;
        if depth == 0 { score += 20; }
        else if depth <= 2 { score += 8; }
        else { score -= (depth * 3).min(20); }
        if reg("logo_good_dir").is_match(p) { score += 10; }
        if reg("logo_bad_dir").is_match(p) { score -= 60; }
        let fe = p.rsplit('.').next().unwrap_or("").to_lowercase();
        if fe == "png" || fe == "svg" || fe == "ico" { score += 6; }
        if score > best_score {
            best_score = score;
            best = Some(p.clone());
        }
    }
    if best_score >= 40 { best } else { None }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect::<String>() + "\n…"
    }
}

fn s_opt(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn s_str(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn str_arr(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn gh_get(client: &HttpClient, url: &str, accept: &str, _settings_token: bool) -> Option<Value> {
    let r = client.github(url, accept, 12000).ok()?;
    if !r.ok() {
        return None;
    }
    serde_json::from_slice(&r.body).ok()
}

fn gh_text(client: &HttpClient, url: &str, timeout: u32) -> Option<String> {
    let r = client.github(url, "application/vnd.github.raw", timeout).ok()?;
    if !r.ok() { return None; }
    Some(r.text())
}

fn search_repo(client: &HttpClient, probe: &ServiceProbeResult, res: &mut OnlineLookupResult) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut add = |t: &str| {
        let s = t.trim();
        if s.chars().count() < 2 { return; }
        if terms.iter().any(|x| x.eq_ignore_ascii_case(s)) { return; }
        if terms.len() < 3 { terms.push(s.to_string()); }
    };
    add(&probe.name);
    add(&probe.id);
    add(probe.product.as_deref().unwrap_or(""));
    drop(add);
    if terms.is_empty() {
        return None;
    }
    let mut found: Vec<(String, String, String, i64)> = Vec::new();
    for term in &terms {
        let url = format!("https://api.github.com/search/repositories?q={}&sort=stars&order=desc&per_page=15", urlenc(&format!("{term} in:name")));
        let Some(doc) = gh_get(client, &url, "application/vnd.github+json", true) else { continue };
        let Some(items) = doc.get("items").and_then(|x| x.as_array()) else { continue };
        for it in items {
            let full = s_str(it, "full_name");
            let name = s_str(it, "name");
            if full.is_empty() || name.is_empty() { continue; }
            if found.iter().any(|f| f.0.eq_ignore_ascii_case(&full)) { continue; }
            let stars = it.get("stargazers_count").and_then(|x| x.as_i64()).unwrap_or(0);
            let desc = s_opt(it, "description").unwrap_or_default();
            found.push((full, name, desc, stars));
        }
    }
    if found.is_empty() {
        return None;
    }
    found.sort_by(|a, b| b.3.cmp(&a.3));
    // 精确同名优先，其次包含关键词，最后按 Star 排序
    for t in &terms {
        let exact: Vec<&(String, String, String, i64)> = found.iter().filter(|f| f.1.eq_ignore_ascii_case(t)).collect();
        if let Some(best) = exact.first() {
            for f in &exact {
                res.search_candidates.push(f.0.clone());
            }
            return Some(best.0.clone());
        }
    }
    for f in found.iter().take(10) {
        res.search_candidates.push(f.0.clone());
    }
    found.first().map(|f| f.0.clone())
}

/// 在线查询主入口（阻塞，调用方放后台线程）。`repo_raw` 为空时按 probe 本地线索与名称搜索。
pub fn lookup(settings: &crate::models::AppSettings, probe: &mut ServiceProbeResult, repo_raw: &str, notes: &str) -> OnlineLookupResult {
    let _ = notes;
    let mut res = OnlineLookupResult { releases_page_url: None, ..Default::default() };
    let client = HttpClient::new(settings);
    let mut explicit = normalize_repo(repo_raw);
    let mut source = if explicit.is_some() { crate::i18n::tr("用户输入") } else { crate::i18n::tr("本地元数据") }.to_string();

    if explicit.is_none() {
        // 从 probe 的仓库线索（repoUrl 与文档摘录里的 GitHub 链接）里找
        if let Some(u) = probe.repo_url.as_deref() {
            explicit = normalize_repo(u);
            if explicit.is_some() {
                source = crate::i18n::tr("本地线索").into();
            }
        }
        if explicit.is_none() {
            'outer: for text in probe.doc_excerpts.values() {
                for c in reg("gh_url").captures_iter(text) {
                    let cand = format!("{}/{}", c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str());
                    if let Some(r) = normalize_repo(&cand) {
                        explicit = Some(r);
                        source = crate::i18n::tr("本地文档线索").into();
                        break 'outer;
                    }
                }
            }
        }
    }

    let repo = match explicit {
        Some(r) => r,
        None => match search_repo(&client, probe, &mut res) {
            Some(r) => {
                source = crate::i18n::tr("GitHub 搜索").into();
                r
            }
            None => {
                res.error = Some(crate::i18n::tr("未找到对应的 GitHub 仓库，请填写 owner/repo 或完整 GitHub 地址").into());
                return res;
            }
        },
    };

    res.repo = Some(repo.clone());
    res.repo_url = Some(format!("https://github.com/{repo}"));
    res.releases_page_url = Some(format!("https://github.com/{repo}/releases"));
    res.source = Some(source);

    let info_url = format!("https://api.github.com/repos/{repo}");
    let Some(info) = gh_get(&client, &info_url, "application/vnd.github+json", true) else {
        res.error = Some(crate::tf!("无法读取 GitHub 仓库 {repo}（仓库不存在、访问受限或网络超时）"));
        return res;
    };

    res.description = s_opt(&info, "description");
    res.homepage = s_opt(&info, "homepage");
    res.default_branch = Some(s_opt(&info, "default_branch").unwrap_or_else(|| "main".into()));
    if let Some(owner) = info.get("owner") {
        res.owner_login = s_opt(owner, "login");
        res.avatar_url = s_opt(owner, "avatar_url");
    }
    res.stars = info.get("stargazers_count").and_then(|x| x.as_i64()).unwrap_or(0);
    res.forks = info.get("forks_count").and_then(|x| x.as_i64()).unwrap_or(0);
    if res.description.is_some() {
        // 仓库描述作为说明线索保留在 probe 文档摘录里（下方由调用方合并）
    }

    let branch = res.default_branch.clone().unwrap_or_else(|| "main".into());
    // README
    if let Some(md) = gh_text(&client, &format!("https://api.github.com/repos/{repo}/readme"), 12000) {
        let t = md.trim();
        if !t.is_empty() {
            res.readme_chars = t.chars().count() as i32;
            probe.doc_excerpts.insert(format!("GitHub README · {repo}"), truncate(t, 4000));
            if probe.repo_url.is_none() {
                if let Some(c) = reg("gh_url").captures(t) {
                    probe.repo_url = Some(format!("https://github.com/{}/{}", c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()));
                }
            }
        }
    }

    // Releases + tags
    let rel_val = gh_get(&client, &format!("https://api.github.com/repos/{repo}/releases?per_page=20"), "application/vnd.github+json", true);
    let tags_val = gh_get(&client, &format!("https://api.github.com/repos/{repo}/tags?per_page=30"), "application/vnd.github+json", true);
    let mut chosen: Option<Value> = None;
    if let Some(Value::Array(arr)) = rel_val {
        let mut stable: Option<Value> = None;
        for item in &arr {
            if item.get("draft").and_then(|x| x.as_bool()).unwrap_or(false) {
                continue;
            }
            let prerelease = item.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false);
            if chosen.is_none() {
                chosen = Some(item.clone());
            }
            if !prerelease && stable.is_none() {
                stable = Some(item.clone());
            }
        }
        if chosen.as_ref().map(|c| c.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false)).unwrap_or(false) {
            if let Some(st) = stable {
                chosen = Some(st);
            }
        }
    }
    let mut chosen_tags: Vec<String> = Vec::new();
    if let Some(Value::Array(tarr)) = tags_val {
        for t in tarr {
            let name = s_str(&t, "name");
            if name.is_empty() || !reg("ver_start").is_match(&name) {
                continue;
            }
            if !chosen_tags.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                chosen_tags.push(name);
            }
        }
        chosen_tags.sort_by(|a, b| compare_versions(b, a).cmp(&0));
        chosen_tags.truncate(15);
    }
    res.release_tags = chosen_tags.clone();

    let mut have_release = false;
    if let Some(r) = &chosen {
        have_release = true;
        let tag = s_opt(r, "tag_name");
        res.latest_tag = tag.clone();
        res.latest_version = tag.as_deref().and_then(clean_version);
        res.latest_release_name = s_opt(r, "name");
        res.latest_release_url = s_opt(r, "html_url");
        let mut assets = Vec::new();
        if let Some(arr) = r.get("assets").and_then(|x| x.as_array()) {
            for a in arr {
                let name = s_str(a, "name");
                let url = s_str(a, "browser_download_url");
                if name.is_empty() || url.is_empty() { continue; }
                assets.push(OnlineAsset {
                    name,
                    url,
                    size: a.get("size").and_then(|x| x.as_i64()).unwrap_or(0),
                });
            }
        }
        assets.sort_by_key(|a| (asset_score(&a.name), a.name.clone()));
        let best = pick_best_asset(&assets);
        if let Some(b) = &best {
            res.latest_download_url = Some(b.url.clone());
            res.latest_asset_name = Some(b.name.clone());
        }
        res.assets = assets;
        if let Some(notes_body) = s_opt(r, "body") {
            let label = format!("GitHub Release {} · {repo}", tag.clone().unwrap_or_default());
            probe.doc_excerpts.insert(label, truncate(&notes_body, 1400));
        }
    }
    if !have_release && !chosen_tags.is_empty() {
        res.tags_only = true;
        if let Some(first) = chosen_tags.first() {
            res.latest_tag = Some(first.clone());
            res.latest_version = clean_version(first);
        }
    }

    // 目录树找 logo
    let tree_url = format!("https://api.github.com/repos/{repo}/git/trees/{}?recursive=1", urlenc(&branch));
    if let Some(tree_doc) = gh_get(&client, &tree_url, "application/vnd.github+json", true) {
        if let Some(arr) = tree_doc.get("tree").and_then(|x| x.as_array()) {
            let mut paths = Vec::new();
            for it in arr {
                if s_str(it, "type") == "blob" {
                    let p = s_str(it, "path");
                    if !p.is_empty() {
                        paths.push(p);
                    }
                }
            }
            if let Some(lp) = pick_logo_path(&paths) {
                res.logo_url = Some(format!("https://raw.githubusercontent.com/{repo}/{}/{}", urlenc(&branch), escape_path(&lp)));
                res.logo_path = Some(lp);
                res.logo_source = Some("repo".into());
            }
            if res.readme_chars < 600 {
                let mut doc_paths: Vec<String> = paths.into_iter().filter(|p| reg("docs_md").is_match(p)).collect();
                doc_paths.sort_by_key(|p| p.len());
                for dp in doc_paths.into_iter().take(2) {
                    let url = format!("https://raw.githubusercontent.com/{repo}/{}/{}", urlenc(&branch), escape_path(&dp));
                    if let Some(body) = gh_text(&client, &url, 10000) {
                        if !body.trim().is_empty() {
                            probe.doc_excerpts.insert(format!("GitHub {dp}"), truncate(body.trim(), 2200));
                            res.doc_files += 1;
                        }
                    }
                }
            }
        }
    }
    if res.logo_url.is_none() {
        res.logo_url = res.avatar_url.clone();
        res.logo_source = Some("avatar".into());
    }

    res.ok = true;
    res
}

/// 把在线查询结果补进 AI 生成的 `ServiceDef`（只补空缺，不覆盖已明确写出的内容）。
pub fn apply_to_def(def: &mut ServiceDef, online: &OnlineLookupResult, probe: &ServiceProbeResult) {
    if !online.ok {
        return;
    }
    if def.logo_url.as_deref().unwrap_or("").trim().is_empty() {
        if let Some(l) = &online.logo_url {
            def.logo_url = Some(l.clone());
        }
    }
    let Some(repo) = online.repo.as_deref().filter(|r| !r.trim().is_empty()) else { return };
    let need_update = def.update.as_ref().map(|u| {
        let k = u.kind.as_str();
        k.is_empty() || k.eq_ignore_ascii_case("none") || u.repo.as_deref().unwrap_or("").trim().is_empty()
    }).unwrap_or(true);
    if need_update {
        let mut u = def.update.clone().unwrap_or_default();
        if u.kind.is_empty() || u.kind.eq_ignore_ascii_case("none") {
            u.kind = if online.tags_only {
                "github-tags"
            } else if online.latest_tag.as_deref().unwrap_or("").len() > 0 || !online.release_tags.is_empty() {
                "github-release"
            } else {
                "github-commits"
            }.to_string();
        }
        if u.repo.as_deref().unwrap_or("").trim().is_empty() {
            u.repo = Some(repo.to_string());
        }
        if matches!(u.kind.as_str(), "github-release" | "github-commits" | "github-tags") {
            def.update = Some(u);
        }
    }
    let Some(u) = def.update.as_mut() else { return };
    if u.current_version.as_deref().unwrap_or("").trim().is_empty() {
        if let Some(v) = &probe.version {
            if !v.trim().is_empty() {
                u.current_version = Some(v.clone());
            }
        }
    }
    if !matches!(u.kind.as_str(), "github-release" | "github-commits" | "github-tags") {
        return;
    }
    u.repo = normalize_repo(u.repo.as_deref().unwrap_or("")).or_else(|| Some(repo.to_string()));
    if u.current_type.is_empty() {
        u.current_type = "exe".into();
    }
    let exe = &probe.exe;
    if u.current_type.eq_ignore_ascii_case("exe")
        && u.current_path.as_deref().unwrap_or("").trim().is_empty()
        && exe.to_lowercase().ends_with(".exe")
    {
        u.current_path = Some(exe.clone());
    }
    if u.kind == "github-release" {
        if u.asset_regex.as_deref().unwrap_or("").trim().is_empty() {
            if let Some(an) = &online.latest_asset_name {
                u.asset_regex = Some(format!("^{}$", regex::escape(an)));
            }
        }
        if u.install_type.as_deref().unwrap_or("").trim().is_empty() {
            let an = u.asset_regex.clone().or_else(|| online.latest_asset_name.clone()).unwrap_or_default().to_lowercase();
            u.install_type = Some(if an.ends_with(".zip") {
                "zip"
            } else if an.ends_with(".tar.gz") || an.ends_with(".tgz") {
                "targz"
            } else {
                "file"
            }.into());
        }
        if u.install_type.as_deref() == Some("file") {
            if u.to_path.as_deref().unwrap_or("").trim().is_empty() && exe.to_lowercase().ends_with(".exe") {
                u.to_path = Some(exe.clone());
            }
        } else if matches!(u.install_type.as_deref(), Some("zip") | Some("targz")) {
            if u.to_dir.as_deref().unwrap_or("").trim().is_empty() && !probe.cwd.is_empty() {
                u.to_dir = Some(probe.cwd.clone());
            }
        }
    }
}

/// 在线查询构造描述文本（给 AI prompt 用）。
pub fn online_summary_json(online: &OnlineLookupResult) -> Value {
    json!({
        "repo": online.repo,
        "repoUrl": online.repo_url,
        "description": online.description,
        "homepage": online.homepage,
        "defaultBranch": online.default_branch,
        "stars": online.stars,
        "forks": online.forks,
        "latestTag": online.latest_tag,
        "latestVersion": online.latest_version,
        "tagsOnly": online.tags_only,
        "latestAssetName": online.latest_asset_name,
        "latestDownloadUrl": online.latest_download_url,
        "assets": online.assets.iter().take(12).map(|a| json!({"name": a.name, "size": a.size})).collect::<Vec<_>>(),
        "releaseTags": online.release_tags.iter().take(15).collect::<Vec<_>>(),
        "logoUrl": online.logo_url,
        "logoSource": online.logo_source,
        "readmeChars": online.readme_chars,
    })
}

#[allow(dead_code)]
fn _unused_path(_: PathBuf) {}

