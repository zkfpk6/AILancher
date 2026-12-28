//! 系统托盘（纯 Win32 消息窗口，不依赖 GPUI WindowHandle）。
//!
//! - 品牌图标：优先加载 exe 同级 `app.ico`（多分辨率，按系统小图标尺寸精确取帧，不糊），
//!   回退 exe 内嵌图标资源，再回退系统图标；NIM_ADD 失败自动重试并校验句柄非空。
//! - 左键单击显示并置前主窗口；右键弹出菜单：显示主窗口 / 流量悬浮窗开关 / 退出。
//! - 主窗口句柄通过 `set_main_hwnd` 由界面层精确注入，避免误把悬浮窗（空标题）当主窗口。

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

static QUIT: AtomicBool = AtomicBool::new(false);
static TOGGLE_FLOAT: AtomicBool = AtomicBool::new(false);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static FLOAT_HWND: AtomicIsize = AtomicIsize::new(0);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static TRAY_ICON: AtomicIsize = AtomicIsize::new(0);
static TRAY_NADD_OK: AtomicBool = AtomicBool::new(false);
static FLOAT_ON: AtomicBool = AtomicBool::new(true);
static ICON_SMALL_H: AtomicIsize = AtomicIsize::new(0);
static ICON_BIG_H: AtomicIsize = AtomicIsize::new(0);

pub fn tray_health() -> (isize, bool) {
    (
        TRAY_HWND.load(Ordering::SeqCst),
        TRAY_NADD_OK.load(Ordering::SeqCst) && TRAY_ICON.load(Ordering::SeqCst) != 0,
    )
}

pub fn shutdown() {
    unsafe {
        let th = TRAY_HWND.load(Ordering::SeqCst);
        if th != 0 {
            let mut nid: NotifyIconDataW = std::mem::zeroed();
            nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
            nid.h_wnd = th as *mut c_void;
            nid.u_id = 1;
            Shell_NotifyIconW(NIM_DELETE, &mut nid);
            PostMessageW(th as *mut c_void, 0x0010, 0, 0); // WM_CLOSE
        }
    }
}

const WM_APP: u32 = 0x8000;
const WM_TRAY: u32 = WM_APP + 1;
const WM_COMMAND: u32 = 0x0111;
const WM_DESTROY: u32 = 0x0002;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_CONTEXTMENU: u32 = 0x007B;
const WM_SETICON: u32 = 0x0080;
const NIM_ADD: u32 = 0;
const NIM_DELETE: u32 = 2;
const NIF_MESSAGE: u32 = 1;
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
const MF_STRING: u32 = 0;
const MF_SEPARATOR: u32 = 0x800;
const TPM_RIGHTBUTTON: u32 = 0x2;
const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const SW_RESTORE: i32 = 9;
const SWP_NOMOVE: u32 = 0x2;
const SWP_NOSIZE: u32 = 0x1;
const SWP_SHOWWINDOW: u32 = 0x40;
const IDI_APPLICATION: usize = 32512;
const IMAGE_ICON: u32 = 1;
const LR_LOADFROMFILE: u32 = 0x10;
const LR_DEFAULTSIZE: u32 = 0x40;
const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;

const ID_SHOW: usize = 1001;
const ID_FLOAT: usize = 1003;
const ID_QUIT: usize = 1002;

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: Option<unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
    l_private: u32,
}

