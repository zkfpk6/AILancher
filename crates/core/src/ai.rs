//! AI 节点配置、服务生成 / 编辑 / 抽屉调参提示词与请求、模型列表 / 连接测试、Basalt 一键填入、GitHub Token 校验。
//! 对应现役 `AiService`（ServiceCreator.cs 1069–1998）与 `Bridge.cs` 相关处理函数。
//! 所有函数均为同步阻塞式，UI 调用方一律放后台线程执行。

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::HttpClient;
use crate::lookup::{self, OnlineLookupResult};
use crate::models::{AppSettings, OverridesFile, ServiceDef, UpdateSpec};
use crate::paths::AppPaths;
use crate::svcgen::{self, ServiceProbeResult};
use crate::winutil;

pub const DEFAULT_PROMPT: &str = r##"你是 AILancher 本地服务启动器的配置专家。请根据下面给出的本地探测结果、本地文档、以及联网实际抓取到的 GitHub 仓库 / README / Release 资料，为目标程序 / 目录生成一份完整、可直接运行的 AILancher 服务定义 JSON。

【严格输出要求】
1. 只输出一个 JSON 对象（ServiceDef），不要输出 Markdown 代码块、不要解释文字、不要注释。
2. 只能使用已有或探测到的真实 Windows 路径作为 processes[].exe；不确定的参数不要编造，宁可留空数组。
3. fields 只暴露确实存在于程序帮助 / 文档 / 配置里的参数，arg 必须是原始参数名（如 --port），env 必须是真实环境变量名；不确定就不要写。要尽量完整：结合 README、Release 说明、配置文件示例和帮助，把端口、监听地址、数据/配置目录、模型/密钥、常用功能开关等整理成 fields，按重要度分 basic / advanced，并写清中文 label 与 desc。
4. 字段值全部用字符串；布尔型字段的 default 写 "true" 或 "false"。
5. id 用小写字母/数字/连字符；不要与「已有服务」里的 id 重复。
6. 【图标】如果【联网资料】里给出了 logoUrl（仓库中实际找到的 logo/icon，或所有者头像兜底），必须原样填进顶层 logoUrl；不要自行猜测不存在的图片地址。subtitle 也请根据仓库描述 / README 写成一句准确中文简介。
7. 【更新与下载】如果联网资料里识别到了 Git 仓库，必须写出完整 update：repo（owner/repo）、kind（有 Release 资产用 github-release，没有 Release 但仓库有版本 tag 用 github-tags，两者都没有但有提交用 github-commits）、currentType/currentPath（exe 程序用 exe + 绝对路径；脚本或需要运行命令取版本时用 cmd + currentArgs/currentRegex）、installType（按 Release 资产类型选 file/zip/targz）、assetRegex（精确匹配联网资料里列出的 Windows 下载资产文件名）、toPath（file 时填可执行文件路径）或 toDir（zip/targz 时填工作目录）；下载地址由 update.repo + assetRegex 动态从 GitHub Releases 获取，不要把易过期的下载 URL 写进自定义字段。如果没有识别到仓库则省略 update。
8. 用户填写的仓库地址 / 补充说明优先于自动推断；「当前版本」来自本地探测与联网资料，不要杜撰版本号。

【ServiceDef 结构】
{
  "id": "小写唯一标识",
  "name": "显示名称",
  "subtitle": "一句话中文简介",
  "icon": "cube|terminal|cloud|chat|key|search|play|network|bolt|gauge|shield|folder|doc|code 等内置图标名",
  "accent": "#RRGGBB（可选，按软件品牌配色）",
  "cwd": "工作目录绝对路径",
  "web": "http://127.0.0.1:端口（有 Web 界面时填）",
  "order": 数字（留空会自动排在最后）,
  "logoUrl": "联网资料中实际找到的图标 http(s) 地址（有就必填）",
  "status": { "type": "port|process|none", "port": 数字, "processName": "不带 .exe 的进程名", "cmdMatch": "可选命令行关键字" },
  "processes": [ { "exe": "可执行文件绝对路径", "args": ["参数1", "参数2"], "env": { "KEY": "VALUE" }, "cwd": "可选" } ],
  "fields": [
    { "key": "port", "label": "监听端口", "arg": "--port", "env": null, "group": "basic", "type": "number", "default": "8080", "desc": "中文说明", "unit": "可选单位", "options": null, "flagOnly": false, "invert": false, "sep": null, "multi": false }
  ],
  "configFiles": [ { "key": "config", "label": "配置文件", "path": "配置文件路径", "desc": "说明" } ],
  "update": {
    "kind": "github-release|github-tags|github-commits|pypi|npm|feed|none",
    "repo": "owner/repo",
    "package": "pypi / npm 包名（仅 pypi / npm）",
    "currentType": "exe|cmd|file|json|npm|uvcache",
    "currentPath": "用于检测当前版本的 exe 或脚本路径",
    "currentArgs": ["cmd 模式下取版本的参数，如 --version"],
    "currentRegex": "cmd 输出中提取版本号的正则",
    "currentVersion": "本地当前版本（可手动指定，优先于自动检测）",
    "installType": "file|zip|targz|command",
    "assetRegex": "匹配 Release 下载资产文件名的正则（来自联网资料里真实资产名）",
    "toPath": "file 安装目标文件路径",
    "toDir": "zip/targz 解压目标目录",
    "zipStripRoot": false
  },
  "notes": "中文备注：端口、数据目录、注意事项"
}
说明：fields 里的 arg 与 env 二选一（不会用的那个不要写或写 null）；type 可用 text/number/bool/select/path/folder/password；group 为 basic 或 advanced；flagOnly 用于布尔开关自带参数名（如 --open）；invert 表示界面开启时不传该开关。
联网资料里若识别到仓库，请优先按资料中的真实资产名和 README 填全 logoUrl 与 update。
找仓库地址时优先选择 Star 数最多的官方仓库：如果【联网资料】的搜索候选或你从名称判断存在多个同名/相似仓库，必须把 Star 数最多且名称匹配的那个作为 update.repo（不要选 Star 很少的个人 fork 或同名小项目）；README 里作者给出的官方仓库链接与 Star 数最多者一致时优先采用。

【本次目标】
路径：{{path}}（{{kind}}）
建议名称：{{name}}
工作目录：{{cwd}}
建议启动项：{{exe}}
版本信息：{{version}}
用户补充说明：{{notes}}
运行环境：{{os}}

【本地探测 JSON】
{{probe}}

【已有服务（不要复用它们的 id）】
{{services}}

【同目录文档 / 配置摘录】
{{files}}

【联网查到的 GitHub 资料（真实抓取；README 摘录已并入上面的文档；图标 / 下载地址 / 最新版本以这里为准）】
{{online}}

【完整 Schema 参考】
{{schema}}

请再次确认：只输出一个合法 JSON 对象。若无法确定启动参数，processes[].args 用 [] 并在 notes 里说明需要用户补充什么。不要臆造端口与路径。"##;

pub const DEFAULT_EDIT_PROMPT: &str = r#"你是 AILancher 本地服务启动器的配置优化专家。现在有一个已经存在的服务定义（见【当前服务】），请结合本地探测结果、同目录文档与联网真实抓取的 GitHub 资料，对它进行全面审查、补全与调优。

【严格输出格式】只输出一个 JSON 对象，不要 Markdown 代码块、解释文字或注释：
{
  "service": { ...完整的 ServiceDef（必须保留原来的 id）... },
  "values": { "字段key": "推荐值" },
  "extraArgs": ["需要追加的命令行参数"],
  "extraEnv": { "KEY": "VALUE" },
  "summary": "一句话中文说明你补全或调整了什么"
}

