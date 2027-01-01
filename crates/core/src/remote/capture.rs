//! Windows 屏幕采集：三级后端自动降级 —— Windows.Graphics.Capture（WGC）→ DXGI 桌面复制 → GDI BitBlt。
//!
//! 背景（本机 4K 屏实测）：
//! - GDI 整屏 BitBlt 单帧约 225–270ms，只有 3–4fps（虚拟显示器 / 间接显示驱动下读回极慢）；
//! - DXGI 桌面复制在普通物理显示器上很快，但在虚拟/间接显示（GameViewer 等）或部分远程环境里
//!   DuplicateOutput 能成功却永远收不到新帧（只有超时）；
//! - Windows.Graphics.Capture（Win10 1803+，DWM 合成层抓屏）在虚拟显示与远程环境下也能拿到帧，
//!   本机实测单帧「读回 + 自研整数双线性缩放 + JPEG 编码」约 15–40ms。
//!
//! 所以优先 WGC；显示器级 WGC 在 IDD/虚拟显示器上会整体失败，此时改用「逐窗口 WGC + Z 序合成」；
//! 再不行才试 DXGI；都不行才退回 GDI。
#![allow(unsafe_op_in_unsafe_fn)]

use image::ImageEncoder;
use std::cell::RefCell;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HGDIOBJ, ROP_CODE, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// 一帧已编码的屏幕画面（多连接共享，`Arc<Frame>`）。
#[derive(Clone)]
pub struct Frame {
    pub seq: u64,
    pub w: u32,
    pub h: u32,
    pub jpeg: Vec<u8>,
}

/// 虚拟桌面矩形 (x, y, w, h)。
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// 从 BGRA（top-down，4 字节/像素）双线性缩放并转 RGB（3 字节/像素）。
/// 采样点按像素中心对齐；缩小比例大时等价于 2x2 邻域平滑，桌面上文字依旧清晰。
fn scale_bgra_to_rgb(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 3];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || sw * sh * 4 > src.len() {
        return out;
    }
    // 每个目标列预计算 (x0, x1, w1)：w1 为 x1 权重（0..=256），x0 权重 256-w1
    let mut cols: Vec<(usize, usize, u32)> = Vec::with_capacity(dw);
    for dx in 0..dw {
        let sx = (dx as f64 + 0.5) * sw as f64 / dw as f64 - 0.5;
        let sx = sx.clamp(0.0, (sw - 1) as f64);
        let x0 = sx.floor() as usize;
        let x1 = (x0 + 1).min(sw - 1);
        let w1 = ((sx - x0 as f64) * 256.0).round() as u32;
        cols.push((x0, x1, w1.min(256)));
    }
    let stride = sw * 4;
    for dy in 0..dh {
        let sy = (dy as f64 + 0.5) * sh as f64 / dh as f64 - 0.5;
        let sy = sy.clamp(0.0, (sh - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy1 = (((sy - y0 as f64) * 256.0).round() as u32).min(256);
        let wy0 = 256 - wy1;
        let row0 = &src[y0 * stride..y0 * stride + stride];
        let row1 = &src[y1 * stride..y1 * stride + stride];
        let out_row = &mut out[dy * dw * 3..(dy + 1) * dw * 3];
        for (dx, &(x0, x1, wx1)) in cols.iter().enumerate() {
            let wx0 = 256 - wx1;
            let a0 = x0 * 4;
            let a1 = x1 * 4;
            let o = dx * 3;
            // 通道：src[0]=B src[1]=G src[2]=R；输出 RGB
            for c in 0..3usize {
                let top = row0[a0 + c] as u32 * wx0 + row0[a1 + c] as u32 * wx1;
                let bot = row1[a0 + c] as u32 * wx0 + row1[a1 + c] as u32 * wx1;
                let v = (top * wy0 + bot * wy1 + 32768) >> 16;
                out_row[o + (2 - c)] = v as u8;
            }
        }
    }
    out
}

/* ------------------------------------------------------------------ 纹理读回（WGC / DXGI 共用） */

/// 把一张 GPU 纹理（桌面图）复制到 staging 并读回为紧密排列的 BGRA。
fn texture_to_raw(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    staging_slot: &mut Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>,
    tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    raw: &mut Vec<u8>,
    dims: &mut (u32, u32),
) -> Result<(), String> {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    unsafe {
        let mut td = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut td);
        if td.Width == 0 || td.Height == 0 {
            return Err("桌面纹理尺寸为 0".into());
        }
        let need_new = match staging_slot.as_ref() {
            None => true,
            Some(st) => {
                let mut sd = D3D11_TEXTURE2D_DESC::default();
                st.GetDesc(&mut sd);
                sd.Width != td.Width || sd.Height != td.Height
            }
        };
        if need_new {
            let sd = D3D11_TEXTURE2D_DESC {
                Width: td.Width,
                Height: td.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: td.Format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut st: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&sd, None, Some(&mut st))
                .map_err(|e| format!("CreateTexture2D(staging) 失败：{e}"))?;
            *staging_slot = st;
        }
        let staging = staging_slot.as_ref().ok_or("staging 为空")?;
        context.CopyResource(staging, tex);
        let mut mapped = windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map 失败：{e}"))?;
        let tw = td.Width as usize;
        let th = td.Height as usize;
        let row_pitch = mapped.RowPitch as usize;
        let tight = tw * 4;
        let expected = tight * th;
        if raw.len() != expected {
            raw.resize(expected, 0);
        }
        let src = mapped.pData as *const u8;
        if row_pitch == tight {
            std::ptr::copy_nonoverlapping(src, raw.as_mut_ptr(), expected);
        } else {
            for y in 0..th {
                std::ptr::copy_nonoverlapping(src.add(y * row_pitch), raw.as_mut_ptr().add(y * tight), tight);
            }
        }
        context.Unmap(staging, 0);
        *dims = (td.Width, td.Height);
        Ok(())
    }
}

