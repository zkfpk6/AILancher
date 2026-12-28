//! 独立下载 / 安装任务窗口：所有部署、服务更新、应用自更新统一在单独窗口中展示
//! 进度条、下载速度、剩余时间与命令 / 控制台详情，不再占用来之前的弹窗。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ail_core::task::TaskEvent;
use ail_core::updates::UpdateManager;
use arc_gpui::gpui_kit::{
    AnyElement, AppContext, Bounds, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, point, px, size,
};

use crate::shell::Root;
use crate::tokens::{self, Palette, RadiusExt};
use crate::widgets::{self, BtnKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskStatus {
    Running,
    Done,
    Failed,
}

#[derive(Clone, Default)]
pub struct TaskSnapshot {
    pub status: TaskStatus,
    pub stage: String,
    pub percent: Option<f32>,
    pub downloading: bool,
    pub downloaded: u64,
    pub total: u64,
    pub logs: Vec<String>,
    pub final_msg: String,
    pub error: Option<String>,
}

impl Default for TaskStatus {
    fn default() -> Self {
        TaskStatus::Running
    }
}

struct TaskState {
    status: TaskStatus,
    stage: String,
    percent: Option<f32>,
    downloading: bool,
    downloaded: u64,
    total: u64,
    logs: Vec<String>,
    final_msg: String,
    error: Option<String>,
}

/// 部署 / 自更新任务与后台线程、下载窗口共享的状态。
#[derive(Clone)]
pub struct TaskHandle {
    inner: Arc<Mutex<TaskState>>,
}

impl TaskHandle {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(TaskState {
                status: TaskStatus::Running,
                stage: ail_core::i18n::tr("准备任务…").into(),
                percent: Some(0.0),
                downloading: false,
                downloaded: 0,
                total: 0,
                logs: Vec::new(),
                final_msg: String::new(),
                error: None,
            })),
        }
    }

    fn push_log(state: &mut TaskState, line: &str) {
        let text = line.trim_end_matches(['\r', '\n']);
        if text.trim().is_empty() {
            return;
        }
        if state.logs.len() >= 2000 {
            state.logs.drain(..500);
        }
        state.logs.push(text.to_string());
    }

    pub fn stage(&self, text: impl Into<String>, percent: Option<f32>) {
        let text = text.into();
        let mut g = self.inner.lock().unwrap();
        if g.stage != text {
            let marker = format!("── {text} ──");
            Self::push_log(&mut g, &marker);
        }
        g.stage = text;
        g.percent = percent;
        g.downloading = false;
        if percent.is_none() {
            g.downloaded = 0;
            g.total = 0;
        }
    }

    pub fn progress(&self, done: u64, total: Option<u64>) {
        let mut g = self.inner.lock().unwrap();
        g.downloading = true;
        g.downloaded = done;
        if let Some(t) = total.filter(|t| *t > 0) {
            g.total = t;
            g.percent = Some((done as f32 / t as f32 * 100.0).clamp(0.0, 100.0));
        } else if g.total > 0 && done > g.total {
            g.total = done;
        }
    }

    pub fn log(&self, line: impl Into<String>) {
        let line = line.into();
        let mut g = self.inner.lock().unwrap();
        Self::push_log(&mut g, &line);
    }

    pub fn apply_event(&self, ev: TaskEvent) {
        match ev {
            TaskEvent::Stage { text, percent } => self.stage(text, percent),
            TaskEvent::Progress { done, total } => self.progress(done, total),
            TaskEvent::Log(line) => self.log(line),
        }
    }

    pub fn finish(&self, ok: bool, msg: impl Into<String>) {
        let msg = msg.into();
        let mut g = self.inner.lock().unwrap();
        g.downloading = false;
        g.status = if ok { TaskStatus::Done } else { TaskStatus::Failed };
        g.stage = if ok {
            ail_core::i18n::tr("已完成").into()
        } else {
            ail_core::i18n::tr("任务失败").into()
        };
        if ok {
            g.percent = Some(100.0);
        }
        if !msg.trim().is_empty() {
            Self::push_log(&mut g, &msg);
        }
        g.final_msg = if ok { msg.clone() } else { String::new() };
        g.error = if ok { None } else { Some(msg) };
    }

    fn snapshot(&self) -> TaskSnapshot {
        let g = self.inner.lock().unwrap();
        TaskSnapshot {
            status: g.status,
            stage: g.stage.clone(),
            percent: g.percent,
            downloading: g.downloading,
            downloaded: g.downloaded,
            total: g.total,
            logs: g.logs.clone(),
            final_msg: g.final_msg.clone(),
            error: g.error.clone(),
        }
    }
}

