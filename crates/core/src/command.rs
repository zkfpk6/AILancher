//! 把「字段定义 + 用户覆盖 + 模板固定参数」合成一条可执行命令（对应现役 `CommandBuilder.cs`）。
//!
//! 字段的 `arg` 有两种写法：
//! - `--port` 追加型：在命令行末尾追加 `--port 3000`（`sep == "="` 时追加 `--port=3000`）；
//! - `{python}` 占位型：把模板 args 里出现的 `{python}` 替换成字段值，不额外追加参数。
//!
//! `env` 支持用分号写多个变量名（如 `PORT;PANSOU_PORT`），会同时设置为同一个值。

use std::collections::BTreeMap;

use crate::models::{ServiceDef, ServiceOverride};

#[derive(Debug, Clone, Default)]
pub struct BuiltCommand {
    pub exe: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub shell: bool,
}

impl BuiltCommand {
    /// 给界面看的完整命令行。
    pub fn display(&self) -> String {
        let mut parts = Vec::with_capacity(self.args.len() + 1);
        parts.push(quote(&self.exe));
        for a in &self.args {
            parts.push(quote(a));
        }
        parts.join(" ")
    }
}

fn quote(s: &str) -> String {
    if s.is_empty() {
        "\"\"".to_string()
    } else if s.contains(' ') || s.contains('"') {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

pub fn build(def: &ServiceDef, ov: Option<&ServiceOverride>) -> BuiltCommand {
    let main = def.processes.first().cloned().unwrap_or_default();
    let mut cmd = BuiltCommand {
        exe: expand_env_vars(main.exe.trim().trim_matches('"')),
        args: main.args.clone(),
        env: main.env.clone(),
        cwd: main.cwd.clone().or_else(|| def.cwd.clone()),
        shell: main.shell,
    };
    if let Some(cwd) = cmd.cwd.as_mut() {
        *cwd = expand_env_vars(cwd.trim().trim_matches('"'));
    }

    // 占位型字段：只登记替换值
    let mut placeholders: Vec<(String, String)> = Vec::new();

    for f in &def.fields {
        let value: Option<&String> = match ov.and_then(|o| o.fields.get(&f.key)) {
            Some(Some(v)) => Some(v),
            _ => f.default.as_ref(),
        };

        if let Some(arg) = f.arg.as_deref() {
            if arg.starts_with('{') && arg.ends_with('}') && arg.len() > 2 {
                let mut pv = value.cloned().unwrap_or_default();
                if f.kind == "path" || f.kind == "folder" {
                    pv = expand_env_vars(pv.trim());
                }
                placeholders.push((arg[1..arg.len() - 1].to_string(), pv));
                continue;
            }
        }

        let Some(value) = value else { continue };
        if value.trim().is_empty() {
            continue;
        }

        if f.kind.eq_ignore_ascii_case("bool") {
            let Ok(mut enabled) = value.trim().parse::<bool>() else {
                continue;
            };
            if f.invert {
                enabled = !enabled;
            }
            if let Some(arg) = f.arg.as_deref().filter(|a| !a.is_empty()) {
                if f.flag_only {
                    if enabled {
                        cmd.args.push(arg.to_string());
                    } else if let Some(fa) = f.arg_false.as_deref().filter(|a| !a.is_empty()) {
                        cmd.args.push(fa.to_string());
                    }
                } else {
                    cmd.args.push(arg.to_string());
                    cmd.args.push(enabled.to_string());
                }
            }
            if let Some(env) = f.env.as_deref().filter(|e| !e.is_empty()) {
                for name in split_names(env) {
                    cmd.env.insert(name.to_string(), enabled.to_string());
                }
            }
            continue;
        }

        let mut v = value.trim().to_string();
        if f.kind == "path" || f.kind == "folder" {
            v = expand_env_vars(&v);
        }

        if let Some(arg) = f.arg.as_deref().filter(|a| !a.is_empty()) {
            if f.multi {
                let parts: Vec<String> = v
                    .split([' ', '\t', ',', ';', '\r', '\n'])
                    .map(|p| p.trim_matches('"').trim_matches('\'').trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect();
                if f.repeat_arg {
                    if parts.is_empty() {
                        cmd.args.push(arg.to_string());
                        cmd.args.push(v.clone());
                    } else {
                        for p in parts {
                            cmd.args.push(arg.to_string());
                            cmd.args.push(p);
                        }
                    }
                } else {
                    cmd.args.push(arg.to_string());
                    if parts.is_empty() {
                        cmd.args.push(v.clone());
                    } else {
                        cmd.args.extend(parts);
                    }
                }
            } else if f.sep.as_deref() == Some("=") {
                cmd.args.push(format!("{arg}={v}"));
            } else {
                cmd.args.push(arg.to_string());
                cmd.args.push(v.clone());
            }
        }

        if let Some(env) = f.env.as_deref().filter(|e| !e.is_empty()) {
            for name in split_names(env) {
                cmd.env.insert(name.to_string(), v.clone());
            }
        }
    }

    // 占位替换（占位字段留空时不留下空参数；也清理 `--flag={空}` 留下的 `--flag=`）
    if !placeholders.is_empty() {
        cmd.args = cmd
            .args
            .iter()
            .map(|a| apply_placeholders(a, &placeholders))
            .filter(|a| !(a.is_empty() || (a.starts_with('-') && a.ends_with('='))))
            .collect();
        if let Some(cwd) = cmd.cwd.clone() {
            cmd.cwd = Some(apply_placeholders(&cwd, &placeholders));
        }
        let keys: Vec<String> = cmd.env.keys().cloned().collect();
        for k in keys {
            if let Some(v) = cmd.env.get(&k).cloned() {
                cmd.env.insert(k, apply_placeholders(&v, &placeholders));
            }
        }
    }

    if let Some(ov) = ov {
        cmd.args.extend(ov.extra_args.iter().cloned());
        for (k, v) in &ov.extra_env {
            cmd.env.insert(k.clone(), v.clone());
        }
    }

    cmd
}

/// 附加进程（如 PanSou 的网关）：参数取模板原样，不做字段替换；
/// 若 Web 配置指定该进程接收端口环境变量（portProcess + portEnv），则用当前端口覆盖。
pub fn build_secondary(def: &ServiceDef, index: usize, ov: Option<&ServiceOverride>) -> BuiltCommand {
    let p = def.processes.get(index).cloned().unwrap_or_default();
    let mut env = p.env;
    if let Some(acc) = def.web_access.as_ref() {
        if acc.port_process == Some(index) {
            if let Some(env_name) = acc.port_env.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let port = crate::web::port_value(def, ov);
                if !port.is_empty() {
                    env.insert(env_name.to_string(), port.clone());
                    // PanSou 网关实际读取 GATEWAY_LISTEN（:8080 形式）与 PANSOU_BACKEND；
                    // 同时写 PORT 兼容只读 PORT 的旧版网关。普通服务不额外注入这些变量。
                    let is_pansou = def.id.eq_ignore_ascii_case("pansou")
                        || def.schema.as_deref().map(|s| s.eq_ignore_ascii_case("pansou")).unwrap_or(false);
                    if is_pansou {
                        env.insert("GATEWAY_LISTEN".to_string(), format!(":{port}"));
                        let bp = crate::web::field_value(def, ov, "backendPort")
                            .unwrap_or_else(|| "8888".into());
                        env.insert("PANSOU_BACKEND".to_string(), format!("http://127.0.0.1:{bp}"));
                    }
                }
            }
        }
    }
    BuiltCommand {
        exe: expand_env_vars(p.exe.trim().trim_matches('"')),
        args: p.args,
        env,
        cwd: p.cwd.map(|c| expand_env_vars(c.trim().trim_matches('"'))).or_else(|| def.cwd.clone()),
        shell: p.shell,
    }
}

fn split_names(env: &str) -> impl Iterator<Item = &str> {
    env.split(';').map(str::trim).filter(|s| !s.is_empty())
}

/// 展开 `%VAR%` 形式的环境变量；未定义时保留原样。
pub fn expand_env_vars(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '%') {
                let name: String = chars[i + 1..end].iter().collect();
                if !name.is_empty() {
                    match std::env::var(&name) {
                        Ok(v) => out.push_str(&v),
                        Err(_) => {
                            out.push('%');
                            out.push_str(&name);
                            out.push('%');
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 统一 Windows 本地路径显示：展开 `%ENV%`，去掉误输入的首尾引号，并把 `/` 规整为 `\`。
/// 仅用于本地文件/目录路径，不要传给 URL。
pub fn normalize_win_path(input: &str) -> String {
    let expanded = expand_env_vars(input.trim());
    expanded.trim().trim_matches('"').trim().replace('/', "\\")
}

/// 在资源管理器地址栏/定位文件时使用：路径按分隔符插入零宽空格，长路径可以自然换行而不被截断。
pub fn breakable_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for ch in path.chars() {
        out.push(ch);
        if ch == '\\' || ch == '/' {
            out.push('\u{200B}');
        }
    }
    out
}

fn apply_placeholders(input: &str, map: &[(String, String)]) -> String {
    if !input.contains('{') {
        return input.to_string();
    }
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '}') {
                let key: String = chars[i + 1..end].iter().collect();
                if let Some((_, v)) = map.iter().find(|(k, _)| k.eq_ignore_ascii_case(&key)) {
                    out.push_str(v);
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_forward_slashes_and_quotes() {
        assert_eq!(normalize_win_path("E:/basalt/configs/123.json"), r"E:\basalt\configs\123.json");
        assert_eq!(normalize_win_path("  \"E:\\basalt\\configs\\qwen.json\"  "), r"E:\basalt\configs\qwen.json");
    }

    #[test]
    fn breakable_path_keeps_separators() {
        let b = breakable_path(r"E:\basalt\configs\123.json");
        assert!(b.contains("\\\u{200B}"));
        assert_eq!(b.replace('\u{200B}', ""), r"E:\basalt\configs\123.json");
    }
}
