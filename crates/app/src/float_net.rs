//! 桌面流量悬浮窗（置顶无边框圆角、按住拖动、双击切到主窗口、三布局主题）。
//!
//! 设计要点：
//! - 拖动与双击在 Win32 窗口子类（WndProc）层实现：GPUI 窗口类未带 CS_DBLCLKS 且非激活悬浮窗
//!   下 `SetCapture` 后 `on_click` 连击判定不可靠；Win32 子类直接用光标屏幕坐标 + 真实鼠标
//!   抬起时间判定，鼠标移出窗口外继续移动也不会中断拖动，双击必达。
//! - 右键：悬浮窗自身完全不处理右键（无菜单、无尺寸变化、不弹任何东西）；关闭/开关悬浮窗走
//!   设置开关或托盘图标右键菜单。
//! - 圆角裁剪：不再用 `SetWindowRgn(CreateRoundRectRgn)` 硬裁剪（会产生阶梯毛刺），改为
//!   透明窗口 + GPUI 抗锯齿圆角绘制，并在 WM_NCHITTEST 按圆角命中区域让四角透明像素穿透；
//!   DWM 关闭系统自动圆角，避免叠加第二层圆角。
//! - 布局主题：`default`（圆角曲线卡片）、`huorong`（1:1 经典小黑块/白块 + 金/绿字，跟随明暗模式）、
//!   `custom`（自定义背景/不透明度/颜色/字号/圆角/尺寸/布局）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

use ail_core::monitor::ProcSnap;
use arc_gpui::gpui_kit::{
    div, point, prelude::*, px, size, AppContext, Bounds, Context, FontWeight, Hsla,
    InteractiveElement, IntoElement, Render, StatefulInteractiveElement, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, SetWindowRgn, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetCapture, ReleaseCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsZoomed,
    PostMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_STYLE,
    GWLP_WNDPROC,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_CAPTURECHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETTINGCHANGE, WNDPROC, WS_CAPTION,
};

use crate::shell::Root;
use crate::tokens;
use crate::tray;

const DEF_W: f32 = 184.0;
const DEF_H: f32 = 74.0;
const DEF_RADIUS: f32 = 12.0;

/// 当前悬浮窗圆角半径（物理像素），供 WM_NCHITTEST 在透明圆角外返回 HTTRANSPARENT。
static FLOAT_CORNER_RADIUS_PX: AtomicI32 = AtomicI32::new(-1);

pub(crate) static FLOAT_UI_STEP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[derive(Clone, Copy)]
pub struct SharedRate {
    pub up: f64,
    pub down: f64,
    pub down_hist: [f64; 30],
}

impl Default for SharedRate {
    fn default() -> Self {
        Self { up: 0.0, down: 0.0, down_hist: [0.0; 30] }
    }
}

// ---------------------------------------------------------------------------
// Win32 窗口子类：原生级拖动 + 双击判定
// ---------------------------------------------------------------------------

struct DragTracker {
    hwnd: isize,
    prev_proc: WNDPROC,
    active: bool,
    moved: bool,
    start_cursor: (i32, i32),
    start_win: (i32, i32),
    scale: f64,
    last_up: Option<Instant>,
    last_up_cursor: (i32, i32),
    pending_open_main: bool,
    pending_saved_pos: Option<(f64, f64)>,
}

static TRACKER: std::sync::OnceLock<std::sync::Mutex<DragTracker>> = std::sync::OnceLock::new();

fn tracker() -> &'static std::sync::Mutex<DragTracker> {
    TRACKER.get_or_init(|| {
        std::sync::Mutex::new(DragTracker {
            hwnd: 0,
            prev_proc: None,
            active: false,
            moved: false,
            start_cursor: (0, 0),
            start_win: (0, 0),
            scale: 1.0,
            last_up: None,
            last_up_cursor: (0, 0),
            pending_open_main: false,
            pending_saved_pos: None,
        })
    })
}

unsafe fn cursor_pos() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    let _ = GetCursorPos(&mut p);
    (p.x, p.y)
}

unsafe fn window_pos(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    let _ = GetWindowRect(hwnd, &mut r);
    (r.left, r.top)
}

unsafe fn cursor_from_lparam(hwnd: HWND, lparam: LPARAM) -> (i32, i32) {
    let v = lparam.0 as i32;
    let x = (v & 0xFFFF) as i16 as i32;
    let y = ((v >> 16) & 0xFFFF) as i16 as i32;
    let mut p = POINT { x, y };
    let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p);
    (p.x, p.y)
}

fn dbg_log(msg: &str) {
    if let Ok(p) = std::env::var("AIL_FLOAT_DEBUG") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", msg);
        }
    }
}

unsafe fn handle_down(hwnd: HWND, lparam: LPARAM) {
    let cur = cursor_from_lparam(hwnd, lparam);
    let win = window_pos(hwnd);
    // 悬停详情窗弹出时按住悬浮窗：立即隐藏详情窗并请求关闭，避免遮挡/抢走拖动。
    let hover = HOVER_HWND.load(AtomicOrdering::SeqCst);
    if hover != 0 {
        HOVER_HIDE_REQ.store(true, AtomicOrdering::SeqCst);
        let _ = ShowWindow(HWND(hover as *mut std::ffi::c_void), SW_HIDE);
    }
    if let Ok(mut g) = tracker().lock() {
        g.hwnd = hwnd.0 as isize;
        g.active = true;
        g.moved = false;
        g.start_cursor = cur;
        g.start_win = win;
    }
    dbg_log(&format!("down cursor={:?} win={:?}", cur, win));
    SetCapture(hwnd);
}

unsafe fn handle_move(hwnd: HWND, lparam: LPARAM) {
    let cur = cursor_from_lparam(hwnd, lparam);
    // 注意：绝不能在持有 tracker() 锁期间调用 SetWindowPos —— SetWindowPos 会同步重入
    // wnd_proc 的 WM_WINDOWPOSCHANGING 等分支并再次 tracker().lock() 造成同线程死锁。
    let target = {
        if let Ok(mut g) = tracker().lock() {
            if !g.active {
                None
            } else {
                let dx = cur.0 - g.start_cursor.0;
                let dy = cur.1 - g.start_cursor.1;
                if dx.abs() > 3 || dy.abs() > 3 {
                    g.moved = true;
                }
                if g.moved {
                    Some((dx, dy, g.start_win.0 + dx, g.start_win.1 + dy))
                } else {
                    None
                }
            }
        } else {
            None
        }
    };
    if let Some((dx, dy, nx, ny)) = target {
        let r = SetWindowPos(
            hwnd,
            None,
            nx,
            ny,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        dbg_log(&format!("move dx={} dy={} to=({},{}) ok={}", dx, dy, nx, ny, r.is_ok()));
    }
}

unsafe fn finish_drag(hwnd: HWND, cur: (i32, i32), count_click: bool) {
    let win = window_pos(hwnd);
    let scale = {
        if let Ok(mut g) = tracker().lock() {
            if !g.active {
                return;
            }
            g.active = false;
            g.scale
        } else {
            return;
        }
    };
    let _ = ReleaseCapture();
    if let Ok(mut g) = tracker().lock() {
        if g.moved && count_click {
            // 拖动结束：保存逻辑坐标，不计入双击
            g.pending_saved_pos = Some((win.0 as f64 / scale, win.1 as f64 / scale));
            g.last_up = None;
            dbg_log(&format!("drag end save pos=({},{})", win.0, win.1));
            return;
        }
        if !count_click || g.moved {
            g.last_up = None;
            return;
        }
        // 非拖动点击：450ms 内第二次点击且光标移动 <8px 视为双击
        let is_double = g
            .last_up
            .map(|t| {
                t.elapsed() <= Duration::from_millis(450)
                    && (cur.0 - g.last_up_cursor.0).abs() <= 8
                    && (cur.1 - g.last_up_cursor.1).abs() <= 8
            })
            .unwrap_or(false);
        dbg_log(&format!("up is_double={}", is_double));
        if is_double {
            g.last_up = None;
            g.pending_open_main = true;
        } else {
            g.last_up = Some(Instant::now());
            g.last_up_cursor = cur;
        }
    }
}

unsafe extern "system" fn float_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN | windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDBLCLK => {
            handle_down(hwnd, lparam);
            // 吞掉左键消息，不让 GPUI 原始过程改动鼠标捕获或自算 click_count
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            handle_move(hwnd, lparam);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let cur = cursor_from_lparam(hwnd, lparam);
            finish_drag(hwnd, cur, true);
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            finish_drag(hwnd, cursor_pos(), false);
            return LRESULT(0);
        }
        windows::Win32::UI::WindowsAndMessaging::WM_NCHITTEST => {
            // 窗口为逐像素透明无边框窗口：矩形内但落在圆角外的透明区域返回 HTTRANSPARENT 穿透，
            // 其余区域强制 HTCLIENT，防止窄窗边框命中计算或非客户区吞掉左键拖动。
            let v = lparam.0 as i32;
            let mut p = POINT {
                x: (v & 0xFFFF) as i16 as i32,
                y: ((v >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p);
            let mut cr = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut cr);
            let rad = FLOAT_CORNER_RADIUS_PX.load(AtomicOrdering::Relaxed).max(0);
            if rad > 0 && !point_inside_round_rect(p.x, p.y, cr.right, cr.bottom, rad) {
                return LRESULT(-1); // HTTRANSPARENT
            }
            return LRESULT(1); // HTCLIENT
        }
        _ => {}
    }
    let prev = tracker().lock().ok().map(|g| g.prev_proc).unwrap_or(None);
    if let Some(p) = prev {
        CallWindowProcW(Some(p), hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn install_float_subclass(hwnd: isize, scale: f32) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as *mut std::ffi::c_void);
        if IsWindow(Some(h)).0 == 0 {
            return;
        }
        if let Ok(mut g) = tracker().lock() {
            if g.hwnd == hwnd && g.prev_proc.is_some() {
                g.scale = scale as f64;
                return;
            }
        }
        let old_ptr = GetWindowLongPtrW(h, GWLP_WNDPROC);
        if old_ptr == 0 {
            return;
        }
        let new_ptr = SetWindowLongPtrW(h, GWLP_WNDPROC, float_wnd_proc as *const () as isize);
        if new_ptr == 0 {
            dbg_log("install subclass FAILED new_ptr=0");
            return;
        }
        dbg_log(&format!("subclass installed hwnd={} old={} new={}", hwnd, old_ptr, new_ptr));
        let prev_fn: WNDPROC = std::mem::transmute(old_ptr);
        if let Ok(mut g) = tracker().lock() {
            g.hwnd = hwnd;
            g.prev_proc = prev_fn;
            g.scale = scale as f64;
            g.active = false;
            g.moved = false;
            g.last_up = None;
        }
        // 触发一次重绘，刷新尺寸缓存
        let _ = PostMessageW(Some(h), WM_SETTINGCHANGE, WPARAM(1), LPARAM(0));
    }
}

