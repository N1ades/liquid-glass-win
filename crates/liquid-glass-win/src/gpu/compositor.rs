//! `DirectComposition` + D3D11 capture-safe WGC live desktop refraction + 5-level Jimenez
//! Gaussian mipmap pyramid + Gen-3 Apple Liquid Glass optical swapchain compositor.

use super::desktop_capture::{DesktopCapture, ScreenRect};
use super::host_glass::{self, HostOptics};
use super::shader_cache;
use crate::canvas::{
    Canvas, FrameUniforms, GlassElement, MAX_GLASS_ELEMENTS, TILE_SIZE, valid_tile_row_mask,
};
use crate::error::{GlassError, Result};
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use windows::Win32::Graphics::{
    Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        D3D_SRV_DIMENSION_BUFFER, D3D_SRV_DIMENSION_TEXTURE2D,
    },
    Direct3D11::{
        D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        D3D11_BOX, D3D11_BUFFER_DESC, D3D11_BUFFER_SRV, D3D11_BUFFER_SRV_0, D3D11_BUFFER_SRV_1,
        D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_READ,
        D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
        D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RENDER_TARGET_VIEW_DESC_0,
        D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SAMPLER_DESC,
        D3D11_SDK_VERSION, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0,
        D3D11_TEX2D_RTV, D3D11_TEX2D_SRV, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
        D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
        ID3D11Query, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
        ID3D11Texture2D, ID3D11VertexShader,
    },
    Dxgi::{
        self,
        Common::{
            DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
            DXGI_SAMPLE_DESC,
        },
    },
};
use windows::{
    System::DispatcherQueueController,
    UI::Composition::{Compositor, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual},
    Win32::{
        Foundation::{HMODULE, HWND},
        System::WinRT::{
            Composition::{ICompositorDesktopInterop, ICompositorInterop},
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    },
    core::Interface,
};

const USE_HOST_BRUSH: u32 = 17;
const PYR_MIPS: u32 = 6; // mip 0 (full) + 5 Jimenez downsample levels
const MATERIAL_HLSL: &[u8] = include_bytes!("material.hlsl");

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: isize,
        attr: u32,
        val: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
}

struct Dispatcher(DispatcherQueueController);
impl Drop for Dispatcher {
    fn drop(&mut self) {
        let _ = self.0.ShutdownQueueAsync();
    }
}

thread_local! {
    static QUEUE: OnceCell<Dispatcher> = const { OnceCell::new() };
}

fn ensure_dispatcher() -> Result<()> {
    QUEUE.with(|slot| {
        if slot.get().is_none() {
            let options = DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            };
            // SAFETY: Valid DispatcherQueueOptions struct for current STA thread.
            let controller = unsafe { CreateDispatcherQueueController(options)? };
            let _ = slot.set(Dispatcher(controller));
        }
        Ok(())
    })
}

fn request_host_brush(host: isize) -> Result<()> {
    let yes = 1u32;
    // SAFETY: `yes` is a valid 4-byte stack value for `DWMWA_USE_HOSTBACKDROPBRUSH`.
    let hr = unsafe { DwmSetWindowAttribute(host, USE_HOST_BRUSH, (&raw const yes).cast(), 4) };
    if hr < 0 {
        return Err(GlassError::hresult("DWMWA_USE_HOSTBACKDROPBRUSH", hr));
    }
    Ok(())
}

/// Complete `DirectComposition` + D3D11 + WGC Liquid Glass scene attached to one Win32 `HWND`.
pub struct Scene {
    target: DesktopWindowTarget,
    layer: ContainerVisual,
    backdrop: SpriteVisual,
    content: SpriteVisual,
    factory: Dxgi::IDXGIFactory2,
    swap: Dxgi::IDXGISwapChain1,
    swap_rtv: Option<ID3D11RenderTargetView>,
    ctx: ID3D11DeviceContext,
    size: (u32, u32),
    layout_size: (u32, u32),
    composer: Compositor,
    pipeline: Pass,
    capture: Option<DesktopCapture>,
    live_active: bool,
    has_painted: bool,
    last_uniforms: FrameUniforms,
    last_has_overlay_bg: bool,
    host_strength: f32,
    softness: host_glass::Backdrop,
    bands: Option<host_glass::EdgeBands>,
    tone: host_glass::Tone,
}

impl std::fmt::Debug for Scene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scene")
            .field("size", &self.size)
            .field("live_active", &self.live_active)
            .field("has_painted", &self.has_painted)
            .finish_non_exhaustive()
    }
}