#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    h_wnd: *mut c_void,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: *mut c_void,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_timeout_or_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: [u8; 16],
    h_balloon_icon: *mut c_void,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NotifyIconDataW) -> i32;
    fn ExtractIconW(h_inst: *mut c_void, file: *const u16, index: u32) -> *mut c_void;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetSystemMetrics(n_index: i32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32, class_name: *const u16, window_name: *const u16, style: u32,
        x: i32, y: i32, w: i32, h: i32, parent: *mut c_void, menu: *mut c_void,
        instance: *mut c_void, param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(h: *mut c_void, msg: u32, w: usize, l: isize) -> isize;
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn GetMessageW(msg: *mut Msg, h: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn DestroyWindow(h: *mut c_void) -> i32;
    fn PostQuitMessage(code: i32);
    fn PostMessageW(h: *mut c_void, msg: u32, w: usize, l: isize) -> i32;
    fn LoadIconW(h: *mut c_void, name: *const u16) -> *mut c_void;
    fn LoadImageW(h: *mut c_void, name: *const u16, ty: u32, cx: i32, cy: i32, fu: u32) -> *mut c_void;
    fn CreatePopupMenu() -> *mut c_void;
    fn AppendMenuW(m: *mut c_void, flags: u32, id: usize, text: *const u16) -> i32;
    fn DestroyMenu(m: *mut c_void) -> i32;
    fn TrackPopupMenu(m: *mut c_void, flags: u32, x: i32, y: i32, r: i32, h: *mut c_void, rect: *const c_void) -> i32;
    fn GetCursorPos(p: *mut Point) -> i32;
    fn SetForegroundWindow(h: *mut c_void) -> i32;
    fn AttachThreadInput(from: u32, to: u32, attach: i32) -> i32;
    fn GetWindowThreadProcessId(h: *mut c_void, pid: *mut u32) -> u32;
    fn BringWindowToTop(h: *mut c_void) -> i32;
    fn SetActiveWindow(h: *mut c_void) -> *mut c_void;
    fn SetWindowPos(h: *mut c_void, insert_after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn SendMessageW(h: *mut c_void, msg: u32, w: usize, l: isize) -> isize;
    fn EnumWindows(cb: unsafe extern "system" fn(*mut c_void, isize) -> i32, l: isize) -> i32;
    fn IsWindowVisible(h: *mut c_void) -> i32;
    fn IsIconic(h: *mut c_void) -> i32;
    fn IsWindow(h: *mut c_void) -> i32;
    fn ShowWindow(h: *mut c_void, cmd: i32) -> i32;
    fn GetWindowTextW(h: *mut c_void, buf: *mut u16, max: i32) -> i32;
    fn GetWindowRect(h: *mut c_void, r: *mut [i32; 4]) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn set_main_hwnd(h: isize) {
    MAIN_HWND.store(h, Ordering::SeqCst);
}

pub fn set_float_hwnd(h: isize) {
    FLOAT_HWND.store(h, Ordering::SeqCst);
}

pub fn set_float_enabled_state(on: bool) {
    FLOAT_ON.store(on, Ordering::SeqCst);
}

pub fn quit_requested() -> bool {
    QUIT.load(Ordering::SeqCst)
}

/// 托盘右键菜单请求切换流量悬浮窗开关（由界面 tick 消费）。
pub fn take_float_toggle_request() -> bool {
    TOGGLE_FLOAT.swap(false, Ordering::SeqCst)
}

fn load_tray_icon() -> *mut c_void {
    let mut size_x = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let mut size_y = unsafe { GetSystemMetrics(SM_CYSMICON) };
    if size_x <= 0 {
        size_x = 16;
    }
    if size_y <= 0 {
        size_y = 16;
    }
    let mut loaded: *mut c_void = ptr::null_mut();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let ico = dir.join("app.ico");
            if ico.exists() {
                let w = to_wide(&ico.to_string_lossy());
                loaded = unsafe { LoadImageW(ptr::null_mut(), w.as_ptr(), IMAGE_ICON, size_x, size_y, LR_LOADFROMFILE) };
            }
        }
        if loaded.is_null() {
            let w = to_wide(&exe.to_string_lossy());
            loaded = unsafe { ExtractIconW(ptr::null_mut(), w.as_ptr(), 0) };
        }
    }
    if loaded.is_null() {
        loaded = unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION as *const u16) };
    }
    loaded
}

