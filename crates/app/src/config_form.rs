//! Basalt 配置文件的 Schema 表单渲染与 JSON 值读写。
//!
//! 中文词典来自旧版 `CFG_ZH`（assets/cfg_zh.json，218 项），schema 自带英文说明作为后备。
//! 与旧版一致：模型分区编辑 `models[0]`，服务器分区编辑 `server`；常用项直接展开，
//! 其余选项折叠在「全部…」里，搜索时跨所有分区平铺结果。

use arc_gpui::gpui_kit::component::scroll::ScrollableElement;
use std::collections::HashMap;
use std::sync::LazyLock;

use ail_core::models::ConfigFileSpec;
use arc_gpui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use serde_json::{Map, Value};

use crate::FluentBuilder;
use crate::icons;
use crate::modals::Modal;
use crate::shell::Root;
use crate::tokens::{self, Palette, RadiusExt};
use crate::ui_form as uf;
use crate::widgets;

static CFG_ZH: LazyLock<HashMap<String, (String, String)>> = LazyLock::new(|| {
    let raw: Value = serde_json::from_str(include_str!("../assets/cfg_zh.json")).unwrap_or(Value::Null);
    let mut out = HashMap::new();
    if let Some(obj) = raw.as_object() {
        for (k, v) in obj {
            if let Some(arr) = v.as_array() {
                let label = arr.first().and_then(Value::as_str).unwrap_or(k).to_string();
                let desc = arr.get(1).and_then(Value::as_str).unwrap_or("").to_string();
                out.insert(k.clone(), (label, desc));
            }
        }
    }
    out
});

pub const COMMON_MODEL: &[&str] = &[
    "model", "alias", "gpu", "vision", "kv", "max-context", "max-running", "kv-pool", "ple-io",
    "ram-reserve-mib", "min-free-vram-mib", "media-cache", "reasoning-effort", "fit-max-tokens",
    "spec", "drafter", "suffix-draft", "prompt-cache", "idle-unload", "temperature", "top-p",
    "top-k", "min-p", "presence-penalty", "frequency-penalty", "repetition-penalty",
    "penalty-last-n", "seed",
];

pub const COMMON_SERVER: &[&str] = &[
    "host", "port", "web-host", "web-port", "lazy", "idle-unload", "model-cache-mib",
    "max-loaded-models", "max-queue", "queue-timeout", "gpu", "gpu-mode", "gpu-share", "vision",
    "min-free-vram-mib", "fit-max-tokens", "idle-sleep", "allowed-host", "cors-origin", "debug",
];

/// 读取并解析配置文件对应的 JSON Schema；路径支持 %ENV% 展开。
pub fn load_schema(cf: &ConfigFileSpec) -> Option<Value> {
    let raw_path = cf.schema.as_deref()?.trim();
    if raw_path.is_empty() {
        return None;
    }
    let path = ail_core::command::expand_env_vars(raw_path);
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.is_object().then_some(v)
}

fn map_at<'a>(root: &'a Value, ptr: &str) -> Option<&'a Map<String, Value>> {
    root.pointer(ptr).and_then(Value::as_object)
}

fn model_settings(schema: &Value) -> Option<&Map<String, Value>> {
    map_at(schema, "/$defs/modelSettings/properties")
}

fn engine_flags(schema: &Value) -> Option<&Map<String, Value>> {
    map_at(schema, "/$defs/engineFlags/properties")
}

fn server_props(schema: &Value) -> Option<&Map<String, Value>> {
    map_at(schema, "/properties/server/properties")
}

/// 模型字段：modelSettings 优先，engineFlags 补缺（与旧版 schemaIndex 一致）。
pub fn model_props(schema: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(m) = model_settings(schema) {
        for (k, v) in m {
            out.insert(k.clone(), v.clone());
        }
    }
    if let Some(e) = engine_flags(schema) {
        for (k, v) in e {
            out.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    out
}

pub fn server_props_owned(schema: &Value) -> Map<String, Value> {
    server_props(schema).cloned().unwrap_or_default()
}

pub fn prop_for<'a>(schema: &'a Value, scope: &str, field: &str) -> Option<&'a Value> {
    match scope {
        "server" => server_props(schema)?.get(field),
        "engine" => engine_flags(schema)?.get(field),
        _ => model_settings(schema)
            .and_then(|m| m.get(field))
            .or_else(|| engine_flags(schema).and_then(|e| e.get(field))),
    }
}

