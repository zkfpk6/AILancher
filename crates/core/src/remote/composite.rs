//! 虚拟显示器兼容抓屏：逐窗口 WGC 采集 + 按 Z 序合成整屏。
//!
//! 背景：GameViewer / 部分 IDD 虚拟显示器会把桌面从物理输出上摘走。此时
//! - `CreateForMonitor` 直接返回 E_INVALIDARG；
//! - DXGI 枚举不到 AttachedToDesktop 输出；
//! - GDI BitBlt 整屏全黑。
//! 但 DWM 仍然在合成每个窗口，WGC 的**窗口**捕获可用（Progman 也能抓到壁纸与图标）。
//! 因此这里用 Progman 打底，再按 Z 序把每个可见顶层窗口的最新一帧贴回去。
//!
//! 代价：窗口级捕获拿不到 Aero 阴影、鼠标指针和跨窗口的实时遮挡关系，
//! 仅作为虚拟显示器下的兜底，物理显示器仍走显示器级 WGC。
#![allow(unsafe_op_in_unsafe_fn)]

use std::time::{Duration, Instant};
use windows::core::{factory, Interface};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GW_HWNDNEXT, GWL_EXSTYLE, GetClassNameW, GetWindowTextW, GetTopWindow, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_LAYERED,
};

const MAX_WINDOWS: usize = 24;

struct WinCap {
    hwnd: HWND,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    staging: Option<ID3D11Texture2D>,
    buf: Vec<u8>,
    dims: (u32, u32),
    rect: (i32, i32, i32, i32),
    pid: u32,
    layered: bool,
    frames: u64,
}

impl WinCap {
    fn new(
        interop: &IGraphicsCaptureItemInterop,
        winrt: &IDirect3DDevice,
        hwnd: HWND,
        pid: u32,
    ) -> Result<Self, String> {
        unsafe {
            let item: GraphicsCaptureItem = interop
                .CreateForWindow(hwnd)
                .map_err(|e| format!("CreateForWindow({hwnd:?}) 失败：{e}"))?;
            let size = item.Size().map_err(|e| format!("Size 失败：{e}"))?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                winrt,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size,
            )
            .map_err(|e| format!("CreateFreeThreaded 失败：{e}"))?;
            let session = pool.CreateCaptureSession(&item).map_err(|e| format!("CreateCaptureSession 失败：{e}"))?;
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture().map_err(|e| format!("StartCapture 失败：{e}"))?;
            Ok(Self {
                hwnd,
                pool,
                session,
                staging: None,
                buf: Vec::new(),
                dims: (0, 0),
                rect: (0, 0, 0, 0),
                pid,
                layered: (GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_LAYERED.0 as i32) != 0,
                frames: 0,
            })
        }
    }

    /// 拉取最新一帧到 `buf`（BGRA 紧密排列）。返回是否有新帧。
    fn poll(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext) -> bool {
        unsafe {
            let frame = match self.pool.TryGetNextFrame() {
                Ok(f) => f,
                Err(_) => return false,
            };
            let ok = (|| -> Result<bool, String> {
                let surface = frame.Surface().map_err(|e| format!("Surface 失败：{e}"))?;
                let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(|e| format!("access 失败：{e}"))?;
                let tex: ID3D11Texture2D = access.GetInterface().map_err(|e| format!("tex 失败：{e}"))?;
                let mut td = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut td);
                if td.Width == 0 || td.Height == 0 {
                    return Ok(false);
                }
                let need_new = match self.staging.as_ref() {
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
                    let mut st: Option<ID3D11Texture2D> = None;
                    device.CreateTexture2D(&sd, None, Some(&mut st)).map_err(|e| format!("staging 失败：{e}"))?;
                    self.staging = st;
                }
                let st = self.staging.as_ref().ok_or("staging 为空")?;
                context.CopyResource(st, &tex);
                let mut m = windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(|e| format!("Map 失败：{e}"))?;
                let (w, h) = (td.Width as usize, td.Height as usize);
                let need = w * h * 4;
                if self.buf.len() != need {
                    self.buf.resize(need, 0);
                }
                let src = m.pData as *const u8;
                let pitch = m.RowPitch as usize;
                if pitch == w * 4 {
                    std::ptr::copy_nonoverlapping(src, self.buf.as_mut_ptr(), need);
                } else {
                    for y in 0..h {
                        std::ptr::copy_nonoverlapping(
                            src.add(y * pitch),
                            self.buf.as_mut_ptr().add(y * w * 4),
                            w * 4,
                        );
                    }
                }
                context.Unmap(st, 0);
                self.dims = (td.Width, td.Height);
                self.frames += 1;
                Ok(true)
            })();
            let _ = frame.Close();
            let _ = &self.session;
            ok.unwrap_or(false)
        }
    }
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn title_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn opts(hwnd: HWND) -> Option<(i32, i32, i32, i32, u32)> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let cls = class_of(hwnd);
        if cls == "Progman" || cls == "WorkerW" {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return None;
        }
        let mut r = RECT::default();
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        if !dwm_ok && GetWindowRect(hwnd, &mut r).is_err() {
            return None;
        }
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w < 8 || h < 8 {
            return None;
        }
        Some((r.left, r.top, w, h, pid_of(hwnd)))
    }
}

