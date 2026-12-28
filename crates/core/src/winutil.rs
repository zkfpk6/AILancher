//! Win32 通用辅助：环境变量展开、文件版本信息、exe 图标提取、HKCU 注册表读写。
//! 只读写 HKCU 的 Run 键（且仅在用户显式打开「开机自启」时写）与只读代理设置。

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use image::{RgbaImage, imageops::FilterType};
use windows::Win32::Foundation::{FILETIME, HWND};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetObjectW, HBITMAP, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_NORMAL, DestroyIcon, DrawIconEx, GetIconInfo, ICONINFO,
};
use windows::core::{PCWSTR, PWSTR};

pub fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 展开 `%VAR%`（忽略未定义变量）。
pub fn expand_env(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = &after[..end];
        if key.is_empty() || key.chars().any(|c| c.is_whitespace() || c == '\\' || c == '/') {
            out.push('%');
            rest = after;
            continue;
        }
        match std::env::var(key) {
            Ok(v) => out.push_str(&v),
            Err(_) => {
                out.push('%');
                out.push_str(key);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

pub fn abs_path(s: &str) -> String {
    // 空路径必须保持为空：绝不能回落到 current_dir（否则更新配置漏填路径会被误当成程序目录）。
    let expanded = expand_env(s);
    let trimmed = expanded.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let p = PathBuf::from(trimmed);
    let abs = if p.is_absolute() {
        p
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(p)
    };
    abs.to_string_lossy().to_string()
}

#[derive(Clone, Debug, Default)]
pub struct FileVersionInfo {
    pub version: Option<String>,
    pub product_version: Option<String>,
    pub product_name: Option<String>,
    pub description: Option<String>,
}

unsafe fn ver_string(buf: &[u8], sub: &str) -> Option<String> {
    let w: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
    let mut ptr = std::ptr::null_mut();
    let mut len = 0u32;
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(w.as_ptr()),
            &mut ptr,
            &mut len,
        )
    };
    if !ok.as_bool() || ptr.is_null() || len == 0 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let s = String::from_utf16_lossy(&slice[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

pub fn file_version_info(path: &str) -> Option<FileVersionInfo> {
    let p = abs_path(path);
    if p.is_empty() || !Path::new(&p).is_file() {
        return None;
    }
    let wpath = wide_null(&p);
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), Some(&mut handle)) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    unsafe {
        GetFileVersionInfoW(PCWSTR(wpath.as_ptr()), None, size, buf.as_mut_ptr() as *mut _).ok()?;
    }
    let mut info = FileVersionInfo::default();
    // 固定版本信息（VS_FIXEDFILEINFO：签名字符串 "\\"）
    let root: Vec<u16> = vec![b'\\' as u16, 0u16];
    let mut ptr = std::ptr::null_mut();
    let mut len = 0u32;
    if unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(root.as_ptr()),
            &mut ptr,
            &mut len,
        )
    }
    .as_bool()
        && !ptr.is_null()
        && len >= 28
    {
        let raw = unsafe { std::slice::from_raw_parts(ptr as *const u8, 52.min(len as usize)) };
        let u32_at = |off: usize| u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        let (pv_ms, pv_ls) = fixed_file_version_offsets(raw);
        let fv_ms = u32_at(8);
        let fv_ls = u32_at(12);
        let fmt = |ms: u32, ls: u32| {
            let (a, b, c, d) = (ms >> 16, ms & 0xFFFF, ls >> 16, ls & 0xFFFF);
            if d != 0 {
                format!("{a}.{b}.{c}.{d}")
            } else {
                format!("{a}.{b}.{c}")
            }
        };
        info.product_version = Some(fmt(pv_ms, pv_ls));
        info.version = Some(fmt(fv_ms, fv_ls));
    }
    // 语言代码页：优先 VarFileInfo\Translation，回退 040904B0 / 040904E4
    let mut langs: Vec<(u32, u32)> = Vec::new();
    let trans: Vec<u16> = "\\VarFileInfo\\Translation".encode_utf16().chain(std::iter::once(0)).collect();
    let mut tptr = std::ptr::null_mut();
    let mut tlen = 0u32;
    if unsafe {
        VerQueryValueW(buf.as_ptr() as *const _, PCWSTR(trans.as_ptr()), &mut tptr, &mut tlen)
    }
    .as_bool()
        && !tptr.is_null()
        && tlen >= 4
    {
        let t = unsafe { std::slice::from_raw_parts(tptr as *const u16, (tlen / 2) as usize) };
        for pair in t.chunks_exact(2) {
            langs.push((pair[0] as u32, pair[1] as u32));
        }
    }
    langs.push((0x0409, 0x04B0));
    langs.push((0x0409, 0x04E4));
    for (lang, cp) in langs {
        let base = format!("\\StringFileInfo\\{:04x}{:04x}", lang, cp);
        if info.product_name.is_none() {
            if let Some(v) = unsafe { ver_string(&buf, &format!("{base}\\ProductName")) } {
                info.product_name = Some(v);
            }
        }
        if info.description.is_none() {
            if let Some(v) = unsafe { ver_string(&buf, &format!("{base}\\FileDescription")) } {
                info.description = Some(v);
            }
        }
        if info.version.is_none() {
            if let Some(v) = unsafe { ver_string(&buf, &format!("{base}\\FileVersion")) } {
                info.version = Some(v);
            }
        }
    }
    if info.version.is_none() {
        info.version = info.product_version.clone();
    }
    Some(info)
}