/// 递归收集 schema 类型（type / oneOf / anyOf）。
fn collect_types(prop: &Value, out: &mut Vec<String>) {
    if let Some(t) = prop.get("type") {
        match t {
            Value::String(s) => {
                if !out.iter().any(|x| x == s) {
                    out.push(s.clone());
                }
            }
            Value::Array(a) => {
                for x in a {
                    if let Some(s) = x.as_str() {
                        if !out.iter().any(|y| y == s) {
                            out.push(s.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(a) = prop.get(key).and_then(Value::as_array) {
            for p in a {
                collect_types(p, out);
            }
        }
    }
}

fn types_of(prop: &Value) -> Vec<String> {
    let mut out = Vec::new();
    collect_types(prop, &mut out);
    out
}

/// 枚举候选：enum，或全部成员都是 const / enum 的 oneOf。
pub fn enum_values(prop: &Value) -> Option<Vec<Value>> {
    if let Some(a) = prop.get("enum").and_then(Value::as_array) {
        return Some(a.clone());
    }
    if let Some(a) = prop.get("oneOf").and_then(Value::as_array) {
        let mut out = Vec::new();
        for p in a {
            if let Some(c) = p.get("const") {
                out.push(c.clone());
            } else if let Some(en) = p.get("enum").and_then(Value::as_array) {
                out.extend(en.iter().cloned());
            } else {
                return None;
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

fn is_bool(prop: &Value) -> bool {
    if enum_values(prop).is_some() {
        return false;
    }
    let ts = types_of(prop);
    !ts.is_empty() && ts.iter().all(|t| t == "boolean")
}

pub fn display_value(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Some(other) => other.to_string(),
    }
}

fn default_placeholder(prop: &Value) -> String {
    match prop.get("default") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// 按 schema 类型把表单文本还原成 JSON 值；空文本返回 None（从对象里删除该键）。
pub fn parse_value(text: &str, prop: &Value) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(en) = enum_values(prop) {
        if let Some(hit) = en.iter().find(|v| display_value(Some(v)) == text) {
            return Some(hit.clone());
        }
        return Some(Value::String(text.to_string()));
    }
    let ts = types_of(prop);
    let has = |t: &str| ts.iter().any(|x| x == t);
    if has("array") {
        let parts: Vec<&str> = text
            .split(|c: char| c == ',' || c == '，' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        let vals = parts
            .into_iter()
            .map(|p| {
                if has("number") || has("integer") {
                    parse_number(p).unwrap_or_else(|| Value::String(p.to_string()))
                } else {
                    Value::String(p.to_string())
                }
            })
            .collect();
        return Some(Value::Array(vals));
    }
    if has("boolean") && !has("number") && !has("integer") && !has("string") {
        return Some(match text {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(text.to_string()),
        });
    }
    if has("boolean") && (text == "true" || text == "false") {
        return Some(Value::Bool(text == "true"));
    }
    if (has("number") || has("integer")) && (has("string") || has("null") || ts.len() == 1 || ts.len() == 2) {
        if let Some(n) = parse_number(text) {
            return Some(n);
        }
    }
    Some(Value::String(text.to_string()))
}

fn parse_number(text: &str) -> Option<Value> {
    if !text.contains(['.', 'e', 'E']) {
        if let Ok(i) = text.parse::<i64>() {
            return Some(Value::Number(i.into()));
        }
    }
    let f = text.parse::<f64>().ok()?;
    if !f.is_finite() {
        return None;
    }
    serde_json::Number::from_f64(f).map(Value::Number)
}

pub fn get_path<'a>(data: &'a Value, scope: &str, field: &str) -> Option<&'a Value> {
    match scope {
        "server" => data.get("server")?.get(field),
        "engine" => data.get("engine")?.get(field),
        _ => data.get("models")?.as_array()?.first()?.get(field),
    }
}

pub fn set_path(data: &mut Value, scope: &str, field: &str, val: Option<Value>) {
    let Some(root) = data.as_object_mut() else { return };
    match scope {
        "server" => {
            if let Some(v) = val {
                let srv = root.entry("server".to_string()).or_insert_with(|| Value::Object(Map::new()));
                if !srv.is_object() {
                    *srv = Value::Object(Map::new());
                }
                if let Some(obj) = srv.as_object_mut() {
                    obj.insert(field.to_string(), v);
                }
            } else if let Some(obj) = root.get_mut("server").and_then(Value::as_object_mut) {
                obj.remove(field);
            }
        }
        "engine" => {
            if let Some(v) = val {
                let eng = root.entry("engine".to_string()).or_insert_with(|| Value::Object(Map::new()));
                if !eng.is_object() {
                    *eng = Value::Object(Map::new());
                }
                if let Some(obj) = eng.as_object_mut() {
                    obj.insert(field.to_string(), v);
                }
            } else if let Some(obj) = root.get_mut("engine").and_then(Value::as_object_mut) {
                obj.remove(field);
            }
        }
        _ => {
            if let Some(v) = val {
                let models = root.entry("models".to_string()).or_insert_with(|| Value::Array(Vec::new()));
                if !models.is_array() {
                    *models = Value::Array(Vec::new());
                }
                let arr = models.as_array_mut().unwrap();
                if arr.is_empty() {
                    arr.push(Value::Object(Map::new()));
                }
                if !arr[0].is_object() {
                    arr[0] = Value::Object(Map::new());
                }
                if let Some(obj) = arr[0].as_object_mut() {
                    obj.insert(field.to_string(), v);
                }
            } else if let Some(first) = root
                .get_mut("models")
                .and_then(Value::as_array_mut)
                .and_then(|a| a.first_mut())
                .and_then(Value::as_object_mut)
            {
                first.remove(field);
            }
        }
    }
}

/// 把 `root.inputs` 中以 `cfg:f:{scope}:{field}` 保存的表单文本同步回 JSON；
/// 未修改的字段不重写，避免数组/对象展示格式被反向拆坏。
pub fn sync_form_inputs(
    inputs: &HashMap<String, arc_gpui::gpui_kit::Entity<arc_gpui::gpui_kit::component::input::InputState>>,
    cx: &App,
    schema: Option<&Value>,
    data: &mut Value,
) -> bool {
    let mut changed = false;
    let Some(schema) = schema else { return false };
    for (id, ent) in inputs {
        let Some(rest) = id.strip_prefix("cfg:f:") else { continue };
        let Some((scope, field)) = rest.split_once(':') else { continue };
        let Some(prop) = prop_for(schema, scope, field) else { continue };
        let txt = ent.read(cx).value().to_string();
        let cur = get_path(data, scope, field).map(|v| display_value(Some(v))).unwrap_or_default();
        if txt != cur {
            let parsed = parse_value(&txt, prop);
            set_path(data, scope, field, parsed);
            changed = true;
        }
    }
    changed
}

fn zh_for(key: &str, prop: &Value) -> (String, String) {
    if let Some((label, desc)) = CFG_ZH.get(key) {
        return (label.clone(), desc.clone());
    }
    let desc = prop
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (key.to_string(), desc)
}

fn type_hint(prop: &Value) -> String {
    match prop.get("type") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("|"),
        _ => String::new(),
    }
}

/// 在点击回调里改当前配置弹窗的 JSON 数据并重绘。
pub fn apply_field_change(cx: &mut App, owner: &WeakEntity<Root>, scope: &str, field: &str, value: Option<Value>) {
    let sc = scope.to_string();
    let f = field.to_string();
    let _ = owner.update(cx, move |r, rcx| {
        if let Some(Modal::Config(st)) = r.modal.as_mut() {
            set_path(&mut st.data, &sc, &f, value);
            st.dirty = true;
            st.status = None;
            st.confirm_delete = false;
        }
        rcx.notify();
    });
}

fn field_row(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
    scope: &str,
    field: &str,
    prop: &Value,
    data: &Value,
    row_id: usize,
) -> AnyElement {
    let (label, desc) = zh_for(field, prop);
    let value = get_path(data, scope, field);
    let hint = type_hint(prop);
    let mut badges = vec![uf::arg_badge(pal, field)];
    if !hint.is_empty() {
        badges.push(uf::badge(pal, &hint, false, pal.on_surface_dim));
    }

    let mut info = div()
        .flex_1()
        .min_w(px(0.0))
        .pr(px(12.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.on_surface)
                        .child(label),
                )
                .children(badges),
        );
    if !desc.is_empty() {
        info = info.child(
            div()
                .mt(px(3.0))
                .text_size(px(11.5))
                .line_height(px(17.0))
                .text_color(pal.on_surface_dim)
                .child(desc),
        );
    }

    let ctl: AnyElement = if is_bool(prop) {
        let on = matches!(value, Some(Value::Bool(true)));
        let ow = owner.clone();
        let sc = scope.to_string();
        let f = field.to_string();
        let next = !on;
        div()
            .flex()
            .items_center()
            .justify_end()
            .w(px(220.0))
            .flex_none()
            .child(widgets::switch(pal, format!("cfg-sw-{scope}-{field}"), on, move |_ev: &ClickEvent, _w: &mut Window, cx: &mut App| {
                apply_field_change(cx, &ow, &sc, &f, Some(Value::Bool(next)));
            }))
            .into_any_element()
    } else if let Some(en) = enum_values(prop).filter(|e| !e.is_empty() && e.len() <= 24) {
        let mut pills = div().flex().flex_wrap().gap(px(5.0)).justify_end().w(px(240.0)).flex_none();
        let cur = value.cloned();
        let unset_sel = cur.is_none();
        {
            let ow = owner.clone();
            let sc = scope.to_string();
            let f = field.to_string();
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("cfg-en-{row_id}-unset")))
                    .px(px(9.0))
                    .py(px(4.0))
                    .radius(tokens::R_FULL)
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .bg(if unset_sel { pal.p } else { pal.surface_2 })
                    .text_color(if unset_sel { pal.on_p } else { pal.on_surface_dim })
                    .border_1()
                    .border_color(if unset_sel { pal.p } else { pal.outline_var })
                    .on_click(move |_ev: &ClickEvent, _w: &mut Window, cx: &mut App| {
                        apply_field_change(cx, &ow, &sc, &f, None);
                    })
                    .child(ail_core::i18n::tr("未设置")),
            );
        }
        for (i, opt) in en.iter().enumerate() {
            let sel = cur.as_ref().map(|c| c == opt).unwrap_or(false);
            let ov = display_value(Some(opt));
            let shown = if ov.is_empty() { ail_core::i18n::tr("（空）").to_string() } else { ov };
            let ow = owner.clone();
            let sc = scope.to_string();
            let f = field.to_string();
            let opt_c = opt.clone();
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("cfg-en-{row_id}-{i}")))
                    .px(px(9.0))
                    .py(px(4.0))
                    .radius(tokens::R_FULL)
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .bg(if sel { pal.p } else { pal.surface_2 })
                    .text_color(if sel { pal.on_p } else { pal.on_surface_var })
                    .border_1()
                    .border_color(if sel { pal.p } else { pal.outline_var })
                    .on_click(move |_ev: &ClickEvent, _w: &mut Window, cx: &mut App| {
                        apply_field_change(cx, &ow, &sc, &f, Some(opt_c.clone()));
                    })
                    .child(shown),
            );
        }
        pills.into_any_element()
    } else {
        let key = format!("cfg:f:{scope}:{field}");
        let initial = display_value(value);
        let ph = default_placeholder(prop);
        let ent = uf::input_ent(root, &key, window, cx, &initial, &ph, false);
        div()
            .w(px(230.0))
            .flex_none()
            .child(uf::render_input(pal, &ent, true, 34.0, true))
            .into_any_element()
    };

    div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(14.0))
        .px(px(14.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(tokens::alpha(pal.outline_var, 0.75))
        .child(info)
        .child(ctl)
        .into_any_element()
}

fn section_title(pal: &Palette, title: &str, count: usize, icon_name: &str) -> AnyElement {
    div()
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .border_b_1()
        .border_color(pal.outline_var)
        .child(icons::icon(icon_name, 15.0, pal.p))
        .child(div().flex_1().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(title.to_string()))
        .child(uf::badge(pal, &ail_core::tf!("{count} 项"), true, pal.on_surface_dim))
        .into_any_element()
}

fn collapse_header(
    pal: &Palette,
    owner: &WeakEntity<Root>,
    title: &str,
    count: usize,
    open: bool,
    which: &'static str,
    id: &str,
) -> AnyElement {
    let ow = owner.clone();
    div()
        .id(SharedString::from(id.to_string()))
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .bg(pal.surface_2)
        .border_b_1()
        .border_color(pal.outline_var)
        .on_click(move |_ev: &ClickEvent, _w: &mut Window, cx: &mut App| {
            let _ = ow.update(cx, |r, rcx| {
                if let Some(Modal::Config(st)) = r.modal.as_mut() {
                    match which {
                        "model" => st.show_all_model = !st.show_all_model,
                        "server" => st.show_all_server = !st.show_all_server,
                        _ => {}
                    }
                }
                rcx.notify();
            });
        })
        .child(icons::icon(if open { "chevron_down" } else { "chevron_right" }, 15.0, pal.on_surface_var))
        .child(div().flex_1().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(pal.on_surface).child(title.to_string()))
        .child(div().text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::tf!("{count} 项 · 点击{}", if open { ail_core::i18n::tr("收起") } else { ail_core::i18n::tr("展开") })))
        .into_any_element()
}