/* ------------------------------------------------------------------ 适配器选择 */

/// 找出「真正连着桌面」的 DXGI 适配器与输出序号。
/// 多 GPU / 虚拟显示混合的机器上，默认适配器（D3D11CreateDevice(None) 选的）可能一个输出都没有，
/// 直接用它跑 DXGI 复制或 WGC 都会失败，所以先枚举所有适配器找 AttachedToDesktop 的输出。
pub(crate) fn pick_desktop_adapter(
) -> Option<(windows::Win32::Graphics::Dxgi::IDXGIAdapter, u32, String)> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut i = 0u32;
        loop {
            let a1 = match f.EnumAdapters1(i) {
                Ok(a) => a,
                Err(_) => break,
            };
            let mut j = 0u32;
            loop {
                match a1.EnumOutputs(j) {
                    Ok(o) => {
                        if let Ok(od) = o.GetDesc() {
                            if od.AttachedToDesktop.as_bool() {
                                let name = String::from_utf16_lossy(&od.DeviceName).trim_end_matches('\0').to_string();
                                if let Ok(ad) = a1.cast() {
                                    return Some((ad, j, name));
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
                j += 1;
            }
            i += 1;
        }
        None
    }
}

/* ------------------------------------------------------------------ WGC（Windows.Graphics.Capture） */

mod wgc_cap {
    use windows::core::{BOOL, Interface};
    use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Win32::Foundation::{HMODULE, POINT};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
        ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

    pub struct WgcDup {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        pool: Direct3D11CaptureFramePool,
        session: GraphicsCaptureSession,
        staging: Option<ID3D11Texture2D>,
        stale: u32,
    }

    impl WgcDup {
        pub fn new() -> Result<Self, String> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
                let chosen = super::pick_desktop_adapter();
                let r = match chosen.as_ref() {
                    Some((adapter, _, _)) => D3D11CreateDevice(
                        Some(adapter),
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    ),
                    None => D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    ),
                };
                r.map_err(|e| format!("D3D11CreateDevice 失败：{e}"))?;
                let device = device.ok_or("D3D11 设备为空")?;
                let context = context.ok_or("D3D11 上下文为空")?;
                let dxgi_dev: IDXGIDevice = device.cast().map_err(|e| format!("IDXGIDevice 失败：{e}"))?;
                let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev).map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice 失败：{e}"))?;
                let winrt_device: IDirect3DDevice = inspectable.cast().map_err(|e| format!("IDirect3DDevice 转换失败：{e}"))?;
                let interop: IGraphicsCaptureItemInterop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(|e| format!("CaptureItemInterop 工厂失败：{e}"))?;
                let monitor: HMONITOR = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
                let item: GraphicsCaptureItem = interop.CreateForMonitor(monitor).map_err(|e| format!("CreateForMonitor 失败：{e}"))?;
                let size = item.Size().map_err(|e| format!("Size 失败：{e}"))?;
                if size.Width <= 0 || size.Height <= 0 {
                    return Err("捕获项尺寸为 0".into());
                }
                let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                    &winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    size,
                )
                .map_err(|e| format!("CreateFreeThreaded 失败：{e}"))?;
                let session = pool.CreateCaptureSession(&item).map_err(|e| format!("CreateCaptureSession 失败：{e}"))?;
                let _ = session.SetIsBorderRequired(false);
                session.StartCapture().map_err(|e| format!("StartCapture 失败：{e}"))?;
                Ok(Self { device, context, pool, session, staging: None, stale: 0 })
            }
        }

        /// 非阻塞取最新一帧。`Ok(true)` 有新帧；`Ok(false)` 暂无新帧（复用上一帧）。
        pub fn acquire(&mut self, raw: &mut Vec<u8>, dims: &mut (u32, u32)) -> Result<bool, String> {
            unsafe {
                let frame = match self.pool.TryGetNextFrame() {
                    Ok(f) => f,
                    Err(_) => {
                        // 有些机器（多显卡/混合 DPI/被其它抓屏占用）只出首帧，
                        // 之后 FramePool 永远不再投递；超过 6 个周期就让上层重建会话。
                        self.stale += 1;
                        if self.stale >= 6 {
                            return Err("WGC 连续无新帧".into());
                        }
                        return Ok(false);
                    }
                };
                self.stale = 0;
                let _keep_session = &self.session;
                let result = (|| -> Result<bool, String> {
                    let surface = frame.Surface().map_err(|e| format!("Surface 失败：{e}"))?;
                    let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(|e| format!("DxgiInterfaceAccess 失败：{e}"))?;
                    let tex: ID3D11Texture2D = access.GetInterface().map_err(|e| format!("GetInterface 失败：{e}"))?;
                    super::texture_to_raw(&self.device, &self.context, &mut self.staging, &tex, raw, dims)?;
                    Ok(true)
                })();
                let _ = frame.Close();
                result
            }
        }
    }
}

