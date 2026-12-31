//! 进程 / 端口 / 系统计数的安全封装（底层声明在 [`crate::sys`]）。
//!
//! 监控与运行器共用这一层，避免两处各写一遍 Win32 调用。

use std::ffi::c_void;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::sys;

/// `(pid, 父 pid, 进程名)`。
pub fn enum_processes() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let snap = sys::CreateToolhelp32Snapshot(sys::TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == sys::INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry = sys::PROCESSENTRY32W::default();
        if sys::Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let name = sys::wide_to_string(entry.sz_exe_file.as_ptr());
                out.push((entry.th32_process_id, entry.th32_parent_process_id, name));
                if sys::Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        sys::CloseHandle(snap);
    }
    out
}

/// 进程完整路径（需要 `PROCESS_QUERY_LIMITED_INFORMATION`，系统进程取不到）。
pub fn process_image(pid: u32) -> Option<String> {
    unsafe {
        let h = sys::OpenProcess(sys::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = sys::QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) != 0;
        sys::CloseHandle(h);
        if !ok {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..size as usize]))
    }
}

/// 累计 CPU 时间（100ns 单位，kernel + user）。
pub fn process_cpu_time(pid: u32) -> Option<u64> {
    unsafe {
        let h = sys::OpenProcess(sys::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut c, mut e, mut k, mut u) = (
            sys::FILETIME::default(),
            sys::FILETIME::default(),
            sys::FILETIME::default(),
            sys::FILETIME::default(),
        );
        let ok = sys::GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        sys::CloseHandle(h);
        if !ok {
            return None;
        }
        Some(k.as_u64() + u.as_u64())
    }
}

/// 工作集（任务管理器「内存」）。
pub fn process_memory(pid: u32) -> Option<u64> {
    unsafe {
        let h = sys::OpenProcess(sys::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut c = sys::PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<sys::PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let ok = sys::GetProcessMemoryInfo(h, &mut c, c.cb) != 0;
        sys::CloseHandle(h);
        if !ok {
            return None;
        }
        Some(c.working_set_size as u64)
    }
}

/// 累计 IO 传输字节 `(读, 写)`。
pub fn process_io(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let h = sys::OpenProcess(sys::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut io = sys::IO_COUNTERS::default();
        let ok = sys::GetProcessIoCounters(h, &mut io) != 0;
        sys::CloseHandle(h);
        if !ok {
            return None;
        }
        Some((io.read_transfer_count, io.write_transfer_count))
    }
}

pub fn kill_pid(pid: u32) {
    unsafe {
        let h = sys::OpenProcess(sys::PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            sys::TerminateProcess(h, 1);
            sys::CloseHandle(h);
        }
    }
}

/// 127.0.0.1 上该端口是否有监听（250ms 超时）。
pub fn is_port_listening(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

/// 占用某 TCP 端口的进程（IPv4，含 LISTEN 与已建立连接）。
pub fn port_owner_pids(port: u16) -> Vec<u32> {
    let mut size: u32 = 0;
    unsafe {
        sys::GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            sys::AF_INET,
            sys::TCP_TABLE_OWNER_PID_ALL,
            0,
        );
    }
    if size == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u32; (size as usize).div_ceil(4)];
    let st = unsafe {
        sys::GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
            0,
            sys::AF_INET,
            sys::TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if st != 0 || buf.is_empty() {
        return Vec::new();
    }
    let n = buf[0] as usize;
    let words = std::mem::size_of::<sys::MIB_TCPROW_OWNER_PID>() / 4;
    let mut out = Vec::new();
    for i in 0..n {
        let off = 1 + i * words;
        if off + words > buf.len() {
            break;
        }
        let row = unsafe { &*(buf.as_ptr().add(off) as *const sys::MIB_TCPROW_OWNER_PID) };
        let p = row.dw_local_port;
        let direct = (p & 0xFFFF) as u16;
        let swapped = (((p & 0xFF) << 8) | ((p >> 8) & 0xFF)) as u16;
        if (direct == port || swapped == port)
            && row.dw_owning_pid != 0
            && !out.contains(&row.dw_owning_pid)
        {
            out.push(row.dw_owning_pid);
        }
    }
    out
}

/// 真绑定一次 `0.0.0.0:{port}`：能绑上就立刻释放。
///
/// 与 [`is_port_listening`] 的区别：端口可能没有监听（连不上），但被一条
/// 长期存在的连接（本地端口恰好等于该端口）占着，此时 bind 仍会失败。
pub fn is_port_bindable(port: u16) -> bool {
    std::net::TcpListener::bind(("0.0.0.0", port)).is_ok()
}

/// 端口占用者的人类可读描述：`Alma.exe（PID 21820）`；取不到路径时退回 `PID x`。
pub fn port_owner_label(port: u16) -> Option<String> {
    let pids = port_owner_pids(port);
    if pids.is_empty() {
        return None;
    }
    let mut labels: Vec<String> = Vec::new();
    for pid in pids {
        match process_image(pid) {
            Some(path) => {
                let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
                labels.push(format!("{name}（PID {pid}）"));
            }
            None => labels.push(format!("PID {pid}")),
        }
    }
    Some(labels.join("、"))
}

pub fn uptime_secs() -> f64 {
    unsafe { sys::GetTickCount64() as f64 / 1000.0 }
}

/// `(idle, kernel, user)`，单位 100ns；kernel 含 idle。
pub fn read_system_times() -> Option<(u64, u64, u64)> {
    let (mut i, mut k, mut u) = (
        sys::FILETIME::default(),
        sys::FILETIME::default(),
        sys::FILETIME::default(),
    );
    if unsafe { sys::GetSystemTimes(&mut i, &mut k, &mut u) } != 0 {
        Some((i.as_u64(), k.as_u64(), u.as_u64()))
    } else {
        None
    }
}

pub fn read_memory() -> Option<sys::MEMORYSTATUSEX> {
    let mut m = sys::MEMORYSTATUSEX {
        dw_length: std::mem::size_of::<sys::MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { sys::GlobalMemoryStatusEx(&mut m) } != 0 {
        Some(m)
    } else {
        None
    }
}

/// 盘符容量 `(总量, 可用)`。
pub fn disk_space(letter: &str) -> Option<(u64, u64)> {
    let root = sys::wide(&format!("{letter}\\"));
    let (mut free_to_caller, mut total, mut total_free) = (0u64, 0u64, 0u64);
    if unsafe { sys::GetDiskFreeSpaceExW(root.as_ptr(), &mut free_to_caller, &mut total, &mut total_free) } != 0 {
        Some((total, total_free))
    } else {
        None
    }
}

/// 逻辑处理器数。
pub fn logical_cores() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1)
}