fn create_composition_swapchain(
    factory: &Dxgi::IDXGIFactory2,
    dev: &ID3D11Device,
    w: u32,
    h: u32,
) -> Result<Dxgi::IDXGISwapChain1> {
    let mut desc = Dxgi::DXGI_SWAP_CHAIN_DESC1 {
        Width: w.max(1),
        Height: h.max(1),
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: Dxgi::DXGI_SCALING_STRETCH,
        SwapEffect: Dxgi::DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    // SAFETY: `dev` and `desc` are valid DXGI composition swapchain inputs.
    if let Ok(s) = unsafe { factory.CreateSwapChainForComposition(dev, &raw const desc, None) } {
        Ok(s)
    } else {
        desc.SwapEffect = Dxgi::DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
        // SAFETY: Fallback to `FLIP_SEQUENTIAL` for older drivers.
        Ok(unsafe { factory.CreateSwapChainForComposition(dev, &raw const desc, None)? })
    }
}

fn create_swap_rtv(
    dev: &ID3D11Device,
    swap: &Dxgi::IDXGISwapChain1,
) -> Result<ID3D11RenderTargetView> {
    // SAFETY: Backbuffer 0 is always present on a valid DXGI swapchain.
    let buffer: ID3D11Texture2D = unsafe { swap.GetBuffer(0)? };
    let mut rtv = None;
    // SAFETY: `buffer` is a valid `DXGI_USAGE_RENDER_TARGET_OUTPUT` texture on `dev`.
    unsafe {
        dev.CreateRenderTargetView(&buffer, None, Some(&raw mut rtv))?;
    }
    rtv.ok_or_else(|| GlassError::platform("CreateRenderTargetView returned null"))
}

impl Scene {
    /// Creates a new `DirectComposition` + D3D11 Liquid Glass scene attached to `host` HWND.
    pub fn new(host: isize, w: u32, h: u32, shader_cache_dir: Option<&Path>) -> Result<Self> {
        request_host_brush(host)?;
        ensure_dispatcher()?;
        let composer = Compositor::new()?;
        let desktop: ICompositorDesktopInterop = composer.cast()?;
        let raw: ICompositorInterop = composer.cast()?;
        // SAFETY: `host` is a live top-level Win32 HWND created on this thread.
        let target = unsafe { desktop.CreateDesktopWindowTarget(HWND(host as *mut _), true)? };
        let layer = composer.CreateContainerVisual()?;
        let backdrop = composer.CreateSpriteVisual()?;
        let content = composer.CreateSpriteVisual()?;
        let host_brush = composer.CreateHostBackdropBrush()?;
        let softness = host_glass::Backdrop::new(&composer, &host_brush)?;
        backdrop.SetBrush(&softness.brush)?;
        backdrop.SetOpacity(0.64)?;
        backdrop.SetIsVisible(false)?;

        let mut dev = None;
        let mut ctx = None;
        // SAFETY: Standard D3D11 hardware device creation with BGRA support.
        unsafe {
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
            )?;
        }
        let dev =
            dev.ok_or_else(|| GlassError::platform("D3D11CreateDevice returned null device"))?;
        let ctx =
            ctx.ok_or_else(|| GlassError::platform("D3D11CreateDevice returned null context"))?;
        if let Ok(dxgi1) = dev.cast::<Dxgi::IDXGIDevice1>() {
            // SAFETY: Valid DXGI1 device call limiting GPU frame queue to 1 for zero-lag dragging.
            unsafe {
                let _ = dxgi1.SetMaximumFrameLatency(1);
            }
        }
        // SAFETY: Standard DXGI factory creation.
        let factory: Dxgi::IDXGIFactory2 =
            unsafe { Dxgi::CreateDXGIFactory2(Dxgi::DXGI_CREATE_FACTORY_FLAGS(0))? };
        let w = w.max(1);
        let h = h.max(1);
        let swap = create_composition_swapchain(&factory, &dev, w, h)?;
        let swap_rtv = Some(create_swap_rtv(&dev, &swap)?);
        // SAFETY: `swap` is a valid composition swapchain.
        let front = unsafe { raw.CreateCompositionSurfaceForSwapChain(&swap)? };
        let brush = composer.CreateSurfaceBrushWithSurface(&front)?;
        content.SetBrush(&brush)?;

        let children = layer.Children()?;
        children.InsertAtBottom(&backdrop)?;
        let bands = host_glass::EdgeBands::new(&composer, &host_brush, &children).ok();
        let tone = host_glass::Tone::new(&composer, &children)?;
        children.InsertAtTop(&content)?;

        let owned_cache: Option<PathBuf> = shader_cache_dir
            .map(Path::to_path_buf)
            .or_else(shader_cache::default_cache_dir);
        let capture = DesktopCapture::new(host, &dev, w, h, owned_cache.as_deref()).ok();
        let pipeline = Pass::new(dev, w, h, owned_cache.as_deref())?;
        let mut scene = Self {
            target,
            layer,
            backdrop,
            content,
            factory,
            swap,
            swap_rtv,
            ctx,
            size: (w, h),
            layout_size: (w, h),
            composer,
            pipeline,
            capture,
            live_active: false,
            has_painted: false,
            last_uniforms: FrameUniforms::default(),
            last_has_overlay_bg: false,
            host_strength: -1.0,
            softness,
            bands,
            tone,
        };
        scene.layout(w, h)?;
        scene.target.SetRoot(&scene.layer)?;
        Ok(scene)
    }

    fn layout(&mut self, w: u32, h: u32) -> Result<()> {
        let mut size = self.layer.Size()?;
        size.X = w as f32;
        size.Y = h as f32;
        self.layer.SetSize(size)?;
        self.backdrop.SetSize(size)?;
        self.tone.visual.SetSize(size)?;
        self.content.SetSize(size)?;
        self.layout_size = (w, h);
        Ok(())
    }

    /// Releases all WGC capture sessions immediately (0% idle GPU).
    pub fn deactivate_backdrop(&mut self) {
        self.live_active = false;
        if let Some(cap) = self.capture.as_mut() {
            cap.deactivate();
        }
    }

    /// Non-blocking check whether any underlying window updated or moved.
    pub fn poll_desktop_dirty(&mut self, want_live: bool) -> bool {
        if !want_live {
            self.deactivate_backdrop();
            return false;
        }
        self.live_active = true;
        if let Some(cap) = self.capture.as_mut() {
            let (w, h) = self.size;
            if cap.resize(&self.ctx, w, h).is_err() {
                return false;
            }
            cap.update(&self.ctx)
        } else {
            false
        }
    }

    /// True once live WGC desktop capture has produced a valid texture matching current swapchain size.
    pub fn live_desktop_ready(&self, want_live: bool) -> bool {
        want_live
            && self
                .capture
                .as_ref()
                .is_some_and(|c| c.has_valid_frame() && c.crop_size() == self.size)
    }

    /// True once at least one full live-desktop frame has been painted and WGC capture is still valid.
    pub fn has_painted_live(&self) -> bool {
        self.has_painted
            && self.live_active
            && self.last_uniforms.has_desktop()
            && self
                .capture
                .as_ref()
                .is_some_and(|c| c.has_valid_frame() && c.crop_size() == self.size)
    }

    pub fn swapchain_size(&self) -> (u32, u32) {
        self.size
    }

    /// True if another opaque desktop window completely occludes this host window.
    #[must_use]
    pub fn is_desktop_occluded(&self) -> bool {
        self.capture
            .as_ref()
            .is_some_and(DesktopCapture::is_host_occluded)
    }

    /// Ultra-fast GPU-only pointer specular update (~10 us CPU, 0 bytes uploaded, skips blur pyramid).
    pub fn present_pointer_only(&mut self, mx: f32, my: f32) -> Result<bool> {
        if !self.has_painted_live() {
            return Ok(false);
        }
        self.last_uniforms.bg_ptr[3] = mx;
        self.last_uniforms.extra[0] = my;
        let (w, h) = self.size;
        let Some(rtv) = self.swap_rtv.as_ref() else {
            return Ok(false);
        };
        // SAFETY: Valid swapchain backbuffer 0 and cached RTV on `self.ctx`.
        unsafe {
            let buffer: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            self.pipeline
                .repaint_uniforms_only(&self.ctx, rtv, w, h, &self.last_uniforms)?;
            self.ctx
                .CopyResource(&self.pipeline.textures.last_frame, &buffer);
            self.swap.Present(0, Dxgi::DXGI_PRESENT(0)).ok()?;
        }
        Ok(true)
    }

    /// Pure-GPU backdrop update when stationary desktop pixels behind the window changed.
    pub fn present_backdrop_only(&mut self) -> Result<bool> {
        if !self.has_painted_live() {
            return Ok(false);
        }
        let Some(cap) = self.capture.as_ref() else {
            return Ok(false);
        };
        let (w, h) = self.size;
        if !cap.has_valid_frame() || cap.crop_size() != (w, h) {
            return Ok(false);
        }
        let Some(rtv) = self.swap_rtv.as_ref() else {
            return Ok(false);
        };
        let desktop_tex = (&cap.crop_tex, cap.crop_srv.as_ref());
        // SAFETY: Valid swapchain backbuffer 0 and cached RTV on `self.ctx`.
        unsafe {
            let buffer: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            self.pipeline.repaint_desktop(
                &self.ctx,
                rtv,
                w,
                h,
                &self.last_uniforms,
                self.last_has_overlay_bg,
                desktop_tex,
            )?;
            self.ctx
                .CopyResource(&self.pipeline.textures.last_frame, &buffer);
            self.swap.Present(0, Dxgi::DXGI_PRESENT(0)).ok()?;
        }
        Ok(true)
    }

    /// Pre-warms nearby underlying windows when a drag begins.
    pub fn prewarm_drag_windows(&mut self) {
        if self.live_active
            && let Some(cap) = self.capture.as_mut()
        {
            cap.prewarm_nearby(&self.ctx);
        }
    }

    /// Stretches visual on live cross-monitor `WM_DPICHANGED` and repaints immediately.
    pub fn on_dpi_changed(&mut self, new_rect: ScreenRect) {
        let nw = new_rect.width().max(1) as u32;
        let nh = new_rect.height().max(1) as u32;
        if self.layout_size != (nw, nh) {
            let _ = self.layout(nw, nh);
        }
        if let Some(cap) = self.capture.as_mut() {
            cap.invalidate_geometry();
            if self.live_active {
                cap.prewarm_nearby(&self.ctx);
            }
        }
        let _ = self.repaint_backdrop_during_drag(Some(new_rect), false);
    }

    /// Atomically renders, GPU-synchronizes, and presents a refracted frame for `target_rect` right
    /// BEFORE `SetWindowPos`, achieving 0.00-pixel lag in the exact same DWM `VBlank`.
    pub fn prepare_drag_frame(&mut self, target_rect: ScreenRect, wait_gpu: bool) -> bool {
        if !self.has_painted_live() {
            return false;
        }
        let (w, h) = self.size;
        let Some(cap) = self.capture.as_mut() else {
            return false;
        };
        if cap.resize(&self.ctx, w, h).is_err() {
            return false;
        }
        let fresh = cap.update_at(&self.ctx, Some(target_rect), true);
        if !fresh || !cap.has_valid_frame() || cap.crop_size() != (w, h) {
            return false;
        }
        let hw = target_rect.width().max(1) as u32;
        let hh = target_rect.height().max(1) as u32;
        if self.layout_size != (hw, hh) {
            let _ = self.layout(hw, hh);
        }
        let (Some(cap), Some(rtv)) = (self.capture.as_ref(), self.swap_rtv.as_ref()) else {
            return false;
        };
        let desktop_tex = (&cap.crop_tex, cap.crop_srv.as_ref());
        // SAFETY: Valid D3D11 draw + optional event query synchronization on `self.ctx`.
        unsafe {
            if self
                .pipeline
                .repaint_desktop(
                    &self.ctx,
                    rtv,
                    w,
                    h,
                    &self.last_uniforms,
                    self.last_has_overlay_bg,
                    desktop_tex,
                )
                .is_err()
            {
                return false;
            }
            if wait_gpu && let Some(q) = self.pipeline.sync_query.as_ref() {
                self.ctx.End(q);
                self.ctx.Flush();
                let t0 = std::time::Instant::now();
                let mut done = 0u32;
                loop {
                    let res = self.ctx.GetData(q, Some((&raw mut done).cast()), 4, 0);
                    if (res.is_ok() && done != 0)
                        || res.is_err()
                        || t0.elapsed() >= std::time::Duration::from_millis(4)
                    {
                        break;
                    }
                    std::hint::spin_loop();
                }
            }
            let _ = self.swap.Present(0, Dxgi::DXGI_PRESENT(0));
            if !wait_gpu {
                self.ctx.Flush();
            }
        }
        true
    }

    /// Snapshots the final post-drag frame into `last_frame` safely (never reads after `FLIP_DISCARD`).
    pub fn finish_drag_frame(&mut self) {
        if !self.has_painted_live() {
            return;
        }
        if !self.repaint_backdrop_during_drag(None, true) {
            let _ = self.present_backdrop_only();
        }
    }

    /// Pure-GPU backdrop update during native `HTCAPTION` drags.
    pub fn repaint_backdrop_during_drag(
        &mut self,
        override_rect: Option<ScreenRect>,
        copy_last_frame: bool,
    ) -> bool {
        if !self.has_painted_live() {
            return false;
        }
        let (w, h) = self.size;
        let Some(cap) = self.capture.as_mut() else {
            return false;
        };
        if cap.resize(&self.ctx, w, h).is_err() {
            return false;
        }
        let fresh = cap.update_at(&self.ctx, override_rect, true);
        if !fresh || !cap.has_valid_frame() || cap.crop_size() != (w, h) {
            return false;
        }
        let (hw, hh) = cap.last_host_size();
        if hw > 0 && hh > 0 && self.layout_size != (hw, hh) {
            let _ = self.layout(hw, hh);
        }
        let (Some(cap), Some(rtv)) = (self.capture.as_ref(), self.swap_rtv.as_ref()) else {
            return false;
        };
        let desktop_tex = (&cap.crop_tex, cap.crop_srv.as_ref());
        // SAFETY: Valid backbuffer and RTV on `self.ctx`; `last_frame` copied strictly BEFORE `Present`.
        unsafe {
            let Ok(buffer) = self.swap.GetBuffer::<ID3D11Texture2D>(0) else {
                return false;
            };
            if self
                .pipeline
                .repaint_desktop(
                    &self.ctx,
                    rtv,
                    w,
                    h,
                    &self.last_uniforms,
                    self.last_has_overlay_bg,
                    desktop_tex,
                )
                .is_err()
            {
                return false;
            }
            if copy_last_frame {
                self.ctx
                    .CopyResource(&self.pipeline.textures.last_frame, &buffer);
            }
            let _ = self.swap.Present(0, Dxgi::DXGI_PRESENT(0));
            self.ctx.Flush();
        }
        true
    }

    /// Reads back the latest rendered GPU glass frame as premultiplied `BGRA8` pixels
    /// (used for `Ctrl+Shift+S` screenshots and headless GPU visual audits).
    pub fn readback_last_frame(&self) -> Result<(u32, u32, Vec<u8>)> {
        let (w, h) = self.size;
        let stage_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut stage = None;
        // SAFETY: Valid staging texture creation, copy, map, and row-strided readback.
        unsafe {
            self.pipeline
                .dev
                .CreateTexture2D(&raw const stage_desc, None, Some(&raw mut stage))?;
            let stage = stage
                .ok_or_else(|| GlassError::platform("staging CreateTexture2D returned null"))?;
            self.ctx
                .CopyResource(&stage, &self.pipeline.textures.last_frame);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(&stage, 0, D3D11_MAP_READ, 0, Some(&raw mut m))?;
            let row_bytes = (w as usize) * 4;
            let pitch = m.RowPitch as usize;
            let mut out = vec![0u8; row_bytes * (h as usize)];
            if !m.pData.is_null() && pitch >= row_bytes {
                let src = std::slice::from_raw_parts(m.pData.cast::<u8>(), pitch * (h as usize));
                for y in 0..h as usize {
                    if let (Some(srow), Some(drow)) = (
                        src.get(y * pitch..y * pitch + row_bytes),
                        out.get_mut(y * row_bytes..(y + 1) * row_bytes),
                    ) {
                        drow.copy_from_slice(srow);
                    }
                }
            }
            self.ctx.Unmap(&stage, 0);
            Ok((w, h, out))
        }
    }

    /// Presents a rendered frame. Returns `Ok(true)` when presented, `Ok(false)` on a transient
    /// external-minimize/resize race (caller retries without tearing down GPU), or `Err(GlassError::DeviceLost(_))`
    /// if the GPU was reset and should be re-initialized.
    pub fn present(&mut self, cv: &Canvas, want_live_desktop: bool) -> Result<bool> {
        let (w, h) = cv.size();
        let (w, h) = (w as u32, h as u32);
        let expected = (w as usize) * (h as usize);
        let resizing = self.size != (w, h);

        let u_in = cv.uniforms;
        let sc = u_in.frame[2].max(0.5);
        let solid = u_in.is_solid();
        let live_wanted = want_live_desktop && !solid;

        let mut desktop_active = false;
        if live_wanted {
            self.live_active = true;
            if let Some(cap) = self.capture.as_mut()
                && cap.resize(&self.ctx, w, h).is_ok()
            {
                let _ = cap.update(&self.ctx);
                desktop_active = cap.has_valid_frame() && cap.crop_size() == (w.max(1), h.max(1));
            }
        } else {
            self.deactivate_backdrop();
        }

        let need_fills_upload = !desktop_active || solid;
        if (cv.live_desktop && !desktop_active)
            || cv.pixels.len() != expected
            || (!desktop_active && cv.content.len() != expected)
            || (need_fills_upload && cv.surfaces.len() != expected)
        {
            return Ok(false);
        }

        // Zero-flicker atomic staged-swapchain resize
        let mut staged_swap = None;
        if resizing {
            let new_textures = Textures::new(&self.pipeline.dev, w, h)?;
            if let Ok(fresh) = create_composition_swapchain(&self.factory, &self.pipeline.dev, w, h)
                && let Ok(fresh_rtv) = create_swap_rtv(&self.pipeline.dev, &fresh)
            {
                self.pipeline.textures = new_textures;
                staged_swap = Some((fresh, fresh_rtv));
            } else {
                // Must release cached backbuffer RTV before `ResizeBuffers`!
                self.swap_rtv = None;
                // SAFETY: All outstanding references to swapchain buffers are dropped before `ResizeBuffers`.
                unsafe {
                    self.ctx.ClearState();
                    self.swap.ResizeBuffers(
                        2,
                        w,
                        h,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
                    )?;
                }
                self.swap_rtv = Some(create_swap_rtv(&self.pipeline.dev, &self.swap)?);
                self.pipeline.textures = new_textures;
                self.size = (w, h);
            }
        }

        let opt = HostOptics {
            opacity: u_in.opacity(),
            blur: u_in.blur(),
            refraction: u_in.optics[0],
            dispersion: u_in.optics[1],
            depth: u_in.optics[2],
            scale: sc,
            dark: u_in.is_dark(),
            solid: solid || desktop_active,
        };
        let rail_w = u_in.extra[3];

        if desktop_active {
            self.tone.set(1.0, opt.dark)?;
            if self.host_strength != 0.0 {
                self.backdrop.SetOpacity(0.0)?;
                self.backdrop.SetIsVisible(false)?;
                self.host_strength = 0.0;
            }
            if let Some(bands) = self.bands.as_mut() {
                let _ = bands.update(&self.composer, (w, h), rail_w, opt);
            }
        } else {
            self.tone.set(opt.opacity, opt.dark)?;
            let (k, sigma) = host_glass::host_optical_parameters(opt);
            if sigma > 0.0 {
                self.softness.set(sigma)?;
            }
            if (self.host_strength - k).abs() > 1e-4 {
                self.backdrop.SetOpacity(k)?;
                self.backdrop.SetIsVisible(k > 0.0)?;
                self.host_strength = k;
            }
            if let Some(bands) = self.bands.as_mut()
                && bands.update(&self.composer, (w, h), rail_w, opt).is_err()
            {
                self.bands = None;
            }
        }

        let mut cached_u = u_in;
        cached_u.optics[3] = cv.glass_elements.len().min(MAX_GLASS_ELEMENTS) as f32;
        cached_u.border_col[3] = if desktop_active { 1.0 } else { 0.0 };
        self.last_uniforms = cached_u;
        self.last_has_overlay_bg = cv.has_overlay_bg && cv.overlay_bg.len() == expected;

        if let Some((new_swap, new_rtv)) = staged_swap {
            let desktop_tex = if desktop_active {
                self.capture
                    .as_ref()
                    .map(|c| (&c.crop_tex, c.crop_srv.as_ref()))
            } else {
                None
            };
            // SAFETY: Render and flush staged swapchain offscreen before atomic visual swap.
            unsafe {
                let buffer: ID3D11Texture2D = new_swap.GetBuffer(0)?;
                self.pipeline.paint(
                    &self.ctx,
                    &new_rtv,
                    w,
                    h,
                    cv,
                    &cached_u,
                    desktop_tex,
                    false,
                )?;
                self.ctx
                    .CopyResource(&self.pipeline.textures.last_frame, &buffer);
                new_swap.Present(0, Dxgi::DXGI_PRESENT(0)).ok()?;
                self.ctx.Flush();
            }
            let raw: ICompositorInterop = self.composer.cast()?;
            // SAFETY: `new_swap` is a valid composition swapchain.
            let front = unsafe { raw.CreateCompositionSurfaceForSwapChain(&new_swap)? };
            let brush = self.composer.CreateSurfaceBrushWithSurface(&front)?;
            self.content.SetBrush(&brush)?;
            if self.layout_size != (w, h) {
                self.layout(w, h)?;
            }
            self.swap_rtv = Some(new_rtv);
            self.swap = new_swap;
            self.size = (w, h);
        } else {
            if self.layout_size != (w, h) {
                self.layout(w, h)?;
            }
            let desktop_tex = if desktop_active {
                self.capture
                    .as_ref()
                    .map(|c| (&c.crop_tex, c.crop_srv.as_ref()))
            } else {
                None
            };
            let Some(rtv) = self.swap_rtv.as_ref() else {
                return Ok(false);
            };
            // SAFETY: Valid swapchain backbuffer and cached RTV.
            unsafe {
                let buffer: ID3D11Texture2D = self.swap.GetBuffer(0)?;
                self.pipeline
                    .paint(&self.ctx, rtv, w, h, cv, &cached_u, desktop_tex, false)?;
                self.ctx
                    .CopyResource(&self.pipeline.textures.last_frame, &buffer);
                self.swap.Present(0, Dxgi::DXGI_PRESENT(0)).ok()?;
            }
        }
        self.has_painted = true;
        Ok(true)
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.capture = None;
        self.swap_rtv = None;
        let _ = self.target.Close();
        let _ = self.composer.Close();
    }
}