/// 给主窗口（任务栏/标题栏/Alt-Tab）设置品牌图标。
pub fn apply_window_icon(h: isize) {
    if h == 0 {
        return;
    }
    let hwnd = h as *mut c_void;
    let mut big = ICON_BIG_H.load(Ordering::SeqCst);
    if big == 0 {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let ico = dir.join("app.ico");
                if ico.exists() {
                    let w = to_wide(&ico.to_string_lossy());
                    let b = unsafe { LoadImageW(ptr::null_mut(), w.as_ptr(), IMAGE_ICON, 32, 32, LR_LOADFROMFILE) };
                    if !b.is_null() {
                        ICON_BIG_H.store(b as isize, Ordering::SeqCst);
                        big = b as isize;
                    }
                }
            }
        }
    }
    let mut small = ICON_SMALL_H.load(Ordering::SeqCst);
    if small == 0 {
        small = load_tray_icon() as isize;
        ICON_SMALL_H.store(small, Ordering::SeqCst);
    }
    if big != 0 {
        unsafe { SendMessageW(hwnd, WM_SETICON, 1, big) };
    }
    if small != 0 {
        unsafe { SendMessageW(hwnd, WM_SETICON, 0, small) };
    }
}

unsafe fn find_main_impl() -> *mut c_void {
    struct Ctx {
        found: *mut c_void,
        self_pid: u32,
    }
    unsafe extern "system" fn cb(h: *mut c_void, l: isize) -> i32 {
        let ctx = &mut *(l as *mut Ctx);
        if h == ctx_float_hwnd() {
            return 1;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(h, &mut pid);
        if pid != ctx.self_pid {
            return 1;
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), 256);
        if n <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        if title != "AILancher" {
            return 1;
        }
        let mut r = [0i32; 4];
        if GetWindowRect(h, &mut r) == 0 {
            return 1;
        }
        if r[2] - r[0] >= 600 && r[3] - r[1] >= 400 {
            ctx.found = h;
            return 0;
        }
        1
    }
    fn ctx_float_hwnd() -> *mut c_void {
        FLOAT_HWND.load(Ordering::SeqCst) as *mut c_void
    }
    let mut ctx = Ctx { found: ptr::null_mut(), self_pid: std::process::id() };
    EnumWindows(cb, &mut ctx as *mut _ as isize);
    ctx.found
}

pub fn find_main_window() -> isize {
    let cached = MAIN_HWND.load(Ordering::SeqCst);
    if cached != 0 && unsafe { IsWindow(cached as *mut c_void) } != 0 {
        return cached;
    }
    let h = unsafe { find_main_impl() as isize };
    if h != 0 {
        MAIN_HWND.store(h, Ordering::SeqCst);
    }
    h
}

/// 隐藏主窗口（测试/隐藏窗口场景使用，不退出进程）。
pub fn hide_main_window() {
    let h = find_main_window();
    if h != 0 {
        unsafe { ShowWindow(h as *mut c_void, SW_HIDE) };
    }
}

pub fn minimize_main_window() {
    let h = find_main_window();
    if h != 0 {
        unsafe { ShowWindow(h as *mut c_void, 6) }; // SW_MINIMIZE
    }
}

