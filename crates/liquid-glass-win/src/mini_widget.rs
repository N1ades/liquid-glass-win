//! Always-on-top floating Liquid Glass Mini-Widget (`SW_SHOWNOACTIVATE` capsule HUD).
//!
//! Runs on an isolated thread using a per-pixel-alpha `WS_EX_LAYERED | WS_EX_TOPMOST |
//! WS_EX_TOOLWINDOW` surface presented via `UpdateLayeredWindow`. Uses per-HWND `GWLP_USERDATA`
//! state (zero static globals), supports smooth drag-anywhere on left-click, double-click callback
//! to focus the main window, and right-click close.

use crate::canvas::Canvas;
use crate::error::{GlassError, Result};
use std::mem::zeroed;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicIsize, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

type H = isize;

const WM_CLOSE_MINI: u32 = 0x8021;
const WM_REDRAW_MINI: u32 = 0x8022;
const GWLP_USERDATA: i32 = -21;

/// Configuration for a floating always-on-top Liquid Glass [`MiniWidgetHandle`].
#[derive(Clone, Debug)]
pub struct MiniWidgetConfig {
    pub title: String,
    pub class_name: String,
    pub width_dip: f32,
    pub height_dip: f32,
    /// Optional initial `(x, y)` in physical screen pixels; defaults to top-right with 28px margin.
    pub initial_pos: Option<(i32, i32)>,
    /// Periodic redraw interval (e.g. `120 ms` for live BPM/metric sparklines).
    pub refresh_interval: Duration,
}

impl MiniWidgetConfig {
    /// Creates a standard `228 × 56` DIP floating HUD capsule configuration.
    #[must_use]
    pub fn capsule(title: impl Into<String>, class_name: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            class_name: class_name.into(),
            width_dip: 228.0,
            height_dip: 56.0,
            initial_pos: None,
            refresh_interval: Duration::from_millis(120),
        }
    }
}

/// Thread-safe handle controlling a running floating Liquid Glass mini-widget.
#[derive(Clone)]
pub struct MiniWidgetHandle {
    open: Arc<AtomicBool>,
    hwnd: Arc<AtomicIsize>,
}

impl MiniWidgetHandle {
    /// Spawns a new floating mini-widget on a dedicated Win32 UI thread.
    ///
    /// - `render(cv, width_px, height_px, scale)`: draws premultiplied or straight ARGB pixels onto
    ///   `cv` (start with `cv.begin(pw, ph, scale, bg); cv.clear_transparent();`).
    /// - `on_double_click`: invoked when the user double-clicks the capsule (e.g., open main app).
    ///
    /// # Errors
    /// Returns [`GlassError::Platform`] if spawning the widget thread fails.
    pub fn spawn<R, D>(config: MiniWidgetConfig, render: R, on_double_click: D) -> Result<Self>
    where
        R: FnMut(&mut Canvas, u32, u32, f32) + Send + 'static,
        D: Fn() + Send + Sync + 'static,
    {
        let open = Arc::new(AtomicBool::new(true));
        let hwnd = Arc::new(AtomicIsize::new(0));
        let open_t = Arc::clone(&open);
        let hwnd_t = Arc::clone(&hwnd);
        thread::Builder::new()
            .name("lgw-mini-widget".into())
            .spawn(move || {
                let _ = run_mini_loop(&config, &hwnd_t, render, &on_double_click);
                hwnd_t.store(0, Ordering::Release);
                open_t.store(false, Ordering::Release);
            })
            .map_err(|e| GlassError::platform(format!("Mini-widget thread spawn failed: {e}")))?;
        Ok(Self { open, hwnd })
    }

    /// True while the mini-widget thread and window are alive.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    /// Requests an immediate repaint of the mini-widget without waiting for `refresh_interval`.
    pub fn request_redraw(&self) {
        let h = self.hwnd.load(Ordering::Acquire);
        if h != 0 {
            // SAFETY: Valid HWND stored by the live mini-widget thread.
            unsafe {
                let _ = PostMessageW(h, WM_REDRAW_MINI, 0, 0);
            }
        }
    }

