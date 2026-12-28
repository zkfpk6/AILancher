//! Win32 / PDH / IP Helper 的最小 FFI 声明（只声明用到的部分）。
//!
//! 这里刻意不用 windows-rs 的类型包装：结构体布局都是稳定的公开 ABI，
//! 手写声明可以让监控模块零额外依赖、零生成代码，编译也更快。

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals, dead_code)]

use std::ffi::c_void;

pub type HANDLE = *mut c_void;
pub type BOOL = i32;

pub const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
pub const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
pub const PROCESS_TERMINATE: u32 = 0x0001;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x0000_1000;
pub const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
pub const AF_INET: u32 = 2;
pub const TCP_TABLE_OWNER_PID_ALL: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FILETIME {
    pub dw_low_date_time: u32,
    pub dw_high_date_time: u32,
}

impl FILETIME {
    pub fn as_u64(&self) -> u64 {
        ((self.dw_high_date_time as u64) << 32) | self.dw_low_date_time as u64
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SYSTEMTIME {
    pub w_year: u16,
    pub w_month: u16,
    pub w_day_of_week: u16,
    pub w_day: u16,
    pub w_hour: u16,
    pub w_minute: u16,
    pub w_second: u16,
    pub w_milliseconds: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MEMORYSTATUSEX {
    pub dw_length: u32,
    pub dw_memory_load: u32,
    pub ull_total_phys: u64,
    pub ull_avail_phys: u64,
    pub ull_total_page_file: u64,
    pub ull_avail_page_file: u64,
    pub ull_total_virtual: u64,
    pub ull_avail_virtual: u64,
    pub ull_avail_extended_virtual: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROCESSENTRY32W {
    pub dw_size: u32,
    pub cnt_usage: u32,
    pub th32_process_id: u32,
    pub th32_default_heap_id: usize,
    pub th32_module_id: u32,
    pub cnt_threads: u32,
    pub th32_parent_process_id: u32,
    pub pc_pri_class_base: i32,
    pub dw_flags: u32,
    pub sz_exe_file: [u16; 260],
}

impl Default for PROCESSENTRY32W {
    fn default() -> Self {
        Self {
            dw_size: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PROCESS_MEMORY_COUNTERS {
    pub cb: u32,
    pub page_fault_count: u32,
    pub peak_working_set_size: usize,
    pub working_set_size: usize,
    pub quota_peak_paged_pool_usage: usize,
    pub quota_paged_pool_usage: usize,
    pub quota_peak_non_paged_pool_usage: usize,
    pub quota_non_paged_pool_usage: usize,
    pub pagefile_usage: usize,
    pub peak_pagefile_usage: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct IO_COUNTERS {
    pub read_operation_count: u64,
    pub write_operation_count: u64,
    pub other_operation_count: u64,
    pub read_transfer_count: u64,
    pub write_transfer_count: u64,
    pub other_transfer_count: u64,
}

/// `SYSTEM_LOGICAL_PROCESSOR_INFORMATION`（32 字节，末尾联合体当作保留字段）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SYSTEM_LOGICAL_PROCESSOR_INFORMATION {
    pub processor_mask: usize,
    pub relationship: u32,
    pub reserved: [u64; 2],
}

pub const RELATION_PROCESSOR_CORE: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    pub per_process_user_time_limit: i64,
    pub per_job_user_time_limit: i64,
    pub limit_flags: u32,
    pub minimum_working_set_size: usize,
    pub maximum_working_set_size: usize,
    pub active_process_limit: u32,
    pub affinity: usize,
    pub priority_class: u32,
    pub scheduling_class: u32,
}

impl Default for JOBOBJECT_BASIC_LIMIT_INFORMATION {
    fn default() -> Self {
        Self {
            per_process_user_time_limit: 0,
            per_job_user_time_limit: 0,
            limit_flags: 0,
            minimum_working_set_size: 0,
            maximum_working_set_size: 0,
            active_process_limit: 0,
            affinity: 0,
            priority_class: 0,
            scheduling_class: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    pub basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    pub io_info: IO_COUNTERS,
    pub process_memory_limit: usize,
    pub job_memory_limit: usize,
    pub peak_process_memory_used: usize,
    pub peak_job_memory_used: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MIB_TCPROW_OWNER_PID {
    pub dw_state: u32,
    pub dw_local_addr: u32,
    pub dw_local_port: u32,
    pub dw_remote_addr: u32,
    pub dw_remote_port: u32,
    pub dw_owning_pid: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PDH_FMT_COUNTERVALUE_ITEM {
    pub sz_name: *mut u16,
    pub c_status: u32,
    pub double_value: f64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn GetSystemTimes(idle: *mut FILETIME, kernel: *mut FILETIME, user: *mut FILETIME) -> BOOL;
    pub fn GlobalMemoryStatusEx(buffer: *mut MEMORYSTATUSEX) -> BOOL;
    pub fn GetLocalTime(st: *mut SYSTEMTIME);
    pub fn GetTickCount64() -> u64;
    pub fn GetLogicalDrives() -> u32;
    pub fn GetDiskFreeSpaceExW(
        root: *const u16,
        free_to_caller: *mut u64,
        total: *mut u64,
        total_free: *mut u64,
    ) -> BOOL;
    pub fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    pub fn Process32FirstW(snapshot: HANDLE, entry: *mut PROCESSENTRY32W) -> BOOL;
    pub fn Process32NextW(snapshot: HANDLE, entry: *mut PROCESSENTRY32W) -> BOOL;
    pub fn OpenProcess(access: u32, inherit: BOOL, pid: u32) -> HANDLE;
    pub fn TerminateProcess(process: HANDLE, code: u32) -> BOOL;
    pub fn GetProcessTimes(
        process: HANDLE,
        creation: *mut FILETIME,
        exit: *mut FILETIME,
        kernel: *mut FILETIME,
        user: *mut FILETIME,
    ) -> BOOL;
    pub fn QueryFullProcessImageNameW(
        process: HANDLE,
        flags: u32,
        exe: *mut u16,
        size: *mut u32,
    ) -> BOOL;
    pub fn GetProcessIoCounters(process: HANDLE, io: *mut IO_COUNTERS) -> BOOL;
    pub fn GetLogicalProcessorInformation(
        buffer: *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
        length: *mut u32,
    ) -> BOOL;
    pub fn CloseHandle(handle: HANDLE) -> BOOL;
    pub fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> HANDLE;
    pub fn LoadLibraryW(name: *const u16) -> HANDLE;
    pub fn GetProcAddress(module: HANDLE, name: *const u8) -> *mut c_void;
    pub fn FreeLibrary(module: HANDLE) -> BOOL;
    pub fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> HANDLE;
    pub fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> BOOL;
    pub fn SetInformationJobObject(job: HANDLE, class: i32, info: *const c_void, len: u32) -> BOOL;
    pub fn TerminateJobObject(job: HANDLE, code: u32) -> BOOL;
    pub fn GetProcessId(process: HANDLE) -> u32;
}

#[link(name = "psapi")]
unsafe extern "system" {
    pub fn GetProcessMemoryInfo(
        process: HANDLE,
        counters: *mut PROCESS_MEMORY_COUNTERS,
        cb: u32,
    ) -> BOOL;
}

#[link(name = "pdh")]
unsafe extern "system" {
    pub fn PdhOpenQueryW(source: *const u16, user_data: usize, query: *mut isize) -> u32;
    pub fn PdhAddEnglishCounterW(
        query: isize,
        path: *const u16,
        user_data: usize,
        counter: *mut isize,
    ) -> u32;
    pub fn PdhCollectQueryData(query: isize) -> u32;
    pub fn PdhGetFormattedCounterArrayW(
        counter: isize,
        format: u32,
        buffer_size: *mut u32,
        item_count: *mut u32,
        buffer: *mut c_void,
    ) -> u32;
    pub fn PdhCloseQuery(query: isize) -> u32;
}

#[link(name = "iphlpapi")]
unsafe extern "system" {
    pub fn GetExtendedTcpTable(
        table: *mut c_void,
        size: *mut u32,
        order: BOOL,
        af: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
}

/// 以 NUL 结尾的 UTF-16 字符串。
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 读取以 NUL 结尾的 UTF-16 字符串。
///
/// # Safety
/// `p` 必须指向有效的、以 NUL 结尾的 UTF-16 缓冲区（或为空）。
pub unsafe fn wide_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

/// 本地时间 `(年, 月, 日, 时, 分, 秒)`。
pub fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st) };
    (st.w_year, st.w_month, st.w_day, st.w_hour, st.w_minute, st.w_second)
}

/// 本地星期几（0 = 周日，与 `SYSTEMTIME.wDayOfWeek` 一致）。
pub fn local_weekday() -> u16 {
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st) };
    st.w_day_of_week
}

#[link(name = "advapi32")]
unsafe extern "system" {
    pub fn RegGetValueW(
        hkey: isize,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        ty: *mut u32,
        data: *mut c_void,
        cb: *mut u32,
    ) -> i32;
}

/// `HKEY_CURRENT_USER`
const HKEY_CURRENT_USER: isize = -2_147_483_647;
/// `RRF_RT_REG_DWORD`
const RRF_RT_REG_DWORD: u32 = 0x0000_0018;

/// Windows 应用主题是否为浅色。
///
/// 读 `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`，
/// 等同 WebView2 里 `prefers-color-scheme: light` 的判定；读不到时按深色处理。
pub fn apps_use_light_theme() -> bool {
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut ty: u32 = 0;
    let mut data: u32 = 0;
    let mut cb: u32 = 4;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut ty,
            &mut data as *mut u32 as *mut c_void,
            &mut cb,
        )
    };
    rc == 0 && data != 0
}

/// `yyyyMMdd-HHmmss`，用于日志文件名。
pub fn stamp_compact() -> String {
    let (y, mo, d, h, mi, s) = local_time();
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// `yyyy-MM-dd HH:mm:ss`。
pub fn stamp_readable() -> String {
    let (y, mo, d, h, mi, s) = local_time();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

/// `YYYY-MM-DD`。
pub fn stamp_day() -> String {
    let (y, mo, d, _, _, _) = local_time();
    format!("{y:04}-{mo:02}-{d:02}")
}
