//! 原生 Windows 文件 / 目录选择对话框（`IFileOpenDialog`）。

use std::path::PathBuf;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
    SIGDN_FILESYSPATH,
};
use windows::Win32::Foundation::HWND;
use windows::core::HSTRING;

/// 弹出文件（`folder = false`）或目录（`folder = true`）选择框。用户取消返回 `None`。
pub fn pick(folder: bool, title: &str) -> Option<String> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let initialized_here = hr.is_ok();
        let _clsid_check: fn() = || {
            let _: Option<&IFileOpenDialog> = None;
        };
        let _ = _clsid_check;
        let res = run_dialog(folder, title);
        if initialized_here {
            CoUninitialize();
        }
        res
    }
}

unsafe fn run_dialog(folder: bool, title: &str) -> Option<String> {
    let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
    let opts = FOS_FORCEFILESYSTEM | if folder { FOS_PICKFOLDERS } else { FOS_FILEMUSTEXIST };
    dlg.SetOptions(opts).ok()?;
    let _ = dlg.SetTitle(&HSTRING::from(title));
    if dlg.Show(None).is_err() {
        return None;
    }
    let item = dlg.GetResult().ok()?;
    let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let s = pw.to_string().ok();
    CoTaskMemFree(Some(pw.0 as *const std::ffi::c_void));
    s.filter(|x| !x.trim().is_empty())
}

/// 供按钮回调使用的路径浏览：直接写回指定 `InputState`。
pub fn browse_into_input(
    folder: bool,
    title: &str,
    state: arc_gpui::gpui_kit::Entity<arc_gpui::gpui_kit::component::input::InputState>,
    w: &mut arc_gpui::gpui_kit::Window,
    cx: &mut arc_gpui::gpui_kit::App,
) {
    if let Some(p) = pick(folder, title) {
        state.update(cx, |s, scx| s.set_value(p, w, scx));
    }
}

pub fn file_stem_or_dir(path: &str) -> PathBuf {
    PathBuf::from(path)
}