/// 渲染配置表单主体（可滚动）。调用方保证 schema 存在、data 是合法 JSON 对象。
pub fn render_form(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
    st: &crate::modals::ConfigModalState,
) -> AnyElement {
    let Some(schema) = st.schema.as_ref() else {
        return uf::alert(pal, "info", ail_core::i18n::tr("当前配置没有可用的 Schema"), ail_core::i18n::tr("只能使用「源码」模式编辑 JSON。"));
    };
    let data = &st.data;
    let model = model_props(schema);
    let server = server_props_owned(schema);
    let query = uf::val_of(root, cx, "cfg:search").trim().to_lowercase();
    // Basalt 等把 Web 地址/端口写入 server.host / server.port 的服务：这两项由启动参数顶部统一管理，
    // 在配置表单与搜索中隐藏，避免出现两处可编辑。
    let hide_server_host_port = root
        .defs
        .iter()
        .find(|d| d.id.eq_ignore_ascii_case(&st.svc_id))
        .and_then(|d| d.web_access.as_ref())
        .map(|acc| {
            acc.config_field.is_some()
                && (acc.host_path.as_deref() == Some("server.host")
                    || acc.port_path.as_deref() == Some("server.port"))
        })
        .unwrap_or(false);
    let hide_server_key = |k: &str| hide_server_host_port && (k == "host" || k == "port");
    let mut row_id = 0usize;

    let mut scroll = div()
        .id("cfg-form-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scrollbar()
        .flex()
        .flex_col()
        .gap(px(10.0));

    let matches = |key: &str, prop: &Value| -> bool {
        if query.is_empty() {
            return true;
        }
        let (label, desc) = zh_for(key, prop);
        let hay = format!("{} {} {} {}", key, label, desc, prop.get("description").and_then(Value::as_str).unwrap_or("")).to_lowercase();
        hay.contains(&query)
    };

    if !query.is_empty() {
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut count = 0usize;
        for (k, prop) in model.iter() {
            if matches(k, prop) {
                count += 1;
                rows.push(field_row(root, pal, owner, window, cx, "model", k, prop, data, row_id));
                row_id += 1;
            }
        }
        for (k, prop) in server.iter() {
            if hide_server_key(k) {
                continue;
            }
            if matches(k, prop) {
                count += 1;
                rows.push(field_row(root, pal, owner, window, cx, "server", k, prop, data, row_id));
                row_id += 1;
            }
        }
        let mut card = card(pal);
        card = card.child(section_title(pal, &ail_core::tf!("搜索结果 · “{}”", query), count, "search"));
        if rows.is_empty() {
            card = card.child(div().px(px(14.0)).py(px(18.0)).child(uf::desc_text(pal, ail_core::i18n::tr("没有匹配的参数，试试参数名、中文名称或说明关键词。"))));
        } else {
            for r in rows {
                card = card.child(r);
            }
        }
        scroll = scroll.child(card);
        return scroll.into_any_element();
    }

    // ---- 模型（models[0]）常用 + 全部模型选项 ----
    let common_model: Vec<String> = COMMON_MODEL
        .iter()
        .filter(|k| model.contains_key(**k))
        .map(|s| s.to_string())
        .collect();
    let rest_model: Vec<String> = model.keys().filter(|k| !common_model.iter().any(|c| c == *k)).cloned().collect();

    let mut mcard = card(pal);
    mcard = mcard.child(section_title(pal, ail_core::i18n::tr("模型参数 · models[0]"), common_model.len(), "cube"));
    mcard = mcard.child(div().px(px(14.0)).py(px(6.0)).child(uf::desc_text(pal, ail_core::i18n::tr("常用模型参数直接编辑；其余选项在下方折叠区完整列出（全部来自 modelSettings + engineFlags）。"))));
    for k in &common_model {
        if let Some(prop) = model.get(k) {
            mcard = mcard.child(field_row(root, pal, owner, window, cx, "model", k, prop, data, row_id));
            row_id += 1;
        }
    }
    scroll = scroll.child(mcard);

    let mut mall = card(pal);
    mall = mall.child(collapse_header(pal, owner, ail_core::i18n::tr("全部模型选项（engineFlags）"), rest_model.len(), st.show_all_model, "model", "cfg-collapse-model"));
    if st.show_all_model {
        for k in &rest_model {
            if let Some(prop) = model.get(k) {
                mall = mall.child(field_row(root, pal, owner, window, cx, "model", k, prop, data, row_id));
                row_id += 1;
            }
        }
    }
    scroll = scroll.child(mall);

    // ---- 服务器（server）常用 + 全部服务器选项 ----
    let common_server: Vec<String> = COMMON_SERVER
        .iter()
        .filter(|k| !hide_server_key(k))
        .filter(|k| server.contains_key(**k))
        .map(|s| s.to_string())
        .collect();
    let rest_server: Vec<String> = server
        .keys()
        .filter(|k| !hide_server_key(k))
        .filter(|k| !common_server.iter().any(|c| c == *k))
        .cloned()
        .collect();

    let mut scard = card(pal);
    scard = scard.child(section_title(pal, ail_core::i18n::tr("服务器参数 · server"), common_server.len(), "network"));
    scard = scard.child(div().px(px(14.0)).py(px(6.0)).child(uf::desc_text(pal, ail_core::i18n::tr("整个服务共享的监听、并发、队列、采样默认值和费用统计等设置。"))));
    for k in &common_server {
        if let Some(prop) = server.get(k) {
            scard = scard.child(field_row(root, pal, owner, window, cx, "server", k, prop, data, row_id));
            row_id += 1;
        }
    }
    scroll = scroll.child(scard);

    let mut sall = card(pal);
    sall = sall.child(collapse_header(pal, owner, ail_core::i18n::tr("全部服务器选项"), rest_server.len(), st.show_all_server, "server", "cfg-collapse-server"));
    if st.show_all_server {
        for k in &rest_server {
            if let Some(prop) = server.get(k) {
                sall = sall.child(field_row(root, pal, owner, window, cx, "server", k, prop, data, row_id));
                row_id += 1;
            }
        }
    }
    scroll = scroll.child(sall);

    scroll.into_any_element()
}

fn card(pal: &Palette) -> arc_gpui::gpui_kit::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .overflow_hidden()
}