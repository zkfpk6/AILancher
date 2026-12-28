//! 采样历史（对应现役 `SampleHistory.cs`）。
//!
//! 按天写 `data/sample-history/YYYY-MM-DD.jsonl`，字段与现役完全一致（camelCase、null 省略），
//! 因此 Rust 版与 C# 版可以互相读同一份历史。录制时只保持当天文件句柄追加写入；
//! 单日条数上限由 [`SampleHistoryStore::set_limit`] 控制（0 = 不限制）。

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::monitor::{MonitorSnapshot, ProcSnap};
use crate::paths::AppPaths;
use crate::runner::{ServiceRunner, SvcState};
use crate::sys;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryGpu {
    pub util: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub shared_used: u64,
    pub shared_total: u64,
    pub three_d: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistorySvc {
    pub id: String,
    pub name: String,
    pub cpu: f64,
    pub mem: u64,
    pub gpu_mem: u64,
    pub gpu_shared: u64,
    pub gpu_3d: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryProc {
    pub pid: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    pub cpu: f64,
    pub mem: u64,
    pub gpu_mem: u64,
    pub gpu_3d: f64,
}

/// 一次采样记录：总量 + 温度 + 正在运行的服务明细 + 候选进程前几名。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SampleRecord {
    /// Unix 毫秒。
    pub ts: u64,
    pub cpu: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_temp: Option<f64>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub mem_pct: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_temp: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<HistoryGpu>,
    pub services: Vec<HistorySvc>,
    pub top_procs: Vec<HistoryProc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryDayInfo {
    pub date: String,
    pub size_bytes: u64,
}

struct Inner {
    writer: Option<BufWriter<File>>,
    open_day: String,
    day_count: usize,
}

pub struct SampleHistoryStore {
    dir: PathBuf,
    legacy: PathBuf,
    limit: AtomicUsize,
    inner: Mutex<Inner>,
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 当前本地时区相对 UTC 的偏移（秒）。
fn utc_offset_secs() -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = sys::local_time();
    let local = days_from_civil(y as i64, mo as i64, d as i64) * 86_400
        + h as i64 * 3600
        + mi as i64 * 60
        + s as i64;
    local - now
}

fn day_of(ts_ms: u64) -> String {
    let secs = (ts_ms / 1000) as i64 + utc_offset_secs();
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// 校验 `YYYY-MM-DD`（含真实日期校验），非法返回 `None`。
pub fn normalize_day(day: Option<&str>) -> Option<String> {
    let d = day?.trim();
    let b = d.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = d[0..4].parse().ok()?;
    let m: i64 = d[5..7].parse().ok()?;
    let dd: i64 = d[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&dd) {
        return None;
    }
    if civil_from_days(days_from_civil(y, m, dd)) != (y, m, dd) {
        return None;
    }
    Some(d.to_string())
}

pub fn today() -> String {
    sys::stamp_day()
}

fn count_lines(path: &Path) -> usize {
    let Ok(f) = File::open(path) else {
        return 0;
    };
    BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter(|l| !l.trim().is_empty())
        .count()
}

fn batch_for(limit: usize) -> usize {
    if limit <= 500 {
        0
    } else {
        (limit / 10).clamp(1, 200)
    }
}

impl SampleHistoryStore {
    pub fn new(paths: &AppPaths) -> Self {
        Self::with_dir(
            paths.sample_history_dir(),
            paths.legacy_sample_history_file(),
        )
    }

    /// 指定目录（用于读取现役 C# 版写下的历史）。
    pub fn with_dir(dir: impl Into<PathBuf>, legacy: impl Into<PathBuf>) -> Self {
        let s = Self {
            dir: dir.into(),
            legacy: legacy.into(),
            limit: AtomicUsize::new(0),
            inner: Mutex::new(Inner {
                writer: None,
                open_day: String::new(),
                day_count: 0,
            }),
        };
        s.migrate_legacy();
        s
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    /// 单日最大记录条数；0 = 不限制。设置后若当天已超上限，立即裁剪。
    pub fn set_limit(&self, max: usize) {
        let mut g = self.inner.lock().unwrap();
        self.limit.swap(max, Ordering::Relaxed);
        if max == 0 {
            return;
        }
        let day = today();
        let path = self.dir.join(format!("{day}.jsonl"));
        // 即使上限没变，也检查一次当天文件是否已经超限（例如上次裁剪失败或刚加载就被外部追加）。
        if path.exists() && count_lines(&path) > max {
            self.trim_day(&mut g, &day, max);
        }
    }

    /// 当天已记录条数。
    pub fn count(&self) -> usize {
        let g = self.inner.lock().unwrap();
        let day = today();
        if g.writer.is_some() && g.open_day == day {
            g.day_count
        } else {
            count_lines(&self.dir.join(format!("{day}.jsonl")))
        }
    }

    pub fn days(&self) -> Vec<HistoryDayInfo> {
        let mut list = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|x| x.to_str()) else {
                    continue;
                };
                let Some(day) = normalize_day(Some(stem)) else {
                    continue;
                };
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                list.push(HistoryDayInfo {
                    date: day,
                    size_bytes: size,
                });
            }
        }
        list.sort_by(|a, b| b.date.cmp(&a.date));
        list
    }

    pub fn read_day(&self, day: Option<&str>) -> Vec<SampleRecord> {
        let Some(d) = normalize_day(day) else {
            return Vec::new();
        };
        let path = self.dir.join(format!("{d}.jsonl"));
        let Ok(f) = File::open(&path) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(rec) = serde_json::from_str::<SampleRecord>(&line) {
                if rec.ts > 0 {
                    out.push(rec);
                }
            }
        }
        out
    }

    /// 记录一次采样（现役：有服务运行时每 2 秒一条）。
    pub fn record(&self, snap: &MonitorSnapshot, runner: &ServiceRunner) {
        if !snap.ts.is_finite() || snap.ts <= 0.0 {
            return;
        }
        let rec = build_record(snap, runner);
        let Ok(line) = serde_json::to_string(&rec) else {
            return;
        };
        let day = day_of(rec.ts);
        let mut g = self.inner.lock().unwrap();
        if !self.ensure_writer(&mut g, &day) {
            return;
        }
        let Some(w) = g.writer.as_mut() else {
            return;
        };
        if writeln!(w, "{line}").is_err() || w.flush().is_err() {
            g.writer = None;
            g.open_day.clear();
            return;
        }
        g.day_count += 1;

        let limit = self.limit();
        if limit > 0 {
            let batch = batch_for(limit);
            if g.day_count > limit + batch {
                self.trim_day(&mut g, &day, limit);
            }
        }
    }

    fn ensure_writer(&self, g: &mut Inner, day: &str) -> bool {
        if g.writer.is_some() && g.open_day == day {
            return true;
        }
        g.writer = None;
        g.open_day.clear();
        if fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        let path = self.dir.join(format!("{day}.jsonl"));
        g.day_count = if path.exists() {
            count_lines(&path)
        } else {
            0
        };
        let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) else {
            return false;
        };
        g.writer = Some(BufWriter::new(f));
        g.open_day = day.to_string();
        true
    }

    /// 只保留当天最后 `keep` 条。
    fn trim_day(&self, g: &mut Inner, day: &str, keep: usize) {
        let reopen = g.writer.is_some() && g.open_day == day;
        g.writer = None;
        g.open_day.clear();
        let path = self.dir.join(format!("{day}.jsonl"));
        let Ok(f) = File::open(&path) else {
            return;
        };
        let mut tail: std::collections::VecDeque<String> = std::collections::VecDeque::new();
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            tail.push_back(line);
            while tail.len() > keep {
                tail.pop_front();
            }
        }
        let tmp = path.with_extension("jsonl.tmp");
        let Ok(mut w) = File::create(&tmp) else {
            return;
        };
        for line in &tail {
            let _ = writeln!(w, "{line}");
        }
        drop(w);
        if fs::rename(&tmp, &path).is_err() {
            // Windows 上目标文件偶发被占用：退回覆盖写，失败则保留原文件。
            if fs::copy(&tmp, &path).is_err() {
                let _ = fs::remove_file(&tmp);
                return;
            }
            let _ = fs::remove_file(&tmp);
        }
        if reopen {
            if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
                g.writer = Some(BufWriter::new(f));
                g.open_day = day.to_string();
                g.day_count = tail.len();
            }
        }
    }

    pub fn clear_day(&self, day: Option<&str>) -> bool {
        let Some(d) = normalize_day(day) else {
            return false;
        };
        let mut g = self.inner.lock().unwrap();
        if g.open_day == d {
            g.writer = None;
            g.open_day.clear();
        }
        let path = self.dir.join(format!("{d}.jsonl"));
        if path.exists() {
            fs::remove_file(&path).is_ok()
        } else {
            true
        }
    }

    pub fn clear_all(&self) -> bool {
        let mut g = self.inner.lock().unwrap();
        g.writer = None;
        g.open_day.clear();
        let mut ok = true;
        if let Ok(rd) = fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                if e.path().extension().and_then(|x| x.to_str()) == Some("jsonl") {
                    ok &= fs::remove_file(e.path()).is_ok();
                }
            }
        }
        if self.legacy.exists() {
            ok &= fs::remove_file(&self.legacy).is_ok();
        }
        ok
    }

    /// v1.4.5 的单文件 `data/sample-history.jsonl` 按日期拆分进来。
    fn migrate_legacy(&self) {
        if !self.legacy.exists() {
            return;
        }
        let Ok(f) = File::open(&self.legacy) else {
            return;
        };
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(rec) = serde_json::from_str::<SampleRecord>(&line) else {
                continue;
            };
            if rec.ts == 0 {
                continue;
            }
            groups.entry(day_of(rec.ts)).or_default().push(line);
        }
        if fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let mut all_ok = true;
        for (day, lines) in groups {
            let path = self.dir.join(format!("{day}.jsonl"));
            let mut existing: std::collections::HashSet<String> = std::collections::HashSet::new();
            if let Ok(old) = File::open(&path) {
                for l in BufReader::new(old).lines().map_while(Result::ok) {
                    if !l.trim().is_empty() {
                        existing.insert(l);
                    }
                }
            }
            let mut w = match OpenOptions::new().create(true).append(true).open(&path) {
                Ok(w) => w,
                Err(_) => {
                    all_ok = false;
                    continue;
                }
            };
            for l in lines {
                if !existing.insert(l.clone()) {
                    continue;
                }
                if writeln!(w, "{l}").is_err() {
                    all_ok = false;
                    break;
                }
            }
        }
        // 只有全部写成功才删除旧文件，避免磁盘/权限失败导致历史数据丢失。
        if all_ok {
            let _ = fs::remove_file(&self.legacy);
        }
    }
}