/* ------------------------------------------------------------------ DXGI 桌面复制 */

mod dxgi_cap {
    use windows::core::{BOOL, Interface};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
        ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIOutput1,
        IDXGIOutputDuplication, IDXGIResource,
    };

    pub struct DxgiDup {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: IDXGIOutputDuplication,
        staging: Option<ID3D11Texture2D>,
        pub rotated: bool,
    }

    impl DxgiDup {
        pub fn new() -> Result<Self, String> {
            unsafe {
                let (adapter, out_idx, _name) = super::pick_desktop_adapter()
                    .ok_or_else(|| "没有连接到桌面的 DXGI 输出（虚拟显示器环境）".to_string())?;
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
                D3D11CreateDevice(
                    Some(&adapter),
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .map_err(|e| format!("D3D11CreateDevice 失败：{e}"))?;
                let device = device.ok_or("D3D11 设备为空")?;
                let context = context.ok_or("D3D11 上下文为空")?;
                let _dxgi_dev: IDXGIDevice = device.cast().map_err(|e| format!("IDXGIDevice 失败：{e}"))?;
                let output = adapter.EnumOutputs(out_idx).map_err(|e| format!("EnumOutputs({out_idx}) 失败：{e}"))?;
                let output1: IDXGIOutput1 = output.cast().map_err(|e| format!("IDXGIOutput1 失败：{e}"))?;
                let duplication = output1.DuplicateOutput(&device).map_err(|e| format!("DuplicateOutput 失败：{e}"))?;
                let desc = duplication.GetDesc();
                let rot = desc.Rotation;
                let rotated = rot != DXGI_MODE_ROTATION_IDENTITY && rot != DXGI_MODE_ROTATION_UNSPECIFIED;
                Ok(Self { device, context, duplication, staging: None, rotated })
            }
        }

        /// 取一帧新画面：`Ok(true)` 有新帧；`Ok(false)` 超时（画面无变化）。
        pub fn acquire(&mut self, timeout_ms: u32, raw: &mut Vec<u8>, dims: &mut (u32, u32)) -> Result<bool, String> {
            unsafe {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut res: Option<IDXGIResource> = None;
                match self.duplication.AcquireNextFrame(timeout_ms, &mut info, &mut res) {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => return Err("ACCESS_LOST".into()),
                    Err(e) => return Err(format!("AcquireNextFrame 失败：{e}")),
                }
                let result = (|| -> Result<bool, String> {
                    let Some(res) = res else {
                        return Ok(false); // 仅指针位置更新，桌面画面未变
                    };
                    let tex: ID3D11Texture2D = res.cast().map_err(|e| format!("桌面纹理转换失败：{e}"))?;
                    super::texture_to_raw(&self.device, &self.context, &mut self.staging, &tex, raw, dims)?;
                    Ok(true)
                })();
                let _ = self.duplication.ReleaseFrame();
                result
            }
        }
    }
}

