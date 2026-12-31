//! Capture-safe (`WDA_NONE`) 1:1 Windows 11 desktop backdrop compositor via direct Z-order
//! borderless `Windows.Graphics.Capture` (`CreateForWindow`) of underlying windows + `Progman`.
//!
//! Upgrades over Gen-1/Gen-2:
//! - Disk-cached `quad.hlsl` via [`super::shader_cache`].
//! - Full occlusion detection (`is_fully_occluded`): pauses WGC immediately when hidden behind a
//!   maximized/fullscreen window (0% idle GPU even when unfocused and unminimized!).
//! - Smart translucency classification: restores the 0.01 ms zero-shader `CopySubresourceRegion`
//!   fast path behind opaque Chromium/Edge/VS Code/Firefox/Explorer windows while preserving
//!   alpha compositing for layered & `DirectComposition` glass windows.

use super::shader_cache;
use crate::error::{GlassError, Result};
use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::{
    Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
    Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC,
        D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BOX,
        D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER,
        D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
        D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
        ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
        ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
        ID3D11VertexShader,
    },
    Dxgi::{
        Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        IDXGIDevice,
    },
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

type H = isize;

const GW_HWNDNEXT: u32 = 2;
const GW_HWNDPREV: u32 = 3;
const GWL_EXSTYLE: i32 = -20;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
const LWA_ALPHA: u32 = 0x0000_0002;
const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_CLOAKED: u32 = 14;
const MAX_ACTIVE_LAYERS: usize = 5;
const MAX_CACHED_SLOTS: usize = 12;
const QUAD_HLSL: &[u8] = include_bytes!("quad.hlsl");

/// Physical screen-space desktop rectangle `(left, top, right, bottom)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    pub fn covers(self, target: Self) -> bool {
        self.left <= target.left
            && self.top <= target.top
            && self.right >= target.right
            && self.bottom >= target.bottom
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmGetWindowAttribute(hwnd: H, attr: u32, val: *mut c_void, sz: u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn FindWindowW(cls: *const u16, title: *const u16) -> H;
    fn GetWindow(hwnd: H, cmd: u32) -> H;
    fn GetWindowRect(hwnd: H, r: *mut ScreenRect) -> i32;
    fn GetWindowLongW(hwnd: H, idx: i32) -> i32;
    fn GetLayeredWindowAttributes(hwnd: H, key: *mut u32, alpha: *mut u8, flags: *mut u32) -> i32;
    fn GetWindowThreadProcessId(hwnd: H, pid: *mut u32) -> u32;
    fn GetClassNameW(hwnd: H, buf: *mut u16, max: i32) -> i32;
    fn IsWindow(hwnd: H) -> i32;
    fn IsWindowVisible(hwnd: H) -> i32;
    fn IsIconic(hwnd: H) -> i32;
}

fn extended_bounds(hwnd: H) -> Option<ScreenRect> {
    let mut r = ScreenRect::default();
    // SAFETY: `r` is a valid stack `ScreenRect` matching Win32 `RECT` layout.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size_of::<ScreenRect>() as u32,
        )
    };
    if hr == 0 && r.width() > 0 && r.height() > 0 {
        return Some(r);
    }
    // SAFETY: `r` is a valid stack `ScreenRect` matching Win32 `RECT` layout.
    if unsafe { GetWindowRect(hwnd, &raw mut r) } != 0 && r.width() > 0 && r.height() > 0 {
        return Some(r);
    }
    None
}

fn class_name(hwnd: H) -> String {
    let mut buf = [0u16; 96];
    // SAFETY: `buf` has valid writable length `buf.len()`.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())])
    }
}

fn is_ignored_shell_helper(cls: &str) -> bool {
    matches!(
        cls,
        "EdgeUiInputTopWndClass"
            | "EdgeUiInputWndClass"
            | "DummyDWMListenerWindow"
            | "ForegroundStaging"
            | "Shell_InputSwitchTopLevelWindow"
            | "Shell_InputSwitchDismissOverlay"
            | "ApplicationManager_DesktopShellWindow"
            | "MultitaskingViewFrame"
            | "TaskListThumbnailWnd"
            | "NarratorHelperWindow"
            | "MSCTFIME UI"
            | "IME"
            | "tooltips_class32"
    )
}

/// Known opaque top-level hosts that carry `WS_EX_NOREDIRECTIONBITMAP` on Windows 11 but paint
/// fully opaque client areas (restores 0.01 ms zero-shader `CopySubresourceRegion` behind Chrome/Edge/VS Code/Firefox/Explorer).
fn is_known_opaque_noredir_class(cls: &str) -> bool {
    matches!(
        cls,
        "Progman"
            | "WorkerW"
            | "Chrome_WidgetWin_1"
            | "MozillaWindowClass"
            | "CabinetWClass"
            | "ConsoleWindowClass"
    )
}