// ---------------------------------------------------------------------------
// 悬停详情窗：透明阴影区域鼠标穿透
// ---------------------------------------------------------------------------

unsafe extern "system" fn hover_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_NCHITTEST {
        let v = lparam.0 as i32;
        let x = (v & 0xFFFF) as i16 as i32;
        let y = ((v >> 16) & 0xFFFF) as i16 as i32;
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() {
            let dpi = GetDpiForWindow(hwnd) as f32 / 96.0;
            let scale = if dpi.is_finite() && dpi >= 0.8 { dpi } else { 1.0 };
            let m = (HOVER_MARGIN * scale).round() as i32 + 1;
            let lx = x - r.left;
            let ly = y - r.top;
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            if lx >= m && lx < w - m && ly >= m && ly < h - m {
                return LRESULT(1); // HTCLIENT：卡片本体可点击 / 显示手型
            }
            return LRESULT(-1); // HTTRANSPARENT：透明阴影区穿透到下层悬浮窗
        }
    }
    let prev_ptr = HOVER_PREV_PROC.load(AtomicOrdering::SeqCst);
    if prev_ptr != 0 {
        let prev_opt: WNDPROC = std::mem::transmute(prev_ptr);
        return CallWindowProcW(prev_opt, hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn install_hover_subclass(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as *mut std::ffi::c_void);
        if IsWindow(Some(h)).0 == 0 {
            return;
        }
        if HOVER_SUBCLASS_HWND.load(AtomicOrdering::SeqCst) == hwnd {
            return;
        }
        let old_ptr = GetWindowLongPtrW(h, GWLP_WNDPROC);
        if old_ptr == 0 {
            return;
        }
        let new_ptr = SetWindowLongPtrW(h, GWLP_WNDPROC, hover_wnd_proc as *const () as isize);
        if new_ptr != 0 {
            HOVER_PREV_PROC.store(old_ptr, AtomicOrdering::SeqCst);
            HOVER_SUBCLASS_HWND.store(hwnd, AtomicOrdering::SeqCst);
        }
    }
}

// ---------------------------------------------------------------------------
// 窗口外观：尺寸、圆角硬裁剪、去边框
// ---------------------------------------------------------------------------

/// 返回 GPUI 逻辑尺寸（dp）。所有主题都使用逻辑像素，由 GPUI 按窗口 DPI 缩放；
/// 火绒主题 88×48dp 在 150% 屏上正好是 132×72 物理像素，与真实火绒 131×72@150% 一致。
pub fn base_size(theme: &str, custom: &ail_core::models::TrafficCustom, _scale: f32) -> (f32, f32) {
    match theme {
        "huorong" => (ail_core::models::huorong_spec::WIDTH as f32, ail_core::models::huorong_spec::HEIGHT as f32),
        "custom" => (custom.width as f32, custom.height as f32),
        _ => (DEF_W, DEF_H),
    }
}

/// 逻辑圆角（apply_round_region 内部再乘 scale 得物理像素半径）。
pub fn corner_radius(theme: &str, custom: &ail_core::models::TrafficCustom, _scale: f32) -> f32 {
    match theme {
        "huorong" => ail_core::models::huorong_spec::RADIUS as f32,
        "custom" => custom.radius as f32,
        _ => DEF_RADIUS,
    }
}

fn sys_scale() -> f32 {
    unsafe { (GetDpiForSystem() as f32 / 96.0).max(1.0) }
}

fn hex_hsla(s: &str, fallback: u32) -> Hsla {
    let t = s.trim().trim_start_matches('#');
    if t.len() == 6 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        if let Ok(v) = u32::from_str_radix(t, 16) {
            return tokens::c(v);
        }
    }
    tokens::c(fallback)
}

fn resize_client_hwnd(hwnd: isize, w_logical: f32, h_logical: f32) {
    unsafe {
        let h = HWND(hwnd as *mut std::ffi::c_void);
        let mut r = RECT::default();
        let mut cr = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        windows::Win32::UI::WindowsAndMessaging::GetClientRect(h, &mut cr).ok();
        let scale_x = if r.right - r.left > 0 { (r.right - r.left) as f32 / (cr.right - cr.left).max(1) as f32 } else { 1.0 };
        let _ = scale_x;
        // DPI 感知：客户区物理像素 = 逻辑尺寸 × 窗口 DPI 缩放
        let dpi = GetDpiForWindow(h);
        let scale = dpi as f32 / 96.0;
        let pw = (w_logical * scale).round() as i32;
        let ph = (h_logical * scale).round() as i32;
        let cw = cr.right - cr.left;
        let ch = cr.bottom - cr.top;
        // SetWindowPos 的 cx/cy 是外框尺寸；无边框剥净后外框 == 客户区，仍按边框差补偿保险
        let win_w = r.right - r.left;
        let win_h = r.bottom - r.top;
        let border_w = (win_w - cw).max(0);
        let border_h = (win_h - ch).max(0);
        let _ = SetWindowPos(
            h,
            None,
            0,
            0,
            pw + border_w,
            ph + border_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn GetDpiForSystem() -> u32;
}

fn point_inside_round_rect(x: i32, y: i32, w: i32, h: i32, radius: i32) -> bool {
    if x < 0 || y < 0 || x >= w || y >= h {
        return false;
    }
    let r = radius.min(w / 2).min(h / 2).max(0);
    if r <= 0 {
        return true;
    }
    let (cx, cy) = if x < r {
        (r, if y < r { r } else if y >= h - r { h - r } else { return true })
    } else if x >= w - r {
        (w - r, if y < r { r } else if y >= h - r { h - r } else { return true })
    } else {
        return true;
    };
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

fn apply_round_region(hwnd: isize, radius_logical: f32, scale: f32) {
    unsafe {
        let h = HWND(hwnd as *mut std::ffi::c_void);
        // DWM 不自动圆角（避免 Win11 在外层再叠 8px 圆角盖掉我们的绘制）
        let pref: u32 = 1; // DWMWCP_DONOTROUND
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const std::ffi::c_void,
            4,
        );
        // 清除任何历史硬裁剪区域：SetWindowRgn 的整数像素台阶是四角毛刺的根因；
        // 现在由透明窗口 + GPUI 抗锯齿圆角绘制，圆角外点击穿透交给 WM_NCHITTEST。
        // 仅半径变化/首次应用时清理一次，避免 400ms 轮询反复 SetWindowRgn 触发重绘。
        let rpx = if radius_logical <= 0.05 {
            0
        } else {
            (radius_logical * scale).round().clamp(1.0, 4096.0) as i32
        };
        // 悬停详情窗调用本函数（radius=0）时不能覆盖悬浮窗自身的命中圆角。
        if hwnd == FLOAT_HWND.load(AtomicOrdering::SeqCst)
            && FLOAT_CORNER_RADIUS_PX.swap(rpx, AtomicOrdering::Relaxed) != rpx
        {
            let _ = SetWindowRgn(h, None, true);
        }
    }
}

fn strip_frame(hwnd: isize) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{SetCapture, ReleaseCapture};
use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, GWL_STYLE, WS_CAPTION,
        WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
        WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_EX_WINDOWEDGE as EXWE,
    };
    unsafe {
        let h = HWND(hwnd as *mut std::ffi::c_void);
        if GetWindowLongPtrW(h, GWL_STYLE) == 0 && GetWindowLongPtrW(h, GWL_EXSTYLE) == 0 {
            return;
        }
        let mut style = GetWindowLongPtrW(h, GWL_STYLE);
        let drop_s = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
        style &= !(drop_s as isize);
        style |= WS_POPUP.0 as isize;
        SetWindowLongPtrW(h, GWL_STYLE, style);

        let mut ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let drop_e = WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0 | WS_EX_DLGMODALFRAME.0;
        ex &= !(drop_e as isize);
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex);
        let _ = EXWE;
        
        // SWP_FRAMECHANGED(0x20) + SWP_NOACTIVATE + SWP_NOMOVE + SWP_NOSIZE + SWP_NOZORDER
        let _ = SetWindowPos(
            h,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_FRAMECHANGED,
        );
        // 保持置顶（TOPMOST 不激活）
        let _ = SetWindowPos(
            h,
            Some(HWND((-1isize) as *mut std::ffi::c_void)),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        // wParam=1 触发 GPUI 重新计算 border_offset（非客户区边框归零）
        let _ = PostMessageW(Some(h), WM_SETTINGCHANGE, WPARAM(1), LPARAM(0));
    }
}

