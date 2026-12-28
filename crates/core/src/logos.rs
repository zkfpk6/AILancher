//! 服务原图标：从 URL / data: / 本地路径下载或提取 → 统一缩放到 ≤128px PNG 存到 data/logos/{id}.png，
//! 并从主色自动计算深/浅主题两套强调色（色相分桶算法与 C# `LogoService` 一致）。

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use image::{ImageFormat, RgbaImage, imageops::FilterType};
use serde::{Deserialize, Serialize};

use crate::http::HttpClient;
use crate::models::{AppSettings, ServiceDef, ServiceOverride};
use crate::winutil::{abs_path, expand_env, extract_icon_rgba};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogoInfo {
    pub data_url: Option<String>,
    pub url: Option<String>,
    pub auto_dark: Option<String>,
    pub auto_light: Option<String>,
    pub error: Option<String>,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogoMeta {
    url: String,
    auto_dark: Option<String>,
    auto_light: Option<String>,
    #[serde(default)]
    no_color: bool,
}

fn safe_id(id: &str) -> String {
    if id.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        id.to_string()
    } else {
        let hex: String = id.bytes().map(|b| format!("{b:02x}")).collect();
        hex[..16.min(hex.len())].to_string()
    }
}

pub fn effective_url(def: &ServiceDef, ov: Option<&ServiceOverride>) -> Option<String> {
    let mut u = ov
        .and_then(|o| o.logo_url.as_deref())
        .unwrap_or("")
        .trim()
        .to_string();
    if u.is_empty() {
        u = def.logo_url.as_deref().unwrap_or("").trim().to_string();
    }
    if u.is_empty() {
        if let Some(repo) = def.update.as_ref().and_then(|u| u.repo.as_deref()) {
            let owner = repo.split('/').next().unwrap_or("").trim();
            if !owner.is_empty() {
                u = format!("https://avatars.githubusercontent.com/{owner}?size=160");
            }
        }
    }
    if u.is_empty() { None } else { Some(u) }
}

pub fn resolve_accent_mode(def: &ServiceDef, ov: Option<&ServiceOverride>) -> String {
    let m = ov
        .and_then(|o| o.accent_mode.as_deref())
        .unwrap_or(def.accent_mode.as_deref().unwrap_or(""))
        .trim()
        .to_lowercase();
    if m == "auto" || m == "manual" {
        return m;
    }
    let has_accent = ov
        .and_then(|o| o.accent.as_deref())
        .or(def.accent.as_deref())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if has_accent { "manual".into() } else { "auto".into() }
}

pub fn manual_accent(def: &ServiceDef, ov: Option<&ServiceOverride>) -> Option<String> {
    ov.and_then(|o| o.accent.as_deref())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .or_else(|| def.accent.clone().filter(|s| !s.trim().is_empty()))
}

pub struct LogoService {
    dir: PathBuf,
    infos: Arc<Mutex<std::collections::HashMap<String, LogoInfo>>>,
}

impl LogoService {
    pub fn new(logos_dir: &Path) -> Self {
        Self { dir: logos_dir.to_path_buf(), infos: Arc::new(Mutex::new(Default::default())) }
    }

