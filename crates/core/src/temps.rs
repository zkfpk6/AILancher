//! 硬件温度（对应现役 `HardwareTemps.cs`）。
//!
//! 现役用 LibreHardwareMonitor（.NET）读 CPU / 内存 / 磁盘温度。Rust 版没有等价库，
//! 改用不需要驱动的系统接口：能读到就填，读不到就留空（`None`），不影响其它监控项。
//!
//! - 显卡温度 / 功耗 → NVML（见 [`crate::nvml`]，已在监控快照里）；
//! - 磁盘温度 → `IOCTL_STORAGE_QUERY_PROPERTY`：
//!   1. `StorageDeviceTemperatureProperty`（Win10 1903+，storahci / stornvme 都支持）；
//!   2. 兜底 `StorageDeviceProtocolSpecificProperty` + NVMe SMART/Health Log Page(0x02)，
//!      读 Composite Temperature（开尔文）。
//!   按「卷 → 物理盘号 → 温度 / 型号 / 总线类型」映射，需要管理员权限；
//! - CPU 温度 → PDH `\Thermal Zone Information(*)\Temperature`（ACPI 热区，与现役兜底一致；
//!   多数桌面主板不暴露该计数器，读不到就留空）；
//! - 内存温度 → 需要 SMBus 驱动，没有免驱方案，留空。
//!
//! 常量与结构体布局以 `windows-sys` 的 `Win32/System/Ioctl` 定义为准：
//! `StorageDeviceTemperatureProperty = 52`、`StorageDeviceProtocolSpecificProperty = 50`、
//! `STORAGE_TEMPERATURE_DATA_DESCRIPTOR` 头 24 字节、`STORAGE_TEMPERATURE_INFO` 16 字节。

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use crate::pdh::{PdhCounter, PdhQuery};
use crate::proc;
use crate::sys::{self, HANDLE, INVALID_HANDLE_VALUE};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: HANDLE,
    ) -> HANDLE;
    fn DeviceIoControl(
        device: HANDLE,
        code: u32,
        in_buf: *const c_void,
        in_len: u32,
        out_buf: *mut c_void,
        out_len: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(handle: HANDLE) -> i32;
    fn GetLastError() -> u32;
}

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

/// `CTL_CODE(IOCTL_STORAGE_BASE, 0x0500, METHOD_BUFFERED, FILE_ANY_ACCESS)`。
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
/// `CTL_CODE(IOCTL_STORAGE_BASE, 0x0420, METHOD_BUFFERED, FILE_ANY_ACCESS)`。
const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;

const STORAGE_DEVICE_PROPERTY: u32 = 0;
/// `StorageDeviceProtocolSpecificProperty`（NVMe Log Page 兜底用）。
const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 50;
/// `StorageDeviceTemperatureProperty`（Win10 1903+）。
const STORAGE_DEVICE_TEMPERATURE_PROPERTY: u32 = 52;
const PROPERTY_STANDARD_QUERY: u32 = 0;

const PROTOCOL_TYPE_NVME: u32 = 3;
const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
/// NVMe SMART / Health Information 日志页。
const NVME_LOG_PAGE_HEALTH: u32 = 0x02;
/// `sizeof(STORAGE_PROTOCOL_SPECIFIC_DATA)`。
const PROTOCOL_SPECIFIC_DATA_SIZE: u32 = 40;

fn open(path: &str, access: u32) -> Option<HANDLE> {
    let w = sys::wide(path);
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(h)
    }
}

/// 先用「零访问权限」打开（查询类 ioctl 不需要读写），失败再用 `GENERIC_READ`。
fn open_device(path: &str) -> Option<HANDLE> {
    open(path, 0).or_else(|| open(path, GENERIC_READ))
}

/// 返回（是否成功，返回字节数，失败时的 GetLastError）。
fn ioctl_raw(h: HANDLE, code: u32, input: &[u8], out: &mut [u8]) -> (bool, u32, u32) {
    let mut ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            code,
            input.as_ptr() as *const c_void,
            input.len() as u32,
            out.as_mut_ptr() as *mut c_void,
            out.len() as u32,
            &mut ret,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        (false, 0, unsafe { GetLastError() })
    } else {
        (true, ret, 0)
    }
}

fn ioctl(h: HANDLE, code: u32, input: &[u8], out: &mut [u8]) -> Option<u32> {
    let (ok, ret, _) = ioctl_raw(h, code, input, out);
    if ok {
        Some(ret)
    } else {
        None
    }
}