unsafe extern "system" fn enum_find_float_cb(h: HWND, l: LPARAM) -> windows::core::BOOL {
    let ctx = &mut *(l.0 as *mut Vec<isize>);
    let mut pid: u32 = 0;
    windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h, Some(&mut pid));
    if pid == std::process::id() && windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(h).0 != 0 {
        let ex = GetWindowLongPtrW(h, windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE) as u32;
        if ex & windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW.0 != 0 {
            let mut t = [0u16; 64];
            let n = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(h, &mut t);
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            // 悬停详情窗也是无标题工具窗（宽 288dp），用宽度把它与 88dp 的悬浮窗区分开。
            if n == 0 && (r.right - r.left) < 200 {
                ctx.push(h.0 as isize);
            }
        }
    }
    windows::core::BOOL(1)
}

static FLOAT_HWND: AtomicIsize = AtomicIsize::new(0);
static HOVER_HWND: AtomicIsize = AtomicIsize::new(0);
/// 悬停详情窗用 WndProc 子类处理 `WM_NCHITTEST`：
/// 窗口四周有 48dp 的透明阴影留白；这块区域必须返回 `HTTRANSPARENT` 穿透给下层悬浮窗，
/// 否则详情窗弹出时会盖住悬浮窗大半区域，导致按住悬浮窗无法拖动。
static HOVER_PREV_PROC: AtomicIsize = AtomicIsize::new(0);
static HOVER_SUBCLASS_HWND: AtomicIsize = AtomicIsize::new(0);
/// 在悬浮窗上按下左键时请求 UI 层立即关闭悬停详情窗。
static HOVER_HIDE_REQ: AtomicBool = AtomicBool::new(false);
/// 因前台全屏应用而临时隐藏悬浮窗；退出全屏后恢复。
static FLOAT_HIDDEN_FULLSCREEN: AtomicBool = AtomicBool::new(false);

/// 检测前台是否被其他进程的全屏窗口占据（无边框全屏游戏、播放器、浏览器全屏视频等）。
/// 普通最大化窗口带标题栏（WS_CAPTION）不算全屏，任务栏可见时也不会盖住整个显示器。
fn foreground_is_fullscreen() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || IsIconic(fg).as_bool() {
            return false;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls).max(0) as usize;
        let cls = String::from_utf16_lossy(&cls[..n.min(cls.len())]);
        if matches!(
            cls.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "SysShadow"
        ) {
            return false;
        }
        // 带系统标题栏的普通最大化窗口不算全屏（即使任务栏自动隐藏）；
        // 有标题栏但非最大化的无边框全屏窗口仍按全屏处理。
        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        if style & WS_CAPTION.0 != 0 && IsZoomed(fg).as_bool() {
            return false;
        }
        let mut wr = RECT::default();
        if GetWindowRect(fg, &mut wr).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        wr.left <= m.left + 1 && wr.top <= m.top + 1 && wr.right >= m.right - 1 && wr.bottom >= m.bottom - 1
    }
}

fn find_float_hwnd() -> isize {
    let mut list: Vec<isize> = Vec::new();
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::EnumWindows(
            Some(enum_find_float_cb),
            LPARAM(&mut list as *mut Vec<isize> as isize),
        );
    }
    list.into_iter().next().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 视图与渲染
// ---------------------------------------------------------------------------

pub struct NetFloatView {
    root: WeakEntity<Root>,
    shared: std::sync::Arc<std::sync::Mutex<SharedRate>>,
    pal: tokens::Palette,
    theme: String,
    custom: ail_core::models::TrafficCustom,
    menu_open: bool, // 恒 false，仅保留字段以最小侵入兼容外部引用
    up: f64,
    down: f64,
    down_hist: [f64; 30],
    cur_origin: (f32, f32),
    saved_origin: (f32, f32),
    hwnd: Option<isize>,
    frame_stripped: bool,
    region_sig: String,
    transparent_set: bool,
    scale_factor: f32,
    pub dragging: bool,
}

impl NetFloatView {
    pub fn new(
        root: WeakEntity<Root>,
        shared: std::sync::Arc<std::sync::Mutex<SharedRate>>,
        pal: tokens::Palette,
        theme: String,
        custom: ail_core::models::TrafficCustom,
        origin: (f32, f32),
        hwnd: Option<isize>,
    ) -> Self {
        Self {
            root,
            shared,
            pal,
            theme,
            custom,
            menu_open: false,
            up: 0.0,
            down: 0.0,
            down_hist: [0.0; 30],
            cur_origin: origin,
            saved_origin: origin,
            hwnd,
            frame_stripped: false,
            region_sig: String::new(),
            transparent_set: false,
            scale_factor: 1.0,
            dragging: false,
        }
    }

    fn open_main(&mut self, cx: &mut Context<Self>) {
        // 直接强制置前主窗口（可还原最小化、绕过 Windows 前台锁），不弹 toast 避免遮挡
        tray::show_main_window();
        cx.notify();
    }

    fn sync_runtime(&mut self, cx: &mut Context<Self>) {
        // 注意：此方法仅在异步定时器任务中执行（不在 render 中、不在 Root 借用内），可安全读 Root
        let mut notify = false;
        if let Some(root) = self.root.upgrade() {
            let (pal, theme, custom) = {
                let r = root.read(cx);
                (
                    r.palette(),
                    r.settings.traffic_theme.clone(),
                    r.settings.traffic_custom.sanitized(),
                )
            };
            if pal.dark != self.pal.dark || pal.bg != self.pal.bg {
                self.pal = pal;
                notify = true;
            }
            if self.theme != theme || self.custom.bg != custom.bg || self.custom.radius != custom.radius
                || self.custom.width != custom.width || self.custom.height != custom.height
                || self.custom.layout != custom.layout || self.custom.opacity != custom.opacity
                || self.custom.up != custom.up || self.custom.down != custom.down
                || (self.custom.font_size - custom.font_size).abs() > 0.01
                || (self.custom.text != custom.text) || self.custom.show_bars != custom.show_bars
            {
                self.theme = theme;
                self.custom = custom;
                notify = true;
            }
        }

        let hwnd = self.hwnd.filter(|h| unsafe { IsWindow(Some(HWND(*h as *mut std::ffi::c_void))).0 != 0 })
            .unwrap_or_else(find_float_hwnd);
        if hwnd != 0 {
            self.hwnd = Some(hwnd);
            FLOAT_HWND.store(hwnd, AtomicOrdering::SeqCst);
            tray::set_float_hwnd(hwnd);
            let real_dpi_s = unsafe { GetDpiForWindow(HWND(hwnd as *mut std::ffi::c_void)) } as f32 / 96.0;
            let real_s = if real_dpi_s.is_finite() && real_dpi_s >= 0.8 { real_dpi_s } else { sys_scale() };
            if (self.scale_factor - real_s).abs() > 0.01 {
                self.scale_factor = real_s;
                notify = true;
            }
            if !self.frame_stripped {
                strip_frame(hwnd);
                install_float_subclass(hwnd, self.scale_factor);
                self.frame_stripped = true;
            }
            // 首次剥边框后 border_offset 归零，再校准一次客户区尺寸与圆角区域
            let (want_w, want_h) = base_size(&self.theme, &self.custom, self.scale_factor);
            let radius = corner_radius(&self.theme, &self.custom, self.scale_factor);
            let sig = format!("{:.1}x{:.1}@{:.2}r{:.2}", want_w, want_h, self.scale_factor, radius);
            if self.region_sig != sig || self.client_mismatch(hwnd, want_w, want_h) {
                resize_client_hwnd(hwnd, want_w, want_h);
                apply_round_region(hwnd, radius, self.scale_factor);
                self.region_sig = sig;
            } else if self.theme == "custom" && self.custom.radius > 0.05 {
                // 自定义圆角拖动尺寸或主题微调后也保持区域同步
                apply_round_region(hwnd, radius, self.scale_factor);
            }
        }

        // 消费子类投递的双击唤起与拖动落盘事件
        let (open_main, saved_pos) = if let Ok(mut g) = tracker().lock() {
            let o = g.pending_open_main;
            g.pending_open_main = false;
            let p = g.pending_saved_pos.take();
            (o, p)
        } else {
            (false, None)
        };
        if open_main {
            self.open_main(cx);
        }
        if let Some((lx, ly)) = saved_pos {
            self.cur_origin = (lx as f32, ly as f32);
            self.saved_origin = self.cur_origin;
            if let Some(root) = self.root.upgrade() {
                root.update(cx, |r, _cx| {
                    r.settings.traffic_x = Some(lx);
                    r.settings.traffic_y = Some(ly);
                    r.settings_draft.traffic_x = Some(lx);
                    r.settings_draft.traffic_y = Some(ly);
                    r.store.save_settings(&r.settings);
                });
            }
            notify = true;
        }

        // 速率和曲线（假数据开关仅供沙盒自动化截图稳定复现）
        let fake = std::env::var("AIL_FLOAT_FAKE_RATE").map(|v| v == "1").unwrap_or(false);
        let next = if fake {
            let t = (Instant::now().elapsed().as_secs_f64() + self.up * 0.0 + chrono_like_now()) / 1.0;
            let s = (t * 2.1).sin().abs() as f64 * 0.8 + 0.15;
            let u = (t * 1.3).cos().abs() as f64 * 0.4 + 0.05;
            let down = s * 1024.0 * 1024.0;
            let mut hist = self.down_hist;
            hist.rotate_left(1);
            hist[29] = down;
            (u * 1024.0 * 1024.0, down, hist)
        } else {
            if let Ok(g) = self.shared.lock() {
                (g.up, g.down, g.down_hist)
            } else {
                (self.up, self.down, self.down_hist)
            }
        };
        if (next.0 - self.up).abs() > 64.0 || (next.1 - self.down).abs() > 64.0 || next.2 != self.down_hist {
            self.up = next.0;
            self.down = next.1;
            self.down_hist = next.2;
            notify = true;
        }
        if notify {
            cx.notify();
        }
    }

