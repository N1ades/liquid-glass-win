//! Per-HWND frameless Windows 11 Liquid Glass window host.
//!
//! Stores per-window state in `GWLP_USERDATA` (zero `thread_local!` single-window limitations),
//! integrates `DirectComposition` + D3D11 + borderless WGC live desktop refraction with
//! `DwmFlush`-locked zero-lag `VBlank` drag, Per-Monitor V2 DPI, automatic `DeviceLost` GPU
//! recovery, IME composition pre-edit, Explorer drag-and-drop (`WM_DROPFILES`), power events,
//! global hotkeys, and automatic GDI fallback.

use crate::canvas::{Canvas, Rect};
use crate::error::{GlassError, Result};
#[cfg(feature = "gpu")]
use crate::gpu::{OffscreenRenderer, Scene, ScreenRect};
use crate::theme::{Accessibility, Theme, blend, is_dark};
use crate::window::accessibility::read_accessibility;
use crate::window::drag::DragRegion;
#[cfg(feature = "gpu")]
use crate::window::drag::{clamp_drag_y, primary_mouse_vk};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::mem::zeroed;
use std::path::PathBuf;
use std::time::{Duration, Instant};

type H = isize;

const DRAG_TIMER_ID: usize = 1;
const WS_POPUP: u32 = 0x8000_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;
const DWMWA_BORDER_COLOR: u32 = 34;
const GWLP_USERDATA: i32 = -21;
const GCS_COMPSTR: u32 = 0x0008;
const GCS_RESULTSTR: u32 = 0x0800;
const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;

/// Monitor work area or window rectangle in physical screen coordinates.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WorkArea {
    /// Width in physical pixels.
    #[must_use]
    pub const fn width(self) -> i32 {
        self.right - self.left
    }

    /// Height in physical pixels.
    #[must_use]
    pub const fn height(self) -> i32 {
        self.bottom - self.top
    }
}

/// Window sizing strategy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowSizeMode {
    /// Fixed logical DIP canvas scaled cleanly by monitor DPI and user UI scale (`75..=150%`).
    FixedAspect { width: f32, height: f32 },
    /// Freely resizable frameless window with logical DIP initial, minimum, and optional maximum bounds.
    Resizable {
        initial: (f32, f32),
        min: (f32, f32),
        max: Option<(f32, f32)>,
    },
}

impl WindowSizeMode {
    /// Returns the initial logical `(width, height)` in DIPs.
    #[must_use]
    pub const fn initial_logical(self) -> (f32, f32) {
        match self {
            Self::FixedAspect { width, height } => (width, height),
            Self::Resizable { initial, .. } => initial,
        }
    }

    /// Computes a safe logical-to-physical scale factor that fits inside `work_w × work_h`.
    #[must_use]
    pub fn fit_scale(self, dpi: f32, ui_scale_pct: u16, work_w: i32, work_h: i32) -> f32 {
        let (lw, lh) = self.initial_logical();
        let desired = (dpi / 96.0) * (f32::from(ui_scale_pct.clamp(75, 150)) / 100.0);
        #[allow(clippy::cast_precision_loss)]
        let max_w = (work_w.max(640) - 24) as f32 / lw.max(1.0);
        #[allow(clippy::cast_precision_loss)]
        let max_h = (work_h.max(480) - 24) as f32 / lh.max(1.0);
        desired.min(max_w).min(max_h).clamp(0.65, 3.0)
    }

    /// True when the window allows border resizing.
    #[must_use]
    pub const fn is_resizable(self) -> bool {
        matches!(self, Self::Resizable { .. })
    }
}

/// Configuration for creating a frameless Windows 11 Liquid Glass [`WindowSurface`].
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct WindowConfig {
    /// Window title (taskbar, Alt+Tab, and `FindWindowExW`).
    pub title: String,
    /// Win32 window class name (must be unique per app window type).
    pub class_name: String,
    /// Fixed-aspect or freely resizable window geometry.
    pub size_mode: WindowSizeMode,
    /// User UI scale percentage (`75..=150`).
    pub ui_scale_pct: u16,
    /// Height of the frameless header drag strip in logical DIPs.
    pub header_h: f32,
    /// Enable native Explorer drag-and-drop (`DragAcceptFiles` + `WM_DROPFILES`).
    pub allow_file_drop: bool,
    /// Forward `WM_POWERBROADCAST` suspend/resume notifications in [`PollFrame::power_events`].
    pub enable_power_events: bool,
    /// Optional Win32 icon resource ID (e.g. `Some(1)`) applied via `WM_SETICON`.
    pub icon_resource_id: Option<u16>,
    /// Create as a hidden non-activating audit surface (`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`).
    pub hidden_audit: bool,
    /// Optional persistent HLSL bytecode cache directory.
    pub shader_cache_dir: Option<PathBuf>,
}

impl WindowConfig {
    /// Convenience constructor for a standard fixed-aspect Liquid Glass app window.
    #[must_use]
    pub fn fixed(
        title: impl Into<String>,
        class_name: impl Into<String>,
        width: f32,
        height: f32,
    ) -> Self {
        Self {
            title: title.into(),
            class_name: class_name.into(),
            size_mode: WindowSizeMode::FixedAspect { width, height },
            ui_scale_pct: 100,
            header_h: 64.0,
            allow_file_drop: false,
            enable_power_events: false,
            icon_resource_id: Some(1),
            hidden_audit: false,
            shader_cache_dir: None,
        }
    }
}

/// System power state transition received via `WM_POWERBROADCAST`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerEvent {
    /// System is entering sleep / Modern Standby.
    Suspend,
    /// System resumed from sleep / Modern Standby.
    Resume,
}

/// Logical keyboard command normalized from Win32 `WM_KEYDOWN`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Tab,
    BackTab,
    NextPage,
    PreviousPage,
    Left,
    Right,
    SelectLeft,
    SelectRight,
    WordLeft,
    WordRight,
    SelectWordLeft,
    SelectWordRight,
    Up,
    Down,
    Home,
    End,
    SelectHome,
    SelectEnd,
    Enter,
    Escape,
    Space,
    Backspace,
    BackspaceWord,
    Delete,
    DeleteWord,
    SelectAll,
    Paste,
    Copy,
    Cut,
    Undo,
    ScaleUp,
    ScaleDown,
    ScaleReset,
    Screenshot,
}

/// Per-frame pointer and modifier state in logical DIPs.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct InputState {
    pub mx: f32,
    pub my: f32,
    pub press_x: f32,
    pub press_y: f32,
    pub pressed: bool,
    pub down: bool,
    pub clicked: bool,
    pub right_clicked: bool,
    pub wheel: f32,
    pub ctrl: bool,
    pub shift: bool,
    pub now: Instant,
}

impl InputState {
    /// True iff the primary button was both pressed AND released inside `r`
    /// (prevents drag-off / drag-onto accidental activation).
    #[must_use]
    pub fn clicked_in(&self, r: Rect) -> bool {
        self.clicked && r.contains(self.mx, self.my) && r.contains(self.press_x, self.press_y)
    }

    /// Returns a neutralized pointer state for layers underneath an open modal sheet so background
    /// cards and controls never hover-highlight or accept clicks through the modal.
    #[must_use]
    pub fn masked(&self) -> Self {
        Self {
            mx: -9_999.0,
            my: -9_999.0,
            press_x: -9_999.0,
            press_y: -9_999.0,
            pressed: false,
            down: false,
            clicked: false,
            right_clicked: false,
            wheel: 0.0,
            ctrl: self.ctrl,
            shift: self.shift,
            now: self.now,
        }
    }
}

/// Complete batch of input & system events produced by [`WindowSurface::poll`].
#[derive(Clone, Debug)]
pub struct PollFrame {
    pub input: InputState,
    pub keys: Vec<Key>,
    pub chars: Vec<char>,
    /// Raw `(vk, ctrl, shift)` non-repeat keydowns for app-specific shortcuts.
    pub raw_keys: Vec<(u16, bool, bool)>,
    /// Active CJK/IME pre-edit composition string (if any).
    pub ime_preedit: Option<String>,
    /// File paths dropped onto the window via Explorer drag-and-drop.
    pub dropped_files: Vec<String>,
    /// Power suspend/resume events received this frame.
    pub power_events: Vec<PowerEvent>,
    /// Global hotkey IDs fired via `WM_HOTKEY`.
    pub hotkeys: Vec<i32>,
    /// True if the window lost focus or capture this frame.
    pub blurred: bool,
    /// True if the window moved to a monitor with a different DPI.
    pub dpi_changed: bool,
    /// True if Windows accessibility/theme settings changed.
    pub accessibility_changed: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: H,
    code: u32,
    w: usize,
    l: isize,
    time: u32,
    pt: Point,
    private: u32,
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

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    monitor: WorkArea,
    work: WorkArea,
    flags: u32,
}

#[repr(C)]
struct MinMaxInfo {
    reserved: Point,
    max_size: Point,
    max_position: Point,
    min_track_size: Point,
    max_track_size: Point,
}

#[repr(C)]
struct WindowPos {
    hwnd: H,
    after: H,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
}

#[repr(C)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bpp: u16,
    compression: u32,
    image_size: u32,
    hres: i32,
    vres: i32,
    used: u32,
    important: u32,
    color: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> H;
    fn GetLastError() -> u32;
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(hmem: isize) -> *mut u8;
    fn GlobalUnlock(hmem: isize) -> i32;
    fn GlobalFree(hmem: isize) -> isize;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(src: H) -> H;
    fn DeleteDC(dc: H) -> i32;
    fn CreateDIBSection(
        dc: H,
        info: *const std::ffi::c_void,
        usage: u32,
        bits: *mut *mut u32,
        section: H,
        offset: u32,
    ) -> H;
    fn SelectObject(dc: H, obj: H) -> H;
    fn DeleteObject(obj: H) -> i32;
    fn BitBlt(dest: H, x: i32, y: i32, w: i32, h: i32, src: H, sx: i32, sy: i32, op: u32) -> i32;
    fn GdiFlush() -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: H, attr: u32, value: *const std::ffi::c_void, size: u32) -> i32;
    #[cfg(feature = "gpu")]
    fn DwmFlush() -> i32;
}

