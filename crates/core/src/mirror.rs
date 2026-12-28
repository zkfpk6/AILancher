//! GitHub 镜像站配置、URL 改写与镜像连通性测试。
//!
//! - 总开关在 `data/settings.json` 的 `githubMirrorEnabled`（默认 `false`）。
//! - 镜像站列表在 `config/github-mirrors.json`，可直接追加 `mirrors` 数组条目：
//!   `{"name":"gh-proxy.org","prefix":"https://gh-proxy.org/","enabled":true}`。
//! - `prefix` 默认按「前缀 + 完整原始 GitHub URL」拼接（gh-proxy 类镜像）；
//!   若需要查询参数型镜像，可在 prefix 中写 `{url}` 占位符，例如
//!   `https://mirror.example/proxy?url={url}`。
//! - 启用后所有 GitHub URL（github.com / api.github.com / raw.githubusercontent.com /
//!   avatars.githubusercontent.com 等）都按配置顺序优先尝试镜像，失败自动回退到下一个镜像与直连。
//! - 为避免把 GitHub Token 泄露给第三方镜像，走镜像时不会附带 Authorization 请求头；
//!   只有直连 `api.github.com` 时才发送 Token。

use std::fs;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::http::HttpClient;
use crate::models::AppSettings;
use crate::paths::AppPaths;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GithubMirror {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for GithubMirror {
    fn default() -> Self {
        Self { name: String::new(), prefix: String::new(), enabled: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GithubMirrorConfig {
    #[serde(default)]
    pub mirrors: Vec<GithubMirror>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ConfigRepr {
    Object { #[serde(default)] mirrors: Vec<GithubMirror> },
    List(Vec<GithubMirror>),
}

/// 首次生成配置时写入的默认镜像列表（均为前缀型，可按需追加/停用）。
pub fn default_mirrors() -> Vec<GithubMirror> {
    vec![
        GithubMirror { name: "gh-proxy.org".into(), prefix: "https://gh-proxy.org/".into(), enabled: true },
        GithubMirror { name: "gh.monlor.com".into(), prefix: "https://gh.monlor.com/".into(), enabled: true },
        GithubMirror { name: "ghproxy.net".into(), prefix: "https://ghproxy.net/".into(), enabled: true },
        GithubMirror { name: "gh-proxy.com".into(), prefix: "https://gh-proxy.com/".into(), enabled: true },
    ]
}

fn sanitize_prefix(raw: &str) -> Option<String> {
    let p = raw.trim();
    if p.is_empty() {
        return None;
    }
    let lower = p.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    if p.contains("{url}") {
        return Some(p.to_string());
    }
    let mut out = p.to_string();
    if !out.ends_with('/') {
        out.push('/');
    }
    Some(out)
}

fn sanitize_mirror(mut m: GithubMirror) -> Option<GithubMirror> {
    let prefix = sanitize_prefix(&m.prefix)?;
    m.prefix = prefix;
    if m.name.trim().is_empty() {
        m.name = host_label(&m.prefix);
    } else {
        m.name = m.name.trim().to_string();
    }
    Some(m)
}

fn host_label(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    rest.split(['/', '?']).next().unwrap_or(url).to_string()
}

fn sanitize_config(cfg: GithubMirrorConfig) -> GithubMirrorConfig {
    let mut out: Vec<GithubMirror> = Vec::new();
    for m in cfg.mirrors {
        if let Some(m) = sanitize_mirror(m) {
            if !out.iter().any(|x| x.prefix.eq_ignore_ascii_case(&m.prefix)) {
                out.push(m);
            }
        }
    }
    GithubMirrorConfig { mirrors: out }
}

/// 读取 `config/github-mirrors.json`；文件不存在时写入默认镜像列表。
/// JSON 解析失败时返回空列表（不静默覆盖用户的配置文件）。
pub fn load_config(paths: &AppPaths) -> GithubMirrorConfig {
    let file = paths.github_mirrors_file();
    if !file.is_file() {
        let cfg = GithubMirrorConfig { mirrors: default_mirrors() };
        if let Some(parent) = file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(&cfg) {
            let _ = fs::write(&file, text.as_bytes());
        }
        return sanitize_config(cfg);
    }
    let Ok(raw) = fs::read_to_string(&file) else {
        return GithubMirrorConfig::default();
    };
    let clean = crate::config::sanitize_json(&raw);
    let parsed: Option<GithubMirrorConfig> = if clean.trim_start().starts_with('[') {
        serde_json::from_str::<Vec<GithubMirror>>(&clean).ok().map(|mirrors| GithubMirrorConfig { mirrors })
    } else {
        match serde_json::from_str::<ConfigRepr>(&clean) {
            Ok(ConfigRepr::Object { mirrors }) => Some(GithubMirrorConfig { mirrors }),
            Ok(ConfigRepr::List(mirrors)) => Some(GithubMirrorConfig { mirrors }),
            Err(_) => None,
        }
    };
    sanitize_config(parsed.unwrap_or_default())
}

/// 判断是否是 GitHub 官方域名下的 URL（避免对已改写的镜像 URL 二次改写）。
pub fn is_github_url(url: &str) -> bool {
    let Some(rest) = url.split("://").nth(1) else {
        return false;
    };
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    let host = if let Some(h) = hostport.strip_prefix('[') {
        h.split(']').next().unwrap_or("").to_lowercase()
    } else {
        hostport.split(':').next().unwrap_or("").to_lowercase()
    };
    let github_com = host == "github.com" || host.ends_with(".github.com");
    let githubusercontent = host == "githubusercontent.com" || host.ends_with(".githubusercontent.com");
    github_com || githubusercontent
}

/// 把原始 URL 拼到镜像前缀上；支持 `{url}` 占位符。
pub fn rewrite_url(prefix: &str, original: &str) -> String {
    let p = prefix.trim();
    if p.contains("{url}") {
        return p.replace("{url}", original);
    }
    let base = if p.ends_with('/') { p.to_string() } else { format!("{p}/") };
    format!("{base}{original}")
}

/// 返回本次请求应依次尝试的 URL：启用的镜像（按 JSON 顺序）+ 原 URL 直连兜底。
pub fn candidates(enabled: bool, cfg: &GithubMirrorConfig, url: &str) -> Vec<String> {
    if !enabled || !is_github_url(url) {
        return vec![url.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    for m in cfg.mirrors.iter().filter(|m| m.enabled) {
        let candidate = rewrite_url(&m.prefix, url);
        if !out.iter().any(|x| x == &candidate) {
            out.push(candidate);
        }
    }
    if !out.iter().any(|x| x == url) {
        out.push(url.to_string());
    }
    out
}

/// 逐个测试配置中的镜像站（不受总开关影响；总开关关闭时也可点「测试镜像」）。
/// 返回 `(是否至少有一个镜像可用, 多行结果)`。
pub fn test_mirrors(settings: &AppSettings) -> (bool, String) {
    let active: Vec<&GithubMirror> = settings.github_mirrors.mirrors.iter().filter(|m| m.enabled).collect();
    if active.is_empty() {
        return (false, crate::i18n::tr("镜像配置里没有启用的镜像站，请检查 config/github-mirrors.json").to_string());
    }
    // 小文件、真实存在：使用仓库内的模板索引作为探测目标。
    let target = "https://raw.githubusercontent.com/zkfpk6/AILancher/main/config/release-notes.json";
    let client = HttpClient::new(settings);
    let mut ok_any = false;
    let mut lines: Vec<String> = Vec::new();
    for m in active {
        let url = rewrite_url(&m.prefix, target);
        let started = Instant::now();
        match client.get_raw(&url, 12_000) {
            Ok(resp) => {
                let ms = started.elapsed().as_millis();
                let body_ok = resp.ok() && resp.body.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{');
                if body_ok {
                    ok_any = true;
                    let kb = resp.body.len() as f64 / 1024.0;
                    lines.push(crate::tf!("✓ {} · {} ms · {} KB", m.name, ms, if kb >= 10.0 { format!("{kb:.0}") } else { format!("{kb:.1}") }));
                } else {
                    lines.push(crate::tf!("✗ {} · HTTP {}（返回内容不是有效 JSON）", m.name, resp.status));
                }
            }
            Err(e) => lines.push(crate::tf!("✗ {} · {}", m.name, e)),
        }
    }
    (ok_any, lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_default_is_written_and_then_reloaded() {
        let dir = std::env::temp_dir().join(format!("ail-mirror-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = AppPaths::with_dir(&dir);
        let cfg = load_config(&paths);
        assert!(!cfg.mirrors.is_empty());
        assert!(paths.github_mirrors_file().is_file(), "默认配置应落盘");
        // 追加一个新镜像后能原样读取
        let text = fs::read_to_string(paths.github_mirrors_file()).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        v["mirrors"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "custom",
            "prefix": "https://mirror.example/proxy/"
        }));
        fs::write(paths.github_mirrors_file(), serde_json::to_string_pretty(&v).unwrap()).unwrap();
        let cfg2 = load_config(&paths);
        assert!(cfg2.mirrors.iter().any(|m| m.name == "custom" && m.prefix == "https://mirror.example/proxy/"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_mirror_fallback_and_strips_token() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let a1 = listener1.local_addr().unwrap();
        let h1 = std::thread::spawn(move || {
            let (mut s, _) = listener1.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let a2 = listener2.local_addr().unwrap();
        let h2 = std::thread::spawn(move || {
            let (mut s, _) = listener2.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let body = b"{\"ok\":true}";
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(body);
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let mut settings = AppSettings::default();
        settings.github_mirror_enabled = true;
        settings.github_token = Some("secret-token".into());
        settings.github_mirrors = GithubMirrorConfig {
            mirrors: vec![
                GithubMirror { name: "bad".into(), prefix: format!("http://{a1}/"), enabled: true },
                GithubMirror { name: "good".into(), prefix: format!("http://{a2}/"), enabled: true },
            ],
        };
        let client = HttpClient::new(&settings);
        let r = client.github("https://api.github.com/repos/a/b", "application/vnd.github+json", 5000).unwrap();
        assert!(r.ok());
        assert!(String::from_utf8_lossy(&r.body).contains("ok"));
        let req1 = h1.join().unwrap();
        let req2 = h2.join().unwrap();
        assert!(req1.starts_with("GET /https://api.github.com/repos/a/b"), "{req1}");
        assert!(req2.starts_with("GET /https://api.github.com/repos/a/b"), "{req2}");
        // 两个镜像都不应收到 GitHub Token
        assert!(!req1.to_lowercase().contains("authorization"), "{req1}");
        assert!(!req2.to_lowercase().contains("authorization"), "{req2}");
    }

    #[test]
    fn github_hosts_cover_api_raw_avatars_and_objects() {
        assert!(is_github_url("https://github.com/a/b"));
        assert!(is_github_url("https://api.github.com/repos/a/b"));
        assert!(is_github_url("https://raw.githubusercontent.com/a/b/main/x"));
        assert!(is_github_url("https://avatars.githubusercontent.com/u/1?size=160"));
        assert!(is_github_url("https://objects.githubusercontent.com/x"));
        assert!(!is_github_url("https://updates.alma.now/latest.yml"));
        assert!(!is_github_url("https://gh-proxy.org/https://github.com/a/b"));
    }

    #[test]
    fn rewrites_only_github_urls_and_keeps_direct_fallback() {
        let cfg = GithubMirrorConfig {
            mirrors: vec![
                GithubMirror { name: "a".into(), prefix: "https://a.example/".into(), enabled: true },
                GithubMirror { name: "off".into(), prefix: "https://off.example/?u={url}".into(), enabled: false },
                GithubMirror { name: "b".into(), prefix: "https://b.example/{url}".into(), enabled: true },
            ],
        };
        let u = "https://github.com/a/b/releases/download/v1/x.zip";
        let c = candidates(true, &cfg, u);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0], format!("https://a.example/{u}"));
        assert_eq!(c[1], format!("https://b.example/{u}"));
        assert_eq!(c[2], u);
        // 关闭总开关：完全不改写
        assert_eq!(candidates(false, &cfg, u), vec![u.to_string()]);
        // 非 GitHub 域名不改写
        assert_eq!(candidates(true, &cfg, "https://updates.alma.now/latest.yml"), vec!["https://updates.alma.now/latest.yml".to_string()]);
        assert_eq!(candidates(true, &cfg, "https://raw.githubusercontent.com/a/b/main/x"), vec![
            "https://a.example/https://raw.githubusercontent.com/a/b/main/x".to_string(),
            "https://b.example/https://raw.githubusercontent.com/a/b/main/x".to_string(),
            "https://raw.githubusercontent.com/a/b/main/x".to_string(),
        ]);
        // 已经是镜像 URL 时不再二次改写
        assert_eq!(candidates(true, &cfg, &c[0]), vec![c[0].clone()]);
    }
}