fn make_vram_tex(dev: &ID3D11Device, w: u32, h: u32, bind: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w.max(1),
        Height: h.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        ..Default::default()
    };
    let mut tex = None;
    // SAFETY: `desc` is initialized; `tex` receives the created COM pointer on success.
    unsafe {
        dev.CreateTexture2D(&raw const desc, None, Some(&raw mut tex))?;
    }
    tex.ok_or_else(|| GlassError::platform("CreateTexture2D returned null"))
}

struct QuadBlitter {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: [Option<ID3D11Buffer>; 1],
    sampler: [Option<ID3D11SamplerState>; 1],
    blend: ID3D11BlendState,
}

impl QuadBlitter {
    fn new(dev: &ID3D11Device, cache_dir: Option<&Path>) -> Result<Self> {
        let cache_file = cache_dir.map(|d| d.join("quad-shader.dxbc"));
        let entries = [
            (b"vs_quad\0".as_slice(), b"vs_5_0\0".as_slice()),
            (b"ps_quad\0", b"ps_5_0\0"),
        ];
        let (blobs, from_cache) =
            shader_cache::load_or_compile(cache_file.as_deref(), QUAD_HLSL, entries)?;
        let (vs, ps) = match Self::create_shaders(dev, &blobs) {
            Ok(pair) => pair,
            Err(_) if from_cache => {
                let fresh =
                    shader_cache::recompile_and_cache(cache_file.as_deref(), QUAD_HLSL, entries)?;
                Self::create_shaders(dev, &fresh)?
            }
            Err(e) => return Err(e),
        };
        let (mut cb, mut sampler, mut blend) = (None, None, None);
        // SAFETY: All D3D11 descriptors are fully initialized for `dev`.
        unsafe {
            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: 32,
                BindFlags: windows::Win32::Graphics::Direct3D11::D3D11_BIND_CONSTANT_BUFFER.0
                    as u32,
                ..Default::default()
            };
            dev.CreateBuffer(&raw const cb_desc, None, Some(&raw mut cb))?;
            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            dev.CreateSamplerState(&raw const samp_desc, Some(&raw mut sampler))?;
            let mut bdesc = D3D11_BLEND_DESC::default();
            bdesc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            dev.CreateBlendState(&raw const bdesc, Some(&raw mut blend))?;
        }
        Ok(Self {
            vs,
            ps,
            cb: [cb],
            sampler: [sampler],
            blend: blend.ok_or_else(|| GlassError::platform("CreateBlendState returned null"))?,
        })
    }

    fn create_shaders(
        dev: &ID3D11Device,
        blobs: &[Vec<u8>; 2],
    ) -> Result<(ID3D11VertexShader, ID3D11PixelShader)> {
        let (mut vs, mut ps) = (None, None);
        // SAFETY: `blobs` contain compiled SM 5.0 DXBC bytecode slices.
        unsafe {
            dev.CreateVertexShader(&blobs[0], None, Some(&raw mut vs))?;
            dev.CreatePixelShader(&blobs[1], None, Some(&raw mut ps))?;
        }
        Ok((
            vs.ok_or_else(|| GlassError::Shader("CreateVertexShader returned null".into()))?,
            ps.ok_or_else(|| GlassError::Shader("CreatePixelShader returned null".into()))?,
        ))
    }
}

struct WindowSlot {
    hwnd: H,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: (u32, u32),
    cached_tex: Option<ID3D11Texture2D>,
    cached_srv: Option<ID3D11ShaderResourceView>,
    cached_size: (u32, u32),
    has_frame: bool,
    last_used: Instant,
}