    fn client_mismatch(&self, hwnd: isize, want_w: f32, want_h: f32) -> bool {
        unsafe {
            let h = HWND(hwnd as *mut std::ffi::c_void);
            let mut cr = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(h, &mut cr);
            let dpi = GetDpiForWindow(h) as f32 / 96.0;
            let cw = (cr.right - cr.left) as f32 / dpi;
            let ch = (cr.bottom - cr.top) as f32 / dpi;
            (cw - want_w).abs() > 2.0 || (ch - want_h).abs() > 2.0
        }
    }

    /// 火绒 1:1 极简块：圆角 2px、92×45、Segoe UI 细体，↑ 暖金 / ↓ 嫩绿（明模式切白底深琥珀/深绿）。
    fn render_huorong(&self) -> arc_gpui::gpui_kit::AnyElement {
        huorong_card(self.up, self.down, self.pal.dark, self.custom.opacity, self.scale_factor)
    }

    fn render_default(&self) -> arc_gpui::gpui_kit::AnyElement {
        default_card(self.up, self.down, &self.down_hist, &self.pal, self.custom.opacity)
    }

    fn render_custom(&self, c: &ail_core::models::TrafficCustom) -> arc_gpui::gpui_kit::AnyElement {
        custom_card(c, self.up, self.down, &self.down_hist, &self.pal)
    }
}

/// 自定义主题纯渲染函数：真实悬浮窗与设置预览共用。
pub fn custom_card(
    c: &ail_core::models::TrafficCustom,
    up: f64,
    down: f64,
    hist: &[f64],
    pal: &crate::tokens::Palette,
) -> arc_gpui::gpui_kit::AnyElement {
    let bg = tokens::alpha(hex_hsla(&c.bg, 0x1E2026), c.opacity as f32 / 100.0);
    let up_c = hex_hsla(&c.up, 0xF2A93B);
    let down_c = hex_hsla(&c.down, 0x56D99A);
    let text_c = hex_hsla(&c.text, 0xD7DAE2);
    let fs = c.font_size as f32;
    let rad = c.radius as f32;
    let pad = (rad * 0.65).clamp(7.0, 18.0);
    let show_bars = c.show_bars;
    let bars_h = if show_bars { 14.0 } else { 0.0 };
    let max_hist = hist.iter().cloned().fold(1.0_f64, f64::max);

    let mut root = div()
        .w(px(c.width as f32))
        .h(px(c.height as f32))
        .rounded(px(rad))
        .bg(bg)
        .border_1()
        .border_color(tokens::alpha(text_c, 0.14))
        .overflow_hidden()
        .px(px(pad))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(if show_bars { 4.0 } else { 2.0 }));

    if c.layout == "card" {
        let lbl_fs = (fs - 1.5).max(9.0);
        let row = |tag: &'static str, val: String, col: Hsla| {
            div()
                .w_full()
                .flex_none()
                .h(px(fs + 5.0))
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_size(px(lbl_fs)).text_color(tokens::alpha(text_c, 0.78)).child(tag))
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(fs))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(col)
                        .child(val),
                )
        };
        root = root
            .child(row(ail_core::i18n::tr("上行"), fmt_default_rate(up), text_c))
            .child(row(ail_core::i18n::tr("下行"), fmt_default_rate(down), down_c));
    } else {
        let line = |s: String, col: Hsla| {
            div()
                .w_full()
                .flex_none()
                .h(px(fs + 5.0))
                .flex()
                .items_center()
                .font_family(tokens::MONO)
                .text_size(px(fs))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(col)
                .whitespace_nowrap()
                .child(s)
        };
        root = root
            .child(line(format!("↑  {}", format_rate_hr(up)), up_c))
            .child(line(format!("↓  {}", format_rate_hr(down)), down_c));
    }

    if show_bars {
        let bars: Vec<arc_gpui::gpui_kit::Div> = hist
            .iter()
            .map(|v| {
                let ratio = (v / max_hist).clamp(0.1, 1.0) as f32;
                div()
                    .flex_1()
                    .h(px(bars_h as f32 * ratio))
                    .rounded(px(1.0))
                    .bg(tokens::alpha(down_c, 0.8))
            })
            .collect();
        root = root.child(
            div()
                .w_full()
                .flex_none()
                .h(px(bars_h))
                .flex()
                .items_end()
                .gap(px(2.0))
                .children(bars),
        );
    }

    let _ = pal;
    root.into_any_element()
}

// ---------------------------------------------------------------------------
// 三主题共用的纯渲染函数：真实悬浮窗与设置页「实时预览区域」共用同一份实现，保证 100% 所见即所得。
// ---------------------------------------------------------------------------

