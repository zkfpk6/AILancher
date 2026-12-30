//! 服务定义、用户覆盖与全局设置的数据模型。
//!
//! 与现役 `ServiceModels.cs` 一一对应，JSON 键名保持 camelCase，
//! 以便直接读取现有的 `config/services/*.json`、`data/overrides.json`、`data/settings.json`。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 旧版单文件服务定义（`config/services.json`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServicesFile {
    pub version: i32,
    pub services: Vec<ServiceDef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceDef {
    pub id: String,
    /// 实例文件引用的模板（Schema）ID；模板自身为空。加载时模板默认值 + 实例字段合并为有效定义。
    pub schema: Option<String>,
    pub name: String,
    pub subtitle: Option<String>,
    pub icon: String,
    pub accent: Option<String>,
    pub cwd: Option<String>,
    pub processes: Vec<ProcSpec>,
    pub status: Option<StatusSpec>,
    pub web: Option<String>,
    pub fields: Vec<FieldSpec>,
    pub notes: Option<String>,
    pub order: f64,
    /// 可在界面里直接编辑的配置文件（如 Basalt 的 `--config` 指向的 JSON）。
    pub config_files: Option<Vec<ConfigFileSpec>>,
    /// 版本检测 / 更新 / 换版本；`kind = none` 时只显示版本号。
    pub update: Option<UpdateSpec>,
    /// 服务原图标地址（PNG/ICO/SVG）。
    pub logo_url: Option<String>,
    /// 主题色来源：auto = 从原图标取色；manual = 用手动指定的 accent。
    pub accent_mode: Option<String>,
    /// 支持 Web 的服务：把「地址 / 端口」抽到启动参数最上方统一管理。
    pub web_access: Option<WebAccessSpec>,
    /// 模板自带的一键部署配方（Git 克隆 + 可选构建步骤 + 内置资源释放）。
    pub deploy: Option<DeploySpec>,
    /// 模板小版本：展示时拼在「所映射服务版本」末尾，例如服务 1.2.3 + 小版本 1 → v1.2.3.1。
    pub template_minor: Option<String>,
    /// 运行期状态：实例引用的模板尚未加载到本地（首次启动同步模板期间）。
    #[serde(skip)]
    pub schema_missing: bool,
}

/// Web 服务的统一访问入口定义。地址与端口不再散落在各配置文件中。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebAccessSpec {
    /// 监听/访问地址对应的字段 key；为空时使用 hostDefault。
    pub host_field: Option<String>,
    /// 端口对应的字段 key；为空时使用 portDefault。
    pub port_field: Option<String>,
    pub host_default: Option<String>,
    pub port_default: Option<String>,
    /// 该服务的端口由哪个附加进程的哪个环境变量接收（如 PanSou 网关 process[1].env.PORT）。
    pub port_process: Option<usize>,
    pub port_env: Option<String>,
    /// 地址/端口是否写入某个配置文件（如 Basalt 的 server.host / server.port）。
    pub config_field: Option<String>,
    pub host_path: Option<String>,
    pub port_path: Option<String>,
    /// 端口是否就是状态检测端口（默认 true；PanSou 后端状态端口是另一项时设 false）。
    pub port_is_status: Option<bool>,
    pub scheme: Option<String>,
}

/// 模板一键部署配方：把仓库克隆到程序数据目录，执行构建步骤并自动回填实例路径。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeploySpec {
    /// owner/repo 或完整 Git URL；为空时回退 update.repo。
    pub repo: Option<String>,
    pub branch: Option<String>,
    /// 相对 `data/apps/` 的目录名；默认服务 id。
    pub dir: Option<String>,
    /// 克隆后主进程可执行文件（相对克隆目录）。
    pub exe: Option<String>,
    /// 克隆后主进程工作目录（相对克隆目录；默认 "."）。
    pub cwd: Option<String>,
    /// 克隆后附加进程可执行文件（相对克隆目录），按进程顺序填入 process[1..]。
    pub secondary_exes: Vec<String>,
    /// 克隆后执行的环境准备命令（cmd.exe /C，工作目录=克隆目录）。
    pub steps: Vec<String>,
    /// 随模板释放的内置文件：asset 为程序内置资源名，path 为相对克隆目录的落盘路径。
    pub bundled: Vec<BundledAsset>,
    /// 部署成功后自动写入用户字段的默认值，支持 {DIR} 占位符（克隆目录绝对路径）。
    pub fields: BTreeMap<String, String>,
    /// 部署成功后自动写入的版本检测路径（相对克隆目录）。
    pub version_path: Option<String>,
    /// 界面说明。
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BundledAsset {
    pub asset: String,
    pub path: String,
}

