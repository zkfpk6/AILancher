//! 调试用：把一段文本编码成二维码 PNG（`cargo run --release -p ail-core --example qr_dump -- <文本> <输出.png>`）。
fn main() {
    let mut args = std::env::args().skip(1);
    let text = args.next().expect("用法：qr_dump <文本> <输出.png>");
    let out = args.next().unwrap_or_else(|| "qr.png".to_string());
    let qr = ail_core::remote::qr::encode(&text).expect("encode");
    let png = ail_core::remote::qr::encode_png(&text, 8, 3).expect("png");
    std::fs::write(&out, png).expect("write png");
    println!("ok version={} size={} -> {}", qr.version, qr.size, out);
}