/// 火绒主题：88×48dp，随 DPI 缩放（150% 下为 132×72 物理像素）。
/// 尺寸、字号、行距、直箭头与配色取自真实火绒悬浮窗物理像素测量。
pub fn huorong_card(
    up: f64,
    down: f64,
    dark: bool,
    opacity: u32,
    _scale: f32,
) -> arc_gpui::gpui_kit::AnyElement {
    use ail_core::models::huorong_spec as hr;
    use arc_gpui::gpui_kit::{canvas, PathBuilder};
    let w_log = hr::WIDTH as f32;
    let h_log = hr::HEIGHT as f32;
    let f_log = hr::FONT_SIZE as f32;
    // 浅色底为白色，和另外两种主题一样使用「背景不透明度」设置，经透明窗口与桌面合成。
    let alpha = (opacity.clamp(30, 100) as f32) / 100.0;
    let bg = tokens::alpha(tokens::c(if dark { hr::DARK_BG } else { hr::LIGHT_BG }), alpha);
    let up_col = tokens::c(if dark { hr::DARK_UP } else { hr::LIGHT_UP });
    let down_col = tokens::c(if dark { hr::DARK_DOWN } else { hr::LIGHT_DOWN });
    let border_col = if dark { tokens::c(0x101012) } else { tokens::c(hr::LIGHT_BORDER) };

    // 参考火绒 150% 实测：箭头 10×18 物理（约 7×12dp），与数字间距 7 物理（约 4.5dp）。
    let aw_log = 7.0_f32;
    // 真实火绒 150% 实测箭头墨迹约 10×16 物理像素，取 10.6dp 高。
    let ah_log = 10.6_f32;
    let gap_log = 4.5_f32;
    let pl_log = hr::PAD_LEFT as f32;
    let row_h_log = hr::ROW_H as f32;
    let row1_top = 5.5_f32;
    let row2_top = row1_top + row_h_log;

    let arrow = |is_up: bool, col: Hsla| {
        canvas(
            move |_b, _w, _cx| {},
            move |bounds: arc_gpui::gpui_kit::Bounds<arc_gpui::gpui_kit::Pixels>, _, window: &mut arc_gpui::gpui_kit::Window, _cx: &mut arc_gpui::gpui_kit::App| {
                let x0 = f32::from(bounds.origin.x);
                let y0 = f32::from(bounds.origin.y);
                let bw = f32::from(bounds.size.width).max(1.0);
                let bh = f32::from(bounds.size.height).max(1.0);
                // 7×12 设计画框按实际高度等比映射，保持直杆 + 简洁箭头、不带弯钩。
                let ux = bw / 7.0;
                let uy = bh / 12.0;
                let pt = |lx: f32, ly: f32| -> (f32, f32) {
                    let yy = if is_up { ly } else { 12.0 - ly };
                    (x0 + lx * ux, y0 + yy * uy)
                };
                let mut pb = PathBuilder::stroke(px(1.35));
                let (lwx, lwy) = pt(0.7, 4.0);
                let (tx, ty) = pt(3.5, 0.8);
                let (rwx, rwy) = pt(6.3, 4.0);
                pb.move_to(point(px(lwx), px(lwy)));
                pb.line_to(point(px(tx), px(ty)));
                pb.line_to(point(px(rwx), px(rwy)));
                let (sx, sy) = pt(3.5, 0.9);
                let (ex, ey) = pt(3.5, 11.4);
                pb.move_to(point(px(sx), px(sy)));
                pb.line_to(point(px(ex), px(ey)));
                if let Ok(p) = pb.build() {
                    window.paint_path(p, col);
                }
            },
        )
        .w(px(aw_log))
        .h(px(ah_log))
        .flex_none()
    };

    let line = |up_arrow: bool, text: String, top: f32, col: Hsla| {
        div()
            .absolute()
            .left(px(pl_log))
            .top(px(top))
            .w(px((w_log - pl_log - 1.5).max(20.0)))
            .h(px(row_h_log))
            .flex()
            .flex_row()
            .items_center()
            .child(arrow(up_arrow, col))
            .child(
                div()
                    .ml(px(gap_log))
                    .flex_none()
                    // 中文版火绒实际使用微软雅黑 UI，数字字形与字宽明显区别于 Segoe UI。
                    .font_family("Microsoft YaHei UI")
                    .text_size(px(f_log))
                    .line_height(px(row_h_log))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(col)
                    .whitespace_nowrap()
                    .child(text),
            )
    };

    div()
        .relative()
        .w(px(w_log))
        .h(px(h_log))
        .rounded(px(hr::RADIUS as f32))
        .bg(bg)
        .border_1()
        .border_color(border_col)
        .overflow_hidden()
        .child(line(false, format_rate_hr(down), row2_top, down_col))
        .child(line(true, format_rate_hr(up), row1_top, up_col))
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 火绒风格悬停详情窗：鼠标停留在悬浮窗 350ms 后自动出现，离开后 260ms 收起；
// 位置默认贴悬浮窗下沿右对齐，底部空间不足时翻到上方。全部使用 dp，跟随 DPI。
// ---------------------------------------------------------------------------

/// 可见卡片尺寸保持不变；窗口四周留 48dp 透明投影区，避免 GPUI 的柔和阴影被窗口边界裁掉。
const HOVER_CARD_W: f32 = 275.0;
const HOVER_CARD_H: f32 = 371.0;
// 阴影的模糊尾部实际延伸超过 blur 标称值；留白从 28 增至 48dp（150% 下 72px），
// 保证柔和投影在窗口边界前完全淡出，不再出现被窗口矩形截断的硬分界线。
const HOVER_MARGIN: f32 = 48.0;
pub const HOVER_W: f32 = HOVER_CARD_W + HOVER_MARGIN * 2.0;
pub const HOVER_H: f32 = HOVER_CARD_H + HOVER_MARGIN * 2.0;
const HOVER_RADIUS: f32 = 8.0;
const HOVER_DELAY_MS: u64 = 350;
const HOVER_HIDE_MS: u64 = 260;
static HOVER_DETAIL_REQ: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[derive(Clone)]
pub struct HoverRow {
    pub name: String,
    pub value: f64,
    pub icon: Option<PathBuf>,
    pub tint: u32,
}

#[derive(Clone)]
pub struct HoverData {
    pub serial: u64,
    pub dark: bool,
    pub up: f64,
    pub down: f64,
    pub uploads: Vec<HoverRow>,
    pub downloads: Vec<HoverRow>,
}

impl Default for HoverData {
    fn default() -> Self {
        Self { serial: 0, dark: false, up: 0.0, down: 0.0, uploads: Vec::new(), downloads: Vec::new() }
    }
}

fn hover_icon_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, Option<PathBuf>>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<PathBuf>>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn hover_icon(exe: &str) -> Option<PathBuf> {
    use std::io::Write;
    let exe = exe.trim();
    if exe.is_empty() {
        return None;
    }
    if let Ok(map) = hover_icon_cache().lock() {
        if let Some(v) = map.get(exe) {
            return v.clone();
        }
    }
    let dir = std::env::temp_dir().join("ailauncher-hover-icons");
    let _ = std::fs::create_dir_all(&dir);
    let mut h: u64 = 0xcbf29ce484222325;
    for b in exe.to_lowercase().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let out = dir.join(format!("{h:016x}.png"));
    let res = if out.is_file() {
        Some(out)
    } else {
        ail_core::winutil::extract_icon_rgba(exe).and_then(|rgba| {
            let mut buf = std::io::Cursor::new(Vec::new());
            rgba.write_to(&mut buf, image::ImageFormat::Png).ok()?;
            std::fs::write(&out, buf.into_inner()).ok()?;
            Some(out)
        })
    };
    if let Ok(mut map) = hover_icon_cache().lock() {
        if map.len() < 300 {
            map.insert(exe.to_string(), res.clone());
        }
    }
    res
}

fn hover_tint(name: &str) -> u32 {
    const COLS: [u32; 8] = [0x4F8DF7, 0xE8912D, 0x8B6CE8, 0x4D9C8E, 0xD964A8, 0xE2B93B, 0x5AA9E6, 0xC76B4D];
    let mut h: u32 = 2166136261;
    for b in name.to_lowercase().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    COLS[(h as usize) % COLS.len()]
}

fn hover_rows(procs: &[ProcSnap], upload: bool) -> Vec<HoverRow> {
    let val = |p: &ProcSnap| if upload { p.net_up } else { p.net_down };
    let mut sorted: Vec<&ProcSnap> = procs.iter().filter(|p| !p.name.trim().is_empty()).collect();
    sorted.sort_by(|a, b| {
        val(b)
            .partial_cmp(&val(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal))
            .then(a.pid.cmp(&b.pid))
    });
    let mut picked: Vec<&ProcSnap> = Vec::new();
    for p in sorted.iter().copied() {
        if val(p) > 0.0 && picked.len() < 3 {
            picked.push(p);
        }
    }
    if picked.len() < 3 {
        for p in sorted.iter().copied() {
            if picked.len() >= 3 {
                break;
            }
            if !picked.iter().any(|x| x.pid == p.pid) {
                picked.push(p);
            }
        }
    }
    picked
        .into_iter()
        .map(|p| HoverRow {
            name: p.name.clone(),
            value: val(p).max(0.0),
            icon: hover_icon(&p.exe),
            tint: hover_tint(&p.name),
        })
        .collect()
}

/// 由 Root 每次拿到新监控快照时调用，供悬停详情窗使用。
pub fn build_hover_data(dark: bool, up: f64, down: f64, procs: &[ProcSnap]) -> HoverData {
    let serial = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    HoverData {
        serial,
        dark,
        up,
        down,
        uploads: hover_rows(procs, true),
        downloads: hover_rows(procs, false),
    }
}

struct NetHoverView {
    data: std::sync::Arc<std::sync::Mutex<HoverData>>,
    root: WeakEntity<Root>,
    last_serial: u64,
    transparent_set: bool,
}

impl NetHoverView {
    fn new(data: std::sync::Arc<std::sync::Mutex<HoverData>>, root: WeakEntity<Root>) -> Self {
        let last_serial = data.lock().map(|g| g.serial).unwrap_or(0);
        Self { data, root, last_serial, transparent_set: false }
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let serial = self.data.lock().map(|g| g.serial).unwrap_or(0);
        if serial != self.last_serial {
            self.last_serial = serial;
            cx.notify();
        }
    }
}

fn format_hover_rate(bps: f64) -> String {
    ail_core::models::format_huorong_rate(bps).replace(' ', "")
}

fn hover_icon_el(row: &HoverRow) -> arc_gpui::gpui_kit::AnyElement {
    if let Some(path) = &row.icon {
        return div()
            .w(px(15.0))
            .h(px(15.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(arc_gpui::gpui_kit::img(path.clone()).w(px(14.0)).h(px(14.0)))
            .into_any_element();
    }
    let ch = row.name.chars().next().unwrap_or('?').to_uppercase().collect::<String>();
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.0))
        .bg(tokens::c(row.tint))
        .text_size(px(9.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tokens::c(0xFFFFFF))
        .child(ch)
        .into_any_element()
}

fn hover_arrow(is_up: bool, col: Hsla) -> arc_gpui::gpui_kit::AnyElement {
    use arc_gpui::gpui_kit::{canvas, PathBuilder};
    canvas(
        move |_b, _w, _cx| {},
        move |bounds: arc_gpui::gpui_kit::Bounds<arc_gpui::gpui_kit::Pixels>, _, window: &mut arc_gpui::gpui_kit::Window, _cx: &mut arc_gpui::gpui_kit::App| {
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width).max(1.0);
            let bh = f32::from(bounds.size.height).max(1.0);
            // 与主悬浮窗一致的直杆 + 尖头箭头（无弯钩），仅为小窗行高略微缩小。
            let ux = bw / 9.0;
            let uy = bh / 11.0;
            let pt = |lx: f32, ly: f32| -> (f32, f32) {
                let yy = if is_up { ly } else { 11.0 - ly };
                (x0 + lx * ux, y0 + yy * uy)
            };
            let mut pb = PathBuilder::stroke(px(1.25));
            let (lwx, lwy) = pt(0.8, 3.8);
            let (tx, ty) = pt(4.5, 0.8);
            let (rwx, rwy) = pt(8.2, 3.8);
            pb.move_to(point(px(lwx), px(lwy)));
            pb.line_to(point(px(tx), px(ty)));
            pb.line_to(point(px(rwx), px(rwy)));
            let (sx, sy) = pt(4.5, 0.9);
            let (ex, ey) = pt(4.5, 10.4);
            pb.move_to(point(px(sx), px(sy)));
            pb.line_to(point(px(ex), px(ey)));
            if let Ok(p) = pb.build() {
                window.paint_path(p, col);
            }
        },
    )
    .w(px(9.0))
    .h(px(11.0))
    .flex_none()
    .into_any_element()
}

fn brand_icon() -> Option<PathBuf> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let ico = dir.join("app.ico");
            if ico.is_file() {
                candidates.push(ico.to_string_lossy().to_string());
            }
        }
        candidates.push(exe.to_string_lossy().to_string());
    }
    for c in candidates {
        if let Some(p) = hover_icon(&c) {
            return Some(p);
        }
    }
    None
}

