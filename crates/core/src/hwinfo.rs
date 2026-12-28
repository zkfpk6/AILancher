//! 硬件信息（对应现役 `HardwareInfoService.cs`）。
//!
//! 现役走 WMI（`Win32_*` / `root\wmi`）+ `nvidia-smi` 子进程 + `config/hardware-db.json`。
//! Rust 版**零 WMI、零子进程**：
//!
//! | 数据 | 来源 |
//! |---|---|
//! | 系统型号 / 主板 / BIOS / CPU / 内存条 | SMBIOS 原始表（`GetSystemFirmwareTable('RSMB')`） |
//! | 系统版本、CPU 原始名、显卡 PCI ID 与驱动版本、显示器 EDID | 注册表 |
//! | 显卡参数（驱动 / 功耗墙 / PCIe / VBIOS / 算力 / 架构 / 料号） | NVML（见 [`crate::nvml`]） |
//! | 显示器分辨率 / 刷新率 | `EnumDisplayDevicesW` + `EnumDisplaySettingsW` |
//! | 磁盘（型号 / 序列号 / 固件 / 总线 / 容量 / 盘符 / 温度） | [`crate::temps::physical_disks`]（ioctl） |
//! | 静态补充资料（制程 / 架构 / 核心数 / 厂商映射） | `config/hardware-db.json`（与现役同一份格式） |
//!
//! DTO 字段名与现役完全一致（camelCase），界面可以按同一套字段渲染。

use std::os::windows::process::CommandExt;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::nvml::Nvml;
use crate::sys;
use crate::temps;

// ---------------------------------------------------------------- FFI

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemFirmwareTable(provider: u32, table: u32, buffer: *mut u8, size: u32) -> u32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        key: *mut c_void,
        sub: *const u16,
        opts: u32,
        access: u32,
        out: *mut *mut c_void,
    ) -> i32;
    fn RegQueryValueExW(
        key: *mut c_void,
        name: *const u16,
        reserved: *const u32,
        ty: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegEnumKeyExW(
        key: *mut c_void,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *const u32,
        class: *mut u16,
        class_len: *mut u32,
        last_write: *mut u64,
    ) -> i32;
    fn RegCloseKey(key: *mut c_void) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayDevicesW(device: *const u16, index: u32, info: *mut DisplayDeviceW, flags: u32) -> i32;
    fn EnumDisplaySettingsW(device: *const u16, mode: i32, dm: *mut DevModeW) -> i32;
}

const HKEY_LOCAL_MACHINE: *mut c_void = 0x8000_0002usize as *mut c_void;
const KEY_READ: u32 = 0x20019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_QWORD: u32 = 11;
const REG_MULTI_SZ: u32 = 7;
const ERROR_SUCCESS: i32 = 0;
const ERROR_NO_MORE_ITEMS: i32 = 259;

/// `'RSMB'` —— 原始 SMBIOS 表。
const RSMB: u32 = 0x5253_4D42;

const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
/// 让 `DeviceID` 返回设备接口名（`\\?\DISPLAY#型号#实例#{guid}`），而不是显示器类实例路径。
const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 0x0000_0001;
const ENUM_CURRENT_SETTINGS: i32 = -1;

/// 显示类设备注册表键（显卡）。
const DISPLAY_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

// ---------------------------------------------------------------- GDI 结构体

#[repr(C)]
struct DisplayDeviceW {
    cb: u32,
    device_name: [u16; 32],
    device_string: [u16; 128],
    state_flags: u32,
    device_id: [u16; 128],
    device_key: [u16; 128],
}

const _: () = assert!(std::mem::size_of::<DisplayDeviceW>() == 840);
const _: () = assert!(std::mem::offset_of!(DisplayDeviceW, state_flags) == 324);
const _: () = assert!(std::mem::offset_of!(DisplayDeviceW, device_id) == 328);

#[repr(C)]
struct DevModeW {
    device_name: [u16; 32],
    spec_version: u16,
    driver_version: u16,
    size: u16,
    driver_extra: u16,
    fields: u32,
    // union { POINTL dmPosition; struct { DWORD dmOrientation; DWORD dmDisplayFixedOutput; } } —— 16 字节
    position_x: i32,
    position_y: i32,
    display_orientation: u32,
    display_fixed_output: u32,
    color: i16,
    duplex: i16,
    y_resolution: i16,
    tt_option: i16,
    collate: i16,
    form_name: [u16; 32],
    log_pixels: u16,
    bits_per_pel: u32,
    pels_width: u32,
    pels_height: u32,
    display_flags: u32,
    display_frequency: u32,
    icm_method: u32,
    icm_intent: u32,
    media_type: u32,
    dither_type: u32,
    reserved1: u32,
    reserved2: u32,
    panning_width: u32,
    panning_height: u32,
}

const _: () = assert!(std::mem::size_of::<DevModeW>() == 220);
const _: () = assert!(std::mem::offset_of!(DevModeW, fields) == 72);
const _: () = assert!(std::mem::offset_of!(DevModeW, form_name) == 102);
const _: () = assert!(std::mem::offset_of!(DevModeW, pels_width) == 172);
const _: () = assert!(std::mem::offset_of!(DevModeW, display_frequency) == 184);