impl WindowSlot {
    fn open(hwnd: H, rt_dev: &IDirect3DDevice) -> Result<Self> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: `hwnd` is a top-level Win32 window handle verified visible.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(hwnd as *mut _))? };
        let sz = item.Size()?;
        if sz.Width <= 0 || sz.Height <= 0 {
            return Err(GlassError::platform("WGC item has zero dimensions"));
        }
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            rt_dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            sz,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        // Strictly require borderless capture so older Windows builds never show yellow borders.
        session.SetIsBorderRequired(false)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        session.StartCapture()?;
        Ok(Self {
            hwnd,
            pool,
            session,
            pool_size: (sz.Width as u32, sz.Height as u32),
            cached_tex: None,
            cached_srv: None,
            cached_size: (0, 0),
            has_frame: false,
            last_used: Instant::now(),
        })
    }

    fn sync_pool_size(&mut self, rt_dev: &IDirect3DDevice, w: i32, h: i32) {
        let target = (w.max(1) as u32, h.max(1) as u32);
        if self.pool_size != target {
            let _ = self.pool.Recreate(
                rt_dev,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                SizeInt32 {
                    Width: target.0 as i32,
                    Height: target.1 as i32,
                },
            );
            self.pool_size = target;
        }
    }

    fn drain_latest(&mut self, dev: &ID3D11Device, ctx: &ID3D11DeviceContext) -> bool {
        let mut latest = None;
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            if let Some(prev) = latest.replace(frame) {
                let _ = prev.Close();
            }
        }
        let Some(frame) = latest else {
            return false;
        };

        let copied = (|| -> Result<()> {
            let surf = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surf.cast()?;
            // SAFETY: `access` wraps a D3D11 texture backed by the same `ID3D11Device`.
            let src_tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let mut sdesc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: `sdesc` is a valid out-struct.
            unsafe { src_tex.GetDesc(&raw mut sdesc) };
            let (sw, sh) = (sdesc.Width, sdesc.Height);
            if sw == 0 || sh == 0 {
                return Ok(());
            }
            if self.cached_size != (sw, sh) || self.cached_tex.is_none() {
                let tex = make_vram_tex(dev, sw, sh, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
                let mut srv = None;
                // SAFETY: `tex` is a valid SRV-bound texture on `dev`.
                unsafe {
                    dev.CreateShaderResourceView(&tex, None, Some(&raw mut srv))?;
                }
                self.cached_tex = Some(tex);
                self.cached_srv = srv;
                self.cached_size = (sw, sh);
            }
            if let Some(dst) = self.cached_tex.as_ref() {
                // SAFETY: Both textures share identical format and dimensions on `dev`.
                unsafe {
                    ctx.CopyResource(dst, &src_tex);
                }
                self.has_frame = true;
            }
            Ok(())
        })()
        .is_ok();

        let _ = frame.Close();
        copied
    }
}