fn build_record(snap: &MonitorSnapshot, runner: &ServiceRunner) -> SampleRecord {
    let mut rec = SampleRecord {
        ts: snap.ts as u64,
        cpu: r1(snap.cpu),
        cpu_temp: snap.cpu_temp,
        mem_used: snap.mem_used,
        mem_total: snap.mem_total,
        mem_pct: r1(snap.mem_pct),
        mem_temp: snap.mem_temp,
        ..Default::default()
    };

    if let Some(g) = snap.gpu.as_ref() {
        rec.gpu = Some(HistoryGpu {
            util: r1(g.util),
            mem_used: g.mem_used,
            mem_total: g.mem_total,
            shared_used: g.shared_used,
            shared_total: g.shared_total,
            three_d: r1(g.three_d),
            temp: if g.temp > 0.0 { Some(g.temp) } else { None },
            power: if g.power > 0.0 { Some(g.power) } else { None },
        });
    }

    // 只记录正在运行 / 启动中的服务。
    let defs = runner.defs();
    for st in runner.statuses() {
        if !matches!(st.state, SvcState::Running | SvcState::Starting) {
            continue;
        }
        let name = defs
            .iter()
            .find(|d| d.id.eq_ignore_ascii_case(&st.id))
            .map(|d| d.name.clone())
            .unwrap_or_else(|| st.id.clone());
        let ss = snap
            .services
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&st.id));
        rec.services.push(HistorySvc {
            id: st.id.clone(),
            name,
            cpu: ss.map(|s| s.cpu).unwrap_or(0.0),
            mem: ss.map(|s| s.mem).unwrap_or(0),
            gpu_mem: ss.map(|s| s.gpu_mem).unwrap_or(0),
            gpu_shared: ss.map(|s| s.gpu_shared).unwrap_or(0),
            gpu_3d: ss.map(|s| s.gpu_3d).unwrap_or(0.0),
        });
    }

    // 候选进程：CPU / 内存各取前 4、显存取前 2，去重后按 CPU 排序最多 8 个。
    fn take<'a>(chosen: &mut Vec<&'a ProcSnap>, src: Vec<&'a ProcSnap>, n: usize) {
        for p in src.into_iter().take(n) {
            if !chosen.iter().any(|x| x.pid == p.pid) {
                chosen.push(p);
            }
        }
    }

    let mut chosen: Vec<&ProcSnap> = Vec::new();
    let mut by_cpu: Vec<&ProcSnap> = snap.procs.iter().collect();
    by_cpu.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
    take(&mut chosen, by_cpu, 4);
    let mut by_mem: Vec<&ProcSnap> = snap.procs.iter().collect();
    by_mem.sort_by(|a, b| b.mem.cmp(&a.mem));
    take(&mut chosen, by_mem, 4);
    let mut by_gpu: Vec<&ProcSnap> = snap.procs.iter().collect();
    by_gpu.sort_by(|a, b| b.gpu_mem.cmp(&a.gpu_mem));
    take(&mut chosen, by_gpu, 2);

    chosen.sort_by(|a, b| {
        b.cpu
            .partial_cmp(&a.cpu)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.mem.cmp(&a.mem))
    });
    rec.top_procs = chosen
        .into_iter()
        .take(8)
        .map(|p| HistoryProc {
            pid: p.pid,
            name: p.name.clone(),
            exe: if p.exe.is_empty() {
                None
            } else {
                Some(p.exe.clone())
            },
            cpu: r1(p.cpu),
            mem: p.mem,
            gpu_mem: p.gpu_mem,
            gpu_3d: p.gpu_3d,
        })
        .collect();

    rec
}