fn icon_to_rgba(hicon_raw: windows::Win32::UI::WindowsAndMessaging::HICON) -> Option<RgbaImage> {
    if hicon_raw.0.is_null() {
        return None;
    }
    unsafe {
        let mut ii = ICONINFO::default();
        if GetIconInfo(hicon_raw, &mut ii).is_err() {
            return None;
        }
        if !ii.hbmMask.0.is_null() {
            DeleteObject(HGDIOBJ(ii.hbmMask.0));
        }
        if !ii.hbmColor.0.is_null() {
            DeleteObject(HGDIOBJ(ii.hbmColor.0));
        }
    }
    let size = 32i32;
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.0.is_null() {
        unsafe { DestroyIcon(hicon_raw) };
        return None;
    }
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0 as u32,
            biSizeImage: (size * size * 4) as u32,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default()],
    };
    let mut bits = std::ptr::null_mut();
    let hbmp_res = unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
    let Ok(hbmp) = hbmp_res else {
        unsafe {
            DeleteDC(hdc);
            DestroyIcon(hicon_raw);
        }
        return None;
    };
    let old = unsafe { SelectObject(hdc, HGDIOBJ(hbmp.0)) };
    let px_bytes = (size * size * 4) as usize;
    unsafe {
        std::ptr::write_bytes(bits as *mut u8, 0, px_bytes);
        let _ = DrawIconEx(hdc, 0, 0, hicon_raw, size, size, 0, None, DI_NORMAL);
        SelectObject(hdc, old);
        DeleteDC(hdc);
        DestroyIcon(hicon_raw);
    }
    let raw = unsafe { std::slice::from_raw_parts(bits as *const u8, px_bytes) };
    let mut rgba = vec![0u8; px_bytes];
    let mut max_alpha = 0u8;
    for (i, px) in raw.chunks_exact(4).enumerate() {
        rgba[i * 4] = px[2];
        rgba[i * 4 + 1] = px[1];
        rgba[i * 4 + 2] = px[0];
        rgba[i * 4 + 3] = px[3];
        max_alpha = max_alpha.max(px[3]);
    }
    let mut out = RgbaImage::from_raw(size as u32, size as u32, rgba).unwrap();
    if max_alpha == 0 {
        // 极少数老图标无 alpha 通道：按四角取背景色并去底
        let corner = out.get_pixel(0, 0).0;
        for p in out.pixels_mut() {
            if p[0] == corner[0] && p[1] == corner[1] && p[2] == corner[2] {
                p[3] = 0;
            } else {
                p[3] = 255;
            }
        }
    }
    unsafe {
        DeleteObject(HGDIOBJ(hbmp.0));
    }
    Some(out)
}