/// 下载窗口的数据来源：部署 / 自更新用共享 TaskHandle，服务更新直接轮询 UpdateManager 的进度与日志。
#[derive(Clone)]
pub enum DownloadSource {
    Task(TaskHandle),
    ServiceUpdate {
        mgr: Arc<UpdateManager>,
        id: String,
    },
}

impl DownloadSource {
    fn snapshot(&self) -> TaskSnapshot {
        match self {
            DownloadSource::Task(t) => t.snapshot(),
            DownloadSource::ServiceUpdate { mgr, id } => {
                let Some(p) = mgr.progress(id) else {
                    return TaskSnapshot {
                        status: TaskStatus::Running,
                        stage: ail_core::i18n::tr("准备安装…").into(),
                        percent: Some(0.0),
                        ..Default::default()
                    };
                };
                let status = match p.phase.as_str() {
                    "done" => TaskStatus::Done,
                    "error" => TaskStatus::Failed,
                    _ => TaskStatus::Running,
                };
                let percent = match status {
                    TaskStatus::Done => Some(100.0),
                    TaskStatus::Failed => None,
                    TaskStatus::Running => {
                        if p.percent >= 0 {
                            Some(p.percent as f32)
                        } else {
                            None
                        }
                    }
                };
                TaskSnapshot {
                    status,
                    stage: if p.message.trim().is_empty() {
                        ail_core::i18n::tr("准备安装…").into()
                    } else {
                        p.message.clone()
                    },
                    percent,
                    downloading: p.phase == "download",
                    downloaded: p.downloaded,
                    total: p.total,
                    logs: p.logs,
                    final_msg: if status == TaskStatus::Done { p.message.clone() } else { String::new() },
                    error: if status == TaskStatus::Failed { Some(p.message) } else { None },
                }
            }
        }
    }

    fn is_running(&self) -> bool {
        match self {
            DownloadSource::Task(t) => {
                t.inner.lock().map(|g| g.status == TaskStatus::Running).unwrap_or(false)
            }
            DownloadSource::ServiceUpdate { mgr, id } => mgr
                .progress(id)
                .map(|p| p.phase != "done" && p.phase != "error")
                .unwrap_or(true),
        }
    }
}

pub struct DownloadWindowView {
    title: String,
    subtitle: String,
    source: DownloadSource,
    pal: Palette,
    snap: TaskSnapshot,
    speed_bps: f64,
    prev_bytes: u64,
    prev_at: Instant,
}

impl DownloadWindowView {
    fn new(
        title: String,
        subtitle: String,
        source: DownloadSource,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> Self {
        let snap = source.snapshot();
        let view = Self {
            title,
            subtitle,
            source,
            pal,
            snap,
            speed_bps: 0.0,
            prev_bytes: 0,
            prev_at: Instant::now(),
        };
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(90)).await;
            let keep_going = match this.update(cx, |v, cx| v.refresh(cx)) {
                Ok(v) => v,
                Err(_) => break,
            };
            if !keep_going {
                break;
            }
        })
        .detach();
        view
    }

    fn refresh(&mut self, cx: &mut Context<Self>) -> bool {
        let snap = self.source.snapshot();
        let now = Instant::now();
        let dt = now.duration_since(self.prev_at).as_secs_f64().max(0.05);
        if snap.status == TaskStatus::Running && snap.downloading {
            if snap.downloaded > self.prev_bytes {
                let inst = (snap.downloaded - self.prev_bytes) as f64 / dt;
                self.speed_bps = if self.speed_bps <= 0.0 {
                    inst
                } else {
                    self.speed_bps * 0.6 + inst * 0.4
                };
            } else if snap.downloaded == 0 {
                self.speed_bps = 0.0;
            } else {
                self.speed_bps *= 0.7;
            }
        } else {
            self.speed_bps = 0.0;
        }
        self.prev_bytes = snap.downloaded;
        self.prev_at = now;
        let running = snap.status == TaskStatus::Running;
        self.snap = snap;
        cx.notify();
        running
    }
}

