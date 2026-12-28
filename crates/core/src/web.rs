//! Web 服务的统一「地址 + 端口」抽象。
//!
//! 支持 Web 的服务（含 Basalt）把地址与端口从各配置文件 / 参数表中抽出来，放到启动参数最上方；
//! 实例的「网页地址」不再允许手工编辑，而是由这里根据地址 + 端口自动计算。

use std::fs;
use std::path::PathBuf;

use serde_json::Value;

use crate::models::{ServiceDef, ServiceOverride};

/// 读取字段当前生效值：用户覆盖（非空）→ 字段默认值。
pub fn field_value(def: &ServiceDef, ov: Option<&ServiceOverride>, key: &str) -> Option<String> {
    if let Some(v) = ov
        .and_then(|o| o.fields.get(key))
        .and_then(|x| x.as_ref())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return Some(v.to_string());
    }
    def.fields
        .iter()
        .find(|f| f.key.eq_ignore_ascii_case(key))
        .and_then(|f| f.default.as_deref())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 不跳过空字符串的原始字段值（读取配置文件路径时必须用它）。
pub fn raw_field_value(def: &ServiceDef, ov: Option<&ServiceOverride>, key: &str) -> String {
    if let Some(v) = ov.and_then(|o| o.fields.get(key)).and_then(|x| x.as_ref()) {
        return v.clone();
    }
    def.fields
        .iter()
        .find(|f| f.key.eq_ignore_ascii_case(key))
        .and_then(|f| f.default.clone())
        .unwrap_or_default()
}

pub fn host_value(def: &ServiceDef, ov: Option<&ServiceOverride>) -> String {
    let Some(acc) = def.web_access.as_ref() else {
        return "127.0.0.1".into();
    };
    if let Some(k) = acc.host_field.as_deref() {
        if let Some(v) = field_value(def, ov, k) {
            return v;
        }
    }
    acc.host_default.clone().unwrap_or_else(|| "127.0.0.1".into())
}

pub fn port_value(def: &ServiceDef, ov: Option<&ServiceOverride>) -> String {
    let Some(acc) = def.web_access.as_ref() else {
        return String::new();
    };
    if let Some(k) = acc.port_field.as_deref() {
        if let Some(v) = field_value(def, ov, k) {
            return v;
        }
    }
    acc.port_default.clone().unwrap_or_default()
}

/// 监听 0.0.0.0 / :: 时，本机打开用回环地址。
pub fn reachable_host(host: &str) -> &str {
    let h = host.trim();
    if h.is_empty() || h == "0.0.0.0" || h == "::" || h == "[::]" {
        "127.0.0.1"
    } else {
        h
    }
}

pub fn effective_url(def: &ServiceDef, ov: Option<&ServiceOverride>) -> Option<String> {
    let Some(acc) = def.web_access.as_ref() else {
        return def.web.clone();
    };
    let scheme = acc
        .scheme
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http");
    let host = reachable_host(&host_value(def, ov)).to_string();
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host
    };
    let port = port_value(def, ov);
    if port.is_empty() {
        Some(format!("{scheme}://{host}"))
    } else {
        Some(format!("{scheme}://{host}:{port}"))
    }
}

/// 加载服务定义后同步：计算只读网页地址，并让状态检测端口跟随 Web 端口。
pub fn sync_def(def: &mut ServiceDef, ov: Option<&ServiceOverride>) {
    let Some(acc) = def.web_access.clone() else {
        return;
    };
    def.web = effective_url(def, ov);
    if acc.port_is_status.unwrap_or(true) {
        if let Ok(port) = port_value(def, ov).parse::<i32>() {
            if (1..=65535).contains(&port) {
                if let Some(st) = def.status.as_mut() {
                    if st.kind == "port" {
                        st.port = port;
                    }
                }
            }
        }
    }
}

fn set_json_path(root: &mut Value, dotted: &str, val: Value) {
    let parts: Vec<&str> = dotted.split('.').filter(|s| !s.trim().is_empty()).collect();
    if parts.is_empty() {
        return;
    }
    let mut cur = root;
    for (i, p) in parts.iter().enumerate() {
        if !cur.is_object() {
            *cur = Value::Object(serde_json::Map::new());
        }
        let obj = cur.as_object_mut().unwrap();
        if i + 1 == parts.len() {
            obj.insert((*p).to_string(), val);
            return;
        }
        cur = obj.entry((*p).to_string()).or_insert_with(|| Value::Object(serde_json::Map::new()));
    }
}

