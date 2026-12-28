//! 硬件信息自检：只跑 SMBIOS / 注册表 / GDI / NVML，不起监控、不开 ETW（秒级出结果）。
//!
//! 运行：`cargo run -p ail-core --example hwinfo_probe`

use ail_core::hwinfo;

fn main() {
    println!("--- SMBIOS 原始结构 ---");
    for line in hwinfo::debug_smbios() {
        println!("{line}");
    }

    println!("--- SMBIOS Type17 十六进制 ---");
    for line in hwinfo::debug_raw(17) {
        println!("{line}");
    }

    println!("--- NVML 符号 ---");
    let nvml = ail_core::nvml::Nvml::new();
    for line in nvml.debug_symbols() {
        println!("{line}");
    }
    println!("--- NVML 逐项返回码 ---");
    for line in nvml.debug_extras() {
        println!("{line}");
    }

    println!("--- 显示类注册表 ---");
    for line in hwinfo::debug_gpu_registry() {
        println!("{line}");
    }

    println!("--- 显示器枚举 ---");
    for line in hwinfo::debug_monitors() {
        println!("{line}");
    }

    println!("--- 硬件信息（hwinfo）---");
    let db_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/config/hardware-db.json");
    let hw = hwinfo::collect_with_db(&db_path, true);
    println!(
        "{}",
        serde_json::to_string_pretty(&hw).unwrap_or_default()
    );

    println!("--- 内存配置摘要（MonitorSnapshot.mem_config）---");
    println!("{}", hwinfo::mem_config_string());

    if let Some(m) = hw.memory.as_ref() {
        println!(
            "内存聚合：{} 条 / {} / {} MT/s / {} / 合计 {} GiB",
            m.module_count,
            m.channel,
            m.speed_mt_s,
            m.generation,
            m.total_bytes / 1024 / 1024 / 1024
        );
        for x in &m.modules {
            println!(
                "  · {} | {} | {} | {} GiB | 实际 {} / 标称 {} MT/s | {}",
                x.slot,
                x.manufacturer,
                x.part_number,
                x.capacity_bytes / 1024 / 1024 / 1024,
                x.speed_mt_s,
                x.rated_mt_s,
                x.kind
            );
        }
    }
    if let Some(g) = hw.gpu.as_ref() {
        println!(
            "显卡聚合：{} | 厂商 {} | 合作伙伴 {} | DEV {} SUBSYS {} | {} MB {} | {} W | PCIe {}.x{} | 驱动 {} | VBIOS {} | 算力 {} | 架构 {} | 料号 {}",
            g.name,
            g.vendor,
            g.partner,
            g.device_id,
            g.subsystem,
            g.memory_total_bytes / 1024 / 1024,
            g.memory_type,
            g.power_limit_w.unwrap_or(0.0),
            g.pcie_gen.unwrap_or(0),
            g.pcie_width.unwrap_or(0),
            g.driver_version,
            g.vbios,
            g.compute_cap,
            g.architecture,
            g.part_number
        );
    }
    for mon in &hw.monitors {
        println!(
            "显示器：{} | 厂商码 {} | {:.1}\" ({}×{} cm) | {} 年 {} 周 | active={} | {} @ {} Hz",
            mon.name,
            mon.manufacturer_code,
            mon.size_inch,
            mon.width_cm,
            mon.height_cm,
            mon.year,
            mon.week,
            mon.active,
            mon.resolution,
            mon.refresh_rate
        );
    }
    for d in &hw.disks {
        println!(
            "磁盘 #{}：{} | {} | {} GB ({} B) | 介质 {} | 盘符 [{}] | 固件 {} | 序列号 {}",
            d.index,
            d.model,
            d.bus,
            d.size_gb,
            d.size_bytes,
            d.media,
            d.drive_letter,
            d.firmware,
            d.serial
        );
    }
    for d in ail_core::temps::physical_disks() {
        println!("  · 容量诊断 #{}：{} | 温度 {:?} ({})", d.index, d.size_src, d.temp, d.temp_src);
    }
}