// ---------------------------------------------------------------- DTO

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HwInfo {
    pub collected_at: i64,
    pub computer_name: String,
    pub system: Option<SystemInfo>,
    pub cpu: Option<CpuInfo>,
    pub gpu: Option<GpuInfo>,
    pub board: Option<BoardInfo>,
    pub memory: Option<MemoryInfo>,
    pub monitors: Vec<MonitorInfo>,
    pub disks: Vec<DiskInfo>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    pub name: String,
    pub edition: String,
    pub architecture: String,
    pub display_version: String,
    pub build: String,
    pub manufacturer: String,
    pub model: String,
    pub total_memory_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuInfo {
    pub name: String,
    pub raw_name: String,
    pub manufacturer: String,
    pub cores: i32,
    pub threads: i32,
    pub max_clock_mhz: i32,
    pub l3_cache_kb: i32,
    pub socket: String,
    pub process: Option<String>,
    pub architecture: Option<String>,
    pub codename: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub name: String,
    pub vendor: String,
    pub architecture: String,
    pub chip: String,
    pub partner: String,
    pub device_id: String,
    pub subsystem: String,
    pub pci_vendor_id: String,
    pub cores: Option<i32>,
    pub memory_total_bytes: u64,
    pub memory_gb: Option<i32>,
    pub memory_type: String,
    pub bus_width: Option<i32>,
    pub power_limit_w: Option<f64>,
    pub driver_version: String,
    pub vbios: String,
    pub pcie_gen: Option<i32>,
    pub pcie_width: Option<i32>,
    pub compute_cap: String,
    pub part_number: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardInfo {
    pub manufacturer: String,
    pub product: String,
    pub version: String,
    pub chipset: String,
    pub bios_vendor: String,
    pub bios_version: String,
    pub bios_date: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryInfo {
    pub total_bytes: u64,
    pub module_count: i32,
    pub channel: String,
    pub speed_mt_s: i32,
    pub generation: String,
    pub modules: Vec<MemoryModule>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryModule {
    pub slot: String,
    pub manufacturer: String,
    pub part_number: String,
    pub capacity_bytes: u64,
    pub speed_mt_s: i32,
    pub rated_mt_s: i32,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    pub name: String,
    pub manufacturer_code: String,
    pub size_inch: f64,
    pub width_cm: i32,
    pub height_cm: i32,
    pub year: i32,
    pub week: i32,
    pub active: bool,
    pub resolution: String,
    pub refresh_rate: i32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskInfo {
    pub index: i32,
    pub model: String,
    pub size_bytes: u64,
    pub size_gb: i32,
    pub media: String,
    pub bus: String,
    pub drive_letter: String,
    pub firmware: String,
    pub serial: String,
}

// ---------------------------------------------------------------- hardware-db.json

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HwDb {
    #[serde(default)]
    cpus: HashMap<String, CpuExtra>,
    #[serde(default)]
    gpus: HashMap<String, GpuExtra>,
    #[serde(default)]
    pci_vendors: HashMap<String, String>,
    #[serde(default)]
    memory_vendors: HashMap<String, String>,
    #[serde(default)]
    monitor_vendors: HashMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CpuExtra {
    process: Option<String>,
    architecture: Option<String>,
    codename: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GpuExtra {
    chip: Option<String>,
    cores: Option<i32>,
    memory_type: Option<String>,
    bus_width: Option<i32>,
    memory_gb: Option<i32>,
    /// 现役靠 `nvidia-smi -q` 补架构 / 料号；Rust 版零子进程，改由资料库补充（可选）。
    architecture: Option<String>,
    part_number: Option<String>,
}

fn db_get<'a, V>(m: &'a HashMap<String, V>, key: &str) -> Option<&'a V> {
    m.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn db_prefix<'a>(m: &'a HashMap<String, String>, prefix: &str) -> Option<&'a String> {
    m.iter()
        .find(|(k, _)| prefix.to_lowercase().starts_with(&k.to_lowercase()))
        .map(|(_, v)| v)
}

fn load_db(path: &std::path::Path) -> HwDb {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<HwDb>(&s).ok())
        .unwrap_or_default()
}

// ---------------------------------------------------------------- 注册表

struct RegKey(*mut c_void);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn reg_open(sub: &str) -> Option<RegKey> {
    let w = sys::wide(sub);
    let mut h: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, w.as_ptr(), 0, KEY_READ, &mut h) };
    if rc == ERROR_SUCCESS && !h.is_null() {
        Some(RegKey(h))
    } else {
        None
    }
}

fn reg_raw(key: &RegKey, name: &str) -> Option<(u32, Vec<u8>)> {
    let w = sys::wide(name);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if rc != ERROR_SUCCESS || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    buf.truncate(len as usize);
    Some((ty, buf))
}

fn reg_string(key: &RegKey, name: &str) -> Option<String> {
    let (ty, data) = reg_raw(key, name)?;
    if ty != REG_SZ && ty != REG_EXPAND_SZ && ty != REG_MULTI_SZ {
        return None;
    }
    let u16s: Vec<u16> = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&c| c != 0)
        .collect();
    Some(String::from_utf16_lossy(&u16s).trim().to_string())
}

fn reg_u64(key: &RegKey, name: &str) -> Option<u64> {
    let (ty, data) = reg_raw(key, name)?;
    match ty {
        REG_DWORD if data.len() >= 4 => Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as u64),
        REG_QWORD if data.len() >= 8 => Some(u64::from_le_bytes([
            data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
        ])),
        _ => None,
    }
}

fn reg_binary(key: &RegKey, name: &str) -> Option<Vec<u8>> {
    let (ty, data) = reg_raw(key, name)?;
    if ty != REG_BINARY {
        return None;
    }
    Some(data)
}

fn reg_subkeys(key: &RegKey) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..4096u32 {
        let mut name = [0u16; 256];
        let mut len = 256u32;
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                i,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS || rc != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&name[..len as usize]));
    }
    out
}

// ---------------------------------------------------------------- SMBIOS

#[derive(Debug, Clone)]
struct Smbios {
    ty: u8,
    formatted: Vec<u8>,
    strings: Vec<String>,
}

impl Smbios {
    fn u8_at(&self, off: usize) -> u8 {
        self.formatted.get(off).copied().unwrap_or(0)
    }
    fn u16_at(&self, off: usize) -> u16 {
        let f = &self.formatted;
        if f.len() < off + 2 {
            return 0;
        }
        u16::from_le_bytes([f[off], f[off + 1]])
    }
    fn u32_at(&self, off: usize) -> u32 {
        let f = &self.formatted;
        if f.len() < off + 4 {
            return 0;
        }
        u32::from_le_bytes([f[off], f[off + 1], f[off + 2], f[off + 3]])
    }
    /// 格式化区里第 `off` 字节是字符串表的 1 起始下标。
    fn str_at(&self, off: usize) -> String {
        let idx = self.u8_at(off) as usize;
        if idx == 0 || idx > self.strings.len() {
            return String::new();
        }
        self.strings[idx - 1].trim().to_string()
    }
}

fn smbios_table() -> Option<Vec<u8>> {
    unsafe {
        let need = GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0);
        if need == 0 {
            return None;
        }
        let mut buf = vec![0u8; need as usize];
        let got = GetSystemFirmwareTable(RSMB, 0, buf.as_mut_ptr(), need);
        if got == 0 {
            return None;
        }
        buf.truncate(got as usize);
        if buf.len() < 8 {
            return None;
        }
        // RawSMBIOSData：Used20CallingMethod(0) Major(1) Minor(2) DmiRevision(3) Length(4..8) + 表数据
        let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        let end = (8 + len).min(buf.len());
        Some(buf[8..end].to_vec())
    }
}

fn smbios_walk(table: &[u8]) -> Vec<Smbios> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 4 <= table.len() {
        let ty = table[off];
        let len = table[off + 1] as usize;
        if len < 4 || off + len > table.len() {
            break;
        }
        let formatted = table[off..off + len].to_vec();
        let mut strings = Vec::new();
        let mut p = off + len;
        loop {
            let start = p;
            while p < table.len() && table[p] != 0 {
                p += 1;
            }
            if p >= table.len() {
                break;
            }
            let s = String::from_utf8_lossy(&table[start..p]).to_string();
            strings.push(s);
            p += 1;
            // 连续两个 NUL = 结构体结束
            if p < table.len() && table[p] == 0 {
                p += 1;
                break;
            }
            if strings.len() > 64 {
                break;
            }
        }
        out.push(Smbios {
            ty,
            formatted,
            strings,
        });
        if p <= off {
            break;
        }
        off = p;
        if ty == 127 {
            break; // End-of-table
        }
    }
    out
}

