//! Build script: embed the application icon only.
fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
        let ico_abs = std::fs::canonicalize("assets/app.ico")
            .expect("assets/app.ico missing")
            .to_string_lossy()
            .replace('/', "\\");
        // canonicalize 在 Windows 上带 \\?\ 前缀，rc.exe 不接受，去掉
        let ico_clean = ico_abs.trim_start_matches(r"\\?\").to_string();
        let ico_escaped = ico_clean.replace('\\', "\\\\");
        let rc_path = std::path::Path::new(&out_dir).join("ailauncher-icon.rc");
        std::fs::write(&rc_path, format!("1 ICON \"{}\"\n", ico_escaped))
            .expect("write icon rc");
        match embed_resource::compile_for(&rc_path, ["ailauncher"], embed_resource::NONE) {
            embed_resource::CompilationResult::Ok => {}
            _ => panic!("failed to embed app.ico into ailauncher.exe"),
        }
    }
}