fn u16_at(buf: &[u8], off: usize) -> u16 {
    if buf.len() < off + 2 {
        return 0;
    }
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn u32_at(buf: &[u8], off: usize) -> u32 {
    if buf.len() < off + 4 {
        return 0;
    }
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn i16_at(buf: &[u8], off: usize) -> i16 {
    if buf.len() < off + 2 {
        return 0;
    }
    i16::from_le_bytes([buf[off], buf[off + 1]])
}

fn ascii_at(buf: &[u8], off: usize) -> String {
    if off == 0 || off >= buf.len() {
        return String::new();
    }
    let end = buf[off..]
        .iter()
        .position(|b| *b == 0)
        .map(|p| off + p)
        .unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[off..end]).trim().to_string()
}

/// `STORAGE_PROPERTY_QUERY`（12 字节：PropertyId + QueryType + AdditionalParameters）。
fn query(property_id: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0..4].copy_from_slice(&property_id.to_le_bytes());
    b[4..8].copy_from_slice(&PROPERTY_STANDARD_QUERY.to_le_bytes());
    b
}

/// 卷（如 `C:`）→ 物理盘号。
fn volume_device_number(letter: &str) -> Option<u32> {
    let h = open(&format!(r"\\.\{letter}"), 0)?;
    let mut out = [0u8; 12];
    let r = ioctl(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out);
    unsafe { CloseHandle(h) };
    r?;
    Some(u32_at(&out, 4))
}

#[derive(Debug, Clone, Default)]
pub struct DriveInfo {
    pub temp: Option<f64>,
    pub model: Option<String>,
    pub media: Option<String>,
    /// 温度来源：`device`（StorageDeviceTemperatureProperty）/ `nvme-log`（SMART 日志页）/ 空。
    pub temp_src: String,
}

fn bus_name(bus: u32) -> Option<String> {
    Some(
        match bus {
            1 => "SCSI",
            2 => "ATAPI",
            3 => "ATA",
            5 => "SSA",
            6 => "Fibre",
            7 => "USB",
            8 => "RAID",
            9 => "iSCSI",
            10 => "SAS",
            11 => "SATA",
            12 => "NVDIMM",
            13 => "Spaces",
            14 => "Virtual",
            15 => "FileBackedVirtual",
            16 => "StorageSpaces",
            17 => "NVMe",
            18 => "SCM",
            19 => "UFS",
            _ => return None,
        }
        .to_string(),
    )
}

/// `StorageDeviceTemperatureProperty`：返回（温度，诊断串）。
fn device_temperature(h: HANDLE) -> (Option<f64>, String) {
    let mut out = [0u8; 512];
    let (ok, ret, err) = ioctl_raw(
        h,
        IOCTL_STORAGE_QUERY_PROPERTY,
        &query(STORAGE_DEVICE_TEMPERATURE_PROPERTY),
        &mut out,
    );
    if !ok {
        return (None, crate::tf!("temp(52) ioctl 失败 err={err}"));
    }
    if ret < 28 {
        return (None, crate::tf!("temp(52) 返回过短 ret={ret}"));
    }
    let version = u32_at(&out, 0);
    let info_count = u16_at(&out, 12) as usize;
    if version < 1 || info_count == 0 {
        return (
            None,
            format!("temp(52) version={version} infoCount={info_count}"),
        );
    }
    for i in 0..info_count.min(8) {
        // STORAGE_TEMPERATURE_INFO：Index(0,u16) Temperature(2,i16) …
        let t = i16_at(&out, 24 + i * 16 + 2) as f64;
        if t > 1.0 && t < 125.0 {
            return (Some(t), format!("temp(52) ok ret={ret} info={i}"));
        }
    }
    (None, crate::tf!("temp(52) 无有效温度 ret={ret}"))
}