【要求】
1. service 必须是完整定义而不是补丁：保留现有定义里正确的部分，修正错误或过期的路径、端口、状态检测、启动参数；不要删除已有的 configFiles、多进程（processes 超过 1 项时必须全部保留并保持原有顺序，例如 PanSou 的 pansou.exe + gateway.exe）以及已有的自定义 fields。
2. 补齐缺失项：subtitle、web、logoUrl（用【联网资料】里的 logoUrl）、update（kind/repo/currentType/currentPath/installType/assetRegex/toPath/toDir/command*）与 fields；fields 的 arg/env 必须是程序真实支持的参数或环境变量，按 basic/advanced 分组，写清中文 label 与 desc；已有字段不要无故改名（key 不变）。
3. update.currentVersion 表示本地当前版本；【当前服务】里已有值或本地探测到版本时保留，不要覆盖用户手动填写的值。
4. values 用于侧边抽屉的参数调优：键必须来自 service.fields[].key，值为建议保存的字符串；为你建议调整或确认的字段给出值，无需调整的可以省略；没有建议就写 {}。
5. extraArgs / extraEnv 是额外追加的命令行参数与环境变量（不属于 fields），没有就写 [] / {}。
6. 不要杜撰不存在的参数、路径或版本；不确定就留空或不写。若当前服务已经完整正确，可原样返回 service 并写一句简短 summary。
6.1 找仓库地址时优先 Star 数最多的官方仓库：若当前没有填写仓库或需要从搜索候选/项目名称判断官方仓库，必须选名称匹配且 Star 数最多的那个（不要选同名 fork 或小仓库），并填入 service.update.repo。
7. 只输出合法 JSON。

【任务模式】{{taskmode}}

【当前服务（正在编辑 / 调参的 ServiceDef）】
{{current}}

【当前参数值覆盖（侧边抽屉里正在编辑的值，可能为空）】
{{values}}

【当前追加命令行参数】
{{extraArgs}}

【当前追加环境变量】
{{extraEnv}}

【本次目标】
路径：{{path}}（{{kind}}）
名称：{{name}} / id：{{id}}
工作目录：{{cwd}}
建议启动项：{{exe}}
版本信息：{{version}}
用户补充说明：{{notes}}
运行环境：{{os}}

【本地探测 JSON】
{{probe}}

【已有服务（不要复用其它服务 id）】
{{services}}

【同目录文档 / 配置摘录】
{{files}}

【联网查到的 GitHub 资料（真实抓取；Logo / 下载地址 / 最新版本以这里为准）】
{{online}}

【完整 Schema 参考】
{{schema}}

请再次确认：只输出一个合法 JSON 对象，必须包含 service 对象（保留原 id）。"#;

pub const PLACEHOLDER_DOCS: &[(&str, &str)] = &[
    ("path", "用户选择的文件或目录绝对路径"),
    ("kind", "file（文件）或 dir（目录）"),
    ("name", "探测到的建议服务名称"),
    ("cwd", "建议工作目录"),
    ("exe", "探测到的建议可执行文件与默认参数"),
    ("version", "可执行文件版本号（若有）"),
    ("notes", "用户在新增弹窗里填写的补充说明"),
    ("probe", "完整探测结果 JSON（含候选启动项、目录文件、文档摘录）"),
    ("files", "同目录 README / 配置文件的文本摘录"),
    ("candidates", "探测到的候选启动项列表"),
    ("services", "已有服务的 id / 名称 / 启动命令（避免 id 冲突）"),
    ("schema", "ServiceDef 的完整字段说明（来自 docs/service-json.md）"),
    ("online", "联网实际抓取的 GitHub 仓库信息 / README / 最新 Release / 下载资产 / Logo 候选 / 当前版本"),
    ("os", "当前操作系统版本"),
];

pub const EDIT_PLACEHOLDER_DOCS: &[(&str, &str)] = &[
    ("current", "当前正在编辑 / 调参的完整 ServiceDef JSON"),
    ("values", "侧边抽屉里当前各参数字段的值覆盖 JSON（编辑弹窗时为空）"),
    ("extraArgs", "侧边抽屉里当前追加的命令行参数列表"),
    ("extraEnv", "侧边抽屉里当前追加的环境变量 JSON"),
    ("id", "当前服务的标识 id"),
    ("taskmode", "本次任务模式：编辑服务 / 侧边抽屉参数调优"),
    ("path", "程序文件或目录绝对路径（由服务 exe / cwd 推断）"),
    ("kind", "file（文件）或 dir（目录）"),
    ("name", "服务名称"),
    ("cwd", "工作目录"),
    ("exe", "首进程可执行文件与参数"),
    ("version", "本地版本号或已填写的当前版本（若有）"),
    ("notes", "用户在弹窗里填写的补充说明 / 服务备注"),
    ("probe", "本地探测结果 JSON（候选启动项、目录文件、文档摘录）"),
    ("files", "同目录 README / 配置文件的文本摘录"),
    ("services", "已有服务的 id / 名称 / 启动命令"),
    ("schema", "ServiceDef 的完整字段说明"),
    ("online", "联网实际抓取的 GitHub 仓库信息 / README / 最新 Release / 下载资产 / Logo 候选"),
    ("os", "当前操作系统版本"),
];

const SCHEMA_DOC: &str = r#"顶层 ServiceDef：id(唯一,小写字母数字-_)、name、subtitle、icon、accent(#RRGGBB)、accentMode(auto|manual)、logoUrl、cwd、web、order(数字)、notes、status、processes、fields、configFiles、update。
status: { type: "port", port: 端口 } 或 { type: "process", processName: "进程名不带.exe" } 或 { type: "none" }；port 模式可加 cmdMatch（占用端口进程命令行需包含的字符串）。
processes[i]: { exe: 可执行文件绝对路径（支持 %ENV%）, args: [字符串数组], env: {KEY:VALUE}, cwd?: 单独工作目录, shell?: bool }；可多个进程；exe 支持字段占位符 {key}。
fields[i]: { key: 唯一键, label: 中文名, desc: 中文说明, arg: "--参数名" 或 null, env: "环境变量名" 或 null（二者选一）, group: "basic"|"advanced", type: "text"|"number"|"bool"|"select"|"path"|"folder"|"password", default: 字符串, unit?: 单位, options?: [{value,label}], flagOnly?: bool（bool 型只追加参数名）, invert?: bool（界面语义取反）, sep?: "="（拼接 --arg=value）, multi?: bool（按空格/逗号拆成多个 argv） }。
CommandBuilder 规则：字段值为空字符串时不输出；bool 型先按 invert 取反，flagOnly=true 时仅当 true 才追加 arg，否则追加 arg true/false（env 写 NAME=true/false）；非 bool 且 arg 非空时，sep="=" 生成 --arg=value，否则生成两个 argv；env 非空时同时设置环境变量；args 里的 {key} 占位符会替换为字段值；额外追加参数写在 overrides，不写进服务 JSON。
configFiles[i]: { key, label, path, desc?, schema?, validate?: [命令参数...] }。
update: { kind: "github-release"|"github-tags"|"github-commits"|"pypi"|"none", repo?: "owner/repo", package?: "pypi包名", currentType?: "exe"|"cmd"|"json"|"uvcache", currentPath?: 路径, currentArgs?: [], currentRegex?:, currentProperty?:, installType?: "file"|"zip"|"targz"|"command", assetRegex?:, toPath?:, toDir?:, commandExe?:, commandArgs?: [] }；不确定就不写。"#;

pub fn is_configured(s: &AppSettings) -> bool {
    s.ai_base_url.as_deref().unwrap_or("").trim().len() > 0 && s.ai_model.as_deref().unwrap_or("").trim().len() > 0
}

#[derive(Debug, Clone, Default)]
pub struct AiPromptContext {
    /// create | edit | drawer
    pub mode: String,
    pub current: Option<ServiceDef>,
    pub values: Option<BTreeMap<String, String>>,
    pub extra_args: Option<Vec<String>>,
    pub extra_env: Option<BTreeMap<String, String>>,
}