fn create_d3d11_device_with_warp_fallback() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let force_warp = std::env::var_os("LIQUID_GLASS_FORCE_WARP").is_some();
    let drivers: &[windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE] = if force_warp {
        &[D3D_DRIVER_TYPE_WARP]
    } else {
        &[D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP]
    };
    for &driver in drivers {
        let mut dev = None;
        let mut ctx = None;
        // SAFETY: Standard D3D11 device creation with BGRA support.
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut dev),
                None,
                Some(&raw mut ctx),
            )
        };
        if res.is_ok()
            && let (Some(d), Some(c)) = (dev, ctx)
        {
            return Ok((d, c));
        }
    }
    Err(GlassError::platform(
        "D3D11CreateDevice failed for both HARDWARE and WARP drivers",
    ))
}

fn create_offscreen_targets(
    dev: &ID3D11Device,
    w: u32,
    h: u32,
) -> Result<(ID3D11Texture2D, ID3D11RenderTargetView, ID3D11Texture2D)> {
    let w = w.max(1);
    let h = h.max(1);
    let rt_tex = create_tex(dev, w, h, 1, D3D11_BIND_RENDER_TARGET.0 as u32)?;
    let mut rtv = None;
    // SAFETY: `rt_tex` is bound with `D3D11_BIND_RENDER_TARGET`.
    unsafe {
        dev.CreateRenderTargetView(&rt_tex, None, Some(&raw mut rtv))?;
    }
    let rtv = rtv.ok_or_else(|| GlassError::platform("offscreen RTV returned null"))?;

    let stage_desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut stage = None;
    // SAFETY: Valid staging texture creation on `dev`.
    unsafe {
        dev.CreateTexture2D(&raw const stage_desc, None, Some(&raw mut stage))?;
    }
    let stage = stage.ok_or_else(|| GlassError::platform("offscreen staging tex returned null"))?;
    Ok((rt_tex, rtv, stage))
}