fn hover_card(data: &HoverData, owner: &WeakEntity<Root>) -> arc_gpui::gpui_kit::AnyElement {
    let dark = data.dark;
    let bg = if dark { tokens::c(0x202124) } else { tokens::c(0xF9F9F9) };
    let pill_bg = if dark { tokens::c(0x2B2D30) } else { tokens::c(0xEFEFEF) };
    let border = if dark { tokens::c(0x393B3F) } else { tokens::c(0xDADADA) };
    let text = if dark { tokens::c(0xE8E8E8) } else { tokens::c(0x1F1F1F) };
    let sub = if dark { tokens::c(0xAEB3BC) } else { tokens::c(0x333333) };
    let orange = tokens::c(0xD97B00);
    let green = tokens::c(0x219903);
    let link_accent = if dark { tokens::c(0xCFBCFF) } else { tokens::c(0x6750A4) };

    // 标题区改用 AILancher 自己的应用图标与名称，不再显示火绒品牌。
    let brand: arc_gpui::gpui_kit::AnyElement = if let Some(path) = brand_icon() {
        div()
            .w(px(28.0))
            .h(px(28.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(arc_gpui::gpui_kit::img(path).w(px(28.0)).h(px(28.0)))
            .into_any_element()
    } else {
        div()
            .w(px(28.0))
            .h(px(28.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.0))
            .bg(link_accent)
            .text_size(px(15.0))
            .font_weight(FontWeight::BOLD)
            .text_color(if dark { tokens::c(0x1D192B) } else { tokens::c(0xFFFFFF) })
            .child("A")
            .into_any_element()
    };

    let section = |title: &'static str, rows: Vec<HoverRow>, is_up: bool| {
        let accent = if is_up { orange } else { green };
        let mut sec = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .mx(px(20.0))
                    .h(px(34.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(10.0))
                    .rounded(px(5.0))
                    .bg(pill_bg)
                    .text_size(px(13.5))
                    .font_family("Microsoft YaHei UI")
                    .text_color(text)
                    .child(title),
            );
        for r in rows {
            sec = sec.child(
                div()
                    .w_full()
                    .h(px(35.0))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .pl(px(30.0))
                    .pr(px(30.0))
                    .child(hover_icon_el(&r))
                    .child(
                        div()
                            .ml(px(7.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .pr(px(4.0))
                            .truncate()
                            .text_size(px(12.5))
                            .font_family("Microsoft YaHei UI")
                            .text_color(sub)
                            .child(r.name.clone()),
                    )
                    .child(hover_arrow(is_up, accent))
                    .child(
                        div()
                            .ml(px(4.5))
                            .flex_none()
                            .font_family("Microsoft YaHei UI")
                            .text_size(px(12.0))
                            .text_color(accent)
                            .whitespace_nowrap()
                            .child(format_hover_rate(r.value)),
                    ),
            );
        }
        sec
    };

    let footer = div()
        .id("hover-detail-link")
        .w_full()
        .h(px(44.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .border_t_1()
        .border_color(border)
        .cursor_pointer()
        .hover(move |s| s.bg(if dark { tokens::c(0x282A2D) } else { tokens::c(0xF0F0F0) }))
        .on_click(move |_ev, _w, _cx| {
            // 不在悬停窗自己的事件回调里同步强切主窗体/销毁自身（会引起重入卡死）：
            // 只挂请求，由 Root 的 90ms 轮询任务先安全收起悬停窗，再异步唤起主窗口。
            HOVER_DETAIL_REQ.store(true, AtomicOrdering::SeqCst);
        })
        .child(
            div()
                .text_size(px(14.0))
                .font_family("Microsoft YaHei UI")
                .text_color(link_accent)
                .child(ail_core::i18n::tr("查看详情")),
        );

    div()
        .w(px(HOVER_CARD_W))
        .h(px(HOVER_CARD_H))
        .flex()
        .flex_col()
        .rounded(px(HOVER_RADIUS))
        .bg(bg)
        .border_1()
        .border_color(border)
        .shadow(tokens::hover_shadow(dark))
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .h(px(48.0))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .pl(px(22.0))
                .gap(px(7.0))
                .child(brand)
                .child(
                    div()
                        .text_size(px(18.5))
                        .font_family("Microsoft YaHei UI")
                        .font_weight(FontWeight::BOLD)
                        .text_color(text)
                        .whitespace_nowrap()
                        .child("AILancher"),
                ),
        )
        .child(section(ail_core::i18n::tr("实时上传"), data.uploads.clone(), true))
        .child(section(ail_core::i18n::tr("实时下载"), data.downloads.clone(), false))
        .child(footer)
        .into_any_element()
}

impl Render for NetHoverView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.transparent_set {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            self.transparent_set = true;
        }
        let data = self.data.lock().map(|g| g.clone()).unwrap_or_default();
        self.last_serial = data.serial;
        let owner = self.root.clone();
        div()
            .size_full()
            .bg(tokens::transparent())
            .flex()
            .items_center()
            .justify_center()
            .child(hover_card(&data, &owner))
    }
}

fn inside_rect(r: &RECT, p: (i32, i32)) -> bool {
    p.0 >= r.left && p.0 < r.right && p.1 >= r.top && p.1 < r.bottom
}

fn rect_of(hwnd: isize) -> Option<RECT> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(HWND(hwnd as *mut std::ffi::c_void), &mut r).is_ok() {
            Some(r)
        } else {
            None
        }
    }
}

/// 悬停详情窗的可见卡片区域（排除四周 48dp 透明阴影留白）。
fn hover_contains_cursor(hwnd: isize, p: (i32, i32)) -> bool {
    let Some(r) = rect_of(hwnd) else { return false };
    let dpi = unsafe { GetDpiForWindow(HWND(hwnd as *mut std::ffi::c_void)) } as f32 / 96.0;
    let scale = if dpi.is_finite() && dpi >= 0.8 { dpi } else { 1.0 };
    let m = (HOVER_MARGIN * scale).round() as i32;
    p.0 >= r.left + m && p.0 < r.right - m && p.1 >= r.top + m && p.1 < r.bottom - m
}

fn hover_origin_logical(float_hwnd: isize) -> (f32, f32, f32) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let h = HWND(float_hwnd as *mut std::ffi::c_void);
        let mut fr = RECT::default();
        let _ = GetWindowRect(h, &mut fr);
        let mut dwm_fr = RECT::default();
        // 用 DWM 可见边框（不含 Win11 隐形缩放边框）定位，悬停卡片才能与浮窗真正的右/下沿贴合。
        let got = DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut dwm_fr as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        // 窗口刚创建/移动时 DWM 偶发返回异常的大矩形，尺寸和窗口矩形差太多就退回 GetWindowRect。
        let near = |a: i32, b: i32| (a - b).abs() <= 128;
        if got
            && near(dwm_fr.right - dwm_fr.left, fr.right - fr.left)
            && near(dwm_fr.bottom - dwm_fr.top, fr.bottom - fr.top)
        {
            fr = dwm_fr;
        }
        let dpi = GetDpiForWindow(h) as f32 / 96.0;
        let scale = if dpi.is_finite() && dpi >= 0.8 { dpi } else { 1.0 };
        let fx = fr.left as f32 / scale;
        let fy = fr.top as f32 / scale;
        let fw = (fr.right - fr.left) as f32 / scale;
        let fh = (fr.bottom - fr.top) as f32 / scale;
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let ok = GetMonitorInfoW(mon, &mut mi).as_bool();
        let (wl, wt, wr, wb) = if ok {
            (
                mi.rcWork.left as f32 / scale,
                mi.rcWork.top as f32 / scale,
                mi.rcWork.right as f32 / scale,
                mi.rcWork.bottom as f32 / scale,
            )
        } else {
            (0.0, 0.0, 1920.0, 1080.0)
        };
        // 先按可见卡片定位（阴影透明区不参与对齐），再换算成窗口原点。
        let mut cx = fx + fw - HOVER_CARD_W; // 卡片右沿与悬浮窗右沿对齐
        let mut cy = fy + fh; // 卡片紧贴悬浮窗下沿
        if cy + HOVER_CARD_H > wb - 4.0 {
            cy = fy - HOVER_CARD_H; // 底部放不下时翻到上方
        }
        if cx + HOVER_CARD_W > wr - 4.0 {
            cx = wr - 4.0 - HOVER_CARD_W;
        }
        if cx < wl + 4.0 {
            cx = wl + 4.0;
        }
        if cy + HOVER_CARD_H > wb - 4.0 {
            cy = wb - 4.0 - HOVER_CARD_H;
        }
        if cy < wt + 4.0 {
            cy = wt + 4.0;
        }
        (cx - HOVER_MARGIN, cy - HOVER_MARGIN, scale)
    }
}

