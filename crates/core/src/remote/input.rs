//! Windows 输入注入（SendInput）—— 语义对齐 Node 版 `bin/input-win.ps1`。
//!
//! 坐标都是 0..1 的比例，按全虚拟桌面（与抓屏同坐标系）换算成像素；
//! `mods` 目前只有 bit1 = Ctrl（连 Ctrl 一起按/放，顺序与 PowerShell 版一致）。

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEINPUT, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    MOUSE_EVENT_FLAGS, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

use super::capture::virtual_screen;

fn pix(x: f64, y: f64) -> (i32, i32) {
    let (vx, vy, vw, vh) = virtual_screen();
    let px = vx as f64 + x.clamp(0.0, 1.0) * vw as f64;
    let py = vy as f64 + y.clamp(0.0, 1.0) * vh as f64;
    (px.round() as i32, py.round() as i32)
}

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
    let (px, py) = pix(x, y);
    unsafe {
        let _ = SetCursorPos(px, py);
    }
}

/// `b`: 1=左键 2=右键 3=中键（其它按左键处理）。
pub fn mouse_button(x: f64, y: f64, b: u32, down: bool) {
    let (px, py) = pix(x, y);
    unsafe {
        let _ = SetCursorPos(px, py);
    }
    let flags = match (b, down) {
        (2, true) => MOUSEEVENTF_RIGHTDOWN,
        (2, false) => MOUSEEVENTF_RIGHTUP,
        (3, true) => MOUSEEVENTF_MIDDLEDOWN,
        (3, false) => MOUSEEVENTF_MIDDLEUP,
        (_, true) => MOUSEEVENTF_LEFTDOWN,
        (_, false) => MOUSEEVENTF_LEFTUP,
    };
    send_mouse(flags, 0, 0, 0);
}

pub fn mouse_wheel(dy: i32) {
    send_mouse(MOUSEEVENTF_WHEEL, 0, 0, dy);
}

/// `vk`: Windows 虚拟键码；`mods` bit1 = Ctrl。
pub fn key(vk: u16, mods: u32, down: bool) {
    let ctrl = (mods & 2) != 0;
    // 与 input-win.ps1 一致：按下时先按 Ctrl，抬起时后放 Ctrl。
    if ctrl {
        send_key(0x11, !down);
    }
    send_key(vk, !down);
    if ctrl {
        send_key(0x11, down);
    }
}

/// 逐 UTF-16 码元走 KEYEVENTF_UNICODE，中文/emoji 均可输入。
pub fn text(s: &str) {
    for u in s.encode_utf16() {
        send_unicode(u);
    }
}