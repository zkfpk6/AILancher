//! PDH（性能数据助手）通配计数器的安全封装。
//!
//! 现役 C# 版把 GPU 与磁盘计数器都放在一个常驻查询里，每拍只 `CollectQueryData` 一次，
//! 这里保持同样的做法：一个 [`PdhQuery`] 里挂多个 [`PdhCounter`]，一次采集、多次读取。

use std::ffi::c_void;

use crate::sys;

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_CSTATUS_VALID_DATA: u32 = 0x0;
const PDH_CSTATUS_NEW_DATA: u32 = 0x1;

pub struct PdhQuery {
    handle: isize,
}

pub struct PdhCounter {
    handle: isize,
}

impl PdhQuery {
    pub fn new() -> Option<Self> {
        let mut h: isize = 0;
        let st = unsafe { sys::PdhOpenQueryW(std::ptr::null(), 0, &mut h) };
        if st == 0 && h != 0 { Some(Self { handle: h }) } else { None }
    }

    /// 计数器路径用英文名（`PdhAddEnglishCounterW`），不受系统语言影响。
    pub fn add(&self, path: &str) -> Option<PdhCounter> {
        let w = sys::wide(path);
        let mut h: isize = 0;
        let st = unsafe { sys::PdhAddEnglishCounterW(self.handle, w.as_ptr(), 0, &mut h) };
        if st == 0 && h != 0 { Some(PdhCounter { handle: h }) } else { None }
    }

    pub fn collect(&self) -> bool {
        unsafe { sys::PdhCollectQueryData(self.handle) == 0 }
    }
}

impl Drop for PdhQuery {
    fn drop(&mut self) {
        unsafe {
            sys::PdhCloseQuery(self.handle);
        }
    }
}

impl PdhCounter {
    /// 读取通配计数器的全部实例：`[(实例名, 值)]`。
    pub fn read_array(&self) -> Vec<(String, f64)> {
        let mut size: u32 = 0;
        let mut count: u32 = 0;
        let st = unsafe {
            sys::PdhGetFormattedCounterArrayW(
                self.handle,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if st != PDH_MORE_DATA || size == 0 {
            return Vec::new();
        }

        // 用 u64 缓冲保证 8 字节对齐（条目里有指针与 double）。
        let words = (size as usize).div_ceil(8);
        let mut buf = vec![0u64; words];
        let st = unsafe {
            sys::PdhGetFormattedCounterArrayW(
                self.handle,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                buf.as_mut_ptr() as *mut c_void,
            )
        };
        if st != 0 {
            return Vec::new();
        }

        let stride = std::mem::size_of::<sys::PDH_FMT_COUNTERVALUE_ITEM>();
        let base = buf.as_ptr() as *const u8;
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let item = unsafe { &*(base.add(i * stride) as *const sys::PDH_FMT_COUNTERVALUE_ITEM) };
            if item.c_status != PDH_CSTATUS_VALID_DATA && item.c_status != PDH_CSTATUS_NEW_DATA {
                continue;
            }
            let name = unsafe { sys::wide_to_string(item.sz_name) };
            let v = item.double_value;
            if name.is_empty() || !v.is_finite() || v < 0.0 {
                continue;
            }
            out.push((name, v));
        }
        out
    }
}