fn open_hover_window(root: &mut Root, float_hwnd: isize, cx: &mut Context<Root>) {
    if root.hover_win.is_some() {
        return;
    }
    let (hx, hy, scale) = hover_origin_logical(float_hwnd);
    let data = root.hover_data.clone();
    let root_weak: WeakEntity<Root> = cx.weak_entity();
    let options = WindowOptions {
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        focus: false,
        // show 时 GPUI 只负责放置窗口；随后的同步去边框/定尺寸/定位在首次重绘前完成。
        show: true,
        window_background: WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(hx), px(hy)),
            size: size(px(HOVER_W), px(HOVER_H)),
        })),
        ..Default::default()
    };
    let hwnd_cell: std::sync::Arc<std::sync::Mutex<isize>> = std::sync::Arc::new(std::sync::Mutex::new(0));
    let cell_in = hwnd_cell.clone();
    let data_in = data.clone();
    let root_in = root_weak.clone();
    match cx.open_window(options, move |window, cx| {
        window.set_background_appearance(WindowBackgroundAppearance::Transparent);
        if let Ok(h) = raw_window_handle::HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(wh) = h.as_raw() {
                if let Ok(mut g) = cell_in.lock() {
                    *g = wh.hwnd.get();
                }
            }
        }
        cx.new(|_cx| NetHoverView::new(data_in, root_in))
    }) {
        Ok(handle) => {
            let raw = hwnd_cell.lock().map(|g| *g).unwrap_or(0);
            root.hover_hwnd = raw;
            HOVER_HWND.store(raw, AtomicOrdering::SeqCst);
            root.hover_win = Some(handle.into());
            // 同步完成去边框、定尺寸、清除硬裁剪（让卡片四周的 GPUI 阴影完整渲染）、置顶。
            // 必须在首个 WM_PAINT 之前一次做完，避免先带边框显示几十毫秒再改样式导致位置/内容瞬移。
            if raw != 0 {
                strip_frame(raw);
                resize_client_hwnd(raw, HOVER_W, HOVER_H);
                apply_round_region(raw, 0.0, scale);
                install_hover_subclass(raw);
                let px_x = (hx * scale).round() as i32;
                let px_y = (hy * scale).round() as i32;
                unsafe {
                    let h = HWND(raw as *mut std::ffi::c_void);
                    let _ = SetWindowPos(
                        h,
                        Some(HWND((-1isize) as *mut std::ffi::c_void)),
                        px_x,
                        px_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                }
            }
            // 数据同步：Root 每次把新快照写入共享区，这里按 serial 刷新。
            cx.spawn(async move |_r, cx| loop {
                cx.background_executor().timer(Duration::from_millis(450)).await;
                if handle.update(cx, |v, _, cx| v.sync(cx)).is_err() {
                    break;
                }
            })
            .detach();
        }
        Err(_) => {
            root.hover_hwnd = 0;
            HOVER_HWND.store(0, AtomicOrdering::SeqCst);
            root.hover_win = None;
        }
    }
}

pub fn close_hover_window(root: &mut Root, cx: &mut Context<Root>) {
    if let Some(h) = root.hover_win.take() {
        let _ = h.update(cx, |_view, window, _app| {
            window.remove_window();
        });
    }
    root.hover_hwnd = 0;
    HOVER_HWND.store(0, AtomicOrdering::SeqCst);
    HOVER_SUBCLASS_HWND.store(0, AtomicOrdering::SeqCst);
    root.hover_inside_since = None;
    root.hover_outside_since = None;
}

/// 由独立 90ms 小任务调用：判断鼠标是否停在悬浮窗/详情窗上，控制延迟弹出与收起。
pub fn poll_float_hover(root: &mut Root, cx: &mut Context<Root>) {
    if HOVER_HIDE_REQ.swap(false, AtomicOrdering::SeqCst) && root.hover_win.is_some() {
        close_hover_window(root, cx);
    }
    // 拖动悬浮窗时立即隐藏悬停详情窗，避免详情窗停留在旧位置跟随/穿帮。
    let dragging = tracker().lock().map(|g| g.active && g.moved).unwrap_or(false);
    if dragging {
        if root.hover_win.is_some() {
            close_hover_window(root, cx);
        }
        root.hover_inside_since = None;
        root.hover_outside_since = None;
        return;
    }
    // 前台有全屏应用（游戏/电影/浏览器全屏视频）时：隐藏悬浮窗并关闭悬停详情窗；
    // 退出全屏后再恢复显示，避免悬浮窗盖在全屏画面上。
    let fh_now = FLOAT_HWND.load(AtomicOrdering::SeqCst);
    if foreground_is_fullscreen() {
        if root.hover_win.is_some() {
            close_hover_window(root, cx);
        }
        root.hover_inside_since = None;
        root.hover_outside_since = None;
        HOVER_DETAIL_REQ.store(false, AtomicOrdering::SeqCst);
        if fh_now != 0
            && root.float_win.is_some()
            && !FLOAT_HIDDEN_FULLSCREEN.swap(true, AtomicOrdering::SeqCst)
        {
            unsafe {
                let _ = ShowWindow(HWND(fh_now as *mut std::ffi::c_void), SW_HIDE);
            }
        }
        return;
    } else if FLOAT_HIDDEN_FULLSCREEN.swap(false, AtomicOrdering::SeqCst) {
        if fh_now != 0 && root.float_win.is_some() && root.settings.traffic_overlay {
            unsafe {
                let _ = ShowWindow(HWND(fh_now as *mut std::ffi::c_void), SW_SHOWNOACTIVATE);
            }
        }
    }
    // 「查看详情」点击：先在 UI 线程安全关闭悬停窗并切换页面，再延迟唤起主窗口，
    // 避免在悬停窗点击回调内同步重入造成整窗卡死。
    if HOVER_DETAIL_REQ.swap(false, AtomicOrdering::SeqCst) {
        close_hover_window(root, cx);
        root.select("__overview");
        cx.notify();
        cx.spawn(async move |_this, cx| {
            cx.background_executor().timer(Duration::from_millis(30)).await;
            crate::tray::show_main_window();
        })
        .detach();
        return;
    }
    let fh = FLOAT_HWND.load(AtomicOrdering::SeqCst);
    if fh == 0 || root.float_win.is_none() || !root.settings.traffic_overlay {
        if root.hover_win.is_some() {
            close_hover_window(root, cx);
        }
        root.hover_inside_since = None;
        root.hover_outside_since = None;
        return;
    }
    // 截图/自动化钩子：强制显示悬停详情窗，不依赖真实鼠标位置。
    if std::env::var("AIL_HOVER_TEST").map(|v| v == "1").unwrap_or(false) {
        if root.hover_win.is_none() {
            open_hover_window(root, fh, cx);
        }
        return;
    }
    let Some(fr) = rect_of(fh) else { return };
    let cur = unsafe { cursor_pos() };
    let in_float = inside_rect(&fr, cur);
    let in_hover = root.hover_hwnd != 0 && hover_contains_cursor(root.hover_hwnd, cur);
    let now = Instant::now();
    if in_float || in_hover {
        root.hover_outside_since = None;
        if root.hover_win.is_none() {
            let since = *root.hover_inside_since.get_or_insert(now);
            if now.duration_since(since) >= Duration::from_millis(HOVER_DELAY_MS) {
                open_hover_window(root, fh, cx);
                root.hover_inside_since = None;
            }
        } else {
            root.hover_inside_since = None;
        }
    } else {
        root.hover_inside_since = None;
        if root.hover_win.is_some() {
            let since = *root.hover_outside_since.get_or_insert(now);
            if now.duration_since(since) >= Duration::from_millis(HOVER_HIDE_MS) {
                close_hover_window(root, cx);
            }
        } else {
            root.hover_outside_since = None;
        }
    }
}

