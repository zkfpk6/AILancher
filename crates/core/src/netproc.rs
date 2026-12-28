//! 每进程网络吞吐（对应现役 `NetProcMonitor.cs`）。
//!
//! 用 Windows 内核 ETW 的 TCP/UDP 收发事件，按事件里的 ProcessID 累加字节数；
//! 需要管理员权限（与现役一致）。每个采样周期 [`NetProc::drain`] 取出并清零累计值，
//! 由监控线程除以周期时长得到 bytes/s。ETW 不可用时 `available=false`，
//! 每进程网速保持 0，不影响其它监控项。
//!
//! 会话建立方式（本机实测结论，勿改回内核 GUID 路线）：
//! 现役 C# 走 `SystemTraceControlGuid` + `EVENT_TRACE_FLAG_NETWORK_TCPIP`，但本机经典
//! "NT Kernel Logger" 已被 WMI 占用，任何带内核 GUID 的新会话都会被拒（87 / 183）。
//! 改用「唯一 GUID + `EVENT_TRACE_SYSTEM_LOGGER_MODE` + `EnableTraceEx2(内核 provider A)」
//! 后可正常拿到 TCP/UDP v4/v6 收发事件；provider B 不含网络事件却会带来每秒上万条
//! SystemTrace 噪声，故不启用。
//!
//! 事件识别：只认 TcpIp / UdpIp 两个 MOF provider（Kernel-PnP、SystemTrace 也有
//! opcode 10/11 的事件），opcode 10/26 = 发送 v4/v6，11/27 = 接收 v4/v6，
//! UserData 前 8 字节是 `PID(u32) + size(u32)`。
//!
//! 累加器挂在 `EVENT_TRACE_LOGFILEW.Context` 上、按实例隔离（回调通过
//! `EVENT_RECORD.UserContext` 取回），因此同一进程里多个 `NetProc` 互不抢数据。
//!
//! 结构体布局按 `evntrace.h` 手写（`windows` crate 的对应类型是 PascalCase 且不含
//! `EVENT_TRACE_LOGFILEW`），并用编译期断言钉死大小与关键字段偏移。

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[link(name = "advapi32")]
unsafe extern "system" {
    fn StartTraceW(session: *mut u64, name: *const u16, props: *mut EventTraceProperties) -> u32;
    fn ControlTraceW(
        handle: u64,
        name: *const u16,
        props: *mut EventTraceProperties,
        code: u32,
    ) -> u32;
    fn OpenTraceW(logfile: *mut EventTraceLogfileW) -> u64;
    fn ProcessTrace(handles: *const u64, count: u32, start: *const i64, end: *const i64) -> u32;
    fn CloseTrace(handle: u64) -> u32;
    fn EnableTraceEx2(
        trace_handle: u64,
        provider_id: *const Guid,
        control_code: u32,
        level: u32,
        match_any_keyword: u64,
        match_all_keyword: u64,
        timeout: u32,
        enable_parameters: *mut c_void,
    ) -> u32;
    fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
    fn QueryAllTracesW(
        props: *mut *mut EventTraceProperties,
        count: u32,
        returned: *mut u32,
    ) -> u32;
    fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut Luid) -> i32;
    fn AdjustTokenPrivileges(
        token: *mut c_void,
        disable_all: i32,
        new_state: *const TokenPrivileges,
        buf_len: u32,
        previous: *mut c_void,
        ret_len: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLastError() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentProcess() -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn OpenProcess(access: u32, inherit_handle: i32, pid: u32) -> *mut c_void;
}

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const ERROR_NO_SYSTEM_RESOURCES: u32 = 1450;

#[repr(C)]
struct Luid {
    low: u32,
    high: i32,
}

#[repr(C)]
struct LuidAndAttributes {
    luid: Luid,
    attributes: u32,
}

#[repr(C)]
struct TokenPrivileges {
    count: u32,
    privileges: [LuidAndAttributes; 1],
}

const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
const TOKEN_QUERY: u32 = 0x0008;
const SE_PRIVILEGE_ENABLED: u32 = 0x0000_0002;
const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;

