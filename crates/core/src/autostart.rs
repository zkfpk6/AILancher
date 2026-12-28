//! 开机自启（对应现役 `AutoStart.cs`）。
//!
//! 优先注册「计划任务」：登录时以最高权限运行、不弹 UAC，命令行带 `--tray` 直接进托盘；
//! 同时清理旧版写入 HKCU Run 的启动项（管理员程序走 Run 启动每次登录都会弹 UAC）。
//! 计划任务创建失败时退回 HKCU Run。
//!
//! **安全约定**：本模块只提供 [`is_enabled`] / [`apply`]；程序启动时**不会**自动创建或修改
//! 计划任务 / 注册表，只有用户在设置里显式切换开关时才会调用 [`apply`]。

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TASK_NAME: &str = "AILancher";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "AILancher";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn system32(name: &str) -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    PathBuf::from(root).join("System32").join(name)
}

fn run(exe: &Path, args: &[&str]) -> Option<Output> {
    let mut c = Command::new(exe);
    c.args(args).creation_flags(CREATE_NO_WINDOW);
    c.output().ok()
}

fn schtasks(args: &[&str]) -> Option<i32> {
    run(&system32("schtasks.exe"), args).map(|o| o.status.code().unwrap_or(-1))
}

pub fn task_exists() -> bool {
    schtasks(&["/Query", "/TN", TASK_NAME]) == Some(0)
}

fn run_value() -> Option<String> {
    let out = run(&system32("reg.exe"), &["query", RUN_KEY, "/v", VALUE_NAME])?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with(VALUE_NAME) {
            if let Some(i) = t.find("REG_SZ") {
                return Some(t[i + 6..].trim().to_string());
            }
        }
    }
    None
}

/// 当前是否已配置开机自启（计划任务或 Run 键任一存在即算）。
pub fn is_enabled() -> bool {
    task_exists() || run_value().map(|v| !v.is_empty()).unwrap_or(false)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn current_sid() -> Option<String> {
    let out = run(&system32("whoami.exe"), &["/user", "/fo", "csv", "/nh"])?;
    let text = String::from_utf8_lossy(&out.stdout);
    for token in text.split(|c: char| c == ',' || c == '"' || c.is_whitespace()) {
        let t = token.trim();
        if t.starts_with("S-1-") {
            return Some(t.to_string());
        }
    }
    None
}

fn task_xml(sid: &str, exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>AILancher 本地服务启动器：登录后以管理员身份静默启动到托盘</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{sid}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>--tray</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        sid = xml_escape(sid),
        exe = xml_escape(exe)
    )
}

fn create_logon_task(exe: &Path) -> bool {
    let Some(sid) = current_sid() else {
        return false;
    };
    let xml = task_xml(&sid, &exe.to_string_lossy());
    let path = std::env::temp_dir().join(format!("ailauncher-task-{}.xml", std::process::id()));
    // schtasks /XML 需要 UTF-16LE + BOM。
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    if std::fs::write(&path, &bytes).is_err() {
        return false;
    }
    let p = path.to_string_lossy().to_string();
    let code = schtasks(&["/Create", "/TN", TASK_NAME, "/XML", p.as_str(), "/F"]);
    let _ = std::fs::remove_file(&path);
    code == Some(0) && task_exists()
}

fn delete_run_value() {
    let _ = run(&system32("reg.exe"), &["delete", RUN_KEY, "/v", VALUE_NAME, "/f"]);
}

fn set_run_value(exe: &Path) -> bool {
    let data = format!("\"{}\" --tray", exe.to_string_lossy());
    run(
        &system32("reg.exe"),
        &["add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &data, "/f"],
    )
    .map(|o| o.status.success())
    .unwrap_or(false)
}

/// 应用开机自启开关：关闭时删除计划任务与 Run 键；开启时优先建计划任务，失败退回 Run 键。
pub fn apply(enabled: bool, exe: &Path) -> bool {
    // 旧方案（Run 键）一律清掉，避免和新方案重复触发。
    delete_run_value();
    if !enabled {
        let _ = schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]);
        return true;
    }
    if create_logon_task(exe) {
        return true;
    }
    set_run_value(exe)
}