impl ServiceDef {
    /// 图标缺省值（现役默认 `cube`）。
    pub fn icon_or_default(&self) -> &str {
        if self.icon.is_empty() { "cube" } else { self.icon.as_str() }
    }

    /// 模板版本展示文本：`v<服务版本>.<模板小版本>`。
    /// 服务版本优先取更新检查结果/实例探测值，缺失时回退到模板里的服务版本基线或 1.0.0。
    pub fn template_version(&self, service_version: Option<&str>) -> String {
        let trim_v = |s: &str| s.trim().trim_start_matches(['v', 'V']).trim().to_string();
        let base = service_version
            .map(trim_v)
            .filter(|s| !s.is_empty())
            .or_else(|| self.update.as_ref().and_then(|u| u.current_version.clone()).map(|s| trim_v(&s)).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "1.0.0".into());
        let minor_raw = self.template_minor.as_deref().unwrap_or("").trim();
        let minor = if minor_raw.is_empty() {
            "1".to_string()
        } else {
            minor_raw.trim_start_matches(['v', 'V']).to_string()
        };
        format!("v{}.{}", base.trim_end_matches('.'), minor.trim_start_matches('.'))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateSpec {
    /// github-release | github-tags | github-commits | pypi | npm | feed | none
    pub kind: String,
    pub repo: Option<String>,
    /// kind=feed 时的更新源地址（如 Electron 的 latest.yml）。
    pub feed_url: Option<String>,
    pub package: Option<String>,
    pub prerelease: bool,
    pub tag_regex: Option<String>,
    pub note: Option<String>,

    // ---- 当前版本检测 ----
    /// exe | cmd | file | json | npm | uvcache
    pub current_type: String,
    pub current_path: Option<String>,
    pub current_args: Option<Vec<String>>,
    pub current_regex: Option<String>,
    pub current_property: Option<String>,
    pub current_name: Option<String>,
    /// 手动指定 / 覆盖当前版本；非空时优先于自动检测。
    pub current_version: Option<String>,

    // ---- 安装 ----
    /// file | zip | targz | command
    pub install_type: Option<String>,
    pub asset_regex: Option<String>,
    pub to_path: Option<String>,
    pub to_dir: Option<String>,
    pub zip_strip_root: bool,
    pub command_exe: Option<String>,
    pub command_args: Option<Vec<String>>,
    pub stop_before: bool,
}

impl Default for UpdateSpec {
    fn default() -> Self {
        Self {
            kind: "none".into(),
            repo: None,
            feed_url: None,
            package: None,
            prerelease: false,
            tag_regex: None,
            note: None,
            current_type: "exe".into(),
            current_path: None,
            current_args: None,
            current_regex: None,
            current_property: None,
            current_name: None,
            current_version: None,
            install_type: None,
            asset_regex: None,
            to_path: None,
            to_dir: None,
            zip_strip_root: false,
            command_exe: None,
            command_args: None,
            stop_before: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigFileSpec {
    /// 在服务内唯一的标识。
    pub key: String,
    pub label: String,
    /// 文件真实路径，支持 %ENV% 环境变量。
    pub path: String,
    /// JSON Schema 文件路径（存在时界面生成表单编辑器）。
    pub schema: Option<String>,
    /// Schema 内参考名称，如 modelSettings / engineFlags。
    pub schema_model: Option<String>,
    pub desc: Option<String>,
    /// 保存前用 cmd.exe 执行的校验命令（每条一项，支持 `{file}` 临时文件与 `{target}` 正式文件占位），
    /// 例如 `["basalt config check {file}"]`；退出码非 0 时拒绝覆盖原文件。
    pub validate: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseNotesFile {
    pub versions: Vec<ReleaseNote>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseNote {
    pub version: String,
    pub date: Option<String>,
    pub items: Vec<String>,
    /// 英文更新条目（itemsEn）；为空时英文界面回退 items。
    pub items_en: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProcSpec {
    pub exe: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// 已废弃：v1.3.0 起启动器整体以管理员运行，子进程继承令牌。
    pub elevated: bool,
    pub shell: bool,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatusSpec {
    /// port | process | none
    #[serde(rename = "type")]
    pub kind: String,
    pub port: i32,
    pub process_name: Option<String>,
    /// 端口模式下的附加校验：端口占用者命令行须包含此串。
    pub cmd_match: Option<String>,
}

impl Default for StatusSpec {
    fn default() -> Self {
        Self { kind: "port".into(), port: 0, process_name: None, cmd_match: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FieldSpec {
    pub key: String,
    pub label: String,
    /// 原始命令行参数名，如 `--port`；与 `env` 二选一。
    pub arg: Option<String>,
    /// 原始环境变量名，如 `PANSOU_PORT`；可用分号写多个。
    pub env: Option<String>,
    /// basic = 主界面可见；advanced = 高级折叠区。
    pub group: String,
    /// text | number | bool | select | path | folder | password
    #[serde(rename = "type")]
    pub kind: String,
    pub default: Option<String>,
    pub desc: Option<String>,
    pub unit: Option<String>,
    pub options: Option<Vec<OptionSpec>>,
    /// bool 型：true 时值本身不带，只追加参数名。
    pub flag_only: bool,
    /// bool 型取反：界面语义与底层参数相反。
    pub invert: bool,
    /// bool 型关闭时追加的成对参数（如 `--no-resident-experts`）。
    pub arg_false: Option<String>,
    /// 多值参数为每个值重复一次参数名（如 `--set a=1 --set b=2`）。
    pub repeat_arg: bool,
    /// 参数拼接方式，默认空格；`=` 得到 `--port=3000`。
    pub sep: Option<String>,
    /// 多值参数（`--listeners [a b c]`）：值里的空格 / 逗号分隔项拆成独立 argv。
    pub multi: bool,
}

impl Default for FieldSpec {
    fn default() -> Self {
        Self {
            key: String::new(),
            label: String::new(),
            arg: None,
            env: None,
            group: "basic".into(),
            kind: "text".into(),
            default: None,
            desc: None,
            unit: None,
            options: None,
            flag_only: false,
            invert: false,
            arg_false: None,
            repeat_arg: false,
            sep: None,
            multi: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OptionSpec {
    pub value: String,
    pub label: String,
    pub desc: Option<String>,
}

/// 用户层覆盖，单独文件保存，升级程序不丢。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OverridesFile {
    pub services: BTreeMap<String, ServiceOverride>,
}

impl OverridesFile {
    /// 服务 id 按大小写不敏感查找覆盖项（与 `load_services` 的 id 去重口径保持一致）。
    pub fn service(&self, id: &str) -> Option<&ServiceOverride> {
        if let Some(v) = self.services.get(id) {
            return Some(v);
        }
        self.services
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(id))
            .map(|(_, v)| v)
    }

    pub fn service_mut(&mut self, id: &str) -> Option<&mut ServiceOverride> {
        let key = self
            .services
            .keys()
            .find(|k| k.eq_ignore_ascii_case(id))
            .cloned()?;
        self.services.get_mut(&key)
    }

    /// 写入覆盖项并清理大小写不同的旧 key，避免同一服务出现两份覆盖数据。
    pub fn put_service(&mut self, id: &str, ov: ServiceOverride) -> Option<ServiceOverride> {
        let stale: Vec<String> = self
            .services
            .keys()
            .filter(|k| k.as_str() != id && k.eq_ignore_ascii_case(id))
            .cloned()
            .collect();
        let old = self.services.remove(id).or_else(|| stale.first().and_then(|k| self.services.remove(k)));
        for k in stale {
            self.services.remove(&k);
        }
        self.services.insert(id.to_string(), ov);
        old
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceOverride {
    /// 字段覆盖；`null` 表示「未覆盖，用默认值」。
    pub fields: BTreeMap<String, Option<String>>,
    pub extra_args: Vec<String>,
    pub extra_env: BTreeMap<String, String>,
    pub pinned: Option<bool>,
    /// 已废弃：不再按服务提权。
    pub elevated: Option<bool>,
    /// 用户新增的配置文件，和静态定义合并展示。
    pub extra_config_files: Option<Vec<ConfigFileSpec>>,
    /// 用户删除的模板预置配置文件 key（实例级隐藏，不改模板，不删他人配置）。
    pub deleted_config_files: Vec<String>,
    /// 服务主题色：auto / manual。
    pub accent_mode: Option<String>,
    pub accent: Option<String>,
    /// 用户自填的图标地址。
    pub logo_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    /// light | dark | system
    pub theme: String,
    /// 配色种子：violet | ocean | forest | amber | rose | slate
    pub seed: String,
    pub scale: f64,
    /// console = 直接接管进程输出；file = 读日志文件
    pub log_mode: String,
    pub edge_path: Option<String>,
    /// 关窗口时若有服务在跑，是否二次确认。
    pub confirm_quit: bool,
    /// 关闭窗口时最小化到托盘继续运行。
    pub minimize_to_tray: bool,
    /// 界面圆角强度 0-2。
    pub corner_scale: f64,
    pub reduce_animations: bool,
    /// 开机自启（HKCU Run，启动时带 --tray）。
    pub auto_start: bool,
    /// system | direct | custom
    pub proxy_mode: String,
    pub proxy_url: Option<String>,
    /// GitHub 个人访问令牌（可选）。
    #[serde(alias = "gitHubToken")]
    pub github_token: Option<String>,
    /// 是否启用 GitHub 镜像站（默认关闭）。镜像站列表在 `config/github-mirrors.json`。
    pub github_mirror_enabled: bool,
    /// 从 `config/github-mirrors.json` 加载的镜像站列表（运行期字段，不写回 settings.json）。
    #[serde(skip)]
    pub github_mirrors: crate::mirror::GithubMirrorConfig,
    /// 运行日志保留天数。
    pub log_retention_days: i32,
    /// 有服务运行时每 2 秒检测一次，达到阈值才记录采样。
    pub sample_history_enabled: bool,
    /// 采样记录阈值（%）：CPU / 内存 / 显存 / 3D 任一达到即记录。
    pub sample_history_threshold: f64,
    /// 单日采样历史上限（条），0 = 不限制。
    pub sample_history_max: i32,
    /// 一键释放内存时保留的关键进程名白名单（不含 .exe，大小写不敏感）。
    /// 缺省使用内置白名单；用户可在设置中增删。
    pub memory_keep_processes: Vec<String>,
    pub ai_base_url: Option<String>,
    pub ai_api_key: Option<String>,
    pub ai_model: Option<String>,
    pub ai_prompt: Option<String>,
    pub ai_edit_prompt: Option<String>,
    /// 桌面流量悬浮窗开关（默认开启）。
    pub traffic_overlay: bool,
    /// 流量悬浮窗上次拖动后的位置（屏幕逻辑坐标，None 表示使用默认右上角位置）。
    pub traffic_x: Option<f64>,
    pub traffic_y: Option<f64>,
    /// 流量悬浮窗布局主题：default | huorong | custom（指整体样式布局，区别于明暗底色 theme）。
    pub traffic_theme: String,
    /// 自定义悬浮窗样式参数（仅 trafficTheme = custom 时生效）。
    pub traffic_custom: TrafficCustom,
    /// 每次打开应用时自动检查 AILancher 自身新版本并弹窗提示（默认开启）。
    pub auto_check_self_update: bool,
    /// 界面语言：zh | en（默认 zh，旧配置缺省自动兼容为 zh）。
    pub language: String,
}

/// 流量悬浮窗「自定义主题」参数：布局、配色、不透明度、字号、圆角、尺寸均可调。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrafficCustom {
    /// minimal = 极简双行箭头（类火绒紧凑排版）；card = 标签卡片
    pub layout: String,
    pub bg: String,
    /// 背景不透明度 30..=100（%）
    pub opacity: u32,
    pub text: String,
    pub up: String,
    pub down: String,
    pub font_size: f64,
    pub radius: f64,
    pub width: f64,
    pub height: f64,
    pub show_bars: bool,
}

impl Default for TrafficCustom {
    fn default() -> Self {
        Self {
            layout: "minimal".into(),
            bg: "#1E2026".into(),
            opacity: 80,
            text: "#D7DAE2".into(),
            up: "#F2A93B".into(),
            down: "#56D99A".into(),
            font_size: 12.5,
            radius: 10.0,
            width: 132.0,
            height: 56.0,
            show_bars: false,
        }
    }
}

fn norm_hex(s: &str, fallback: &str) -> String {
    let t = s.trim().trim_start_matches('#');
    if t.len() == 6 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{}", t.to_uppercase())
    } else {
        fallback.to_string()
    }
}

impl TrafficCustom {
    /// 归一化非法输入（颜色非 #RRGGBB、数值越界等），保证 UI 与窗口尺寸永远合法。
    pub fn sanitized(&self) -> Self {
        let d = Self::default();
        let layout = if self.layout == "card" { "card" } else { "minimal" }.to_string();
        let opacity = self.opacity.clamp(30, 100);
        let font_size = if self.font_size.is_finite() { self.font_size.clamp(10.0, 22.0) } else { d.font_size };
        let radius = if self.radius.is_finite() { self.radius.clamp(0.0, 24.0) } else { d.radius };
        let width = if self.width.is_finite() { self.width.clamp(96.0, 320.0) } else { d.width };
        let height = if self.height.is_finite() { self.height.clamp(42.0, 180.0) } else { d.height };
        Self {
            layout,
            bg: norm_hex(&self.bg, &d.bg),
            opacity,
            text: norm_hex(&self.text, &d.text),
            up: norm_hex(&self.up, &d.up),
            down: norm_hex(&self.down, &d.down),
            font_size,
            radius,
            width,
            height,
            show_bars: self.show_bars,
        }
    }
}

/// 火绒风格速率文案：<100 KB/s 保留 1 位小数，100 KB/s ~ <1 MB/s 取整数，>=1 MB/s 保留 1 位小数。
pub fn format_huorong_rate(bytes_per_sec: f64) -> String {
    let kb = (bytes_per_sec.max(0.0)) / 1024.0;
    if kb < 100.0 {
        format!("{:.1} KB/s", kb)
    } else if kb < 1024.0 {
        format!("{:.0} KB/s", kb)
    } else {
        format!("{:.1} MB/s", kb / 1024.0)
    }
}

/// 火绒经典流量悬浮窗规格（逻辑像素 dp；150% DPI 下由系统放大成约 132×72 物理像素，
/// 与真实火绒 131×72@150% 实测一致）。
pub mod huorong_spec {
    pub const WIDTH: f64 = 88.0;
    pub const HEIGHT: f64 = 48.0;
    pub const RADIUS: f64 = 3.0;
    pub const PAD_LEFT: f64 = 10.0;
    pub const PAD_TOP: f64 = 8.5;
    pub const ROW_H: f64 = 18.0;
    pub const ROW_GAP: f64 = 0.0;
    pub const FONT_SIZE: f64 = 11.75;
    pub const DARK_BG: u32 = 0x1C1C1C;
    pub const DARK_UP: u32 = 0xF0B54A;
    pub const DARK_DOWN: u32 = 0x7DD86C;
    /// 火绒浅色浮窗本体是白色，再叠加背景不透明度（在透明窗口上由 DWM 与桌面合成）。
    pub const LIGHT_BG: u32 = 0xFFFFFF;
    pub const LIGHT_BORDER: u32 = 0x555555;
    pub const LIGHT_UP: u32 = 0xD97B00;
    pub const LIGHT_DOWN: u32 = 0x219903;
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            seed: "violet".into(),
            scale: 1.0,
            log_mode: "console".into(),
            edge_path: None,
            confirm_quit: true,
            minimize_to_tray: true,
            corner_scale: 1.0,
            reduce_animations: false,
            auto_start: false,
            proxy_mode: "system".into(),
            proxy_url: None,
            github_token: None,
            github_mirror_enabled: false,
            github_mirrors: crate::mirror::GithubMirrorConfig::default(),
            log_retention_days: 30,
            sample_history_enabled: true,
            sample_history_threshold: 90.0,
            sample_history_max: 0,
            memory_keep_processes: crate::memrel::default_whitelist(),
            ai_base_url: None,
            ai_api_key: None,
            ai_model: None,
            ai_prompt: None,
            ai_edit_prompt: None,
            traffic_overlay: true,
            traffic_theme: "default".into(),
            traffic_custom: TrafficCustom::default(),
            traffic_x: None,
            traffic_y: None,
            auto_check_self_update: true,
            language: "zh".into(),
        }
    }
}