/* ------------------------------------------------------------------ GDI 回退 */

/// GDI 整虚拟桌面抓取 → BGRA 紧密缓冲（回退路径，较慢）。
fn gdi_grab(raw: &mut Vec<u8>, dims: &mut (u32, u32)) -> Result<(), String> {
    let (vx, vy, vw, vh) = virtual_screen();
    if vw <= 0 || vh <= 0 {
        return Err("无法获取桌面尺寸".into());
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.0.is_null() {
            return Err("GetDC 失败".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.0.is_null() {
            ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleDC 失败".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: vw,
                biHeight: -vh, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0 as u32,
                biSizeImage: (vw as i64 * vh as i64 * 4) as u32,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };
        let mut bits = std::ptr::null_mut();
        let hbmp = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(h) => h,
            Err(e) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return Err(format!("CreateDIBSection 失败：{e}"));
            }
        };
        let old = SelectObject(mem_dc, HGDIOBJ(hbmp.0));
        let blt = BitBlt(
            mem_dc,
            0,
            0,
            vw,
            vh,
            Some(screen_dc),
            vx,
            vy,
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        );
        let px = vw as usize * vh as usize * 4;
        if blt.is_ok() && !bits.is_null() {
            raw.resize(px, 0);
            std::ptr::copy_nonoverlapping(bits as *const u8, raw.as_mut_ptr(), px);
            *dims = (vw as u32, vh as u32);
        }
        SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        if blt.is_err() {
            return Err("BitBlt 抓屏失败".into());
        }
        Ok(())
    }
}

/* ------------------------------------------------------------------ 采集器 */

/// 每个采集线程持有一个；记录上一帧原始像素用于画面静止/切换档位时复用。
pub struct Capturer {
    wgc: Option<wgc_cap::WgcDup>,
    wgc_tried: bool,
    composite: Option<super::composite::CompositeCapturer>,
    composite_tried: bool,
    dxgi: Option<dxgi_cap::DxgiDup>,
    dxgi_tried: bool,
    raw: Vec<u8>,
    dims: (u32, u32),
    backend: &'static str,
}

impl Capturer {
    pub fn new() -> Self {
        Self {
            wgc: None,
            wgc_tried: false,
            composite: None,
            composite_tried: false,
            dxgi: None,
            dxgi_tried: false,
            raw: Vec::new(),
            dims: (0, 0),
            backend: "gdi",
        }
    }

