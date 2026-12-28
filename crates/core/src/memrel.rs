//! 一键释放内存（对应现役 `MemoryReleaser.cs`）。
//!
//! - `trim`：只对所有进程调用 `EmptyWorkingSet`（把工作集还给系统），不结束任何进程；
//! - `full`：先结束「非关键」用户进程（保留系统进程、当前会话外壳 / 输入法、AILancher 自身与子进程、
//!   正在运行 / 启动中的服务及其子进程、Windows 目录下的程序，以及 Doubao / Alma / 代理等常驻关键应用），
//!   再对剩余进程做工作集收缩，返回释放前后的物理内存差。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::proc;
use crate::runner::{ServiceRunner, SvcState};
use crate::sys::{self, HANDLE};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> HANDLE;
    fn K32EmptyWorkingSet(process: HANDLE) -> i32;
    fn CloseHandle(handle: HANDLE) -> i32;
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    fn GetCurrentProcessId() -> u32;
}

const PROCESS_SET_QUOTA: u32 = 0x0100;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

/// 关键进程名（不含 `.exe`，大小写不敏感）。
const KEY_NAMES: &[&str] = &[
    // Windows 外壳 / 基础
    "system",
    "idle",
    "registry",
    "memory compression",
    "secure system",
    "smss",
    "csrss",
    "wininit",
    "winlogon",
    "services",
    "lsass",
    "lsaiso",
    "fontdrvhost",
    "dwm",
    "sihost",
    "explorer",
    "shellexperiencehost",
    "startmenuexperiencehost",
    "searchhost",
    "searchapp",
    "searchindexer",
    "textinputhost",
    "applicationframehost",
    "runtimebroker",
    "ctfmon",
    "taskhostw",
    "audiodg",
    "spoolsv",
    "msmpeng",
    "nissrv",
    "securityhealthservice",
    "securityhealthsystray",
    "sgrmbroker",
    "wmiprvse",
    "svchost",
    "conhost",
    "dllhost",
    "systemsettings",
    "lockapp",
    "useroobebroker",
    "widgetservice",
    "widgets",
    "msedgewebview2",
    // 常驻关键应用：AI 助手 / 代理 / 驱动面板
    "doubao",
    "alma",
    "clash",
    "clash verge",
    "clash-verge",
    "mihomo",
    "clash for windows",
    "verge-mihomo",
    "v2rayn",
    "sing-box",
    "nvidia app",
    "nvidia display container",
    "nvcontainer",
    "nvsphelper64",
    "nvidia overlay",
];

/// 内置默认白名单（供设置页初始化与「恢复默认」使用）。
pub fn default_whitelist() -> Vec<String> {
    KEY_NAMES.iter().map(|s| (*s).to_string()).collect()
}

