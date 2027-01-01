//! Windows 输入注入（SendInput）。
//!
//! 坐标是 0..1 的比例，按**整个虚拟桌面**换算；鼠标一律走
//! `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` 的 0..65535 归一化坐标，
//! 不再用 `SetCursorPos` + 像素坐标——后者受进程 DPI 感知影响，在 125%/150%
//! 缩放下会把 0..1 映射到逻辑尺寸（如 2560x1440），点击整体偏移。
//!
//! `mods` 目前只有 bit1 = Ctrl：按下时先按 Ctrl，抬起时最后放 Ctrl，
//! 保证 Ctrl+C 这类组合键在按住期间始终带 Ctrl。

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEINPUT, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSE_EVENT_FLAGS, SendInput,
    VIRTUAL_KEY,
};

fn send_mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) {
    unsafe {
        let mut inp: INPUT = std::mem::zeroed();
        inp.r#type = INPUT_MOUSE;
        inp.Anonymous.mi = MOUSEINPUT {
            dx,
            dy,
            mouseData: data as u32,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
    }
}

/// 0..1 → 虚拟桌面绝对坐标（0..65535），由系统按物理像素落点，和 DPI 缩放无关。
fn abs_xy(x: f64, y: f64) -> (i32, i32) {
    let ax = (x.clamp(0.0, 1.0) * 65535.0).round() as i32;
    let ay = (y.clamp(0.0, 1.0) * 65535.0).round() as i32;
    (ax, ay)
}

fn send_key(vk: u16, up: bool) {
    unsafe {
        let mut inp: INPUT = std::mem::zeroed();
        inp.r#type = INPUT_KEYBOARD;
        inp.Anonymous.ki = KEYBDINPUT {
            wVk: VIRTUAL_KEY(vk),
            wScan: 0,
            dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
            time: 0,
            dwExtraInfo: 0,
        };
        let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_unicode(ch: u16) {
    unsafe {
        let mut a: [INPUT; 2] = std::mem::zeroed();
        a[0].r#type = INPUT_KEYBOARD;
        a[0].Anonymous.ki = KEYBDINPUT {
            wVk: VIRTUAL_KEY(0),
            wScan: ch,
            dwFlags: KEYEVENTF_UNICODE,
            time: 0,
            dwExtraInfo: 0,
        };
        a[1].r#type = INPUT_KEYBOARD;
        a[1].Anonymous.ki = KEYBDINPUT {
            wVk: VIRTUAL_KEY(0),
            wScan: ch,
            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
            time: 0,
            dwExtraInfo: 0,
        };
        let _ = SendInput(&a, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn mouse_move(x: f64, y: f64) {
    let (ax, ay) = abs_xy(x, y);
    send_mouse(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        ax,
        ay,
        0,
    );
}

/// `b`: 1=左键 2=右键 3=中键（其它按左键处理）。
pub fn mouse_button(x: f64, y: f64, b: u32, down: bool) {
    let (ax, ay) = abs_xy(x, y);
    let flags = match (b, down) {
        (2, true) => MOUSEEVENTF_RIGHTDOWN,
        (2, false) => MOUSEEVENTF_RIGHTUP,
        (3, true) => MOUSEEVENTF_MIDDLEDOWN,
        (3, false) => MOUSEEVENTF_MIDDLEUP,
        (_, true) => MOUSEEVENTF_LEFTDOWN,
        (_, false) => MOUSEEVENTF_LEFTUP,
    };
    // 一次 SendInput 里先定位再按键，避免定位与按键之间被别的输入插队。
    unsafe {
        let mut a: [INPUT; 2] = std::mem::zeroed();
        a[0].r#type = INPUT_MOUSE;
        a[0].Anonymous.mi = MOUSEINPUT {
            dx: ax,
            dy: ay,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dwExtraInfo: 0,
        };
        a[1].r#type = INPUT_MOUSE;
        a[1].Anonymous.mi = MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: 0,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        let _ = SendInput(&a, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn mouse_wheel(dy: i32) {
    send_mouse(MOUSEEVENTF_WHEEL, 0, 0, dy);
}

/// `vk`: Windows 虚拟键码；`mods` bit1 = Ctrl。
pub fn key(vk: u16, mods: u32, down: bool) {
    let ctrl = (mods & 2) != 0;
    if down {
        if ctrl {
            send_key(0x11, false);
        }
        send_key(vk, false);
    } else {
        send_key(vk, true);
        if ctrl {
            send_key(0x11, true);
        }
    }
}

/// 逐 UTF-16 码元走 KEYEVENTF_UNICODE，中文/emoji 均可输入。
pub fn text(s: &str) {
    for u in s.encode_utf16() {
        send_unicode(u);
    }
}