    /// 当前采集后端名称（"wgc" / "dxgi" / "gdi"）。
    pub fn backend(&self) -> &'static str {
        self.backend
    }

    pub fn capture(&mut self, target_w: u32, target_h: u32, quality: u8) -> Result<(Vec<u8>, u32, u32), String> {
        let prof = std::env::var_os("AIL_REMOTE_PROFILE").is_some();
        // 1) WGC
        if !self.wgc_tried {
            self.wgc_tried = true;
            match wgc_cap::WgcDup::new() {
                Ok(w) => self.wgc = Some(w),
                Err(e) => {
                    crate::applog::warn(&format!("[remote] WGC 抓屏初始化失败，尝试 DXGI：{e}"));
                    if prof {
                        eprintln!("[capture] WGC 初始化失败：{e}");
                    }
                }
            }
        }
        if let Some(w) = self.wgc.as_mut() {
            let mut tries = 0;
            loop {
                match w.acquire(&mut self.raw, &mut self.dims) {
                    Ok(true) => {
                        self.backend = "wgc";
                        break;
                    }
                    Ok(false) => {
                        if !self.raw.is_empty() || tries >= 3 {
                            self.backend = "wgc";
                            break;
                        }
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                    Err(e) => {
                        crate::applog::warn(&format!("[remote] WGC 抓屏失败，重建会话后重试：{e}"));
                        if prof {
                            eprintln!("[capture] WGC acquire 失败：{e}，重建会话");
                        }
                        self.wgc = None;
                        self.wgc_tried = false;
                        break;
                    }
                }
            }
            if self.wgc.is_some() {
                if self.raw.is_empty() {
                    // WGC 已启动但首帧还没来：先用 GDI 抓一帧打底
                    let _ = gdi_grab(&mut self.raw, &mut self.dims);
                }
                return self.encode(target_w, target_h, quality);
            }
        }
        // 1.5) 虚拟显示器兼容：显示器级 WGC 失败时，改为逐窗口 WGC + Z 序合成
        if self.wgc.is_none() && !self.composite_tried {
            self.composite_tried = true;
            match super::composite::CompositeCapturer::new() {
                Ok(c) => {
                    crate::applog::info("[remote] 显示器级 WGC 不可用，启用窗口合成抓屏（虚拟显示器兼容模式）");
                    if prof {
                        eprintln!("[capture] 启用窗口合成抓屏");
                    }
                    self.composite = Some(c);
                }
                Err(e) => {
                    crate::applog::warn(&format!("[remote] 窗口合成抓屏初始化失败：{e}"));
                    if prof {
                        eprintln!("[capture] 合成抓屏初始化失败：{e}");
                    }
                }
            }
        }
        if let Some(c) = self.composite.as_mut() {
            match c.acquire(&mut self.raw, &mut self.dims) {
                Ok(_) => {
                    self.backend = "合成";
                    if !self.raw.is_empty() {
                        return self.encode(target_w, target_h, quality);
                    }
                }
                Err(e) => {
                    crate::applog::warn(&format!("[remote] 窗口合成抓屏失败，回退 DXGI：{e}"));
                    if prof {
                        eprintln!("[capture] 合成抓屏失败：{e}");
                    }
                    self.composite = None;
                }
            }
        }
        // 2) DXGI
        if !self.dxgi_tried {
            self.dxgi_tried = true;
            match dxgi_cap::DxgiDup::new() {
                Ok(d) if d.rotated => {
                    crate::applog::warn("[remote] DXGI 输出为旋转屏，回退 GDI");
                    if prof {
                        eprintln!("[capture] DXGI 输出为旋转屏，回退 GDI");
                    }
                }
                Ok(d) => self.dxgi = Some(d),
                Err(e) => {
                    crate::applog::warn(&format!("[remote] DXGI 抓屏初始化失败，回退 GDI：{e}"));
                    if prof {
                        eprintln!("[capture] DXGI 初始化失败：{e}");
                    }
                }
            }
        }
        if let Some(d) = self.dxgi.as_mut() {
            let timeout_ms = if self.raw.is_empty() { 100 } else { 0 };
            match d.acquire(timeout_ms, &mut self.raw, &mut self.dims) {
                Ok(_) => {
                    self.backend = "dxgi";
                }
                Err(e) => {
                    crate::applog::warn(&format!("[remote] DXGI 抓屏失败，回退 GDI：{e}"));
                    if prof {
                        eprintln!("[capture] DXGI acquire 失败：{e}，回退 GDI");
                    }
                    self.dxgi = None;
                }
            }
        }
        // 3) GDI：无 GPU 后端或首帧打底
        if self.dxgi.is_none() && self.wgc.is_none() && self.composite.is_none() {
            self.backend = "gdi";
            gdi_grab(&mut self.raw, &mut self.dims)?;
        } else if self.raw.is_empty() {
            let _ = gdi_grab(&mut self.raw, &mut self.dims);
        }
        self.encode(target_w, target_h, quality)
    }

    /// 输出严格为 `target_w × target_h`（手机侧选定的 16:9 分辨率）：
    /// 桌面按原宽高比等比缩放后居中放入黑底画布，不拉伸、不裁切桌面内容。
    fn encode(&self, target_w: u32, target_h: u32, quality: u8) -> Result<(Vec<u8>, u32, u32), String> {
        let (sw, sh) = (self.dims.0 as usize, self.dims.1 as usize);
        if sw == 0 || sh == 0 || self.raw.is_empty() {
            return Err("尚未捕获到画面".into());
        }
        let out_w = target_w.clamp(160, 3840).max(2);
        let out_h = target_h.clamp(90, 2160).max(2);
        let scale = (out_w as f64 / sw as f64).min(out_h as f64 / sh as f64);
        let fit_w = ((sw as f64 * scale).round() as u32).clamp(2, out_w).max(2);
        let fit_h = ((sh as f64 * scale).round() as u32).clamp(2, out_h).max(2);
        let scaled = scale_bgra_to_rgb(&self.raw, sw, sh, fit_w as usize, fit_h as usize);
        let rgb = if fit_w == out_w && fit_h == out_h {
            scaled
        } else {
            let mut canvas = vec![0u8; out_w as usize * out_h as usize * 3];
            let ox = ((out_w - fit_w) / 2) as usize;
            let oy = ((out_h - fit_h) / 2) as usize;
            let src_stride = fit_w as usize * 3;
            let dst_stride = out_w as usize * 3;
            for y in 0..fit_h as usize {
                let s = y * src_stride;
                let d = (oy + y) * dst_stride + ox * 3;
                canvas[d..d + src_stride].copy_from_slice(&scaled[s..s + src_stride]);
            }
            canvas
        };
        let mut buf: Vec<u8> = Vec::with_capacity(512 * 1024);
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(1, 100));
        enc.encode(&rgb, out_w, out_h, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("JPEG 编码失败：{e}"))?;
        Ok((buf, out_w, out_h))
    }
}