pub struct CompositeCapturer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
    interop: IGraphicsCaptureItemInterop,
    progman: Option<WinCap>,
    base: Vec<u8>,
    base_dims: (u32, u32),
    base_ready: bool,
    base_at: Instant,
    wins: Vec<WinCap>,
    composed: Vec<u8>,
    dims: (u32, u32),
    dirty: bool,
    dump_count: u32,
    wallpaper: Option<(u32, u32, Vec<u8>)>,
}

impl CompositeCapturer {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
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
            let dxgi: IDXGIDevice = device.cast().map_err(|e| format!("IDXGIDevice 失败：{e}"))?;
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi).map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice 失败：{e}"))?;
            let winrt: IDirect3DDevice = inspectable.cast().map_err(|e| format!("IDirect3DDevice 失败：{e}"))?;
            let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .map_err(|e| format!("CaptureItemInterop 失败：{e}"))?;
            let progman_hwnd = FindWindowW(windows::core::w!("Progman"), None).unwrap_or_default();
            if progman_hwnd.0.is_null() {
                return Err("找不到 Progman 桌面窗口".into());
            }
            let progman = WinCap::new(&interop, &winrt, progman_hwnd, 0).ok();
            if progman.is_none() {
                return Err("Progman 窗口捕获初始化失败".into());
            }
            Ok(Self {
                device,
                context,
                winrt,
                interop,
                progman,
                base: Vec::new(),
                base_dims: (0, 0),
                base_ready: false,
                base_at: Instant::now() - Duration::from_secs(9),
                wins: Vec::new(),
                composed: Vec::new(),
                dims: (0, 0),
                dirty: true,
                dump_count: 0,
                wallpaper: load_wallpaper(),
            })
        }
    }

    /// 先把系统壁纸铺满底图：虚拟显示器/壁纸引擎环境下 Progman 往往只画图标不画壁纸。
    fn paint_wallpaper(&mut self) {
        paint_wallpaper(&mut self.base, self.base_dims, self.wallpaper.as_ref());
    }

    /// 壁纸打底 + Progman 前景（图标/文字）。Progman 的黑底代表“此处没内容”，保留下层壁纸。
    fn apply_desktop_frame(&mut self, src: &[u8]) {
        apply_desktop_frame(&mut self.base, src, self.base_dims, self.wallpaper.as_ref());
    }

    /// 采一帧合成画面；返回值同 WGC：true 有新画面（`raw` 已更新），false 无变化。
    pub fn acquire(&mut self, raw: &mut Vec<u8>, dims: &mut (u32, u32)) -> Result<bool, String> {
        let dbg = std::env::var_os("AIL_COMPOSITE_DEBUG").is_some();
        let (vx, vy, vw, vh) = super::capture::virtual_screen();
        if vw <= 0 || vh <= 0 {
            return Err("无法获取虚拟桌面尺寸".into());
        }
        if self.base_dims != (vw as u32, vh as u32) {
            self.base_dims = (vw as u32, vh as u32);
            self.base = vec![0u8; vw as usize * vh as usize * 4];
            self.paint_wallpaper();
            self.dirty = true;
        }

        // 0) 首帧预热：Progman 的帧池要几十毫秒才出第一帧，等它拿到壁纸再合成，避免先推一张纯黑。
        if !self.base_ready {
            if let Some(p) = self.progman.as_mut() {
                for _ in 0..60 {
                    let got = p.poll(&self.device, &self.context);
                    if got && p.dims == self.base_dims && p.buf.len() == self.base.len() && !frame_blank(&p.buf) {
                        self.base.copy_from_slice(&p.buf);
                        self.base_ready = true;
                        self.base_at = Instant::now();
                        self.dirty = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
            }
        }

        // 1) 桌面底层：Progman，2 秒刷新一次（壁纸/图标变化不频繁）。
        //    注意：Progman 被应用窗口盖住时 WGC 会吐出全黑帧，直接覆盖会把壁纸抹掉，必须拒收。
        if let Some(p) = self.progman.as_mut() {
            let got = p.poll(&self.device, &self.context);
            if dbg {
                eprintln!("[composite] progman got={got} pdims={:?} base_dims={:?} blen={} plen={}", p.dims, self.base_dims, self.base.len(), p.buf.len());
            }
            if got && p.dims.0 > 0 && p.dims.1 > 0 {
                if self.base.len() == p.buf.len() && p.dims == self.base_dims {
                    if !frame_blank(&p.buf) {
                        apply_desktop_frame(&mut self.base, &p.buf, self.base_dims, self.wallpaper.as_ref());
                        self.base_ready = true;
                        self.base_at = Instant::now();
                        self.dirty = true;
                    }
                    if dbg {
                        let s: u64 = p.buf.iter().step_by(4001).map(|&b| b as u64).sum();
                        eprintln!("[composite] base candidate sample_sum={s} blank={}", frame_blank(&p.buf));
                    }
                }
            }
            if self.base_at.elapsed() > Duration::from_secs(2) {
                self.base_at = Instant::now();
                let _ = p.poll(&self.device, &self.context);
                if p.dims == self.base_dims && self.base.len() == p.buf.len() && !frame_blank(&p.buf) {
                    apply_desktop_frame(&mut self.base, &p.buf, self.base_dims, self.wallpaper.as_ref());
                    self.dirty = true;
                }
            }
        }

        // 2) 枚举可见顶层窗口（Z 序：从上到下）
        let mut list: Vec<(HWND, i32, i32, i32, i32, u32)> = Vec::new();
        unsafe {
            let mut h = GetTopWindow(None).unwrap_or_default();
            while !h.0.is_null() && list.len() < MAX_WINDOWS {
                if let Some((x, y, w, hh, pid)) = opts(h) {
                    // 全屏的壁纸/NVIDIA 叠加层会把整屏盖成桌面壁纸（它们抓到的是合成后的底图），
                    // 壁纸已由 Progman 底层提供，这里跳过，避免把应用窗口盖掉。
                    let cls = class_of(h);
                    let title = title_of(h);
                    let fullscreen = w as f64 >= vw as f64 * 0.95 && hh as f64 >= vh as f64 * 0.95;
                    if !((cls == "CEF-OSC-WIDGET" || title.contains("NVIDIA GeForce Overlay")) && fullscreen) {
                        list.push((h, x, y, w, hh, pid));
                    }
                }
                h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
            }
        }
        // 过滤：和桌面同尺寸的窗口（壁纸类/全屏覆盖层）放在最底下没有意义，但保留全屏应用
        // 不在屏幕内的窗口跳过
        list.retain(|&(_, x, y, w, h, _)| x < vx + vw && y < vy + vh && x + w > vx && y + h > vy);
        if dbg {
            eprintln!("[composite] screen=({vx},{vy},{vw},{vh}) windows={} {:?}", list.len(), list.iter().map(|(h, x, y, w, hh, _)| (format!("{h:?}"), class_of(*h), x, y, w, hh)).collect::<Vec<_>>());
        }

        // 3) 复用/创建窗口捕获
        let old = std::mem::take(&mut self.wins);
        let mut old: Vec<WinCap> = old;
        let mut next: Vec<WinCap> = Vec::with_capacity(list.len());
        let mut new_order = Vec::with_capacity(list.len());
        for (hwnd, x, y, w, h, pid) in &list {
            let pos = old.iter().position(|c| c.hwnd == *hwnd);
            let mut cap = match pos {
                Some(i) => old.remove(i),
                None => match WinCap::new(&self.interop, &self.winrt, *hwnd, *pid) {
                    Ok(c) => {
                        self.dirty = true;
                        c
                    }
                    Err(_) => continue,
                },
            };
            if cap.rect != (*x, *y, *w, *h) {
                cap.rect = (*x, *y, *w, *h);
                self.dirty = true;
            }
            if cap.poll(&self.device, &self.context) {
                self.dirty = true;
            }
            if dbg {
                let s: u64 = cap.buf.iter().step_by(4001).map(|&b| b as u64).sum();
                eprintln!("[composite] win {:?} rect={:?} dims={:?} frames={} buflen={} sum={}", hwnd, cap.rect, cap.dims, cap.frames, cap.buf.len(), s);
            }
            new_order.push((*hwnd, *x, *y, *w, *h));
            next.push(cap);
        }
        self.wins = next;

        // 首帧预热：窗口帧池同样要几十毫秒；等所有窗口都拿到第一帧再合成，避免首屏缺窗口。
        if self.wins.iter().any(|c| c.dims.0 == 0) {
            let dev = &self.device;
            let ctx = &self.context;
            for _ in 0..25 {
                let mut all = true;
                for c in self.wins.iter_mut() {
                    if c.dims.0 == 0 {
                        if c.poll(dev, ctx) {
                            self.dirty = true;
                        }
                    }
                    if c.dims.0 == 0 {
                        all = false;
                    }
                }
                if all {
                    break;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }

        if self.dims != (vw as u32, vh as u32) {
            self.dims = (vw as u32, vh as u32);
            self.composed = self.base.clone();
            self.dirty = true;
        }
        if !self.dirty {
            return Ok(false);
        }

        // 4) 合成：底 → 顶（list 是从上到下，反向贴）
        if self.composed.len() != self.base.len() {
            self.composed = self.base.clone();
        } else {
            self.composed.copy_from_slice(&self.base);
        }
        let dw = vw as usize;
        let dh = vh as usize;
        for (i, cap) in self.wins.iter().enumerate().rev() {
            let (_, x, y, w, h) = new_order[i];
            blit_bgra(&mut self.composed, dw, dh, &cap.buf, cap.dims.0 as usize, cap.dims.1 as usize, x - vx, y - vy, w as usize, h as usize, !cap.layered);
        }
        self.dirty = false;
        if dbg {
            let mut nz = 0usize;
            let mut n = 0usize;
            for i in (0..self.composed.len() / 4).step_by(2000) {
                n += 1;
                if self.composed[i * 4] | self.composed[i * 4 + 1] | self.composed[i * 4 + 2] != 0 {
                    nz += 1;
                }
            }
            eprintln!("[composite] composed nonblack={nz}/{n}");
            let px = ((424 + 616) * dw + (958 + 962)) * 4;
            let b = &self.composed[px..px + 4];
            eprintln!("[composite] center-px bgra={:?}", b);
        }
        if std::env::var_os("AIL_COMPOSITE_DUMP").is_some() {
            // 诊断：每 40 次合成落一张 BMP，便于对比进程内外合成结果
            self.dump_count += 1;
            if self.dump_count % 40 == 1 {
                if let Ok(mut f) = std::fs::File::create(r"E:\AILancher\build\evidence\v2.5.2\app_composite.bmp") {
                    use std::io::Write;
                    let row = dw * 4;
                    let hdr = 54usize + row * dh;
                    let mut h = [0u8; 54];
                    h[0] = b'B'; h[1] = b'M';
                    h[2..6].copy_from_slice(&(hdr as u32).to_le_bytes());
                    h[10..14].copy_from_slice(&54u32.to_le_bytes());
                    h[14..18].copy_from_slice(&40u32.to_le_bytes());
                    h[18..22].copy_from_slice(&(dw as i32).to_le_bytes());
                    h[22..26].copy_from_slice(&(dh as i32).to_le_bytes());
                    h[26..28].copy_from_slice(&1u16.to_le_bytes());
                    h[28..30].copy_from_slice(&32u16.to_le_bytes());
                    let _ = f.write_all(&h);
                    for y in (0..dh).rev() {
                        let _ = f.write_all(&self.composed[y * row..(y + 1) * row]);
                    }
                }
            }
        }
        if raw.len() != self.composed.len() {
            raw.resize(self.composed.len(), 0);
        }
        raw.copy_from_slice(&self.composed);
        *dims = self.dims;
        Ok(true)
    }
}

fn paint_wallpaper(base: &mut [u8], (dw, dh): (u32, u32), wp: Option<&(u32, u32, Vec<u8>)>) {
    if dw == 0 || dh == 0 || base.len() != (dw as usize * dh as usize * 4) {
        return;
    }
    base.fill(0);
    let Some((ww, wh, wb)) = wp else { return };
    if *ww == 0 || *wh == 0 {
        return;
    }
    for y in 0..dh as usize {
        let sy = y * (*wh as usize) / dh as usize;
        for x in 0..dw as usize {
            let sx = x * (*ww as usize) / dw as usize;
            let s = (sy * (*ww as usize) + sx) * 4;
            let d = (y * dw as usize + x) * 4;
            base[d..d + 4].copy_from_slice(&wb[s..s + 4]);
        }
    }
}

fn apply_desktop_frame(base: &mut [u8], src: &[u8], dims: (u32, u32), wp: Option<&(u32, u32, Vec<u8>)>) {
    paint_wallpaper(base, dims, wp);
    let n = base.len().min(src.len()) / 4;
    for i in 0..n {
        let s = i * 4;
        if src[s] | src[s + 1] | src[s + 2] > 8 {
            base[s..s + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
}

/// 读取系统壁纸文件并转成 BGRA，用于给虚拟显示器环境补底图。
fn load_wallpaper() -> Option<(u32, u32, Vec<u8>)> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, pv: *mut core::ffi::c_void, ini: u32) -> i32;
    }
    let mut buf = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(0x0073, buf.len() as u32, buf.as_mut_ptr() as *mut _, 0);
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
    if end == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..end]);
    let img = image::open(&path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut out = img.into_raw();
    for px in out.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    Some((w, h, out))
}

/// 判断一帧是否近似全黑（Progman 被遮挡时 WGC 会回全黑帧，不能用它覆盖壁纸底图）。
fn frame_blank(buf: &[u8]) -> bool {
    let mut hits = 0u32;
    let mut n = 0u32;
    let mut i = 0usize;
    while i + 2 < buf.len() {
        n += 1;
        if buf[i] | buf[i + 1] | buf[i + 2] > 8 {
            hits += 1;
        }
        i += 4093;
    }
    n == 0 || hits * 100 < n
}

/// 探针辅助：抓指定窗口若干帧，返回尺寸与 BGRA。
pub fn shot_window(hwnd: HWND, tries: usize) -> Result<(u32, u32, Vec<u8>), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, Default::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&levels), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)).map_err(|e| e.to_string())?;
        let device = device.ok_or("device null")?;
        let context = context.ok_or("context null")?;
        let dxgi: IDXGIDevice = device.cast().map_err(|e| e.to_string())?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi).map_err(|e| e.to_string())?;
        let winrt: IDirect3DDevice = inspectable.cast().map_err(|e| e.to_string())?;
        let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|e| e.to_string())?;
        let mut cap = WinCap::new(&interop, &winrt, hwnd, 0)?;
        for _ in 0..tries * 20 {
            if cap.poll(&device, &context) && cap.dims.0 > 0 {
                return Ok((cap.dims.0, cap.dims.1, cap.buf.clone()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("no frame".into())
    }
}

/// 把 BGRA 写成 32 位 BMP（自下而上）。
pub fn save_bmp(path: &str, w: u32, h: u32, bgra: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let row = w as usize * 4;
    let mut f = std::fs::File::create(path)?;
    let mut hdr = [0u8; 54];
    hdr[0] = b'B';
    hdr[1] = b'M';
    hdr[2..6].copy_from_slice(&((54 + row * h as usize) as u32).to_le_bytes());
    hdr[10..14].copy_from_slice(&54u32.to_le_bytes());
    hdr[14..18].copy_from_slice(&40u32.to_le_bytes());
    hdr[18..22].copy_from_slice(&(w as i32).to_le_bytes());
    hdr[22..26].copy_from_slice(&(h as i32).to_le_bytes());
    hdr[26..28].copy_from_slice(&1u16.to_le_bytes());
    hdr[28..30].copy_from_slice(&32u16.to_le_bytes());
    f.write_all(&hdr)?;
    for y in (0..h as usize).rev() {
        let end = (y + 1) * row;
        if end <= bgra.len() {
            f.write_all(&bgra[y * row..end])?;
        }
    }
    Ok(())
}

/// 把窗口 BGRA 贴到桌面画布，按 alpha 混合；`w/h` 用于对齐（窗口纹理可能比 DWM 矩形略大/小）。
#[allow(clippy::too_many_arguments)]
fn blit_bgra(dst: &mut [u8], dw: usize, dh: usize, src: &[u8], sw: usize, sh: usize, ox: i32, oy: i32, w: usize, h: usize, opaque: bool) {
    if sw == 0 || sh == 0 || w == 0 || h == 0 {
        return;
    }
    let scale_x = sw as f64 / w as f64;
    let scale_y = sh as f64 / h as f64;
    for row in 0..h {
        let dy = oy + row as i32;
        if dy < 0 || dy >= dh as i32 {
            continue;
        }
        let sy = ((row as f64 + 0.5) * scale_y).floor() as usize;
        if sy >= sh {
            continue;
        }
        for col in 0..w {
            let dx = ox + col as i32;
            if dx < 0 || dx >= dw as i32 {
                continue;
            }
            let sx = ((col as f64 + 0.5) * scale_x).floor() as usize;
            if sx >= sw {
                continue;
            }
            let s = (sy * sw + sx) * 4;
            let d = (dy as usize * dw + dx as usize) * 4;
            let a = if opaque { 255 } else { src[s + 3] as u32 };
            if a == 0 {
                continue;
            }
            if a == 255 {
                dst[d] = src[s];
                dst[d + 1] = src[s + 1];
                dst[d + 2] = src[s + 2];
                dst[d + 3] = 255;
            } else {
                let ia = 255 - a;
                for c in 0..3 {
                    dst[d + c] = ((src[s + c] as u32 * a + dst[d + c] as u32 * ia) / 255) as u8;
                }
                dst[d + 3] = 255;
            }
        }
    }
}



