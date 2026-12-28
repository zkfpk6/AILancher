use std::thread;
use std::time::Duration;

fn main() {
    ail_core::netproc::debug_dump_set(true);
    let mut n = ail_core::netproc::NetProc::new();
    let ok = n.start();
    println!("start ok={ok} avail={} err={}", n.is_available(), n.last_error);
    thread::sleep(Duration::from_millis(500));
    let _ = ail_core::netproc::debug_traffic(0, 2_000_000);
    let _ = ail_core::netproc::debug_traffic(2, 500_000);
    thread::sleep(Duration::from_millis(1500));
    let map = n.drain();
    println!("drain entries={} events_seen={}", map.len(), ail_core::netproc::events_seen());
    for (pid, (d, u)) in map.iter().take(10) {
        println!("  pid={pid} down={d} up={u}");
    }
    let entries = ail_core::netproc::debug_dump_take();
    println!("raw dumped={} first-20:", entries.len());
    for e in entries.iter().take(20) {
        println!("  prov={} id={} op={} len={} hex={}", e.provider, e.id, e.opcode, e.len, e.hex);
    }
    n.stop();
}
