//! 核心冒烟测试：不带界面，直接打印监控快照与各新模块的自检结果。
//!
//! 运行：`cargo run -p ail-core --example probe`
//!
//! 自检内容：温度（磁盘 ioctl / CPU ACPI 热区）、每进程网速（内核 ETW + 本地回环收发对账）、
//! 采样历史（读写现役 C# 版文件 + 自身往返）、开机自启状态（只读查询）。

use std::path::{Path, PathBuf};
use std::time::Duration;

use ail_core::history::SampleHistoryStore;
use ail_core::monitor::Monitor;
use ail_core::netproc::NetProc;
use ail_core::paths::AppPaths;
use ail_core::proc;
use ail_core::runner::ServiceRunner;
use ail_core::temps::Temps;
use ail_core::{autostart, hwinfo, netproc};

fn gb(v: u64) -> f64 {
    v as f64 / 1024.0 / 1024.0 / 1024.0
}

fn mb(v: u64) -> f64 {
    v as f64 / 1024.0 / 1024.0
}

/// 独立会话的字节级对账：四类流量各 2 MB，核对 drain 出来的字节数。
///
/// 必须在 `Monitor` 起来之前跑：本机同时只能存在一个系统记录器（system logger）
/// 会话，第二个会话的 `StartTraceW` 会返回 183。
fn netproc_selftest() {
    println!("--- 每进程网速自检（独立 ETW 会话，字节级对账）---");
    let mut np = NetProc::new();
    let started = np.start();
    println!("start={started} available={} error={}", np.is_available(), np.last_error);
    if !started {
        np.stop();
        return;
    }
    netproc::debug_dump_set(true);
    // 四类流量各 2 MB：TCP v4/v6 + UDP v4/v6。
    let want = 2 * 1024 * 1024;
    let mut sent_total = 0usize;
    for kind in 0..4u8 {
        let s = netproc::debug_traffic(kind, want);
        println!("  流量 kind={kind} sent={s}");
        sent_total += s;
    }
    std::thread::sleep(Duration::from_millis(2500));
    let dump = netproc::debug_dump_take();
    netproc::debug_dump_set(false);
    let me = std::process::id();
    let mut agg: std::collections::BTreeMap<String, (u64, u64, u16)> =
        std::collections::BTreeMap::new();
    for e in &dump {
        let k = format!("{} op={}", e.provider, e.opcode);
        let slot = agg.entry(k).or_insert((0, 0, e.len));
        slot.0 += 1;
        if e.pid0 == me {
            slot.1 += 1;
        }
    }
    println!("原始事件 {} 条，本进程 pid={me}，分组 {}：", dump.len(), agg.len());
    for (k, (n, hits, len)) in agg {
        println!("    {k}  ×{n}  本进程={hits}  len={len}");
    }
    // 实时会话按 flush_timer（1 s）投递，分几轮 drain 防止投递延迟造成误判。
    let (mut down, mut up) = (0u64, 0u64);
    for round in 0..4 {
        std::thread::sleep(Duration::from_millis(1200));
        let map = np.drain();
        let (d, u) = map.get(&me).copied().unwrap_or((0, 0));
        down += d;
        up += u;
        println!(
            "  第 {round} 轮 drain：pids={} 本进程 down={d} up={u} 累计 down={down} up={up}",
            map.len()
        );
    }
    println!(
        "events_seen={} 本进程 pid={me} 合计 down={down} up={up}（期望各 {sent_total} 字节）",
        netproc::events_seen()
    );
    np.stop();
}