/// NVMe SMART/Health 日志页兜底：返回（温度，诊断串）。
fn nvme_log_temperature(h: HANDLE) -> (Option<f64>, String) {
    let mut diag = String::new();
    for sub in [0u32, 0xFFFF_FFFF] {
        // STORAGE_PROPERTY_QUERY(8) + STORAGE_PROTOCOL_SPECIFIC_DATA(40)
        let mut input = [0u8; 48];
        input[0..4].copy_from_slice(&STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY.to_le_bytes());
        input[4..8].copy_from_slice(&PROPERTY_STANDARD_QUERY.to_le_bytes());
        let d = 8usize;
        input[d..d + 4].copy_from_slice(&PROTOCOL_TYPE_NVME.to_le_bytes());
        input[d + 4..d + 8].copy_from_slice(&NVME_DATA_TYPE_LOG_PAGE.to_le_bytes());
        input[d + 8..d + 12].copy_from_slice(&NVME_LOG_PAGE_HEALTH.to_le_bytes());
        input[d + 12..d + 16].copy_from_slice(&sub.to_le_bytes());
        input[d + 16..d + 20].copy_from_slice(&PROTOCOL_SPECIFIC_DATA_SIZE.to_le_bytes());
        input[d + 20..d + 24].copy_from_slice(&512u32.to_le_bytes());
        // FixedProtocolReturnData 保持 0。

        let mut out = [0u8; 1024];
        let (ok, ret, err) = ioctl_raw(h, IOCTL_STORAGE_QUERY_PROPERTY, &input, &mut out);
        if !ok {
            diag.push_str(&format!("nvme-log(sub={sub:#x}) err={err} "));
            continue;
        }
        if ret < 48 + 3 {
            diag.push_str(&crate::tf!("nvme-log(sub={sub:#x}) ret={ret} 过短 "));
            continue;
        }
        let version = u32_at(&out, 0);
        // STORAGE_PROTOCOL_DATA_DESCRIPTOR：Version(0) Size(4) ProtocolSpecificData(8…)
        let data_off = u32_at(&out, 8 + 16) as usize; // ProtocolDataOffset
        let data_len = u32_at(&out, 8 + 20) as usize; // ProtocolDataLength
        let start = 8 + data_off;
        if version < 1 || data_len < 3 || start + 3 > ret as usize {
            diag.push_str(&format!(
                "nvme-log(sub={sub:#x}) version={version} off={data_off} len={data_len} "
            ));
            continue;
        }
        // SMART/Health：CriticalWarning(0) + CompositeTemperature(1..2, 开尔文)
        let kelvin = u16_at(&out, start + 1) as f64;
        let c = kelvin - 273.15;
        if c > 1.0 && c < 125.0 {
            return (Some(c), format!("nvme-log ok kelvin={kelvin:.0}"));
        }
        diag.push_str(&format!("nvme-log(sub={sub:#x}) kelvin={kelvin:.0} "));
    }
    (None, diag)
}

/// 读一块物理盘的温度 / 型号 / 总线类型。
fn physical_drive(n: u32) -> DriveInfo {
    let mut info = DriveInfo::default();
    let Some(h) = open_device(&format!(r"\\.\PhysicalDrive{n}")) else {
        return info;
    };

    // STORAGE_DEVICE_DESCRIPTOR：VendorIdOffset(12) ProductIdOffset(16) … BusType(28)
    let mut desc = [0u8; 1024];
    if let Some(ret) = ioctl(
        h,
        IOCTL_STORAGE_QUERY_PROPERTY,
        &query(STORAGE_DEVICE_PROPERTY),
        &mut desc,
    ) {
        if ret >= 36 {
            let vendor = ascii_at(&desc, u32_at(&desc, 12) as usize);
            let product = ascii_at(&desc, u32_at(&desc, 16) as usize);
            let model = format!("{vendor} {product}").trim().to_string();
            if !model.is_empty() {
                info.model = Some(model);
            }
            info.media = bus_name(u32_at(&desc, 28));
        }
    }

    let (t, _) = device_temperature(h);
    if let Some(t) = t {
        info.temp = Some(t);
        info.temp_src = "device".into();
    } else if info.media.as_deref() == Some("NVMe") {
        let (t, _) = nvme_log_temperature(h);
        if let Some(t) = t {
            info.temp = Some(t);
            info.temp_src = "nvme-log".into();
        }
    }

    unsafe { CloseHandle(h) };
    info
}