/// 显示并**真正切到前台**主窗口。
/// 处理：最小化还原、后台被其他窗口遮挡时通过 AttachThreadInput 绕过 Windows 前台锁强制置前、补品牌图标。
pub fn show_main_window() {
    let h = find_main_window();
    if h == 0 {
        return;
    }
    let hwnd = h as *mut c_void;
    unsafe {
        apply_window_icon(h);
        let cur_tid = GetCurrentThreadId();
        let fg = GetForegroundWindowPtr();
        let fg_tid = if fg.is_null() { 0 } else { GetWindowThreadProcessId(fg, ptr::null_mut()) };
        let my_tid = GetWindowThreadProcessId(hwnd, ptr::null_mut());
        if fg_tid != 0 && fg_tid != cur_tid {
            AttachThreadInput(cur_tid, fg_tid, 1);
        }
        if my_tid != 0 && my_tid != cur_tid {
            AttachThreadInput(cur_tid, my_tid, 1);
        }
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOW);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
        BringWindowToTop(hwnd);
        SetWindowPos(hwnd, ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        SetForegroundWindow(hwnd);
        SetActiveWindow(hwnd);
        if fg_tid != 0 && fg_tid != cur_tid {
            AttachThreadInput(cur_tid, fg_tid, 0);
        }
        if my_tid != 0 && my_tid != cur_tid {
            AttachThreadInput(cur_tid, my_tid, 0);
        }
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetForegroundWindow() -> *mut c_void;
}

fn GetForegroundWindowPtr() -> *mut c_void {
    unsafe { GetForegroundWindow() }
}

unsafe extern "system" fn tray_proc(h: *mut c_void, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        match msg {
            WM_TRAY => {
                let code = l as u32;
                if code == WM_LBUTTONUP || code == WM_LBUTTONDBLCLK {
                    show_main_window();
                    return 0;
                } else if code == WM_RBUTTONUP || code == WM_CONTEXTMENU {
                    let menu = CreatePopupMenu();
                    let label_show = ail_core::i18n::tr("显示 AILancher 主窗口");
                    let label_float = if FLOAT_ON.load(Ordering::SeqCst) { ail_core::i18n::tr("关闭流量悬浮窗") } else { ail_core::i18n::tr("开启流量悬浮窗") };
                    let label_quit = ail_core::i18n::tr("退出 AILancher（停止托管服务）");
                    let ws = to_wide(label_show);
                    AppendMenuW(menu, MF_STRING, ID_SHOW, ws.as_ptr());
                    let wf = to_wide(label_float);
                    AppendMenuW(menu, MF_STRING, ID_FLOAT, wf.as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                    let wq = to_wide(label_quit);
                    AppendMenuW(menu, MF_STRING, ID_QUIT, wq.as_ptr());
                    let mut pt = Point { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(h);
                    TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, h, ptr::null());
                    DestroyMenu(menu);
                    return 0;
                }
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            WM_COMMAND => {
                match w & 0xFFFF {
                    ID_SHOW => show_main_window(),
                    ID_FLOAT => {
                        TOGGLE_FLOAT.store(true, Ordering::SeqCst);
                    }
                    ID_QUIT => {
                        QUIT.store(true, Ordering::SeqCst);
                    }
                    _ => {}
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(h, msg, w, l)
    }
}

pub fn spawn() {
    std::thread::Builder::new()
        .name("ail-tray".into())
        .spawn(move || unsafe {
            let class_name = to_wide("AILancherTrayWindow");
            let hinst = GetModuleHandleW(ptr::null_mut());
            let icon = load_tray_icon();
            TRAY_ICON.store(icon as isize, Ordering::SeqCst);
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: Some(tray_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: icon,
                h_cursor: ptr::null_mut(),
                hbr_background: ptr::null_mut(),
                lpsz_menu_name: ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: icon,
            };
            RegisterClassExW(&wc);
            // HWND_MESSAGE = -3：消息窗口，绝不在桌面出现
            let h = CreateWindowExW(
                0, class_name.as_ptr(), to_wide("AILancherTray").as_ptr(), 0,
                0, 0, 0, 0, (-3isize) as *mut c_void, ptr::null_mut(), hinst, ptr::null_mut(),
            );
            if h.is_null() {
                return;
            }
            TRAY_HWND.store(h as isize, Ordering::SeqCst);

            let mut nid: NotifyIconDataW = std::mem::zeroed();
            nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
            nid.h_wnd = h;
            nid.u_id = 1;
            nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.u_callback_message = WM_TRAY;
            nid.h_icon = icon;
            let tip = to_wide("AILancher");
            let n = tip.len().min(128);
            nid.sz_tip[..n].copy_from_slice(&tip[..n]);

            // 资源管理器刚启动时 Shell_NotifyIcon 可能短暂失败，最多重试 8 次（每 500ms）
            let mut ok = 0;
            for _ in 0..8 {
                ok = Shell_NotifyIconW(NIM_ADD, &mut nid);
                if ok != 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            TRAY_NADD_OK.store(ok != 0 && !icon.is_null(), Ordering::SeqCst);

            // 测试诊断文件（仅在设置 AIL_TRAY_STATUS 时写）
            if let Ok(status_path) = std::env::var("AIL_TRAY_STATUS") {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let json = format!(
                    "{{\"hWnd\":{},\"iconHandle\":{},\"nAdd\":{},\"uId\":1}}",
                    h as isize,
                    icon as isize,
                    ok
                );
                let _ = std::fs::write(status_path, json);
            }

            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            Shell_NotifyIconW(NIM_DELETE, &mut nid);
            DestroyWindow(h);
        })
        .ok();
}