/// 启用 `SeSystemProfilePrivilege`（Profile system performance）。
///
/// 管理员令牌里该特权默认是 Disabled 状态，而创建 ETW 会话需要它处于 Enabled；
/// 不显式打开的话 StartTraceW 会直接返回 ERROR_INVALID_PARAMETER(87)。
pub fn enable_system_profile_privilege() -> Result<(), u32> {
    unsafe {
        let mut token: *mut c_void = std::ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return Err(GetLastError());
        }
        let name = crate::sys::wide("SeSystemProfilePrivilege");
        let mut luid = Luid { low: 0, high: 0 };
        if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) == 0 {
            let e = GetLastError();
            CloseHandle(token);
            return Err(e);
        }
        let tp = TokenPrivileges {
            count: 1,
            privileges: [LuidAndAttributes {
                luid,
                attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        let ok = AdjustTokenPrivileges(
            token,
            0,
            &tp,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let err = GetLastError();
        CloseHandle(token);
        if ok == 0 || err == ERROR_NOT_ALL_ASSIGNED {
            return Err(if err == 0 { 1 } else { err });
        }
        Ok(())
    }
}

const EVENT_TRACE_REAL_TIME_MODE: u32 = 0x0000_0100;
/// Win8+ 允许自定义名字的系统日志会话接收内核事件。
const EVENT_TRACE_SYSTEM_LOGGER_MODE: u32 = 0x0200_0000;
/// `EVENT_TRACE_FLAG_NETWORK_TCPIP`（evntrace.h：0x00010000）。
/// 注意不是 0x00080000 —— 传未定义的内核标志位会让 StartTraceW 直接返回 87。
const EVENT_TRACE_FLAG_NETWORK_TCPIP: u32 = 0x0001_0000;
const PROCESS_TRACE_MODE_REAL_TIME: u32 = 0x0000_0100;
const PROCESS_TRACE_MODE_EVENT_RECORD: u32 = 0x1000_0000;
const WNODE_FLAG_TRACED_GUID: u32 = 0x0002_0000;
const EVENT_TRACE_CONTROL_STOP: u32 = 1;
const ERROR_SUCCESS: u32 = 0;
const ERROR_ALREADY_EXISTS: u32 = 183;
const INVALID_PROCESSTRACE_HANDLE: u64 = u64::MAX;

// ---------------------------------------------------------------- 结构体布局

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// `SystemTraceControlGuid` = {9e814aad-3204-11d2-9a82-006008a86939}。
const SYSTEM_TRACE_CONTROL_GUID: Guid = Guid {
    data1: 0x9e81_4aad,
    data2: 0x3204,
    data3: 0x11d2,
    data4: [0x9a, 0x82, 0x00, 0x60, 0x08, 0xa8, 0x69, 0x39],
};

/// `WNODE_HEADER` —— 注意真实定义里有**两个**匿名 union，x64 下是 **48 字节**
/// （很多人按旧文档写成 40 字节，结果 StartTraceW 一律返回 87）。
#[repr(C)]
struct WnodeHeader {
    buffer_size: u32,
    provider_id: u32,
    /// `union { ULONG64 HistoricalContext; struct { ULONG Version; ULONG Linkage; }; }`
    historical_context: u64,
    /// `union { ULONG CountLost; HANDLE KernelHandle; LARGE_INTEGER TimeStamp; }`
    kernel_handle: u64,
    guid: Guid,
    client_context: u32,
    flags: u32,
}

/// `EVENT_TRACE_PROPERTIES`（x64 下 120 字节）。
#[repr(C)]
struct EventTraceProperties {
    wnode: WnodeHeader,
    buffer_size: u32,
    minimum_buffers: u32,
    maximum_buffers: u32,
    maximum_file_size: u32,
    log_file_mode: u32,
    flush_timer: u32,
    enable_flags: u32,
    /// `union { ULONG AgeLimit; ULONG FlushThreshold; }`
    age_limit: u32,
    number_of_buffers: u32,
    free_buffers: u32,
    events_lost: u32,
    buffers_written: u32,
    log_buffers_lost: u32,
    real_time_buffers_lost: u32,
    logger_thread_id: u64,
    log_file_name_offset: u32,
    logger_name_offset: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventDescriptor {
    id: u16,
    version: u8,
    channel: u8,
    level: u8,
    opcode: u8,
    task: u16,
    keyword: u64,
}

#[repr(C)]
struct EventHeader {
    size: u16,
    header_type: u16,
    flags: u16,
    event_property: u16,
    thread_id: u32,
    process_id: u32,
    time_stamp: i64,
    provider_id: Guid,
    event_descriptor: EventDescriptor,
    /// `union { struct { ULONG KernelTime; ULONG UserTime; }; ULONG64 ProcessorTime; }`
    processor_time: u64,
    activity_id: Guid,
}

#[repr(C)]
struct BufferContext {
    processor_number: u8,
    alignment: u8,
    logger_id: u16,
}

#[repr(C)]
struct EventRecord {
    event_header: EventHeader,
    buffer_context: BufferContext,
    extended_data_count: u16,
    user_data_length: u16,
    extended_data: *mut c_void,
    user_data: *mut c_void,
    user_context: *mut c_void,
}

#[repr(C)]
struct EventTraceHeader {
    size: u16,
    /// `union { USHORT FieldTypeFlags; struct { UCHAR HeaderType; UCHAR MarkerFlags; }; }`
    field_type: u16,
    /// `union { ULONG Version; struct { UCHAR Type; UCHAR Level; USHORT Class; } Class; }`
    version: u32,
    thread_id: u32,
    process_id: u32,
    time_stamp: i64,
    /// `union { GUID Guid; ULONG64 GuidPtr; }`
    guid: Guid,
    /// `union { struct { ULONG KernelTime; ULONG UserTime; }; ULONG64 ProcessorTime; }`
    processor_time: u64,
}

#[repr(C)]
struct EventTrace {
    header: EventTraceHeader,
    instance_id: u32,
    parent_instance_id: u32,
    parent_guid: Guid,
    mof_data: *mut c_void,
    mof_length: u32,
    /// `union { ULONG ClientContext; ETW_BUFFER_CONTEXT BufferContext; }`
    client_context: u32,
}

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[repr(C)]
struct TimeZoneInformation {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: SystemTime,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: SystemTime,
    daylight_bias: i32,
}

#[repr(C)]
struct TraceLogfileHeader {
    buffer_size: u32,
    /// `union { ULONG Version; struct { UCHAR VersionNumber; UCHAR VersionType; USHORT VersionDetail; } VersionDetail; }`
    version: u32,
    provider_version: u32,
    number_of_processors: u32,
    end_time: i64,
    timer_resolution: u32,
    maximum_file_size: u32,
    log_file_mode: u32,
    buffers_written: u32,
    /// `union { GUID LogInstanceGuid; struct { ULONG EventsLost; ULONG BuffersLost; } ...; }`
    log_instance_guid: Guid,
    logger_name: *mut u16,
    log_file_name: *mut u16,
    time_zone: TimeZoneInformation,
    boot_time: i64,
    perf_freq: i64,
    start_time: i64,
    reserved_flags: u32,
    buffers_lost: u32,
}

type EventRecordCallback = unsafe extern "system" fn(*mut EventRecord);

#[repr(C)]
struct EventTraceLogfileW {
    log_file_name: *mut u16,
    logger_name: *mut u16,
    current_time: i64,
    buffers_read: u32,
    /// `union { ULONG LogFileMode; ULONG ProcessTraceMode; }`
    process_trace_mode: u32,
    current_event: EventTrace,
    logfile_header: TraceLogfileHeader,
    buffer_callback: *mut c_void,
    buffer_size: u32,
    filled: u32,
    events_lost: u32,
    /// `union { PEVENT_CALLBACK EventCallback; PEVENT_RECORD_CALLBACK EventRecordCallback; }`
    event_record_callback: Option<EventRecordCallback>,
    is_kernel_trace: u32,
    context: *mut c_void,
}

const _: () = assert!(std::mem::size_of::<WnodeHeader>() == 48);
const _: () = assert!(std::mem::size_of::<EventTraceProperties>() == 120);
const _: () = assert!(std::mem::offset_of!(EventTraceProperties, buffer_size) == 48);
const _: () = assert!(std::mem::offset_of!(EventTraceProperties, log_file_mode) == 64);
const _: () = assert!(std::mem::offset_of!(EventTraceProperties, enable_flags) == 72);
const _: () = assert!(std::mem::offset_of!(EventTraceProperties, log_file_name_offset) == 112);
const _: () = assert!(std::mem::offset_of!(EventTraceProperties, logger_name_offset) == 116);
const _: () = assert!(std::mem::size_of::<EventHeader>() == 80);
const _: () = assert!(std::mem::size_of::<EventRecord>() == 112);
const _: () = assert!(std::mem::offset_of!(EventRecord, user_data) == 96);
const _: () = assert!(std::mem::offset_of!(EventRecord, user_data_length) == 86);
const _: () = assert!(std::mem::offset_of!(EventRecord, user_context) == 104);
const _: () = assert!(std::mem::offset_of!(EventRecord, event_header) == 0);
const _: () = assert!(std::mem::offset_of!(EventHeader, event_descriptor) == 40);
const _: () = assert!(std::mem::size_of::<EventTraceHeader>() == 48);
const _: () = assert!(std::mem::size_of::<EventTrace>() == 88);
const _: () = assert!(std::mem::size_of::<TimeZoneInformation>() == 172);
const _: () = assert!(std::mem::size_of::<TraceLogfileHeader>() == 280);
const _: () = assert!(std::mem::size_of::<EventTraceLogfileW>() == 448);
const _: () = assert!(std::mem::offset_of!(EventTraceLogfileW, process_trace_mode) == 28);
const _: () = assert!(std::mem::offset_of!(EventTraceLogfileW, event_record_callback) == 424);
const _: () = assert!(std::mem::offset_of!(EventTraceLogfileW, context) == 440);

// ---------------------------------------------------------------- 事件累加

/// 现役 C#（TraceEvent `EnableKernelProvider(NetworkTCPIP)`）在 Win8+ 实际启用的两个
/// 内核 provider 及其关键字（从本机残留会话的 `logman query -ets` 里读出来的）。
const KERNEL_PROVIDER_A: Guid = Guid {
    data1: 0x3D5C_43E3,
    data2: 0x0F1C,
    data3: 0x4202,
    data4: [0xB8, 0x17, 0x17, 0x4C, 0x00, 0x70, 0xDC, 0x79],
};
const KERNEL_PROVIDER_A_KEYWORD: u64 = 0x200;
const KERNEL_PROVIDER_B: Guid = Guid {
    data1: 0x151F_55DC,
    data2: 0x467D,
    data3: 0x471F,
    data4: [0x83, 0xB5, 0x5F, 0x88, 0x9D, 0x46, 0xFF, 0x66],
};
const KERNEL_PROVIDER_B_KEYWORD: u64 = 0x1000;

/// 真正携带网络收发事件的两个 MOF provider（本机实测确认）：
/// `{9A280AC0-…}` = TcpIp（v4 + v6），`{BF3A50C5-…}` = UdpIp（v4 + v6）。
/// 必须按 provider 过滤：Kernel-PnP / SystemTrace 也有 opcode 10/11 的事件，
/// 直接按 opcode 统计会把它们的 UserData 当成 PID/size 累加进去。
const TCPIP_PROVIDER: Guid = Guid {
    data1: 0x9A28_0AC0,
    data2: 0xC8E0,
    data3: 0x11D1,
    data4: [0x84, 0xE2, 0x00, 0xC0, 0x4F, 0xB9, 0x98, 0xA2],
};
const UDPIP_PROVIDER: Guid = Guid {
    data1: 0xBF3A_50C5,
    data2: 0xA9C9,
    data3: 0x4988,
    data4: [0xA0, 0x05, 0x2D, 0xF0, 0xB7, 0xC8, 0x0F, 0x80],
};

fn guid_eq(a: &Guid, b: &Guid) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

fn is_net_provider(g: &Guid) -> bool {
    guid_eq(g, &TCPIP_PROVIDER) || guid_eq(g, &UDPIP_PROVIDER)
}

const EVENT_CONTROL_CODE_ENABLE_PROVIDER: u32 = 1;
const TRACE_LEVEL_VERBOSE: u32 = 5;

fn guid_str(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

/// 诊断用：把回调收到的原始事件全部记下来。
#[derive(Clone)]
pub struct DumpEntry {
    pub provider: String,
    pub id: u16,
    pub opcode: u8,
    pub version: u8,
    pub level: u8,
    pub task: u16,
    pub keyword: u64,
    pub len: u16,
    /// UserData 前 8 字节按 u32 解释（网络事件里就是 PID / size）。
    pub pid0: u32,
    pub size4: u32,
    pub hex: String,
}

static DUMP_ON: AtomicBool = AtomicBool::new(false);

fn dump() -> &'static Mutex<Vec<DumpEntry>> {
    static D: OnceLock<Mutex<Vec<DumpEntry>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(Vec::new()))
}

fn dump_push(e: DumpEntry) {
    if let Ok(mut v) = dump().lock() {
        if v.len() < 20_000 {
            v.push(e);
        }
    }
}

fn dump_take() -> Vec<DumpEntry> {
    if let Ok(mut v) = dump().lock() {
        std::mem::take(&mut *v)
    } else {
        Vec::new()
    }
}

/// 诊断用：打开 / 关闭原始事件记录（会拖慢回调，仅 probe 使用）。
pub fn debug_dump_set(on: bool) {
    DUMP_ON.store(on, Ordering::Relaxed);
}

/// 诊断用：取走已记录的原始事件。
pub fn debug_dump_take() -> Vec<DumpEntry> {
    dump_take()
}

/// 内核网络事件类型（evntrace.h 的 `EVENT_TRACE_TYPE_*`）。
/// 实测：TcpIp / UdpIp 两个 provider 都用 10 = 发送 v4、11 = 接收 v4、
/// 26 = 发送 v6、27 = 接收 v6；12/13/15/16/18/28/29/31/34 是
/// connect / disconnect / 重传 / accept / connreset 等，**不能**计入（其中
/// connreset 的 size 字段非零）。
fn is_send(kind: u32) -> bool {
    matches!(kind, 10 | 26)
}

fn is_recv(kind: u32) -> bool {
    matches!(kind, 11 | 27)
}

#[derive(Default)]
struct Acc {
    recv: Mutex<HashMap<u32, u64>>,
    sent: Mutex<HashMap<u32, u64>>,
}

static EVENTS: AtomicU64 = AtomicU64::new(0);

/// 回调里累计到的原始事件数（诊断用）。
pub fn events_seen() -> u64 {
    EVENTS.load(Ordering::Relaxed)
}

unsafe extern "system" fn on_event(rec: *mut EventRecord) {
    if rec.is_null() {
        return;
    }
    let rec = unsafe { &*rec };
    let d = rec.event_header.event_descriptor;
    if DUMP_ON.load(Ordering::Relaxed) {
        let mut hex = String::new();
        let (mut pid0, mut size4) = (0u32, 0u32);
        if !rec.user_data.is_null() {
            let n = (rec.user_data_length as usize).min(64);
            let bytes = unsafe { std::slice::from_raw_parts(rec.user_data as *const u8, n) };
            for b in bytes {
                hex.push_str(&format!("{b:02X} "));
            }
            if rec.user_data_length >= 8 {
                let p = rec.user_data as *const u32;
                pid0 = unsafe { *p };
                size4 = unsafe { *p.add(1) };
            }
        }
        dump_push(DumpEntry {
            provider: guid_str(&rec.event_header.provider_id),
            id: d.id,
            opcode: d.opcode,
            version: d.version,
            level: d.level,
            task: d.task,
            keyword: d.keyword,
            len: rec.user_data_length,
            pid0,
            size4,
            hex,
        });
    }
    // 只认 TcpIp / UdpIp 两个 provider：别的内核 provider 也有 opcode 10/11。
    if !is_net_provider(&rec.event_header.provider_id) {
        return;
    }
    let kind = d.opcode as u32;
    let (send, recv) = (is_send(kind), is_recv(kind));
    if !send && !recv {
        return;
    }
    if rec.user_data.is_null() || rec.user_data_length < 8 {
        return;
    }
    // MofTcpIpSend / MofUdpIpSend：PID(0, u32) + size(4, u32) + 地址/端口…
    let p = rec.user_data as *const u32;
    let (pid, size) = unsafe { (*p, *p.add(1)) };
    if pid == 0 || size == 0 {
        return;
    }
    EVENTS.fetch_add(1, Ordering::Relaxed);
    // 累加器由会话的 Context 传入（按实例隔离），为空则丢弃。
    if rec.user_context.is_null() {
        return;
    }
    let a = unsafe { &*(rec.user_context as *const Acc) };
    let map = if send { &a.sent } else { &a.recv };
    if let Ok(mut m) = map.lock() {
        *m.entry(pid).or_insert(0) += size as u64;
    }
}

// ---------------------------------------------------------------- 会话

/// 清理崩溃残留的内核跟踪会话。
///
/// 只处理名字以 `AILancher-NetTrace-`（现役 C#）或 `AILRust-NetTrace-`（本实现旧格式）
/// 开头、且名字里的属主 PID **已经不存在**的会话；属主还活着的会话一律不动。
/// 系统记录器名额有限，残留会话攒多了会导致新会话 `StartTraceW` 返回 1450 / 183。
/// 返回被停掉的会话名（诊断用）。
pub fn sweep_stale_sessions() -> Vec<String> {
    const SLOTS: usize = 64;
    const NAME_BYTES: usize = 512;
    let base = std::mem::size_of::<EventTraceProperties>();
    let mut bufs: Vec<Vec<u64>> = (0..SLOTS)
        .map(|_| vec![0u64; (base + NAME_BYTES).div_ceil(8)])
        .collect();
    let mut ptrs: Vec<*mut EventTraceProperties> = bufs
        .iter_mut()
        .map(|b| b.as_mut_ptr() as *mut EventTraceProperties)
        .collect();
    let mut out = Vec::new();
    unsafe {
        for p in &ptrs {
            (**p).wnode.buffer_size = (base + NAME_BYTES) as u32;
            (**p).logger_name_offset = base as u32;
        }
        let mut returned: u32 = 0;
        let rc = QueryAllTracesW(ptrs.as_mut_ptr(), SLOTS as u32, &mut returned);
        if rc != ERROR_SUCCESS {
            out.push(format!("QueryAllTracesW rc={rc}"));
            return out;
        }
        for i in 0..(returned as usize).min(SLOTS) {
            let p = ptrs[i];
            let name_ptr = (p as *const u8).add((*p).logger_name_offset as usize) as *const u16;
            let name = crate::sys::wide_to_string(name_ptr);
            let tail = if let Some(t) = name.strip_prefix("AILancher-NetTrace-") {
                t
            } else if let Some(t) = name.strip_prefix("AILRust-NetTrace-") {
                t
            } else {
                continue;
            };
            // 名字形如 <pid> 或 <pid>-<seq>，取第一个能解析成 PID 的段。
            let Some(pid) = tail.split('-').find_map(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !h.is_null() {
                CloseHandle(h);
                continue; // 属主还活着，绝不动它
            }
            let wide = crate::sys::wide(&name);
            let mut buf = props_for(&wide);
            let sp = buf.as_mut_ptr() as *mut EventTraceProperties;
            let rc = ControlTraceW(0, wide.as_ptr(), sp, EVENT_TRACE_CONTROL_STOP);
            out.push(crate::tf!("{name}（pid={pid} 已不存在）rc={rc}"));
        }
    }
    out
}

/// `EVENT_TRACE_PROPERTIES` + 会话名缓冲（8 字节对齐）。
fn props_for(name: &[u16]) -> Vec<u64> {
    let base = std::mem::size_of::<EventTraceProperties>();
    let name_bytes = name.len() * 2;
    let total = base + name_bytes + 2;
    let mut buf: Vec<u64> = vec![0; total.div_ceil(8)];
    unsafe {
        let p = buf.as_mut_ptr() as *mut EventTraceProperties;
        std::ptr::copy_nonoverlapping(name.as_ptr() as *const u8, (p as *mut u8).add(base), name_bytes);
        (*p).wnode.buffer_size = (buf.len() * 8) as u32;
        (*p).logger_name_offset = base as u32;
        (*p).log_file_name_offset = 0;
    }
    buf
}

/// 会话名：本机同时只能存在一个系统记录器会话（实测第二个 `StartTraceW` 返回 183），
/// 所以用固定名字——同名残留（上次崩溃）会在启动时被停掉重建，不会越攒越多。
/// 与现役 C# 的 `AILancher-NetTrace-<pid>` 刻意区分，绝不误停它的会话。
const SESSION_NAME: &str = "AILRust-NetTrace";

/// 会话被外部停掉 / 线程退出后的重开冷却，避免每拍重试。
const RETRY_COOLDOWN: Duration = Duration::from_secs(30);

pub struct NetProc {
    name: Vec<u16>,
    started: bool,
    pub last_error: String,
    thread: Option<JoinHandle<()>>,
    /// 本实例的累加器；通过 `EVENT_TRACE_LOGFILEW.Context` 传给回调。
    acc: Arc<Acc>,
    /// `ProcessTrace` 线程是否还在跑（会话被外部停掉后会变 false）。
    alive: Arc<AtomicBool>,
    last_attempt: Option<Instant>,
}

impl Default for NetProc {
    fn default() -> Self {
        Self::new()
    }
}

impl NetProc {
    pub fn new() -> Self {
        Self {
            name: crate::sys::wide(SESSION_NAME),
            started: false,
            last_error: String::new(),
            thread: None,
            acc: Arc::new(Acc::default()),
            alive: Arc::new(AtomicBool::new(false)),
            last_attempt: None,
        }
    }

    /// ETW 会话是否正在工作（已启动且消费线程仍存活）。
    pub fn is_available(&self) -> bool {
        self.started && self.alive.load(Ordering::Relaxed)
    }

    /// `EVENT_TRACE_PROPERTIES` + 会话名缓冲（8 字节对齐）。
    fn props(&self) -> Vec<u64> {
        props_for(&self.name)
    }

    /// 采样线程每拍调用：会话没开就开；会话死了（被外部停掉 / 线程退出）就在冷却后重开。
    pub fn ensure(&mut self) -> bool {
        if self.is_available() {
            return true;
        }
        if self.started {
            self.stop();
        }
        if let Some(t) = self.last_attempt {
            if t.elapsed() < RETRY_COOLDOWN {
                return false;
            }
        }
        self.start()
    }

    pub fn start(&mut self) -> bool {
        self.last_attempt = Some(Instant::now());
        if self.started {
            if self.alive.load(Ordering::Relaxed) {
                return true;
            }
            self.stop();
        }
        // 管理员令牌里 SeSystemProfilePrivilege 默认 Disabled，必须先打开。
        if let Err(e) = enable_system_profile_privilege() {
            self.last_error = crate::tf!("启用 SeSystemProfilePrivilege 失败（错误码 {e}）");
        }
        let mut session: u64 = 0;
        let handle: u64;
        unsafe {
            let mut attempt = 0;
            let p: *mut EventTraceProperties;
            let mut buf;
            loop {
                buf = self.props();
                let q = buf.as_mut_ptr() as *mut EventTraceProperties;
                // 不能用 SystemTraceControlGuid：本机经典 "NT Kernel Logger" 已被 WMI 占用，
                // 任何带内核 GUID 的新会话都会被拒（87 / 183）。实测「唯一 GUID +
                // EVENT_TRACE_SYSTEM_LOGGER_MODE + EnableTraceEx2(provider A)」同样能拿到
                // TCP/UDP v4/v6 的收发事件，且噪声只有启动时几百条 PnP 事件。
                (*q).wnode.guid = Guid {
                    data1: 0xA11C_E000 + GetCurrentProcessId(),
                    data2: 0x9ABC,
                    data3: 0xDEF0,
                    data4: [9, 8, 7, 6, 5, 4, 3, 2],
                };
                (*q).wnode.client_context = 1; // QPC
                (*q).wnode.flags = WNODE_FLAG_TRACED_GUID;
                (*q).buffer_size = 64;
                (*q).minimum_buffers = 8;
                (*q).maximum_buffers = 32;
                (*q).log_file_mode =
                    EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
                (*q).flush_timer = 1;
                (*q).enable_flags = 0;

                let mut rc = StartTraceW(&mut session, self.name.as_ptr(), q);
                if rc == ERROR_ALREADY_EXISTS {
                    // 同名残留（上次崩溃 / 另一个实例）：先停掉再开。
                    ControlTraceW(0, self.name.as_ptr(), q, EVENT_TRACE_CONTROL_STOP);
                    rc = StartTraceW(&mut session, self.name.as_ptr(), q);
                }
                if rc == ERROR_SUCCESS {
                    break;
                }
                // 系统记录器名额可能被崩溃残留占满：清掉属主已死的残留会话再试一次。
                if attempt == 0
                    && (rc == ERROR_ALREADY_EXISTS || rc == ERROR_NO_SYSTEM_RESOURCES)
                {
                    let swept = sweep_stale_sessions();
                    if !swept.is_empty() {
                        attempt += 1;
                        continue;
                    }
                }
                self.last_error = crate::tf!("StartTraceW 失败（错误码 {rc}）");
                return false;
            }
            p = buf.as_mut_ptr() as *mut EventTraceProperties;

            // 只开 provider A：实测它同时给出 TCP v4/v6 与 UDP v4/v6 的收发事件；
            // provider B 不含任何网络事件，却会带来每秒上万条 SystemTrace 噪声。
            let erc = EnableTraceEx2(
                session,
                &KERNEL_PROVIDER_A,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                TRACE_LEVEL_VERBOSE,
                KERNEL_PROVIDER_A_KEYWORD,
                0,
                0,
                std::ptr::null_mut(),
            );
            if erc != ERROR_SUCCESS {
                self.last_error = crate::tf!("EnableTraceEx2 失败（错误码 {erc}）");
                ControlTraceW(0, self.name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
                return false;
            }

            let mut lf: EventTraceLogfileW = std::mem::zeroed();
            lf.logger_name = self.name.as_ptr() as *mut u16;
            lf.process_trace_mode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            lf.event_record_callback = Some(on_event);
            lf.context = Arc::as_ptr(&self.acc) as *mut c_void;
            let trace = OpenTraceW(&mut lf);
            if trace == INVALID_PROCESSTRACE_HANDLE {
                let err = GetLastError();
                ControlTraceW(0, self.name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
                self.last_error = crate::tf!("OpenTraceW 失败（错误码 {err}）");
                return false;
            }

            handle = trace;
        }
        // ProcessTrace 阻塞到会话被停掉为止，放到独立线程里跑。
        let alive = self.alive.clone();
        alive.store(true, Ordering::Relaxed);
        self.thread = thread::Builder::new()
            .name("ail-nettrace".into())
            .spawn(move || unsafe {
                let h = [handle];
                ProcessTrace(h.as_ptr(), 1, std::ptr::null(), std::ptr::null());
                CloseTrace(handle);
                alive.store(false, Ordering::Relaxed);
            })
            .ok();
        self.started = true;
        self.last_error.clear();
        true
    }

    pub fn stop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        if !self.started {
            return;
        }
        let mut buf = self.props();
        unsafe {
            let p = buf.as_mut_ptr() as *mut EventTraceProperties;
            ControlTraceW(0, self.name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.started = false;
    }

    pub fn clear(&mut self) {
        if let Ok(mut m) = self.acc.recv.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.acc.sent.lock() {
            m.clear();
        }
    }

    /// 取出自上次调用以来各 PID 的累计收发字节数并清零。
    pub fn drain(&mut self) -> HashMap<u32, (u64, u64)> {
        let mut out: HashMap<u32, (u64, u64)> = HashMap::new();
        if let Ok(mut r) = self.acc.recv.lock() {
            for (pid, v) in r.drain() {
                if v > 0 {
                    out.insert(pid, (v, 0));
                }
            }
        }
        if let Ok(mut s) = self.acc.sent.lock() {
            for (pid, v) in s.drain() {
                if v == 0 {
                    continue;
                }
                out.entry(pid).or_insert((0, 0)).1 = v;
            }
        }
        out
    }
}

impl Drop for NetProc {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 诊断：依次尝试多种 StartTraceW 配置组合并打印返回码（probe 用）。
/// 只停止本函数自己成功创建的会话，绝不碰已存在的同名会话。
pub fn debug_start_variants() -> Vec<String> {
    struct V {
        label: &'static str,
        classic: bool,
        sys: bool,
        flags: u32,
        flush: u32,
        lfn: bool,
        kb: u32,
        min: u32,
        max: u32,
        exact: bool,
        /// 普通（非内核）会话：Wnode.Guid 用唯一 GUID，不设内核标志位。
        plain: bool,
        /// 是否加 EVENT_TRACE_REAL_TIME_MODE。
        rt: bool,
        client_context: u32,
    }
    let variants = [
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP flush=1 lfn=有"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: true, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP flush=1 lfn=0"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP flush=0 lfn=0"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 0, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS flags=0"), classic: false, sys: true, flags: 0, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT(无SYS) TCPIP"), classic: false, sys: false, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP kb=1024 min=1 max=128"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 1024, min: 1, max: 128, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP 精确BufferSize"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: true, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS PROCESS(0x1)"), classic: false, sys: true, flags: 0x1, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP|DISK_IO"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP | 0x100, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: "NT Kernel Logger RT|SYS TCPIP", classic: true, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: "NT Kernel Logger RT TCPIP", classic: true, sys: false, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("普通会话(唯一GUID) RT flags=0"), classic: false, sys: false, flags: 0, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: true, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("普通会话(唯一GUID) RT flush=0"), classic: false, sys: false, flags: 0, flush: 0, lfn: false, kb: 64, min: 2, max: 16, exact: true, plain: true, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("隔离：普通GUID + SYS + flags=0"), classic: false, sys: true, flags: 0, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: true, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("隔离：内核GUID + 无SYS + flags=0"), classic: false, sys: false, flags: 0, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP kb=4 min=2 max=16 flush=3"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 3, lfn: false, kb: 4, min: 2, max: 16, exact: false, plain: false, rt: true, client_context: 1 },
        V { label: crate::i18n::tr("自定义名 RT|SYS TCPIP ClientContext=2"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: true, client_context: 2 },
        V { label: crate::i18n::tr("自定义名 SYS(无RT) TCPIP"), classic: false, sys: true, flags: EVENT_TRACE_FLAG_NETWORK_TCPIP, flush: 1, lfn: false, kb: 64, min: 8, max: 32, exact: false, plain: false, rt: false, client_context: 1 },
    ];

    let pid = unsafe { GetCurrentProcessId() };
    let base = std::mem::size_of::<EventTraceProperties>();
    let mut out = Vec::new();
    out.push(match enable_system_profile_privilege() {
        Ok(()) => crate::i18n::tr("SeSystemProfilePrivilege: 已启用").to_string(),
        Err(e) => crate::tf!("SeSystemProfilePrivilege: 启用失败 err={e}"),
    });
    for (i, v) in variants.iter().enumerate() {
        let name_str = if v.classic {
            "NT Kernel Logger".to_string()
        } else {
            format!("AIL-Dbg-{pid}-{i}")
        };
        let name = crate::sys::wide(&name_str);
        let name_bytes = name.len() * 2;
        let total = base + name_bytes + 2;
        let mut buf: Vec<u64> = vec![0; total.div_ceil(8)];
        unsafe {
            let p = buf.as_mut_ptr() as *mut EventTraceProperties;
            std::ptr::copy_nonoverlapping(
                name.as_ptr() as *const u8,
                (p as *mut u8).add(base),
                name_bytes,
            );
            (*p).wnode.buffer_size = if v.exact {
                total as u32
            } else {
                (buf.len() * 8) as u32
            };
            (*p).logger_name_offset = base as u32;
            (*p).log_file_name_offset = if v.lfn { (base + name_bytes) as u32 } else { 0 };
            (*p).wnode.guid = if v.plain {
                // 普通会话：随便一个唯一 GUID，不碰内核标志位。
                Guid {
                    data1: 0xA11C_E000 + pid,
                    data2: 0x1234,
                    data3: 0x5678,
                    data4: [1, 2, 3, 4, 5, 6, 7, 8],
                }
            } else {
                SYSTEM_TRACE_CONTROL_GUID
            };
            (*p).wnode.client_context = v.client_context;
            (*p).wnode.flags = WNODE_FLAG_TRACED_GUID;
            (*p).buffer_size = v.kb;
            (*p).minimum_buffers = v.min;
            (*p).maximum_buffers = v.max;
            (*p).log_file_mode = (if v.rt { EVENT_TRACE_REAL_TIME_MODE } else { 0 })
                | if v.sys { EVENT_TRACE_SYSTEM_LOGGER_MODE } else { 0 };
            (*p).flush_timer = v.flush;
            (*p).enable_flags = v.flags;

            let mut session: u64 = 0;
            let rc = StartTraceW(&mut session, name.as_ptr(), p);
            let tail = match rc {
                0 => "  OK",
                ERROR_ALREADY_EXISTS => crate::i18n::tr("  已存在（未动它）"),
                _ => "",
            };
            out.push(format!("[{i}] {} -> rc={rc}{tail}", v.label));
            if rc == 0 {
                ControlTraceW(0, name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
            }
        }
    }
    out
}

/// 本机回环收发 `bytes` 字节，返回（发送，接收）。
fn loopback_traffic(bytes: usize) -> (usize, usize) {
    use std::io::{Read, Write};
    let Ok(listener) = std::net::TcpListener::bind("127.0.0.1:0") else {
        return (0, 0);
    };
    let Ok(addr) = listener.local_addr() else {
        return (0, 0);
    };
    let reader = thread::spawn(move || {
        let Ok((mut s, _)) = listener.accept() else {
            return 0usize;
        };
        let mut buf = vec![0u8; 65_536];
        let mut total = 0usize;
        while total < bytes {
            match s.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => total += n,
            }
        }
        total
    });
    let Ok(mut client) = std::net::TcpStream::connect(addr) else {
        return (0, 0);
    };
    let chunk = vec![7u8; 65_536];
    let mut sent = 0usize;
    while sent < bytes {
        match client.write(&chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => sent += n,
        }
    }
    drop(client);
    let got = reader.join().unwrap_or(0);
    (sent, got)
}

/// 诊断：按现役 C# 的做法（普通 GUID + SYSTEM_LOGGER_MODE + `EnableTraceEx2` 打开内核
/// provider）建会话，收一段回环流量，把回调收到的原始事件按 (provider, id, opcode)
/// 聚合并打印，用来确认哪几个事件带 PID / size 以及字段偏移。
pub fn debug_provider_events(traffic_bytes: usize) -> Vec<String> {
    use std::collections::BTreeMap;
    let mut out = Vec::new();
    if let Err(e) = enable_system_profile_privilege() {
        out.push(crate::tf!("启用 SeSystemProfilePrivilege 失败 err={e}"));
    }

    let pid = unsafe { GetCurrentProcessId() };
    let name = crate::sys::wide(&format!("AIL-DbgProv-{pid}"));
    let base = std::mem::size_of::<EventTraceProperties>();
    let name_bytes = name.len() * 2;
    let total = base + name_bytes + 2;
    let mut buf: Vec<u64> = vec![0; total.div_ceil(8)];
    let mut session: u64 = 0;
    unsafe {
        let p = buf.as_mut_ptr() as *mut EventTraceProperties;
        std::ptr::copy_nonoverlapping(
            name.as_ptr() as *const u8,
            (p as *mut u8).add(base),
            name_bytes,
        );
        (*p).wnode.buffer_size = (buf.len() * 8) as u32;
        (*p).logger_name_offset = base as u32;
        (*p).log_file_name_offset = 0;
        (*p).wnode.guid = Guid {
            data1: 0xA11C_E000 + pid,
            data2: 0x9ABC,
            data3: 0xDEF0,
            data4: [9, 8, 7, 6, 5, 4, 3, 2],
        };
        (*p).wnode.client_context = 1;
        (*p).wnode.flags = WNODE_FLAG_TRACED_GUID;
        (*p).buffer_size = 64;
        (*p).minimum_buffers = 8;
        (*p).maximum_buffers = 64;
        (*p).log_file_mode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
        (*p).flush_timer = 1;
        (*p).enable_flags = 0;

        let rc = StartTraceW(&mut session, name.as_ptr(), p);
        out.push(format!("StartTraceW rc={rc}"));
        if rc != ERROR_SUCCESS {
            return out;
        }
        let ra = EnableTraceEx2(
            session,
            &KERNEL_PROVIDER_A,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER,
            TRACE_LEVEL_VERBOSE,
            KERNEL_PROVIDER_A_KEYWORD,
            0,
            0,
            std::ptr::null_mut(),
        );
        let rb = EnableTraceEx2(
            session,
            &KERNEL_PROVIDER_B,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER,
            TRACE_LEVEL_VERBOSE,
            KERNEL_PROVIDER_B_KEYWORD,
            0,
            0,
            std::ptr::null_mut(),
        );
        out.push(format!("EnableTraceEx2 A rc={ra}  B rc={rb}"));
    }

    let handle: u64;
    unsafe {
        let mut lf: EventTraceLogfileW = std::mem::zeroed();
        lf.logger_name = name.as_ptr() as *mut u16;
        lf.process_trace_mode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        lf.event_record_callback = Some(on_event);
        handle = OpenTraceW(&mut lf);
        if handle == INVALID_PROCESSTRACE_HANDLE {
            let err = GetLastError();
            out.push(crate::tf!("OpenTraceW 失败 err={err}"));
            let p = buf.as_mut_ptr() as *mut EventTraceProperties;
            ControlTraceW(0, name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
            return out;
        }
    }

    DUMP_ON.store(true, Ordering::Relaxed);
    let th = thread::Builder::new()
        .name("ail-dbgprov".into())
        .spawn(move || unsafe {
            let h = [handle];
            ProcessTrace(h.as_ptr(), 1, std::ptr::null(), std::ptr::null());
            CloseTrace(handle);
        })
        .ok();

    let (sent, got) = loopback_traffic(traffic_bytes);
    out.push(crate::tf!("回环：sent={sent} got={got}"));
    std::thread::sleep(std::time::Duration::from_millis(1500));

    unsafe {
        let p = buf.as_mut_ptr() as *mut EventTraceProperties;
        ControlTraceW(0, name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
    }
    if let Some(t) = th {
        let _ = t.join();
    }
    DUMP_ON.store(false, Ordering::Relaxed);

    let entries = dump_take();
    out.push(crate::tf!("收到原始事件 {} 条", entries.len()));
    let mut agg: BTreeMap<String, (u64, u16, String)> = BTreeMap::new();
    for e in entries {
        let key = format!(
            "{} id={} op={} ver={} lvl={} task={} kw={:#x}",
            e.provider, e.id, e.opcode, e.version, e.level, e.task, e.keyword
        );
        let slot = agg.entry(key).or_insert((0, e.len, e.hex.clone()));
        slot.0 += 1;
    }
    for (k, (n, len, hex)) in agg {
        out.push(format!("  {k}  ×{n}  len={len}  data={hex}"));
    }
    out
}

/// 生成一段本机回环流量，返回实际发送字节数。
/// kind：0 = TCP v4，1 = TCP v6，2 = UDP v4，3 = UDP v6。
pub fn debug_traffic(kind: u8, bytes: usize) -> usize {
    use std::io::{Read, Write};
    match kind {
        0 | 1 => {
            let bind = if kind == 0 { "127.0.0.1:0" } else { "[::1]:0" };
            let Ok(listener) = std::net::TcpListener::bind(bind) else {
                return 0;
            };
            let Ok(addr) = listener.local_addr() else {
                return 0;
            };
            let reader = thread::spawn(move || {
                let Ok((mut s, _)) = listener.accept() else {
                    return 0usize;
                };
                let mut buf = vec![0u8; 65_536];
                let mut total = 0usize;
                while total < bytes {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => total += n,
                    }
                }
                total
            });
            let Ok(mut client) = std::net::TcpStream::connect(addr) else {
                return 0;
            };
            let chunk = vec![7u8; 65_536];
            let mut sent = 0usize;
            while sent < bytes {
                match client.write(&chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => sent += n,
                }
            }
            drop(client);
            let _ = reader.join();
            sent
        }
        2 | 3 => {
            let bind = if kind == 2 { "127.0.0.1:0" } else { "[::1]:0" };
            let Ok(rx) = std::net::UdpSocket::bind(bind) else {
                return 0;
            };
            let _ = rx.set_read_timeout(Some(std::time::Duration::from_millis(800)));
            let Ok(addr) = rx.local_addr() else {
                return 0;
            };
            let h = thread::spawn(move || {
                let mut buf = vec![0u8; 65_536];
                let mut total = 0usize;
                while total < bytes {
                    match rx.recv(&mut buf) {
                        Ok(n) => total += n,
                        Err(_) => break,
                    }
                }
                total
            });
            let Ok(tx) = std::net::UdpSocket::bind(bind) else {
                return 0;
            };
            let chunk = vec![7u8; 32_768];
            let mut sent = 0usize;
            while sent < bytes {
                match tx.send_to(&chunk, addr) {
                    Ok(n) => sent += n,
                    Err(_) => break,
                }
            }
            let _ = h.join();
            sent
        }
        _ => 0,
    }
}

/// 建一个会话 + 打开 provider + 收一段四类流量，返回（过程日志，收到的原始事件）。
fn run_provider_config(
    name_str: &str,
    sys: bool,
    enable_a: bool,
    enable_b: bool,
    traffic_bytes: usize,
) -> (Vec<String>, Vec<DumpEntry>) {
    let mut out = Vec::new();
    let name = crate::sys::wide(name_str);
    let base = std::mem::size_of::<EventTraceProperties>();
    let name_bytes = name.len() * 2;
    let total = base + name_bytes + 2;
    let mut buf: Vec<u64> = vec![0; total.div_ceil(8)];
    let mut session: u64 = 0;
    unsafe {
        let p = buf.as_mut_ptr() as *mut EventTraceProperties;
        std::ptr::copy_nonoverlapping(
            name.as_ptr() as *const u8,
            (p as *mut u8).add(base),
            name_bytes,
        );
        (*p).wnode.buffer_size = (buf.len() * 8) as u32;
        (*p).logger_name_offset = base as u32;
        (*p).log_file_name_offset = 0;
        (*p).wnode.guid = Guid {
            data1: 0xA11C_E000 + GetCurrentProcessId(),
            data2: 0x9ABC,
            data3: 0xDEF0,
            data4: [9, 8, 7, 6, 5, 4, 3, 2],
        };
        (*p).wnode.client_context = 1;
        (*p).wnode.flags = WNODE_FLAG_TRACED_GUID;
        (*p).buffer_size = 64;
        (*p).minimum_buffers = 8;
        (*p).maximum_buffers = 64;
        (*p).log_file_mode = EVENT_TRACE_REAL_TIME_MODE
            | if sys { EVENT_TRACE_SYSTEM_LOGGER_MODE } else { 0 };
        (*p).flush_timer = 1;
        (*p).enable_flags = 0;

        let rc = StartTraceW(&mut session, name.as_ptr(), p);
        out.push(format!("StartTraceW rc={rc}"));
        if rc != ERROR_SUCCESS {
            return (out, Vec::new());
        }
        if enable_a {
            let r = EnableTraceEx2(
                session,
                &KERNEL_PROVIDER_A,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                TRACE_LEVEL_VERBOSE,
                KERNEL_PROVIDER_A_KEYWORD,
                0,
                0,
                std::ptr::null_mut(),
            );
            out.push(format!("Enable A rc={r}"));
        }
        if enable_b {
            let r = EnableTraceEx2(
                session,
                &KERNEL_PROVIDER_B,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                TRACE_LEVEL_VERBOSE,
                KERNEL_PROVIDER_B_KEYWORD,
                0,
                0,
                std::ptr::null_mut(),
            );
            out.push(format!("Enable B rc={r}"));
        }
    }

    let handle: u64;
    unsafe {
        let mut lf: EventTraceLogfileW = std::mem::zeroed();
        lf.logger_name = name.as_ptr() as *mut u16;
        lf.process_trace_mode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        lf.event_record_callback = Some(on_event);
        handle = OpenTraceW(&mut lf);
        if handle == INVALID_PROCESSTRACE_HANDLE {
            let err = GetLastError();
            out.push(crate::tf!("OpenTraceW 失败 err={err}"));
            let p = buf.as_mut_ptr() as *mut EventTraceProperties;
            ControlTraceW(0, name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
            return (out, Vec::new());
        }
    }

    DUMP_ON.store(true, Ordering::Relaxed);
    let th = thread::Builder::new()
        .name("ail-dbgmx".into())
        .spawn(move || unsafe {
            let h = [handle];
            ProcessTrace(h.as_ptr(), 1, std::ptr::null(), std::ptr::null());
            CloseTrace(handle);
        })
        .ok();

    for kind in 0..4u8 {
        let s = debug_traffic(kind, traffic_bytes);
        out.push(crate::tf!("流量 kind={kind} sent={s}"));
    }
    std::thread::sleep(std::time::Duration::from_millis(1200));

    unsafe {
        let p = buf.as_mut_ptr() as *mut EventTraceProperties;
        ControlTraceW(0, name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
    }
    if let Some(t) = th {
        let _ = t.join();
    }
    DUMP_ON.store(false, Ordering::Relaxed);
    (out, dump_take())
}

/// 诊断矩阵：分别用「普通会话 / 系统记录器会话」×「A+B / 只 A / 只 B」建会话，
/// 各收一段 TCP v4/v6 + UDP v4/v6 流量，事件按 (provider, opcode) 聚合。
/// 用来确认：① 哪种配置既够用又安静；② TCP/UDP、v4/v6 各自来自哪个 provider。
pub fn debug_provider_matrix() -> Vec<String> {
    use std::collections::BTreeMap;
    let mut out = Vec::new();
    if let Err(e) = enable_system_profile_privilege() {
        out.push(crate::tf!("启用 SeSystemProfilePrivilege 失败 err={e}"));
    }
    let my_pid = unsafe { GetCurrentProcessId() };

    struct Cfg {
        label: &'static str,
        sys: bool,
        a: bool,
        b: bool,
    }
    let cfgs = [
        Cfg { label: crate::i18n::tr("SYS 会话 + A + B"), sys: true, a: true, b: true },
        Cfg { label: crate::i18n::tr("SYS 会话 + 只 A"), sys: true, a: true, b: false },
        Cfg { label: crate::i18n::tr("SYS 会话 + 只 B"), sys: true, a: false, b: true },
    ];

    for (ci, cfg) in cfgs.iter().enumerate() {
        out.push(crate::tf!("=== 配置 {ci}：{} ===", cfg.label));
        let name = format!("AIL-DbgMx-{my_pid}-{ci}");
        let before = events_seen();
        let (diag, entries) = run_provider_config(&name, cfg.sys, cfg.a, cfg.b, 256 * 1024);
        let total = events_seen() - before;
        out.extend(diag);
        let mut agg: BTreeMap<String, (u64, u64, u16, u32, u32)> = BTreeMap::new();
        for e in &entries {
            let key = format!("{} op={}", e.provider, e.opcode);
            let slot = agg.entry(key).or_insert((0, 0, e.len, e.pid0, e.size4));
            slot.0 += 1;
            if e.pid0 == my_pid {
                slot.1 += 1;
            }
        }
        out.push(crate::tf!(
            "真实事件总数 {total}（dump 上限 {}，已采样 {}），分组 {}",
            entries.len(),
            entries.len(),
            agg.len()
        ));
        for (k, (n, hits, len, pid0, size4)) in agg {
            out.push(crate::tf!(
                "  {k}  ×{n}  本进程={hits}  len={len}  样例 pid0={pid0} size4={size4}"
            ));
        }
    }
    out
}