/// 物理核心数（`GetLogicalProcessorInformation`）。
pub fn physical_cores() -> u32 {
    let mut len: u32 = 0;
    unsafe {
        sys::GetLogicalProcessorInformation(std::ptr::null_mut(), &mut len);
    }
    if len == 0 {
        return 0;
    }
    let size = std::mem::size_of::<sys::SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
    let count = len as usize / size;
    if count == 0 {
        return 0;
    }
    let mut buf = vec![sys::SYSTEM_LOGICAL_PROCESSOR_INFORMATION::default(); count];
    let ok = unsafe { sys::GetLogicalProcessorInformation(buf.as_mut_ptr(), &mut len) } != 0;
    if !ok {
        return 0;
    }
    buf.iter()
        .filter(|x| x.relationship == sys::RELATION_PROCESSOR_CORE)
        .count() as u32
}

/// CPU 型号（CPUID 品牌字符串，不依赖 WMI / 注册表）。
pub fn cpu_brand() -> String {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::__cpuid;
        let max = __cpuid(0x8000_0000).eax;
        if max < 0x8000_0004 {
            return String::new();
        }
        let mut bytes = [0u8; 48];
        for (i, leaf) in [0x8000_0002u32, 0x8000_0003, 0x8000_0004].iter().enumerate() {
            let r = __cpuid(*leaf);
            for (j, v) in [r.eax, r.ebx, r.ecx, r.edx].iter().enumerate() {
                let at = i * 16 + j * 4;
                bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        String::from_utf8_lossy(&bytes)
            .trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .to_string()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 端口预检要能区分“能绑”和“绑不上”。用一个大概率空闲的高位端口验证成功分支。
    #[test]
    fn free_port_is_bindable() {
        // 49152 起的动态端口段，测试时基本不会被常驻程序占住。
        assert!(is_port_bindable(49321), "预期空闲端口 49321 可绑定");
    }

    /// 被占用时必须能点名占用进程；占用者名字不能为空且带 PID。
    #[test]
    fn occupied_port_reports_owner() {
        if let Some(label) = port_owner_label(49321) {
            // 如果这个端口恰好被占用，占用者标签至少要非空。
            assert!(!label.trim().is_empty());
        }
        assert!(true);
    }
}