/// 默认主题紧凑圆角卡片（184×74，支持背景不透明度与明确纵向间距）。
pub fn default_card(
    up: f64,
    down: f64,
    hist_down: &[f64],
    pal: &crate::tokens::Palette,
    opacity: u32,
) -> arc_gpui::gpui_kit::AnyElement {
    let up_col = pal.p;
    let down_col = pal.net_down;
    let alpha = (opacity.clamp(30, 100) as f32) / 100.0;
    let max_hist = hist_down.iter().cloned().fold(1.0_f64, f64::max);
    let bars: Vec<arc_gpui::gpui_kit::Div> = hist_down
        .iter()
        .map(|v| {
            let ratio = (v / max_hist).clamp(0.08, 1.0) as f32;
            div()
                .flex_1()
                .h(px(14.0 * ratio))
                .rounded(px(1.0))
                .bg(if *v > 0.0 { tokens::alpha(down_col, 0.78) } else { tokens::alpha(pal.on_surface_dim, 0.2) })
        })
        .collect();

    div()
        .w(px(DEF_W))
        .h(px(DEF_H))
        .rounded(px(DEF_RADIUS))
        .bg(tokens::alpha(pal.bg, alpha))
        .border_1()
        .border_color(tokens::alpha(pal.outline_var, 0.85))
        .overflow_hidden()
        .px(px(12.0))
        .pt(px(8.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(up_col))
                        .child(div().text_size(px(11.0)).text_color(pal.on_surface_var).child(ail_core::i18n::tr("上行"))),
                )
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.on_surface)
                        .child(fmt_default_rate(up)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(down_col))
                        .child(div().text_size(px(11.0)).text_color(pal.on_surface_var).child(ail_core::i18n::tr("下行"))),
                )
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(down_col)
                        .child(fmt_default_rate(down)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex_none()
                .h(px(14.0))
                .flex()
                .items_end()
                .gap(px(2.0))
                .children(bars),
        )
        .into_any_element()
}

fn chrono_like_now() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn format_rate_hr(bps: f64) -> String {
    ail_core::models::format_huorong_rate(bps)
}

fn fmt_default_rate(bps: f64) -> String {
    let kb = bps.max(0.0) / 1024.0;
    if kb < 1024.0 {
        format!("{:.0} KB/s", kb)
    } else {
        format!("{:.1} MB/s", kb / 1024.0)
    }
}

impl Render for NetFloatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.transparent_set {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            self.transparent_set = true;
        }
        self.scale_factor = window.scale_factor();
        let body = match self.theme.as_str() {
            "huorong" => self.render_huorong(),
            "custom" => {
                let c = self.custom.clone();
                self.render_custom(&c)
            }
            _ => self.render_default(),
        };
        div()
            .size_full()
            .bg(tokens::transparent())
            .child(body)
    }
}

// ---------------------------------------------------------------------------
// 生命周期与全局开关
// ---------------------------------------------------------------------------

static FLOAT_OPEN_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static FLOAT_CLOSE_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);



pub fn sync_float(root: &mut Root, cx: &mut Context<Root>) {

    // 窗口创建/销毁一律延迟到 Root 实体借用释放后异步执行，防止 open_window 同步渲染重入读 Root
    let offscreen = std::env::var("AIL_OFFSCREEN").map(|v| v == "1").unwrap_or(false);
    let test_float = std::env::var("AIL_FLOAT_TEST").map(|v| v == "1").unwrap_or(false);
    let allow_open = !offscreen || test_float;
    tray::set_float_enabled_state(root.settings.traffic_overlay && root.float_win.is_some());
    if root.settings.traffic_overlay && allow_open {
        FLOAT_CLOSE_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
        if root.float_win.is_none()
            && !FLOAT_OPEN_PENDING.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let weak = cx.weak_entity();
            cx.spawn(async move |_r, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(60)).await;
                FLOAT_OPEN_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
                let r1 = weak.update(cx, |r, cx| {
                    if r.settings.traffic_overlay && r.float_win.is_none() {
                        open_float(r, cx);
                    }
                });
                })
            .detach();
        }
    } else if !root.settings.traffic_overlay && root.float_win.is_some() {
        FLOAT_OPEN_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
        if !FLOAT_CLOSE_PENDING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let weak = cx.weak_entity();
            cx.spawn(async move |_r, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(60)).await;
                FLOAT_CLOSE_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
                let _ = weak.update(cx, |r, cx| {
                    if !r.settings.traffic_overlay && r.float_win.is_some() {
                        close_float_now(r, cx);
                    }
                });
            })
            .detach();
        }
    }
}

pub fn open_float(root: &mut Root, cx: &mut Context<Root>) {
    if root.float_win.is_some() {
        return;
    }
    FLOAT_HIDDEN_FULLSCREEN.store(false, AtomicOrdering::SeqCst);
    let pal = root.palette();
    let theme = root.settings.traffic_theme.clone();
    let custom = root.settings.traffic_custom.sanitized();
    let shared = root.float_shared.clone();
    let (w, h) = base_size(&theme, &custom, sys_scale());

    let (ox, oy) = match (root.settings.traffic_x, root.settings.traffic_y) {
        (Some(x), Some(y)) => (x as f32, y as f32),
        _ => {
            let wa = primary_work_area();
            (wa.2 - w - 24.0, wa.1 + 24.0)
        }
    };
    let origin = if let Ok(p) = std::env::var("AIL_FLOAT_POS") {
        let parts: Vec<&str> = p.split(',').collect();
        if parts.len() == 2 {
            if let (Ok(a), Ok(b)) = (parts[0].trim().parse::<f32>(), parts[1].trim().parse::<f32>()) {
                (a, b)
            } else {
                (ox, oy)
            }
        } else {
            (ox, oy)
        }
    } else {
        (ox, oy)
    };
    let options = WindowOptions {
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        focus: false,
        show: true,
        window_background: WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::Windowed(arc_gpui::gpui_kit::Bounds {
            origin: point(px(origin.0), px(origin.1)),
            size: size(px(w), px(h)),
        })),
        ..Default::default()
    };
    let root_weak: WeakEntity<Root> = cx.weak_entity();
    match cx.open_window(options, move |window, cx| {
        window.set_background_appearance(WindowBackgroundAppearance::Transparent);
        let mut hwnd_opt: Option<isize> = None;
        if let Ok(h) = raw_window_handle::HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(wh) = h.as_raw() {
                let raw = wh.hwnd.get();
                hwnd_opt = Some(raw);
                FLOAT_HWND.store(raw, AtomicOrdering::SeqCst);
                tray::set_float_hwnd(raw);
            }
        }
        cx.new(|_cx| NetFloatView::new(root_weak, shared, pal, theme, custom, origin, hwnd_opt))
    }) {
        Ok(handle) => {
            // 每 400ms 在独立异步任务中同步参数/事件并触发刷新（脱离 Root 与 render 借用，绝无重入）
            cx.spawn(async move |_root, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                    if handle.update(cx, |this, _, cx| this.sync_runtime(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
            let any_h: arc_gpui::gpui_kit::AnyWindowHandle = handle.into();
            root.float_win = Some(any_h);
            tray::set_float_enabled_state(true);
        }
        Err(e) => {
            root.settings.traffic_overlay = false;
            tray::set_float_enabled_state(false);
        }
    }
}

pub fn close_float_now(root: &mut Root, cx: &mut Context<Root>) {
    close_hover_window(root, cx);
    FLOAT_HIDDEN_FULLSCREEN.store(false, AtomicOrdering::SeqCst);
    if let Some(h) = root.float_win.take() {
        // 若拖动中先复位子类追踪器，窗口销毁时由系统自然回收
        if let Ok(mut g) = tracker().lock() {
            g.active = false;
            g.pending_open_main = false;
            g.pending_saved_pos = None;
        }
        let _ = h.update(cx, |_view, window, _app| {
            window.remove_window();
        });
    }
    FLOAT_HWND.store(0, AtomicOrdering::SeqCst);
    tray::set_float_hwnd(0);
    tray::set_float_enabled_state(false);
}

pub fn init_float(root: &mut Root, cx: &mut Context<Root>) {
    // 统一走 sync_float 延迟异步打开，避免在 main 初始 root.update 借用内创建窗口
    sync_float(root, cx);
}

fn primary_work_area() -> (f32, f32, f32, f32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{SetCapture, ReleaseCapture};
use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    unsafe {
        let mut r = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut r as *mut RECT as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            let mut dpi = GetDpiForWindow(HWND(std::ptr::null_mut()));
            if dpi == 0 {
                dpi = GetDpiForSystem();
            }
            let sc = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
            return (
                r.left as f32 / sc,
                r.top as f32 / sc,
                (r.right - r.left) as f32 / sc,
                (r.bottom - r.top) as f32 / sc,
            );
        }
        (0.0, 0.0, 1706.0, 960.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_hit_test_passes_corners_and_keeps_inner_area() {
        // 100x50、圆角 12：外接矩形角点穿透，内缩圆弧内命中，边中点命中。
        assert!(!point_inside_round_rect(0, 0, 100, 50, 12));
        assert!(!point_inside_round_rect(99, 0, 100, 50, 12));
        assert!(!point_inside_round_rect(0, 49, 100, 50, 12));
        assert!(!point_inside_round_rect(99, 49, 100, 50, 12));
        assert!(point_inside_round_rect(12, 12, 100, 50, 12));
        assert!(point_inside_round_rect(50, 0, 100, 50, 12));
        assert!(point_inside_round_rect(50, 25, 100, 50, 12));
        assert!(!point_inside_round_rect(-1, 25, 100, 50, 12));
        assert!(!point_inside_round_rect(100, 25, 100, 50, 12));
        assert!(point_inside_round_rect(1, 25, 100, 50, 0));
    }
}