fn build_online_prompt(online: Option<&OnlineLookupResult>, probe: &ServiceProbeResult) -> String {
    let mut sb = String::new();
    sb.push_str(&crate::tf!("当前本地已检测版本（version 占位符）：{}\n", probe.version.as_deref().unwrap_or(crate::i18n::tr("未检测到"))));
    let Some(o) = online else {
        sb.push_str(crate::i18n::tr("（未执行联网查询）\n"));
        return sb;
    };
    if !o.ok {
        sb.push_str(&crate::tf!("联网资料未获取成功：{}\n", o.error.as_deref().unwrap_or(crate::i18n::tr("未知原因"))));
        if !o.search_candidates.is_empty() {
            sb.push_str(&crate::tf!("GitHub 搜索候选（仅供参考）：{}\n", o.search_candidates.iter().take(5).cloned().collect::<Vec<_>>().join("、")));
        }
        return sb;
    }
    let repo = o.repo.as_deref().unwrap_or("");
    sb.push_str(&crate::tf!("仓库：{}（{}，来源：{}）\n", o.repo.as_deref().unwrap_or(""), o.repo_url.as_deref().unwrap_or(""), o.source.as_deref().unwrap_or("")));
    sb.push_str(&crate::tf!("仓库热度：Star {}，Fork {}\n", o.stars, o.forks));
    if let Some(d) = &o.description { sb.push_str(&crate::tf!("仓库简介：{d}\n")); }
    if let Some(h) = &o.homepage { sb.push_str(&crate::tf!("项目主页：{h}\n")); }
    let lsrc = if o.logo_source.as_deref() == Some("repo") {
        crate::tf!("仓库内 {}", o.logo_path.as_deref().unwrap_or(""))
    } else { crate::i18n::tr("仓库所有者头像兜底").into() };
    sb.push_str(&crate::tf!("图标 logoUrl：{}（来源：{lsrc}）\n", o.logo_url.as_deref().unwrap_or(crate::i18n::tr("未找到"))));
    sb.push_str(&crate::tf!("默认分支：{}\n", o.default_branch.as_deref().unwrap_or("main")));
    if let Some(tag) = &o.latest_tag {
        sb.push_str(&crate::tf!("最新 Release：{tag}（版本 {}）\n", o.latest_version.as_deref().unwrap_or("")));
        if let Some(u) = &o.latest_release_url { sb.push_str(&crate::tf!("发布页（下载页）：{u}\n")); }
        if let Some(u) = &o.latest_download_url { sb.push_str(&crate::tf!("最新 Windows 首选下载地址：{u}\n")); }
        if let Some(an) = &o.latest_asset_name { sb.push_str(&crate::tf!("最新首选资产文件名（assetRegex 请精确匹配它）：{an}\n")); }
        if !o.assets.is_empty() {
            let list = o.assets.iter().map(|a| crate::tf!("{}（{} 字节）", a.name, a.size)).collect::<Vec<_>>().join("；");
            sb.push_str(&crate::tf!("本次 Release 全部资产：{list}\n"));
        }
        if !o.release_tags.is_empty() {
            sb.push_str(&crate::tf!("最近标签：{}\n", o.release_tags.join("、")));
        }
    } else {
        sb.push_str(&crate::tf!("仓库没有 Release 资产；若存在 vX.Y.Z 版本 tag 可用 github-tags，否则可用 github-commits；下载/发布页：{}\n", o.releases_page_url.clone().unwrap_or_else(|| format!("https://github.com/{repo}/releases"))));
    }
    sb.push_str(&crate::tf!("已抓取 README {} 字符{}（内容已并入文档摘录）。\n", o.readme_chars, if o.doc_files > 0 { crate::tf!("，另有 {} 篇 docs 文档", o.doc_files) } else { String::new() }));
    sb
}

pub fn build_prompt(settings: &AppSettings, probe: &ServiceProbeResult, existing: &[ServiceDef], notes: Option<&str>, online: Option<&OnlineLookupResult>, ctx: &AiPromptContext) -> String {
    let mode = ctx.mode.to_lowercase();
    let is_edit = mode == "edit" || mode == "drawer";
    let custom = if is_edit { settings.ai_edit_prompt.as_deref() } else { settings.ai_prompt.as_deref() };
    let fallback = if is_edit { DEFAULT_EDIT_PROMPT } else { DEFAULT_PROMPT };
    let tpl = custom.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(fallback);

    let services = if existing.is_empty() {
        crate::i18n::tr("（暂无）").into()
    } else {
        existing.iter().map(|s| {
            let p = s.processes.first();
            let exe = p.map(|x| x.exe.as_str()).unwrap_or("");
            let args = p.map(|x| x.args.join(" ")).unwrap_or_default();
            format!("- id={} | name={} | {} {}", s.id, s.name, exe, args)
        }).collect::<Vec<_>>().join("\n")
    };
    let probe_json = serde_json::to_string(probe).unwrap_or_else(|_| "{}".into());
    let candidates = if probe.candidates.is_empty() {
        crate::i18n::tr("（未探测到常见启动项）").into()
    } else {
        probe.candidates.iter().enumerate().map(|(i, c)| {
            format!("{}. [{}] {} → {} {}{}", i + 1, c.kind, c.label, c.exe, c.args.join(" "), c.note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default())
        }).collect::<Vec<_>>().join("\n")
    };
    let files = if probe.doc_excerpts.is_empty() {
        crate::i18n::tr("（没有找到 README 或配置文件）").into()
    } else {
        probe.doc_excerpts.iter().map(|(k, v)| format!("----- {k} -----\n{v}")).collect::<Vec<_>>().join("\n\n")
    };
    let exe_text = if probe.exe.trim().is_empty() { crate::i18n::tr("（未探测到，请根据候选启动项与文档选择）").into() } else { format!("{} {}", probe.exe, probe.args.join(" ")) };
    let online_text = build_online_prompt(online, probe);
    let current_json = ctx.current.as_ref().map(|c| serde_json::to_string(c).unwrap_or_default()).unwrap_or_else(|| crate::i18n::tr("（无）").into());
    let values_json = ctx.values.as_ref().filter(|v| !v.is_empty()).map(|v| serde_json::to_string(v).unwrap_or_default()).unwrap_or_else(|| crate::i18n::tr("（空）").into());
    let extra_args_json = ctx.extra_args.as_ref().filter(|v| !v.is_empty()).map(|v| serde_json::to_string(v).unwrap_or_default()).unwrap_or_else(|| "[]".into());
    let extra_env_json = ctx.extra_env.as_ref().filter(|v| !v.is_empty()).map(|v| serde_json::to_string(v).unwrap_or_default()).unwrap_or_else(|| "{}".into());
    let taskmode = match mode.as_str() {
        "drawer" => crate::i18n::tr("侧边抽屉参数调优：重点审查参数默认值、fields、追加参数与环境变量，在 values / extraArgs / extraEnv 中给出推荐；service 仍需返回完整定义。"),
        "edit" => crate::i18n::tr("编辑服务：全面完善当前服务定义（应用信息、启动命令、状态检测、图标、版本更新、参数字段）。"),
        _ => crate::i18n::tr("新增服务：生成完整服务定义。"),
    };
    let cur = ctx.current.as_ref();
    let map: BTreeMap<String, String> = BTreeMap::from([
        ("path".into(), probe.path.clone()),
        ("kind".into(), probe.kind.clone()),
        ("name".into(), probe.name.clone()),
        ("id".into(), cur.map(|c| c.id.clone()).unwrap_or_else(|| probe.id.clone())),
        ("cwd".into(), probe.cwd.clone()),
        ("exe".into(), exe_text),
        ("version".into(), cur.and_then(|c| c.update.as_ref()).and_then(|u| u.current_version.clone()).filter(|v| !v.trim().is_empty()).unwrap_or_else(|| probe.version.clone().unwrap_or_else(|| crate::i18n::tr("未知").into()))),
        ("notes".into(), notes.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(crate::i18n::tr("（无）")).to_string()),
        ("probe".into(), probe_json),
        ("files".into(), files),
        ("candidates".into(), candidates),
        ("services".into(), services),
        ("schema".into(), SCHEMA_DOC.into()),
        ("online".into(), online_text.clone()),
        ("os".into(), format!("Windows NT {}", std::env::consts::ARCH)),
        ("current".into(), current_json.clone()),
        ("values".into(), values_json.clone()),
        ("extraArgs".into(), extra_args_json.clone()),
        ("extraEnv".into(), extra_env_json.clone()),
        ("taskmode".into(), taskmode.into()),
    ]);
    let ph_re = Regex::new(r"\{\{\s*([a-zA-Z0-9_]+)\s*\}\}").unwrap();
    let mut rendered = ph_re.replace_all(tpl, |caps: &regex::Captures| {
        map.get(&caps[1]).cloned().unwrap_or_else(|| caps[0].to_string())
    }).into_owned();
    if is_edit && !tpl.to_lowercase().contains("{{current}}") {
        rendered.push_str(&format!("\n\n【当前服务（正在编辑 / 调参的 ServiceDef）】\n{current_json}\n【当前参数值覆盖】\n{values_json}\n【当前追加命令行参数】\n{extra_args_json}\n【当前追加环境变量】\n{extra_env_json}"));
    }
    if !tpl.to_lowercase().contains("{{online}}") {
        rendered.push_str(&crate::tf!("\n\n【联网查到的 GitHub 资料（真实抓取）】\n{online_text}"));
    }
    rendered
}