/// 把设置里的多行/逗号文本规范成去重后的进程名列表：小写、去空白、去 `.exe` 后缀。
pub fn normalize_keep_names(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        for part in item.split(|c| c == '\n' || c == '\r' || c == ',' || c == ';' || c == '，' || c == '；') {
            let n = key_name(part.trim());
            if n.is_empty() {
                continue;
            }
            if seen.insert(n.clone()) {
                out.push(n);
            }
        }
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseResult {
    /// `trim` 或 `full`。
    pub mode: String,
    pub before: u64,
    pub after: u64,
    pub freed: i64,
    pub killed: u32,
    pub killed_names: Vec<String>,
    pub trimmed: u32,
    pub message: Option<String>,
}

struct P {
    pid: u32,
    parent: u32,
    session: u32,
    name: String,
    exe: String,
}

fn mem_used() -> u64 {
    proc::read_memory()
        .map(|m| m.ull_total_phys.saturating_sub(m.ull_avail_phys))
        .unwrap_or(0)
}

fn key_name(name: &str) -> String {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_string()
}

fn file_name_lower(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn keep_tree(root: u32, children: &HashMap<u32, Vec<u32>>, keep: &mut HashSet<u32>) {
    let mut q = VecDeque::new();
    q.push_back(root);
    while let Some(id) = q.pop_front() {
        if !keep.insert(id) {
            continue;
        }
        if let Some(ch) = children.get(&id) {
            for c in ch {
                q.push_back(*c);
            }
        }
    }
}

pub fn run(runner: &ServiceRunner, kill_non_critical: bool) -> ReleaseResult {
    run_with_whitelist(runner, kill_non_critical, &default_whitelist())
}

pub fn run_with_whitelist(runner: &ServiceRunner, kill_non_critical: bool, keep_names: &[String]) -> ReleaseResult {
    let keep_names = normalize_keep_names(keep_names);
    let mut res = ReleaseResult {
        mode: if kill_non_critical { "full".into() } else { "trim".into() },
        ..Default::default()
    };
    let before = mem_used();
    res.before = before;

    let list = proc::enum_processes();
    if list.is_empty() {
        res.message = Some(crate::i18n::tr("枚举进程失败").into());
        res.after = before;
        return res;
    }

    let mut procs: Vec<P> = Vec::with_capacity(list.len());
    for (pid, parent, name) in list {
        let mut session = 0u32;
        unsafe {
            ProcessIdToSessionId(pid, &mut session);
        }
        let exe = proc::process_image(pid).unwrap_or_default();
        procs.push(P {
            pid,
            parent,
            session,
            name,
            exe,
        });
    }

    let by_pid: HashMap<u32, usize> = procs
        .iter()
        .enumerate()
        .map(|(i, p)| (p.pid, i))
        .collect();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in &procs {
        if p.parent == 0 || p.parent == p.pid {
            continue;
        }
        children.entry(p.parent).or_default().push(p.pid);
    }
    let mut keep: HashSet<u32> = HashSet::new();

    // 1) 自身与祖先链
    let self_pid = unsafe { GetCurrentProcessId() };
    keep_tree(self_pid, &children, &mut keep);
    let mut anc = self_pid;
    for _ in 0..16 {
        let Some(&i) = by_pid.get(&anc) else { break };
        let parent = procs[i].parent;
        if parent == 0 || parent == anc {
            break;
        }
        anc = parent;
        keep_tree(anc, &children, &mut keep);
    }

    // 2) 正在运行 / 启动中的服务（进程树 + 按 exe 名兜底）
    let defs = runner.defs();
    for st in runner.statuses() {
        let mut roots: HashSet<u32> = st.pids.iter().copied().collect();
        if matches!(st.state, SvcState::Running | SvcState::Starting) {
            let mut exe_names: HashSet<String> = HashSet::new();
            if let Some(def) = defs.iter().find(|d| d.id.eq_ignore_ascii_case(&st.id)) {
                for ps in &def.processes {
                    let n = file_name_lower(&ps.exe);
                    if !n.is_empty() {
                        exe_names.insert(n);
                    }
                }
            }
            if !exe_names.is_empty() {
                for p in &procs {
                    if p.exe.is_empty() {
                        continue;
                    }
                    if exe_names.contains(&file_name_lower(&p.exe)) {
                        roots.insert(p.pid);
                    }
                }
            }
        }
        for r in roots {
            keep_tree(r, &children, &mut keep);
        }
    }

    // 3) 系统进程 / Windows 目录程序 / 关键应用（连同子进程）
    let win_dir = std::env::var("SystemRoot")
        .unwrap_or_default()
        .to_ascii_lowercase();
    for p in &procs {
        if p.pid <= 4 || p.session == 0 || p.exe.is_empty() {
            keep.insert(p.pid);
            continue;
        }
        if !win_dir.is_empty() && p.exe.to_ascii_lowercase().starts_with(&win_dir) {
            keep.insert(p.pid);
            continue;
        }
        let nm = key_name(&p.name);
        if keep_names.iter().any(|k| k.eq_ignore_ascii_case(&nm)) {
            keep_tree(p.pid, &children, &mut keep);
        }
    }

    // 4) 结束非关键进程
    let mut killed_names: HashSet<String> = HashSet::new();
    let mut killed = 0u32;
    if kill_non_critical {
        for p in &procs {
            if keep.contains(&p.pid) || p.pid <= 4 {
                continue;
            }
            let h = unsafe {
                OpenProcess(
                    sys::PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    p.pid,
                )
            };
            if h.is_null() || h == sys::INVALID_HANDLE_VALUE {
                continue;
            }
            if unsafe { sys::TerminateProcess(h, 1) } != 0 {
                killed += 1;
                killed_names.insert(key_name(&p.name));
            }
            unsafe { CloseHandle(h) };
        }
        if killed > 0 {
            thread::sleep(Duration::from_millis(500));
        }
    }

    // 5) 工作集收缩（EmptyWorkingSet）
    let mut trimmed = 0u32;
    for p in &procs {
        if p.pid <= 4 {
            continue;
        }
        if kill_non_critical && !keep.contains(&p.pid) {
            continue; // 已结束的不再处理
        }
        let h = unsafe {
            OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                p.pid,
            )
        };
        if h.is_null() || h == sys::INVALID_HANDLE_VALUE {
            continue;
        }
        if unsafe { K32EmptyWorkingSet(h) } != 0 {
            trimmed += 1;
        }
        unsafe { CloseHandle(h) };
    }

    thread::sleep(Duration::from_millis(700));
    let after = mem_used();
    res.after = after;
    res.freed = before as i64 - after as i64;
    res.killed = killed;
    let mut names: Vec<String> = killed_names.into_iter().collect();
    names.sort_by_key(|a| a.to_ascii_lowercase());
    res.killed_names = names;
    res.trimmed = trimmed;
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_normalizes_lines_commas_exe_and_duplicates() {
        let raw = vec![
            "Doubao.exe\nAlma".to_string(),
            "doubao, msedge.exe；MyApp.EXE; alma".to_string(),
        ];
        let out = normalize_keep_names(&raw);
        assert_eq!(out, vec!["doubao", "alma", "msedge", "myapp"]);
        assert!(!out.iter().any(|s| s.ends_with(".exe")));
    }

    #[test]
    fn default_whitelist_contains_key_shells_and_apps() {
        let d = default_whitelist();
        for name in ["explorer", "csrss", "winlogon", "doubao", "alma"] {
            assert!(d.iter().any(|x| x == name), "missing default whitelist entry {name}");
        }
    }
}