    /// Closes the mini-widget asynchronously.
    pub fn close(&self) {
        let h = self.hwnd.load(Ordering::Acquire);
        if h != 0 {
            // SAFETY: Valid HWND stored by the live mini-widget thread.
            unsafe {
                let _ = PostMessageW(h, WM_CLOSE_MINI, 0, 0);
            }
        }
    }
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Size {
    cx: i32,
    cy: i32,
}

#[repr(C)]
struct BlendFunction {
    op: u8,
    flags: u8,
    alpha: u8,
    format: u8,
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    compression: u32,
    image_size: u32,
    xpels: i32,
    ypels: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct Msg {
    hwnd: H,
    code: u32,
    w: usize,
    l: isize,
    time: u32,
    pt: Point,
    priv_: u32,
}

#[repr(C)]
struct WndClassW {
    style: u32,
    proc: unsafe extern "system" fn(H, u32, usize, isize) -> isize,
    cls_extra: i32,
    wnd_extra: i32,
    inst: H,
    icon: H,
    cursor: H,
    bg: H,
    menu: *const u16,
    name: *const u16,
}

#[repr(C)]
struct CreateStructW {
    create_params: isize,
    instance: H,
    menu: H,
    parent: H,
    cy: i32,
    cx: i32,
    y: i32,
    x: i32,
    style: i32,
    name: *const u16,
    class: *const u16,
    ex_style: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> H;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDpiForSystem() -> u32;
    fn RegisterClassW(c: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        cls: *const u16,
        title: *const u16,
        st: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        par: H,
        menu: H,
        inst: H,
        param: isize,
    ) -> H;
    fn DefWindowProcW(hwnd: H, msg: u32, w: usize, l: isize) -> isize;
    fn SetWindowLongPtrW(hwnd: H, index: i32, val: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: H, index: i32) -> isize;
    fn PeekMessageW(m: *mut Msg, w: H, min: u32, max: u32, rem: u32) -> i32;
    fn TranslateMessage(m: *const Msg) -> i32;
    fn DispatchMessageW(m: *const Msg) -> isize;
    fn DestroyWindow(hwnd: H) -> i32;
    fn ShowWindow(hwnd: H, cmd: i32) -> i32;
    fn ReleaseCapture() -> i32;
    fn SendMessageW(hwnd: H, msg: u32, w: usize, l: isize) -> isize;
    fn PostMessageW(hwnd: H, msg: u32, w: usize, l: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn GetSystemMetrics(index: i32) -> i32;
    fn MsgWaitForMultipleObjectsEx(n: u32, p: *const H, ms: u32, mask: u32, flags: u32) -> u32;
    fn UpdateLayeredWindow(
        hwnd: H,
        hdc_dst: H,
        ppt_dst: *const Point,
        psize: *const Size,
        hdc_src: H,
        ppt_src: *const Point,
        cr_key: u32,
        pblend: *const BlendFunction,
        flags: u32,
    ) -> i32;
    fn GetDC(hwnd: H) -> H;
    fn ReleaseDC(hwnd: H, hdc: H) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: H) -> H;
    fn DeleteDC(hdc: H) -> i32;
    fn CreateDIBSection(
        hdc: H,
        bmi: *const std::ffi::c_void,
        usage: u32,
        bits: *mut *mut u32,
        sec: H,
        off: u32,
    ) -> H;
    fn SelectObject(hdc: H, obj: H) -> H;
    fn DeleteObject(obj: H) -> i32;
}

struct MiniContext {
    reopen_requested: AtomicBool,
    redraw_requested: AtomicBool,
}

struct MiniGuard(H, *mut MiniContext);

impl Drop for MiniGuard {
    fn drop(&mut self) {
        // SAFETY: `DestroyWindow` clears `GWLP_USERDATA` in `WM_NCDESTROY`.
        unsafe {
            let _ = DestroyWindow(self.0);
            if !self.1.is_null() {
                drop(Box::from_raw(self.1));
                self.1 = std::ptr::null_mut();
            }
        }
    }
}

struct GdiGuard(H, H, H, H);

impl Drop for GdiGuard {
    fn drop(&mut self) {
        // SAFETY: Release owned GDI objects.
        unsafe {
            if self.3 != 0 && self.1 != 0 {
                let _ = SelectObject(self.1, self.3);
            }
            if self.2 != 0 {
                let _ = DeleteObject(self.2);
            }
            if self.1 != 0 {
                let _ = DeleteDC(self.1);
            }
            if self.0 != 0 {
                let _ = ReleaseDC(0, self.0);
            }
        }
    }
}

unsafe extern "system" fn mini_proc(hwnd: H, msg: u32, w: usize, l: isize) -> isize {
    if msg == 0x0081 && l != 0 {
        // SAFETY: `l` is a valid `CREATESTRUCTW`.
        let cs = unsafe { &*(l as *const CreateStructW) };
        if cs.create_params != 0 {
            // SAFETY: Valid HWND and context pointer owned by `run_mini_loop`.
            unsafe {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.create_params);
            }
        }
        // SAFETY: Standard Win32 default handling.
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    // SAFETY: `GWLP_USERDATA` holds 0 or a valid `*const MiniContext`.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const MiniContext;
    if msg == 0x0082 {
        // SAFETY: Clear pointer on `WM_NCDESTROY`.
        unsafe {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, msg, w, l);
        }
    }
    match msg {
        0x0201 => {
            // WM_LBUTTONDOWN -> drag anywhere on the capsule.
            // SAFETY: Standard Win32 non-client caption drag.
            unsafe {
                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, 0x00A1, 2, 0);
            }
            0
        }
        0x0203 => {
            if !raw.is_null() {
                // SAFETY: `MiniContext` outlives `DestroyWindow`.
                unsafe { (*raw).reopen_requested.store(true, Ordering::Release) };
            }
            0
        }
        WM_REDRAW_MINI => {
            if !raw.is_null() {
                // SAFETY: `MiniContext` outlives `DestroyWindow`.
                unsafe { (*raw).redraw_requested.store(true, Ordering::Release) };
            }
            0
        }
        0x0204 | 0x0205 | WM_CLOSE_MINI | 0x0010 => {
            // SAFETY: Post thread quit message cleanly.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: Standard Win32 default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn run_mini_loop<R, D>(
    config: &MiniWidgetConfig,
    hwnd_slot: &AtomicIsize,
    mut render: R,
    on_double_click: &D,
) -> Result<()>
where
    R: FnMut(&mut Canvas, u32, u32, f32),
    D: Fn(),
{
    // SAFETY: Current module handle lookup.
    let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let cls = wide(&config.class_name);
    let wc = WndClassW {
        style: 0x0008, // CS_DBLCLKS
        proc: mini_proc,
        cls_extra: 0,
        wnd_extra: 0,
        inst,
        icon: 0,
        cursor: 0,
        bg: 0,
        menu: std::ptr::null(),
        name: cls.as_ptr(),
    };
    // SAFETY: Valid `WndClassW`.
    unsafe {
        let _ = RegisterClassW(&raw const wc);
    }

    // SAFETY: Read-only DPI & primary screen width queries.
    #[allow(clippy::cast_precision_loss)]
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
    let scale = (dpi / 96.0).clamp(1.0, 2.5);
    #[allow(clippy::cast_possible_truncation)]
    let pw = (config.width_dip * scale).round().max(1.0) as i32;
    #[allow(clippy::cast_possible_truncation)]
    let ph = (config.height_dip * scale).round().max(1.0) as i32;
    // SAFETY: Pure metric read.
    let scr_w = unsafe { GetSystemMetrics(0) }.max(640);
    let (init_x, init_y) = config
        .initial_pos
        .unwrap_or(((scr_w - pw - 28).max(20), 28));

    let ex_style = 0x0008_0000 | 0x0000_0008 | 0x0000_0080; // WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW
    let style = 0x8000_0000u32; // WS_POPUP
    let title = wide(&config.title);
    let ctx_ptr = Box::into_raw(Box::new(MiniContext {
        reopen_requested: AtomicBool::new(false),
        redraw_requested: AtomicBool::new(true),
    }));
    // SAFETY: Valid class, title, and heap-allocated `MiniContext`.
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            cls.as_ptr(),
            title.as_ptr(),
            style,
            init_x,
            init_y,
            pw,
            ph,
            0,
            0,
            inst,
            ctx_ptr as isize,
        )
    };
    if hwnd == 0 {
        // SAFETY: Reclaim context on window creation failure.
        unsafe {
            drop(Box::from_raw(ctx_ptr));
        }
        return Err(GlassError::platform("Failed to create mini-widget window"));
    }