/// 诊断：把一块物理盘的温度查询过程逐条打印出来（probe 用）。
pub fn debug_physical(n: u32) -> Vec<String> {
    let mut out = Vec::new();
    let path = format!(r"\\.\PhysicalDrive{n}");
    let Some(h) = open_device(&path) else {
        out.push(crate::tf!("{path} 打开失败"));
        return out;
    };
    let (t, d1) = device_temperature(h);
    out.push(format!("{path} device_temperature -> {t:?}  [{d1}]"));
    let (t2, d2) = nvme_log_temperature(h);
    out.push(format!("{path} nvme_log_temperature -> {t2:?}  [{d2}]"));
    let mut desc = [0u8; 1024];
    if let Some(ret) = ioctl(
        h,
        IOCTL_STORAGE_QUERY_PROPERTY,
        &query(STORAGE_DEVICE_PROPERTY),
        &mut desc,
    ) {
        out.push(format!(
            "{path} descriptor ret={ret} bus={} model={:?}",
            u32_at(&desc, 28),
            ascii_at(&desc, u32_at(&desc, 16) as usize)
        ));
    }
    unsafe { CloseHandle(h) };
    out
}

#[derive(Debug, Clone, Default)]
pub struct TempSnap {
    /// CPU 温度 °C。
    pub cpu: Option<f64>,
    /// `acpi` = ACPI 热区兜底；空串 = 无数据。
    pub cpu_src: String,
    /// 内存条温度 °C（来自 HWiNFO SM2 的 DIMM/TSOD 传感器；无源时为 None）。
    pub mem: Option<f64>,
    pub mem_src: String,
    /// 盘符（含冒号，大写）→ 温度 °C。
    pub disk_temp: HashMap<String, f64>,
    /// 盘符 → 型号。
    pub disk_model: HashMap<String, String>,
    /// 盘符 → 总线类型（NVMe / SATA / …）。
    pub disk_media: HashMap<String, String>,
}

pub struct Temps {
    acpi: Option<(PdhQuery, PdhCounter)>,
    acpi_tried: bool,
    /// 盘符 → 物理盘号。
    map: Vec<(String, u32)>,
    map_at: Option<Instant>,
}

impl Default for Temps {
    fn default() -> Self {
        Self::new()
    }
}

impl Temps {
    pub fn new() -> Self {
        Self {
            acpi: None,
            acpi_tried: false,
            map: Vec::new(),
            map_at: None,
        }
    }

    fn refresh_map(&mut self) {
        let now = Instant::now();
        if self
            .map_at
            .map(|t| now.duration_since(t) < Duration::from_secs(30))
            .unwrap_or(false)
        {
            return;
        }
        self.map_at = Some(now);
        let mask = unsafe { sys::GetLogicalDrives() };
        let mut map = Vec::new();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = format!("{}:", (b'A' + i as u8) as char);
            let has_space = proc::disk_space(&letter)
                .map(|(total, _)| total > 0)
                .unwrap_or(false);
            if !has_space {
                continue;
            }
            if let Some(n) = volume_device_number(&letter) {
                map.push((letter, n));
            }
        }
        self.map = map;
    }

    pub fn update(&mut self) -> TempSnap {
        let mut snap = TempSnap::default();

        self.refresh_map();
        let mut cache: HashMap<u32, DriveInfo> = HashMap::new();
        for (letter, n) in &self.map {
            let info = cache.entry(*n).or_insert_with(|| physical_drive(*n));
            if let Some(t) = info.temp {
                snap.disk_temp.insert(letter.clone(), t);
            }
            if let Some(m) = info.model.as_ref() {
                snap.disk_model.insert(letter.clone(), m.clone());
            }
            if let Some(m) = info.media.as_ref() {
                snap.disk_media.insert(letter.clone(), m.clone());
            }
        }

        // 1) 优先 HWiNFO SM2 共享内存：真实 CPU (Tctl/Tdie) 与 DDR5 DIMM 温度（免驱、只读、无子进程）。
        if let Some(sm2) = read_sm2_temps() {
            if let Some(c) = sm2.cpu {
                snap.cpu = Some((c * 10.0).round() / 10.0);
                snap.cpu_src = "hwinfo".into();
            }
            if let Some(m) = sm2.mem {
                snap.mem = Some(m);
                snap.mem_src = "hwinfo-dimm".into();
            }
        }

        // 2) ACPI 热区兜底（开尔文 → 摄氏度）：剔除主板 DSDT 假热区（实测 TZ10 恒报 16.85°C 且临界跳闸 20.85°C）。
        if snap.cpu.is_none() {
            if self.acpi.is_none() && !self.acpi_tried {
                self.acpi_tried = true;
                if let Some(q) = PdhQuery::new() {
                    if let Some(c) = q.add(r"\Thermal Zone Information(*)\Temperature") {
                        self.acpi = Some((q, c));
                    }
                }
            }
            if let Some((q, c)) = self.acpi.as_ref() {
                if q.collect() {
                    for (_, v) in c.read_array() {
                        let celsius = v - 273.15;
                        if (25.0..=105.0).contains(&celsius) {
                            snap.cpu = Some((celsius * 10.0).round() / 10.0);
                            snap.cpu_src = "acpi".into();
                            break;
                        }
                    }
                }
            }
        }

        snap
    }
}