#[link(name = "shcore")]
unsafe extern "system" {
    #[cfg(feature = "gpu")]
    fn GetDpiForMonitor(hmonitor: H, dpi_type: u32, dpi_x: *mut u32, dpi_y: *mut u32) -> i32;
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: H) -> H;
    fn ImmGetCompositionStringW(himc: H, index: u32, buf: *mut std::ffi::c_void, len: u32) -> i32;
    fn ImmReleaseContext(hwnd: H, himc: H) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn DragAcceptFiles(hwnd: H, accept: i32);
    fn DragQueryFileW(hdrop: usize, index: u32, buf: *mut u16, cch: u32) -> u32;
    fn DragFinish(hdrop: usize);
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(wc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: H,
        menu: H,
        inst: H,
        param: isize,
    ) -> H;
    fn DefWindowProcW(hwnd: H, msg: u32, w: usize, l: isize) -> isize;
    fn DestroyWindow(hwnd: H) -> i32;
    fn ShowWindow(hwnd: H, cmd: i32) -> i32;
    fn SetWindowLongW(hwnd: H, index: i32, val: i32) -> i32;
    fn GetWindowLongW(hwnd: H, index: i32) -> i32;
    fn SetWindowLongPtrW(hwnd: H, index: i32, val: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: H, index: i32) -> isize;
    fn SetWindowPos(hwnd: H, after: H, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn BringWindowToTop(hwnd: H) -> i32;
    fn SetForegroundWindow(hwnd: H) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: H, low: u32, high: u32, how: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn MsgWaitForMultipleObjectsEx(n: u32, p: *const H, ms: u32, mask: u32, flags: u32) -> u32;
    fn GetDC(hwnd: H) -> H;
    fn ReleaseDC(hwnd: H, dc: H) -> i32;
    fn GetForegroundWindow() -> H;
    fn GetKeyState(key: i32) -> i16;
    #[cfg(feature = "gpu")]
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SetCapture(hwnd: H) -> H;
    fn GetCapture() -> H;
    fn ReleaseCapture() -> i32;
    fn SendMessageW(hwnd: H, msg: u32, w: usize, l: isize) -> isize;
    fn SetTimer(hwnd: H, id: usize, elapse_ms: u32, func: usize) -> usize;
    fn KillTimer(hwnd: H, id: usize) -> i32;
    fn OpenClipboard(hwnd: H) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(fmt: u32, hmem: isize) -> isize;
    fn CloseClipboard() -> i32;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn ScreenToClient(hwnd: H, pt: *mut Point) -> i32;
    fn WindowFromPoint(pt: Point) -> H;
    fn SetCursor(cur: H) -> H;
    fn LoadCursorW(inst: H, name: *const u16) -> H;
    fn LoadImageW(inst: H, name: *const u16, ty: u32, cx: i32, cy: i32, flags: u32) -> H;
    fn IsIconic(hwnd: H) -> i32;
    fn GetClientRect(hwnd: H, r: *mut WorkArea) -> i32;
    fn GetWindowRect(hwnd: H, r: *mut WorkArea) -> i32;
    fn GetDpiForWindow(hwnd: H) -> u32;
    fn GetDpiForSystem() -> u32;
    fn MonitorFromPoint(pt: Point, flags: u32) -> H;
    fn MonitorFromRect(rect: *const WorkArea, flags: u32) -> H;
    fn MonitorFromWindow(hwnd: H, flags: u32) -> H;
    fn GetMonitorInfoW(m: H, info: *mut std::ffi::c_void) -> i32;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
    fn RegisterHotKey(hwnd: H, id: i32, modifiers: u32, vk: u32) -> i32;
    fn UnregisterHotKey(hwnd: H, id: i32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Enables Per-Monitor V2 DPI awareness for crisp `HiDPI` rendering.
pub(crate) fn enable_per_monitor_dpi() {
    // SAFETY: Standard Win32 DPI awareness opt-in (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`).
    unsafe {
        let _ = SetProcessDpiAwarenessContext(-4isize);
    }
}

/// Queries the current system DPI (at least 96.0).
#[must_use]
pub(crate) fn system_dpi() -> f32 {
    // SAFETY: Read-only Win32 DPI query.
    #[allow(clippy::cast_precision_loss)]
    {
        unsafe { GetDpiForSystem() }.max(96) as f32
    }
}

/// Queries the work area of the primary Windows monitor.
#[must_use]
pub fn primary_work_area() -> WorkArea {
    let mut info = MonitorInfo {
        size: u32::try_from(size_of::<MonitorInfo>()).unwrap_or(40),
        ..Default::default()
    };
    // SAFETY: Pure Win32 monitor query with initialized `cbSize`.
    let m = unsafe { MonitorFromPoint(Point { x: 0, y: 0 }, 1) };
    // SAFETY: `info` has valid `cbSize` and `m != 0`.
    if m != 0 && unsafe { GetMonitorInfoW(m, (&raw mut info).cast()) } != 0 {
        info.work
    } else {
        WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    }
}

/// Applies a Win32 embedded icon resource (`ICON_SMALL` + `ICON_BIG`) to `hwnd`.
pub fn set_window_icon_resource(hwnd: isize, resource_id: u16) {
    if hwnd == 0 || resource_id == 0 {
        return;
    }
    // SAFETY: Standard Win32 `LoadImageW(IMAGE_ICON, LR_SHARED)` + `WM_SETICON`.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let id_ptr = std::ptr::dangling::<u16>().with_addr(usize::from(resource_id));
        let sm_x = GetSystemMetrics(SM_CXSMICON).max(16);
        let sm_y = GetSystemMetrics(SM_CYSMICON).max(16);
        let small = LoadImageW(inst, id_ptr, 1, sm_x, sm_y, 0x8000);
        if small != 0 {
            let _ = SendMessageW(hwnd, WM_SETICON, ICON_SMALL, small);
        }
        let big = LoadImageW(inst, id_ptr, 1, 32, 32, 0x8000);
        if big != 0 {
            let _ = SendMessageW(hwnd, WM_SETICON, ICON_BIG, big);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum WindowEvent {
    Down(i32, i32),
    Up(i32, i32),
    RightUp(i32, i32),
    Wheel(i16, bool),
    Char(u16),
    Press(Key),
    RawKey(u16, bool, bool),
    Blur,
    LostCapture,
    Repaint,
    Material,
    DpiChanged,
    DropFile,
    Power(PowerEvent),
    Hotkey(i32),
    Close,
}

/// Per-HWND state stored in `GWLP_USERDATA`. Uses interior mutability (`Cell` / `RefCell`)
/// so re-entrant Win32 callbacks only hold shared `&WindowContext` references and can never alias `&mut`.
struct WindowContext {
    size_mode: Cell<WindowSizeMode>,
    enable_power_events: bool,
    events: RefCell<VecDeque<WindowEvent>>,
    dropped_files: RefCell<VecDeque<String>>,
    ime_preedit: RefCell<Option<String>>,
    drag_region: RefCell<DragRegion>,
    #[cfg(feature = "gpu")]
    active_scene: Cell<*mut Scene>,
    in_sizemove: Cell<bool>,
    atomic_drag_active: Cell<bool>,
    last_drag_paint: Cell<Option<Instant>>,
    desired_cursor: Cell<usize>,
}

impl WindowContext {
    fn new(
        size_mode: WindowSizeMode,
        ui_scale_pct: u16,
        scale: f32,
        header_h: f32,
        enable_power_events: bool,
    ) -> Self {
        Self {
            size_mode: Cell::new(size_mode),
            enable_power_events,
            events: RefCell::new(VecDeque::new()),
            dropped_files: RefCell::new(VecDeque::new()),
            ime_preedit: RefCell::new(None),
            drag_region: RefCell::new(DragRegion {
                scale,
                ui_scale_pct,
                header_h,
                exclusions: Vec::new(),
                modal_rect: None,
            }),
            #[cfg(feature = "gpu")]
            active_scene: Cell::new(std::ptr::null_mut()),
            in_sizemove: Cell::new(false),
            atomic_drag_active: Cell::new(false),
            last_drag_paint: Cell::new(None),
            desired_cursor: Cell::new(32512),
        }
    }

    fn post(&self, e: WindowEvent) {
        let mut q = self.events.borrow_mut();
        if matches!(e, WindowEvent::Repaint) && matches!(q.back(), Some(WindowEvent::Repaint)) {
            return;
        }
        q.push_back(e);
    }

    #[cfg(feature = "gpu")]
    fn with_active_scene<F: FnOnce(&mut Scene)>(&self, f: F) {
        let ptr = self.active_scene.replace(std::ptr::null_mut());
        if !ptr.is_null() {
            // SAFETY: Pointer is cleared from `active_scene` during execution so nested Win32
            // callbacks can never re-entrantly alias `&mut Scene`.
            unsafe { f(&mut *ptr) };
            self.active_scene.set(ptr);
        }
    }
}

#[cfg(feature = "gpu")]
struct SceneHookGuard {
    ctx: *const WindowContext,
    prev: *mut Scene,
}

#[cfg(feature = "gpu")]
impl SceneHookGuard {
    fn install(ctx: *const WindowContext, scene: Option<&mut Scene>) -> Self {
        let ptr = scene.map_or(std::ptr::null_mut(), std::ptr::from_mut);
        // SAFETY: `ctx` is owned by `WindowSurface` and outlives this scoped guard.
        let prev = unsafe { (*ctx).active_scene.replace(ptr) };
        Self { ctx, prev }
    }
}

#[cfg(feature = "gpu")]
impl Drop for SceneHookGuard {
    fn drop(&mut self) {
        // SAFETY: `self.ctx` remains valid until `WindowSurface::drop`.
        unsafe {
            (*self.ctx).active_scene.set(self.prev);
        }
    }
}

/// Maps Win32 virtual key codes to normalized [`Key`] commands.
#[must_use]
pub fn map_vk(vk: usize, ctrl: bool, shift: bool, repeat: bool) -> Option<Key> {
    if repeat && !matches!(vk, 8 | 35 | 36 | 37 | 38 | 39 | 40 | 46) {
        return None;
    }
    Some(match vk {
        8 => {
            if ctrl {
                Key::BackspaceWord
            } else {
                Key::Backspace
            }
        }
        13 => Key::Enter,
        27 => Key::Escape,
        32 => Key::Space,
        35 => {
            if shift {
                Key::SelectEnd
            } else {
                Key::End
            }
        }
        36 => {
            if shift {
                Key::SelectHome
            } else {
                Key::Home
            }
        }
        37 => match (ctrl, shift) {
            (true, true) => Key::SelectWordLeft,
            (true, false) => Key::WordLeft,
            (false, true) => Key::SelectLeft,
            (false, false) => Key::Left,
        },
        38 => Key::Up,
        39 => match (ctrl, shift) {
            (true, true) => Key::SelectWordRight,
            (true, false) => Key::WordRight,
            (false, true) => Key::SelectRight,
            (false, false) => Key::Right,
        },
        40 => Key::Down,
        46 => {
            if ctrl {
                Key::DeleteWord
            } else {
                Key::Delete
            }
        }
        9 => match (ctrl, shift) {
            (true, true) => Key::PreviousPage,
            (true, false) => Key::NextPage,
            (false, true) => Key::BackTab,
            (false, false) => Key::Tab,
        },
        65 if ctrl => Key::SelectAll,
        67 if ctrl => Key::Copy,
        86 if ctrl => Key::Paste,
        88 if ctrl => Key::Cut,
        90 if ctrl => Key::Undo,
        83 if ctrl && shift => Key::Screenshot,
        0xBB | 0x6B if ctrl => Key::ScaleUp,
        0xBD | 0x6D if ctrl => Key::ScaleDown,
        0x30 | 0x60 if ctrl => Key::ScaleReset,
        _ => return None,
    })
}

/// Computes a monitor-clamped `(x, y, w, h)` rectangle on DPI changes.
#[must_use]
pub fn fitted_dpi_rect(
    suggested: &WorkArea,
    work: &WorkArea,
    dpi: u16,
    ui_scale_pct: u16,
    size_mode: WindowSizeMode,
) -> (i32, i32, i32, i32, f32) {
    let sc = size_mode.fit_scale(f32::from(dpi), ui_scale_pct, work.width(), work.height());
    let (lw, lh) = size_mode.initial_logical();
    #[allow(clippy::cast_possible_truncation)]
    let ww = (lw * sc).round() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let hh = (lh * sc).round() as i32;
    let x = suggested
        .left
        .clamp(work.left, (work.right - ww).max(work.left));
    let y = suggested
        .top
        .clamp(work.top, (work.bottom - hh).max(work.top));
    (x, y, ww, hh, sc)
}

#[cfg(feature = "gpu")]
#[allow(clippy::too_many_lines)]
fn run_atomic_dwm_drag(h: H, ctx: &WindowContext) {
    if ctx.atomic_drag_active.get() {
        return;
    }
    let mut start_wr = WorkArea::default();
    let mut start_pt = Point::default();
    // SAFETY: Standard Win32 foreground, window rect, cursor, and mouse capture calls.
    unsafe {
        let _ = SetForegroundWindow(h);
        if GetWindowRect(h, &raw mut start_wr) == 0 || GetCursorPos(&raw mut start_pt) == 0 {
            return;
        }
        let _ = SetCapture(h);
    }

    ctx.in_sizemove.set(true);
    ctx.atomic_drag_active.set(true);
    ctx.last_drag_paint.set(None);
    ctx.with_active_scene(Scene::prewarm_drag_windows);

    let start_w = start_wr.width().max(1);
    let start_h = start_wr.height().max(1);
    #[allow(clippy::cast_precision_loss)]
    let grab_rx = ((start_pt.x - start_wr.left) as f32 / start_w as f32).clamp(0.0, 1.0);
    #[allow(clippy::cast_precision_loss)]
    let grab_ry = ((start_pt.y - start_wr.top) as f32 / start_h as f32).clamp(0.0, 1.0);
    let (ui_scale_pct, mut cur_scale) = {
        let reg = ctx.drag_region.borrow();
        (reg.ui_scale_pct, reg.scale)
    };
    let size_mode = ctx.size_mode.get();

    let mut last_rect = ScreenRect {
        left: start_wr.left,
        top: start_wr.top,
        right: start_wr.right,
        bottom: start_wr.bottom,
    };
    // SAFETY: Pure monitor lookup from cursor point.
    let mut last_mon = unsafe { MonitorFromPoint(start_pt, 2) };
    let mut any_size_change = false;
    // SAFETY: `Msg` is plain-old-data.
    let mut msg: Msg = unsafe { zeroed() };
    let mut running = true;
    let primary_vk = primary_mouse_vk();

    while running {
        // SAFETY: Standard Win32 message drain during modal drag.
        unsafe {
            while PeekMessageW(&raw mut msg, 0, 0, 0, 1) != 0 {
                match msg.code {
                    0x0012 => {
                        ctx.post(WindowEvent::Close);
                        running = false;
                        break;
                    }
                    0x0202 | 0x00A2 | 0x001F | 0x0215 => {
                        running = false;
                        break;
                    }
                    0x0100 if msg.w == 27 => {
                        running = false;
                        break;
                    }
                    0x0200 | 0x00A0 => {
                        // Drop high-frequency mouse moves; sample exact cursor after DwmFlush.
                    }
                    _ => {
                        let _ = TranslateMessage(&raw const msg);
                        let _ = DispatchMessageW(&raw const msg);
                    }
                }
            }
        }
        // SAFETY: Read-only key state & capture check.
        if !running || unsafe { GetAsyncKeyState(primary_vk) >= 0 || GetCapture() != h } {
            break;
        }

        // Wait for exact DWM VBlank boundary (t = 0.0 ms of fresh frame interval)
        // SAFETY: `DwmFlush` synchronizes to DWM composition VBlank.
        if unsafe { DwmFlush() } != 0 {
            std::thread::sleep(Duration::from_millis(8));
        }
        // SAFETY: Re-verify primary button and capture after VBlank wait.
        if unsafe { GetAsyncKeyState(primary_vk) >= 0 || GetCapture() != h } {
            break;
        }

        let mut pt = Point::default();
        // SAFETY: Valid out-pointer `pt`.
        if unsafe { GetCursorPos(&raw mut pt) } == 0 {
            continue;
        }
        // SAFETY: Pure monitor query.
        let mon = unsafe { MonitorFromPoint(pt, 2) };
        let mut info = MonitorInfo {
            size: u32::try_from(size_of::<MonitorInfo>()).unwrap_or(40),
            ..Default::default()
        };
        // SAFETY: `info` has valid `cbSize`.
        let has_work = mon != 0 && unsafe { GetMonitorInfoW(mon, (&raw mut info).cast()) } != 0;
        let (nw, nh, sc) = if has_work && !size_mode.is_resizable() {
            let mut dx = 96u32;
            let mut dy = 96u32;
            // SAFETY: Valid `HMONITOR` and out-pointers.
            let dpi =
                if unsafe { GetDpiForMonitor(mon, 0, &raw mut dx, &raw mut dy) } == 0 && dx > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    {
                        dx as f32
                    }
                } else {
                    // SAFETY: Valid HWND.
                    #[allow(clippy::cast_precision_loss)]
                    {
                        unsafe { GetDpiForWindow(h) }.max(96) as f32
                    }
                };
            let sc = size_mode.fit_scale(dpi, ui_scale_pct, info.work.width(), info.work.height());
            let (lw, lh) = size_mode.initial_logical();
            #[allow(clippy::cast_possible_truncation)]
            ((lw * sc).round() as i32, (lh * sc).round() as i32, sc)
        } else {
            (last_rect.width(), last_rect.height(), cur_scale)
        };

        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let nx = pt.x - (grab_rx * nw as f32).round() as i32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let raw_ny = pt.y - (grab_ry * nh as f32).round() as i32;
        let ny = if has_work {
            #[allow(clippy::cast_possible_truncation)]
            let min_vis_h = (62.0 * sc).round() as i32;
            clamp_drag_y(raw_ny, info.work.top, info.work.bottom, min_vis_h)
        } else {
            raw_ny
        };
        let target = ScreenRect {
            left: nx,
            top: ny,
            right: nx + nw,
            bottom: ny + nh,
        };

        let moved = target != last_rect;
        let size_changed = nw != last_rect.width() || nh != last_rect.height();
        if mon != last_mon {
            last_mon = mon;
            ctx.with_active_scene(Scene::prewarm_drag_windows);
        }

        // Render + GPU-wait + Present(0, 0) FIRST, then move HWND in the same VBlank!
        ctx.with_active_scene(|s| {
            let _ = s.prepare_drag_frame(target, true);
        });
        if moved {
            let mut swp_flags = 0x0004 | 0x0010 | 0x0400 | 0x0008;
            if !size_changed {
                swp_flags |= 0x0001;
            }
            // SAFETY: Valid HWND and screen coordinates.
            unsafe {
                let _ = SetWindowPos(h, 0, nx, ny, nw, nh, swp_flags);
            }
            last_rect = target;
            if size_changed {
                any_size_change = true;
                cur_scale = sc;
                ctx.drag_region.borrow_mut().scale = sc.max(0.5);
            }
        }
    }

    // SAFETY: Release mouse capture if still held by this window.
    unsafe {
        if GetCapture() == h {
            let _ = ReleaseCapture();
        }
    }
    ctx.atomic_drag_active.set(false);
    ctx.in_sizemove.set(false);
    ctx.last_drag_paint.set(None);

    let mut need_dpi_rebuild = any_size_change;
    ctx.with_active_scene(|s| {
        s.finish_drag_frame();
        let (sw, sh) = s.swapchain_size();
        let lw = u32::try_from(last_rect.width()).unwrap_or(0);
        let lh = u32::try_from(last_rect.height()).unwrap_or(0);
        if (lw, lh) != (sw, sh) {
            need_dpi_rebuild = true;
        }
    });
    if need_dpi_rebuild {
        ctx.post(WindowEvent::DpiChanged);
    }
}

fn read_ime_comp_string(hwnd: H) -> Option<String> {
    // SAFETY: Standard Win32 IMM32 context acquire/query/release.
    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc == 0 {
            return None;
        }
        let bytes = ImmGetCompositionStringW(himc, GCS_COMPSTR, std::ptr::null_mut(), 0);
        let out = if bytes > 0 && bytes <= 4096 {
            let u16_len = usize::try_from(bytes).unwrap_or(0) / 2;
            let mut buf = vec![0u16; u16_len];
            let got = ImmGetCompositionStringW(
                himc,
                GCS_COMPSTR,
                buf.as_mut_ptr().cast(),
                u32::try_from(bytes).unwrap_or(0),
            );
            if got > 0 {
                let actual = (usize::try_from(got).unwrap_or(0) / 2).min(buf.len());
                let s = String::from_utf16_lossy(&buf[..actual]);
                (!s.is_empty()).then_some(s)
            } else {
                None
            }
        } else {
            None
        };
        let _ = ImmReleaseContext(hwnd, himc);
        out
    }
}

fn hit_test_resize_border(h: H, px: i32, py: i32, scale: f32) -> Option<isize> {
    let mut rc = WorkArea::default();
    // SAFETY: Valid HWND and out-pointer.
    if unsafe { GetClientRect(h, &raw mut rc) } == 0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let grip = (6.0 * scale.max(1.0)).round() as i32;
    let left = px < grip;
    let right = px >= rc.right - grip;
    let top = py < grip;
    let bottom = py >= rc.bottom - grip;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(13), // HTTOPLEFT
        (_, true, true, _) => Some(14), // HTTOPRIGHT
        (true, _, _, true) => Some(16), // HTBOTTOMLEFT
        (_, true, _, true) => Some(17), // HTBOTTOMRIGHT
        (true, _, _, _) => Some(10),    // HTLEFT
        (_, true, _, _) => Some(11),    // HTRIGHT
        (_, _, true, _) => Some(12),    // HTTOP
        (_, _, _, true) => Some(15),    // HTBOTTOM
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
unsafe extern "system" fn window_proc(h: H, msg: u32, w: usize, l: isize) -> isize {
    // Store `WindowContext` pointer passed via `CreateWindowExW` `lpParam`.
    if msg == 0x0081 && l != 0 {
        // SAFETY: `l` points to a valid `CREATESTRUCTW` during `WM_NCCREATE`.
        let cs = unsafe { &*(l as *const CreateStructW) };
        if cs.create_params != 0 {
            // SAFETY: Valid HWND and pointer owned by `WindowSurface`.
            unsafe {
                let _ = SetWindowLongPtrW(h, GWLP_USERDATA, cs.create_params);
            }
        }
        // SAFETY: Defer remaining `WM_NCCREATE` handling to default proc.
        return unsafe { DefWindowProcW(h, msg, w, l) };
    }

    // SAFETY: `GWLP_USERDATA` holds either 0 or a valid `*const WindowContext` owned by `WindowSurface`.
    let raw_ctx = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as *const WindowContext;
    if raw_ctx.is_null() {
        // SAFETY: No context installed yet (or already cleared on `WM_NCDESTROY`).
        return unsafe { DefWindowProcW(h, msg, w, l) };
    }
    if msg == 0x0082 {
        // WM_NCDESTROY: detach pointer before window finishes destruction.
        // SAFETY: Valid HWND.
        unsafe {
            let _ = SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            return DefWindowProcW(h, msg, w, l);
        }
    }
    // SAFETY: `WindowContext` lives until after `DestroyWindow` returns in `WindowSurface::drop`.
    let ctx = unsafe { &*raw_ctx };

    #[allow(clippy::cast_possible_truncation)]
    let x = i32::from(l as i16);
    #[allow(clippy::cast_possible_truncation)]
    let y = i32::from((l >> 16) as i16);

    match msg {
        0x0084 => {
            // WM_NCHITTEST: resize grips (for Resizable) + native HTCAPTION header bar.
            let mut pt = Point { x, y };
            // SAFETY: Valid HWND and point out-pointer.
            if unsafe { ScreenToClient(h, &raw mut pt) } != 0 {
                if ctx.size_mode.get().is_resizable() {
                    let sc = ctx.drag_region.borrow().scale;
                    if let Some(edge) = hit_test_resize_border(h, pt.x, pt.y, sc) {
                        return edge;
                    }
                }
                if ctx.drag_region.borrow().hits_caption(pt.x, pt.y) {
                    return 2; // HTCAPTION
                }
            }
            return 1; // HTCLIENT
        }
        0x0024 if l != 0 => {
            // WM_GETMINMAXINFO: enforce logical min/max bounds for Resizable windows.
            if let WindowSizeMode::Resizable { min, max, .. } = ctx.size_mode.get() {
                let sc = ctx.drag_region.borrow().scale.max(0.5);
                // SAFETY: `l` points to a valid Win32 `MINMAXINFO`.
                let mmi = unsafe { &mut *(l as *mut MinMaxInfo) };
                #[allow(clippy::cast_possible_truncation)]
                {
                    mmi.min_track_size.x = (min.0 * sc).round() as i32;
                    mmi.min_track_size.y = (min.1 * sc).round() as i32;
                    if let Some((mxw, mxh)) = max {
                        mmi.max_track_size.x = (mxw * sc).round() as i32;
                        mmi.max_track_size.y = (mxh * sc).round() as i32;
                    }
                }
                return 0;
            }
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x00a3 => {
            // Ignore double-click maximize on fixed-aspect WS_POPUP windows.
            if !ctx.size_mode.get().is_resizable() {
                return 0;
            }
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x00a1 if w == 2 => {
            #[cfg(feature = "gpu")]
            {
                let mut live = false;
                ctx.with_active_scene(|s| live = s.has_painted_live());
                if live {
                    run_atomic_dwm_drag(h, ctx);
                    return 0;
                }
            }
            // SAFETY: Fall back to native OS caption drag.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x0231 => {
            ctx.in_sizemove.set(true);
            ctx.last_drag_paint.set(None);
            #[cfg(feature = "gpu")]
            ctx.with_active_scene(Scene::prewarm_drag_windows);
            // SAFETY: Valid HWND and timer ID.
            unsafe {
                let _ = SetTimer(h, DRAG_TIMER_ID, 16, 0);
            }
        }
        0x0216 if l != 0 => {
            #[cfg(feature = "gpu")]
            {
                // SAFETY: `l` points to a Win32 `RECT` during `WM_MOVING`.
                let next_rect = unsafe { *(l as *const ScreenRect) };
                let now = Instant::now();
                let due = ctx
                    .last_drag_paint
                    .get()
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(7));
                if due {
                    ctx.with_active_scene(|s| {
                        if s.repaint_backdrop_during_drag(Some(next_rect), false) {
                            ctx.last_drag_paint.set(Some(now));
                        }
                    });
                }
            }
            return 1;
        }
        0x0232 => {
            // SAFETY: Valid HWND and timer ID.
            unsafe {
                let _ = KillTimer(h, DRAG_TIMER_ID);
            }
            ctx.in_sizemove.set(false);
            ctx.last_drag_paint.set(None);
            #[cfg(feature = "gpu")]
            let painted = {
                let mut painted = false;
                ctx.with_active_scene(|s| {
                    painted = s.repaint_backdrop_during_drag(None, true);
                });
                painted
            };
            #[cfg(not(feature = "gpu"))]
            let painted = false;
            if !painted {
                ctx.post(WindowEvent::Repaint);
            }
        }
        0x0113 if w == DRAG_TIMER_ID => {
            #[cfg(feature = "gpu")]
            ctx.with_active_scene(|s| {
                if s.repaint_backdrop_during_drag(None, false) {
                    ctx.last_drag_paint.set(Some(Instant::now()));
                }
            });
        }
        0x0047 => {
            // SAFETY: Run default `WM_WINDOWPOSCHANGED` first.
            let res = unsafe { DefWindowProcW(h, msg, w, l) };
            if ctx.atomic_drag_active.get() {
                return res;
            }
            let now = Instant::now();
            let due = ctx
                .last_drag_paint
                .get()
                .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(7));
            #[cfg(feature = "gpu")]
            let live_painted = {
                let mut lp = false;
                ctx.with_active_scene(|s| {
                    lp = s.has_painted_live();
                    if due && s.repaint_backdrop_during_drag(None, false) {
                        ctx.last_drag_paint.set(Some(now));
                    }
                });
                lp
            };
            #[cfg(not(feature = "gpu"))]
            let live_painted = {
                let _ = due;
                false
            };
            if !ctx.in_sizemove.get() {
                // SAFETY: `l` is a valid `*const WindowPos` when non-zero.
                let resized = l == 0 || (unsafe { &*(l as *const WindowPos) }.flags & 0x0001) == 0;
                if resized || !live_painted {
                    ctx.post(WindowEvent::Repaint);
                }
            }
            return res;
        }
        0x0003 | 0x000f => {
            if !ctx.in_sizemove.get() {
                #[cfg(feature = "gpu")]
                let live_painted = {
                    let mut lp = false;
                    ctx.with_active_scene(|s| lp = s.has_painted_live());
                    lp
                };
                #[cfg(not(feature = "gpu"))]
                let live_painted = false;
                if !live_painted {
                    ctx.post(WindowEvent::Repaint);
                }
            }
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x0007 => ctx.post(WindowEvent::Repaint),
        0x0010 => ctx.post(WindowEvent::Close),
        0x031e | 0x031a | 0x001a => {
            ctx.post(WindowEvent::Material);
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x0218 if ctx.enable_power_events => {
            if w == PBT_APMSUSPEND {
                ctx.post(WindowEvent::Power(PowerEvent::Suspend));
                ctx.post(WindowEvent::Blur);
            } else if w == PBT_APMRESUMESUSPEND || w == PBT_APMRESUMEAUTOMATIC {
                ctx.post(WindowEvent::Power(PowerEvent::Resume));
                ctx.post(WindowEvent::Blur);
            }
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x0312 => {
            // WM_HOTKEY
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            ctx.post(WindowEvent::Hotkey(w as i32));
        }
        0x0201 => {
            // SAFETY: Valid HWND.
            unsafe {
                let _ = SetCapture(h);
            }
            ctx.post(WindowEvent::Down(x, y));
        }
        0x0202 => {
            ctx.post(WindowEvent::Up(x, y));
            // SAFETY: Release capture only if held by this HWND.
            unsafe {
                if GetCapture() == h {
                    let _ = ReleaseCapture();
                }
            }
        }
        0x0205 => ctx.post(WindowEvent::RightUp(x, y)),
        0x020a => {
            // SAFETY: Pure key state query.
            let ctrl = unsafe { GetKeyState(17) < 0 };
            #[allow(clippy::cast_possible_truncation)]
            ctx.post(WindowEvent::Wheel((w >> 16) as i16, ctrl));
        }
        0x0008 | 0x001f => {
            ctx.ime_preedit.borrow_mut().take();
            ctx.post(WindowEvent::Blur);
            // SAFETY: Release capture if held.
            unsafe {
                if GetCapture() == h {
                    let _ = ReleaseCapture();
                }
            }
        }
        0x0215 => ctx.post(WindowEvent::LostCapture),
        0x0020 => {
            if (l & 0xFFFF) == 1 {
                let id = ctx.desired_cursor.get();
                // SAFETY: Valid system cursor resource ID.
                unsafe {
                    let _ = SetCursor(LoadCursorW(0, std::ptr::dangling::<u16>().with_addr(id)));
                }
                return 1;
            }
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x010F => {
            // WM_IME_COMPOSITION: track live pre-edit text; let DefWindowProcW emit WM_CHAR on commit.
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let flags = l as u32;
            if (flags & GCS_RESULTSTR) != 0 {
                *ctx.ime_preedit.borrow_mut() = None;
                ctx.post(WindowEvent::Repaint);
            } else if (flags & GCS_COMPSTR) != 0 {
                *ctx.ime_preedit.borrow_mut() = read_ime_comp_string(h);
                ctx.post(WindowEvent::Repaint);
            }
            // SAFETY: Forward to `DefWindowProcW` so Windows dispatches committed `WM_CHAR`s.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x010E => {
            // WM_IME_ENDCOMPOSITION
            *ctx.ime_preedit.borrow_mut() = None;
            ctx.post(WindowEvent::Repaint);
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x0102 => {
            // Allow normal typing and AltGr (Ctrl+Alt on European layouts) while filtering Ctrl+A/C/V/X.
            // SAFETY: Read-only modifier queries.
            let ctrl = unsafe { GetKeyState(17) < 0 };
            let alt = unsafe { GetKeyState(18) < 0 };
            if w >= 32 && (!ctrl || alt) {
                #[allow(clippy::cast_possible_truncation)]
                ctx.post(WindowEvent::Char(w as u16));
            }
        }
        0x0100 => {
            // SAFETY: Read-only modifier queries.
            let ctrl = unsafe { GetKeyState(17) < 0 };
            let shift = unsafe { GetKeyState(16) < 0 };
            let repeat = (l & (1 << 30)) != 0;
            if let Some(k) = map_vk(w, ctrl, shift, repeat) {
                ctx.post(WindowEvent::Press(k));
            } else if !repeat && let Ok(vk) = u16::try_from(w) {
                ctx.post(WindowEvent::RawKey(vk, ctrl, shift));
            }
        }
        0x0233 => {
            // WM_DROPFILES: accept all Explorer-dropped files.
            let hdrop = w;
            // SAFETY: Valid `HDROP` handle provided by `WM_DROPFILES`.
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0) };
            for i in 0..count.min(64) {
                // SAFETY: Valid `HDROP` and index `< count`.
                let len = unsafe { DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0) };
                if len > 0 && len < 4096 {
                    let mut buf = vec![0u16; len as usize + 1];
                    // SAFETY: Buffer length matches `len + 1`.
                    let copied = unsafe {
                        DragQueryFileW(
                            hdrop,
                            i,
                            buf.as_mut_ptr(),
                            u32::try_from(buf.len()).unwrap_or(0),
                        )
                    };
                    if copied > 0 {
                        let path =
                            String::from_utf16_lossy(buf.get(..copied as usize).unwrap_or(&[]));
                        if !path.is_empty() {
                            ctx.dropped_files.borrow_mut().push_back(path);
                            ctx.post(WindowEvent::DropFile);
                        }
                    }
                }
            }
            // SAFETY: Release `HDROP` allocated by Windows Shell.
            unsafe {
                DragFinish(hdrop);
            }
        }
        0x02e0 if l != 0 => {
            // WM_DPICHANGED
            if ctx.atomic_drag_active.get() {
                return 0;
            }
            // SAFETY: `l` points to the Win32 suggested `RECT`.
            let r = unsafe { &*(l as *const WorkArea) };
            let mut info = MonitorInfo {
                size: u32::try_from(size_of::<MonitorInfo>()).unwrap_or(40),
                ..Default::default()
            };
            let ui_pct = ctx.drag_region.borrow().ui_scale_pct;
            let size_mode = ctx.size_mode.get();
            // SAFETY: Pure monitor query.
            let m = unsafe { MonitorFromRect(r, 2) };
            // SAFETY: `info` has valid `cbSize`.
            let (nx, ny, nw, nh) =
                if m != 0 && unsafe { GetMonitorInfoW(m, (&raw mut info).cast()) } != 0 {
                    #[allow(clippy::cast_possible_truncation)]
                    let dpi = (w & 0xFFFF) as u16;
                    let (x, y, ww, hh, sc) = fitted_dpi_rect(r, &info.work, dpi, ui_pct, size_mode);
                    ctx.drag_region.borrow_mut().scale = sc.max(0.5);
                    (x, y, ww, hh)
                } else {
                    (r.left, r.top, r.width(), r.height())
                };
            // SAFETY: Valid HWND and screen coordinates.
            unsafe {
                let _ = SetWindowPos(h, 0, nx, ny, nw, nh, 0x14);
            }
            #[cfg(feature = "gpu")]
            ctx.with_active_scene(|s| {
                s.on_dpi_changed(ScreenRect {
                    left: nx,
                    top: ny,
                    right: nx + nw,
                    bottom: ny + nh,
                });
            });
            ctx.post(WindowEvent::DpiChanged);
        }
        0x0014 => return 1, // WM_ERASEBKGND
        // SAFETY: Standard Win32 default handling.
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}

fn switch_to_opaque_redirection(hwnd: H) {
    // SAFETY: Standard Win32 extended-style toggle for GDI fallback.
    unsafe {
        #[allow(clippy::cast_sign_loss)]
        let ex = GetWindowLongW(hwnd, -20) as u32;
        #[allow(clippy::cast_possible_wrap)]
        let _ = SetWindowLongW(hwnd, -20, (ex & !WS_EX_NOREDIRECTIONBITMAP) as i32);
        let _ = SetWindowPos(hwnd, 0, 0, 0, 0, 0, 0x0037);
    }
}

struct Dib {
    dc: H,
    bmp: H,
    old: H,
    bits: *mut u32,
    w: usize,
    h: usize,
}

impl Dib {
    fn new(w: usize, h: usize) -> Result<Self> {
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return Err(GlassError::invalid_state(
                "Invalid GDI fallback surface size",
            ));
        }
        let wi = i32::try_from(w).map_err(|_| GlassError::invalid_state("Width overflow"))?;
        let hi = i32::try_from(h).map_err(|_| GlassError::invalid_state("Height overflow"))?;
        let info = BitmapInfo {
            size: 40,
            width: wi,
            height: -hi,
            planes: 1,
            bpp: 32,
            compression: 0,
            image_size: 0,
            hres: 0,
            vres: 0,
            used: 0,
            important: 0,
            color: 0,
        };
        // SAFETY: Standard Win32 GDI DIB section allocation with cleanup on failure.
        unsafe {
            let dc = CreateCompatibleDC(0);
            if dc == 0 {
                return Err(GlassError::platform("CreateCompatibleDC failed"));
            }
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, (&raw const info).cast(), 0, &raw mut bits, 0, 0);
            if bmp == 0 || bits.is_null() {
                if bmp != 0 {
                    let _ = DeleteObject(bmp);
                }
                let _ = DeleteDC(dc);
                return Err(GlassError::platform("CreateDIBSection failed"));
            }
            let old = SelectObject(dc, bmp);
            if old == 0 || old == -1 {
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(dc);
                return Err(GlassError::platform("SelectObject failed"));
            }
            Ok(Self {
                dc,
                bmp,
                old,
                bits,
                w,
                h,
            })
        }
    }

    fn write_opaque(&mut self, pixels: &[u32]) {
        if pixels.len() != self.w.saturating_mul(self.h) {
            return;
        }
        // SAFETY: `self.bits` owns `self.w * self.h` 32-bit BGRA pixels.
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, self.w * self.h) };
        for (d, &s) in dst.iter_mut().zip(pixels.iter()) {
            *d = s | 0xFF00_0000;
        }
    }

    fn blit(&self, hwnd: H) -> bool {
        let wi = i32::try_from(self.w).unwrap_or(0);
        let hi = i32::try_from(self.h).unwrap_or(0);
        // SAFETY: Valid HWND and DIB memory DC.
        unsafe {
            let dc = GetDC(hwnd);
            if dc == 0 {
                return false;
            }
            let ok = BitBlt(dc, 0, 0, wi, hi, self.dc, 0, 0, 0x00CC_0020);
            let flush = GdiFlush();
            let _ = ReleaseDC(hwnd, dc);
            ok != 0 && flush != 0
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: Owned GDI resources allocated in `Dib::new`.
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Frameless Windows 11 Liquid Glass host surface.
///
/// Multiple `WindowSurface` instances can coexist safely in the same process or thread thanks to
/// per-HWND `GWLP_USERDATA` storage.
pub struct WindowSurface {
    pub hwnd: isize,
    pub constraints: Accessibility,
    pub layered: bool,
    pub dirty: bool,
    config: WindowConfig,
    ctx: *mut WindowContext,
    dib: Dib,
    #[cfg(feature = "gpu")]
    scene: Option<Scene>,
    #[cfg(feature = "gpu")]
    offscreen: Option<OffscreenRenderer>,
    #[cfg(feature = "gpu")]
    recovery_attempts: u8,
    #[cfg(feature = "gpu")]
    last_recovery: Option<Instant>,
    down: bool,
    press_pos: (f32, f32),
    high_surrogate: Option<u16>,
    visible: bool,
}

impl WindowSurface {
    /// Creates a new frameless Windows 11 Liquid Glass window.
    ///
    /// # Errors
    /// Returns [`GlassError::Platform`] if Win32 window or fallback DIB creation fails.
    pub fn new(config: WindowConfig) -> Result<Self> {
        enable_per_monitor_dpi();
        let area = primary_work_area();
        let dpi = system_dpi();
        let sc = config
            .size_mode
            .fit_scale(dpi, config.ui_scale_pct, area.width(), area.height());
        let (lw, lh) = config.size_mode.initial_logical();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let w = (lw * sc).round().max(1.0) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let h = (lh * sc).round().max(1.0) as usize;
        let dib = Dib::new(w, h)?;

        let cls = wide(&config.class_name);
        // SAFETY: Current module handle lookup.
        let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WndClassW {
            style: 0,
            proc: window_proc,
            cls_extra: 0,
            wnd_extra: 0,
            inst,
            icon: 0,
            cursor: 0,
            bg: 0,
            menu: std::ptr::null(),
            name: cls.as_ptr(),
        };
        let title = wide(&config.title);
        let wi = i32::try_from(w).unwrap_or(1160);
        let hi = i32::try_from(h).unwrap_or(700);
        let x = area.left + (area.width() - wi).max(0) / 2;
        let y = area.top + (area.height() - hi).max(0) / 2;

        let ex_style = WS_EX_NOREDIRECTIONBITMAP
            | if config.hidden_audit {
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
            } else {
                WS_EX_APPWINDOW
            };
        let style = WS_POPUP
            | if config.hidden_audit {
                0
            } else {
                WS_MINIMIZEBOX
            }
            | if config.size_mode.is_resizable() {
                WS_THICKFRAME
            } else {
                0
            };

        let ctx_ptr = Box::into_raw(Box::new(WindowContext::new(
            config.size_mode,
            config.ui_scale_pct,
            sc,
            config.header_h,
            config.enable_power_events,
        )));

        // SAFETY: `wc`, `cls`, `title`, and `ctx_ptr` are valid for `CreateWindowExW`.
        let hwnd = unsafe {
            let _ = RegisterClassW(&raw const wc);
            CreateWindowExW(
                ex_style,
                cls.as_ptr(),
                title.as_ptr(),
                style,
                x,
                y,
                wi,
                hi,
                0,
                0,
                inst,
                ctx_ptr as isize,
            )
        };
        if hwnd == 0 {
            // SAFETY: Reclaim `ctx_ptr` if window creation failed.
            unsafe {
                drop(Box::from_raw(ctx_ptr));
            }
            // SAFETY: Pure error code read.
            let err = unsafe { GetLastError() };
            return Err(GlassError::platform(format!(
                "CreateWindowExW failed: {err}"
            )));
        }

        if let Some(icon_id) = config.icon_resource_id
            && !config.hidden_audit
        {
            set_window_icon_resource(hwnd, icon_id);
        }
        if config.allow_file_drop && !config.hidden_audit {
            // SAFETY: Valid HWND.
            unsafe {
                DragAcceptFiles(hwnd, 1);
            }
        }

        #[cfg(feature = "gpu")]
        let (scene, offscreen) = if config.hidden_audit {
            let off = OffscreenRenderer::new(
                u32::try_from(w).unwrap_or(1),
                u32::try_from(h).unwrap_or(1),
                config.shader_cache_dir.as_deref(),
            )
            .ok();
            if off.is_none() {
                switch_to_opaque_redirection(hwnd);
            }
            (None, off)
        } else if let Ok(s) = Scene::new(
            hwnd,
            u32::try_from(w).unwrap_or(1),
            u32::try_from(h).unwrap_or(1),
            config.shader_cache_dir.as_deref(),
        ) {
            (Some(s), None)
        } else {
            switch_to_opaque_redirection(hwnd);
            (None, None)
        };
        #[cfg(not(feature = "gpu"))]
        {
            switch_to_opaque_redirection(hwnd);
        }

        #[cfg(feature = "gpu")]
        let layered = scene.is_some() || offscreen.is_some();
        #[cfg(not(feature = "gpu"))]
        let layered = false;

        let constraints = if config.hidden_audit {
            Accessibility::default()
        } else {
            read_accessibility()
        };

        let mut surface = Self {
            hwnd,
            constraints,
            layered,
            dirty: true,
            config,
            ctx: ctx_ptr,
            dib,
            #[cfg(feature = "gpu")]
            scene,
            #[cfg(feature = "gpu")]
            offscreen,
            #[cfg(feature = "gpu")]
            recovery_attempts: 0,
            #[cfg(feature = "gpu")]
            last_recovery: None,
            down: false,
            press_pos: (-999.0, -999.0),
            high_surrogate: None,
            visible: false,
        };
        surface.apply_frame_chrome(&Theme::default());
        Ok(surface)
    }

    #[inline]
    fn context(&self) -> &WindowContext {
        // SAFETY: `self.ctx` is valid for the entire lifetime of `WindowSurface`.
        unsafe { &*self.ctx }
    }

    /// Updates DWM immersive dark mode, Windows 11 rounded corners, and outer border color.
    pub fn apply_frame_chrome(&mut self, theme: &Theme) {
        let [bg, panel, fg, _, _, _, edge, _] = theme.resolved_colors();
        let dark: i32 = i32::from(is_dark(bg));
        let corner: u32 = DWMWCP_ROUND;
        let border_rgb = if theme.has_custom_border() {
            edge
        } else {
            blend(panel, fg, 0.16)
        };
        let border_cref: u32 =
            ((border_rgb & 0xFF) << 16) | (border_rgb & 0xFF00) | ((border_rgb >> 16) & 0xFF);
        // SAFETY: Valid HWND and correctly sized DWM attribute payloads.
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                4,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast(),
                4,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_BORDER_COLOR,
                (&raw const border_cref).cast(),
                4,
            );
        }
    }

    /// Resizes a fixed-aspect window cleanly for a new user UI scale percentage (`75..=150`),
    /// keeping the GPU scene hook installed during `SetWindowPos`.
    pub fn resize_for_scale(&mut self, ui_scale: u16) {
        let ui_scale = ui_scale.clamp(75, 150);
        self.config.ui_scale_pct = ui_scale;
        let mut wr = WorkArea::default();
        // SAFETY: Valid HWND and out-pointer.
        if unsafe { GetWindowRect(self.hwnd, &raw mut wr) } == 0 {
            return;
        }
        let mut info = MonitorInfo {
            size: u32::try_from(size_of::<MonitorInfo>()).unwrap_or(40),
            ..Default::default()
        };
        // SAFETY: Pure monitor query.
        let m = unsafe { MonitorFromWindow(self.hwnd, 2) };
        // SAFETY: `info` has valid `cbSize`.
        let work = if m != 0 && unsafe { GetMonitorInfoW(m, (&raw mut info).cast()) } != 0 {
            info.work
        } else {
            primary_work_area()
        };
        // SAFETY: Valid HWND.
        #[allow(clippy::cast_precision_loss)]
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
        let sc = self
            .config
            .size_mode
            .fit_scale(dpi, ui_scale, work.width(), work.height());
        let (lw, lh) = self.config.size_mode.initial_logical();
        #[allow(clippy::cast_possible_truncation)]
        let w = (lw * sc).round() as i32;
        #[allow(clippy::cast_possible_truncation)]
        let h = (lh * sc).round() as i32;
        let x = wr.left.clamp(work.left, (work.right - w).max(work.left));
        let y = wr.top.clamp(work.top, (work.bottom - h).max(work.top));
        {
            let mut reg = self.context().drag_region.borrow_mut();
            reg.ui_scale_pct = ui_scale;
            reg.scale = sc.max(0.5);
        }
        {
            #[cfg(feature = "gpu")]
            let _guard = SceneHookGuard::install(self.ctx, self.scene.as_mut());
            // SAFETY: Valid HWND and clamped work-area coordinates.
            unsafe {
                let _ = SetWindowPos(self.hwnd, 0, x, y, w, h, 0x0014);
            }
        }
        self.dirty = true;
    }

    /// Registers a Win32 global hotkey delivered in [`PollFrame::hotkeys`].
    pub fn register_hotkey(&self, id: i32, modifiers: u32, vk: u32) -> bool {
        // SAFETY: Valid HWND and hotkey parameters.
        unsafe { RegisterHotKey(self.hwnd, id, modifiers, vk) != 0 }
    }

    /// Unregisters a previously registered Win32 global hotkey.
    pub fn unregister_hotkey(&self, id: i32) {
        // SAFETY: Valid HWND and hotkey ID.
        unsafe {
            let _ = UnregisterHotKey(self.hwnd, id);
        }
    }

    /// Returns the physical client size `(width, height)` in pixels.
    #[must_use]
    pub fn size(&self) -> (usize, usize) {
        let mut r = WorkArea::default();
        // SAFETY: Valid HWND and out-pointer.
        if unsafe { GetClientRect(self.hwnd, &raw mut r) } != 0 && r.right > 0 && r.bottom > 0 {
            (
                usize::try_from(r.right).unwrap_or(self.dib.w),
                usize::try_from(r.bottom).unwrap_or(self.dib.h),
            )
        } else {
            (self.dib.w, self.dib.h)
        }
    }

    /// Returns the current logical-to-physical scale factor.
    #[must_use]
    pub fn scale(&self) -> f32 {
        match self.config.size_mode {
            WindowSizeMode::FixedAspect { width, .. } => {
                let (wpx, _) = self.size();
                #[allow(clippy::cast_precision_loss)]
                {
                    (wpx as f32 / width.max(1.0)).clamp(0.5, 4.0)
                }
            }
            WindowSizeMode::Resizable { .. } => {
                // SAFETY: Valid HWND.
                #[allow(clippy::cast_precision_loss)]
                let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
                ((dpi / 96.0) * (f32::from(self.config.ui_scale_pct.clamp(75, 150)) / 100.0))
                    .clamp(0.65, 3.0)
            }
        }
    }

    /// Returns the logical `(width, height)` in DIPs for the current frame.
    #[must_use]
    pub fn logical_size(&self) -> (f32, f32) {
        match self.config.size_mode {
            WindowSizeMode::FixedAspect { width, height } => (width, height),
            WindowSizeMode::Resizable { .. } => {
                let (wpx, hpx) = self.size();
                let sc = self.scale().max(0.5);
                #[allow(clippy::cast_precision_loss)]
                (wpx as f32 / sc, hpx as f32 / sc)
            }
        }
    }

    /// Updates the native `WM_NCHITTEST` `HTCAPTION` hit-test geometry from the latest UI layout.
    pub fn set_drag_region(
        &self,
        scale: f32,
        ui_scale_pct: u16,
        header_h: f32,
        exclusions: &[Rect],
        modal_rect: Option<Rect>,
    ) {
        let mut reg = self.context().drag_region.borrow_mut();
        reg.scale = scale.max(0.5);
        reg.ui_scale_pct = ui_scale_pct;
        reg.header_h = header_h;
        reg.exclusions.clear();
        reg.exclusions.extend_from_slice(exclusions);
        reg.modal_rect = modal_rect;
    }

    /// Initiates a zero-lag `DwmFlush` `VBlank` atomic drag when live desktop refraction is active,
    /// falling back to native Windows `HTCAPTION` drag otherwise.
    pub fn begin_drag(&mut self) {
        self.down = false;
        #[cfg(feature = "gpu")]
        {
            let ctx_ptr = self.ctx;
            let _guard = SceneHookGuard::install(ctx_ptr, self.scene.as_mut());
            let live = self.scene.as_ref().is_some_and(Scene::has_painted_live);
            if live {
                // SAFETY: `ctx_ptr` is owned by `self` and lives for the entire call.
                run_atomic_dwm_drag(self.hwnd, unsafe { &*ctx_ptr });
                return;
            }
        }
        // SAFETY: Standard Win32 non-client caption drag initiation.
        unsafe {
            let _ = ReleaseCapture();
            let _ = SendMessageW(self.hwnd, 0x00A1, 2, 0);
        }
        self.dirty = true;
    }

    /// True while the window is inside a drag/resize loop.
    #[must_use]
    pub fn is_dragging(&self) -> bool {
        self.context().in_sizemove.get()
    }

    /// True once live desktop refraction has a valid backdrop frame ready.
    #[must_use]
    pub fn live_desktop_ready(&self, want_live: bool) -> bool {
        #[cfg(feature = "gpu")]
        {
            self.scene
                .as_ref()
                .is_some_and(|s| s.live_desktop_ready(want_live))
        }
        #[cfg(not(feature = "gpu"))]
        {
            let _ = want_live;
            false
        }
    }

    /// True once at least one full live-desktop frame has been presented.
    #[must_use]
    pub fn has_painted_live(&self) -> bool {
        #[cfg(feature = "gpu")]
        {
            self.scene.as_ref().is_some_and(Scene::has_painted_live)
        }
        #[cfg(not(feature = "gpu"))]
        {
            false
        }
    }

    /// True if another opaque window fully occludes this window on screen.
    #[must_use]
    pub fn is_desktop_occluded(&self) -> bool {
        #[cfg(feature = "gpu")]
        {
            self.scene.as_ref().is_some_and(Scene::is_desktop_occluded)
        }
        #[cfg(not(feature = "gpu"))]
        {
            false
        }
    }

    /// Releases active WGC desktop capture sessions (e.g., on minimize).
    pub fn deactivate_backdrop(&mut self) {
        #[cfg(feature = "gpu")]
        if let Some(scene) = self.scene.as_mut() {
            scene.deactivate_backdrop();
        }
    }

    /// Pure-GPU pointer specular highlight repaint (`0` bytes uploaded).
    pub fn present_pointer_only(&mut self, mx: f32, my: f32) -> bool {
        #[cfg(feature = "gpu")]
        {
            self.scene
                .as_mut()
                .is_some_and(|s| s.present_pointer_only(mx, my).unwrap_or(false))
        }
        #[cfg(not(feature = "gpu"))]
        {
            let _ = (mx, my);
            false
        }
    }

    /// Checks whether underlying desktop windows behind this surface changed.
    pub fn poll_desktop_dirty(&mut self, want_live: bool) -> bool {
        #[cfg(feature = "gpu")]
        {
            let active = want_live && !self.minimized() && self.visible;
            self.scene
                .as_mut()
                .is_some_and(|s| s.poll_desktop_dirty(active))
        }
        #[cfg(not(feature = "gpu"))]
        {
            let _ = want_live;
            false
        }
    }

    /// Re-presents the updated GPU refracted backdrop without re-rasterizing CPU UI.
    pub fn present_backdrop_only(&mut self) -> bool {
        #[cfg(feature = "gpu")]
        {
            self.scene
                .as_mut()
                .is_some_and(|s| s.present_backdrop_only().unwrap_or(false))
        }
        #[cfg(not(feature = "gpu"))]
        {
            false
        }
    }

    /// Returns cached OS accessibility flags (automatically refreshed on Windows setting changes).
    #[must_use]
    pub const fn accessibility(&self) -> Accessibility {
        self.constraints
    }

    /// Reads back the latest rendered GPU framebuffer as top-down BGRA bytes.
    ///
    /// # Errors
    /// Returns [`GlassError`] if no GPU frame is available or staging readback fails.
    pub fn readback_last_frame(&self) -> Result<(u32, u32, Vec<u8>)> {
        #[cfg(feature = "gpu")]
        if let Some(scene) = self.scene.as_ref() {
            return scene.readback_last_frame();
        }
        #[cfg(feature = "gpu")]
        if let Some(offscreen) = self.offscreen.as_ref() {
            return offscreen.readback_last_frame();
        }
        let len = self.dib.w.saturating_mul(self.dib.h);
        if len == 0 || self.dib.bits.is_null() {
            return Err(GlassError::invalid_state("Empty fallback framebuffer"));
        }
        // SAFETY: `self.dib.bits` holds `len` 32-bit pixels.
        let words = unsafe { std::slice::from_raw_parts(self.dib.bits, len) };
        let mut bgra = Vec::with_capacity(len * 4);
        for &px in words {
            bgra.extend_from_slice(&px.to_le_bytes());
        }
        Ok((
            u32::try_from(self.dib.w).unwrap_or(0),
            u32::try_from(self.dib.h).unwrap_or(0),
            bgra,
        ))
    }

    /// Copies the latest rendered GPU (or GDI fallback) window directly to the Windows clipboard as `CF_DIB`.
    ///
    /// # Errors
    /// Returns [`GlassError`] if readback or clipboard access fails.
    pub fn copy_screenshot_to_clipboard(&self) -> Result<()> {
        let (w, h, bgra) = self.readback_last_frame()?;
        copy_bgra_to_clipboard(self.hwnd, w, h, &bgra)
    }

    /// Minimizes the window and releases any active WGC desktop capture sessions.
    pub fn minimize(&mut self) {
        self.down = false;
        self.press_pos = (-999.0, -999.0);
        self.deactivate_backdrop();
        // SAFETY: Valid HWND, `SW_MINIMIZE = 6`.
        unsafe {
            let _ = ShowWindow(self.hwnd, 6);
        }
    }

    /// True when this window currently holds foreground focus and is not minimized.
    #[must_use]
    pub fn focused(&self) -> bool {
        // SAFETY: Read-only Win32 window state queries.
        unsafe { GetForegroundWindow() == self.hwnd && IsIconic(self.hwnd) == 0 }
    }

    /// True when this window is minimized (`IsIconic`).
    #[must_use]
    pub fn minimized(&self) -> bool {
        // SAFETY: Read-only Win32 query.
        unsafe { IsIconic(self.hwnd) != 0 }
    }

    /// Sets the desired client cursor (I-beam, hand, or arrow) without Win32 flicker.
    pub fn set_cursor(&self, ibeam: bool, hand: bool) {
        let id = if ibeam {
            32513usize
        } else if hand {
            32649usize
        } else {
            32512usize
        };
        self.context().desired_cursor.set(id);
        let mut pt = Point::default();
        // SAFETY: Pure cursor & window hit check.
        if unsafe { GetCursorPos(&raw mut pt) == 0 || WindowFromPoint(pt) != self.hwnd } {
            return;
        }
        // SAFETY: Valid system cursor ID.
        unsafe {
            let _ = SetCursor(LoadCursorW(0, std::ptr::dangling::<u16>().with_addr(id)));
        }
    }

    /// Presents `cv` through the GPU Liquid Glass compositor (with automatic `DeviceLost`
    /// recovery) or falls back to the CPU-flattened GDI DIB.
    ///
    /// # Errors
    /// Returns [`GlassError`] if both GPU and GDI fallback presentation fail.
    pub fn present(
        &mut self,
        cv: &Canvas,
        fallback_bg: u32,
        live_desktop_refraction: bool,
    ) -> Result<()> {
        let (w, h) = cv.size();
        if w != self.dib.w || h != self.dib.h {
            self.dib = Dib::new(w, h)?;
        }

        #[cfg(feature = "gpu")]
        if let Some(offscreen) = self.offscreen.as_mut() {
            if offscreen.render(cv).is_ok() {
                return Ok(());
            }
            self.offscreen = None;
            self.layered = false;
            switch_to_opaque_redirection(self.hwnd);
        }

        #[cfg(feature = "gpu")]
        if let Some(scene) = self.scene.as_mut() {
            match scene.present(cv, live_desktop_refraction) {
                Ok(true) => {
                    self.recovery_attempts = 0;
                    self.reveal_if_needed(live_desktop_refraction);
                    return Ok(());
                }
                Ok(false) => {
                    self.dirty = true;
                    return Ok(());
                }
                Err(GlassError::DeviceLost(_)) => {
                    // Attempt bounded automatic GPU recovery before falling back to GDI.
                    let can_retry = self.recovery_attempts < 3
                        && self
                            .last_recovery
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500));
                    if can_retry {
                        self.recovery_attempts = self.recovery_attempts.saturating_add(1);
                        self.last_recovery = Some(Instant::now());
                        self.scene = None;
                        if let Ok(mut recovered) = Scene::new(
                            self.hwnd,
                            u32::try_from(w).unwrap_or(1),
                            u32::try_from(h).unwrap_or(1),
                            self.config.shader_cache_dir.as_deref(),
                        ) && matches!(recovered.present(cv, live_desktop_refraction), Ok(true))
                        {
                            self.scene = Some(recovered);
                            self.layered = true;
                            self.reveal_if_needed(live_desktop_refraction);
                            return Ok(());
                        }
                    }
                    self.scene = None;
                    self.layered = false;
                    switch_to_opaque_redirection(self.hwnd);
                    self.dirty = true;
                }
                Err(_) => {
                    self.scene = None;
                    self.layered = false;
                    switch_to_opaque_redirection(self.hwnd);
                    self.dirty = true;
                }
            }
        }

        #[cfg(not(feature = "gpu"))]
        let _ = live_desktop_refraction;

        let flat = cv.flatten_opaque(fallback_bg);
        self.dib.write_opaque(&flat);
        if !self.dib.blit(self.hwnd) {
            return Err(GlassError::platform("GDI fallback presentation failed"));
        }
        self.reveal_if_needed(false);
        Ok(())
    }

    fn reveal_if_needed(&mut self, live_desktop_refraction: bool) {
        if self.visible || self.config.hidden_audit {
            return;
        }
        // SAFETY: Valid HWND; bring initial window cleanly to foreground.
        unsafe {
            let _ = ShowWindow(self.hwnd, 5);
            let _ = SetWindowPos(self.hwnd, -1, 0, 0, 0, 0, 0x0043);
            let _ = SetWindowPos(self.hwnd, -2, 0, 0, 0, 0, 0x0043);
            let _ = BringWindowToTop(self.hwnd);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.visible = true;
        #[cfg(feature = "gpu")]
        if let Some(scene) = self.scene.as_mut() {
            let _ = scene.poll_desktop_dirty(live_desktop_refraction);
        }
        #[cfg(not(feature = "gpu"))]
        let _ = live_desktop_refraction;
    }

    /// Sleeps efficiently until a Win32 message arrives or `timeout` elapses.
    pub fn wait(&self, timeout: Duration) {
        if timeout.is_zero() || !self.context().events.borrow().is_empty() {
            return;
        }
        let ms = u32::try_from(timeout.as_millis().clamp(1, 250)).unwrap_or(16);
        // SAFETY: Standard queue-aware Win32 wait (`QS_ALLINPUT`, `MWMO_INPUTAVAILABLE`).
        let res = unsafe { MsgWaitForMultipleObjectsEx(0, std::ptr::null(), ms, 0x04ff, 4) };
        if res == u32::MAX {
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    /// Pumps Win32 messages for this window and returns the frame's [`PollFrame`], or `None` when
    /// the window should close (`WM_CLOSE` / `WM_QUIT`).
    pub fn poll(&mut self, editing_text: bool) -> Option<PollFrame> {
        // SAFETY: `Msg` is plain-old-data.
        let mut msg: Msg = unsafe { zeroed() };
        {
            #[cfg(feature = "gpu")]
            let _guard = SceneHookGuard::install(self.ctx, self.scene.as_mut());
            // SAFETY: Drain messages belonging to this thread.
            unsafe {
                while PeekMessageW(&raw mut msg, 0, 0, 0, 1) != 0 {
                    if msg.code == 0x0012 {
                        return None;
                    }
                    if msg.code != 0x0100 || msg.w != 32 || editing_text {
                        let _ = TranslateMessage(&raw const msg);
                    }
                    let _ = DispatchMessageW(&raw const msg);
                }
            }
        }

        let scale = self.scale();
        let focus = self.focused();
        let mut pt = Point::default();
        // SAFETY: Pure cursor query and client mapping.
        unsafe {
            let _ = GetCursorPos(&raw mut pt);
            let _ = ScreenToClient(self.hwnd, &raw mut pt);
        }
        #[allow(clippy::cast_precision_loss)]
        let mut input = InputState {
            mx: pt.x as f32 / scale,
            my: pt.y as f32 / scale,
            press_x: self.press_pos.0,
            press_y: self.press_pos.1,
            pressed: false,
            down: self.down,
            clicked: false,
            right_clicked: false,
            wheel: 0.0,
            // SAFETY: Pure key state reads.
            ctrl: unsafe { GetKeyState(17) < 0 },
            // SAFETY: Pure key state reads.
            shift: unsafe { GetKeyState(16) < 0 },
            now: Instant::now(),
        };

        let mut frame = PollFrame {
            input,
            keys: Vec::new(),
            chars: Vec::new(),
            raw_keys: Vec::new(),
            ime_preedit: self.context().ime_preedit.borrow().clone(),
            dropped_files: Vec::new(),
            power_events: Vec::new(),
            hotkeys: Vec::new(),
            blurred: false,
            dpi_changed: false,
            accessibility_changed: false,
        };

        if !focus {
            self.down = false;
            self.press_pos = (-999.0, -999.0);
            input.down = false;
            input.press_x = -999.0;
            input.press_y = -999.0;
            self.high_surrogate = None;
        }

        loop {
            let ev = self.context().events.borrow_mut().pop_front();
            let Some(ev) = ev else {
                break;
            };
            self.dirty = true;
            match ev {
                WindowEvent::Repaint => {}
                WindowEvent::DpiChanged => frame.dpi_changed = true,
                WindowEvent::Material => {
                    self.constraints = read_accessibility();
                    frame.accessibility_changed = true;
                }
                WindowEvent::Close => return None,
                WindowEvent::Blur | WindowEvent::LostCapture => {
                    self.down = false;
                    self.press_pos = (-999.0, -999.0);
                    input.down = false;
                    input.press_x = -999.0;
                    input.press_y = -999.0;
                    self.high_surrogate = None;
                    frame.blurred = true;
                }
                WindowEvent::DropFile => {
                    if let Some(path) = self.context().dropped_files.borrow_mut().pop_front() {
                        frame.dropped_files.push(path);
                    }
                }
                WindowEvent::Power(pe) => frame.power_events.push(pe),
                WindowEvent::Hotkey(id) => frame.hotkeys.push(id),
                _ if !focus => {}
                WindowEvent::Down(x, y) | WindowEvent::Up(x, y) => {
                    #[allow(clippy::cast_precision_loss)]
                    {
                        input.mx = x as f32 / scale;
                        input.my = y as f32 / scale;
                    }
                    let is_down = matches!(ev, WindowEvent::Down(..));
                    input.pressed = is_down && !self.down;
                    input.clicked = !is_down && self.down;
                    if input.pressed {
                        self.press_pos = (input.mx, input.my);
                        input.press_x = input.mx;
                        input.press_y = input.my;
                    } else if !is_down {
                        input.press_x = self.press_pos.0;
                        input.press_y = self.press_pos.1;
                        self.press_pos = (-999.0, -999.0);
                    }
                    self.down = is_down;
                    input.down = is_down;
                    break;
                }
                WindowEvent::RightUp(x, y) => {
                    #[allow(clippy::cast_precision_loss)]
                    {
                        input.mx = x as f32 / scale;
                        input.my = y as f32 / scale;
                    }
                    input.right_clicked = true;
                    break;
                }
                WindowEvent::Wheel(ticks, ctrl) => {
                    input.wheel += f32::from(ticks) / 120.0;
                    input.ctrl |= ctrl;
                }
                WindowEvent::Char(unit) => {
                    if (0xD800..=0xDBFF).contains(&unit) {
                        self.high_surrogate = Some(unit);
                        continue;
                    }
                    for ch in
                        char::decode_utf16(self.high_surrogate.take().into_iter().chain(Some(unit)))
                            .flatten()
                    {
                        frame.chars.push(ch);
                    }
                }
                WindowEvent::Press(k) => {
                    frame.keys.push(k);
                    break;
                }
                WindowEvent::RawKey(vk, ctrl, shift) => {
                    frame.raw_keys.push((vk, ctrl, shift));
                }
            }
        }
        frame.input = input;
        Some(frame)
    }

    /// Reference to the underlying GPU [`Scene`] when available (useful for audit harnesses).
    #[cfg(feature = "gpu")]
    #[must_use]
    pub fn scene(&self) -> Option<&Scene> {
        self.scene.as_ref()
    }
}

impl Drop for WindowSurface {
    fn drop(&mut self) {
        #[cfg(feature = "gpu")]
        {
            self.scene = None;
        }
        // SAFETY: `DestroyWindow` synchronously dispatches `WM_NCDESTROY`, which clears
        // `GWLP_USERDATA = 0`, after which no WndProc can observe `self.ctx`.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.ctx.is_null() {
                drop(Box::from_raw(self.ctx));
                self.ctx = std::ptr::null_mut();
            }
        }
    }
}

/// Copies a top-down 32-bit BGRA framebuffer to the Windows clipboard as a standard `CF_DIB`.
fn copy_bgra_to_clipboard(hwnd: H, w: u32, h: u32, bgra: &[u8]) -> Result<()> {
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || bgra.len() < expected {
        return Err(GlassError::invalid_state(
            "Empty framebuffer for clipboard copy",
        ));
    }
    let header_len = 40usize;
    let total = header_len + expected;
    let wi = i32::try_from(w).map_err(|_| GlassError::invalid_state("Width overflow"))?;
    let hi = i32::try_from(h).map_err(|_| GlassError::invalid_state("Height overflow"))?;
    let img_sz =
        u32::try_from(expected).map_err(|_| GlassError::invalid_state("Image too large"))?;
    // SAFETY: Standard Win32 `GMEM_MOVEABLE` + `CF_DIB` clipboard transfer with cleanup on error.
    unsafe {
        let hmem = GlobalAlloc(0x0002, total);
        if hmem == 0 {
            return Err(GlassError::platform("GlobalAlloc failed"));
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return Err(GlassError::platform("GlobalLock failed"));
        }
        let hdr = BitmapInfo {
            size: 40,
            width: wi,
            height: hi, // bottom-up DIB for maximum app compatibility
            planes: 1,
            bpp: 32,
            compression: 0,
            image_size: img_sz,
            hres: 0,
            vres: 0,
            used: 0,
            important: 0,
            color: 0,
        };
        std::ptr::copy_nonoverlapping((&raw const hdr).cast::<u8>(), ptr, header_len);
        let row_bytes = (w as usize) * 4;
        for y in 0..h as usize {
            let src_row = &bgra[y * row_bytes..(y + 1) * row_bytes];
            let dst_y = (h as usize - 1) - y;
            let dst_ptr = ptr.add(header_len + dst_y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row.as_ptr(), dst_ptr, row_bytes);
            for x in 0..w as usize {
                *dst_ptr.add(x * 4 + 3) = 255;
            }
        }
        let _ = GlobalUnlock(hmem);
        if OpenClipboard(hwnd) == 0 {
            let _ = GlobalFree(hmem);
            return Err(GlassError::platform("OpenClipboard failed"));
        }
        let _ = EmptyClipboard();
        let res = SetClipboardData(8, hmem);
        let _ = CloseClipboard();
        if res == 0 {
            let _ = GlobalFree(hmem);
            return Err(GlassError::platform("SetClipboardData failed"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowDisplayAffinity(hwnd: H, aff: *mut u32) -> i32;
    }

    #[test]
    fn map_vk_supports_shortcuts_and_blocks_non_repeatable_actions() {
        assert_eq!(map_vk(13, false, false, true), None);
        assert_eq!(map_vk(32, false, false, true), None);
        assert_eq!(map_vk(8, false, false, true), Some(Key::Backspace));
        assert_eq!(map_vk(8, true, false, false), Some(Key::BackspaceWord));
        assert_eq!(map_vk(90, true, false, false), Some(Key::Undo));
        assert_eq!(map_vk(83, true, true, false), Some(Key::Screenshot));
        assert_eq!(map_vk(9, true, true, false), Some(Key::PreviousPage));
    }

    #[test]
    fn fitted_dpi_rect_keeps_window_on_negative_secondary_monitor() {
        let work = WorkArea {
            left: -1600,
            right: 0,
            top: 65,
            bottom: 925,
        };
        let suggested = WorkArea {
            left: -1200,
            right: 100,
            top: 80,
            bottom: 1020,
        };
        let (x, y, w, h, _) = fitted_dpi_rect(
            &suggested,
            &work,
            192,
            100,
            WindowSizeMode::FixedAspect {
                width: 1160.0,
                height: 700.0,
            },
        );
        assert!(x >= work.left && y >= work.top && x + w <= work.right && y + h <= work.bottom);
    }

    #[test]
    fn input_state_clicked_in_and_masked_prevent_bleed_through() {
        let r = Rect::new(10.0, 10.0, 100.0, 40.0);
        let inp = InputState {
            mx: 50.0,
            my: 25.0,
            press_x: 50.0,
            press_y: 25.0,
            pressed: false,
            down: false,
            clicked: true,
            right_clicked: false,
            wheel: 0.0,
            ctrl: false,
            shift: false,
            now: Instant::now(),
        };
        assert!(inp.clicked_in(r));
        assert!(!inp.masked().clicked_in(r));
        let drag_off = InputState {
            press_x: 500.0,
            ..inp
        };
        assert!(!drag_off.clicked_in(r));
    }

    #[test]
    fn multiple_hidden_windows_coexist_with_isolated_state_and_wda_none() {
        let mut cfg1 = WindowConfig::fixed("LGW Test 1", "LiquidGlassWin.TestHost.A", 400.0, 260.0);
        cfg1.hidden_audit = true;
        let mut cfg2 = WindowConfig::fixed("LGW Test 2", "LiquidGlassWin.TestHost.B", 420.0, 280.0);
        cfg2.hidden_audit = true;

        let s1 = WindowSurface::new(cfg1);
        let s2 = WindowSurface::new(cfg2);
        assert!(s1.is_ok() && s2.is_ok());
        if let (Ok(w1), Ok(w2)) = (s1, s2) {
            assert_ne!(w1.hwnd, w2.hwnd);
            // Verify WDA_NONE (0) so OBS/Discord/Snipping Tool capture works!
            let mut aff = 99u32;
            // SAFETY: Valid HWND and out-pointer.
            unsafe {
                let _ = GetWindowDisplayAffinity(w1.hwnd, &raw mut aff);
            }
            assert_eq!(aff, 0);
            // Verify independent drag regions don't collide
            w1.set_drag_region(1.0, 100, 64.0, &[], None);
            w2.set_drag_region(1.0, 100, 12.0, &[], None);
            assert!(w1.context().drag_region.borrow().hits_caption(50, 40));
            assert!(!w2.context().drag_region.borrow().hits_caption(50, 40));
        }
    }
}