pub fn normalize_ai_base(raw: &str) -> Result<String, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(crate::i18n::tr("请先填写接口地址（例如 http://127.0.0.1:5000/v1）").into());
    }
    let low = text.to_lowercase();
    if !low.starts_with("http://") && !low.starts_with("https://") {
        return Err(crate::i18n::tr("AI 接口地址无效，需要是 http:// 或 https:// 开头的完整地址（例如 http://127.0.0.1:5000/v1）").into());
    }
    let mut t = text.trim_end_matches('/').to_string();
    for suffix in ["/chat/completions", "/models"] {
        if t.to_lowercase().ends_with(suffix) {
            let n = t.len() - suffix.len();
            t = t[..n].trim_end_matches('/').to_string();
            break;
        }
    }
    if t.len() <= 8 {
        return Err(crate::i18n::tr("AI 接口地址无效，请填写完整地址（例如 http://127.0.0.1:5000/v1）").into());
    }
    Ok(t)
}

fn has_api_version(api_root: &str) -> bool {
    Regex::new(r"(?i)/v\d+(?:beta\d*)?$").unwrap().is_match(api_root)
}

pub fn ai_chat_endpoint(api_root: &str) -> String {
    if has_api_version(api_root) { format!("{api_root}/chat/completions") } else { format!("{api_root}/v1/chat/completions") }
}

pub fn ai_models_endpoint(api_root: &str) -> String {
    if has_api_version(api_root) { format!("{api_root}/models") } else { format!("{api_root}/v1/models") }
}

fn body_snippet(body: &str, max: usize) -> String {
    let s = Regex::new(r"\s+").unwrap().replace_all(body, " ").trim().to_string();
    if s.chars().count() > max { s.chars().take(max).collect::<String>() + "…" } else { s }
}

fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    rest.split('/').next().unwrap_or(rest).to_string()
}

fn describe_http_status(status: u32, body: &str, label: &str) -> String {
    let snip = body_snippet(body, 300);
    if status == 401 || status == 403 {
        return crate::tf!("{label}鉴权失败（HTTP {status}）：API Key 不正确、缺失或无权限。若使用本地 Basalt，可点「从 Basalt 填入」重新同步接口地址与 Key。");
    }
    if status == 404 {
        return crate::tf!("{label}返回 HTTP 404：接口路径或模型不存在。请检查接口地址（通常以 /v1 结尾）与模型名称，可用「自动获取」查看该接口提供的模型。{}", if snip.is_empty() { String::new() } else { crate::tf!(" 返回：{snip}") });
    }
    if status == 429 {
        return crate::tf!("{label}返回 HTTP 429：请求过于频繁或触发限流，请稍后重试。{}", if snip.is_empty() { String::new() } else { crate::tf!(" 返回：{snip}") });
    }
    crate::tf!("{label}返回 HTTP {status}：{snip}")
}

fn describe_err(err: &str, url: &str, timeout_sec: u32) -> String {
    let low = err.to_lowercase();
    let h = host_of(url);
    if low.contains("timeout") || low.contains("timed out") || low.contains("超时") {
        return crate::tf!("请求超时（{timeout_sec} 秒）：本地模型首次加载权重或推理可能较慢，请稍后重试；可在 Basalt 日志确认模型是否仍在加载。");
    }
    if low.contains("refused") || low.contains("拒绝") || low.contains("12029") || low.contains("10061") {
        return crate::tf!("无法连接 {h}：该端口没有服务在监听。若这是本地模型（如 Basalt），请先在 AILancher 中启动对应服务，再重试或点「测试连接」。");
    }
    if low.contains("resolve") || low.contains("12007") || low.contains("host not found") {
        return crate::tf!("无法解析主机名 {h}：请检查接口地址或网络 / 代理设置。");
    }
    crate::tf!("调用 AI 失败：{err}")
}

fn extract_message_content(root: &Value) -> String {
    if let Some(c0) = root.get("choices").and_then(|c| c.as_array()).and_then(|a| a.first()) {
        if let Some(msg) = c0.get("message").and_then(|m| m.as_object()) {
            if let Some(ct) = msg.get("content") {
                if let Some(s) = ct.as_str() { return s.to_string(); }
                if let Some(arr) = ct.as_array() {
                    let mut sb = String::new();
                    for p in arr {
                        if let Some(t) = p.get("text").and_then(|x| x.as_str()) { sb.push_str(t); }
                    }
                    return sb;
                }
            }
        }
        if let Some(t) = c0.get("text").and_then(|x| x.as_str()) { return t.to_string(); }
    }
    String::new()
}

pub fn extract_json(raw: &str) -> Option<String> {
    if raw.trim().is_empty() { return None; }
    let think_re = Regex::new(r"(?is)<think>.*?</think>").unwrap();
    let mut text = think_re.replace_all(raw, "").trim().to_string();
    if let Some(f) = Regex::new(r"(?is)```(?:json)?\s*(.*?)```").unwrap().captures(&text) {
        let inner = f.get(1).unwrap().as_str().trim();
        if inner.contains('{') { text = inner.to_string(); }
    }
    for (start, _) in text.match_indices('{') {
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        for (ci, ch) in text[start..].char_indices() {
            let pos = start + ci + ch.len_utf8();
            if in_str {
                if esc { esc = false; }
                else if ch == '\\' { esc = true; }
                else if ch == '"' { in_str = false; }
            } else {
                if ch == '"' { in_str = true; }
                else if ch == '{' { depth += 1; }
                else if ch == '}' {
                    depth -= 1;
                    if depth == 0 {
                        let cand = &text[start..pos];
                        if serde_json::from_str::<Value>(cand).is_ok() {
                            return Some(cand.to_string());
                        }
                        break;
                    }
                }
            }
        }
    }
    None
}

fn scalar_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "true".into() } else { "false".into() },
        _ => v.to_string(),
    }
}

