//! NVIDIA NVML 动态加载（`C:\Windows\System32\nvml.dll`）。
//!
//! 与现役 `NvmlGpu.cs` 相同的函数集；初始化失败时 `available = false`，上层不报错、只是没有显卡数据。
//! 动态加载而不是链接，保证没有 NVIDIA 驱动的机器也能启动。

use std::ffi::c_void;

use crate::sys;

const NVML_SUCCESS: i32 = 0;
const NVML_TEMPERATURE_GPU: i32 = 0;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type FnInit = unsafe extern "C" fn() -> i32;
type FnShutdown = unsafe extern "C" fn() -> i32;
type FnCount = unsafe extern "C" fn(count: *mut u32) -> i32;
type FnHandle = unsafe extern "C" fn(index: u32, device: *mut *mut c_void) -> i32;
type FnName = unsafe extern "C" fn(device: *mut c_void, name: *mut u8, length: u32) -> i32;
type FnUtil = unsafe extern "C" fn(device: *mut c_void, util: *mut NvmlUtilization) -> i32;
type FnMem = unsafe extern "C" fn(device: *mut c_void, mem: *mut NvmlMemory) -> i32;
type FnTemp = unsafe extern "C" fn(device: *mut c_void, sensor: i32, temp: *mut u32) -> i32;
type FnPower = unsafe extern "C" fn(device: *mut c_void, milliwatts: *mut u32) -> i32;
type FnU32Out = unsafe extern "C" fn(device: *mut c_void, out: *mut u32) -> i32;
type FnI32Out = unsafe extern "C" fn(device: *mut c_void, out: *mut i32) -> i32;
type FnCap = unsafe extern "C" fn(device: *mut c_void, major: *mut i32, minor: *mut i32) -> i32;
type FnSysStr = unsafe extern "C" fn(buf: *mut u8, length: u32) -> i32;

/// 硬件信息页要用的静态参数（对应现役用 `nvidia-smi` 取的那几项）。
#[derive(Debug, Clone, Default)]
pub struct NvmlExtras {
    pub driver_version: String,
    pub memory_total: u64,
    pub power_limit_w: Option<f64>,
    pub pcie_gen_max: Option<i32>,
    pub pcie_width_max: Option<i32>,
    pub vbios: String,
    pub compute_cap: String,
    pub architecture: String,
    pub part_number: String,
}

pub struct Nvml {
    module: sys::HANDLE,    shutdown: Option<FnShutdown>,
    get_util: Option<FnUtil>,
    get_mem: Option<FnMem>,
    get_temp: Option<FnTemp>,
    get_power: Option<FnPower>,
    device: *mut c_void,
    name: String,
    available: bool,
}

// NVML 句柄与函数指针只在本对象内使用；NVML 库本身线程安全，允许随采样器跨线程移动。
unsafe impl Send for Nvml {}

impl Default for Nvml {
    fn default() -> Self {
        Self::new()
    }
}

impl Nvml {
    pub fn new() -> Self {
        let mut this = Self {
            module: std::ptr::null_mut(),
            shutdown: None,
            get_util: None,
            get_mem: None,
            get_temp: None,
            get_power: None,
            device: std::ptr::null_mut(),
            name: String::new(),
            available: false,
        };
        this.init();
        this
    }