/// 从 exe / 快捷方式 / 图片提取 32x32 图标（优先文件关联大图标）。
pub fn extract_icon_rgba(path: &str) -> Option<RgbaImage> {
    let p = abs_path(path);
    if p.is_empty() {
        return None;
    }
    let lower = p.to_lowercase();
    if lower.ends_with(".png") || lower.ends_with(".ico") || lower.ends_with(".bmp") || lower.ends_with(".jpg") {
        if let Ok(img) = image::open(&p) {
            return Some(img.resize_exact(32, 32, FilterType::Lanczos3).to_rgba8());
        }
    }
    if !Path::new(&p).exists() {
        return None;
    }
    let wpath = wide_null(&p);
    let mut sfi = SHFILEINFOW::default();
    let r = unsafe {
        SHGetFileInfoW(
            PCWSTR(wpath.as_ptr()),
            Default::default(),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if r != 0 {
        let img = icon_to_rgba(sfi.hIcon);
        if img.is_some() {
            return img;
        }
    }
    // 兜底：GDI+ 不用，直接尝试从图片字节解码
    if let Ok(img) = image::open(&p) {
        return Some(img.resize_exact(32, 32, FilterType::Lanczos3).to_rgba8());
    }
    None
}

// ---------------------------------------------------------------- 注册表小工具

pub fn hkcu_read_string(subkey: &str, name: &str) -> Option<String> {
    let sub = wide_null(subkey);
    let val = wide_null(name);
    unsafe {
        let mut size = 0u32;
        let err = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        );
        if err.0 != 0 || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize) / 2 + 2];
        let mut size2 = (buf.len() * 2) as u32;
        let err = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size2),
        );
        if err.0 != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

pub fn hkcu_read_dword(subkey: &str, name: &str) -> Option<u32> {
    let sub = wide_null(subkey);
    let val = wide_null(name);
    unsafe {
        let mut data = 0u32;
        let mut size = 4u32;
        let err = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            windows::Win32::System::Registry::REG_ROUTINE_FLAGS(0x0000_0018),
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        );
        (err.0 == 0).then_some(data)
    }
}

pub fn hkcu_write_string(subkey: &str, name: &str, value: &str) -> Result<(), String> {
    let sub = wide_null(subkey);
    let val = wide_null(name);
    let mut key = HKEY::default();
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            Default::default(),
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if err.0 != 0 {
        return Err(crate::tf!("RegCreateKeyExW 失败：0x{:08X}", err.0));
    }
    let wval = wide_null(value);
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2)
    };
    let err = unsafe { RegSetValueExW(key, PCWSTR(val.as_ptr()), None, REG_SZ, Some(bytes)) };
    unsafe { RegCloseKey(key) };
    if err.0 != 0 {
        Err(crate::tf!("RegSetValueExW 失败：0x{:08X}", err.0))
    } else {
        Ok(())
    }
}

pub fn hkcu_delete_value(subkey: &str, name: &str) -> Result<(), String> {
    let sub = wide_null(subkey);
    let val = wide_null(name);
    unsafe {
        let mut key = HKEY::default();
        let err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            Some(0),
            KEY_READ | KEY_WRITE,
            &mut key,
        );
        if err.0 != 0 {
            return Ok(()); // 键不存在视为成功
        }
        let del = RegDeleteValueW(key, PCWSTR(val.as_ptr()));
        RegCloseKey(key);
        if del.0 == 0 || del.0 == 2 {
            Ok(())
        } else {
            Err(crate::tf!("RegDeleteValueW 失败：0x{:08X}", del.0))
        }
    }
}

#[allow(dead_code)]
fn unused_types(_: FILETIME, _: HWND, _: BITMAPINFO) {}

/// VS_FIXEDFILEINFO 中 `dwProductVersionMS/LS` 的字节偏移：
/// 0=dwSignature, 4=dwStrucVersion, 8=dwFileVersionMS, 12=dwFileVersionLS,
/// 16=dwProductVersionMS, 20=dwProductVersionLS, 24=dwFileFlagsMask。
/// （此前误读 20/24 把 ProductVersionLS 当 MS、FileFlagsMask 0x3F=63 当 LS，导致 Basalt 被识别成 0.0.0.63。）
pub(crate) fn fixed_file_version_offsets(raw: &[u8]) -> (u32, u32) {
    let u32_at = |off: usize| u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
    (u32_at(16), u32_at(20))
}

#[cfg(test)]
mod tests {
    #[test]
    fn product_version_offsets_ignore_file_flags_mask() {
        let mut buf = [0u8; 52];
        // dwFileVersionMS/LS
        buf[8..12].copy_from_slice(&0x000B_0000u32.to_le_bytes());
        buf[12..16].copy_from_slice(&0x0000_0000u32.to_le_bytes());
        // dwProductVersionMS = 0.11, dwProductVersionLS = 0 (0.11.0)
        buf[16..20].copy_from_slice(&0x000B_0000u32.to_le_bytes());
        buf[20..24].copy_from_slice(&0x0000_0000u32.to_le_bytes());
        // dwFileFlagsMask 默认 0x3F (=63)
        buf[24..28].copy_from_slice(&0x0000_003Fu32.to_le_bytes());
        assert_eq!(super::fixed_file_version_offsets(&buf), (0x000B_0000, 0));
    }
}