/// `CTL_CODE(IOCTL_DISK_BASE, 0x0017, METHOD_BUFFERED, FILE_READ_ACCESS)`
/// = `(7 << 16) | (FILE_READ_ACCESS << 14) | (0x17 << 2)` = `0x0007405C`。
const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;

/// 硬件信息页要用的物理盘清单（现役走 `MSFT_PhysicalDisk` + `Win32_DiskDrive`）。
#[derive(Debug, Clone, Default)]
pub struct PhysDisk {
    pub index: u32,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    /// 总线类型（NVMe / SATA / USB …）。
    pub bus: String,
    pub size_bytes: u64,
    /// 挂在这块盘上的卷（`C:` 这样的盘符，含冒号）。
    pub letters: Vec<String>,
    pub temp: Option<f64>,
    pub temp_src: String,
    /// 容量查询诊断（ioctl 返回码 / 错误码）。
    pub size_src: String,
}

/// 枚举物理盘：型号 / 序列号 / 固件 / 总线 / 容量 / 盘符 / 温度。
/// 需要管理员权限；打不开的盘号直接跳过。
pub fn physical_disks() -> Vec<PhysDisk> {
    let mut letters: HashMap<u32, Vec<String>> = HashMap::new();
    let mask = unsafe { sys::GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i as u8) as char);
        if let Some(n) = volume_device_number(&letter) {
            letters.entry(n).or_default().push(letter);
        }
    }

    let mut out = Vec::new();
    for n in 0..32u32 {
        let Some(h) = open_device(&format!(r"\\.\PhysicalDrive{n}")) else {
            continue;
        };
        let mut d = PhysDisk {
            index: n,
            ..Default::default()
        };
        // STORAGE_DEVICE_DESCRIPTOR：VendorId(12) ProductId(16) Revision(20) Serial(24) BusType(28)
        let mut desc = [0u8; 1024];
        if let Some(ret) = ioctl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query(STORAGE_DEVICE_PROPERTY),
            &mut desc,
        ) {
            if ret >= 36 {
                let vendor = ascii_at(&desc, u32_at(&desc, 12) as usize);
                let product = ascii_at(&desc, u32_at(&desc, 16) as usize);
                d.model = format!("{vendor} {product}").trim().to_string();
                d.firmware = ascii_at(&desc, u32_at(&desc, 20) as usize);
                d.serial = ascii_at(&desc, u32_at(&desc, 24) as usize);
                d.bus = bus_name(u32_at(&desc, 28)).unwrap_or_default();
            }
        }
        let mut len = [0u8; 8];
        let (ok, ret, err) = ioctl_raw(h, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut len);
        d.size_src = crate::tf!("零权限句柄 ok={ok} ret={ret} err={err}");
        if ok && ret >= 8 {
            d.size_bytes = u64::from_le_bytes(len);
        } else if let Some(h2) = open(&format!(r"\\.\PhysicalDrive{n}"), GENERIC_READ) {
            // 这个 ioctl 的 CTL_CODE 要求 FILE_READ_ACCESS，零权限句柄会被拒。
            let (ok2, ret2, err2) = ioctl_raw(h2, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut len);
            d.size_src
                .push_str(&crate::tf!(" | 读权限句柄 ok={ok2} ret={ret2} err={err2}"));
            if ok2 && ret2 >= 8 {
                d.size_bytes = u64::from_le_bytes(len);
            }
            unsafe { CloseHandle(h2) };
        }
        let (t, _) = device_temperature(h);
        if let Some(t) = t {
            d.temp = Some(t);
            d.temp_src = "device".into();
        } else if d.bus == "NVMe" {
            let (t, _) = nvme_log_temperature(h);
            if let Some(t) = t {
                d.temp = Some(t);
                d.temp_src = "nvme-log".into();
            }
        }
        unsafe { CloseHandle(h) };

        d.letters = letters.remove(&n).unwrap_or_default();
        d.letters.sort();
        if !d.model.is_empty() || d.size_bytes > 0 {
            out.push(d);
        }
    }
    out.sort_by_key(|d| d.index);
    out
}