/// 把基於配置文件的 Web 服务（如 Basalt）的地址/端口写入当前生效的引擎配置文件。
pub fn apply_config(def: &ServiceDef, ov: Option<&ServiceOverride>) -> Result<(), String> {
    let Some(acc) = def.web_access.as_ref() else {
        return Ok(());
    };
    let (Some(cfg_field), Some(host_path), Some(port_path)) = (
        acc.config_field.as_deref().filter(|s| !s.trim().is_empty()),
        acc.host_path.as_deref().filter(|s| !s.trim().is_empty()),
        acc.port_path.as_deref().filter(|s| !s.trim().is_empty()),
    ) else {
        return Ok(());
    };
    let raw = raw_field_value(def, ov, cfg_field);
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let path = PathBuf::from(crate::command::expand_env_vars(raw));
    if !path.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&path).map_err(|e| crate::tf!("读取配置失败：{e}"))?;
    let cleaned = crate::config::sanitize_json(&text);
    let mut v: Value = serde_json::from_str(&cleaned).map_err(|e| crate::tf!("配置不是合法 JSON：{e}"))?;
    let host = host_value(def, ov);
    let port = port_value(def, ov);
    let port_num: u16 = port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p >= 1)
        .ok_or_else(|| crate::tf!("Web 端口必须是 1–65535 的数字（当前为「{port}」）"))?;
    set_json_path(&mut v, host_path, Value::String(host));
    set_json_path(&mut v, port_path, Value::Number(port_num.into()));
    let pretty = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, pretty.as_bytes()).map_err(|e| crate::tf!("写入配置临时文件失败：{e}"))?;
    if fs::rename(&tmp, &path).is_err() {
        let res = fs::write(&path, pretty.as_bytes());
        let _ = fs::remove_file(&tmp);
        res.map_err(|e| crate::tf!("写入配置失败：{e}"))?;
    }
    Ok(())
}

/// 字段是否属于该服务 Web 门面的地址/端口（模板保存时允许它们没有 arg/env）。
pub fn is_web_field(def: &ServiceDef, key: &str) -> bool {
    let Some(acc) = def.web_access.as_ref() else {
        return false;
    };
    let eq = |k: &Option<String>| k.as_deref().map(|x| x.eq_ignore_ascii_case(key)).unwrap_or(false);
    eq(&acc.host_field) || eq(&acc.port_field)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FieldSpec, WebAccessSpec};

    fn field(key: &str, default: &str) -> FieldSpec {
        FieldSpec { key: key.into(), default: Some(default.into()), ..Default::default() }
    }

    #[test]
    fn computes_url_from_fields() {
        let mut def = ServiceDef { id: "x".into(), ..Default::default() };
        def.web_access = Some(WebAccessSpec {
            host_field: Some("host".into()),
            port_field: Some("port".into()),
            config_field: Some("config".into()),
            host_path: Some("server.host".into()),
            port_path: Some("server.port".into()),
            ..Default::default()
        });
        def.fields = vec![field("host", "0.0.0.0"), field("port", "5000"), field("config", "")];
        assert_eq!(effective_url(&def, None).as_deref(), Some("http://127.0.0.1:5000"));
        let mut ov = ServiceOverride::default();
        ov.fields.insert("host".into(), Some("127.0.0.1".into()));
        ov.fields.insert("port".into(), Some("5001".into()));
        assert_eq!(effective_url(&def, Some(&ov)).as_deref(), Some("http://127.0.0.1:5001"));
    }

    #[test]
    fn apply_config_writes_server_host_port() {
        let p = std::env::temp_dir().join(format!("ail-web-test-{}.json", std::process::id()));
        let _ = fs::write(&p, r#"{"server":{"host":"0.0.0.0","port":5000,"lazy":true}}"#);
        let mut def = ServiceDef { id: "basalt".into(), ..Default::default() };
        def.web_access = Some(WebAccessSpec {
            host_field: Some("host".into()),
            port_field: Some("port".into()),
            config_field: Some("config".into()),
            host_path: Some("server.host".into()),
            port_path: Some("server.port".into()),
            ..Default::default()
        });
        def.fields = vec![field("host", "0.0.0.0"), field("port", "5000"), field("config", "")];
        let mut ov = ServiceOverride::default();
        ov.fields.insert("config".into(), Some(p.to_string_lossy().to_string()));
        ov.fields.insert("port".into(), Some("5002".into()));
        apply_config(&def, Some(&ov)).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["server"]["port"], 5002);
        assert_eq!(v["server"]["lazy"], true);
        let _ = fs::remove_file(p);
    }
}