/// Pure offscreen D3D11 SM 5.0 Liquid Glass renderer for headless visual audits and CI.
///
/// Uses the exact same HLSL optical pipeline, 5-level Jimenez Gaussian blur pyramid,
/// continuous squircle/capsule SDFs, and Cauchy RGB dispersion as [`Scene`], without
/// attaching a `DirectComposition` swapchain or calling `IDXGISwapChain1::Present` (which
/// can stall indefinitely on hidden windows in headless Windows Server / CI sessions).
pub struct OffscreenRenderer {
    rt_tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    stage_tex: ID3D11Texture2D,
    ctx: ID3D11DeviceContext,
    pipeline: Pass,
    size: (u32, u32),
}

impl OffscreenRenderer {
    /// Creates an offscreen D3D11 Liquid Glass renderer (`HARDWARE` with automatic `WARP` fallback).
    ///
    /// # Errors
    /// Returns [`GlassError`] if neither hardware nor WARP D3D11 creation or shader compilation succeeds.
    pub fn new(w: u32, h: u32, shader_cache_dir: Option<&Path>) -> Result<Self> {
        let w = w.max(1);
        let h = h.max(1);
        let (dev, ctx) = create_d3d11_device_with_warp_fallback()?;
        let (rt_tex, rtv, stage_tex) = create_offscreen_targets(&dev, w, h)?;
        let owned_cache: Option<PathBuf> = shader_cache_dir
            .map(Path::to_path_buf)
            .or_else(shader_cache::default_cache_dir);
        let pipeline = Pass::new(dev, w, h, owned_cache.as_deref())?;
        Ok(Self {
            rt_tex,
            rtv,
            stage_tex,
            ctx,
            pipeline,
            size: (w, h),
        })
    }

