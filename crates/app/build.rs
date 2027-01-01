//! Build script: embed the application icon + DPI awareness manifest.
fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
        let ico_abs = std::fs::canonicalize("assets/app.ico")
            .expect("assets/app.ico missing")
            .to_string_lossy()
            .replace('/', "\\");
        let manifest_abs = std::fs::canonicalize("assets/app.manifest")
            .expect("assets/app.manifest missing")
            .to_string_lossy()
            .replace('/', "\\");
        // canonicalize 在 Windows 上带 \\?\ 前缀，rc.exe 不接受，去掉
        let ico_clean = ico_abs.trim_start_matches(r"\\?\").to_string();
        let manifest_clean = manifest_abs.trim_start_matches(r"\\?\").to_string();
        let ico_escaped = ico_clean.replace('\\', "\\\\");
        let rc_path = std::path::Path::new(&out_dir).join("ailauncher-icon.rc");
        std::fs::write(&rc_path, format!("1 ICON \"{}\"\n", ico_escaped))
            .expect("write icon rc");
        // 第三个参数是 RT_MANIFEST：声明 PerMonitorV2——否则进程是 DPI 不感知，
        // GetSystemMetrics 返回逻辑尺寸（150% 缩放下 3840→2560），远程输入坐标整体偏移 1/3。
        match embed_resource::compile_for(
            &rc_path,
            ["ailauncher"],
            std::path::Path::new(&manifest_clean),
        ) {
            embed_resource::CompilationResult::Ok => {}
            _ => panic!("failed to embed app.ico / app.manifest into ailauncher.exe"),
        }
    }
}