impl Drop for WindowSlot {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layer {
    hwnd: H,
    rect: ScreenRect,
    translucent: bool,
}

/// Zero-copy WGC Z-order backdrop capture engine.
pub struct DesktopCapture {
    host_hwnd: H,
    our_pid: u32,
    dev: ID3D11Device,
    rt_dev: IDirect3DDevice,
    blitter: QuadBlitter,
    slots: Vec<WindowSlot>,
    failed: Vec<(H, Instant)>,
    /// Razor-sharp 1:1 VRAM composite matching the host window bounds.
    pub crop_tex: ID3D11Texture2D,
    pub crop_srv: Option<ID3D11ShaderResourceView>,
    crop_rtv: Option<ID3D11RenderTargetView>,
    crop_size: (u32, u32),
    last_host_rect: ScreenRect,
    last_layers: Vec<Layer>,
    last_layer_scan: Option<Instant>,
    drag_z_cache: Vec<Layer>,
    drag_z_cache_at: Option<Instant>,
    has_frame: bool,
}

impl DesktopCapture {
    /// Initializes WGC backdrop capture attached to `host_hwnd` and `dev`.
    pub fn new(
        host_hwnd: H,
        dev: &ID3D11Device,
        w: u32,
        h: u32,
        cache_dir: Option<&Path>,
    ) -> Result<Self> {
        let w = w.max(1);
        let h = h.max(1);
        let dxgi: IDXGIDevice = dev.cast()?;
        // SAFETY: `dxgi` is a valid COM `IDXGIDevice` owned by `dev`.
        let insp = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
        let rt_dev: IDirect3DDevice = insp.cast()?;

        let blitter = QuadBlitter::new(dev, cache_dir)?;
        let bind = (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32;
        let crop_tex = make_vram_tex(dev, w, h, bind)?;
        let mut crop_srv = None;
        let mut crop_rtv = None;
        // SAFETY: `crop_tex` is bound for both SRV and RTV on `dev`.
        unsafe {
            dev.CreateShaderResourceView(&crop_tex, None, Some(&raw mut crop_srv))?;
            dev.CreateRenderTargetView(&crop_tex, None, Some(&raw mut crop_rtv))?;
        }

        Ok(Self {
            host_hwnd,
            // SAFETY: `GetCurrentProcessId` is always safe to call.
            our_pid: unsafe { GetCurrentProcessId() },
            dev: dev.clone(),
            rt_dev,
            blitter,
            slots: Vec::new(),
            failed: Vec::new(),
            crop_tex,
            crop_srv,
            crop_rtv,
            crop_size: (w, h),
            last_host_rect: ScreenRect::default(),
            last_layers: Vec::new(),
            last_layer_scan: None,
            drag_z_cache: Vec::new(),
            drag_z_cache_at: None,
            has_frame: false,
        })
    }

    pub fn has_valid_frame(&self) -> bool {
        self.has_frame
    }

    pub fn crop_size(&self) -> (u32, u32) {
        self.crop_size
    }

    pub fn last_host_size(&self) -> (u32, u32) {
        (
            self.last_host_rect.width() as u32,
            self.last_host_rect.height() as u32,
        )
    }

    /// Resizes `crop_tex`, smoothly blitting the previous live backdrop so DPI changes never flash black.
    pub fn resize(&mut self, ctx: &ID3D11DeviceContext, w: u32, h: u32) -> Result<()> {
        let w = w.max(1);
        let h = h.max(1);
        if self.crop_size == (w, h) {
            return Ok(());
        }
        let bind = (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32;
        let crop_tex = make_vram_tex(&self.dev, w, h, bind)?;
        let mut crop_srv = None;
        let mut crop_rtv = None;
        // SAFETY: `crop_tex` is bound for SRV and RTV on `self.dev`.
        unsafe {
            self.dev
                .CreateShaderResourceView(&crop_tex, None, Some(&raw mut crop_srv))?;
            self.dev
                .CreateRenderTargetView(&crop_tex, None, Some(&raw mut crop_rtv))?;
        }
        if self.has_frame
            && let Some(old_srv) = self.crop_srv.as_ref()
            && let Some(new_rtv) = crop_rtv.as_ref()
            && let Some(cb) = self.blitter.cb[0].as_ref()
        {
            let full_quad = [0.0f32, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0];
            // SAFETY: Valid D3D11 resources owned by `self.dev`.
            unsafe {
                ctx.OMSetRenderTargets(Some(&[Some(new_rtv.clone())]), None);
                ctx.OMSetBlendState(None, None, 0xffff_ffff);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: w as f32,
                    Height: h as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                ctx.VSSetShader(&self.blitter.vs, None);
                ctx.VSSetConstantBuffers(0, Some(&self.blitter.cb));
                ctx.PSSetShader(&self.blitter.ps, None);
                ctx.PSSetSamplers(0, Some(&self.blitter.sampler));
                ctx.UpdateSubresource(cb, 0, None, full_quad.as_ptr().cast(), 0, 0);
                ctx.PSSetShaderResources(0, Some(&[Some(old_srv.clone())]));
                ctx.Draw(4, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(None, None);
            }
        }
        self.crop_tex = crop_tex;
        self.crop_srv = crop_srv;
        self.crop_rtv = crop_rtv;
        self.crop_size = (w, h);
        self.last_host_rect = ScreenRect::default();
        Ok(())
    }

    /// Forces an immediate Z-order and geometry refresh (called on cross-monitor `WM_DPICHANGED`).
    pub fn invalidate_geometry(&mut self) {
        self.last_host_rect = ScreenRect::default();
        self.last_layer_scan = None;
        self.drag_z_cache.clear();
        self.drag_z_cache_at = None;
    }

    /// Releases all WGC capture sessions when minimized, hidden, occluded, opaque, or disabled.
    pub fn deactivate(&mut self) {
        self.slots.clear();
        self.last_layers.clear();
        self.drag_z_cache.clear();
        self.last_host_rect = ScreenRect::default();
        self.has_frame = false;
    }

    /// Returns `true` if an opaque visible window strictly above `host_hwnd` completely covers it.
    #[must_use]
    pub fn is_host_occluded(&self) -> bool {
        extended_bounds(self.host_hwnd).is_some_and(|r| self.is_fully_occluded(r))
    }

    /// Returns true if an opaque visible window strictly above `host_hwnd` completely covers `host_rect`.
    fn is_fully_occluded(&self, host_rect: ScreenRect) -> bool {
        // SAFETY: `GetWindow` traverses the Win32 top-level Z-order safely.
        let mut cur = unsafe { GetWindow(self.host_hwnd, GW_HWNDPREV) };
        let mut guard = 0usize;
        while cur != 0 && guard < 256 {
            guard += 1;
            // SAFETY: Valid Win32 HWND query calls.
            let prev = unsafe { GetWindow(cur, GW_HWNDPREV) };
            let occludes = (|| -> bool {
                // SAFETY: Valid Win32 HWND query calls.
                if unsafe { IsWindowVisible(cur) == 0 || IsIconic(cur) != 0 } {
                    return false;
                }
                let mut pid = 0u32;
                // SAFETY: `pid` is a valid out-pointer.
                unsafe {
                    let _ = GetWindowThreadProcessId(cur, &raw mut pid);
                }
                if pid == self.our_pid {
                    return false;
                }
                let mut cloaked = 0i32;
                // SAFETY: `cloaked` is a valid 4-byte out-pointer.
                unsafe {
                    let _ = DwmGetWindowAttribute(cur, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
                }
                if cloaked != 0 {
                    return false;
                }
                // SAFETY: `GWL_EXSTYLE` query is safe for any valid HWND.
                let ex = unsafe { GetWindowLongW(cur, GWL_EXSTYLE) } as u32;
                if (ex & WS_EX_LAYERED) != 0 {
                    return false;
                }
                let Some(rect) = extended_bounds(cur) else {
                    return false;
                };
                if !rect.covers(host_rect) {
                    return false;
                }
                let cls = class_name(cur);
                if is_ignored_shell_helper(&cls) {
                    return false;
                }
                (ex & WS_EX_NOREDIRECTIONBITMAP) == 0 || is_known_opaque_noredir_class(&cls)
            })();
            if occludes {
                return true;
            }
            cur = prev;
        }
        false
    }

    fn inspect_layer(&self, cur: H, filter_rect: Option<ScreenRect>) -> Option<(Layer, bool)> {
        // SAFETY: Valid Win32 HWND query calls.
        if unsafe { IsWindowVisible(cur) == 0 || IsIconic(cur) != 0 } {
            return None;
        }
        let mut pid = 0u32;
        // SAFETY: `pid` is a valid out-pointer.
        unsafe {
            let _ = GetWindowThreadProcessId(cur, &raw mut pid);
        }
        if pid == self.our_pid {
            return None;
        }
        let mut cloaked = 0i32;
        // SAFETY: `cloaked` is a valid 4-byte out-pointer.
        unsafe {
            let _ = DwmGetWindowAttribute(cur, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        }
        if cloaked != 0 {
            return None;
        }
        // SAFETY: `GWL_EXSTYLE` query is safe.
        let ex = unsafe { GetWindowLongW(cur, GWL_EXSTYLE) } as u32;
        if ex & WS_EX_LAYERED != 0 {
            let mut alpha = 255u8;
            let mut flags = 0u32;
            // SAFETY: Valid out-pointers for `GetLayeredWindowAttributes`.
            if unsafe {
                GetLayeredWindowAttributes(
                    cur,
                    std::ptr::null_mut(),
                    &raw mut alpha,
                    &raw mut flags,
                )
            } != 0
                && (flags & LWA_ALPHA) != 0
                && alpha == 0
            {
                return None;
            }
        }

        let rect = extended_bounds(cur)?;
        if let Some(host_rect) = filter_rect
            && !rect.intersects(host_rect)
        {
            return None;
        }

        let cls = class_name(cur);
        if is_ignored_shell_helper(&cls) {
            return None;
        }

        let is_opaque_known = is_known_opaque_noredir_class(&cls);
        let translucent = if (ex & WS_EX_LAYERED) != 0 {
            true
        } else {
            (ex & WS_EX_NOREDIRECTIONBITMAP) != 0 && !is_opaque_known
        };
        let is_progman = cls == "Progman";
        Some((
            Layer {
                hwnd: cur,
                rect,
                translucent,
            },
            is_progman,
        ))
    }

    fn collect_underlying_layers(&self, host_rect: ScreenRect) -> Vec<Layer> {
        let mut top_down = Vec::with_capacity(MAX_ACTIVE_LAYERS);
        // SAFETY: Z-order traversal from `host_hwnd`.
        let mut cur = unsafe { GetWindow(self.host_hwnd, GW_HWNDNEXT) };
        let mut guard = 0usize;

        while cur != 0 && guard < 4096 && top_down.len() < MAX_ACTIVE_LAYERS {
            guard += 1;
            // SAFETY: Z-order traversal.
            let next = unsafe { GetWindow(cur, GW_HWNDNEXT) };
            if let Some((layer, _)) = self.inspect_layer(cur, Some(host_rect)) {
                let opaque_cover = !layer.translucent && layer.rect.covers(host_rect);
                top_down.push(layer);
                if opaque_cover {
                    break;
                }
            }
            cur = next;
        }

        let covered = top_down
            .iter()
            .any(|l| !l.translucent && l.rect.covers(host_rect));
        if !covered {
            let prog_cls: [u16; 8] = [
                u16::from(b'P'),
                u16::from(b'r'),
                u16::from(b'o'),
                u16::from(b'g'),
                u16::from(b'm'),
                u16::from(b'a'),
                u16::from(b'n'),
                0,
            ];
            // SAFETY: `prog_cls` is NUL-terminated UTF-16.
            let prog = unsafe { FindWindowW(prog_cls.as_ptr(), std::ptr::null()) };
            if prog != 0
                && prog != self.host_hwnd
                && !top_down.iter().any(|l| l.hwnd == prog)
                && let Some(rect) = extended_bounds(prog)
                && rect.intersects(host_rect)
            {
                top_down.push(Layer {
                    hwnd: prog,
                    rect,
                    translucent: false,
                });
            }
        }

        top_down.reverse();
        top_down
    }

    fn is_recently_failed(&self, hwnd: H, now: Instant) -> bool {
        self.failed
            .iter()
            .any(|&(h, t)| h == hwnd && now.duration_since(t) < Duration::from_secs(2))
    }

    fn refresh_drag_z_cache(&mut self, now: Instant) {
        self.drag_z_cache.clear();
        // SAFETY: Z-order traversal from `host_hwnd`.
        let mut cur = unsafe { GetWindow(self.host_hwnd, GW_HWNDNEXT) };
        let mut guard = 0usize;
        let mut has_progman = false;
        while cur != 0 && guard < 4096 && self.drag_z_cache.len() < 64 {
            guard += 1;
            // SAFETY: Z-order traversal.
            let next = unsafe { GetWindow(cur, GW_HWNDNEXT) };
            if let Some((layer, is_prog)) = self.inspect_layer(cur, None) {
                if is_prog {
                    has_progman = true;
                }
                self.drag_z_cache.push(layer);
            }
            cur = next;
        }
        if !has_progman {
            let prog_cls: [u16; 8] = [
                u16::from(b'P'),
                u16::from(b'r'),
                u16::from(b'o'),
                u16::from(b'g'),
                u16::from(b'm'),
                u16::from(b'a'),
                u16::from(b'n'),
                0,
            ];
            // SAFETY: `prog_cls` is NUL-terminated UTF-16.
            let prog = unsafe { FindWindowW(prog_cls.as_ptr(), std::ptr::null()) };
            if prog != 0
                && prog != self.host_hwnd
                && !self.drag_z_cache.iter().any(|l| l.hwnd == prog)
                && let Some(rect) = extended_bounds(prog)
            {
                self.drag_z_cache.push(Layer {
                    hwnd: prog,
                    rect,
                    translucent: false,
                });
            }
        }
        self.drag_z_cache_at = Some(now);
    }

    fn layers_from_drag_cache(&self, host_rect: ScreenRect) -> Vec<Layer> {
        let mut top_down = Vec::with_capacity(MAX_ACTIVE_LAYERS);
        for &layer in &self.drag_z_cache {
            if !layer.rect.intersects(host_rect) {
                continue;
            }
            top_down.push(layer);
            if (!layer.translucent && layer.rect.covers(host_rect))
                || top_down.len() >= MAX_ACTIVE_LAYERS
            {
                break;
            }
        }
        let covered = top_down
            .iter()
            .any(|l| !l.translucent && l.rect.covers(host_rect));
        if !covered
            && let Some(&tail) = self.drag_z_cache.last()
            && tail.rect.intersects(host_rect)
            && !top_down.iter().any(|l| l.hwnd == tail.hwnd)
        {
            top_down.push(tail);
        }
        top_down.reverse();
        top_down
    }

    /// Pre-warms WGC sessions across visible top-level windows + `Progman` at drag start.
    pub fn prewarm_nearby(&mut self, ctx: &ID3D11DeviceContext) {
        let now = Instant::now();
        self.refresh_drag_z_cache(now);
        let mut opened = 0usize;
        let candidates: Vec<H> = self
            .drag_z_cache
            .iter()
            .rev()
            .take(1)
            .chain(self.drag_z_cache.iter().take(10))
            .map(|l| l.hwnd)
            .collect();
        for hwnd in candidates {
            if self.slots.len() >= MAX_CACHED_SLOTS || opened >= 10 {
                break;
            }
            if self.slots.iter().any(|s| s.hwnd == hwnd) || self.is_recently_failed(hwnd, now) {
                continue;
            }
            if let Ok(mut slot) = WindowSlot::open(hwnd, &self.rt_dev) {
                slot.last_used = now;
                let _ = slot.drain_latest(&self.dev, ctx);
                self.slots.push(slot);
                opened += 1;
            } else {
                self.failed.push((hwnd, now));
            }
        }
        self.last_layer_scan = None;
    }

    /// Updates underlying WGC window textures and composites the exact 1:1 region strictly behind
    /// `host_hwnd` (or predicted pre-move `override_rect`) in GPU VRAM.
    pub fn update_at(
        &mut self,
        ctx: &ID3D11DeviceContext,
        override_rect: Option<ScreenRect>,
        in_drag: bool,
    ) -> bool {
        // SAFETY: Valid HWND state queries.
        if unsafe { IsWindowVisible(self.host_hwnd) == 0 || IsIconic(self.host_hwnd) != 0 } {
            self.deactivate();
            return false;
        }
        let Some(host_rect) = override_rect.or_else(|| extended_bounds(self.host_hwnd)) else {
            return false;
        };
        if !in_drag && self.is_fully_occluded(host_rect) {
            self.deactivate();
            return false;
        }

        let now = Instant::now();
        self.failed
            .retain(|&(_, t)| now.duration_since(t) < Duration::from_secs(2));

        let layers = if in_drag {
            if self.drag_z_cache.is_empty()
                || self
                    .drag_z_cache_at
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(250))
            {
                self.refresh_drag_z_cache(now);
            }
            self.layers_from_drag_cache(host_rect)
        } else {
            let same_rect = host_rect == self.last_host_rect && !self.last_layers.is_empty();
            if same_rect
                && self
                    .last_layer_scan
                    .is_some_and(|t| now.duration_since(t) < Duration::from_millis(200))
            {
                self.last_layers.clone()
            } else {
                self.last_layer_scan = Some(now);
                self.collect_underlying_layers(host_rect)
            }
        };
        let mut any_new_frame = false;

        for layer in &layers {
            if let Some(slot) = self.slots.iter_mut().find(|s| s.hwnd == layer.hwnd) {
                slot.last_used = now;
                slot.sync_pool_size(&self.rt_dev, layer.rect.width(), layer.rect.height());
                if slot.drain_latest(&self.dev, ctx) {
                    any_new_frame = true;
                }
            } else if !self.is_recently_failed(layer.hwnd, now) {
                if self.slots.len() >= MAX_CACHED_SLOTS
                    && let Some((idx, _)) = self
                        .slots
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, s)| s.last_used)
                {
                    self.slots.swap_remove(idx);
                }
                match WindowSlot::open(layer.hwnd, &self.rt_dev) {
                    Ok(mut slot) => {
                        slot.last_used = now;
                        if slot.drain_latest(&self.dev, ctx) {
                            any_new_frame = true;
                        }
                        self.slots.push(slot);
                    }
                    Err(_) => {
                        self.failed.push((layer.hwnd, now));
                    }
                }
            }
        }

        let ttl = if in_drag {
            Duration::from_secs(4)
        } else {
            Duration::from_millis(1500)
        };
        self.slots.retain(|s| {
            // SAFETY: `IsWindow` safely validates any HWND value.
            let alive = unsafe { IsWindow(s.hwnd) != 0 };
            alive
                && (layers.iter().any(|l| l.hwnd == s.hwnd)
                    || now.duration_since(s.last_used) < ttl)
        });

        let geom_changed = host_rect != self.last_host_rect || layers != self.last_layers;
        if !any_new_frame && !geom_changed && self.has_frame {
            return false;
        }

        // Fast 0.01ms zero-shader VRAM CopySubresourceRegion for single 1:1 native-DPI opaque cover.
        if layers.len() == 1
            && !layers[0].translucent
            && layers[0].rect.covers(host_rect)
            && host_rect.width() as u32 == self.crop_size.0
            && host_rect.height() as u32 == self.crop_size.1
            && let Some(slot) = self
                .slots
                .iter()
                .find(|s| s.hwnd == layers[0].hwnd && s.has_frame)
            && slot.cached_size.0 == layers[0].rect.width() as u32
            && slot.cached_size.1 == layers[0].rect.height() as u32
            && let Some(src_tex) = slot.cached_tex.as_ref()
        {
            let sx = (host_rect.left - layers[0].rect.left).max(0) as u32;
            let sy = (host_rect.top - layers[0].rect.top).max(0) as u32;
            let cw = self.crop_size.0.min(slot.cached_size.0.saturating_sub(sx));
            let ch = self.crop_size.1.min(slot.cached_size.1.saturating_sub(sy));
            if cw == self.crop_size.0 && ch == self.crop_size.1 {
                let src_box = D3D11_BOX {
                    left: sx,
                    top: sy,
                    front: 0,
                    right: sx + cw,
                    bottom: sy + ch,
                    back: 1,
                };
                // SAFETY: `src_box` is clamped within `src_tex` and matches `crop_tex` dimensions.
                unsafe {
                    ctx.CopySubresourceRegion(
                        &self.crop_tex,
                        0,
                        0,
                        0,
                        0,
                        src_tex,
                        0,
                        Some(&raw const src_box),
                    );
                }
                self.last_host_rect = host_rect;
                self.last_layers = layers;
                self.has_frame = true;
                return true;
            }
        }

        let mut drew_any = false;
        let host_w = host_rect.width().max(1) as f32;
        let host_h = host_rect.height().max(1) as f32;
        if let Some(rtv) = self.crop_rtv.as_ref()
            && let Some(cb) = self.blitter.cb[0].as_ref()
        {
            // SAFETY: Valid D3D11 state setup on `ctx` using resources owned by `self.dev`.
            unsafe {
                ctx.ClearRenderTargetView(rtv, &[0.04, 0.04, 0.055, 1.0]);
                ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: self.crop_size.0 as f32,
                    Height: self.crop_size.1 as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                ctx.VSSetShader(&self.blitter.vs, None);
                ctx.VSSetConstantBuffers(0, Some(&self.blitter.cb));
                ctx.PSSetShader(&self.blitter.ps, None);
                ctx.PSSetSamplers(0, Some(&self.blitter.sampler));
            }

            let mut blend_on = false;
            for layer in &layers {
                let Some(slot) = self
                    .slots
                    .iter()
                    .find(|s| s.hwnd == layer.hwnd && s.has_frame)
                else {
                    continue;
                };
                let Some(srv) = slot.cached_srv.as_ref() else {
                    continue;
                };
                if slot.cached_size.0 == 0 || slot.cached_size.1 == 0 {
                    continue;
                }
                let il = host_rect.left.max(layer.rect.left);
                let it = host_rect.top.max(layer.rect.top);
                let ir = host_rect.right.min(layer.rect.right);
                let ib = host_rect.bottom.min(layer.rect.bottom);
                if ir <= il || ib <= it {
                    continue;
                }
                if layer.translucent != blend_on {
                    // SAFETY: `self.blitter.blend` is a valid blend state on `self.dev`.
                    unsafe {
                        if layer.translucent {
                            ctx.OMSetBlendState(&self.blitter.blend, None, 0xffff_ffff);
                        } else {
                            ctx.OMSetBlendState(None, None, 0xffff_ffff);
                        }
                    }
                    blend_on = layer.translucent;
                }
                let lw = layer.rect.width().max(1) as f32;
                let lh = layer.rect.height().max(1) as f32;
                let quad = [
                    (il - host_rect.left) as f32 / host_w,
                    (it - host_rect.top) as f32 / host_h,
                    (ir - host_rect.left) as f32 / host_w,
                    (ib - host_rect.top) as f32 / host_h,
                    (il - layer.rect.left) as f32 / lw,
                    (it - layer.rect.top) as f32 / lh,
                    (ir - layer.rect.left) as f32 / lw,
                    (ib - layer.rect.top) as f32 / lh,
                ];
                // SAFETY: `quad` is 32 bytes matching `QuadCB`.
                unsafe {
                    ctx.UpdateSubresource(cb, 0, None, quad.as_ptr().cast(), 0, 0);
                    ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
                    ctx.Draw(4, 0);
                }
                drew_any = true;
            }

            // SAFETY: Unbind SRVs and RTV before `crop_srv` is sampled in the glass pass.
            unsafe {
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetBlendState(None, None, 0xffff_ffff);
                ctx.OMSetRenderTargets(None, None);
            }
        }

        self.last_host_rect = host_rect;
        self.last_layers = layers;
        if drew_any {
            self.has_frame = true;
            true
        } else {
            false
        }
    }

    pub fn update(&mut self, ctx: &ID3D11DeviceContext) -> bool {
        self.update_at(ctx, None, false)
    }
}

impl Drop for DesktopCapture {
    fn drop(&mut self) {
        self.slots.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::System::DispatcherQueueController;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
    };
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    #[test]
    fn screen_rect_intersection_and_cover_math() {
        let a = ScreenRect {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        let b = ScreenRect {
            left: 0,
            top: 0,
            right: 600,
            bottom: 500,
        };
        let c = ScreenRect {
            left: 500,
            top: 100,
            right: 800,
            bottom: 400,
        };
        assert!(b.covers(a));
        assert!(!a.covers(b));
        assert!(a.intersects(b));
        assert!(!a.intersects(c));
    }

    #[test]
    fn wgc_zorder_compositor_initializes_and_resizes_cleanly() -> Result<()> {
        let opts = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        };
        // SAFETY: Valid DispatcherQueueOptions on test thread.
        let _dq: windows::core::Result<DispatcherQueueController> =
            unsafe { CreateDispatcherQueueController(opts) };

        let mut dev = None;
        let mut ctx = None;
        // SAFETY: Standard D3D11 hardware device creation.
        let ok = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut dev),
                None,
                Some(&raw mut ctx),
            )
        };
        if ok.is_err() {
            return Ok(());
        }
        let (Some(dev), Some(ctx)) = (dev, ctx) else {
            return Ok(());
        };
        let Ok(mut cap) = DesktopCapture::new(0, &dev, 128, 128, None) else {
            return Ok(());
        };
        assert!(!cap.has_valid_frame());
        assert_eq!(cap.crop_size(), (128, 128));
        assert!(cap.crop_srv.is_some());

        cap.deactivate();
        cap.resize(&ctx, 256, 192)?;
        assert_eq!(cap.crop_size(), (256, 192));
        cap.resize(&ctx, 96, 64)?;
        assert_eq!(cap.crop_size(), (96, 64));
        assert!(cap.crop_srv.is_some());
        Ok(())
    }
}