    pub fn png_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{}.png", safe_id(id)))
    }

    fn meta_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{}.json", safe_id(id)))
    }

    pub fn get(&self, id: &str) -> Option<LogoInfo> {
        self.infos.lock().unwrap().get(&id.to_lowercase()).cloned()
    }

    pub fn effective_pair(&self, def: &ServiceDef, ov: Option<&ServiceOverride>, dark: bool) -> (Option<String>, String, Option<LogoInfo>, String, Option<String>) {
        let url = effective_url(def, ov);
        let info = url.as_ref().map(|u| self.ensure_loaded(&def.id, Some(u.as_str())));
        let mode = resolve_accent_mode(def, ov);
        let manual = manual_accent(def, ov);
        let dark_c = if mode == "manual" {
            manual.clone().or_else(|| info.as_ref().and_then(|i| i.auto_dark.clone()))
        } else {
            info.as_ref().and_then(|i| i.auto_dark.clone()).or_else(|| manual.clone())
        };
        let light_c = if mode == "manual" {
            manual.clone().or_else(|| info.as_ref().and_then(|i| i.auto_light.clone()))
        } else {
            info.as_ref().and_then(|i| i.auto_light.clone()).or_else(|| manual.clone())
        };
        let chosen = if dark { dark_c.clone() } else { light_c.clone() };
        let fallback = if dark {
            dark_c.or(manual).unwrap_or_else(|| "#CFBCFF".into())
        } else {
            light_c.or(manual).unwrap_or_else(|| "#5B4B8A".into())
        };
        (info.as_ref().and_then(|i| i.data_url.clone()), mode, info, fallback, chosen)
    }

    /// 从磁盘缓存读取（不联网）；若已缓存且 URL 一致直接返回内存结果。
    pub fn ensure_loaded(&self, id: &str, url: Option<&str>) -> LogoInfo {
        let key = id.to_lowercase();
        {
            let g = self.infos.lock().unwrap();
            if let Some(cur) = g.get(&key) {
                if cur.url.as_deref() == url && (cur.data_url.is_some() || cur.error.is_some()) {
                    return cur.clone();
                }
            }
        }
        let mut info = LogoInfo { url: url.map(|s| s.to_string()), ..Default::default() };
        if let Some(u) = url {
            let png = self.png_path(id);
            let meta = self.meta_path(id);
            if png.is_file() && meta.is_file() {
                if let Ok(text) = fs::read_to_string(&meta) {
                    if let Ok(m) = serde_json::from_str::<LogoMeta>(&text) {
                        if m.url.eq_ignore_ascii_case(u) && (m.auto_dark.is_some() || m.no_color) {
                            if let Ok(bytes) = fs::read(&png) {
                                info.data_url = Some(to_data_url(&bytes));
                                info.auto_dark = m.auto_dark;
                                info.auto_light = m.auto_light;
                                info.path = Some(png.to_string_lossy().to_string());
                            }
                        }
                    }
                }
            }
        }
        self.infos.lock().unwrap().insert(key, info.clone());
        info
    }

    pub fn invalidate(&self, id: &str) {
        self.infos.lock().unwrap().remove(&id.to_lowercase());
        let _ = fs::remove_file(self.meta_path(id));
    }

    /// 下载 / 提取图标并落盘（同步阻塞，调用方放后台线程执行）。
    pub fn fetch_one(&self, def: &ServiceDef, ov: Option<&ServiceOverride>, settings: &AppSettings, force: bool) -> LogoInfo {
        let url = effective_url(def, ov);
        let cur = self.ensure_loaded(&def.id, url.as_deref());
        if !force && cur.data_url.is_some() {
            return cur;
        }
        // 没有 URL 但有本地程序：从 exe 提取图标
        let icon_bytes: Result<Vec<u8>, String> = if let Some(u) = &url {
            if u.starts_with("data:") {
                decode_data_url(u)
            } else if u.starts_with("http://") || u.starts_with("https://") {
                HttpClient::new(settings)
                    .get(u, 25_000)
                    .and_then(|r| if r.ok() { Ok(r.body) } else { Err(format!("HTTP {}", r.status)) })
            } else {
                let p = expand_env(u);
                fs::read(abs_path(&p)).map_err(|e| crate::tf!("读取本地图标失败：{e}"))
            }
        } else {
            let exe = def
                .processes
                .first()
                .map(|p| abs_path(&p.exe))
                .unwrap_or_default();
            if exe.is_empty() {
                return cur;
            }
            match extract_icon_rgba(&exe) {
                Some(rgba) => {
                    let mut buf = std::io::Cursor::new(Vec::new());
                    let _ = rgba.write_to(&mut buf, ImageFormat::Png);
                    Ok(buf.into_inner())
                }
                None => return cur,
            }
        };

        match icon_bytes {
            Ok(bytes) if !bytes.is_empty() => {
                let decoded = image::load_from_memory(&bytes);
                let img = match decoded {
                    Ok(im) => im.to_rgba8(),
                    Err(_) => {
                        // 可能是 .ico 或无法直接解码的格式：尝试当本地路径提取
                        if let Some(u) = &url {
                            extract_icon_rgba(&expand_env(u))
                        } else {
                            None
                        }
                        .unwrap_or_default()
                    }
                };
                if img.width() == 0 {
                    return self.fail(&def.id, url, crate::i18n::tr("图标解码失败"));
                }
                let max = 128u32;
                let w = img.width();
                let h = img.height();
                let scale = 1.0f32.min(max as f32 / w.max(h) as f32);
                let nw = ((w as f32 * scale).round() as u32).max(1);
                let nh = ((h as f32 * scale).round() as u32).max(1);
                let small: RgbaImage = image::imageops::resize(&img, nw, nh, FilterType::Lanczos3);
                let mut out_buf = std::io::Cursor::new(Vec::new());
                if small.write_to(&mut out_buf, ImageFormat::Png).is_err() {
                    return self.fail(&def.id, url, crate::i18n::tr("PNG 编码失败"));
                }
                let out_bytes = out_buf.into_inner();
                let _ = fs::create_dir_all(&self.dir);
                let png = self.png_path(&def.id);
                let _ = fs::write(&png, &out_bytes);
                let (auto_dark, auto_light) = compute_accent(&small);
                let meta = LogoMeta {
                    url: url.clone().unwrap_or_default(),
                    auto_dark: auto_dark.clone(),
                    auto_light: auto_light.clone(),
                    no_color: auto_dark.is_none(),
                };
                let _ = fs::write(
                    self.meta_path(&def.id),
                    serde_json::to_string_pretty(&meta).unwrap_or_default(),
                );
                let info = LogoInfo {
                    data_url: Some(to_data_url(&out_bytes)),
                    url,
                    auto_dark,
                    auto_light,
                    error: None,
                    path: Some(png.to_string_lossy().to_string()),
                };
                self.infos.lock().unwrap().insert(def.id.to_lowercase(), info.clone());
                info
            }
            Ok(_) => self.fail(&def.id, url, crate::i18n::tr("图标文件为空")),
            Err(e) => self.fail(&def.id, url, &e),
        }
    }

    fn fail(&self, id: &str, url: Option<String>, err: &str) -> LogoInfo {
        // 下载失败但磁盘已有图标时保留旧图标
        let png = self.png_path(id);
        if png.is_file() {
            if let Ok(bytes) = fs::read(&png) {
                if let Ok(meta_text) = fs::read_to_string(self.meta_path(id)) {
                    if let Ok(m) = serde_json::from_str::<LogoMeta>(&meta_text) {
                        if url.as_deref().map(|u| u.eq_ignore_ascii_case(&m.url)).unwrap_or(false) {
                            let info = LogoInfo {
                                data_url: Some(to_data_url(&bytes)),
                                url: Some(m.url),
                                auto_dark: m.auto_dark,
                                auto_light: m.auto_light,
                                error: Some(err.to_string()),
                                path: Some(png.to_string_lossy().to_string()),
                            };
                            self.infos.lock().unwrap().insert(id.to_lowercase(), info.clone());
                            return info;
                        }
                    }
                }
            }
        }
        let info = LogoInfo {
            url,
            error: Some(err.to_string()),
            ..Default::default()
        };
        self.infos.lock().unwrap().insert(id.to_lowercase(), info.clone());
        info
    }
}

