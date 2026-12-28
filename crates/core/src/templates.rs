//! 服务模板（Schema）与模板图标从 GitHub 远端拉取/刷新。
//!
//! Release 压缩包不再内置 `config/schemas/*.json`：
//! - 新用户首次启动且本地没有任何模板时，自动从 GitHub 仓库 `config/schemas/` 拉取模板与图标；
//! - 之后可在模板选择器、设置页「配置文件」或「网络与启动」手动刷新；
//! - 拉取走的统一 `HttpClient`，开启 GitHub 镜像站后会优先走镜像；
//! - 用户自建模板（不在远端 index 列表里的）不会被删除或覆盖。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::http::HttpClient;
use crate::logos::LogoService;
use crate::models::AppSettings;
use crate::paths::AppPaths;

pub const SELF_REPO: &str = "zkfpk6/AILancher";
pub const SELF_BRANCH: &str = "main";
pub const INDEX_URL: &str = "https://raw.githubusercontent.com/zkfpk6/AILancher/main/config/schemas/index.json";

#[derive(Debug, Clone, Default)]
pub struct TemplateSyncSummary {
    pub templates: usize,
    pub updated: usize,
    pub logos_ok: usize,
    pub logo_errors: Vec<String>,
    pub errors: Vec<String>,
}

impl TemplateSyncSummary {
    pub fn describe(&self) -> String {
        let mut s = crate::tf!(
            "已同步 {} 个模板（更新 {} 个），图标 {} 个成功",
            self.templates,
            self.updated,
            self.logos_ok
        );
        if !self.logo_errors.is_empty() {
            s.push_str(&crate::tf!("；{} 个图标拉取失败", self.logo_errors.len()));
        }
        if !self.errors.is_empty() {
            s.push_str(&crate::tf!("；{} 个模板失败", self.errors.len()));
        }
        s
    }
}

fn valid_schema_file_name(name: &str) -> bool {
    let n = name.trim();
    if !n.ends_with(".json") || n.len() <= 5 || n.len() > 80 {
        return false;
    }
    if n.eq_ignore_ascii_case("index.json") || n.contains('/') || n.contains('\\') || n.contains("..") {
        return false;
    }
    n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn parse_index_names(body: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(&crate::config::sanitize_json(body)).ok()?;
    let arr = if let Some(a) = v.get("schemas").and_then(|x| x.as_array()) {
        a.clone()
    } else if let Some(a) = v.as_array() {
        a.clone()
    } else {
        return None;
    };
    let mut names = Vec::new();
    for item in arr {
        let name = if let Some(s) = item.as_str() {
            s.to_string()
        } else if let Some(s) = item.get("name").and_then(|x| x.as_str()) {
            s.to_string()
        } else {
            continue;
        };
        let name = name.trim();
        if valid_schema_file_name(name) && !names.iter().any(|x: &String| x.eq_ignore_ascii_case(name)) {
            names.push(name.to_string());
        }
    }
    if names.is_empty() { None } else { Some(names) }
}

fn parse_contents_api_names(body: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(&crate::config::sanitize_json(body)).ok()?;
    let arr = v.as_array()?;
    let mut names = Vec::new();
    for item in arr {
        let name = item.get("name").and_then(|x| x.as_str()).unwrap_or("").trim();
        let ty = item.get("type").and_then(|x| x.as_str()).unwrap_or("file");
        if ty == "file" && valid_schema_file_name(name) && !names.iter().any(|x: &String| x.eq_ignore_ascii_case(name)) {
            names.push(name.to_string());
        }
    }
    if names.is_empty() { None } else { Some(names) }
}

/// 列出远端模板文件名：优先读仓库内 `config/schemas/index.json`（省 API 限额），
/// 失败时回退 GitHub Contents API。
fn list_remote_schema_names(client: &HttpClient) -> Result<Vec<String>, String> {
    let idx = client.get(INDEX_URL, 20_000)?;
    if idx.ok() {
        if let Some(names) = parse_index_names(&idx.text()) {
            return Ok(names);
        }
    }
    let idx_err = format!("index.json HTTP {}", idx.status);
    let api_url = format!(
        "https://api.github.com/repos/{SELF_REPO}/contents/config/schemas?ref={SELF_BRANCH}"
    );
    let resp = client
        .github(&api_url, "application/vnd.github+json", 25_000)
        .map_err(|e| crate::tf!("读取模板目录失败（{idx_err}；Contents API：{e}）", idx_err = idx_err, e = e))?;
    if !resp.ok() {
        return Err(crate::tf!(
            "读取模板目录失败（{idx_err}；Contents API HTTP {}）",
            resp.status
        ));
    }
    parse_contents_api_names(&resp.text())
        .ok_or_else(|| crate::tf!("远端模板目录为空或格式不正确（{idx_err}）", idx_err = idx_err))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).or_else(|_| -> Result<(), std::io::Error> {
        fs::write(path, bytes)?;
        let _ = fs::remove_file(&tmp);
        Ok(())
    }).map_err(|e| e.to_string())
}