// ============================================================================
// HWiNFO Shared Memory (SM2) 只读解析器
// 布局依据公开 SM2 契约（Hwinfo.SharedMemory.Net 开源实现）：
//   头 44 字节（Pack=1）：
//     +0  u32 dwSignature('HWiN'=0x6E695748)  +4 u32 dwVersion  +8 u32 dwRevision
//     +12 i64 PollTime(秒)  +20 u32 SensorOffset  +24 u32 SensorStride
//     +28 u32 SensorCount   +32 u32 ReadingOffset +36 u32 ReadingStride
//     +40 u32 ReadingCount
//   Sensor 元素（最小 264 字节，按头里的 stride 跨步）：
//     +0 u32 Id  +4 u32 Instance  +8 char[128] NameOrig  +136 char[128] NameUser
//   Reading 元素（最小 316 字节，按头里的 stride 跨步）：
//     +0 u32 Type(1=温度)  +4 u32 SensorIndex  +8 u32 ReadingId
//     +12 char[128] LabelOrig  +140 char[128] LabelUser  +268 char[16] Unit
//     +284 f64 Value（未对齐，按字节读取）
// ============================================================================

#[derive(Default, Clone, Debug)]
pub struct Sm2Temps {
    pub cpu: Option<f64>,
    pub mem: Option<f64>,
}

struct Sm2RawReading {
    rtype: u32,
    label: String,
    unit: String,
    sensor_name: String,
    value: f64,
}

fn sm2_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn sm2_i64(b: &[u8], off: usize) -> Option<i64> {
    let s = b.get(off..off + 8)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(s);
    Some(i64::from_le_bytes(a))
}

fn sm2_f64(b: &[u8], off: usize) -> Option<f64> {
    let s = b.get(off..off + 8)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(s);
    Some(f64::from_bits(u64::from_le_bytes(a)))
}

fn sm2_str(b: &[u8], off: usize, max_len: usize) -> Option<String> {
    let s = b.get(off..off + max_len)?;
    let end = s.iter().position(|&c| c == 0).unwrap_or(max_len);
    Some(String::from_utf8_lossy(&s[..end]).trim().to_string())
}