pub fn to_data_url(png_bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64_encode(png_bytes))
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let v = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((v >> 18) & 63) as usize] as char);
        out.push(TABLE[((v >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((v >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(v & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut val = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for c in s.bytes() {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err(crate::i18n::tr("base64 含非法字符").into()),
        } as u32;
        val = (val << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((val >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn decode_data_url(u: &str) -> Result<Vec<u8>, String> {
    let comma = u.find(',').ok_or_else(|| crate::i18n::tr("data: 链接格式错误").to_string())?;
    base64_decode(&u[comma + 1..])
}

fn hsl_to_hex(h: f32, s: f32, l: f32) -> String {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    format!("#{:02X}{:02X}{:02X}", to(r), to(g), to(b))
}

fn compute_accent(img: &RgbaImage) -> (Option<String>, Option<String>) {
    const BINS: usize = 24;
    let mut weight = [0.0f64; BINS];
    let mut sat_sum = [0.0f64; BINS];
    let step = (img.width().max(img.height()) / 96).max(1);
    let passes = [(0.28, 0.99, 0.28), (0.22, 0.99, 0.16), (0.15, 1.0, 0.08)];
    let mut total = 0.0;
    for (min_v, max_v, min_s) in passes {
        weight = [0.0; BINS];
        sat_sum = [0.0; BINS];
        let mut y = 0;
        while y < img.height() {
            let mut x = 0;
            while x < img.width() {
                let p = img.get_pixel(x, y).0;
                if p[3] >= 110 {
                    let r = p[0] as f64 / 255.0;
                    let g = p[1] as f64 / 255.0;
                    let b = p[2] as f64 / 255.0;
                    let mx = r.max(g).max(b);
                    let mn = r.min(g).min(b);
                    let v = mx;
                    let s = if mx <= 0.0 { 0.0 } else { (mx - mn) / mx };
                    if v >= min_v && v <= max_v && s >= min_s {
                        let d = mx - mn;
                        if d > 1e-6 {
                            let hue = if mx == r {
                                (g - b) / d + if g < b { 6.0 } else { 0.0 }
                            } else if mx == g {
                                (b - r) / d + 2.0
                            } else {
                                (r - g) / d + 4.0
                            } * 60.0;
                            let bin = (hue / (360.0 / BINS as f64)).floor() as isize % BINS as isize;
                            let idx = (bin as usize + BINS) % BINS;
                            let wgt = s * v;
                            weight[idx] += wgt;
                            sat_sum[idx] += wgt * s;
                        }
                    }
                }
                x += step;
            }
            y += step;
        }
        total = weight.iter().sum();
        if total >= 1.0 {
            break;
        }
    }
    if total < 1.0 {
        return (None, None);
    }
    let mut best = 0usize;
    let mut best_w = -1.0f64;
    for i in 0..BINS {
        let w = weight[i] + 0.6 * weight[(i + 1) % BINS] + 0.6 * weight[(i + BINS - 1) % BINS];
        if w > best_w {
            best_w = w;
            best = i;
        }
    }
    let center = (best as f64 + 0.5) * (360.0 / BINS as f64);
    let sat = sat_sum[best] / weight[best].max(1e-9);
    let s_dark = (0.52 + sat * 0.25).clamp(0.50, 0.78) as f32;
    let s_light = (0.45 + sat * 0.25).clamp(0.42, 0.70) as f32;
    (
        Some(hsl_to_hex(center as f32, s_dark, 0.72)),
        Some(hsl_to_hex(center as f32, s_light, 0.40)),
    )
}