thread_local! {
    static CAPTURER: RefCell<Capturer> = RefCell::new(Capturer::new());
}

/// 抓取一帧全桌面并编码成手机侧选定的 `target_w × target_h` 画面（线程内复用同一个采集器）。
/// 返回 `(jpeg, 宽, 高)`。
pub fn capture_jpeg(target_w: u32, target_h: u32, quality: u8) -> Result<(Vec<u8>, u32, u32), String> {
    CAPTURER.with(|c| c.borrow_mut().capture(target_w, target_h, quality))
}

/// 当前线程采集后端名称（"wgc" / "dxgi" / "gdi"）。
pub fn capture_backend() -> &'static str {
    CAPTURER.with(|c| c.borrow().backend)
}

/// 当前线程采集后端 + 源分辨率（日志用）。
pub fn capture_status() -> (&'static str, u32, u32) {
    CAPTURER.with(|c| {
        let c = c.borrow();
        (c.backend, c.dims.0, c.dims.1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore]
    fn diag_disp() {
        use windows::Win32::Graphics::Direct3D11::ID3D11Device;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW, MONITORINFO};
        use windows::Win32::Foundation::{LPARAM, RECT};
        use windows::core::{BOOL, Interface};
        unsafe extern "system" fn mon_cb(h: HMONITOR, _hdc: HDC, _rc: *mut RECT, _d: LPARAM) -> BOOL {
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            let ok = GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool();
            let name = String::from_utf16_lossy(&mi.szDevice).trim_end_matches('\0').to_string();
            println!("MONITOR h={:?} name={} ok={} rect=({},{}) {}x{} primary={}", h.0, name, ok, mi.monitorInfo.rcMonitor.left, mi.monitorInfo.rcMonitor.top,
                mi.monitorInfo.rcMonitor.right - mi.monitorInfo.rcMonitor.left, mi.monitorInfo.rcMonitor.bottom - mi.monitorInfo.rcMonitor.top,
                (mi.monitorInfo.dwFlags & 1) != 0);
            BOOL(1)
        }
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(mon_cb), LPARAM(0));
            let f: IDXGIFactory1 = CreateDXGIFactory1().expect("factory");
            let mut i = 0u32;
            loop {
                let a = match f.EnumAdapters1(i) { Ok(a) => a, Err(_) => break };
                let d = a.GetDesc1().expect("desc");
                let name: String = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_string();
                println!("DXGI adapter {i}: {name} flags={:?}", d.Flags);
                let mut j = 0u32;
                loop {
                    let o = match a.EnumOutputs(j) { Ok(o) => o, Err(_) => break };
                    let od = o.GetDesc().expect("odesc");
                    let r = od.DesktopCoordinates;
                    println!("   output {j}: {} rect=({},{})-({},{}) attached={} rot={:?}", String::from_utf16_lossy(&od.DeviceName).trim_end_matches('\0'), r.left, r.top, r.right, r.bottom, od.AttachedToDesktop.as_bool(), od.Rotation);
                    j += 1;
                }
                // 试在该适配器上建 WGC
                let mut dev: Option<ID3D11Device> = None;
                let a0: windows::Win32::Graphics::Dxgi::IDXGIAdapter = a.cast().unwrap(); let res = windows::Win32::Graphics::Direct3D11::D3D11CreateDevice(Some(&a0), windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN, windows::Win32::Foundation::HMODULE::default(), windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, windows::Win32::Graphics::Direct3D11::D3D11_SDK_VERSION, Some(&mut dev), None, None);
                match res {
                    Ok(()) => {
                        if let Some(dev) = dev {
                            if let Ok(dxgi_dev) = dev.cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>() {
                                match windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev) {
                                    Ok(ins) => {
                                        let wd: Result<windows::Graphics::DirectX::Direct3D11::IDirect3DDevice, _> = ins.cast();
                                        match wd {
                                            Ok(wd) => {
                                                let interop: Result<windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop, _> = windows::core::factory::<windows::Graphics::Capture::GraphicsCaptureItem, windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop>();
                                                match interop {
                                                    Ok(it) => {
                                                        for (label, pt) in [("0,0", windows::Win32::Foundation::POINT { x: 0, y: 0 }), ("10,10", windows::Win32::Foundation::POINT { x: 10, y: 10 })] {
                                                            let hm = windows::Win32::Graphics::Gdi::MonitorFromPoint(pt, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY);
                                                            let r: Result<windows::Graphics::Capture::GraphicsCaptureItem, _> = it.CreateForMonitor(hm);
                                                            match r { Ok(item) => { let sz = item.Size(); println!("   WGC via adapter {i} MonitorFromPoint({label}) hm={:?} => OK size={:?}", hm.0, sz.map(|s| (s.Width, s.Height))); } Err(e) => println!("   WGC via adapter {i} MonitorFromPoint({label}) hm={:?} => ERR {e}", hm.0) }
                                                        }
                                                        let _ = wd;
                                                    }
                                                    Err(e) => println!("   interop factory ERR {e}"),
                                                }
                                            }
                                            Err(e) => println!("   IDirect3DDevice cast ERR {e}"),
                                        }
                                    }
                                    Err(e) => println!("   CreateDirect3D11DeviceFromDXGIDevice ERR {e}"),
                                }
                            }
                        }
                    }
                    Err(e) => println!("   D3D11CreateDevice(adapter) ERR {e}"),
                }
                i += 1;
            }
        }
    }
    #[test]
    #[ignore]
    fn wgc_watch() {
        let mut cap = Capturer::new();
        let t = std::time::Instant::now();
        let mut last_len = 0usize;
        let mut distinct = 0;
        let mut sig = move |b: &[u8]| -> u64 {
            let mut h: u64 = 1469598103934665603;
            for &x in b.iter().step_by(997) {
                h ^= x as u64;
                h = h.wrapping_mul(1099511628211);
            }
            h
        };
        let mut last = 0u64;
        while t.elapsed() < std::time::Duration::from_secs(6) {
            match cap.capture(1600, 900, 60) {
                Ok((j, w, h)) => {
                    let s = sig(&j);
                    if s != last {
                        distinct += 1;
                        last = s;
                        println!("+{:?} {} {}x{} {}KB sig={:x}", t.elapsed().as_millis(), cap.backend(), w, h, j.len() / 1024, s);
                    }
                    last_len = j.len();
                }
                Err(e) => {
                    println!("+{:?} ERR {e}", t.elapsed().as_millis());
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        println!("distinct={distinct} last={}KB", last_len / 1024);
        if let Ok((j, _, _)) = cap.capture(1600, 900, 60) {
            let _ = std::fs::write("E:\\AILancher\\rust\\results\\remote-test\\sample-wgc.jpg", &j);
        }
    }
    #[test]
    #[ignore]
    fn bench_capture_speed() {
        let mut cap = Capturer::new();
        for w in [1024u32, 1600, 1920] {
            let mut samples = Vec::new();
            let mut size = 0;
            for _ in 0..12 {
                let t = std::time::Instant::now();
                let (j, _fw, _fh) = cap.capture(w, w * 9 / 16, 60).expect("capture");
                samples.push(t.elapsed().as_secs_f64() * 1000.0);
                size = j.len();
            }
            let warm = &samples[2..];
            let avg = warm.iter().sum::<f64>() / warm.len() as f64;
            let min = warm.iter().cloned().fold(f64::MAX, f64::min);
            let max = warm.iter().cloned().fold(0.0, f64::max);
            println!("w={w}: backend={} avg={avg:.1}ms min={min:.1}ms max={max:.1}ms size={}KB", cap.backend(), size / 1024);
        }
    }
}