fn coerce_service_json(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if matches!(k.as_str(), "flagOnly" | "invert" | "multi" | "prerelease" | "zipStripRoot" | "stopBefore" | "shell" | "elevated") {
                    match val {
                        Value::String(s) => {
                            let on = matches!(s.trim().to_lowercase().as_str(), "true" | "1" | "yes" | "on");
                            *val = Value::Bool(on);
                        }
                        Value::Number(n) => {
                            *val = Value::Bool(n.as_i64().unwrap_or(0) != 0);
                        }
                        Value::Null => *val = Value::Bool(false),
                        _ => {}
                    }
                    continue;
                }
                if matches!(k.as_str(), "port" | "order") {
                    if let Value::String(s) = val {
                        if let Ok(n) = s.trim().parse::<f64>() {
                            *val = json!(n);
                        }
                    }
                    continue;
                }
                if matches!(k.as_str(), "default" | "label" | "arg" | "env" | "unit" | "desc" | "key" | "value" | "subtitle" | "accent" | "logoUrl" | "cwd" | "web" | "notes" | "id" | "name" | "icon" | "path" | "processName" | "cmdMatch" | "currentVersion" | "currentPath" | "assetRegex" | "installType" | "repo" | "package" | "tagRegex" | "toPath" | "toDir" | "commandExe" | "note" | "schema" | "schemaModel" | "currentRegex" | "currentProperty" | "currentType" | "currentName" | "kind" | "type" | "group" | "sep" | "accentMode") {
                    if !val.is_object() && !val.is_array() {
                        *val = Value::String(scalar_to_string(val));
                    }
                    continue;
                }
                if k == "args" || k == "commandArgs" || k == "currentArgs" || k == "validate" {
                    if let Some(arr) = val.as_array_mut() {
                        for item in arr.iter_mut() {
                            if !item.is_string() {
                                *item = Value::String(scalar_to_string(item));
                            }
                        }
                    }
                    continue;
                }
                coerce_service_json(val);
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() { coerce_service_json(item); }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiAnalyzeResponse {
    pub ok: bool,
    pub code: Option<String>,
    pub message: Option<String>,
    pub service: Option<ServiceDef>,
    pub warnings: Vec<String>,
    pub raw: Option<String>,
    pub online: Option<OnlineLookupResult>,
    pub values: Option<BTreeMap<String, String>>,
    pub extra_args: Option<Vec<String>>,
    pub extra_env: Option<BTreeMap<String, String>>,
    pub summary: Option<String>,
}

fn ai_headers(api_key: &str) -> Vec<(String, String)> {
    let mut h = Vec::new();
    if !api_key.trim().is_empty() {
        h.push(("Authorization".into(), format!("Bearer {}", api_key.trim())));
    }
    h
}

fn snip(s: &str, max: usize) -> String {
    if s.chars().count() > max { s.chars().take(max).collect::<String>() + "…" } else { s.to_string() }
}

pub fn analyze(settings: &AppSettings, mut probe: ServiceProbeResult, existing: Vec<ServiceDef>, notes: Option<String>, repo_hint: Option<String>, ctx: AiPromptContext) -> AiAnalyzeResponse {
    if !is_configured(settings) {
        return AiAnalyzeResponse { ok: false, code: Some("ai_not_configured".into()), message: Some(crate::i18n::tr("尚未配置 AI 节点：请先在 设置 → AI 分析 中填写接口地址与模型名称").into()), ..Default::default() };
    }
    let api_root = match normalize_ai_base(settings.ai_base_url.as_deref().unwrap_or("")) {
        Ok(r) => r,
        Err(e) => return AiAnalyzeResponse { ok: false, code: Some("ai_error".into()), message: Some(e), ..Default::default() },
    };
    let endpoint = ai_chat_endpoint(&api_root);
    let mut online = lookup::lookup(settings, &mut probe, repo_hint.as_deref().unwrap_or(""), notes.as_deref().unwrap_or(""));
    if online.repo_url.is_some() {
        probe.repo_url = online.repo_url.clone();
        if probe.homepage.is_none() { probe.homepage = online.homepage.clone(); }
    }
    let prompt = build_prompt(settings, &probe, &existing, notes.as_deref(), Some(&online), &ctx);
    let model = settings.ai_model.as_deref().unwrap_or("").trim();
    let payload = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": crate::i18n::tr("你只输出合法 JSON，不输出 Markdown 代码块或任何解释。")},
            {"role": "user", "content": prompt}
        ],
        "temperature": 0.1,
        "stream": false
    });
    let client = HttpClient::new(settings);
    let body_bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let key = settings.ai_api_key.as_deref().unwrap_or("");
    let content = match client.post_json(&endpoint, &body_bytes, 240_000, &ai_headers(key)) {
        Ok(r) => {
            if !r.ok() {
                return AiAnalyzeResponse { ok: false, code: Some("ai_error".into()), message: Some(describe_http_status(r.status, &r.text(), crate::i18n::tr("AI 接口"))), online: Some(online), ..Default::default() };
            }
            let txt = r.text();
            let Ok(doc) = serde_json::from_str::<Value>(&txt) else {
                return AiAnalyzeResponse { ok: false, code: Some("ai_error".into()), message: Some(crate::i18n::tr("AI 接口返回成功，但响应不是合法 JSON").into()), online: Some(online), ..Default::default() };
            };
            let c = extract_message_content(&doc);
            if c.trim().is_empty() {
                return AiAnalyzeResponse { ok: false, code: Some("ai_error".into()), message: Some(crate::i18n::tr("AI 接口返回成功，但没有 choices[0].message.content 内容").into()), online: Some(online), ..Default::default() };
            }
            c
        }
        Err(e) => {
            return AiAnalyzeResponse { ok: false, code: Some("ai_error".into()), message: Some(describe_err(&e, &endpoint, 240)), online: Some(online), ..Default::default() };
        }
    };
    let Some(json_str) = extract_json(&content) else {
        return AiAnalyzeResponse { ok: false, code: Some("ai_parse_error".into()), message: Some(crate::i18n::tr("AI 返回的内容里没有找到 JSON 对象，可重试或在设置里换一个模型 / 调整提示词").into()), raw: Some(snip(&content, 600)), online: Some(online), ..Default::default() };
    };
    let mut root: Value = match serde_json::from_str::<Value>(&json_str) {
        Ok(v) if v.is_object() => v,
        _ => return AiAnalyzeResponse { ok: false, code: Some("ai_parse_error".into()), message: Some(crate::i18n::tr("AI 返回的 JSON 根节点不是对象").into()), raw: Some(snip(&json_str, 800)), online: Some(online), ..Default::default() },
    };
    coerce_service_json(&mut root);
    let svc_val = if root.get("service").map(|s| s.is_object()).unwrap_or(false) {
        root.get("service").cloned().unwrap()
    } else if root.get("definition").map(|s| s.is_object()).unwrap_or(false) {
        root.get("definition").cloned().unwrap()
    } else {
        root.clone()
    };
    let mut def: ServiceDef = match serde_json::from_value(svc_val) {
        Ok(d) => d,
        Err(e) => return AiAnalyzeResponse { ok: false, code: Some("ai_parse_error".into()), message: Some(crate::tf!("AI 返回的 JSON 无法解析：{e}")), raw: Some(snip(&json_str, 800)), online: Some(online), ..Default::default() },
    };
    let mut values: Option<BTreeMap<String, String>> = None;
    if let Some(obj) = root.get("values").and_then(|x| x.as_object()) {
        values = Some(obj.iter().map(|(k, v)| (k.clone(), scalar_to_string(v))).collect());
    }
    let mut extra_args: Option<Vec<String>> = None;
    if let Some(arr) = root.get("extraArgs").and_then(|x| x.as_array()) {
        extra_args = Some(arr.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
    }
    let mut extra_env: Option<BTreeMap<String, String>> = None;
    if let Some(obj) = root.get("extraEnv").and_then(|x| x.as_object()) {
        extra_env = Some(obj.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), scalar_to_string(v))).collect());
    }
    let summary = root.get("summary").and_then(|x| x.as_str()).map(str::to_string);

    if def.id.trim().is_empty() { def.id = probe.id.clone(); }
    if def.name.trim().is_empty() { def.name = probe.name.clone(); }
    if let Some(cur) = &ctx.current {
        if !cur.id.trim().is_empty() { def.id = cur.id.clone(); }
        if def.order <= 0.0 && cur.order > 0.0 { def.order = cur.order; }
        if def.config_files.as_ref().map(|c| c.is_empty()).unwrap_or(true) && cur.config_files.as_ref().map(|c| !c.is_empty()).unwrap_or(false) {
            def.config_files = cur.config_files.clone();
        }
        if cur.processes.len() > 1 {
            if def.processes.is_empty() {
                def.processes = cur.processes.clone();
            } else if def.processes.len() == 1 {
                let main_exe = def.processes[0].exe.to_lowercase();
                if !cur.processes.iter().any(|p| p.exe.to_lowercase() == main_exe) {
                    def.processes = cur.processes.clone();
                } else {
                    for i in 1..cur.processes.len() {
                        def.processes.push(cur.processes[i].clone());
                    }
                }
            }
        }
    }
    lookup::apply_to_def(&mut def, &online, &probe);
    if let Some(cv) = ctx.current.as_ref().and_then(|c| c.update.as_ref()).and_then(|u| u.current_version.as_deref()).filter(|s| !s.trim().is_empty()) {
        let u = def.update.get_or_insert_with(|| UpdateSpec { kind: "none".into(), ..Default::default() });
        u.current_version = Some(cv.trim().to_string());
    }
    let warnings = svcgen::normalize_for_save(&mut def, Some(&probe), &existing);
    AiAnalyzeResponse {
        ok: true,
        code: None,
        message: None,
        service: Some(def),
        warnings,
        raw: None,
        online: Some(online),
        values,
        extra_args,
        extra_env,
        summary,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiModelInfo {
    pub id: String,
    pub state: String,
    pub context_length: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiListModelsResult {
    pub ok: bool,
    pub code: Option<String>,
    pub message: Option<String>,
    pub status_code: Option<i64>,
    pub base_url: Option<String>,
    pub models: Vec<AiModelInfo>,
}

fn parse_ai_models(body: &str) -> Vec<AiModelInfo> {
    let Ok(v) = serde_json::from_str::<Value>(body) else { return vec![] };
    let arr = v.get("data").and_then(|a| a.as_array()).or_else(|| v.get("models").and_then(|a| a.as_array()));
    let Some(arr) = arr else { return vec![] };
    let mut out: Vec<AiModelInfo> = Vec::new();
    for it in arr {
        if !it.is_object() { continue; }
        let mut id = None;
        for k in ["id", "name", "model"] {
            if let Some(s) = it.get(k).and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                id = Some(s.to_string());
                break;
            }
        }
        let Some(id) = id else { continue };
        if out.iter().any(|m: &AiModelInfo| m.id.eq_ignore_ascii_case(&id)) { continue; }
        let mut state = String::new();
        if let Some(st) = it.get("status") {
            if let Some(s) = st.as_str() { state = s.trim().to_string(); }
            else if let Some(s) = st.get("value").and_then(|x| x.as_str()) { state = s.trim().to_string(); }
        }
        if state.is_empty() && it.get("loaded").and_then(|x| x.as_bool()).unwrap_or(false) {
            state = "loaded".into();
        }
        let ctx = it.get("context_length").and_then(|x| x.as_i64()).or_else(|| it.get("meta").and_then(|m| m.get("n_ctx")).and_then(|x| x.as_i64()));
        out.push(AiModelInfo { id, state, context_length: ctx });
    }
    let rank = |s: &str| -> i32 {
        match s.to_lowercase().as_str() {
            "loaded" => 0,
            "loading" => 1,
            "unloaded" => 3,
            "failed" => 4,
            _ => 2,
        }
    };
    out.sort_by_key(|m| rank(&m.state));
    out
}

pub fn list_models(settings: &AppSettings, base_override: Option<&str>, key_override: Option<&str>) -> AiListModelsResult {
    let raw_base = base_override.map(str::trim).map(str::to_string).unwrap_or_else(|| settings.ai_base_url.as_deref().unwrap_or("").trim().to_string());
    let Ok(api_root) = normalize_ai_base(&raw_base) else {
        return AiListModelsResult { ok: false, code: Some("ai_not_configured".into()), message: Some(crate::i18n::tr("请先填写接口地址（例如 http://127.0.0.1:5000/v1）").into()), ..Default::default() };
    };
    let key = key_override.map(str::trim).map(str::to_string).unwrap_or_else(|| settings.ai_api_key.as_deref().unwrap_or("").trim().to_string());
    let models_url = ai_models_endpoint(&api_root);
    let client = HttpClient::new(settings);
    let mut headers = vec![("User-Agent".into(), "AILancher-Rust".to_string())];
    headers.extend(ai_headers(&key));
    match client.request("GET", &models_url, 15_000, &headers, None) {
        Ok(r) => {
            if !r.ok() {
                return AiListModelsResult {
                    ok: false,
                    code: Some(if r.status == 401 || r.status == 403 { "ai_auth" } else { "ai_http" }.into()),
                    status_code: Some(r.status as i64),
                    base_url: Some(api_root),
                    message: Some(describe_http_status(r.status, &r.text(), crate::i18n::tr("模型列表接口"))),
                    models: vec![],
                };
            }
            let models = parse_ai_models(&r.text());
            if models.is_empty() {
                return AiListModelsResult { ok: false, code: Some("no_models".into()), base_url: Some(api_root), message: Some(crate::i18n::tr("接口连接成功，但没有返回任何模型。请确认该接口兼容 OpenAI /models。").into()), status_code: Some(r.status as i64), models };
            }
            AiListModelsResult { ok: true, code: None, message: Some(crate::tf!("已获取 {} 个模型", models.len())), status_code: Some(r.status as i64), base_url: Some(api_root), models }
        }
        Err(e) => AiListModelsResult { ok: false, code: Some("ai_connect".into()), base_url: Some(api_root), message: Some(describe_err(&e, &models_url, 15)), ..Default::default() },
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiTestResult {
    pub ok: bool,
    pub code: Option<String>,
    pub message: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub model_state: Option<String>,
    pub latency_ms: i64,
    pub models: Vec<AiModelInfo>,
}

pub fn test_connection(settings: &AppSettings, base_override: Option<&str>, key_override: Option<&str>, model_override: Option<&str>) -> AiTestResult {
    let raw_base = base_override.map(str::trim).map(str::to_string).unwrap_or_else(|| settings.ai_base_url.as_deref().unwrap_or("").trim().to_string());
    let Ok(api_root) = normalize_ai_base(&raw_base) else {
        return AiTestResult { ok: false, code: Some("ai_not_configured".into()), message: Some(crate::i18n::tr("请先填写接口地址（例如 http://127.0.0.1:5000/v1）").into()), ..Default::default() };
    };
    let key = key_override.map(str::trim).map(str::to_string).unwrap_or_else(|| settings.ai_api_key.as_deref().unwrap_or("").trim().to_string());
    let model = model_override.map(str::trim).map(str::to_string).unwrap_or_else(|| settings.ai_model.as_deref().unwrap_or("").trim().to_string());
    let list_res = list_models(settings, Some(&raw_base), Some(&key));
    let mut models = Vec::new();
    if !list_res.ok {
        let unsupported = list_res.code.as_deref() == Some("ai_http") && matches!(list_res.status_code, Some(404) | Some(405) | Some(501));
        if !unsupported {
            return AiTestResult { ok: false, code: list_res.code, message: list_res.message, base_url: Some(api_root), model: Some(model), models, ..Default::default() };
        }
    } else {
        models = list_res.models;
    }
    if model.is_empty() {
        let avail = if models.is_empty() { String::new() } else { crate::tf!(" 可用模型：{}", models.iter().take(8).map(|m| m.id.as_str()).collect::<Vec<_>>().join("、")) };
        return AiTestResult { ok: false, code: Some("model_missing".into()), message: Some(crate::tf!("接口连接成功，但还没有填写模型名称。{avail}")), base_url: Some(api_root), model: Some(model), models, ..Default::default() };
    }
    if !models.is_empty() {
        let hit = models.iter().find(|m| m.id.eq_ignore_ascii_case(&model));
        match hit {
            None => {
                let avail = models.iter().take(8).map(|m| m.id.as_str()).collect::<Vec<_>>().join("、");
                return AiTestResult { ok: false, code: Some("model_not_found".into()), message: Some(crate::tf!("接口已连通，但模型列表里没有「{model}」。可用模型：{avail}。可点「自动获取」选择。")), base_url: Some(api_root), model: Some(model), models, ..Default::default() };
            }
            Some(h) if h.state.eq_ignore_ascii_case("failed") => {
                return AiTestResult { ok: false, code: Some("model_failed".into()), message: Some(crate::tf!("接口已连通，但模型「{model}」在服务端处于 failed 状态（加载检查失败）。请查看服务日志（如 Basalt 日志）排查配置后重启服务。")), base_url: Some(api_root), model: Some(model), model_state: Some(h.state.clone()), models, ..Default::default() };
            }
            _ => {}
        }
    }
    let chat_url = ai_chat_endpoint(&api_root);
    let payload = json!({
        "model": model,
        "messages": [{"role": "user", "content": crate::i18n::tr("这是一次连接测试，请只回复 OK。")}],
        "stream": false
    });
    let client = HttpClient::new(settings);
    let body = serde_json::to_vec(&payload).unwrap_or_default();
    let start = Instant::now();
    match client.post_json(&chat_url, &body, 240_000, &ai_headers(&key)) {
        Ok(r) => {
            let lat = start.elapsed().as_millis() as i64;
            if !r.ok() {
                let msg = describe_http_status(r.status, &r.text(), crate::i18n::tr("对话接口"));
                return AiTestResult { ok: false, code: Some("ai_chat_failed".into()), message: Some(msg), base_url: Some(api_root), model: Some(model), latency_ms: lat, models, ..Default::default() };
            }
            let txt = r.text();
            let Ok(doc) = serde_json::from_str::<Value>(&txt) else {
                return AiTestResult { ok: false, code: Some("ai_bad_response".into()), message: Some(crate::tf!("接口返回 HTTP 200，但响应不是 JSON：{}", body_snippet(&txt, 300))), base_url: Some(api_root), model: Some(model), latency_ms: lat, models, ..Default::default() };
            };
            let has_choices = doc.get("choices").and_then(|c| c.as_array()).map(|a| !a.is_empty()).unwrap_or(false);
            if !has_choices {
                return AiTestResult { ok: false, code: Some("ai_bad_response".into()), message: Some(crate::tf!("接口返回 HTTP 200，但响应中没有 choices，无法确认模型可用。返回：{}", body_snippet(&txt, 300))), base_url: Some(api_root), model: Some(model), latency_ms: lat, models, ..Default::default() };
            }
            let reply = extract_message_content(&doc);
            let preview = Regex::new(r"\s+").unwrap().replace_all(&reply, " ").trim().to_string();
            let preview_short = snip(&preview, 40);
            let mut msg_ok = crate::tf!("连接成功 · 模型 {model} 已响应（{:.1} 秒）", lat as f64 / 1000.0);
            if !preview_short.is_empty() {
                msg_ok.push_str(&crate::tf!(" · 回复：{preview_short}"));
            }
            AiTestResult { ok: true, message: Some(msg_ok), base_url: Some(api_root), model: Some(model), model_state: Some("loaded".into()), latency_ms: lat, models, ..Default::default() }
        }
        Err(e) => {
            let lat = start.elapsed().as_millis() as i64;
            AiTestResult { ok: false, code: Some("ai_chat_failed".into()), message: Some(describe_err(&e, &chat_url, 240)), base_url: Some(api_root), model: Some(model), latency_ms: lat, models, ..Default::default() }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TokenCheckResult {
    pub ok: bool,
    pub has_token: bool,
    pub limit: i64,
    pub remaining: i64,
    pub reset: i64,
    /// 登录名（如 `zkfpk6`）。
    pub login: String,
    /// 显示名称（GitHub 个人资料里的 Name，可为空）。
    pub display_name: String,
    /// Token 形态（Classic PAT / Fine-grained PAT / OAuth / GitHub App 等）。
    pub token_type: String,
    /// Classic Token 的 `X-OAuth-Scopes` 权限列表。
    pub scopes: String,
    pub search_limit: i64,
    pub search_remaining: i64,
    pub graphql_limit: i64,
    pub graphql_remaining: i64,
    pub message: String,
}

/// 根据前缀判断 GitHub Token 类型（不涉及密钥内容展示）。
pub fn github_token_kind(token: &str) -> String {
    let t = token.trim();
    if t.starts_with("github_pat_") {
        "Fine-grained PAT".into()
    } else if t.starts_with("ghp_") {
        "Classic PAT".into()
    } else if t.starts_with("gho_") {
        "OAuth Token".into()
    } else if t.starts_with("ghs_") {
        "GitHub App Token".into()
    } else if t.starts_with("ghu_") {
        "GitHub App User Token".into()
    } else if t.is_empty() {
        crate::i18n::tr("匿名访问").into()
    } else {
        crate::i18n::tr("未识别类型 Token").into()
    }
}

fn parse_rate_resources(v: &Value) -> (i64, i64, i64, i64, i64, i64, i64) {
    let resource = |name: &str| {
        v.get("resources")
            .and_then(|x| x.get(name))
            .or_else(|| v.get(name))
    };
    let pick = |r: Option<&Value>, key: &str| {
        r.and_then(|c| c.get(key)).and_then(|x| x.as_i64()).unwrap_or(0)
    };
    let core = resource("core");
    let search = resource("search");
    let graphql = resource("graphql");
    (
        pick(core, "limit"),
        pick(core, "remaining"),
        pick(core, "reset"),
        pick(search, "limit"),
        pick(search, "remaining"),
        pick(graphql, "limit"),
        pick(graphql, "remaining"),
    )
}

pub fn check_github_token(settings: &AppSettings, token: &str) -> TokenCheckResult {
    let t = token.trim();
    let mut s = settings.clone();
    s.github_token = Some(t.to_string());
    let client = HttpClient::new(&s);
    let headers = [
        ("Accept".to_string(), "application/vnd.github+json".to_string()),
        ("User-Agent".to_string(), "AILancher-Rust".to_string()),
    ];
    let mut extra = headers.to_vec();
    if !t.is_empty() {
        extra.push(("Authorization".into(), format!("Bearer {t}")));
    }
    let mut login = String::new();
    let mut display_name = String::new();
    if !t.is_empty() {
        // 先取账号信息（失败不阻断额度检查；权限不足的细粒度 Token 仍可只显示额度）。
        if let Ok(u) = client.github("https://api.github.com/user", "application/vnd.github+json", 15_000) {
            if u.ok() {
                if let Ok(uv) = serde_json::from_str::<Value>(&u.text()) {
                    login = uv.get("login").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
                    display_name = uv.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
                }
            }
        }
    }
    let res = client.request("GET", "https://api.github.com/rate_limit", 15_000, &extra, None);
    let has_token = !t.is_empty();
    match res {
        Err(e) => TokenCheckResult { ok: false, has_token, message: crate::tf!("无法连接 GitHub：{e}"), ..Default::default() },
        Ok(r) if r.status == 401 => TokenCheckResult { ok: false, has_token, message: crate::i18n::tr("Token 无效或已过期（401），请重新生成后再粘贴").into(), ..Default::default() },
        Ok(r) if !r.ok() => TokenCheckResult { ok: false, has_token, message: crate::tf!("GitHub API 返回 {}", r.status), ..Default::default() },
        Ok(r) => {
            let v: Value = serde_json::from_str(&r.text()).unwrap_or(Value::Null);
            let (limit, remaining, reset, search_limit, search_remaining, graphql_limit, graphql_remaining) = parse_rate_resources(&v);
            let token_type = github_token_kind(t);
            let scopes = r.oauth_scopes.trim().to_string();
            if has_token && limit > 0 && limit <= 60 {
                return TokenCheckResult {
                    ok: false,
                    has_token,
                    limit,
                    remaining,
                    reset,
                    login,
                    display_name,
                    token_type,
                    scopes,
                    search_limit,
                    search_remaining,
                    graphql_limit,
                    graphql_remaining,
                    message: crate::i18n::tr("GitHub 仍按匿名身份返回 60 次/小时额度：Token 未被识别，请检查是否粘贴了完整字符串或已过期").into(),
                };
            }
            let text = if has_token {
                if login.is_empty() {
                    crate::i18n::tr("Token 有效").to_string()
                } else {
                    crate::tf!("Token 有效 · @{login}")
                }
            } else {
                crate::tf!("未填写 Token，当前匿名额度 {remaining}/{limit} 次/小时")
            };
            TokenCheckResult {
                ok: true,
                has_token,
                limit,
                remaining,
                reset,
                login,
                display_name,
                token_type,
                scopes,
                search_limit,
                search_remaining,
                graphql_limit,
                graphql_remaining,
                message: text,
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BasaltAiConfigResult {
    pub ok: bool,
    pub error: Option<String>,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub source: String,
    pub config_path: String,
    pub config_name: String,
}

fn read_basalt_pack_name(pack_path: &str) -> Option<String> {
    const HEADER_SIZE: u64 = 64;
    const ENTRY_SIZE: u64 = 128;
    const HEADER_BYTES: u64 = 64 * 1024;
    let mut f = fs::File::open(pack_path).ok()?;
    let len = f.metadata().ok()?.len();
    let take = HEADER_BYTES.min(len);
    if take < HEADER_SIZE + ENTRY_SIZE { return None; }
    let mut head = vec![0u8; take as usize];
    f.read_exact(&mut head).ok()?;
    if &head[0..8] != b"BASALTMF" { return None; }
    let section_count = u32::from_le_bytes(head[12..16].try_into().ok()?);
    let limit = section_count.min(((take - HEADER_SIZE) / ENTRY_SIZE) as u32);
    let mut meta_offset = 0u64;
    let mut meta_size = 0u64;
    for i in 0..limit {
        let at = (HEADER_SIZE + i as u64 * ENTRY_SIZE) as usize;
        let name_bytes = &head[at..at + 64];
        let nul = name_bytes.iter().position(|b| *b == 0).unwrap_or(64);
        if &name_bytes[..nul] != b"meta" { continue; }
        meta_offset = u64::from_le_bytes(head[at + 64..at + 72].try_into().ok()?);
        meta_size = u64::from_le_bytes(head[at + 72..at + 80].try_into().ok()?);
        break;
    }
    if meta_offset == 0 || meta_size == 0 { return None; }
    let mut buf = vec![0u8; meta_size.min(256 * 1024) as usize];
    f.seek(SeekFrom::Start(meta_offset)).ok()?;
    let n = f.read(&mut buf).ok()?;
    if n == 0 { return None; }
    let text = String::from_utf8_lossy(&buf[..n]);
    let m = Regex::new(r#""name"\s*:\s*"((?:[^"\\]|\\.)*)""#).unwrap().captures(&text)?;
    let val = m.get(1).unwrap().as_str().trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

fn read_basalt_config_model(config_path: &str) -> Option<String> {
    if config_path.trim().is_empty() || !Path::new(config_path).is_file() { return None; }
    let txt = fs::read_to_string(config_path).ok()?;
    let v: Value = serde_json::from_str(&txt).ok()?;
    let arr = v.get("models").and_then(|m| m.as_array())?;
    for m in arr {
        if !m.is_object() { continue; }
        if let Some(a) = m.get("alias").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(a.to_string());
        }
        if let Some(p) = m.get("model").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            let mut full = PathBuf::from(winutil::expand_env(&p.replace('/', "\\")));
            if !full.is_absolute() {
                let base = Path::new(config_path).parent().map(|d| d.to_path_buf()).unwrap_or_default();
                full = base.join(full);
            }
            if let Some(pn) = read_basalt_pack_name(&full.to_string_lossy()) {
                return Some(pn);
            }
            return full.file_stem().and_then(|s| s.to_str()).map(str::to_string);
        }
        break;
    }
    None
}

fn try_running_basalt_model(settings: &AppSettings, base_url: &str, api_key: &str) -> Option<String> {
    let client = HttpClient::new(settings);
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let r = client.request("GET", &url, 1500, &ai_headers(api_key), None).ok()?;
    if !r.ok() { return None; }
    let v: Value = serde_json::from_str(&r.text()).ok()?;
    let arr = v.get("data").and_then(|a| a.as_array())?;
    let mut best: Option<String> = None;
    let mut best_state = String::new();
    for it in arr {
        let name = it.get("id").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty())?;
        let state = it.get("status").and_then(|st| st.get("value")).and_then(|x| x.as_str()).unwrap_or("");
        if state == "failed" { continue; }
        if state == "loaded" { return Some(name.to_string()); }
        if best.is_none() || (best_state != "loading" && state == "loading") {
            best = Some(name.to_string());
            best_state = state.to_string();
        }
    }
    best
}

pub fn basalt_ai_config(settings: &AppSettings, defs: &[ServiceDef], ovs: &OverridesFile) -> BasaltAiConfigResult {
    let Some(def) = defs.iter().find(|d| d.id.eq_ignore_ascii_case("basalt")) else {
        return BasaltAiConfigResult { ok: false, error: Some(crate::i18n::tr("未检测到 Basalt 服务").into()), ..Default::default() };
    };
    let ov_key = ovs.services.keys().find(|k| k.eq_ignore_ascii_case(&def.id)).cloned();
    let ov = ov_key.as_ref().and_then(|k| ovs.service(k));
    let field_val = |key: &str| -> String {
        let f = def.fields.iter().find(|f| f.key.eq_ignore_ascii_case(key));
        let mut cur = f.and_then(|f| f.default.clone()).unwrap_or_default();
        if let Some(o) = ov {
            for (k, v) in &o.fields {
                if k.eq_ignore_ascii_case(key) {
                    if let Some(val) = v { cur = val.clone(); }
                }
            }
        }
        cur
    };
    let web = def.web.as_deref().unwrap_or("").trim();
    if web.is_empty() {
        return BasaltAiConfigResult { ok: false, error: Some(crate::i18n::tr("Basalt 服务未配置 Web 地址").into()), ..Default::default() };
    }
    let mut base_url = web.trim_end_matches('/').to_string();
    if !base_url.to_lowercase().ends_with("/v1") { base_url.push_str("/v1"); }
    let mut api_key = field_val("apiKey").trim().to_string();
    if api_key.is_empty() {
        let key_file = winutil::expand_env(field_val("apiKeyFile").trim());
        if !key_file.is_empty() && Path::new(&key_file).is_file() {
            if let Ok(lines) = fs::read_to_string(&key_file) {
                if let Some(first) = lines.lines().find(|l| !l.trim().is_empty()) {
                    api_key = first.trim().to_string();
                }
            }
        }
    }
    let config_path = winutil::expand_env(field_val("config").trim());
    let mut source = "running";
    let mut model = try_running_basalt_model(settings, &base_url, &api_key);
    if model.is_none() {
        source = "config";
        model = read_basalt_config_model(&config_path);
    }
    let config_name = if config_path.is_empty() { String::new() } else {
        Path::new(&config_path).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string()
    };
    BasaltAiConfigResult {
        ok: true,
        error: None,
        base_url,
        api_key,
        model: model.unwrap_or_default(),
        source: source.into(),
        config_path,
        config_name,
    }
}

/// 读取本机 Ollama 服务地址与已安装/已加载模型，用于设置页「从 Ollama 一键填入」。
/// Ollama 的 OpenAI 兼容接口基址是 `http://host:port/v1`，密钥可留空（占位 `ollama`）。
pub fn ollama_ai_config(settings: &AppSettings, defs: &[ServiceDef], ovs: &OverridesFile) -> BasaltAiConfigResult {
    let def = defs.iter().find(|d| d.id.eq_ignore_ascii_case("ollama") || d.schema.as_deref().map(|s| s.eq_ignore_ascii_case("ollama")).unwrap_or(false));
    let ov = def.and_then(|d| {
        let key = ovs.services.keys().find(|k| k.eq_ignore_ascii_case(&d.id)).cloned();
        key.as_ref().and_then(|k| ovs.service(k))
    });
    let mut base_root = def
        .and_then(|d| crate::web::effective_url(d, ov))
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
    base_root = base_root.trim_end_matches('/').to_string();
    if base_root.to_lowercase().ends_with("/v1") {
        base_root.truncate(base_root.len() - 3);
    }
    let base_url = format!("{base_root}/v1");
    let client = HttpClient::new(settings);
    let mut model = String::new();
    let mut source = "ollama-api";
    // 优先取已加载到显存的模型，其次取 /api/tags 里第一个已安装模型。
    let ps_url = format!("{base_root}/api/ps");
    if let Ok(r) = client.request("GET", &ps_url, 1500, &[], None) {
        if r.ok() {
            if let Ok(v) = serde_json::from_str::<Value>(&r.text()) {
                if let Some(m) = v.get("models").and_then(|a| a.as_array()).and_then(|a| a.first()) {
                    let name = m.get("name").or_else(|| m.get("model")).and_then(|x| x.as_str()).unwrap_or("").trim();
                    if !name.is_empty() {
                        model = name.to_string();
                        source = "ollama-running";
                    }
                }
            }
        }
    }
    if model.is_empty() {
        let tags_url = format!("{base_root}/api/tags");
        match client.request("GET", &tags_url, 1500, &[], None) {
            Ok(r) if r.ok() => {
                if let Ok(v) = serde_json::from_str::<Value>(&r.text()) {
                    if let Some(m) = v.get("models").and_then(|a| a.as_array()).and_then(|a| a.first()) {
                        let name = m.get("name").or_else(|| m.get("model")).and_then(|x| x.as_str()).unwrap_or("").trim();
                        if !name.is_empty() {
                            model = name.to_string();
                        }
                    }
                }
                if model.is_empty() {
                    source = "ollama-api-empty";
                }
            }
            _ => {
                source = "ollama-default";
            }
        }
    }
    BasaltAiConfigResult {
        ok: true,
        error: None,
        base_url,
        api_key: "ollama".into(),
        model,
        source: source.into(),
        config_path: String::new(),
        config_name: "Ollama".into(),
    }
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_kind_detects_common_prefixes() {
        assert_eq!(github_token_kind("ghp_abc"), "Classic PAT");
        assert_eq!(github_token_kind("github_pat_abc"), "Fine-grained PAT");
        assert_eq!(github_token_kind("gho_abc"), "OAuth Token");
        assert_eq!(github_token_kind("ghs_abc"), "GitHub App Token");
        assert_eq!(github_token_kind("ghu_abc"), "GitHub App User Token");
        assert_eq!(github_token_kind(""), "匿名访问");
        assert_eq!(github_token_kind("custom"), "未识别类型 Token");
    }

    #[test]
    fn rate_resources_parses_all_buckets() {
        let v: Value = serde_json::from_str(r#"{
            "resources": {
                "core": {"limit": 5000, "remaining": 4999, "reset": 1700000000},
                "search": {"limit": 30, "remaining": 29, "reset": 1700000001},
                "graphql": {"limit": 5000, "remaining": 4998, "reset": 1700000002}
            }
        }"#).unwrap();
        assert_eq!(parse_rate_resources(&v), (5000, 4999, 1700000000, 30, 29, 5000, 4998));
    }
}