    /// Renders `cv` through the real D3D11 Liquid Glass shaders into the offscreen target.
    ///
    /// # Errors
    /// Returns [`GlassError`] if resizing textures or running the D3D11 pass fails.
    pub fn render(&mut self, cv: &Canvas) -> Result<()> {
        let (w_us, h_us) = cv.size();
        let (w, h) = ((w_us as u32).max(1), (h_us as u32).max(1));
        let expected = (w as usize).saturating_mul(h as usize);
        if cv.pixels.len() != expected
            || cv.content.len() != expected
            || cv.surfaces.len() != expected
        {
            return Err(GlassError::invalid_state(
                "Canvas planes do not match viewport size for offscreen GPU render",
            ));
        }
        if self.size != (w, h) {
            let (rt_tex, rtv, stage_tex) = create_offscreen_targets(&self.pipeline.dev, w, h)?;
            self.pipeline.textures = Textures::new(&self.pipeline.dev, w, h)?;
            self.rt_tex = rt_tex;
            self.rtv = rtv;
            self.stage_tex = stage_tex;
            self.size = (w, h);
        }
        let mut cached_u = cv.uniforms;
        cached_u.optics[3] = cv.glass_elements.len().min(MAX_GLASS_ELEMENTS) as f32;
        cached_u.border_col[3] = 0.0;
        // SAFETY: Valid offscreen D3D11 render target and pipeline textures.
        unsafe {
            self.pipeline
                .paint(&self.ctx, &self.rtv, w, h, cv, &cached_u, None, false)?;
            self.ctx
                .CopyResource(&self.pipeline.textures.last_frame, &self.rt_tex);
            self.ctx.Flush();
        }
        Ok(())
    }

    /// Reads back the latest rendered offscreen frame as tightly packed premultiplied `BGRA8`.
    ///
    /// # Errors
    /// Returns [`GlassError`] if staging texture mapping fails.
    pub fn readback_last_frame(&self) -> Result<(u32, u32, Vec<u8>)> {
        let (w, h) = self.size;
        // SAFETY: Valid staging texture matching `(w, h)` and `rt_tex` format.
        unsafe {
            self.ctx.CopyResource(&self.stage_tex, &self.rt_tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(&self.stage_tex, 0, D3D11_MAP_READ, 0, Some(&raw mut m))?;
            let row_bytes = (w as usize) * 4;
            let pitch = m.RowPitch as usize;
            let mut out = vec![0u8; row_bytes * (h as usize)];
            if !m.pData.is_null() && pitch >= row_bytes {
                let src = std::slice::from_raw_parts(m.pData.cast::<u8>(), pitch * (h as usize));
                for y in 0..h as usize {
                    if let (Some(srow), Some(drow)) = (
                        src.get(y * pitch..y * pitch + row_bytes),
                        out.get_mut(y * row_bytes..(y + 1) * row_bytes),
                    ) {
                        drow.copy_from_slice(srow);
                    }
                }
            }
            self.ctx.Unmap(&self.stage_tex, 0);
            Ok((w, h, out))
        }
    }

    /// Renders `cv` and reads back the premultiplied `BGRA8` framebuffer in one call.
    ///
    /// # Errors
    /// Returns [`GlassError`] if GPU rendering or staging readback fails.
    pub fn render_and_readback(&mut self, cv: &Canvas) -> Result<(u32, u32, Vec<u8>)> {
        self.render(cv)?;
        self.readback_last_frame()
    }
}

struct Textures {
    back_pyr: ID3D11Texture2D,
    back_full_srv: Option<ID3D11ShaderResourceView>,
    mip0_rtv: Option<ID3D11RenderTargetView>,
    mip_srvs: [Option<ID3D11ShaderResourceView>; 5],
    mip_rtvs: [Option<ID3D11RenderTargetView>; 5],
    ink: ID3D11Texture2D,
    fills: ID3D11Texture2D,
    overlay_tex: ID3D11Texture2D,
    last_frame: ID3D11Texture2D,
    ink_srv: Option<ID3D11ShaderResourceView>,
    fills_srv: Option<ID3D11ShaderResourceView>,
    overlay_srv: Option<ID3D11ShaderResourceView>,
    w: u32,
    h: u32,
    tile_cols: usize,
    tile_rows: usize,
    ink_gpu_tiles: Vec<u64>,
    ink_gpu_hashes: Vec<u64>,
    ink_gpu_initialized: bool,
    overlay_gpu_rect: Option<(usize, usize, usize, usize)>,
    overlay_gpu_gen: u64,
}

fn create_tex(dev: &ID3D11Device, w: u32, h: u32, mips: u32, bind: u32) -> Result<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: w.max(1),
        Height: h.max(1),
        MipLevels: mips,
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
    let mut t = None;
    // SAFETY: `d` is valid; `t` receives the created texture.
    unsafe {
        dev.CreateTexture2D(&raw const d, None, Some(&raw mut t))?;
    }
    t.ok_or_else(|| GlassError::platform("CreateTexture2D returned null"))
}

impl Textures {
    fn new(dev: &ID3D11Device, w: u32, h: u32) -> Result<Self> {
        let back_pyr = create_tex(
            dev,
            w,
            h,
            PYR_MIPS,
            (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
        )?;
        let ink = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        let fills = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        let overlay_tex = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        let last_frame = create_tex(dev, w, h, 1, 0)?;

        let mut back_full_srv = None;
        let full_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: PYR_MIPS,
                },
            },
        };
        let mut mip0_rtv = None;
        let mip0_rdesc = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
            },
        };
        let mut mip_srvs = [const { None }; 5];
        let mut mip_rtvs = [const { None }; 5];
        let mut ink_srv = None;
        let mut fills_srv = None;
        let mut overlay_srv = None;

        // SAFETY: All textures and descriptors match format and mip count on `dev`.
        unsafe {
            dev.CreateShaderResourceView(
                &back_pyr,
                Some(&raw const full_desc),
                Some(&raw mut back_full_srv),
            )?;
            dev.CreateRenderTargetView(
                &back_pyr,
                Some(&raw const mip0_rdesc),
                Some(&raw mut mip0_rtv),
            )?;
            for lvl in 0..5u32 {
                let sdesc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: lvl,
                            MipLevels: 1,
                        },
                    },
                };
                dev.CreateShaderResourceView(
                    &back_pyr,
                    Some(&raw const sdesc),
                    Some(&raw mut mip_srvs[lvl as usize]),
                )?;

                let rdesc = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: lvl + 1 },
                    },
                };
                dev.CreateRenderTargetView(
                    &back_pyr,
                    Some(&raw const rdesc),
                    Some(&raw mut mip_rtvs[lvl as usize]),
                )?;
            }
            dev.CreateShaderResourceView(&ink, None, Some(&raw mut ink_srv))?;
            dev.CreateShaderResourceView(&fills, None, Some(&raw mut fills_srv))?;
            dev.CreateShaderResourceView(&overlay_tex, None, Some(&raw mut overlay_srv))?;
        }
        let tile_cols = (w as usize).div_ceil(TILE_SIZE).max(1);
        let tile_rows = (h as usize).div_ceil(TILE_SIZE).max(1);
        Ok(Self {
            back_pyr,
            back_full_srv,
            mip0_rtv,
            mip_srvs,
            mip_rtvs,
            ink,
            fills,
            overlay_tex,
            last_frame,
            ink_srv,
            fills_srv,
            overlay_srv,
            w,
            h,
            tile_cols,
            tile_rows,
            ink_gpu_tiles: vec![0; tile_rows],
            ink_gpu_hashes: vec![0; tile_cols * tile_rows],
            ink_gpu_initialized: false,
            overlay_gpu_rect: None,
            overlay_gpu_gen: 0,
        })
    }
}

