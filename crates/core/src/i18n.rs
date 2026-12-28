//! 运行时双语（简体中文 / English）。
//!
//! 默认中文；`set_lang("en")` 后所有通过 [`tr`] / [`tf!`] 包裹的文案切换为英文。
//! 翻译资源编译期内嵌，运行时不读取外部文件。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::LazyLock;

static LANG: AtomicU8 = AtomicU8::new(0); // 0 = zh-CN, 1 = en

/// 规范化语言代码：`en` / `en-US` 等归为 `en`，其余归为 `zh`。
pub fn normalize_lang(raw: &str) -> &'static str {
    let t = raw.trim().to_ascii_lowercase();
    if t.starts_with("en") { "en" } else { "zh" }
}

pub fn set_lang(raw: &str) {
    LANG.store(if normalize_lang(raw) == "en" { 1 } else { 0 }, Ordering::Relaxed);
}

pub fn lang() -> &'static str {
    if LANG.load(Ordering::Relaxed) == 1 { "en" } else { "zh" }
}

pub fn is_en() -> bool {
    LANG.load(Ordering::Relaxed) == 1
}

static EN_MAP: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut m: HashMap<String, String> = HashMap::new();
    for raw in [
        include_str!("../i18n/app.json"),
        include_str!("../i18n/core.json"),
    ] {
        if let Ok(parsed) = serde_json::from_str::<HashMap<String, String>>(raw) {
            for (k, v) in parsed {
                if !v.is_empty() {
                    m.insert(k, v);
                }
            }
        }
    }
    m
});

/// 精确查表翻译：`zh` 模式直接返回原文，`en` 模式查内嵌翻译表，缺失时回退中文。
pub fn tr(key: &'static str) -> &'static str {
    if !is_en() {
        return key;
    }
    EN_MAP.get(key).map(|s| s.as_str()).unwrap_or(key)
}

/// 解析格式模板：处理 `{{` / `}}` 转义与 `{...}` 占位符。
fn parse_template(tpl: &str) -> (Vec<String>, usize) {
    let mut lits: Vec<String> = vec![String::new()];
    let mut n = 0usize;
    let chars: Vec<char> = tpl.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '{' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                lits.last_mut().unwrap().push('{');
                i += 2;
                continue;
            }
            // 找到匹配的 '}'
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '}' {
                j += 1;
            }
            if j < chars.len() {
                n += 1;
                lits.push(String::new());
                i = j + 1;
                continue;
            }
            lits.last_mut().unwrap().push(c);
            i += 1;
            continue;
        }
        if c == '}' && i + 1 < chars.len() && chars[i + 1] == '}' {
            lits.last_mut().unwrap().push('}');
            i += 2;
            continue;
        }
        lits.last_mut().unwrap().push(c);
        i += 1;
    }
    (lits, n)
}

struct Pattern {
    re: regex::Regex,
    en_lits: Vec<String>,
    n: usize,
    score: usize,
}

static PATTERNS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    let mut out: Vec<Pattern> = Vec::new();
    for (zh, en) in EN_MAP.iter() {
        if !zh.contains('{') {
            continue;
        }
        let (zh_lits, n_zh) = parse_template(zh);
        if n_zh == 0 {
            continue;
        }
        let (en_lits, n_en) = parse_template(en);
        if n_en != n_zh {
            continue;
        }
        let mut pat = String::from("(?s)^");
        for (idx, lit) in zh_lits.iter().enumerate() {
            pat.push_str(&regex::escape(lit));
            if idx < n_zh {
                if idx + 1 == zh_lits.len() && lit.is_empty() {
                    pat.push_str("(.*)");
                } else if idx + 1 == n_zh {
                    pat.push_str("(.*)");
                } else {
                    pat.push_str("(.*?)");
                }
            }
        }
        pat.push('$');
        if let Ok(re) = regex::Regex::new(&pat) {
            let score = zh.len();
            out.push(Pattern { re, en_lits, n: n_zh, score });
        }
    }
    // 更具体的模板优先，避免短模板抢先匹配。
    out.sort_by(|a, b| b.score.cmp(&a.score));
    out
});

/// 动态翻译（用于 `format!` 结果）：先精确查表，再按格式模板回填英文。
pub fn tr_dynamic(rendered: String) -> String {
    if !is_en() {
        return rendered;
    }
    if let Some(v) = EN_MAP.get(&rendered) {
        return v.clone();
    }
    for p in PATTERNS.iter() {
        if let Some(caps) = p.re.captures(&rendered) {
            if caps.len() != p.n + 1 {
                continue;
            }
            let mut out = String::new();
            for i in 0..p.en_lits.len() {
                out.push_str(&p.en_lits[i]);
                if i < p.n {
                    if let Some(m) = caps.get(i + 1) {
                        out.push_str(m.as_str());
                    }
                }
            }
            return out;
        }
    }
    rendered
}

/// 格式化并按当前语言翻译：替代 `format!`，用于包含中文模板的字符串。
#[macro_export]
macro_rules! tf {
    ($fmt:literal $(, $($args:tt)*)?) => {
        $crate::i18n::tr_dynamic(format!($fmt $(, $($args)*)?))
    };
}