fn fmt_speed(bps: f64) -> String {
    let v = bps.max(0.0);
    if v >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} GB/s", v / (1024.0 * 1024.0 * 1024.0))
    } else if v >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", v / (1024.0 * 1024.0))
    } else if v >= 1024.0 {
        format!("{:.0} KB/s", v / 1024.0)
    } else {
        format!("{:.0} B/s", v)
    }
}

fn fmt_eta(secs: u64) -> String {
    if secs >= 60 {
        ail_core::tf!("剩余约 {} 分 {} 秒", secs / 60, secs % 60)
    } else {
        ail_core::tf!("剩余约 {} 秒", secs.max(1))
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if let Some('[') = chars.peek().copied() {
                chars.next();
                while let Some(c) = chars.next() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

impl Render for DownloadWindowView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.pal;
        let snap = &self.snap;
        let running = snap.status == TaskStatus::Running;

        let (status_text, status_fg, status_bg) = match snap.status {
            TaskStatus::Running => (
                ail_core::i18n::tr("进行中").to_string(),
                pal.warn,
                tokens::alpha(pal.warn, 0.14),
            ),
            TaskStatus::Done => (
                ail_core::i18n::tr("已完成").to_string(),
                pal.ok,
                tokens::alpha(pal.ok, 0.14),
            ),
            TaskStatus::Failed => (
                ail_core::i18n::tr("失败").to_string(),
                pal.err,
                tokens::alpha(pal.err, 0.14),
            ),
        };

        let head = div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.on_surface_dim)
                            .child(ail_core::i18n::tr("下载与安装")),
                    )
                    .child(
                        div()
                            .text_size(px(21.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.on_surface)
                            .truncate()
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(pal.on_surface_dim)
                            .truncate()
                            .child(self.subtitle.clone()),
                    ),
            )
            .child(
                div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .radius(tokens::R_FULL)
                    .bg(status_bg)
                    .text_color(status_fg)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_none()
                    .child(status_text),
            );

        let stage = if snap.stage.trim().is_empty() {
            ail_core::i18n::tr("准备中…").to_string()
        } else {
            snap.stage.clone()
        };
        let (bar_pct, pct_text): (f32, String) = match snap.percent {
            Some(p) => {
                let c = p.clamp(0.0, 100.0);
                (c, format!("{c:.0}%"))
            }
            None => {
                if running {
                    let ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as f64)
                        .unwrap_or(0.0);
                    let t = ((ms % 1400.0) / 1400.0) as f32;
                    let tri = 10.0 + if t <= 0.5 { t * 2.0 } else { (1.0 - t) * 2.0 } * 78.0;
                    (tri, String::new())
                } else {
                    (0.0, String::new())
                }
            }
        };
        let bar_color = match snap.status {
            TaskStatus::Running => pal.p,
            TaskStatus::Done => pal.ok,
            TaskStatus::Failed => pal.err,
        };

        let mut meta_parts: Vec<String> = Vec::new();
        if snap.downloading || snap.status == TaskStatus::Done {
            if snap.total > 0 {
                meta_parts.push(ail_core::tf!(
                    "已下载 {} / {}",
                    crate::fmt_bytes(snap.downloaded),
                    crate::fmt_bytes(snap.total)
                ));
            } else if snap.downloaded > 0 {
                meta_parts.push(ail_core::tf!("已下载 {}", crate::fmt_bytes(snap.downloaded)));
            }
        }
        if snap.downloading && self.speed_bps > 0.5 {
            meta_parts.push(ail_core::tf!("下载速度 {}", fmt_speed(self.speed_bps)));
            if snap.total > snap.downloaded && snap.downloaded > 0 {
                let rem = ((snap.total - snap.downloaded) as f64 / self.speed_bps).ceil().max(1.0) as u64;
                meta_parts.push(fmt_eta(rem));
            }
        }
        if meta_parts.is_empty() && running {
            meta_parts.push(ail_core::i18n::tr("正在执行，请稍候…").into());
        }

        let mut progress_card = div()
            .w_full()
            .p(px(16.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.on_surface)
                            .truncate()
                            .child(stage),
                    )
                    .child(
                        div()
                            .font_family(tokens::MONO)
                            .text_size(px(12.5))
                            .text_color(bar_color)
                            .flex_none()
                            .child(pct_text),
                    ),
            )
            .child(widgets::FlexBar::render(pal.surface_3, bar_pct as f64, bar_color, 10.0, 99.0));
        if !meta_parts.is_empty() {
            progress_card = progress_card.child(
                div()
                    .w_full()
                    .text_size(px(11.5))
                    .line_height(px(17.0))
                    .text_color(pal.on_surface_dim)
                    .child(meta_parts.join(" · ")),
            );
        }

        let result_box: Option<AnyElement> = if let Some(err) = &snap.error {
            Some(
                div()
                    .w_full()
                    .p(px(12.0))
                    .radius(tokens::R_M)
                    .bg(tokens::alpha(pal.err, 0.10))
                    .border_1()
                    .border_color(tokens::mix(pal.err, pal.surface, 40.0))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(pal.err)
                    .whitespace_normal()
                    .child(err.clone())
                    .into_any_element(),
            )
        } else if snap.status == TaskStatus::Done && !snap.final_msg.trim().is_empty() {
            Some(
                div()
                    .w_full()
                    .p(px(12.0))
                    .radius(tokens::R_M)
                    .bg(tokens::alpha(pal.ok, 0.10))
                    .border_1()
                    .border_color(tokens::mix(pal.ok, pal.surface, 40.0))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(pal.ok)
                    .whitespace_normal()
                    .child(snap.final_msg.clone())
                    .into_any_element(),
            )
        } else {
            None
        };

        let logs = &snap.logs;
        let max_lines = 300usize;
        let start = logs.len().saturating_sub(max_lines);
        let mut logbody = div()
            .id("dl-log")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(12.0));
        if logs.is_empty() {
            logbody = logbody.child(
                div()
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_dim)
                    .child(ail_core::i18n::tr("等待命令输出…")),
            );
        } else {
            for line in &logs[start..] {
                let text = strip_ansi(line);
                let trimmed = text.trim_start();
                let color = if trimmed.starts_with("$ ") {
                    pal.p
                } else if trimmed.starts_with("──") {
                    pal.on_surface_dim
                } else if text.contains("失败")
                    || text.contains("错误")
                    || text.contains("Error")
                    || text.contains("error")
                {
                    pal.err
                } else {
                    pal.on_surface_var
                };
                logbody = logbody.child(
                    div()
                        .flex_none()
                        .w_full()
                        .min_w(px(0.0))
                        .font_family(tokens::MONO)
                        .text_size(px(11.5))
                        .line_height(px(18.0))
                        .text_color(color)
                        .whitespace_normal()
                        .child(text),
                );
            }
        }
        let logwrap = div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .radius(tokens::R_M)
            .bg(pal.log_bg)
            .border_1()
            .border_color(pal.outline_var)
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(pal.outline_var)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.on_surface)
                            .child(ail_core::i18n::tr("命令与输出详情")),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(pal.on_surface_dim)
                            .child(if logs.len() > max_lines {
                                ail_core::tf!("共 {} 行，显示最近 {} 行", logs.len(), max_lines)
                            } else {
                                ail_core::tf!("{} 行", logs.len())
                            }),
                    ),
            )
            .child(logbody);

        let footer_note = if running {
            ail_core::i18n::tr("任务进行中，完成后才能关闭此窗口").to_string()
        } else if let DownloadSource::ServiceUpdate { .. } = self.source {
            ail_core::i18n::tr("安装任务已结束，可关闭此窗口").to_string()
        } else {
            ail_core::i18n::tr("任务已结束，可关闭此窗口").to_string()
        };
        let mut buttons: Vec<AnyElement> = Vec::new();
        if running {
            if let DownloadSource::ServiceUpdate { mgr, .. } = &self.source {
                let mgr = mgr.clone();
                buttons.push(
                    widgets::btn_id(
                        &pal,
                        "dl-cancel",
                        BtnKind::Outlined,
                        Some("close"),
                        ail_core::i18n::tr("取消下载/安装"),
                        false,
                        true,
                        move |_ev, _w, _cx| {
                            mgr.cancel_install();
                        },
                    )
                    .into_any_element(),
                );
            }
        }
        buttons.push(
            widgets::btn_id(
                &pal,
                "dl-close-btn",
                BtnKind::Filled,
                None,
                if running {
                    ail_core::i18n::tr("任务进行中…")
                } else {
                    ail_core::i18n::tr("关闭窗口")
                },
                false,
                !running,
                move |_ev, window, _cx| {
                    window.remove_window();
                },
            )
            .into_any_element(),
        );
        let footer = div()
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_dim)
                    .child(footer_note),
            )
            .child(div().flex().items_center().gap(px(10.0)).children(buttons));

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(22.0))
            .bg(pal.bg)
            .font_family(tokens::FONT)
            .text_size(px(14.0))
            .text_color(pal.on_surface)
            .child(head)
            .child(progress_card);
        if let Some(box_el) = result_box {
            root = root.child(box_el);
        }
        root.child(logwrap).child(footer)
    }
}