fn main() {
    println!("--- 清理崩溃残留的 ETW 会话（属主已死的才停）---");
    for line in netproc::sweep_stale_sessions() {
        println!("  {line}");
    }

    netproc_selftest();

    let paths = AppPaths::with_dir(std::env::temp_dir().join("ail-probe"));
    let (tx, _rx) = std::sync::mpsc::channel();
    let runner = ServiceRunner::new(paths, Some(tx));
    let mon = Monitor::new(runner.clone());
    mon.spawn();

    for i in 0..4 {
        std::thread::sleep(Duration::from_millis(1300));
        let s = mon.snapshot();
        println!(
            "--- tick {i}  ts={:.0} uptime={:.0}s  cpu={:.1}%  logical={} phys={}  {}",
            s.ts, s.uptime, s.cpu, s.cores, s.cpu_physical_cores, s.cpu_name
        );
        println!(
            "    mem {:.2}/{:.2} GB ({:.1}%)  cpuTemp={:?}({})  memTemp={:?}",
            gb(s.mem_used),
            gb(s.mem_total),
            s.mem_pct,
            s.cpu_temp,
            s.cpu_temp_src,
            s.mem_temp
        );
        match &s.gpu {
            Some(g) => println!(
                "    gpu {} util={:.0}% mem={:.0}/{:.0} MB shared={:.0} MB 3d={:.1}% temp={:.0}℃ power={:.1}W",
                g.name,
                g.util,
                mb(g.mem_used),
                mb(g.mem_total),
                mb(g.shared_used),
                g.three_d,
                g.temp,
                g.power
            ),
            None => println!("    gpu: 无数据"),
        }
        for d in &s.disks {
            println!(
                "    disk {} {:.1}% used  total={:.1} GB free={:.1} GB  active={:.1}%  r={:.0} B/s  w={:.0} B/s  temp={:?} model={:?} media={:?}",
                d.name,
                d.pct,
                gb(d.total),
                gb(d.free),
                d.active,
                d.read,
                d.write,
                d.temp,
                d.model,
                d.media
            );
        }
        println!(
            "    net up={:.0} B/s down={:.0} B/s  total up={:.2} MB down={:.2} MB  perProc(ETW) ok={} {}",
            s.net_up,
            s.net_down,
            s.net_up_total / 1024.0 / 1024.0,
            s.net_down_total / 1024.0 / 1024.0,
            s.net_proc_ok,
            s.net_proc_error
        );
        println!("    procs={} top:", s.procs.len());
        for p in s.procs.iter().take(8) {
            println!(
                "      {:<28} pid={:<6} cpu={:>5.1}% mem={:>8.1}MB gpu={:>7.1}MB 3d={:>5.1} net={:>9.0}/{:>9.0}B/s disk={:>8.0}B/s svc={}",
                p.name,
                p.pid,
                p.cpu,
                mb(p.mem),
                mb(p.gpu_mem),
                p.gpu_3d,
                p.net_down,
                p.net_up,
                p.disk,
                p.svc.as_deref().unwrap_or("-")
            );
        }
    }

    println!("--- 温度自检 ---");
    let mut temps = Temps::new();
    let t = temps.update();
    println!("cpu={:?} src={} mem={:?}", t.cpu, t.cpu_src, t.mem);
    let mut letters: Vec<&String> = t.disk_temp.keys().collect();
    letters.sort();
    for l in letters {
        println!(
            "  {l} temp={:?}℃ model={:?} media={:?}",
            t.disk_temp.get(l),
            t.disk_model.get(l),
            t.disk_media.get(l)
        );
    }
    for (l, m) in &t.disk_model {
        if !t.disk_temp.contains_key(l) {
            println!("  {l} temp=无 model={m:?} media={:?}", t.disk_media.get(l));
        }
    }

    println!("--- 磁盘温度诊断（逐物理盘）---");
    for n in 0..8u32 {
        for line in ail_core::temps::debug_physical(n) {
            println!("  {line}");
        }
    }

    println!("--- 监控快照里的每进程网速（后台 Sampler 的会话）---");
    {
        // 持续 6 秒产生回环流量，保证每个采样周期里都有数据。
        let h = std::thread::spawn(|| {
            let t0 = std::time::Instant::now();
            while t0.elapsed() < Duration::from_secs(6) {
                netproc::debug_traffic(0, 256 * 1024);
            }
        });
        for round in 0..3 {
            std::thread::sleep(Duration::from_millis(1500));
            let s = mon.snapshot();
            let mut rows: Vec<_> = s.procs.iter().filter(|p| p.net_down + p.net_up > 0.0).collect();
            rows.sort_by(|a, b| {
                (b.net_down + b.net_up)
                    .partial_cmp(&(a.net_down + a.net_up))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            println!(
                "  第 {round} 次：net_proc_ok={} error={:?} 有网速的进程={} / {}",
                s.net_proc_ok,
                s.net_proc_error,
                rows.len(),
                s.procs.len()
            );
            for p in rows.iter().take(3) {
                println!(
                    "    pid={} {}  down={:.0} B/s  up={:.0} B/s",
                    p.pid, p.name, p.net_down, p.net_up
                );
            }
        }
        let _ = h.join();
    }

    println!("--- 采样历史自检 ---");
    let data_dir = std::env::var("AIL_DATA_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("data"));
    let hist_dir = data_dir.join("sample-history");
    if hist_dir.exists() {
        // 只读：legacy 指向不存在的路径，绝不改动现役数据。
        let store = SampleHistoryStore::with_dir(&hist_dir, data_dir.join("_probe-no-legacy.jsonl"));
        let days = store.days();
        println!("现役历史：{} 天", days.len());
        if let Some(first) = days.first() {
            let recs = store.read_day(Some(&first.date));
            println!(
                "  {} 条数={} 体积={:.2} MB",
                first.date,
                recs.len(),
                first.size_bytes as f64 / 1024.0 / 1024.0
            );
            if let Some(r) = recs.first() {
                println!(
                    "  首条 ts={} cpu={} cpuTemp={:?} memPct={} gpu={:?} services={} topProcs={}",
                    r.ts,
                    r.cpu,
                    r.cpu_temp,
                    r.mem_pct,
                    r.gpu.as_ref().map(|g| (g.util, g.mem_used, g.temp, g.power)),
                    r.services.len(),
                    r.top_procs.len()
                );
            }
        }
    } else {
        println!("现役历史目录不存在，跳过");
    }
    let own_dir = std::env::temp_dir().join("ail-probe-history");
    let _ = std::fs::remove_dir_all(&own_dir);
    let own = SampleHistoryStore::with_dir(&own_dir, own_dir.join("_legacy.jsonl"));
    let snap = mon.snapshot();
    own.record(&snap, &runner);
    own.record(&snap, &runner);
    let back = own.read_day(Some(&ail_core::history::today()));
    println!(
        "自身往返：写入 2 条，读回 {} 条，days={:?}",
        back.len(),
        own.days().iter().map(|d| d.date.clone()).collect::<Vec<_>>()
    );
    if let Some(r) = back.first() {
        println!(
            "  ts={} cpu={} memPct={} gpu={:?} topProcs={}",
            r.ts,
            r.cpu,
            r.mem_pct,
            r.gpu.as_ref().map(|g| g.util),
            r.top_procs.len()
        );
    }

    println!("--- 开机自启（只读查询）---");
    println!(
        "task_exists={} is_enabled={}",
        autostart::task_exists(),
        autostart::is_enabled()
    );

    println!("--- 端口 / 硬件 ---");
    println!("port 80 listening  : {}", proc::is_port_listening(80));
    println!("port 7890 owners   : {:?}", proc::port_owner_pids(7890));
    println!("physical cores     : {}", proc::physical_cores());
    println!("cpu brand          : {}", proc::cpu_brand());
    println!("process count      : {}", proc::enum_processes().len());

    println!("--- SMBIOS 原始结构 ---");
    for line in hwinfo::debug_smbios() {
        println!("{line}");
    }

    println!("--- SMBIOS Type17 十六进制 ---");
    for line in hwinfo::debug_raw(17) {
        println!("{line}");
    }

    println!("--- NVML 符号 ---");
    for line in ail_core::nvml::Nvml::new().debug_symbols() {
        println!("{line}");
    }

    println!("--- 显示类注册表 ---");
    for line in hwinfo::debug_gpu_registry() {
        println!("{line}");
    }

    println!("--- 硬件信息（hwinfo）---");
    let db_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/config/hardware-db.json");
    let hw = hwinfo::collect_with_db(&db_path, true);
    println!("{}", serde_json::to_string_pretty(&hw).unwrap_or_default());
    if let Some(m) = hw.memory.as_ref() {
        println!(
            "内存聚合：{} 条 / {} / {} MT/s / {} / 合计 {} GiB",
            m.module_count,
            m.channel,
            m.speed_mt_s,
            m.generation,
            m.total_bytes / 1024 / 1024 / 1024
        );
    }
    if let Some(g) = hw.gpu.as_ref() {
        println!(
            "显卡聚合：{} | {} | {} | {} MB {} | {} W | PCIe {}.x{} | 驱动 {} | VBIOS {} | 算力 {} | 料号 {}",
            g.name,
            g.vendor,
            g.partner,
            g.memory_total_bytes / 1024 / 1024,
            g.memory_type,
            g.power_limit_w.unwrap_or(0.0),
            g.pcie_gen.unwrap_or(0),
            g.pcie_width.unwrap_or(0),
            g.driver_version,
            g.vbios,
            g.compute_cap,
            g.part_number
        );
    }
}