// ---------------------------------------------------------------- 工具函数（与现役同语义）

fn clean_vendor(v: &str) -> String {
    let t = v.trim();
    let l = t.to_lowercase();
    let mapped = if l.contains("gigabyte") {
        "Gigabyte"
    } else if l.contains("asustek") || l == "asus" || l.starts_with("asus ") {
        "ASUS"
    } else if l.contains("micro-star") || l == "msi" || l.starts_with("msi ") {
        "MSI"
    } else if l.contains("asrock") {
        "ASRock"
    } else if l.contains("american megatrends") {
        "American Megatrends (AMI)"
    } else if l.contains("intel") {
        "Intel"
    } else if l.contains("amd") || l.contains("advanced micro devices") {
        "AMD"
    } else {
        t
    };
    mapped.to_string()
}

fn clean_cpu_name(raw: &str) -> String {
    let mut s = raw.replace("(R)", "").replace("(TM)", "").replace("(r)", "").replace("(tm)", "");
    while s.contains("  ") {
        s = s.replace("  ", " ");
    }
    let s = s.trim().to_string();
    // 去尾部 " 8-Core Processor" / " CPU" / " Processor"
    let lower = s.to_lowercase();
    if let Some(idx) = lower.rfind("-core processor") {
        let head = &s[..idx];
        let head = head.trim_end();
        let cut = head
            .rfind(|c: char| !c.is_ascii_digit() && c != '-')
            .map(|p| p + 1)
            .unwrap_or(0);
        let mut candidate = head[..cut].trim().to_string();
        if candidate.is_empty() {
            candidate = head.to_string();
        }
        return candidate;
    }
    for suffix in [" cpu", " processor"] {
        if lower.ends_with(suffix) {
            return s[..s.len() - suffix.len()].trim().to_string();
        }
    }
    s
}

fn guess_chipset(board: &str) -> String {
    let u = board.to_uppercase();
    const AMD: &[&str] = &[
        "X870E", "X870", "X670E", "X670", "B850", "B650E", "B650", "A620", "X570", "B550", "A520",
    ];
    const INTEL: &[&str] = &[
        "Z890", "B860", "H810", "Z790", "B760", "H770", "H610", "Z690", "B660",
    ];
    // 长的优先（X870E 要先于 X870）
    for c in AMD {
        if u.contains(c) {
            return format!("AMD {c}");
        }
    }
    for c in INTEL {
        if u.contains(c) {
            return format!("Intel {c}");
        }
    }
    String::new()
}

/// 原始 SMBIOS 内存类型（`Type 17` @0x12），即 DMTF DSP0134 的取值。
///
/// 注意：现役 `MemoryTypeName` 用的是 WMI `SMBIOSMemoryType` 口径，两者在本机实测**完全一致**
/// （本机 DDR5 条子原始字节就是 `0x22` = 34），所以这里直接按规范表映射，与现役结果对齐。
/// 取值来源：DMTF Type 17 Memory Type 表（20=DDR、21=DDR2、22=DDR2 FB-DIMM、24=DDR3、26=DDR4、
/// 27=LPDDR、28=LPDDR2、29=LPDDR3、30=LPDDR4、32=HBM、33=HBM2、34=DDR5、35=LPDDR5）。
fn memory_type_name(t: u8) -> &'static str {
    match t {
        0x14 => "DDR",
        0x15 => "DDR2",
        0x16 => "DDR2 FB-DIMM",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x20 => "HBM",
        0x21 => "HBM2",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => "",
    }
}

/// SMBIOS 的 BIOS 日期（常见 `MM/DD/YYYY`）→ `YYYY-MM-DD`。
fn norm_date(s: &str) -> String {
    let t = s.trim();
    if t.len() == 10 && t.as_bytes()[4] == b'-' {
        return t.to_string();
    }
    let parts: Vec<&str> = t.split('/').collect();
    if parts.len() == 3 {
        if parts[2].len() == 4 {
            return format!("{}-{}-{}", parts[2], parts[0], parts[1]);
        }
        if parts[0].len() == 4 {
            return format!("{}-{}-{}", parts[0], parts[1], parts[2]);
        }
    }
    t.to_string()
}

fn clean_os_name(product: &str, build: u32) -> String {
    let base = product.replace("Windows 10", "Windows 11");
    if build >= 22000 {
        if base.contains("Windows 11") {
            return base;
        }
        return format!("Windows 11 {base}").trim().to_string();
    }
    product.to_string()
}

fn map_edition(edition_id: &str, product: &str) -> String {
    let e = edition_id.to_lowercase();
    if e.contains("professionalworkstation") {
        return crate::i18n::tr("专业工作站版").into();
    }
    if e.contains("professionaleducation") {
        return crate::i18n::tr("专业教育版").into();
    }
    if e.contains("professional") || e.contains("pro") {
        return crate::i18n::tr("专业版").into();
    }
    if e.contains("enterprise") {
        return crate::i18n::tr("企业版").into();
    }
    if e.contains("education") {
        return crate::i18n::tr("教育版").into();
    }
    if e == "core" || e.starts_with("core") {
        return crate::i18n::tr("家庭版").into();
    }
    // 兜底：从产品名里取括号里的版本
    if let (Some(a), Some(b)) = (product.find('（'), product.find('）')) {
        if b > a {
            return product[a + '（'.len_utf8()..b].to_string();
        }
    }
    if let (Some(a), Some(b)) = (product.find('('), product.find(')')) {
        if b > a {
            return product[a + 1..b].to_string();
        }
    }
    String::new()
}

fn vendor_for_monitor_code(code: &str) -> &'static str {
    match code.to_uppercase().as_str() {
        "XMI" => "Xiaomi",
        "DEL" => "Dell",
        "GSM" => "LG",
        "SAM" => "Samsung",
        "AUS" => "ASUS",
        "ACR" => "Acer",
        "BNQ" => "BenQ",
        "HWP" => "HP",
        "LEN" => "Lenovo",
        "PHL" => "Philips",
        "MSI" => "MSI",
        "GIG" => "Gigabyte",
        _ => "",
    }
}