    let _guard = MiniGuard(hwnd, ctx_ptr);
    // SAFETY: `ctx_ptr` remains valid until `_guard` drops.
    let ctx = unsafe { &*ctx_ptr };
    hwnd_slot.store(hwnd, Ordering::Release);

    // SAFETY: Acquire screen DC, compatible memory DC, and 32-bit DIB section.
    let (screen_dc, mem_dc, dib, old_obj, bits) = unsafe {
        let screen_dc = GetDC(0);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BitmapInfoHeader {
            size: u32::try_from(size_of::<BitmapInfoHeader>()).unwrap_or(40),
            width: pw,
            height: -ph,
            planes: 1,
            bits: 32,
            compression: 0,
            image_size: 0,
            xpels: 0,
            ypels: 0,
            clr_used: 0,
            clr_important: 0,
        };
        let mut bits: *mut u32 = std::ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, (&raw const bmi).cast(), 0, &raw mut bits, 0, 0);
        let old_obj = if dib != 0 {
            SelectObject(mem_dc, dib)
        } else {
            0
        };
        (screen_dc, mem_dc, dib, old_obj, bits)
    };
    let _gdi = GdiGuard(screen_dc, mem_dc, dib, old_obj);
    if screen_dc == 0 || mem_dc == 0 || dib == 0 || bits.is_null() {
        return Err(GlassError::platform("Failed to allocate mini-widget DIB"));
    }

    let mut cv = Canvas::new()?;
    // SAFETY: `Msg` is plain-old-data.
    let mut msg: Msg = unsafe { zeroed() };
    let mut last_draw: Option<Instant> = None;
    let mut shown = false;

    'outer: loop {
        // SAFETY: Drain thread messages.
        while unsafe { PeekMessageW(&raw mut msg, 0, 0, 0, 1) } != 0 {
            if msg.code == 0x0012 {
                break 'outer;
            }
            // SAFETY: Standard message dispatch.
            unsafe {
                let _ = TranslateMessage(&raw const msg);
                let _ = DispatchMessageW(&raw const msg);
            }
        }
        if ctx.reopen_requested.swap(false, Ordering::AcqRel) {
            on_double_click();
        }
        let forced = ctx.redraw_requested.swap(false, Ordering::AcqRel);
        if forced || last_draw.is_none_or(|t| t.elapsed() >= config.refresh_interval) {
            last_draw = Some(Instant::now());
            render(
                &mut cv,
                u32::try_from(pw).unwrap_or(1),
                u32::try_from(ph).unwrap_or(1),
                scale,
            );
            let px = cv.pixels();
            let count = usize::try_from(pw)
                .unwrap_or(0)
                .saturating_mul(usize::try_from(ph).unwrap_or(0))
                .min(px.len());
            // SAFETY: `bits` owns `pw * ph` 32-bit pixels.
            unsafe {
                let dst = std::slice::from_raw_parts_mut(bits, count);
                for (d, &s) in dst.iter_mut().zip(px.iter().take(count)) {
                    let a = (s >> 24) & 0xFF;
                    if a == 255 {
                        *d = s;
                    } else if a == 0 {
                        *d = 0;
                    } else {
                        let r = (((s >> 16) & 0xFF) * a + 127) / 255;
                        let g = (((s >> 8) & 0xFF) * a + 127) / 255;
                        let b = ((s & 0xFF) * a + 127) / 255;
                        *d = (a << 24) | (r << 16) | (g << 8) | b;
                    }
                }
            }
            let src_pt = Point { x: 0, y: 0 };
            let sz = Size { cx: pw, cy: ph };
            let blend = BlendFunction {
                op: 0,
                flags: 0,
                alpha: 255,
                format: 1, // AC_SRC_ALPHA
            };
            // SAFETY: Valid layered HWND, memory DIB, and blend parameters.
            unsafe {
                let _ = UpdateLayeredWindow(
                    hwnd,
                    screen_dc,
                    std::ptr::null(),
                    &raw const sz,
                    mem_dc,
                    &raw const src_pt,
                    0,
                    &raw const blend,
                    2, // ULW_ALPHA
                );
            }
            if !shown {
                // SAFETY: Reveal without stealing foreground focus (`SW_SHOWNOACTIVATE = 4`).
                unsafe {
                    let _ = ShowWindow(hwnd, 4);
                }
                shown = true;
            }
        }
        let wait_ms =
            u32::try_from(config.refresh_interval.as_millis().clamp(16, 120)).unwrap_or(30);
        // SAFETY: Queue-aware Win32 sleep.
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(0, std::ptr::null(), wait_ms, 0x04FF, 4);
        }
    }
    Ok(())
}