    pub fn available(&self) -> bool {
        self.available
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self) {
        let w = sys::wide("nvml.dll");
        let mut module =
            unsafe { sys::LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), sys::LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            module = unsafe { sys::LoadLibraryW(w.as_ptr()) };
        }
        if module.is_null() {
            return;
        }
        self.module = module;

        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let p = unsafe { sys::GetProcAddress(module, concat!($name, "\0").as_ptr()) };
                if p.is_null() { None } else { Some(unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }) }
            }};
        }

        let init: Option<FnInit> = sym!("nvmlInit_v2", FnInit);
        let count: Option<FnCount> = sym!("nvmlDeviceGetCount_v2", FnCount);
        let handle: Option<FnHandle> = sym!("nvmlDeviceGetHandleByIndex_v2", FnHandle);
        let get_name: Option<FnName> = sym!("nvmlDeviceGetName", FnName);
        self.shutdown = sym!("nvmlShutdown", FnShutdown);
        self.get_util = sym!("nvmlDeviceGetUtilizationRates", FnUtil);
        self.get_mem = sym!("nvmlDeviceGetMemoryInfo", FnMem);
        self.get_temp = sym!("nvmlDeviceGetTemperature", FnTemp);
        self.get_power = sym!("nvmlDeviceGetPowerUsage", FnPower);

        let (Some(init), Some(count), Some(handle)) = (init, count, handle) else {
            return;
        };
        unsafe {
            if init() != NVML_SUCCESS {
                return;
            }
            let mut n: u32 = 0;
            if count(&mut n) != NVML_SUCCESS || n == 0 {
                return;
            }
            let mut dev: *mut c_void = std::ptr::null_mut();
            if handle(0, &mut dev) != NVML_SUCCESS || dev.is_null() {
                return;
            }
            self.device = dev;
            if let Some(get_name) = get_name {
                let mut buf = [0u8; 96];
                if get_name(dev, buf.as_mut_ptr(), buf.len() as u32) == NVML_SUCCESS {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    self.name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
                }
            }
            self.available = true;
        }
    }

    /// 一次性取硬件信息页要用的静态参数（现役用 `nvidia-smi` 取的那几项）。
    /// 符号逐个动态解析，驱动里没有的项留空，不报错。
    pub fn extras(&self) -> NvmlExtras {
        let mut x = NvmlExtras::default();
        if !self.available || self.module.is_null() {
            return x;
        }
        unsafe {
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let p = sys::GetProcAddress(self.module, concat!($name, "\0").as_ptr());
                    if p.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute::<*mut c_void, $ty>(p))
                    }
                }};
            }
            fn cstr(buf: &[u8]) -> String {
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                String::from_utf8_lossy(&buf[..end]).trim().to_string()
            }

            if let Some(f) = sym!("nvmlSystemGetDriverVersion", FnSysStr) {
                let mut buf = [0u8; 64];
                if f(buf.as_mut_ptr(), buf.len() as u32) == NVML_SUCCESS {
                    x.driver_version = cstr(&buf);
                }
            }
            if let Some(f) = self.get_mem {
                let mut m = NvmlMemory::default();
                if f(self.device, &mut m) == NVML_SUCCESS {
                    x.memory_total = m.total;
                }
            }
            if let Some(f) = sym!("nvmlDeviceGetPowerManagementLimit", FnU32Out) {
                let mut v: u32 = 0;
                if f(self.device, &mut v) == NVML_SUCCESS && v > 0 {
                    x.power_limit_w = Some(v as f64 / 1000.0);
                }
            }
            if let Some(f) = sym!("nvmlDeviceGetMaxPcieLinkGeneration", FnU32Out) {
                let mut v: u32 = 0;
                if f(self.device, &mut v) == NVML_SUCCESS && v > 0 {
                    x.pcie_gen_max = Some(v as i32);
                }
            }
            if let Some(f) = sym!("nvmlDeviceGetMaxPcieLinkWidth", FnU32Out) {
                let mut v: u32 = 0;
                if f(self.device, &mut v) == NVML_SUCCESS && v > 0 {
                    x.pcie_width_max = Some(v as i32);
                }
            }
            // 最大代际拿不到时退到当前协商值（现役 `nvidia-smi` 取的是 link.gen.max）。
            if x.pcie_gen_max.is_none() {
                if let Some(f) = sym!("nvmlDeviceGetCurrPcieLinkGeneration", FnU32Out) {
                    let mut v: u32 = 0;
                    if f(self.device, &mut v) == NVML_SUCCESS && v > 0 {
                        x.pcie_gen_max = Some(v as i32);
                    }
                }
            }
            if x.pcie_width_max.is_none() {
                if let Some(f) = sym!("nvmlDeviceGetCurrPcieLinkWidth", FnU32Out) {
                    let mut v: u32 = 0;
                    if f(self.device, &mut v) == NVML_SUCCESS && v > 0 {
                        x.pcie_width_max = Some(v as i32);
                    }
                }
            }
            if let Some(f) = sym!("nvmlDeviceGetVbiosVersion", FnName) {
                let mut buf = [0u8; 96];
                if f(self.device, buf.as_mut_ptr(), buf.len() as u32) == NVML_SUCCESS {
                    x.vbios = cstr(&buf);
                }
            }
            if let Some(f) = sym!("nvmlDeviceGetCudaComputeCapability", FnCap) {
                let (mut major, mut minor) = (0i32, 0i32);
                if f(self.device, &mut major, &mut minor) == NVML_SUCCESS {
                    x.compute_cap = format!("{major}.{minor}");
                }
            }
            if let Some(f) = sym!("nvmlDeviceGetArchitecture", FnI32Out) {
                let mut v: i32 = 0;
                if f(self.device, &mut v) == NVML_SUCCESS {
                    x.architecture = match v {
                        2 => "Kepler",
                        3 => "Maxwell",
                        4 => "Pascal",
                        5 => "Volta",
                        6 => "Turing",
                        7 => "Ampere",
                        8 => "Ada",
                        9 => "Hopper",
                        10 => "Blackwell",
                        11 => "Rubin",
                        _ => "",
                    }
                    .to_string();
                }
            }
            if let Some(f) = sym!("nvmlDeviceGetBoardPartNumber", FnName) {
                let mut buf = [0u8; 96];
                if f(self.device, buf.as_mut_ptr(), buf.len() as u32) == NVML_SUCCESS {
                    x.part_number = cstr(&buf);
                }
            }
        }
        x
    }

    /// 诊断：列出硬件信息要用的符号在本机驱动里是否存在（probe 用）。
    pub fn debug_symbols(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.module.is_null() {
            out.push(crate::i18n::tr("nvml.dll 未加载").into());
            return out;
        }
        for name in [
            "nvmlSystemGetDriverVersion",
            "nvmlDeviceGetMemoryInfo",
            "nvmlDeviceGetPowerManagementLimit",
            "nvmlDeviceGetMaxPcieLinkGeneration",
            "nvmlDeviceGetMaxPcieLinkWidth",
            "nvmlDeviceGetCurrPcieLinkGeneration",
            "nvmlDeviceGetCurrPcieLinkWidth",
            "nvmlDeviceGetVbiosVersion",
            "nvmlDeviceGetCudaComputeCapability",
            "nvmlDeviceGetArchitecture",
            "nvmlDeviceGetBoardPartNumber",
        ] {
            let mut w = name.as_bytes().to_vec();
            w.push(0);
            let p = unsafe { sys::GetProcAddress(self.module, w.as_ptr()) };
            out.push(format!("{name}: {}", if p.is_null() { crate::i18n::tr("缺失") } else { crate::i18n::tr("有") }));
        }
        out
    }

    /// 诊断：逐项打印硬件参数查询的返回码与取值（probe 用）。
    pub fn debug_extras(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.available || self.module.is_null() {
            out.push(crate::i18n::tr("NVML 不可用").into());
            return out;
        }
        unsafe {
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let p = sys::GetProcAddress(self.module, concat!($name, "\0").as_ptr());
                    if p.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute::<*mut c_void, $ty>(p))
                    }
                }};
            }
            let mut v: u32 = 0;
            if let Some(f) = sym!("nvmlDeviceGetMaxPcieLinkGeneration", FnU32Out) {
                let rc = f(self.device, &mut v);
                out.push(format!("MaxPcieLinkGeneration rc={rc} v={v}"));
            } else {
                out.push(crate::i18n::tr("MaxPcieLinkGeneration 符号缺失").into());
            }
            if let Some(f) = sym!("nvmlDeviceGetCurrPcieLinkGeneration", FnU32Out) {
                let rc = f(self.device, &mut v);
                out.push(format!("CurrPcieLinkGeneration rc={rc} v={v}"));
            }
            if let Some(f) = sym!("nvmlDeviceGetCurrPcieLinkWidth", FnU32Out) {
                let rc = f(self.device, &mut v);
                out.push(format!("CurrPcieLinkWidth rc={rc} v={v}"));
            }
            if let Some(f) = sym!("nvmlDeviceGetPowerManagementLimit", FnU32Out) {
                let rc = f(self.device, &mut v);
                out.push(format!("PowerManagementLimit rc={rc} v={v} mW"));
            }
            let mut buf = [0u8; 96];
            if let Some(f) = sym!("nvmlDeviceGetBoardPartNumber", FnName) {
                let rc = f(self.device, buf.as_mut_ptr(), buf.len() as u32);
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                out.push(format!(
                    "BoardPartNumber rc={rc} v={:?}",
                    String::from_utf8_lossy(&buf[..end])
                ));
            }
            if let Some(f) = sym!("nvmlDeviceGetVbiosVersion", FnName) {
                let rc = f(self.device, buf.as_mut_ptr(), buf.len() as u32);
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                out.push(format!(
                    "VbiosVersion rc={rc} v={:?}",
                    String::from_utf8_lossy(&buf[..end])
                ));
            }
            let (mut major, mut minor) = (0i32, 0i32);
            if let Some(f) = sym!("nvmlDeviceGetCudaComputeCapability", FnCap) {
                let rc = f(self.device, &mut major, &mut minor);
                out.push(format!("CudaComputeCapability rc={rc} {major}.{minor}"));
            }
            let mut arch: i32 = 0;
            if let Some(f) = sym!("nvmlDeviceGetArchitecture", FnI32Out) {
                let rc = f(self.device, &mut arch);
                out.push(format!("Architecture rc={rc} v={arch}"));
            }
        }
        out
    }

    /// `(利用率%, 显存已用, 显存总量, 温度℃, 功耗W)`；不可用时返回 `None`。
    pub fn query(&self) -> Option<(f64, u64, u64, f64, f64)> {
        if !self.available {
            return None;
        }
        let mut util = 0.0;
        let mut mem_used = 0u64;
        let mut mem_total = 0u64;
        let mut temp = 0.0;
        let mut power = 0.0;
        unsafe {
            if let Some(f) = self.get_util {
                let mut u = NvmlUtilization::default();
                if f(self.device, &mut u) == NVML_SUCCESS {
                    util = u.gpu as f64;
                }
            }
            if let Some(f) = self.get_mem {
                let mut m = NvmlMemory::default();
                if f(self.device, &mut m) == NVML_SUCCESS {
                    mem_used = m.used;
                    mem_total = m.total;
                }
            }
            if let Some(f) = self.get_temp {
                let mut t: u32 = 0;
                if f(self.device, NVML_TEMPERATURE_GPU, &mut t) == NVML_SUCCESS {
                    temp = t as f64;
                }
            }
            if let Some(f) = self.get_power {
                let mut p: u32 = 0;
                if f(self.device, &mut p) == NVML_SUCCESS {
                    power = p as f64 / 1000.0;
                }
            }
        }
        Some((util, mem_used, mem_total, temp, power))
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        if self.available {
            if let Some(f) = self.shutdown {
                unsafe {
                    f();
                }
            }
        }
        if !self.module.is_null() {
            unsafe {
                sys::FreeLibrary(self.module);
            }
        }
    }
}