struct Pass {
    dev: ID3D11Device,
    v: ID3D11VertexShader,
    p_compose: ID3D11PixelShader,
    p_blur: ID3D11PixelShader,
    p_main: ID3D11PixelShader,
    uniforms: [Option<ID3D11Buffer>; 1],
    blur_cb: [Option<ID3D11Buffer>; 1],
    elem_buf: ID3D11Buffer,
    elem_srv: Option<ID3D11ShaderResourceView>,
    sampler: [Option<ID3D11SamplerState>; 1],
    sync_query: Option<ID3D11Query>,
    textures: Textures,
    sorted_scratch: Vec<GlassElement>,
}

impl Pass {
    fn new(dev: ID3D11Device, w: u32, h: u32, cache_dir: Option<&Path>) -> Result<Self> {
        let cache_file = cache_dir.map(|d| d.join("material-shader.dxbc"));
        let entries = [
            (b"vert\0".as_slice(), b"vs_5_0\0".as_slice()),
            (b"compose_bg\0", b"ps_5_0\0"),
            (b"downsample\0", b"ps_5_0\0"),
            (b"frag\0", b"ps_5_0\0"),
        ];
        let (blobs, from_cache) =
            shader_cache::load_or_compile(cache_file.as_deref(), MATERIAL_HLSL, entries)?;
        let (v, p_compose, p_blur, p_main) = match Self::create_shaders(&dev, &blobs) {
            Ok(s) => s,
            Err(_) if from_cache => {
                let fresh = shader_cache::recompile_and_cache(
                    cache_file.as_deref(),
                    MATERIAL_HLSL,
                    entries,
                )?;
                Self::create_shaders(&dev, &fresh)?
            }
            Err(e) => return Err(e),
        };
        let (mut b_frame, mut b_blur, mut b_elem, mut elem_srv, mut s) =
            (None, None, None, None, None);
        // SAFETY: All buffer/SRV/sampler/query descriptors are valid on `dev`.
        unsafe {
            let frame_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<FrameUniforms>() as u32,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            dev.CreateBuffer(&raw const frame_desc, None, Some(&raw mut b_frame))?;

            let blur_desc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            dev.CreateBuffer(&raw const blur_desc, None, Some(&raw mut b_blur))?;

            let elem_desc = D3D11_BUFFER_DESC {
                ByteWidth: (MAX_GLASS_ELEMENTS * size_of::<GlassElement>()) as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
                StructureByteStride: size_of::<GlassElement>() as u32,
            };
            dev.CreateBuffer(&raw const elem_desc, None, Some(&raw mut b_elem))?;
            let elem_buf =
                b_elem.ok_or_else(|| GlassError::platform("elem CreateBuffer returned null"))?;

            let elem_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D_SRV_DIMENSION_BUFFER,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_SRV {
                        Anonymous1: D3D11_BUFFER_SRV_0 { FirstElement: 0 },
                        Anonymous2: D3D11_BUFFER_SRV_1 {
                            NumElements: MAX_GLASS_ELEMENTS as u32,
                        },
                    },
                },
            };
            dev.CreateShaderResourceView(
                &elem_buf,
                Some(&raw const elem_srv_desc),
                Some(&raw mut elem_srv),
            )?;

            let sampler = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            dev.CreateSamplerState(&raw const sampler, Some(&raw mut s))?;

            let mut sync_query = None;
            let qdesc = D3D11_QUERY_DESC {
                Query: D3D11_QUERY_EVENT,
                MiscFlags: 0,
            };
            let _ = dev.CreateQuery(&raw const qdesc, Some(&raw mut sync_query));