fn wstr(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- 采集

static CACHE: OnceLock<Mutex<Option<HwInfo>>> = OnceLock::new();

/// 采集硬件信息（默认走缓存；`force = true` 时重新采集）。
/// 资料库取程序自身目录下的 `config/hardware-db.json`。
pub fn collect(force: bool) -> HwInfo {
    collect_with_db(&crate::paths::AppPaths::from_exe().hardware_db_file(), force)
}

/// 指定资料库路径的采集（probe / 单元测试用）。
pub fn collect_with_db(db_path: &std::path::Path, force: bool) -> HwInfo {
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if !force {
        if let Ok(g) = cache.lock() {
            if let Some(h) = g.as_ref() {
                return h.clone();
            }
        }
    }
    let info = collect_inner(db_path);
    if let Ok(mut g) = cache.lock() {
        *g = Some(info.clone());
    }
    info
}

fn collect_inner(db_path: &std::path::Path) -> HwInfo {
    let db = load_db(db_path);
    let structs = smbios_table().map(|t| smbios_walk(&t)).unwrap_or_default();
    let by_type = |ty: u8| structs.iter().filter(move |s| s.ty == ty);

    let mut info = HwInfo {
        collected_at: now_ms(),
        computer_name: std::env::var("COMPUTERNAME").unwrap_or_default(),
        ..Default::default()
    };

    // ---------------- 系统 ----------------
    let mut sysinfo = SystemInfo::default();
    if let Some(k) = reg_open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") {
        let product = reg_string(&k, "ProductName").unwrap_or_default();
        let edition_id = reg_string(&k, "EditionID").unwrap_or_default();
        let build_str = reg_string(&k, "CurrentBuild").unwrap_or_default();
        let build_num: u32 = build_str.parse().unwrap_or(0);
        let ubr = reg_u64(&k, "UBR").unwrap_or(0);
        sysinfo.name = clean_os_name(&product, build_num);
        sysinfo.edition = map_edition(&edition_id, &product);
        sysinfo.display_version = reg_string(&k, "DisplayVersion").unwrap_or_default();
        sysinfo.build = if build_num > 0 {
            if ubr > 0 {
                format!("{build_num}.{ubr}")
            } else {
                build_num.to_string()
            }
        } else {
            String::new()
        };
    }
    sysinfo.architecture = if cfg!(target_pointer_width = "64") {
        crate::i18n::tr("64 位").into()
    } else {
        crate::i18n::tr("32 位").into()
    };
    if let Some(s) = by_type(1).next() {
        sysinfo.manufacturer = clean_vendor(&s.str_at(0x04));
        sysinfo.model = s.str_at(0x05);
    }
    sysinfo.total_memory_bytes = crate::proc::read_memory().map(|m| m.ull_total_phys).unwrap_or(0);
    info.system = Some(sysinfo);

    // ---------------- CPU ----------------
    let mut raw_name = String::new();
    if let Some(k) = reg_open(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") {
        raw_name = reg_string(&k, "ProcessorNameString").unwrap_or_default();
    }
    let mut caches: HashMap<u16, i32> = HashMap::new();
    for c in by_type(7) {
        let handle = c.u16_at(0x02);
        let mut kb = c.u16_at(0x09) as i32;
        if kb != 0xFFFF {
            if kb & 0x8000 != 0 {
                kb = (kb & 0x7FFF) * 64;
            }
            caches.insert(handle, kb);
        }
    }
    let mut cpu = CpuInfo {
        raw_name: raw_name.clone(),
        ..Default::default()
    };
    let mut socket = String::new();
    let mut vendor = String::new();
    for p in by_type(4) {
        if cpu.raw_name.is_empty() {
            cpu.raw_name = p.str_at(0x10);
        }
        let mut cores = p.u8_at(0x23) as i32;
        if cores == 0xFF {
            cores = p.u16_at(0x2A) as i32;
        }
        let mut threads = p.u8_at(0x25) as i32;
        if threads == 0xFF {
            threads = p.u16_at(0x2C) as i32;
        }
        cpu.cores += cores;
        cpu.threads += threads;
        cpu.max_clock_mhz = cpu.max_clock_mhz.max(p.u16_at(0x14) as i32);
        let l3 = p.u16_at(0x1E);
        if l3 != 0 {
            if let Some(kb) = caches.get(&l3) {
                cpu.l3_cache_kb += kb;
            }
        }
        if socket.is_empty() {
            socket = p.str_at(0x04);
        }
        if vendor.is_empty() {
            vendor = p.str_at(0x07);
        }
    }
    if cpu.cores == 0 {
        cpu.cores = crate::proc::physical_cores() as i32;
    }
    if cpu.threads == 0 {
        cpu.threads = crate::proc::logical_cores() as i32;
    }
    if cpu.raw_name.is_empty() {
        cpu.raw_name = crate::proc::cpu_brand();
    }
    cpu.socket = socket;
    cpu.manufacturer = clean_vendor(&vendor);
    if cpu.manufacturer.is_empty() || cpu.manufacturer.contains("Authentic") {
        let l = cpu.raw_name.to_lowercase();
        cpu.manufacturer = if l.contains("amd") || l.contains("ryzen") {
            "AMD".into()
        } else if l.contains("intel") || l.contains("core") {
            "Intel".into()
        } else {
            cpu.manufacturer
        };
    }
    cpu.name = clean_cpu_name(&cpu.raw_name);
    if let Some((_, extra)) = db
        .cpus
        .iter()
        .find(|(k, _)| cpu.name.to_lowercase().contains(&k.to_lowercase()))
    {
        cpu.process = extra.process.clone();
        cpu.architecture = extra.architecture.clone();
        cpu.codename = extra.codename.clone();
    }
    info.cpu = Some(cpu);

    // ---------------- 主板 / BIOS ----------------
    let mut board = BoardInfo::default();
    if let Some(b) = by_type(2).next() {
        board.manufacturer = clean_vendor(&b.str_at(0x04));
        board.product = b.str_at(0x05);
        board.version = b.str_at(0x06);
    }
    if let Some(b) = by_type(0).next() {
        board.bios_vendor = clean_vendor(&b.str_at(0x04));
        board.bios_version = b.str_at(0x05);
        board.bios_date = norm_date(&b.str_at(0x08));
    }
    board.chipset = guess_chipset(&board.product);
    info.board = Some(board);

    // ---------------- 内存 ----------------
    let mut mem = MemoryInfo::default();
    for m in by_type(17) {
        let size = m.u16_at(0x0C);
        let mut capacity = 0u64;
        if size != 0xFFFF {
            if size == 0x7FFF {
                capacity = m.u32_at(0x1D) as u64 * 1024 * 1024;
            } else if size & 0x8000 != 0 {
                capacity = ((size & 0x7FFF) as u64) * 1024;
            } else {
                capacity = (size as u64) * 1024 * 1024;
            }
        }
        if capacity == 0 {
            continue;
        }
        let locator = m.str_at(0x10);
        let bank = m.str_at(0x11);
        let mut slot_parts: Vec<&str> = Vec::new();
        for s in [bank.as_str(), locator.as_str()] {
            if !s.is_empty() && !slot_parts.iter().any(|x| x.eq_ignore_ascii_case(s)) {
                slot_parts.push(s);
            }
        }
        let mut manufacturer = m.str_at(0x17);
        let part = m.str_at(0x1A);
        if manufacturer.is_empty() || manufacturer.eq_ignore_ascii_case("unknown") {
            manufacturer = db_prefix(&db.memory_vendors, &part)
                .cloned()
                .unwrap_or_else(|| crate::i18n::tr("未知厂商").to_string());
        } else {
            manufacturer = clean_vendor(&manufacturer);
        }
        let speed = m.u16_at(0x15) as i32;
        // 规范里 Configured Memory Speed 在 0x21，但本机主板（技嘉 B850M FORCE）把 0x1B 之后的字段整体前移了
        // 1 字节：0x21 读出来是 19480 这种无意义值，0x20 才是真实的 6200（与 WMI `ConfiguredClockSpeed` 一致）。
        // 这里取第一个落在合理区间内的值，规范偏移优先。
        let configured = [m.u16_at(0x21) as i32, m.u16_at(0x20) as i32]
            .into_iter()
            .find(|v| (200..=16_000).contains(v))
            .unwrap_or(0);
        let kind = memory_type_name(m.u8_at(0x12)).to_string();
        mem.modules.push(MemoryModule {
            slot: slot_parts.join(" · "),
            manufacturer,
            part_number: part,
            capacity_bytes: capacity,
            speed_mt_s: if configured > 0 { configured } else { speed },
            rated_mt_s: if speed > 0 { speed } else { configured },
            kind,
        });
    }
    mem.module_count = mem.modules.len() as i32;
    mem.total_bytes = mem.modules.iter().map(|m| m.capacity_bytes).sum();
    if mem.total_bytes == 0 {
        mem.total_bytes = info
            .system
            .as_ref()
            .map(|s| s.total_memory_bytes)
            .unwrap_or(0);
    }
    mem.speed_mt_s = mem.modules.iter().map(|m| m.speed_mt_s).max().unwrap_or(0);
    mem.generation = mem
        .modules
        .iter()
        .map(|m| m.kind.clone())
        .find(|k| !k.is_empty())
        .unwrap_or_default();
    mem.channel = match mem.module_count {
        n if n >= 2 => crate::i18n::tr("双通道").into(),
        1 => crate::i18n::tr("单通道").into(),
        _ => String::new(),
    };
    info.memory = Some(mem);

    // ---------------- 显示器 ----------------
    info.monitors = collect_monitors(&db);

    // ---------------- 显卡 ----------------
    info.gpu = collect_gpu(&db);

    // ---------------- 磁盘 ----------------
    for d in temps::physical_disks() {
        let media = if d.bus == "NVMe" { "SSD" } else { "" };
        info.disks.push(DiskInfo {
            index: d.index as i32,
            model: d.model,
            size_bytes: d.size_bytes,
            size_gb: (d.size_bytes / 1_000_000_000) as i32,
            media: media.to_string(),
            bus: d.bus,
            drive_letter: d.letters.join(" "),
            firmware: d.firmware,
            serial: d.serial,
        });
    }

    info
}