/// 从 GitHub 拉取/刷新全部模板，并下载模板图标到 `config/schemas/icons/`。
pub fn sync_from_github(
    paths: &AppPaths,
    settings: &AppSettings,
    force_icons: bool,
) -> Result<TemplateSyncSummary, String> {
    sync_from_github_with_progress(paths, settings, force_icons, &|_, _, _| {})
}

/// 带进度的模板同步：`progress(done, total, stage)`；total 为 0 表示仍在读取清单、总数未知。
pub fn sync_from_github_with_progress(
    paths: &AppPaths,
    settings: &AppSettings,
    force_icons: bool,
    progress: &(dyn Fn(usize, usize, &str) + Sync),
) -> Result<TemplateSyncSummary, String> {
    progress(0, 0, crate::i18n::tr("正在读取远端模板清单…"));
    let client = HttpClient::new(settings);
    let names = list_remote_schema_names(&client)?;
    let dir = paths.schemas_dir();
    fs::create_dir_all(&dir).map_err(|e| crate::tf!("创建模板目录失败：{e}"))?;

    let mut summary = TemplateSyncSummary::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let total = names.len() + 1;
    let mut done = 0usize;
    for name in names {
        let raw_url = format!(
            "https://raw.githubusercontent.com/{SELF_REPO}/{SELF_BRANCH}/config/schemas/{name}"
        );
        let resp = match client.get(&raw_url, 25_000) {
            Ok(r) => r,
            Err(e) => {
                summary.errors.push(format!("{name}: {e}"));
                done += 1;
                progress(done, total, &crate::tf!("正在拉取模板：{}", name));
                continue;
            }
        };
        if !resp.ok() {
            summary.errors.push(format!("{name}: HTTP {}", resp.status));
            done += 1;
            progress(done, total, &crate::tf!("正在拉取模板：{}", name));
            continue;
        }
        let text = resp.text();
        let Some(def) = crate::schemas::parse_schema_text(&text) else {
            summary.errors.push(format!("{name}: 模板 JSON 格式无效"));
            done += 1;
            progress(done, total, &crate::tf!("正在拉取模板：{}", name));
            continue;
        };
        let target = dir.join(&name);
        let old = fs::read_to_string(&target).unwrap_or_default();
        if old != text {
            if let Err(e) = write_atomic(&target, text.as_bytes()) {
                summary.errors.push(format!("{name}: 写入失败 {e}"));
                done += 1;
                progress(done, total, &crate::tf!("正在拉取模板：{}", name));
                continue;
            }
            summary.updated += 1;
        }
        seen.insert(def.id.to_lowercase());
        summary.templates += 1;
        done += 1;
        progress(done, total, &crate::tf!("正在拉取模板：{}", name));
    }
    if summary.templates == 0 && !summary.errors.is_empty() {
        return Err(crate::tf!("拉取模板失败：{}", summary.errors[0]));
    }

    // 模板已落盘后再拉图标；图标缓存与模板同目录树（config/schemas/icons/）。
    let all_total = total + summary.templates;
    let logo_svc = Arc::new(LogoService::new(&paths.logos_dir()));
    for schema in crate::schemas::load_schemas(paths) {
        if !seen.contains(&schema.id.to_lowercase()) {
            continue;
        }
        done += 1;
        progress(done, all_total, &crate::tf!("正在拉取图标：{}", schema.name));
        let info = logo_svc.fetch_one(&schema, None, settings, force_icons);
        if info.data_url.is_some() {
            summary.logos_ok += 1;
        } else {
            summary.logo_errors.push(format!(
                "{}: {}",
                schema.id,
                info.error.unwrap_or_else(|| crate::i18n::tr("未获取到图标").to_string())
            ));
        }
    }
    progress(all_total, all_total, crate::i18n::tr("模板与图标同步完成"));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_and_rejects_path_traversal() {
        let names = parse_index_names(r#"{"schemas":["alma.json","../evil.json","index.json","a/b.json"]}"#).unwrap();
        assert_eq!(names, vec!["alma.json".to_string()]);
        let api = parse_contents_api_names(r#"[{"name":"alma.json","type":"file"},{"name":"sub","type":"dir"}]"#).unwrap();
        assert_eq!(api, vec!["alma.json".to_string()]);
    }

    #[test]
    fn repo_manifest_lists_existing_templates() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let index = std::fs::read_to_string(root.join("config").join("schemas").join("index.json")).unwrap();
        let names = parse_index_names(&index).unwrap();
        assert!(names.len() >= 8, "仓库模板索引至少包含 8 个模板");
        for n in names {
            assert!(root.join("config").join("schemas").join(&n).is_file(), "缺少模板文件 {n}");
        }
    }
}