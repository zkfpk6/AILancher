//! 真实全链路结合测试：
//! 新建模板 Schema → 从模板创建用户实例（无任何本机路径/参数）→ 未部署自动克隆本地 Git 仓库
//! → 释放/准备可执行文件并回填实例 → 启动真实子进程 → 通过端口收取 HTTP 响应并读取进程日志
//! → 停止并释放端口 → 新增/删除额外配置文件 → 删除服务并清理（不依赖外网）。

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ail_core::config::ConfigStore;
use ail_core::deploy;
use ail_core::models::*;
use ail_core::paths::AppPaths;
use ail_core::runner::{ServiceRunner, SvcState};
use ail_core::schemas;
use ail_core::svcgen;

struct Tmp {
    root: PathBuf,
    paths: AppPaths,
}

impl Tmp {
    fn new(tag: &str) -> Self {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("ail-e2e-{}-{}-{}", tag, std::process::id(), n));
        let paths = AppPaths::with_dir(&root);
        paths.ensure_dirs().unwrap();
        Self { root, paths }
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write(path: &Path, text: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let _ = port;
    // 重新绑定一次确认端口当前空闲，然后返回；Runner 启动前窗口内被占用概率极低。
    let l2 = TcpListener::bind(("127.0.0.1", port)).unwrap();
    drop(l2);
    port
}

fn git(cwd: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn init_repo(dir: &Path, server_ps1: &str) -> bool {
    fs::create_dir_all(dir).unwrap();
    if !git(dir, &["init", "-q"]) {
        return false;
    }
    let _ = git(dir, &["config", "user.email", "e2e@example.invalid"]);
    let _ = git(dir, &["config", "user.name", "E2E"]);
    write(&dir.join("server.ps1"), server_ps1);
    if !git(dir, &["add", "."]) {
        return false;
    }
    git(dir, &["commit", "-q", "-m", "init e2e server"])
}

const SERVER_PS1: &str = r#"
$port = [int]$env:E2E_PORT
$listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, $port)
$listener.Start()
[Console]::Out.WriteLine("E2E_LISTENING $port")
[Console]::Out.Flush()
Write-Output "E2E_BOOT port=$port"
while ($true) {
  $client = $listener.AcceptTcpClient()
  $stream = $client.GetStream()
  $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::ASCII)
  $line = $reader.ReadLine()
  while ($true) { $l = $reader.ReadLine(); if ($null -eq $l -or $l.Length -eq 0) { break } }
  $body = "E2E_OK:" + $line
  $resp = "HTTP/1.1 200 OK`r`nContent-Type: text/plain`r`nContent-Length: " + $body.Length + "`r`nConnection: close`r`n`r`n" + $body
  $bytes = [System.Text.Encoding]::ASCII.GetBytes($resp)
  $stream.Write($bytes, 0, $bytes.Length)
  $stream.Flush()
  $client.Close()
}
"#;

fn http_get(port: u16, path: &str) -> Result<String, String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok();
    s.set_write_timeout(Some(Duration::from_secs(3))).ok();
    write!(s, "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n", path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut f: F) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if f() {
            return true;
        }
        thread::sleep(Duration::from_millis(80));
    }
    false
}