// ---------------------------------------------------------------- 显示器

fn collect_monitors(db: &HwDb) -> Vec<MonitorInfo> {
    let mut out: Vec<MonitorInfo> = Vec::new();

    // 两层枚举：先列显示适配器，再列挂在该适配器上的显示器（只有显示器那一层才有 EDID）。
    for ai in 0..16u32 {
        let mut adapter: DisplayDeviceW = unsafe { std::mem::zeroed() };
        adapter.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), ai, &mut adapter, 0) } == 0 {
            break;
        }
        if adapter.state_flags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0 {
            continue;
        }
        let adapter_name = wstr(&adapter.device_name);
        let adapter_w = sys::wide(&adapter_name);

        // 当前分辨率 / 刷新率按适配器取一次
        let mut res = String::new();
        let mut hz = 0i32;
        let mut dm: DevModeW = unsafe { std::mem::zeroed() };
        dm.size = std::mem::size_of::<DevModeW>() as u16;
        if unsafe { EnumDisplaySettingsW(adapter_w.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) } != 0
            && dm.pels_width > 0
        {
            res = format!("{} × {}", dm.pels_width, dm.pels_height);
            hz = dm.display_frequency as i32;
        }

        let mut found = false;
        for mi in 0..16u32 {
            let mut mon: DisplayDeviceW = unsafe { std::mem::zeroed() };
            mon.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
            if unsafe {
                EnumDisplayDevicesW(adapter_w.as_ptr(), mi, &mut mon, EDD_GET_DEVICE_INTERFACE_NAME)
            } == 0
            {
                break;
            }
            let device_id = wstr(&mon.device_id);
            if device_id.is_empty() {
                continue;
            }
            let active = mon.state_flags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0;
            let mut m = MonitorInfo {
                active,
                name: wstr(&mon.device_string),
                ..Default::default()
            };

            let mut friendly = String::new();
            if let Some(edid) = read_edid(&device_id) {
                friendly = parse_edid(&edid, &mut m);
            }
            let code = m.manufacturer_code.clone();
            let vendor = db_get(&db.monitor_vendors, &code)
                .cloned()
                .unwrap_or_else(|| vendor_for_monitor_code(&code).to_string());
            let mut parts: Vec<&str> = Vec::new();
            if !vendor.is_empty() {
                parts.push(&vendor);
            }
            if !friendly.is_empty() && !parts.iter().any(|p| p.eq_ignore_ascii_case(&friendly)) {
                parts.push(&friendly);
            }
            m.name = if parts.is_empty() {
                if m.name.is_empty() {
                    crate::i18n::tr("显示器").into()
                } else {
                    m.name.clone()
                }
            } else {
                parts.join(" ")
            };

            if active && !res.is_empty() {
                m.resolution = res.clone();
                m.refresh_rate = hz;
            }
            out.push(m);
            found = true;
        }

        if !found && !res.is_empty() {
            // 拿不到 EDID 的显示输出：只给分辨率
            out.push(MonitorInfo {
                name: wstr(&adapter.device_string),
                active: true,
                resolution: res.clone(),
                refresh_rate: hz,
                ..Default::default()
            });
        }
    }

    if out.is_empty() {
        // 兜底：至少给一条主显示器
        let mut dm: DevModeW = unsafe { std::mem::zeroed() };
        dm.size = std::mem::size_of::<DevModeW>() as u16;
        if unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) } != 0
            && dm.pels_width > 0
        {
            out.push(MonitorInfo {
                name: crate::i18n::tr("主显示器").into(),
                active: true,
                resolution: format!("{} × {}", dm.pels_width, dm.pels_height),
                refresh_rate: dm.display_frequency as i32,
                ..Default::default()
            });
        }
    }
    if !out.is_empty() && out.iter().all(|m| !m.active) {
        out[0].active = true;
    }
    out
}