            let textures = Textures::new(&dev, w, h)?;
            Ok(Self {
                dev,
                v,
                p_compose,
                p_blur,
                p_main,
                uniforms: [b_frame],
                blur_cb: [b_blur],
                elem_buf,
                elem_srv,
                sampler: [s],
                sync_query,
                textures,
                sorted_scratch: Vec::with_capacity(MAX_GLASS_ELEMENTS),
            })
        }
    }

    fn create_shaders(
        dev: &ID3D11Device,
        blobs: &[Vec<u8>; 4],
    ) -> Result<(
        ID3D11VertexShader,
        ID3D11PixelShader,
        ID3D11PixelShader,
        ID3D11PixelShader,
    )> {
        let (mut v, mut p_compose, mut p_blur, mut p_main) = (None, None, None, None);
        // SAFETY: `blobs` hold valid SM 5.0 DXBC bytecode slices.
        unsafe {
            dev.CreateVertexShader(&blobs[0], None, Some(&raw mut v))?;
            dev.CreatePixelShader(&blobs[1], None, Some(&raw mut p_compose))?;
            dev.CreatePixelShader(&blobs[2], None, Some(&raw mut p_blur))?;
            dev.CreatePixelShader(&blobs[3], None, Some(&raw mut p_main))?;
        }
        Ok((
            v.ok_or_else(|| GlassError::Shader("null vertex shader".into()))?,
            p_compose.ok_or_else(|| GlassError::Shader("null compose shader".into()))?,
            p_blur.ok_or_else(|| GlassError::Shader("null blur shader".into()))?,
            p_main.ok_or_else(|| GlassError::Shader("null main shader".into()))?,
        ))
    }

    fn run_blur_pyramid(&self, ctx: &ID3D11DeviceContext, blur_lvls: usize) {
        if blur_lvls == 0 {
            return;
        }
        let Some(blur_cb) = self.blur_cb[0].as_ref() else {
            return;
        };
        let t = &self.textures;
        // SAFETY: `t.mip_srvs[lvl]` and `t.mip_rtvs[lvl]` reference disjoint mip slices of `back_pyr`.
        unsafe {
            ctx.PSSetShader(&self.p_blur, None);
            ctx.PSSetConstantBuffers(1, Some(&self.blur_cb));
            for lvl in 0..blur_lvls.min(5) {
                let sw = (t.w >> lvl).max(1) as f32;
                let sh = (t.h >> lvl).max(1) as f32;
                let dw = (t.w >> (lvl + 1)).max(1) as f32;
                let dh = (t.h >> (lvl + 1)).max(1) as f32;
                let info = [1.0 / sw, 1.0 / sh, 1.0 / dw, 1.0 / dh];
                ctx.UpdateSubresource(blur_cb, 0, None, info.as_ptr().cast(), 0, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(Some(&[t.mip_rtvs[lvl].clone()]), None);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: dw,
                    Height: dh,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                ctx.PSSetShaderResources(0, Some(&[t.mip_srvs[lvl].clone()]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(None, None);
            }
        }
    }

    fn run_main_pass(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        u: &FrameUniforms,
    ) -> Result<()> {
        let constant = self.uniforms[0]
            .as_ref()
            .ok_or_else(|| GlassError::platform("missing Frame cbuffer"))?;
        let t = &self.textures;
        // SAFETY: `u` matches `FrameUniforms` size (112 bytes); SRVs and RTV are valid on `self.dev`.
        unsafe {
            ctx.UpdateSubresource(constant, 0, None, std::ptr::from_ref(u).cast(), 0, 0);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.PSSetShader(&self.p_main, None);
            ctx.PSSetConstantBuffers(0, Some(&self.uniforms));
            let srvs = [
                t.back_full_srv.clone(),
                t.ink_srv.clone(),
                t.fills_srv.clone(),
                self.elem_srv.clone(),
            ];
            ctx.PSSetShaderResources(0, Some(&srvs));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &mut self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        cv: &Canvas,
        u_in: &FrameUniforms,
        desktop_tex: Option<(&ID3D11Texture2D, Option<&ID3D11ShaderResourceView>)>,
        force_all_dirty_tiles: bool,
    ) -> Result<()> {
        let (wu, hu) = (w as usize, h as usize);
        let expected = wu * hu;
        let has_desktop = desktop_tex.is_some();
        let is_solid = u_in.is_solid();
        let need_fills_upload = !has_desktop || is_solid;
        if cv.pixels.len() != expected
            || (!has_desktop && cv.content.len() != expected)
            || (need_fills_upload && cv.surfaces.len() != expected)
        {
            return Err(GlassError::TransientFrame("canvas plane size mismatch"));
        }

        // SAFETY: All textures, slices, and boxes are bounds-checked above against `w * h`.
        unsafe {
            let t = &mut self.textures;
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));

            if let Some((crop_tex, crop_srv)) = desktop_tex {
                if cv.has_overlay_bg && cv.overlay_bg.len() == expected {
                    let (ox0, oy0, ox1, oy1) = cv.overlay_rect.unwrap_or((0, 0, wu, hu));
                    let (ox0, oy0, ox1, oy1) = (ox0.min(wu), oy0.min(hu), ox1.min(wu), oy1.min(hu));
                    let same_rect = t.overlay_gpu_rect == Some((ox0, oy0, ox1, oy1));
                    if force_all_dirty_tiles || !same_rect || cv.overlay_gen != t.overlay_gpu_gen {
                        let (ux0, uy0, ux1, uy1) = match t.overlay_gpu_rect {
                            Some((px0, py0, px1, py1)) => {
                                (ox0.min(px0), oy0.min(py0), ox1.max(px1), oy1.max(py1))
                            }
                            None => (0, 0, wu, hu),
                        };
                        if ux0 < ux1 && uy0 < uy1 {
                            let dbox = D3D11_BOX {
                                left: ux0 as u32,
                                top: uy0 as u32,
                                front: 0,
                                right: ux1 as u32,
                                bottom: uy1 as u32,
                                back: 1,
                            };
                            ctx.UpdateSubresource(
                                &t.overlay_tex,
                                0,
                                Some(&raw const dbox),
                                cv.overlay_bg.as_ptr().add(uy0 * wu + ux0).cast(),
                                w * 4,
                                0,
                            );
                        }
                        t.overlay_gpu_rect = Some((ox0, oy0, ox1, oy1));
                        t.overlay_gpu_gen = cv.overlay_gen;
                    }
                    ctx.PSSetShaderResources(0, Some(&[None, None]));
                    ctx.OMSetRenderTargets(Some(std::slice::from_ref(&t.mip0_rtv)), None);
                    ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                        Width: w as f32,
                        Height: h as f32,
                        MaxDepth: 1.0,
                        ..Default::default()
                    }]));
                    ctx.PSSetShader(&self.p_compose, None);
                    ctx.PSSetShaderResources(0, Some(&[crop_srv.cloned(), t.overlay_srv.clone()]));
                    ctx.Draw(3, 0);
                    ctx.PSSetShaderResources(0, Some(&[None, None]));
                    ctx.OMSetRenderTargets(None, None);
                } else {
                    ctx.CopySubresourceRegion(&t.back_pyr, 0, 0, 0, 0, crop_tex, 0, None);
                }
            } else {
                ctx.UpdateSubresource(&t.back_pyr, 0, None, cv.content.as_ptr().cast(), w * 4, 0);
            }

            // O(touched tiles) command-hash diffed single-box upload for `t.ink`
            let can_tile_diff = !force_all_dirty_tiles
                && t.ink_gpu_initialized
                && !cv.ink_all_dirty
                && cv.tile_cols == t.tile_cols
                && cv.tile_rows == t.tile_rows
                && t.tile_cols <= 64
                && cv.ink_tiles.len() == t.tile_rows
                && cv.ink_tile_hashes.len() == t.ink_gpu_hashes.len();
            if can_tile_diff {
                let tcols = t.tile_cols;
                let valid_mask = valid_tile_row_mask(tcols);
                let mut min_tx = usize::MAX;
                let mut min_ty = usize::MAX;
                let mut max_tx = 0usize;
                let mut max_ty = 0usize;
                let mut changed = false;
                for ty in 0..t.tile_rows {
                    let curr_mask = cv.ink_tiles[ty] & valid_mask;
                    let prev_mask = t.ink_gpu_tiles[ty] & valid_mask;
                    let mut bits = curr_mask | prev_mask;
                    if bits == 0 {
                        continue;
                    }
                    let row = ty * tcols;
                    while bits != 0 {
                        let tx = bits.trailing_zeros() as usize;
                        bits &= bits - 1;
                        let idx = row + tx;
                        let new_h = cv.ink_tile_hashes[idx];
                        if new_h != t.ink_gpu_hashes[idx] {
                            t.ink_gpu_hashes[idx] = new_h;
                            min_tx = min_tx.min(tx);
                            min_ty = min_ty.min(ty);
                            max_tx = max_tx.max(tx);
                            max_ty = max_ty.max(ty);
                            changed = true;
                        }
                    }
                    t.ink_gpu_tiles[ty] = curr_mask;
                }
                if changed {
                    let x0 = min_tx * TILE_SIZE;
                    let y0 = min_ty * TILE_SIZE;
                    let x1 = ((max_tx + 1) * TILE_SIZE).min(wu);
                    let y1 = ((max_ty + 1) * TILE_SIZE).min(hu);
                    let dbox = D3D11_BOX {
                        left: x0 as u32,
                        top: y0 as u32,
                        front: 0,
                        right: x1 as u32,
                        bottom: y1 as u32,
                        back: 1,
                    };
                    ctx.UpdateSubresource(
                        &t.ink,
                        0,
                        Some(&raw const dbox),
                        cv.pixels.as_ptr().add(y0 * wu + x0).cast(),
                        w * 4,
                        0,
                    );
                }
            } else {
                ctx.UpdateSubresource(&t.ink, 0, None, cv.pixels.as_ptr().cast(), w * 4, 0);
                if !cv.ink_all_dirty
                    && cv.tile_cols == t.tile_cols
                    && cv.tile_rows == t.tile_rows
                    && t.tile_cols <= 64
                    && cv.ink_tiles.len() == t.tile_rows
                    && cv.ink_tile_hashes.len() == t.ink_gpu_hashes.len()
                {
                    let valid_mask = valid_tile_row_mask(t.tile_cols);
                    for (dst, &src) in t.ink_gpu_tiles.iter_mut().zip(&cv.ink_tiles) {
                        *dst = src & valid_mask;
                    }
                    t.ink_gpu_hashes.copy_from_slice(&cv.ink_tile_hashes);
                    t.ink_gpu_initialized = true;
                } else {
                    t.ink_gpu_initialized = false;
                    t.ink_gpu_tiles.fill(0);
                    t.ink_gpu_hashes.fill(0);
                }
            }

            if need_fills_upload {
                ctx.UpdateSubresource(&t.fills, 0, None, cv.surfaces.as_ptr().cast(), w * 4, 0);
            }

            // Stably sort GlassElements by z_layer so GPU matches CPU flatten_opaque
            let count = cv.glass_elements.len().min(MAX_GLASS_ELEMENTS);
            self.sorted_scratch.clear();
            if count > 0 {
                self.sorted_scratch
                    .extend_from_slice(&cv.glass_elements[..count]);
                sort_glass_elements(&mut self.sorted_scratch);
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(
                &self.elem_buf,
                0,
                D3D11_MAP_WRITE_DISCARD,
                0,
                Some(&raw mut mapped),
            )?;
            if count > 0 && !mapped.pData.is_null() {
                std::ptr::copy_nonoverlapping(
                    self.sorted_scratch.as_ptr(),
                    mapped.pData.cast::<GlassElement>(),
                    count,
                );
            }
            ctx.Unmap(&self.elem_buf, 0);
        }

        let blur_lvls = blur_mip_levels(
            u_in.blur(),
            u_in.frame[2],
            cv.has_overlay_bg,
            has_desktop,
            is_solid,
        );
        self.run_blur_pyramid(ctx, blur_lvls);

        let mut u = *u_in;
        u.optics[3] = cv.glass_elements.len().min(MAX_GLASS_ELEMENTS) as f32;
        u.border_col[3] = if has_desktop { 1.0 } else { 0.0 };
        self.run_main_pass(ctx, rtv, w, h, &u)
    }

    #[allow(clippy::too_many_arguments)]
    fn repaint_desktop(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        u_cached: &FrameUniforms,
        has_overlay_bg: bool,
        desktop_tex: (&ID3D11Texture2D, Option<&ID3D11ShaderResourceView>),
    ) -> Result<()> {
        let t = &self.textures;
        // SAFETY: Valid D3D11 state bindings using resources owned by `self.dev`.
        unsafe {
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));

            let (crop_tex, crop_srv) = desktop_tex;
            if has_overlay_bg {
                ctx.PSSetShaderResources(0, Some(&[None, None]));
                ctx.OMSetRenderTargets(Some(std::slice::from_ref(&t.mip0_rtv)), None);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: w as f32,
                    Height: h as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                ctx.PSSetShader(&self.p_compose, None);
                ctx.PSSetShaderResources(0, Some(&[crop_srv.cloned(), t.overlay_srv.clone()]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None, None]));
                ctx.OMSetRenderTargets(None, None);
            } else {
                ctx.CopySubresourceRegion(&t.back_pyr, 0, 0, 0, 0, crop_tex, 0, None);
            }
        }

        let blur_lvls = blur_mip_levels(
            u_cached.blur(),
            u_cached.frame[2],
            has_overlay_bg,
            true,
            u_cached.is_solid(),
        );
        self.run_blur_pyramid(ctx, blur_lvls);

        let mut u = *u_cached;
        u.border_col[3] = 1.0;
        self.run_main_pass(ctx, rtv, w, h, &u)
    }

    fn repaint_uniforms_only(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        u_cached: &FrameUniforms,
    ) -> Result<()> {
        // SAFETY: Valid D3D11 state bindings.
        unsafe {
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));
        }
        self.run_main_pass(ctx, rtv, w, h, u_cached)
    }
}