/// 采样阈值判定：CPU、内存、显存、GPU 3D 任一项达到阈值（含等于）才记录。
pub fn should_record(snap: &MonitorSnapshot, threshold_pct: f64) -> bool {
    let t = if threshold_pct.is_finite() { threshold_pct.clamp(1.0, 100.0) } else { 90.0 };
    let vram = snap
        .gpu
        .as_ref()
        .filter(|g| g.mem_total > 0)
        .map(|g| g.mem_used as f64 / g.mem_total as f64 * 100.0)
        .unwrap_or(0.0);
    let gpu3d = snap.gpu.as_ref().map(|g| g.three_d).unwrap_or(0.0);
    [snap.cpu, snap.mem_pct, vram, gpu3d]
        .into_iter()
        .any(|v| v.is_finite() && v >= t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::{GpuSnap, MonitorSnapshot};

    fn snap(cpu: f64, mem: f64, used: u64, total: u64, gpu3d: f64) -> MonitorSnapshot {
        MonitorSnapshot {
            cpu,
            mem_pct: mem,
            gpu: Some(GpuSnap {
                mem_used: used,
                mem_total: total,
                three_d: gpu3d,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn record_only_when_any_dimension_reaches_threshold() {
        assert!(!should_record(&snap(50.0, 60.0, 10, 100, 30.0), 90.0));
        assert!(should_record(&snap(90.0, 10.0, 10, 100, 0.0), 90.0));
        assert!(should_record(&snap(10.0, 90.0, 10, 100, 0.0), 90.0));
        assert!(should_record(&snap(10.0, 10.0, 9, 10, 0.0), 90.0));
        assert!(should_record(&snap(10.0, 10.0, 1, 100, 90.0), 90.0));
        assert!(should_record(&snap(85.0, 10.0, 1, 100, 0.0), 85.0));
        assert!(!should_record(&snap(84.9, 10.0, 1, 100, 0.0), 85.0));
        // 没有 GPU 数据时只看 CPU / 内存，不因缺省 0 误判。
        let mut no_gpu = MonitorSnapshot { cpu: 10.0, mem_pct: 20.0, ..Default::default() };
        assert!(!should_record(&no_gpu, 90.0));
        no_gpu.cpu = 95.0;
        assert!(should_record(&no_gpu, 90.0));
    }
}