/// `\\?\DISPLAY#XXX#yyy#zzz#{guid}` → `SYSTEM\CurrentControlSet\Enum\DISPLAY\XXX\yyy\zzz\Device Parameters`
fn edid_path_from_id(device_id: &str) -> Option<String> {
    let mut s = device_id.trim_start_matches(r"\\?\").to_string();
    if let Some(p) = s.find("#{") {
        s.truncate(p);
    }
    if s.is_empty() {
        return None;
    }
    Some(format!(
        r"SYSTEM\CurrentControlSet\Enum\{}\Device Parameters",
        s.replace('#', "\\")
    ))
}

/// 从 DeviceID 里取型号段（`DISPLAY#XMI3009#…` / `MONITOR\XMI3009\{guid}\0008` → `XMI3009`）。
fn model_from_id(device_id: &str) -> Option<String> {
    let s = device_id.trim_start_matches(r"\\?\");
    let parts: Vec<&str> = s.split(['#', '\\']).filter(|p| !p.is_empty()).collect();
    parts.get(1).map(|p| p.to_string())
}

/// 读 EDID：先按 DeviceID 直接拼；显示器类实例路径（本机返回 `MONITOR\型号\{guid}\序号`）不在 `Enum` 下，
/// 这时退回到按型号枚举 `Enum\DISPLAY\{型号}\*`。
fn read_edid(device_id: &str) -> Option<Vec<u8>> {
    let mut candidates = Vec::new();
    if let Some(p) = edid_path_from_id(device_id) {
        candidates.push(p);
    }
    if let Some(model) = model_from_id(device_id) {
        if let Some(k) = reg_open(&format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{model}")) {
            for sub in reg_subkeys(&k) {
                candidates.push(format!(
                    r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{model}\{sub}\Device Parameters"
                ));
            }
        }
    }
    for path in candidates {
        if let Some(key) = reg_open(&path) {
            if let Some(v) = reg_binary(&key, "EDID") {
                if v.len() >= 128 {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// 解析 EDID；返回显示器名称（0xFC 描述符）。
fn parse_edid(edid: &[u8], m: &mut MonitorInfo) -> String {
    if edid.len() < 128 {
        return String::new();
    }
    // 厂商码：字节 8-9（大端），3 个 5-bit 字母
    let code = u16::from_be_bytes([edid[8], edid[9]]);
    let letters: String = [(code >> 10) & 0x1F, (code >> 5) & 0x1F, code & 0x1F]
        .iter()
        .filter(|&&c| (1..=26).contains(&c))
        .map(|&c| (b'A' + (c as u8) - 1) as char)
        .collect();
    m.manufacturer_code = letters;
    m.week = edid[16] as i32;
    m.year = edid[17] as i32 + 1990;

    let mut friendly = String::new();
    for i in 0..4 {
        let d = &edid[54 + i * 18..54 + (i + 1) * 18];
        if d[0] == 0 && d[1] == 0 && d[2] == 0 {
            match d[3] {
                0xFC => {
                    let n = String::from_utf8_lossy(&d[5..18])
                        .trim_end_matches('\0')
                        .trim()
                        .to_string();
                    if !n.is_empty() {
                        friendly = n;
                    }
                }
                _ => {}
            }
        } else if m.width_cm == 0 {
            // 详细时序描述符：物理尺寸（mm）
            let h_mm = (d[12] as i32) | (((d[14] as i32) & 0xF0) << 4);
            let v_mm = (d[13] as i32) | (((d[14] as i32) & 0x0F) << 8);
            if h_mm > 0 && v_mm > 0 {
                m.width_cm = (h_mm + 5) / 10;
                m.height_cm = (v_mm + 5) / 10;
                let diag = ((h_mm as f64).powi(2) + (v_mm as f64).powi(2)).sqrt() / 25.4;
                m.size_inch = (diag * 10.0).round() / 10.0;
            }
        }
    }
    friendly
}

// ---------------------------------------------------------------- 显卡

/// 从 `VEN_xxxx&DEV_xxxx&SUBSYS_xxxxxxxx` 形式的串里补 PCI ID（只填空字段）。
fn fill_pci_ids(up: &str, gpu: &mut GpuInfo) {
    if gpu.pci_vendor_id.is_empty() {
        if let Some(p) = up.find("VEN_") {
            gpu.pci_vendor_id = up[p + 4..].chars().take(4).collect();
        }
    }
    if gpu.device_id.is_empty() {
        if let Some(p) = up.find("DEV_") {
            gpu.device_id = up[p + 4..].chars().take(4).collect();
        }
    }
    if gpu.subsystem.is_empty() {
        if let Some(p) = up.find("SUBSYS_") {
            gpu.subsystem = up[p + 7..].chars().take(8).collect();
        }
    }
}

/// 在 `Enum\PCI` 下按 VEN/DEV 找完整 PNP ID（实例键名本身含 SUBSYS）。
fn pnp_id_from_enum(vendor: &str, device: &str) -> Option<String> {
    let key = reg_open(r"SYSTEM\CurrentControlSet\Enum\PCI")?;
    let want = format!("VEN_{vendor}&DEV_{device}").to_uppercase();
    reg_subkeys(&key)
        .into_iter()
        .find(|s| s.to_uppercase().contains(&want))
}

fn collect_gpu(db: &HwDb) -> Option<GpuInfo> {
    let class = reg_open(DISPLAY_CLASS)?;
    let mut pick: Option<(String, String, String, Option<u64>)> = None; // (desc, matchingId, driver, qwMemorySize)
    for sub in reg_subkeys(&class) {
        if sub.len() != 4 || !sub.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Some(k) = reg_open(&format!(r"{DISPLAY_CLASS}\{sub}")) else {
            continue;
        };
        let desc = reg_string(&k, "DriverDesc").unwrap_or_default();
        if desc.is_empty() {
            continue;
        }
        let mid_match = reg_string(&k, "MatchingDeviceId").unwrap_or_default();
        let mid_hw = reg_string(&k, "HardwareID").unwrap_or_default();
        // 显卡的 SUBSYS 一般只在 HardwareID 里，MatchingDeviceId 常常只有 VEN/DEV。
        let mid = if mid_match.to_uppercase().contains("SUBSYS_") {
            mid_match
        } else if mid_hw.to_uppercase().contains("SUBSYS_") {
            mid_hw
        } else if !mid_match.is_empty() {
            mid_match
        } else {
            mid_hw
        };
        let driver = reg_string(&k, "DriverVersion").unwrap_or_default();
        let mem = reg_u64(&k, "HardwareInformation.qwMemorySize");
        let l = desc.to_lowercase();
        let is_nvidia = l.contains("nvidia") || mid.to_uppercase().contains("VEN_10DE");
        if is_nvidia {
            pick = Some((desc, mid, driver, mem));
            break;
        }
        if pick.is_none() && !l.contains("virtual") && !l.contains("basic display") && !l.contains("remote") {
            pick = Some((desc, mid, driver, mem));
        }
    }
    let (desc, mid, driver_reg, mem_reg) = pick?;
    let mut gpu = GpuInfo {
        name: desc,
        driver_version: driver_reg,
        ..Default::default()
    };

    // PCI ID：VEN_xxxx&DEV_xxxx&SUBSYS_xxxxxxxx
    let up = mid.to_uppercase();
    fill_pci_ids(&up, &mut gpu);

    // 显示类键的 MatchingDeviceId 常常只有 VEN/DEV；完整 PNP ID（含 SUBSYS）在 Enum\PCI 下。
    if gpu.subsystem.is_empty() && !gpu.pci_vendor_id.is_empty() && !gpu.device_id.is_empty() {
        if let Some(pnp) = pnp_id_from_enum(&gpu.pci_vendor_id, &gpu.device_id) {
            fill_pci_ids(&pnp.to_uppercase(), &mut gpu);
        }
    }
    if gpu.subsystem.len() == 8 {
        let sv = &gpu.subsystem[4..8];
        if let Some(partner) = db_get(&db.pci_vendors, sv) {
            gpu.partner = partner.clone();
        }
    }
    if gpu.partner.is_empty() {
        if let Some(v) = db_get(&db.pci_vendors, &gpu.pci_vendor_id) {
            gpu.partner = v.clone();
        }
    }
    if let Some(v) = db_get(&db.pci_vendors, &gpu.pci_vendor_id) {
        gpu.vendor = v.clone();
    }
    if gpu.vendor.is_empty() {
        gpu.vendor = gpu.pci_vendor_id.clone();
    }

    // NVML：现役用 nvidia-smi 的那几项
    let nvml = Nvml::new();
    if nvml.available() {
        let x = nvml.extras();
        if !x.driver_version.is_empty() {
            gpu.driver_version = x.driver_version;
        }
        gpu.memory_total_bytes = x.memory_total;
        gpu.power_limit_w = x.power_limit_w;
        gpu.pcie_gen = x.pcie_gen_max;
        gpu.pcie_width = x.pcie_width_max;
        gpu.vbios = x.vbios;
        gpu.compute_cap = x.compute_cap;
        gpu.architecture = x.architecture;
        gpu.part_number = x.part_number;
        if !nvml.name().is_empty() {
            gpu.name = nvml.name().to_string();
        }
    }
    if gpu.memory_total_bytes == 0 {
        if let Some(v) = mem_reg {
            gpu.memory_total_bytes = v;
        }
    }

    // 资料库：芯片 / 核心数 / 显存类型 / 位宽 / 容量
    let extra = db
        .gpus
        .iter()
        .find(|(k, _)| {
            if !gpu.device_id.is_empty() {
                k.eq_ignore_ascii_case(&gpu.device_id)
            } else {
                gpu.name.to_lowercase().contains(&k.to_lowercase())
            }
        })
        .map(|(_, v)| v.clone());
    if let Some(e) = extra {
        gpu.chip = e.chip.unwrap_or_default();
        gpu.cores = e.cores;
        gpu.memory_type = e.memory_type.unwrap_or_default();
        gpu.bus_width = e.bus_width;
        if gpu.memory_gb.is_none() {
            gpu.memory_gb = e.memory_gb;
        }
        if gpu.architecture.is_empty() {
            gpu.architecture = e.architecture.unwrap_or_default();
        }
        if gpu.part_number.is_empty() {
            gpu.part_number = e.part_number.unwrap_or_default();
        }
    }
    if gpu.memory_gb.is_none() && gpu.memory_total_bytes > 0 {
        gpu.memory_gb = Some(
            ((gpu.memory_total_bytes as f64) / 1024.0 / 1024.0 / 1024.0).round() as i32,
        );
    }
    // NVML 的 BoardPartNumber 在本机返回空串（rc=0 但值为空），现役这一项来自 `nvidia-smi -q`。
    // 只在缺失时跑一次并缓存——这是全模块唯一有意保留的子进程。
    if gpu.part_number.is_empty() {
        if let Some(p) = nvidia_smi_part_number() {
            gpu.part_number = p;
        }
    }

    Some(gpu)
}

/// 读 `nvidia-smi -q` 的 `GPU Part Number`（只在 NVML 给不出料号时调用，进程内缓存一次）。
fn nvidia_smi_part_number() -> Option<String> {
    static CACHE: OnceLock<Option<String>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let exe = std::path::Path::new(r"C:\Windows\System32\nvidia-smi.exe");
            if !exe.exists() {
                return None;
            }
            let out = std::process::Command::new(exe)
                .arg("-q")
                .creation_flags(0x0800_0000)
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some((_, rest)) = line.split_once("GPU Part Number") {
                    let v = rest.trim_start_matches([' ', ':', '\t']).trim().to_string();
                    if !v.is_empty() && !v.eq_ignore_ascii_case("N/A") {
                        return Some(v);
                    }
                }
            }
            None
        })
        .clone()
}

// ---------------------------------------------------------------- 内存配置摘要

static MEM_CONFIG: OnceLock<String> = OnceLock::new();

fn fmt_gb(bytes: u64) -> String {
    let v = bytes as f64 / 1073741824.0;
    let mut s = format!("{v:.1}");
    if s.ends_with(".0") {
        s.truncate(s.len() - 2);
    }
    format!("{s} GB")
}

/// 内存配置摘要，格式与现役 `MonitorService.MemConfig` 完全一致：
/// `2 × 16 GB DDR5-6200 · 双通道`（容量一致）/ `3 条共 48 GB DDR5-5600 · 双通道`（容量不一致）。
/// 结果进程内缓存一次。
pub fn mem_config_string() -> String {
    MEM_CONFIG.get_or_init(|| build_mem_config(&collect(false))).clone()
}

fn build_mem_config(hw: &HwInfo) -> String {
    let caps: Vec<u64> = hw
        .memory
        .as_ref()
        .map(|m| m.modules.iter().map(|x| x.capacity_bytes).collect())
        .unwrap_or_default();
    let caps: Vec<u64> = caps.into_iter().filter(|c| *c > 0).collect();
    if caps.is_empty() {
        // 现役兜底：系统总内存
        let total = hw.system.as_ref().map(|s| s.total_memory_bytes).unwrap_or(0);
        return if total > 0 { fmt_gb(total) } else { String::new() };
    }
    let total: u64 = caps.iter().sum();
    let generation = hw
        .memory
        .as_ref()
        .and_then(|m| m.modules.iter().rev().find(|x| !x.kind.is_empty()))
        .map(|x| x.kind.clone())
        .unwrap_or_default();
    let speed = hw
        .memory
        .as_ref()
        .and_then(|m| m.modules.iter().map(|x| x.speed_mt_s).max())
        .unwrap_or(0);
    let speed_str = if speed > 0 {
        if generation.is_empty() {
            format!("{speed} MT/s")
        } else {
            format!("{generation}-{speed}")
        }
    } else {
        generation.clone()
    };
    let uniform = caps.iter().all(|c| *c == caps[0]);
    let parts = if uniform {
        format!("{} × {}", caps.len(), fmt_gb(caps[0]))
    } else {
        crate::tf!("{} 条共 {}", caps.len(), fmt_gb(total))
    };
    let mut cfg = parts;
    if !speed_str.is_empty() {
        cfg.push(' ');
        cfg.push_str(&speed_str);
    }
    if caps.len() >= 2 {
        cfg.push_str(crate::i18n::tr(" · 双通道"));
    }
    cfg
}

// ---------------------------------------------------------------- 诊断

/// 诊断用：把 SMBIOS 里与硬件信息相关的结构体逐条打印（probe 用）。
pub fn debug_smbios() -> Vec<String> {
    let mut out = Vec::new();
    let Some(table) = smbios_table() else {
        out.push(crate::i18n::tr("读取 SMBIOS 失败").into());
        return out;
    };
    out.push(crate::tf!("SMBIOS 表长度 {} 字节", table.len()));
    for s in smbios_walk(&table) {
        match s.ty {
            0 => out.push(format!(
                "Type0 BIOS vendor={:?} version={:?} date={:?}",
                s.str_at(0x04),
                s.str_at(0x05),
                s.str_at(0x08)
            )),
            1 => out.push(format!(
                "Type1 System manufacturer={:?} product={:?} version={:?} sku={:?}",
                s.str_at(0x04),
                s.str_at(0x05),
                s.str_at(0x06),
                s.str_at(0x19)
            )),
            2 => out.push(format!(
                "Type2 Board manufacturer={:?} product={:?} version={:?} location={:?}",
                s.str_at(0x04),
                s.str_at(0x05),
                s.str_at(0x06),
                s.str_at(0x09)
            )),
            4 => out.push(format!(
                "Type4 CPU socket={:?} manufacturer={:?} version={:?} maxSpeed={} cores={} threads={} l1={} l2={} l3={}",
                s.str_at(0x04),
                s.str_at(0x07),
                s.str_at(0x10),
                s.u16_at(0x14),
                s.u8_at(0x23),
                s.u8_at(0x25),
                s.u16_at(0x1A),
                s.u16_at(0x1C),
                s.u16_at(0x1E)
            )),
            7 => {
                let raw = s.u16_at(0x09);
                let kb = if raw & 0x8000 != 0 {
                    (raw & 0x7FFF) as i32 * 64
                } else {
                    raw as i32
                };
                out.push(format!(
                    "Type7 Cache handle={:#06x} level={} installedSize={} KB",
                    s.u16_at(0x02),
                    s.u8_at(0x05),
                    kb
                ));
            }
            16 => out.push(format!(
                "Type16 Array handle={:#06x} deviceCount={} maxCapacity={} ext={}",
                s.u16_at(0x02),
                s.u16_at(0x0D),
                s.u32_at(0x07),
                {
                    let f = &s.formatted;
                    if f.len() >= 0x17 {
                        u64::from_le_bytes([
                            f[0x0F], f[0x10], f[0x11], f[0x12], f[0x13], f[0x14], f[0x15], f[0x16],
                        ])
                    } else {
                        0
                    }
                }
            )),
            17 => out.push(format!(
                "Type17 slot={:?} bank={:?} sizeRaw={:#06x} type={:#04x}({}) speed={} configured={} mfr={:?} part={:?}",
                s.str_at(0x10),
                s.str_at(0x11),
                s.u16_at(0x0C),
                s.u8_at(0x12),
                memory_type_name(s.u8_at(0x12)),
                s.u16_at(0x15),
                s.u16_at(0x21),
                s.str_at(0x17),
                s.str_at(0x1A)
            )),
            _ => {}
        }
    }
    out
}

/// 诊断：把某类 SMBIOS 结构体的格式化区按十六进制打印（排查字段偏移用）。
pub fn debug_raw(ty: u8) -> Vec<String> {
    let mut out = Vec::new();
    let Some(table) = smbios_table() else {
        out.push(crate::i18n::tr("读取 SMBIOS 失败").into());
        return out;
    };
    for s in smbios_walk(&table) {
        if s.ty != ty {
            continue;
        }
        let mut line = format!("Type{} len={} hex=", s.ty, s.formatted.len());
        for (i, b) in s.formatted.iter().enumerate() {
            if i % 16 == 0 {
                line.push_str(&format!("\n  {i:04x}: "));
            }
            line.push_str(&format!("{b:02x} "));
        }
        out.push(line);
    }
    out
}

/// 诊断：打印显示器枚举过程（适配器 / 显示器 / EDID 注册表路径）。
pub fn debug_monitors() -> Vec<String> {
    let mut out = Vec::new();
    for ai in 0..16u32 {
        let mut adapter: DisplayDeviceW = unsafe { std::mem::zeroed() };
        adapter.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), ai, &mut adapter, 0) } == 0 {
            break;
        }
        out.push(crate::tf!(
            "适配器[{ai}] name={:?} string={:?} flags={:#010x} id={:?}",
            wstr(&adapter.device_name),
            wstr(&adapter.device_string),
            adapter.state_flags,
            wstr(&adapter.device_id)
        ));
        let aw = sys::wide(&wstr(&adapter.device_name));
        for mi in 0..16u32 {
            let mut mon: DisplayDeviceW = unsafe { std::mem::zeroed() };
            mon.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
            if unsafe {
                EnumDisplayDevicesW(aw.as_ptr(), mi, &mut mon, EDD_GET_DEVICE_INTERFACE_NAME)
            } == 0
            {
                break;
            }
            let id = wstr(&mon.device_id);
            let edid_len = read_edid(&id).map(|v| v.len());
            out.push(crate::tf!(
                "  显示器[{mi}] name={:?} string={:?} flags={:#010x} id={id:?} edidLen={edid_len:?}",
                wstr(&mon.device_name),
                wstr(&mon.device_string),
                mon.state_flags
            ));
        }
    }
    out
}

/// 诊断：打印显示类注册表里每个子键的原始值（排查 PCI ID / 显存兜底用）。
pub fn debug_gpu_registry() -> Vec<String> {
    let mut out = Vec::new();
    let Some(class) = reg_open(DISPLAY_CLASS) else {
        out.push(crate::i18n::tr("打不开显示类注册表键").into());
        return out;
    };
    for sub in reg_subkeys(&class) {
        let Some(k) = reg_open(&format!(r"{DISPLAY_CLASS}\{sub}")) else {
            continue;
        };
        let desc = reg_string(&k, "DriverDesc").unwrap_or_default();
        if desc.is_empty() {
            continue;
        }
        out.push(format!(
            "[{sub}] desc={desc:?} matching={:?} hardwareID={:?} driver={:?} qwMemorySize={:?}",
            reg_string(&k, "MatchingDeviceId"),
            reg_string(&k, "HardwareID"),
            reg_string(&k, "DriverVersion"),
            reg_u64(&k, "HardwareInformation.qwMemorySize")
        ));
    }
    out
}