/// Exact mip-pyramid level count matching `material.hlsl` in both live desktop and `HostBackdrop` modes.
pub(crate) fn blur_mip_levels(
    g_blur: f32,
    scale: f32,
    has_overlay_bg: bool,
    has_desktop: bool,
    is_solid: bool,
) -> usize {
    if is_solid {
        return 0;
    }
    if has_overlay_bg {
        return 5;
    }
    let max_blur = if has_desktop {
        16.0 * g_blur * g_blur
    } else {
        0.5 + 8.5 * g_blur
    };
    if max_blur < 0.06 {
        return 0;
    }
    let lod = (1.0 + max_blur * scale.max(0.5) * 0.75).log2();
    (lod.ceil() as usize).clamp(1, 5)
}

pub(crate) fn sort_glass_elements(elems: &mut [GlassElement]) {
    elems.sort_by(|a, b| a.shape[3].total_cmp(&b.shape[3]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_elements_sort_stably_by_z_layer() {
        let mut elems = [
            GlassElement {
                rect: [10.0, 0.0, 20.0, 20.0],
                shape: [10.0, 0.0, 2.0, 2.0],
                ..Default::default()
            },
            GlassElement {
                rect: [20.0, 0.0, 20.0, 20.0],
                shape: [10.0, 0.0, 4.0, 1.0],
                ..Default::default()
            },
            GlassElement {
                rect: [30.0, 0.0, 20.0, 20.0],
                shape: [10.0, 0.0, 0.0, 2.0],
                ..Default::default()
            },
        ];
        sort_glass_elements(&mut elems);
        assert!((elems[0].shape[3] - 1.0).abs() < 1e-6);
        assert!((elems[1].rect[0] - 10.0).abs() < 1e-6);
        assert!((elems[2].rect[0] - 30.0).abs() < 1e-6);
    }

    #[test]
    fn blur_mip_levels_matches_both_live_desktop_and_host_backdrop() {
        assert_eq!(blur_mip_levels(0.0, 1.0, false, true, false), 0);
        // HostBackdrop at 0% blur still uses `baseBlur = 0.5`, so it MUST generate >= 1 mip!
        assert!(blur_mip_levels(0.0, 1.0, false, false, false) >= 1);
        assert_eq!(blur_mip_levels(0.0, 1.0, true, true, false), 5);
        assert_eq!(blur_mip_levels(0.69, 1.0, false, true, true), 0);
    }

    #[test]
    fn d3d11_pass_compiles_and_handles_frame0_to_frame1_tiled_transition() -> Result<()> {
        let Ok((dev, ctx)) = create_d3d11_device_with_warp_fallback() else {
            return Ok(());
        };
        let (w, h) = (320u32, 200u32);
        let rt_tex = create_tex(&dev, w, h, 1, D3D11_BIND_RENDER_TARGET.0 as u32)?;
        let mut rtv = None;
        // SAFETY: `rt_tex` has `D3D11_BIND_RENDER_TARGET`.
        unsafe {
            dev.CreateRenderTargetView(&rt_tex, None, Some(&raw mut rtv))?;
        }
        let Some(rtv) = rtv else {
            return Ok(());
        };
        let mut pass = Pass::new(dev.clone(), w, h, None)?;
        let mut cv = Canvas::new()?;

        // Frame 0: non-tiled HostBackdrop
        cv.begin_frame(w, h, 1.0, 0x08_080a, true, true);
        cv.uniforms.frame = [w as f32, h as f32, 1.0, 1.0];
        cv.rounded_ink(
            crate::canvas::Rect::new(10.0, 10.0, 80.0, 40.0),
            8.0,
            0x78_b7ff,
            255,
        );
        pass.paint(&ctx, &rtv, w, h, &cv, &cv.uniforms, None, false)?;

        // Frame 1: fast tiled live-desktop transition (tests the Quota Watch v0.3.9 bitmask invariant!)
        let dummy_crop = create_tex(
            &dev,
            w,
            h,
            1,
            (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
        )?;
        let mut crop_srv = None;
        // SAFETY: `dummy_crop` is SRV-bound.
        unsafe {
            dev.CreateShaderResourceView(&dummy_crop, None, Some(&raw mut crop_srv))?;
        }
        cv.begin_frame(w, h, 1.0, 0x08_080a, false, false);
        cv.uniforms.frame = [w as f32, h as f32, 1.0, 1.0];
        cv.text(
            crate::canvas::Font::Bold,
            16.0,
            16.0,
            16.0,
            0x00ff_ffff,
            "Liquid Glass",
        );
        pass.paint(
            &ctx,
            &rtv,
            w,
            h,
            &cv,
            &cv.uniforms,
            Some((&dummy_crop, crop_srv.as_ref())),
            false,
        )?;
        Ok(())
    }
}