#[cfg(windows)]
fn move_window_offscreen(hwnd: isize) {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowPos(
            hwnd: *mut c_void,
            insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    if hwnd != 0 {
        unsafe {
            SetWindowPos(
                hwnd as *mut c_void,
                std::ptr::null_mut(),
                -10000,
                -10000,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

impl Root {
    /// 打开一个独立的下载 / 安装任务窗口，并确保旧弹窗不再承载进度与命令详情。
    pub fn open_download_window(
        &mut self,
        title: String,
        subtitle: String,
        source: DownloadSource,
        cx: &mut Context<Self>,
    ) {
        let pal = self.palette();
        let win_title = format!("AILancher - {}", ail_core::i18n::tr("下载与安装"));
        let offscreen = std::env::var("AIL_DOWNLOAD_OFFSCREEN")
            .map(|v| v == "1")
            .unwrap_or(false);
        let bounds = if offscreen {
            WindowBounds::Windowed(Bounds {
                origin: point(px(-10000.0), px(-10000.0)),
                size: size(px(860.0), px(620.0)),
            })
        } else {
            WindowBounds::centered(None, size(px(860.0), px(620.0)), cx)
        };
        let options = WindowOptions {
            window_bounds: Some(bounds),
            window_min_size: Some(size(px(680.0), px(460.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(win_title.clone().into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            is_resizable: true,
            is_minimizable: true,
            focus: !offscreen,
            show: true,
            ..Default::default()
        };
        let source_close = source.clone();
        let title_c = title;
        let subtitle_c = subtitle;
        let source_c = source;
        let win_title_c = win_title;
        let res = cx.open_window(options, move |window, cx| {
            window.set_window_title(&win_title_c);
            if let Ok(h) = raw_window_handle::HasWindowHandle::window_handle(window) {
                if let raw_window_handle::RawWindowHandle::Win32(wh) = h.as_raw() {
                    crate::tray::apply_window_icon(wh.hwnd.get());
                    if offscreen {
                        move_window_offscreen(wh.hwnd.get());
                    }
                }
            }
            let close_source = source_close.clone();
            window.on_window_should_close(cx, move |_w, _cx| !close_source.is_running());
            cx.new(|cx| {
                DownloadWindowView::new(title_c, subtitle_c, source_c, pal, cx)
            })
        });
        if let Err(e) = res {
            self.toast(
                ail_core::tf!("打开下载窗口失败：{e}"),
                crate::shell::ToastLevel::Error,
                cx,
            );
        }
    }
}