#[test]
fn full_chain_schema_to_deploy_run_http_logs_stop_config_delete() {
    let tmp = Tmp::new("chain");
    let port = free_port();
    let repo = tmp.root.join("upstream.git");
    if !init_repo(&repo, SERVER_PS1) {
        eprintln!("跳过：git 不可用");
        return;
    }

    // 1) 新建可一键部署的模板（Schema）：默认值/部署配方/字段都只存在模板里。
    let mut schema = ServiceDef {
        id: "e2e-demo".into(),
        name: "E2E 演示服务".into(),
        subtitle: Some("克隆 → 启动 → HTTP → 日志 → 停止".into()),
        icon: "cube".into(),
        order: 60.0,
        web: Some(format!("http://127.0.0.1:{}", port)),
        status: Some(StatusSpec { kind: "port".into(), port: port as i32, process_name: None, cmd_match: Some("demo.exe".into()) }),
        processes: vec![ProcSpec {
            args: vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                "..\\server.ps1".into(),
            ],
            ..Default::default()
        }],
        fields: vec![FieldSpec {
            key: "e2ePort".into(),
            label: "测试端口".into(),
            env: Some("E2E_PORT".into()),
            group: "basic".into(),
            kind: "number".into(),
            default: Some(port.to_string()),
            desc: Some("仅用于 E2E 脚本监听".into()),
            ..Default::default()
        }],
        update: Some(UpdateSpec { kind: "none".into(), ..Default::default() }),
        deploy: Some(DeploySpec {
            repo: Some(repo.to_string_lossy().to_string()),
            dir: Some("e2e-demo".into()),
            exe: Some("app\\demo.exe".into()),
            cwd: Some("app".into()),
            steps: vec![
                "if not exist app mkdir app".into(),
                "ps:Copy-Item -LiteralPath 'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe' -Destination 'app\\demo.exe' -Force".into(),
            ],
            version_path: Some("app\\demo.exe".into()),
            fields: BTreeMap::from([("prepared".to_string(), "{DIR}\\app".to_string())]),
            ..Default::default()
        }),
        ..Default::default()
    };
    if let Some(err) = schemas::validate_schema_for_save(&mut schema, &[], None) {
        panic!("模板应通过校验：{err}");
    }
    schemas::save_schema_definition(&schema, &tmp.paths).expect("模板应保存");
    let loaded_schema = schemas::load_schema(&tmp.paths, "e2e-demo").expect("模板应能重新读取");

    // 2) 用户新增服务：只写实例引用，不预置路径/可执行文件/参数。
    let inst = schemas::create_instance_from_schema(&loaded_schema, &[], &tmp.paths).expect("实例应创建");
    assert_eq!(inst.id, "e2e-demo");
    assert_eq!(inst.schema.as_deref(), Some("e2e-demo"));
    assert!(tmp.paths.services_dir().join("e2e-demo.json").is_file());
    let raw_inst: ServiceDef = serde_json::from_str(&fs::read_to_string(tmp.paths.services_dir().join("e2e-demo.json")).unwrap()).unwrap();
    assert!(raw_inst.processes.is_empty(), "未部署实例不应提前写入进程路径");
    assert!(raw_inst.deploy.is_none(), "部署配方只存在模板里");

    // 3) 未部署 → 点安装等价路径：clonedeploy 并自动回填实例。
    let store = ConfigStore::new(tmp.paths.clone());
    let merged = store.load_services();
    let def = merged.iter().find(|d| d.id == "e2e-demo").expect("模板默认值应合并到实例").clone();
    assert_eq!(def.name, "E2E 演示服务");
    assert_eq!(def.processes[0].args, vec!["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "..\\server.ps1"]);
    assert!(deploy::needs_deploy(&def, &tmp.paths), "没有可执行文件时必须判定为未部署");
    let msg = deploy::deploy_service(&def, &tmp.paths, &AppSettings::default()).expect("本地仓库一键部署应成功");
    assert!(msg.contains("已克隆到"), "部署摘要：{msg}");
    let target = deploy::target_dir(&def, &tmp.paths);
    assert!(target.join(".git").is_dir());
    assert!(target.join("server.ps1").is_file());
    assert!(target.join("app").join("demo.exe").is_file(), "部署步骤应准备可执行文件");

    // 4) 重新加载实例：路径/工作目录/版本路径/字段默认值已回填，无需再部署。
    let def2 = store.load_services().into_iter().find(|d| d.id == "e2e-demo").expect("实例应存在");
    let exe = &def2.processes[0].exe;
    assert_eq!(PathBuf::from(exe), target.join("app").join("demo.exe"));
    assert_eq!(def2.processes[0].cwd.as_deref(), Some(target.join("app").to_string_lossy().as_ref()));
    assert!(!deploy::needs_deploy(&def2, &tmp.paths));
    let ovs = store.load_overrides();
    let of = &ovs.service("e2e-demo").expect("overrides 应写入").fields;
    assert_eq!(of.get("prepared").and_then(|x| x.as_deref()), Some(format!("{}\\app", target.to_string_lossy()).as_str()));

    // 5) 启动真实进程。
    let runner = ServiceRunner::new(tmp.paths.clone(), None);
    runner.set_overrides(ovs.clone());
    runner.sync_defs(vec![def2.clone()]);
    runner.start("e2e-demo").expect("服务应启动");

    let became_running = wait_until(Duration::from_secs(12), || {
        runner.poll();
        runner.state("e2e-demo") == SvcState::Running
    });
    if !became_running {
        let (_, ls) = runner.logs("e2e-demo", 0);
        panic!(
            "服务应在 12 秒内进入运行状态，当前={:?} msg={:?} logs={ls:?} port_connect={:?}",
            runner.state("e2e-demo"),
            runner.statuses().first().and_then(|s| s.message.clone()),
            TcpStream::connect(("127.0.0.1", port)).is_ok()
        );
    }

    // 6) 真实 HTTP 响应。
    let mut last_err = String::new();
    let mut got = String::new();
    let ok_http = wait_until(Duration::from_secs(10), || match http_get(port, "/e2e?x=1") {
        Ok(s) if s.contains("E2E_OK:GET /e2e?x=1 HTTP/1.1") => {
            got = s;
            true
        }
        Ok(s) => {
            last_err = s;
            false
        }
        Err(e) => {
            last_err = e;
            false
        }
    });
    assert!(ok_http, "端口应返回 E2E_OK 响应，最后错误：{last_err}");

    // 7) 日志捕获：stdout 启动行与监听行应出现在 runner 日志。
    let mut logs_text = String::new();
    let got_log = wait_until(Duration::from_secs(5), || {
        runner.poll();
        let (_, lines) = runner.logs("e2e-demo", 0);
        logs_text = lines.join("\n");
        logs_text.contains("E2E_LISTENING") && logs_text.contains("E2E_BOOT")
    });
    assert!(got_log, "应能在日志里看到启动与监听输出，实际：{logs_text:?}");

    // 8) 停止：状态回到 Stopped，端口释放，再次 HTTP 应失败。
    runner.stop("e2e-demo").expect("服务应停止");
    let stopped = wait_until(Duration::from_secs(10), || {
        runner.poll();
        runner.state("e2e-demo") == SvcState::Stopped && TcpStream::connect(("127.0.0.1", port)).is_err()
    });
    assert!(stopped, "停止后端口应释放，当前状态={:?}", runner.state("e2e-demo"));
    assert!(http_get(port, "/after-stop").is_err(), "停止后不应再接受连接");

    // 9) 配置文件管理：新增额外配置 → 合并读取 → 删除 → 不再出现。
    let extra_path = target.join("extra.json");
    write(&extra_path, "{ \"ok\": true }");
    let cf = svcgen::create_extra_config(&tmp.paths, "e2e-demo", "额外配置", &extra_path.to_string_lossy(), Some("E2E 新增配置"), None, None)
        .expect("应能新增额外配置");
    let def3 = store.load_services().into_iter().find(|d| d.id == "e2e-demo").unwrap();
    let files = svcgen::merged_config_files(&def3, store.load_overrides().service("e2e-demo"));
    assert!(files.iter().any(|c| c.key == cf.key && c.label == "额外配置"), "新配置应出现在合并列表");
    svcgen::delete_extra_config(&tmp.paths, "e2e-demo", &cf.key).expect("应能删除额外配置");
    let def4 = store.load_services().into_iter().find(|d| d.id == "e2e-demo").unwrap();
    let files2 = svcgen::merged_config_files(&def4, store.load_overrides().service("e2e-demo"));
    assert!(!files2.iter().any(|c| c.key == cf.key), "删除后配置不应再出现");

    // 10) 删除服务：实例文件、覆盖与模板引用清理（模板本身保留）。
    svcgen::delete_service("e2e-demo", &tmp.paths).expect("应能删除服务实例");
    assert!(!tmp.paths.services_dir().join("e2e-demo.json").exists());
    assert!(store.load_services().iter().all(|d| d.id != "e2e-demo"));
    assert!(store.load_overrides().service("e2e-demo").is_none(), "服务覆盖应一并清理");
    assert!(schemas::load_schema(&tmp.paths, "e2e-demo").is_some(), "模板应保留供再次新增");
}