/// 纯函数：从 SM2 字节缓冲解析 CPU Tctl/Package 温度与 DDR5 内存条温度（带边界校验，供单元测试直测）。
fn parse_sm2(buf: &[u8]) -> Option<Sm2Temps> {
    if buf.len() < 44 {
        return None;
    }
    let sensor_off = sm2_u32(buf, 20)? as usize;
    let sensor_stride = sm2_u32(buf, 24)? as usize;
    let sensor_num = sm2_u32(buf, 28)? as usize;
    let read_off = sm2_u32(buf, 32)? as usize;
    let read_stride = sm2_u32(buf, 36)? as usize;
    let read_num = sm2_u32(buf, 40)? as usize;

    if sensor_stride < 264 || sensor_stride > 8192 || read_stride < 316 || read_stride > 8192 {
        return None;
    }
    if sensor_num > 65_536 || read_num > 262_144 {
        return None;
    }
    let sensor_end = sensor_off.checked_add(sensor_stride.checked_mul(sensor_num)?)?;
    let read_end = read_off.checked_add(read_stride.checked_mul(read_num)?)?;
    if sensor_end > buf.len() || read_end > buf.len() {
        return None;
    }

    let mut sensor_names: Vec<String> = Vec::with_capacity(sensor_num);
    for i in 0..sensor_num {
        let base = sensor_off + i * sensor_stride;
        let orig = sm2_str(buf, base + 8, 128).unwrap_or_default();
        let user = sm2_str(buf, base + 136, 128).unwrap_or_default();
        sensor_names.push(if !user.is_empty() { user } else { orig });
    }

    let mut cpu_best = 0u8; // 0=none, 1=generic cpu temp, 2=package, 3=Tctl
    let mut cpu_val: Option<f64> = None;
    let mut mem_vals: Vec<f64> = Vec::new();

    for i in 0..read_num {
        let base = read_off + i * read_stride;
        let Some(rtype) = sm2_u32(buf, base) else { continue };
        if rtype != 1 {
            continue; // 只取温度类读数
        }
        let sidx = sm2_u32(buf, base + 4).unwrap_or(u32::MAX) as usize;
        let sensor_name = sensor_names.get(sidx).cloned().unwrap_or_default();
        let lorig = sm2_str(buf, base + 12, 128).unwrap_or_default();
        let luser = sm2_str(buf, base + 140, 128).unwrap_or_default();
        let label = if !luser.is_empty() { luser } else { lorig };
        let unit = sm2_str(buf, base + 268, 16).unwrap_or_default();
        let Some(value) = sm2_f64(buf, base + 284) else { continue };
        if !value.is_finite() {
            continue;
        }
        let ll = label.to_ascii_lowercase();
        let sl = sensor_name.to_ascii_lowercase();
        let r = Sm2RawReading { rtype, label: ll.clone(), unit: unit.to_ascii_lowercase(), sensor_name: sl.clone(), value };
        let _ = r.rtype;
        let _ = &r.unit;
        let _ = r.sensor_name;

        // ---- CPU 温度匹配（优先 Tctl/Tdie，其次 CPU Package） ----
        let looks_cpu_sensor = sl.contains("cpu") || sl.contains("ryzen") || sl.contains("core") || sl.contains("processor");
        let not_other_sensor = !sl.contains("gpu") && !sl.contains("vga") && !sl.contains("nvidia") && !sl.contains("geforce") && !sl.contains("radeon")
            && !sl.contains("ssd") && !sl.contains("nvme") && !sl.contains("hdd") && !sl.contains("drive") && !sl.contains("pch")
            && !sl.contains("chipset") && !ll.contains("ssd") && !ll.contains("nvme") && !ll.contains("pch") && !ll.contains("gpu");
        if (5.0..=115.0).contains(&value) && not_other_sensor {
            if ll.contains("tctl") && (looks_cpu_sensor || ll.contains("cpu")) {
                if cpu_best < 3 {
                    cpu_best = 3;
                    cpu_val = Some(value);
                }
            } else if (ll.contains("cpu package") || ll.contains("package temperature") || ll == "cpu" || ll.contains("cpu temperature"))
                && looks_cpu_sensor && cpu_best < 2
            {
                cpu_best = 2;
                cpu_val = Some(value);
            } else if looks_cpu_sensor && (ll.contains("temperature") || ll.contains("temp")) && cpu_best < 1 {
                cpu_best = 1;
                cpu_val = Some(value);
            }
        }

        // ---- DDR5 / DIMM 内存条温度匹配 ----
        let mem_lbl = ll.starts_with("dimm")
            || ll.contains("tsod")
            || ll.contains("memory module temperature")
            || (sl.contains("dimm") && (ll.contains("temp") || ll.contains(crate::i18n::tr("温度"))))
            || (sl.contains("memory module") && ll.contains("temp"))
            || (ll.contains("memory temperature") && not_other_sensor);
        if mem_lbl && !ll.contains("gpu") && !ll.contains("cpu") && !ll.contains("ssd") && !ll.contains("nvme") && (5.0..=105.0).contains(&value) {
            mem_vals.push(value);
        }
    }

    let mem = if mem_vals.is_empty() {
        None
    } else {
        Some((mem_vals.iter().sum::<f64>() / mem_vals.len() as f64 * 10.0).round() / 10.0)
    };

    Some(Sm2Temps { cpu: cpu_val, mem })
}

mod sm2_sys {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct MemBasicInfo {
        pub base_address: *mut c_void,
        pub allocation_base: *mut c_void,
        pub allocation_protect: u32,
        pub partition_id: u16,
        pub region_size: usize,
        pub state: u32,
        pub protect: u32,
        pub ty: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        pub fn MapViewOfFile(h: *mut c_void, access: u32, off_high: u32, off_low: u32, bytes: usize) -> *mut c_void;
        pub fn UnmapViewOfFile(addr: *const c_void) -> i32;
        pub fn VirtualQuery(addr: *const c_void, buf: *mut MemBasicInfo, len: usize) -> usize;
        pub fn CloseHandle(h: *mut c_void) -> i32;
    }
}

fn read_sm2_temps() -> Option<Sm2Temps> {
    for name in ["Global\\HWiNFO_SENS_SM2", "HWiNFO_SENS_SM2", "Global\\HWiNFO_SENSORS_SM2"] {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let h = sm2_sys::OpenFileMappingW(0x0004, 0, wide.as_ptr()); // FILE_MAP_READ
            if h.is_null() {
                continue;
            }
            let p = sm2_sys::MapViewOfFile(h, 0x0004, 0, 0, 0);
            if p.is_null() {
                sm2_sys::CloseHandle(h);
                continue;
            }
            let mut info = sm2_sys::MemBasicInfo::default();
            let q = sm2_sys::VirtualQuery(p, &mut info, std::mem::size_of::<sm2_sys::MemBasicInfo>());
            let region = info.region_size;
            let mut result = None;
            if q > 0 && region >= 44 && region <= 64 * 1024 * 1024 {
                // 双读头校验避免 HWiNFO 更新中途撕裂
                for _attempt in 0..4 {
                    let h1 = std::slice::from_raw_parts(p as *const u8, 44);
                    let poll1 = sm2_i64(h1, 12);
                    let ro1 = sm2_u32(h1, 32);
                    let rnum1 = sm2_u32(h1, 40);
                    if poll1 == Some(0) {
                        break;
                    }
                    let snap_bytes = std::slice::from_raw_parts(p as *const u8, region).to_vec();
                    let h2 = std::slice::from_raw_parts(p as *const u8, 44);
                    if sm2_i64(h2, 12) == poll1 && sm2_u32(h2, 32) == ro1 && sm2_u32(h2, 40) == rnum1 {
                        result = parse_sm2(&snap_bytes);
                        break;
                    }
                }
            }
            sm2_sys::UnmapViewOfFile(p);
            sm2_sys::CloseHandle(h);
            if result.is_some() {
                return result;
            }
        }
    }
    None
}

#[cfg(test)]
mod sm2_tests {
    #[test]
    fn parses_cpu_tctl_and_ddr5_dimms_from_sm2() {
        let sensor_stride = 264usize;
        let read_stride = 316usize;
        let sensor_off = 44usize;
        let read_off = sensor_off + sensor_stride * 3;
        let total = read_off + read_stride * 4;
        let mut b = vec![0u8; total];
        // header
        b[0..4].copy_from_slice(&0x6E695748u32.to_le_bytes());
        b[12..20].copy_from_slice(&1_700_000_000i64.to_le_bytes());
        b[20..24].copy_from_slice(&(sensor_off as u32).to_le_bytes());
        b[24..28].copy_from_slice(&(sensor_stride as u32).to_le_bytes());
        b[28..32].copy_from_slice(&3u32.to_le_bytes());
        b[32..36].copy_from_slice(&(read_off as u32).to_le_bytes());
        b[36..40].copy_from_slice(&(read_stride as u32).to_le_bytes());
        b[40..44].copy_from_slice(&4u32.to_le_bytes());

        let put_str = |b: &mut [u8], off: usize, s: &str| {
            let bytes = s.as_bytes();
            b[off..off + bytes.len()].copy_from_slice(bytes);
        };
        put_str(&mut b, sensor_off + 8, "CPU [#0]: AMD Ryzen 7 9800X3D");
        let s1 = sensor_off + sensor_stride;
        put_str(&mut b, s1 + 8, "DDR5 DIMM");
        put_str(&mut b, sensor_off + sensor_stride * 2 + 8, "GPU [#0]: NVIDIA GeForce RTX");

        let mut add_read = |idx: usize, sidx: u32, label: &str, unit: &str, val: f64| {
            let base = read_off + idx * read_stride;
            b[base..base + 4].copy_from_slice(&1u32.to_le_bytes()); // Temp
            b[base + 4..base + 8].copy_from_slice(&sidx.to_le_bytes());
            put_str(&mut b, base + 12, label);
            put_str(&mut b, base + 268, unit);
            b[base + 284..base + 292].copy_from_slice(&val.to_le_bytes());
        };
        add_read(0, 0, "CPU (Tctl/Tdie)", "°C", 53.25);
        add_read(1, 1, "DIMM0", "°C", 40.0);
        add_read(2, 1, "DIMM1", "°C", 44.0);
        // 干扰项：GPU 温度不能被当 CPU
        add_read(3, 2, "GPU Temperature", "°C", 61.0);

        let t = super::parse_sm2(&b).expect("sm2 parsed");
        assert_eq!(t.cpu, Some(53.25), "cpu Tctl picked, not GPU");
        assert_eq!(t.mem, Some(42.0), "average of 40 and 44");
    }
}
