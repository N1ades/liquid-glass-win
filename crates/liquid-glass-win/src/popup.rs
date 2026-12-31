//! Instant (`< 25 ms`) Windows 11 Acrylic (`DWMSBT_TRANSIENTWINDOW`) Liquid Glass tray popup.
//!
//! Architectural invariants enforced here:
//! - Uses `WS_EX_TOOLWINDOW | WS_EX_TOPMOST` (`0x0000_0088`) — **never** `WS_EX_LAYERED`
//!   (`0x0008_0000`), which breaks `BitBlt` over `DWMSBT_TRANSIENTWINDOW`.
//! - Pre-paints Frame 0 to the `CS_OWNDC` DIB **before** `ShowWindow` (zero white flash).
//! - Per-HWND `GWLP_USERDATA` context (zero `thread_local!` single-popup globals).
//! - Exact `8.0 px` outer ring matching Windows 11 `DWMWCP_ROUND`.
//! - Bulletproof outside-click dismissal (`SetCapture` + edge-triggered `GetAsyncKeyState` +
//!   `became_foreground` watchdog) + drag-off click cancellation (`resolve_click_target`).
//! - Full WCAG 2.2 AA contrast in both Glass and Solid modes across Dark & Light themes.

use crate::canvas::{Canvas, Font, Rect, write_rgb_png};
use crate::error::{GlassError, Result};
use crate::theme::{Accessibility, Theme, blend, ensure_contrast, is_dark, legible};
use crate::window::read_accessibility;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::mem::zeroed;
use std::path::Path;
use std::time::{Duration, Instant};

type H = isize;

/// Extended window style for the live Windows 11 Acrylic tray popup:
/// `WS_EX_TOOLWINDOW (0x80) | WS_EX_TOPMOST (0x08)` — MUST NOT include `WS_EX_LAYERED (0x0008_0000)`.
pub const POPUP_EX_STYLE: u32 = 0x0000_0088;

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMWCP_ROUND: u32 = 2;
const DWMSBT_NONE: u32 = 1;
const DWMSBT_TRANSIENTWINDOW: u32 = 3;
const GWLP_USERDATA: i32 = -21;

/// Visual emphasis tone for a popup action row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowTone {
    #[default]
    Normal,
    Highlight,
    Danger,
}

/// Built-in crisp vector glyph drawn on the left of a popup item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupIcon {
    #[default]
    None,
    Window,
    Bolt,
    Refresh,
    Update,
    Power,
    Monitor,
    Radar,
    Quit,
    /// Colored status dot (`rgb`, `filled`).
    StatusDot {
        rgb: u32,
        filled: bool,
    },
}

/// One pill inside a horizontal [`PopupItem::PillStrip`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopupPill {
    pub id: i32,
    pub label: String,
    pub active: bool,
}

/// Declarative item inside a [`PopupSpec`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopupItem {
    /// Thin horizontal hairline separator.
    Separator,
    /// Standard clickable action row.
    ActionRow {
        id: i32,
        label: String,
        right_label: Option<String>,
        icon: PopupIcon,
        tone: RowTone,
    },
    /// Interactive row with a live spring toggle switch.
    /// When `keep_open` is `true`, clicking toggles in-place and invokes the `on_live_toggle` callback.
    ToggleRow {
        id: i32,
        label: String,
        icon: PopupIcon,
        checked: bool,
        keep_open: bool,
    },
    /// Compact horizontal row of 2–4 quick-action pills (supports Left/Right keyboard nav).
    PillStrip(Vec<PopupPill>),
    /// Compact status / device row (e.g. lamp or sensor status with colored indicator dot).
    StatusRow {
        id: i32,
        label: String,
        status_text: String,
        dot_rgb: u32,
        active: bool,
        muted: bool,
    },
}

/// Complete declarative specification for an instant Acrylic Liquid Glass tray popup.
#[derive(Clone, Debug)]
pub struct PopupSpec {
    pub class_name: String,
    pub title: String,
    pub heading: String,
    pub badge: String,
    pub width_dip: u32,
    pub theme: Theme,
    pub items: Vec<PopupItem>,
}

impl PopupSpec {
    /// Computes the exact logical height in DIPs required to lay out all items cleanly.
    #[must_use]
    pub fn logical_height(&self) -> u32 {
        let mut y = 52.0f32;
        for item in &self.items {
            match item {
                PopupItem::Separator => y += 9.0,
                PopupItem::ActionRow { .. }
                | PopupItem::ToggleRow { .. }
                | PopupItem::PillStrip(_) => y += 34.0,
                PopupItem::StatusRow { .. } => y += 31.0,
            }
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            (y + 8.0).ceil() as u32
        }
    }
}

/// Click target identifier within a laid-out popup.
#[derive(Clone, Copy, Debug, PartialEq)]
struct HitSlot {
    id: i32,
    item_idx: usize,
    pill_idx: Option<usize>,
    rect: Rect,
    tone: RowTone,
    is_row: bool,
}

fn layout_slots(spec: &PopupSpec) -> (Vec<HitSlot>, Vec<f32>) {
    let mut slots = Vec::new();
    let mut separators = Vec::new();
    #[allow(clippy::cast_precision_loss)]
    let w = (spec.width_dip as f32 - 16.0).max(120.0);
    let mut y = 52.0f32;
    for (idx, item) in spec.items.iter().enumerate() {
        match item {
            PopupItem::Separator => {
                separators.push(y + 4.0);
                y += 9.0;
            }
            PopupItem::ActionRow { id, tone, .. } => {
                slots.push(HitSlot {
                    id: *id,
                    item_idx: idx,
                    pill_idx: None,
                    rect: Rect::new(8.0, y, w, 32.0),
                    tone: *tone,
                    is_row: true,
                });
                y += 34.0;
            }
            PopupItem::ToggleRow { id, .. } => {
                slots.push(HitSlot {
                    id: *id,
                    item_idx: idx,
                    pill_idx: None,
                    rect: Rect::new(8.0, y, w, 32.0),
                    tone: RowTone::Normal,
                    is_row: true,
                });
                y += 34.0;
            }
            PopupItem::PillStrip(pills) => {
                let count = pills.len().max(1);
                let gap = 6.0f32;
                #[allow(clippy::cast_precision_loss)]
                let pw = (w - gap * (count - 1) as f32) / count as f32;
                for (pi, pill) in pills.iter().enumerate() {
                    #[allow(clippy::cast_precision_loss)]
                    let px = 8.0 + (pw + gap) * pi as f32;
                    slots.push(HitSlot {
                        id: pill.id,
                        item_idx: idx,
                        pill_idx: Some(pi),
                        rect: Rect::new(px, y + 2.0, pw, 28.0),
                        tone: if pill.active {
                            RowTone::Highlight
                        } else {
                            RowTone::Normal
                        },
                        is_row: false,
                    });
                }
                y += 34.0;
            }
            PopupItem::StatusRow { id, .. } => {
                slots.push(HitSlot {
                    id: *id,
                    item_idx: idx,
                    pill_idx: None,
                    rect: Rect::new(8.0, y, w, 29.0),
                    tone: RowTone::Normal,
                    is_row: true,
                });
                y += 31.0;
            }
        }
    }
    (slots, separators)
}

/// Resolves a mouse press/release pair: cancels activation if the user dragged off the target.
#[must_use]
pub const fn resolve_click_target(
    pressed_id: Option<i32>,
    released_id: Option<i32>,
) -> Option<i32> {
    match (pressed_id, released_id) {
        (Some(p), Some(r)) if p == r => Some(r),
        _ => None,
    }
}

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Margins {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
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
    fn DwmExtendFrameIntoClientArea(hwnd: H, margins: *const Margins) -> i32;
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
    fn SetWindowLongPtrW(hwnd: H, index: i32, val: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: H, index: i32) -> isize;
    fn DestroyWindow(hwnd: H) -> i32;
    fn ShowWindow(hwnd: H, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: H) -> i32;
    fn GetForegroundWindow() -> H;
    fn BringWindowToTop(hwnd: H) -> i32;
    fn SetActiveWindow(hwnd: H) -> H;
    fn GetWindowRect(hwnd: H, r: *mut WinRect) -> i32;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn GetAsyncKeyState(vkey: i32) -> i16;
    fn SetCapture(hwnd: H) -> H;
    fn ReleaseCapture() -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: H, low: u32, high: u32, how: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn MsgWaitForMultipleObjectsEx(n: u32, p: *const H, ms: u32, mask: u32, flags: u32) -> u32;
    fn GetDC(hwnd: H) -> H;
    fn ReleaseDC(hwnd: H, dc: H) -> i32;
    fn SetCursor(cursor: H) -> H;
    fn LoadCursorW(inst: H, name: *const u16) -> H;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[derive(Clone, Copy)]
enum PopupEvent {
    Move(i32, i32),
    Down(i32, i32),
    Up(i32, i32),
    Key(usize),
    Deactivate,
    CaptureLost,
    Close,
    Repaint,
}

struct PopupContext {
    events: RefCell<VecDeque<PopupEvent>>,
    cursor: Cell<usize>,
}

impl PopupContext {
    fn new() -> Self {
        Self {
            events: RefCell::new(VecDeque::new()),
            cursor: Cell::new(32512),
        }
    }

    fn push(&self, ev: PopupEvent) {
        self.events.borrow_mut().push_back(ev);
    }
}

unsafe extern "system" fn popup_proc(hwnd: H, msg: u32, w: usize, l: isize) -> isize {
    if msg == 0x0081 && l != 0 {
        // SAFETY: `l` is a valid `CREATESTRUCTW` during `WM_NCCREATE`.
        let cs = unsafe { &*(l as *const CreateStructW) };
        if cs.create_params != 0 {
            // SAFETY: Valid HWND and heap-allocated `PopupContext` owned by `run_popup`.
            unsafe {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.create_params);
            }
        }
        // SAFETY: Standard Win32 default handling.
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    // SAFETY: `GWLP_USERDATA` is 0 or a valid `*const PopupContext`.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const PopupContext;
    if raw.is_null() {
        // SAFETY: No context installed yet.
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    if msg == 0x0082 {
        // SAFETY: Clear pointer on `WM_NCDESTROY`.
        unsafe {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, msg, w, l);
        }
    }
    // SAFETY: `PopupContext` outlives `DestroyWindow`.
    let ctx = unsafe { &*raw };
    #[allow(clippy::cast_possible_truncation)]
    let x = i32::from(l as i16);
    #[allow(clippy::cast_possible_truncation)]
    let y = i32::from((l >> 16) as i16);
    match msg {
        0x0006 if w.trailing_zeros() >= 16 => ctx.push(PopupEvent::Deactivate),
        0x0008 | 0x001F => ctx.push(PopupEvent::Deactivate),
        0x0010 => ctx.push(PopupEvent::Close),
        0x000F => {
            ctx.push(PopupEvent::Repaint);
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        0x0020 => {
            if (l & 0xFFFF) == 1 {
                let id = ctx.cursor.get();
                // SAFETY: Valid system cursor resource ID.
                unsafe {
                    let _ = SetCursor(LoadCursorW(0, std::ptr::dangling::<u16>().with_addr(id)));
                }
                return 1;
            }
            // SAFETY: Standard Win32 default handling.
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        0x0200 => ctx.push(PopupEvent::Move(x, y)),
        0x0201 => ctx.push(PopupEvent::Down(x, y)),
        0x0202 => ctx.push(PopupEvent::Up(x, y)),
        0x0215 => ctx.push(PopupEvent::CaptureLost),
        0x0100 => ctx.push(PopupEvent::Key(w)),
        0x0014 => return 1,
        // SAFETY: Standard Win32 default handling.
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    0
}

#[inline]
fn premul_bgra(rgb: u32, a: u8) -> u32 {
    let alpha = u32::from(a);
    let r = (((rgb >> 16) & 0xFF) * alpha + 127) / 255;
    let g = (((rgb >> 8) & 0xFF) * alpha + 127) / 255;
    let b = ((rgb & 0xFF) * alpha + 127) / 255;
    (alpha << 24) | (r << 16) | (g << 8) | b
}

#[inline]
fn over_premul(dst: u32, src_rgb: u32, src_a: u8) -> u32 {
    if src_a == 0 {
        return dst;
    }
    if src_a == 255 {
        return 0xFF00_0000 | (src_rgb & 0x00FF_FFFF);
    }
    let sa = u32::from(src_a);
    let inv = 255 - sa;
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let sr = (((src_rgb >> 16) & 0xFF) * sa + 127) / 255;
    let sg = (((src_rgb >> 8) & 0xFF) * sa + 127) / 255;
    let sb = ((src_rgb & 0xFF) * sa + 127) / 255;
    let oa = sa + (da * inv + 127) / 255;
    let or = (sr + (dr * inv + 127) / 255).min(oa);
    let og = (sg + (dg * inv + 127) / 255).min(oa);
    let ob = (sb + (db * inv + 127) / 255).min(oa);
    (oa << 24) | (or << 16) | (og << 8) | ob
}

#[allow(clippy::too_many_arguments)]
fn step_spring(
    val: &mut f32,
    vel: &mut f32,
    target: f32,
    dt: f32,
    stiffness: f32,
    damping: f32,
    eps: f32,
    still: bool,
) -> bool {
    if still {
        *val = target;
        *vel = 0.0;
        return false;
    }
    let acc = (target - *val) * stiffness - *vel * damping;
    *vel += acc * dt;
    *val += *vel * dt;
    if (*val - target).abs() < eps && vel.abs() < eps * 8.0 {
        *val = target;
        *vel = 0.0;
        false
    } else {
        true
    }
}

fn any_mouse_button_down() -> bool {
    // SAFETY: Read-only Win32 key-state queries.
    unsafe {
        #[allow(clippy::cast_sign_loss)]
        let down = (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(0x02) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(0x04) as u16 & 0x8000) != 0;
        down
    }
}

fn cursor_inside_window(hwnd: H) -> bool {
    let mut r = WinRect::default();
    let mut pt = Point::default();
    // SAFETY: Valid HWND and out-pointers.
    unsafe {
        if GetWindowRect(hwnd, &raw mut r) == 0 || GetCursorPos(&raw mut pt) == 0 {
            return false;
        }
    }
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

fn apply_dwm_acrylic(hwnd: H, theme: &Theme, solid: bool) {
    let [bg, _, _, _, _, _, edge, _] = theme.resolved_colors();
    let dark = i32::from(is_dark(bg));
    let corner = DWMWCP_ROUND;
    let border_cref = ((edge & 0xFF) << 16) | (edge & 0xFF00) | ((edge >> 16) & 0xFF);
    let backdrop = if solid {
        DWMSBT_NONE
    } else {
        DWMSBT_TRANSIENTWINDOW
    };
    let margins = Margins {
        left: -1,
        right: -1,
        top: -1,
        bottom: -1,
    };
    // SAFETY: Valid HWND and correctly sized DWM attribute values.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            4,
        );
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&raw const border_cref).cast(), 4);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            4,
        );
        if !solid {
            let _ = DwmExtendFrameIntoClientArea(hwnd, &raw const margins);
        }
    }
}

fn draw_popup_icon(cv: &mut Canvas, icon: PopupIcon, cx: f32, cy: f32, col: u32, border_col: u32) {
    let x = cx - 8.0;
    let y = cy - 8.0;
    match icon {
        PopupIcon::None => {}
        PopupIcon::Window => {
            cv.ring_alpha(Rect::new(x + 2.0, y + 3.0, 12.0, 10.0), 2.5, 1.35, col, 245);
            cv.line(x + 2.5, y + 6.2, x + 13.5, y + 6.2, 1.15, col);
            cv.dot(x + 4.8, y + 4.6, 0.9, col);
        }
        PopupIcon::Bolt => {
            let pts = [
                (x + 8.5, y + 1.8),
                (x + 4.2, y + 8.4),
                (x + 8.2, y + 8.4),
                (x + 7.5, y + 14.2),
                (x + 11.8, y + 7.6),
                (x + 7.8, y + 7.6),
            ];
            cv.polyline(&pts, 1.4, col, false);
        }
        PopupIcon::Refresh => {
            let top = [
                (x + 3.2, y + 7.2),
                (x + 4.4, y + 4.0),
                (x + 8.0, y + 2.8),
                (x + 11.6, y + 4.2),
                (x + 12.8, y + 6.8),
            ];
            let bot = [
                (x + 12.8, y + 8.8),
                (x + 11.6, y + 12.0),
                (x + 8.0, y + 13.2),
                (x + 4.4, y + 11.8),
                (x + 3.2, y + 9.0),
            ];
            cv.polyline(&top, 1.35, col, false);
            cv.polyline(&bot, 1.35, col, false);
        }
        PopupIcon::Update => {
            cv.ring_alpha(Rect::new(x + 2.0, y + 2.0, 12.0, 12.0), 6.0, 1.35, col, 245);
            cv.line(cx, y + 11.0, cx, y + 5.0, 1.4, col);
            cv.polyline(
                &[(cx - 2.6, y + 7.4), (cx, y + 4.8), (cx + 2.6, y + 7.4)],
                1.35,
                col,
                false,
            );
        }
        PopupIcon::Power => {
            cv.ring_alpha(
                Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0),
                5.0,
                1.45,
                col,
                255,
            );
            cv.line(cx, cy - 6.0, cx, cy, 1.55, col);
        }
        PopupIcon::Monitor => {
            cv.ring_alpha(
                Rect::new(cx - 5.2, cy - 4.4, 10.4, 7.2),
                1.8,
                1.25,
                col,
                255,
            );
            cv.line(cx, cy + 2.8, cx, cy + 4.8, 1.3, col);
            cv.line(cx - 2.6, cy + 4.8, cx + 2.6, cy + 4.8, 1.3, col);
        }
        PopupIcon::Radar => {
            cv.dot(cx, cy, 1.8, col);
            cv.ring_alpha(Rect::new(cx - 4.8, cy - 4.8, 9.6, 9.6), 4.8, 1.25, col, 255);
        }
        PopupIcon::Quit => {
            cv.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, 1.5, col);
            cv.line(cx + 4.0, cy - 4.0, cx - 4.0, cy + 4.0, 1.5, col);
        }
        PopupIcon::StatusDot { rgb, filled } => {
            if filled {
                cv.dot(cx, cy, 4.4, rgb);
                cv.ring_alpha(
                    Rect::new(cx - 4.8, cy - 4.8, 9.6, 9.6),
                    4.8,
                    0.9,
                    border_col,
                    255,
                );
            } else {
                cv.ring_alpha(Rect::new(cx - 4.0, cy - 4.0, 8.0, 8.0), 4.0, 1.3, rgb, 255);
            }
        }
    }
}

struct RenderAnimState<'a> {
    hovered_id: Option<i32>,
    pressed: bool,
    pill_y: f32,
    pill_vel: f32,
    pill_vis: f32,
    pill_press: f32,
    pill_danger: f32,
    toggle_states: &'a [(i32, f32, f32)],
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn render_popup_premultiplied(
    cv: &mut Canvas,
    spec: &PopupSpec,
    acc: Accessibility,
    slots: &[HitSlot],
    separators: &[f32],
    w: u32,
    h: u32,
    logical_h: u32,
    scale: f32,
    anim: &RenderAnimState<'_>,
    out: &mut [u32],
) {
    let [bg, panel, fg, accent, _sidebar, raised, edge, secondary] = spec.theme.resolved_colors();
    let dark = is_dark(bg);
    let solid = spec.theme.reduce_transparency || acc.solid || acc.high_contrast;
    let custom_border = spec.theme.has_custom_border();
    let base_rgb = blend(panel, bg, if dark { 0.35 } else { 0.25 });
    let muted = legible(
        blend(fg, panel, if dark { 0.28 } else { 0.36 }),
        &[panel, bg],
    );
    let line_col = if custom_border {
        blend(panel, edge, 0.58)
    } else {
        blend(panel, fg, if dark { 0.18 } else { 0.15 })
    };
    let err_col = legible(if dark { 0xf8_7171 } else { 0xdc_2626 }, &[panel, bg]);
    let warn_col = legible(if dark { 0xfb_bf24 } else { 0xb4_5309 }, &[panel, bg]);
    let raw_border = if custom_border {
        edge
    } else {
        blend(base_rgb, fg, if dark { 0.39 } else { 0.48 })
    };
    let ctrl_border = ensure_contrast(raw_border, fg, base_rgb, 3.05);
    let accent_ui = ensure_contrast(accent, fg, base_rgb, 3.05);
    let rim_col = if custom_border {
        ctrl_border
    } else if dark {
        blend(0xff_ffff, accent, 0.24)
    } else {
        ctrl_border
    };

    #[allow(clippy::cast_precision_loss)]
    let lw = spec.width_dip as f32;
    #[allow(clippy::cast_precision_loss)]
    let lh = logical_h as f32;

    cv.begin(w, h, scale, 0);
    cv.begin_ink_layer(true);

    // Exact 8.0 px outer ring matching Windows 11 DWMWCP_ROUND + top specular edge highlight.
    let outer = Rect::new(0.5, 0.5, lw - 1.0, lh - 1.0);
    let rim_a = if solid {
        255
    } else if dark {
        125
    } else {
        215
    };
    cv.ring_alpha(outer, 8.0, 1.25, rim_col, rim_a);
    cv.fill_ink(
        Rect::new(10.0, 1.0, lw - 20.0, 1.2),
        0xff_ffff,
        if dark { 90 } else { 145 },
    );

    // Header: mini Liquid Glass emblem + heading + badge pill.
    let emblem = Rect::new(14.0, 14.0, 18.0, 18.0);
    cv.ring_alpha(emblem, 5.5, 1.4, accent_ui, 240);
    cv.rounded_ink(Rect::new(17.5, 18.0, 6.2, 3.4), 1.7, accent_ui, 255);
    cv.rounded_ink(Rect::new(24.7, 18.0, 3.8, 3.4), 1.7, secondary, 255);
    cv.rounded_ink(Rect::new(17.5, 23.0, 11.0, 3.4), 1.7, accent_ui, 255);

    cv.text(Font::Semibold, 14.0, 39.0, 14.5, fg, &spec.heading);
    if !spec.badge.is_empty() {
        let pw = (cv.measure(Font::Semibold, 11.0, &spec.badge) + 16.0).clamp(52.0, 118.0);
        let pr = Rect::new(lw - 12.0 - pw, 13.0, pw, 22.0);
        cv.rounded_ink(pr, 11.0, raised, if solid { 255 } else { 155 });
        cv.ring_alpha(pr, 11.0, 1.0, ctrl_border, 255);
        let eff_pill = if solid {
            raised
        } else {
            blend(base_rgb, raised, 155.0 / 255.0)
        };
        cv.text_clip(
            Font::Semibold,
            11.0,
            pr,
            legible(fg, &[eff_pill]),
            &spec.badge,
            true,
        );
    }
    cv.fill_ink(Rect::new(14.0, 46.0, lw - 28.0, 1.0), line_col, 140);

    for &sy in separators {
        cv.fill_ink(Rect::new(14.0, sy, lw - 28.0, 1.0), line_col, 120);
    }

    // Gliding spring hover pill across full-width rows.
    if anim.pill_vis > 0.01 {
        let stretch_y = (anim.pill_vel.abs() * 0.008).min(6.0);
        let pill_r = Rect::new(
            8.0,
            anim.pill_y - stretch_y * 0.5,
            lw - 16.0,
            32.0 + stretch_y,
        )
        .inflate(-0.85 * anim.pill_press + 0.2 * anim.pill_vis * (1.0 - anim.pill_press));
        let normal_tint = blend(raised, accent, if dark { 0.30 } else { 0.20 });
        let danger_tint = blend(raised, err_col, if dark { 0.44 } else { 0.28 });
        let tint = blend(normal_tint, danger_tint, anim.pill_danger);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fill_a = if solid {
            ((225.0 + 30.0 * anim.pill_press) * anim.pill_vis).min(255.0) as u8
        } else {
            ((148.0 + 42.0 * anim.pill_press) * anim.pill_vis).min(255.0) as u8
        };
        cv.rounded_ink(pill_r, 9.5, tint, fill_a);
        let pill_rim = blend(rim_col, err_col, anim.pill_danger);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        cv.ring_alpha(pill_r, 9.5, 1.05, pill_rim, (145.0 * anim.pill_vis) as u8);
    }

    // Render all interactive slots.
    for slot in slots {
        let is_hov = anim.hovered_id == Some(slot.id);
        let draw_r = if is_hov && anim.pressed {
            slot.rect.inflate(-0.8)
        } else {
            slot.rect
        };
        let Some(item) = spec.items.get(slot.item_idx) else {
            continue;
        };
        match item {
            PopupItem::ActionRow {
                label,
                right_label,
                icon,
                tone,
                ..
            } => {
                let is_danger = *tone == RowTone::Danger;
                let is_hi = *tone == RowTone::Highlight;
                let eff_row = if is_hi {
                    let fill = if is_hov {
                        blend(raised, accent, if dark { 0.40 } else { 0.28 })
                    } else {
                        blend(raised, accent, if dark { 0.22 } else { 0.14 })
                    };
                    cv.rounded_ink(draw_r, 9.5, fill, if solid { 255 } else { 175 });
                    cv.ring_alpha(draw_r, 9.5, 1.1, accent_ui, 255);
                    if solid {
                        fill
                    } else {
                        blend(base_rgb, fill, 175.0 / 255.0)
                    }
                } else if is_hov {
                    let tint = if is_danger {
                        blend(raised, err_col, if dark { 0.44 } else { 0.28 })
                    } else {
                        blend(raised, accent, if dark { 0.30 } else { 0.20 })
                    };
                    if solid {
                        tint
                    } else {
                        blend(base_rgb, tint, 155.0 / 255.0)
                    }
                } else {
                    base_rgb
                };

                let text_col = if is_danger && is_hov {
                    legible(if dark { 0xff_e4e6 } else { 0x88_1337 }, &[eff_row])
                } else if is_danger {
                    legible(blend(err_col, fg, 0.35), &[eff_row])
                } else if is_hov || is_hi {
                    legible(fg, &[eff_row])
                } else {
                    legible(blend(fg, muted, 0.16), &[eff_row])
                };
                let icon_col = if is_danger {
                    text_col
                } else if is_hov || is_hi {
                    ensure_contrast(accent_ui, fg, eff_row, 3.05)
                } else {
                    text_col
                };
                let has_icon = !matches!(icon, PopupIcon::None);
                if has_icon {
                    draw_popup_icon(
                        cv,
                        *icon,
                        draw_r.x + 15.0,
                        draw_r.y + draw_r.h * 0.5,
                        icon_col,
                        ensure_contrast(ctrl_border, fg, eff_row, 3.05),
                    );
                }
                let lx = if has_icon {
                    draw_r.x + 30.0
                } else {
                    draw_r.x + 12.0
                };
                let right_res = if right_label.is_some() { 64.0 } else { 12.0 };
                cv.text_clip(
                    if is_hov || is_hi {
                        Font::Semibold
                    } else {
                        Font::Regular
                    },
                    12.5,
                    Rect::new(
                        lx,
                        draw_r.y,
                        (draw_r.w - (lx - draw_r.x) - right_res).max(20.0),
                        draw_r.h,
                    ),
                    text_col,
                    label,
                    false,
                );
                if let Some(rl) = right_label {
                    cv.text_right(
                        Font::Semibold,
                        10.5,
                        draw_r.x + draw_r.w - 10.0,
                        draw_r.y + 9.0,
                        legible(if is_hi { warn_col } else { muted }, &[eff_row]),
                        rl,
                    );
                }
            }
            PopupItem::ToggleRow {
                id,
                label,
                icon,
                checked,
                ..
            } => {
                let (tog_t, tog_vel) = anim
                    .toggle_states
                    .iter()
                    .find(|(tid, _, _)| tid == id)
                    .map_or((if *checked { 1.0 } else { 0.0 }, 0.0), |&(_, t, v)| (t, v));
                let eff_row = if is_hov {
                    let tint = blend(raised, accent, if dark { 0.30 } else { 0.20 });
                    if solid {
                        tint
                    } else {
                        blend(base_rgb, tint, 155.0 / 255.0)
                    }
                } else {
                    base_rgb
                };
                let text_col = legible(if is_hov || *checked { fg } else { muted }, &[eff_row]);
                let icon_col = if *checked || is_hov {
                    ensure_contrast(accent_ui, fg, eff_row, 3.05)
                } else {
                    text_col
                };
                let has_icon = !matches!(icon, PopupIcon::None);
                if has_icon {
                    draw_popup_icon(
                        cv,
                        *icon,
                        draw_r.x + 15.0,
                        draw_r.y + draw_r.h * 0.5,
                        icon_col,
                        ctrl_border,
                    );
                }
                let lx = if has_icon {
                    draw_r.x + 30.0
                } else {
                    draw_r.x + 12.0
                };
                cv.text_clip(
                    if is_hov {
                        Font::Semibold
                    } else {
                        Font::Regular
                    },
                    12.5,
                    Rect::new(
                        lx,
                        draw_r.y,
                        (draw_r.w - (lx - draw_r.x) - 52.0).max(20.0),
                        draw_r.h,
                    ),
                    text_col,
                    label,
                    false,
                );

                // Liquid Glass underdamped spring toggle switch.
                let sw = Rect::new(draw_r.x + draw_r.w - 44.0, draw_r.y + 6.0, 36.0, 20.0);
                let tt = tog_t.clamp(0.0, 1.0);
                let off_bg = ensure_contrast(
                    blend(raised, fg, if dark { 0.36 } else { 0.65 }),
                    fg,
                    eff_row,
                    3.05,
                );
                let on_bg = ensure_contrast(accent_ui, fg, eff_row, 3.05);
                let track = blend(off_bg, on_bg, tt);
                cv.rounded_ink(sw, 10.0, track, 255);
                let stretch = (tog_vel.abs() * 0.85).min(5.5)
                    + if is_hov && anim.pressed { 1.6 } else { 0.0 };
                let kw = 14.8 + stretch;
                let kh = 14.8;
                let kx = sw.x + 10.0 + 16.0 * tt;
                let ky = sw.y + 10.0;
                let knob = Rect::new(
                    (kx - kw * 0.5).clamp(sw.x + 2.2, sw.x + sw.w - kw - 2.2),
                    ky - kh * 0.5,
                    kw,
                    kh,
                );
                let knob_col = 0xff_ffff;
                cv.rounded_ink(knob, kh * 0.5, knob_col, 255);
                cv.ring_alpha(knob, kh * 0.5, 0.85, 0x0c_1018, if dark { 75 } else { 50 });
            }
            PopupItem::PillStrip(pills) => {
                if let Some(pill) = slot.pill_idx.and_then(|pi| pills.get(pi)) {
                    let fill = if is_hov || pill.active {
                        blend(raised, accent, if dark { 0.34 } else { 0.22 })
                    } else {
                        blend(raised, panel, 0.25)
                    };
                    cv.rounded_ink(draw_r, 8.0, fill, if solid { 255 } else { 165 });
                    cv.ring_alpha(
                        draw_r,
                        8.0,
                        if is_hov || pill.active { 1.2 } else { 1.0 },
                        if is_hov || pill.active {
                            accent_ui
                        } else {
                            ctrl_border
                        },
                        255,
                    );
                    let eff_q = if solid {
                        fill
                    } else {
                        blend(base_rgb, fill, 165.0 / 255.0)
                    };
                    cv.text_clip(
                        Font::Semibold,
                        11.5,
                        draw_r,
                        legible(fg, &[eff_q]),
                        &pill.label,
                        true,
                    );
                }
            }
            PopupItem::StatusRow {
                label,
                status_text,
                dot_rgb,
                active,
                muted: is_muted,
                ..
            } => {
                let eff_row = if is_hov {
                    let tint = blend(raised, accent, if dark { 0.28 } else { 0.18 });
                    if solid {
                        tint
                    } else {
                        blend(base_rgb, tint, 155.0 / 255.0)
                    }
                } else {
                    base_rgb
                };
                let dot_c = if *is_muted {
                    ensure_contrast(muted, fg, eff_row, 3.05)
                } else if *active {
                    *dot_rgb
                } else {
                    ensure_contrast(muted, fg, eff_row, 3.05)
                };
                draw_popup_icon(
                    cv,
                    PopupIcon::StatusDot {
                        rgb: dot_c,
                        filled: *active && !*is_muted,
                    },
                    draw_r.x + 15.0,
                    draw_r.y + draw_r.h * 0.5,
                    dot_c,
                    ensure_contrast(ctrl_border, fg, eff_row, 3.05),
                );
                let name_col = if *is_muted {
                    legible(muted, &[eff_row])
                } else if is_hov || *active {
                    legible(fg, &[eff_row])
                } else {
                    legible(muted, &[eff_row])
                };
                cv.text_clip(
                    if is_hov || (*active && !*is_muted) {
                        Font::Semibold
                    } else {
                        Font::Regular
                    },
                    12.5,
                    Rect::new(
                        draw_r.x + 30.0,
                        draw_r.y,
                        (draw_r.w - 92.0).max(20.0),
                        draw_r.h,
                    ),
                    name_col,
                    label,
                    false,
                );
                let st_col = if *active && !*is_muted {
                    warn_col
                } else {
                    muted
                };
                cv.text_right(
                    Font::Semibold,
                    10.0,
                    draw_r.x + draw_r.w - 10.0,
                    draw_r.y + 8.5,
                    legible(st_col, &[eff_row]),
                    status_text,
                );
            }
            PopupItem::Separator => {}
        }
    }

    // Composite translucent Liquid Glass backdrop tint + subtle corner tint + crisp foreground ink.
    let op_frac = f32::from(spec.theme.background_opacity) / 100.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let base_alpha = if solid {
        255u8
    } else if dark {
        (132.0 + 112.0 * op_frac).clamp(120.0, 248.0) as u8
    } else {
        (172.0 + 78.0 * op_frac).clamp(165.0, 250.0) as u8
    };

    let w_usize = w as usize;
    let h_usize = h as usize;
    #[allow(clippy::cast_precision_loss)]
    let inv_w = 1.0 / (w_usize.max(1) as f32);
    #[allow(clippy::cast_precision_loss)]
    let inv_h = 1.0 / (h_usize.max(1) as f32);
    for y in 0..h_usize {
        #[allow(clippy::cast_precision_loss)]
        let fy = y as f32 * inv_h;
        let row = y * w_usize;
        for x in 0..w_usize {
            #[allow(clippy::cast_precision_loss)]
            let fx = x as f32 * inv_w;
            let tl = ((1.0 - fx) * (1.0 - fy)).powi(2) * if dark { 0.14 } else { 0.09 };
            let br = (fx * fy).powi(2) * if dark { 0.10 } else { 0.07 };
            let glass_rgb = blend(blend(base_rgb, accent, tl), secondary, br);
            let mut px = premul_bgra(glass_rgb, base_alpha);
            let ink_px = cv.pixels[row + x];
            #[allow(clippy::cast_possible_truncation)]
            let ia = ((ink_px >> 24) & 0xFF) as u8;
            if ia > 0 {
                px = over_premul(px, ink_px & 0x00FF_FFFF, ia);
            }
            out[row + x] = px;
        }
    }
}

struct PopupGuard(H, *mut PopupContext);

impl Drop for PopupGuard {
    fn drop(&mut self) {
        // SAFETY: `DestroyWindow` clears `GWLP_USERDATA` synchronously in `WM_NCDESTROY`.
        unsafe {
            let _ = DestroyWindow(self.0);
            if !self.1.is_null() {
                drop(Box::from_raw(self.1));
                self.1 = std::ptr::null_mut();
            }
        }
    }
}

struct DibGuard(H, H, H, H, H);

impl Drop for DibGuard {
    fn drop(&mut self) {
        // SAFETY: Release owned GDI objects in reverse order.
        unsafe {
            if self.2 != 0 && self.4 != 0 {
                let _ = SelectObject(self.2, self.4);
            }
            if self.3 != 0 {
                let _ = DeleteObject(self.3);
            }
            if self.2 != 0 {
                let _ = DeleteDC(self.2);
            }
            if self.1 != 0 {
                let _ = ReleaseDC(self.0, self.1);
            }
        }
    }
}

/// Runs an instant Windows 11 Acrylic (`DWMSBT_TRANSIENTWINDOW`) tray popup at physical screen
/// coordinates `position` with DPI `scale`.
///
/// Returns `Ok(Some(id))` when the user clicks or activates an item, or `Ok(None)` when dismissed.
/// For [`PopupItem::ToggleRow`] items with `keep_open: true`, `on_live_toggle(id, new_checked)` is
/// invoked without closing the popup (returning `true` confirms the new state).
///
/// # Errors
/// Returns [`GlassError`] if window creation, DIB allocation, or font initialization fails.
#[allow(clippy::too_many_lines)]
pub fn run_popup<F, P>(
    mut spec: PopupSpec,
    position: [i32; 2],
    scale: f32,
    mut parent_exited: P,
    mut on_live_toggle: F,
) -> Result<Option<i32>>
where
    P: FnMut() -> bool,
    F: FnMut(i32, bool) -> bool,
{
    // SAFETY: Enable Per-Monitor V2 DPI awareness for sharp popup rendering.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(-4isize);
    }
    let scale = scale.clamp(0.5, 4.0);
    let logical_h = spec.logical_height();
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let w = (spec.width_dip as f32 * scale).round().max(1.0) as i32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let h = (logical_h as f32 * scale).round().max(1.0) as i32;
    let (slots, separators) = layout_slots(&spec);

    let cls = wide(&spec.class_name);
    let title = wide(&spec.title);
    // SAFETY: Current module handle lookup.
    let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WndClassW {
        style: 0x0020, // CS_OWNDC
        proc: popup_proc,
        cls_extra: 0,
        wnd_extra: 0,
        inst,
        icon: 0,
        cursor: 0,
        bg: 0,
        menu: std::ptr::null(),
        name: cls.as_ptr(),
    };
    let ctx_ptr = Box::into_raw(Box::new(PopupContext::new()));
    // SAFETY: Register popup class and create window with `POPUP_EX_STYLE` (never `WS_EX_LAYERED`).
    let hwnd = unsafe {
        let _ = RegisterClassW(&raw const wc);
        CreateWindowExW(
            POPUP_EX_STYLE,
            cls.as_ptr(),
            title.as_ptr(),
            0x8000_0000, // WS_POPUP
            position[0],
            position[1],
            w,
            h,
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
        return Err(GlassError::platform("Failed to create Acrylic tray popup"));
    }

    let _guard = PopupGuard(hwnd, ctx_ptr);
    // SAFETY: `ctx_ptr` remains valid until `_guard` drops at the end of `run_popup`.
    let ctx = unsafe { &*ctx_ptr };

    let acc = read_accessibility();
    let solid = spec.theme.reduce_transparency || acc.solid || acc.high_contrast;
    let still = spec.theme.reduce_motion || acc.still || acc.high_contrast;
    apply_dwm_acrylic(hwnd, &spec.theme, solid);

    let info = BitmapInfo {
        size: 40,
        width: w,
        height: -h,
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
    // SAFETY: Allocate `CS_OWNDC` memory DIB section.
    let (wnd_dc, mem_dc, bmp, old, bits) = unsafe {
        let wnd_dc = GetDC(hwnd);
        let mem_dc = CreateCompatibleDC(wnd_dc);
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(mem_dc, (&raw const info).cast(), 0, &raw mut bits, 0, 0);
        let old = SelectObject(mem_dc, bmp);
        (wnd_dc, mem_dc, bmp, old, bits)
    };
    let _dib = DibGuard(hwnd, wnd_dc, mem_dc, bmp, old);
    if wnd_dc == 0 || mem_dc == 0 || bmp == 0 || bits.is_null() {
        return Err(GlassError::platform("Failed to allocate tray popup DIB"));
    }

    let mut cv = Canvas::new()?;
    let mut toggle_states: Vec<(i32, f32, f32)> = spec
        .items
        .iter()
        .filter_map(|it| match it {
            PopupItem::ToggleRow { id, checked, .. } => {
                Some((*id, if *checked { 1.0 } else { 0.0 }, 0.0))
            }
            _ => None,
        })
        .collect();

    let mut hovered_id: Option<i32> = None;
    let mut pressed_id: Option<i32> = None;
    let mut pill_y = slots.iter().find(|s| s.is_row).map_or(52.0, |s| s.rect.y);
    let mut pill_vel = 0.0f32;
    let mut pill_vis = 0.0f32;
    let mut pill_press = 0.0f32;
    let mut pill_danger = 0.0f32;
    let mut dirty = true;
    let mut visible = false;
    let mut shown_at = Instant::now();
    let mut became_foreground = false;
    let mut prev_mouse_down = any_mouse_button_down();
    let mut last_tick = Instant::now();

    let hit_test = |px: i32, py: i32| -> Option<i32> {
        #[allow(clippy::cast_precision_loss)]
        let lx = px as f32 / scale;
        #[allow(clippy::cast_precision_loss)]
        let ly = py as f32 / scale;
        slots.iter().find(|s| s.rect.contains(lx, ly)).map(|s| s.id)
    };

    // SAFETY: `Msg` is plain-old-data.
    let mut msg: Msg = unsafe { zeroed() };
    while !parent_exited() {
        // SAFETY: Drain popup thread Win32 messages.
        unsafe {
            while PeekMessageW(&raw mut msg, 0, 0, 0, 1) != 0 {
                if msg.code == 0x0012 {
                    return Ok(None);
                }
                let _ = TranslateMessage(&raw const msg);
                let _ = DispatchMessageW(&raw const msg);
            }
        }

        let mut activated_id: Option<i32> = None;
        loop {
            let ev = ctx.events.borrow_mut().pop_front();
            let Some(ev) = ev else {
                break;
            };
            match ev {
                PopupEvent::Deactivate => {
                    if !visible || shown_at.elapsed() > Duration::from_millis(60) {
                        // SAFETY: Release any active mouse capture.
                        unsafe {
                            let _ = ReleaseCapture();
                        }
                        return Ok(None);
                    }
                }
                PopupEvent::Close => {
                    // SAFETY: Release any active mouse capture.
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return Ok(None);
                }
                PopupEvent::CaptureLost => {
                    if pressed_id.take().is_some() {
                        dirty = true;
                    }
                }
                PopupEvent::Repaint => dirty = true,
                PopupEvent::Move(mx, my) => {
                    let hit = hit_test(mx, my);
                    ctx.cursor.set(if hit.is_some() { 32649 } else { 32512 });
                    if hit != hovered_id {
                        hovered_id = hit;
                        dirty = true;
                    }
                }
                PopupEvent::Down(mx, my) => {
                    let hit = hit_test(mx, my);
                    hovered_id = hit;
                    pressed_id = hit;
                    if hit.is_some() {
                        // SAFETY: Capture mouse to detect drag-off cleanly.
                        unsafe {
                            let _ = SetCapture(hwnd);
                        }
                    }
                    dirty = true;
                }
                PopupEvent::Up(mx, my) => {
                    // SAFETY: Release mouse capture on button release.
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let hit = hit_test(mx, my);
                    activated_id = resolve_click_target(pressed_id.take(), hit);
                    hovered_id = hit;
                    dirty = true;
                }
                PopupEvent::Key(vk) => match vk {
                    0x1B => return Ok(None),
                    0x25 | 0x27 => {
                        // Left / Right navigates horizontally inside a PillStrip.
                        if let Some(cur_id) = hovered_id
                            && let Some(cur_slot) = slots.iter().find(|s| s.id == cur_id)
                            && let Some(pi) = cur_slot.pill_idx
                        {
                            let strip: Vec<i32> = slots
                                .iter()
                                .filter(|s| s.item_idx == cur_slot.item_idx)
                                .map(|s| s.id)
                                .collect();
                            if !strip.is_empty() {
                                let next = if vk == 0x25 {
                                    (pi + strip.len() - 1) % strip.len()
                                } else {
                                    (pi + 1) % strip.len()
                                };
                                hovered_id = Some(strip[next]);
                                dirty = true;
                            }
                        }
                    }
                    0x26 | 0x28 if !slots.is_empty() => {
                        let cur_idx =
                            hovered_id.and_then(|id| slots.iter().position(|s| s.id == id));
                        let len = slots.len();
                        let next_idx = if vk == 0x26 {
                            cur_idx.map_or(len - 1, |i| (i + len - 1) % len)
                        } else {
                            cur_idx.map_or(0, |i| (i + 1) % len)
                        };
                        hovered_id = Some(slots[next_idx].id);
                        dirty = true;
                    }
                    0x0D | 0x20 if hovered_id.is_some() => {
                        activated_id = hovered_id;
                    }
                    _ => {}
                },
            }
        }

        // Bulletproof outside-click & focus-loss dismissal watchdog.
        if visible {
            // SAFETY: Read-only foreground window check.
            let fg_now = unsafe { GetForegroundWindow() == hwnd };
            if fg_now {
                became_foreground = true;
            } else if became_foreground {
                return Ok(None);
            }
            let mouse_down = any_mouse_button_down();
            if mouse_down
                && !prev_mouse_down
                && pressed_id.is_none()
                && shown_at.elapsed() >= Duration::from_millis(50)
                && !cursor_inside_window(hwnd)
            {
                return Ok(None);
            }
            prev_mouse_down = mouse_down;
        }

        if let Some(id) = activated_id {
            let mut handled_inline = false;
            for item in &mut spec.items {
                if let PopupItem::ToggleRow {
                    id: tid,
                    checked,
                    keep_open: true,
                    ..
                } = item
                    && *tid == id
                {
                    let next = !*checked;
                    if on_live_toggle(id, next) {
                        *checked = next;
                    }
                    handled_inline = true;
                    dirty = true;
                    break;
                }
            }
            if !handled_inline {
                return Ok(Some(id));
            }
        }

        let now = Instant::now();
        let dt = now
            .saturating_duration_since(last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.032);
        last_tick = now;
        let mut animating = false;
        let step_exp = |cur: &mut f32, target: f32, speed: f32, anim: &mut bool| {
            if still || (*cur - target).abs() < 0.004 {
                *cur = target;
            } else {
                let k = 1.0 - (-speed * dt).exp();
                *cur += (target - *cur) * k;
                if (*cur - target).abs() < 0.004 {
                    *cur = target;
                } else {
                    *anim = true;
                }
            }
        };

        let hovered_row = hovered_id.and_then(|id| {
            slots
                .iter()
                .find(|s| s.id == id && s.is_row && s.tone != RowTone::Highlight)
        });
        let was_hidden = pill_vis <= 0.02;
        step_exp(
            &mut pill_vis,
            if hovered_row.is_some() { 1.0 } else { 0.0 },
            24.0,
            &mut animating,
        );
        step_exp(
            &mut pill_press,
            if pressed_id.is_some() { 1.0 } else { 0.0 },
            36.0,
            &mut animating,
        );
        step_exp(
            &mut pill_danger,
            if hovered_row.is_some_and(|s| s.tone == RowTone::Danger) {
                1.0
            } else {
                0.0
            },
            20.0,
            &mut animating,
        );
        if let Some(slot) = hovered_row {
            if was_hidden || still {
                pill_y = slot.rect.y;
                pill_vel = 0.0;
            } else if step_spring(
                &mut pill_y,
                &mut pill_vel,
                slot.rect.y,
                dt,
                340.0,
                25.5,
                0.15,
                false,
            ) {
                animating = true;
            }
        }
        for (tid, t, vel) in &mut toggle_states {
            let target = spec
                .items
                .iter()
                .find_map(|it| match it {
                    PopupItem::ToggleRow { id, checked, .. } if id == tid => {
                        Some(if *checked { 1.0 } else { 0.0 })
                    }
                    _ => None,
                })
                .unwrap_or(0.0);
            if step_spring(t, vel, target, dt, 380.0, 26.0, 0.002, still) {
                animating = true;
            }
        }
        if animating {
            dirty = true;
        }

        if dirty {
            dirty = false;
            let pixel_count = usize::try_from(w)
                .unwrap_or(0)
                .saturating_mul(usize::try_from(h).unwrap_or(0));
            // SAFETY: `bits` backs `w * h` 32-bit pixels allocated by `CreateDIBSection`.
            let dst = unsafe { std::slice::from_raw_parts_mut(bits, pixel_count) };
            let render_anim = RenderAnimState {
                hovered_id,
                pressed: pressed_id.is_some() && pressed_id == hovered_id,
                pill_y,
                pill_vel,
                pill_vis,
                pill_press,
                pill_danger,
                toggle_states: &toggle_states,
            };
            render_popup_premultiplied(
                &mut cv,
                &spec,
                acc,
                &slots,
                &separators,
                u32::try_from(w).unwrap_or(1),
                u32::try_from(h).unwrap_or(1),
                logical_h,
                scale,
                &render_anim,
                dst,
            );
            // Pre-paint Frame 0 BEFORE revealing the window to eliminate any white flash!
            if !visible {
                // SAFETY: Valid HWND.
                unsafe {
                    let _ = ShowWindow(hwnd, 5);
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetActiveWindow(hwnd);
                }
                visible = true;
                shown_at = Instant::now();
                prev_mouse_down = any_mouse_button_down();
            }
            // SAFETY: Valid `CS_OWNDC` window DC and memory DIB DC.
            unsafe {
                let _ = GdiFlush();
                let _ = BitBlt(wnd_dc, 0, 0, w, h, mem_dc, 0, 0, 0x00CC_0020);
            }
        }

        let wait_ms = if animating { 8 } else { 16 };
        // SAFETY: Queue-aware Win32 wait.
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(0, std::ptr::null(), wait_ms, 0x04FF, 4);
        }
    }
    Ok(None)
}

/// Renders a deterministic offscreen preview PNG (e.g. `scale = 2.0`) of a [`PopupSpec`] composited
/// over a softly framed desktop backdrop with exact `8.0 px` `DWMWCP_ROUND` corner masking.
///
/// # Errors
/// Returns [`GlassError`] if font initialization or PNG writing fails.
pub fn render_popup_preview_png(
    path: &Path,
    spec: &PopupSpec,
    scale: f32,
    hovered_id: Option<i32>,
) -> Result<()> {
    let scale = scale.clamp(1.0, 3.0);
    let logical_h = spec.logical_height();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let mw = (spec.width_dip as f32 * scale).round().max(1.0) as u32;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let mh = (logical_h as f32 * scale).round().max(1.0) as u32;
    let (slots, separators) = layout_slots(spec);
    let toggles: Vec<(i32, f32, f32)> = spec
        .items
        .iter()
        .filter_map(|it| match it {
            PopupItem::ToggleRow { id, checked, .. } => {
                Some((*id, if *checked { 1.0 } else { 0.0 }, 0.0))
            }
            _ => None,
        })
        .collect();
    let hovered_row = hovered_id.and_then(|id| {
        slots
            .iter()
            .find(|s| s.id == id && s.is_row && s.tone != RowTone::Highlight)
    });
    let anim = RenderAnimState {
        hovered_id,
        pressed: false,
        pill_y: hovered_row.map_or(52.0, |s| s.rect.y),
        pill_vel: 0.0,
        pill_vis: if hovered_row.is_some() { 1.0 } else { 0.0 },
        pill_press: 0.0,
        pill_danger: if hovered_row.is_some_and(|s| s.tone == RowTone::Danger) {
            1.0
        } else {
            0.0
        },
        toggle_states: &toggles,
    };
    let mut cv = Canvas::new()?;
    let mut premul = vec![0u32; (mw as usize).saturating_mul(mh as usize)];
    render_popup_premultiplied(
        &mut cv,
        spec,
        Accessibility::default(),
        &slots,
        &separators,
        mw,
        mh,
        logical_h,
        scale,
        &anim,
        &mut premul,
    );

    let pad = 32u32;
    let out_w = mw + pad * 2;
    let out_h = mh + pad * 2;
    let [bg, _, _, accent, _, _, _, secondary] = spec.theme.resolved_colors();
    let dark = is_dark(bg);
    let mut out = vec![0u32; (out_w as usize).saturating_mul(out_h as usize)];
    for y in 0..out_h {
        #[allow(clippy::cast_precision_loss)]
        let fy = y as f32 / out_h.max(1) as f32;
        for x in 0..out_w {
            #[allow(clippy::cast_precision_loss)]
            let fx = x as f32 / out_w.max(1) as f32;
            let base = if dark {
                blend(0x0c_1018, 0x18_1c2c, (fx * 0.5 + fy * 0.5).clamp(0.0, 1.0))
            } else {
                blend(0xd8_e4f4, 0xee_f2f8, (fx * 0.5 + fy * 0.5).clamp(0.0, 1.0))
            };
            let glow = (1.0 - (fx - 0.25).hypot(fy - 0.25) * 1.4)
                .clamp(0.0, 1.0)
                .powi(2);
            let col = blend(base, if dark { accent } else { secondary }, glow * 0.22);
            out[(y * out_w + x) as usize] = col | 0xFF00_0000;
        }
    }

    let rad = 8.0 * scale;
    #[allow(clippy::cast_precision_loss)]
    let cx = mw as f32 * 0.5;
    #[allow(clippy::cast_precision_loss)]
    let cy = mh as f32 * 0.5;
    let bx = (cx - rad).max(0.0);
    let by = (cy - rad).max(0.0);
    for y in 0..mh {
        #[allow(clippy::cast_precision_loss)]
        let qy = ((y as f32 + 0.5) - cy).abs() - by;
        for x in 0..mw {
            #[allow(clippy::cast_precision_loss)]
            let qx = ((x as f32 + 0.5) - cx).abs() - bx;
            let sd = if qx > 0.0 && qy > 0.0 {
                qx.hypot(qy) - rad
            } else {
                qx.max(qy) - rad
            };
            let mask = (0.5 - sd).clamp(0.0, 1.0);
            if mask <= 0.001 {
                continue;
            }
            let p = premul[(y * mw + x) as usize];
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let sa = (((p >> 24) & 0xFF) as f32 * mask).round() as u32;
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let sr = (((p >> 16) & 0xFF) as f32 * mask).round() as u32;
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let sg = (((p >> 8) & 0xFF) as f32 * mask).round() as u32;
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let sb = ((p & 0xFF) as f32 * mask).round() as u32;
            let dst_idx = ((y + pad) * out_w + (x + pad)) as usize;
            let d = out[dst_idx];
            let dr = (d >> 16) & 0xFF;
            let dg = (d >> 8) & 0xFF;
            let db = d & 0xFF;
            let inv = 255 - sa;
            let or = (sr + (dr * inv + 127) / 255).min(255);
            let og = (sg + (dg * inv + 127) / 255).min(255);
            let ob = (sb + (db * inv + 127) / 255).min(255);
            out[dst_idx] = 0xFF00_0000 | (or << 16) | (og << 8) | ob;
        }
    }
    write_rgb_png(path, out_w, out_h, &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_style_never_sets_ws_ex_layered_and_drag_off_cancels() {
        assert_eq!(POPUP_EX_STYLE & 0x0008_0000, 0);
        assert_eq!(POPUP_EX_STYLE, 0x0000_0088);

        assert_eq!(resolve_click_target(Some(10), Some(11)), None);
        assert_eq!(resolve_click_target(Some(10), None), None);
        assert_eq!(resolve_click_target(None, Some(10)), None);
        assert_eq!(resolve_click_target(Some(10), Some(10)), Some(10));
    }

    #[test]
    fn popup_layout_and_offscreen_render_succeed_in_dark_and_light() {
        for preset in [0u8, 1u8] {
            let mut theme = Theme::default();
            theme.apply_preset(preset);
            let spec = PopupSpec {
                class_name: "LGW.TestPopup".into(),
                title: "Test Popup".into(),
                heading: "Liquid Glass".into(),
                badge: "Online".into(),
                width_dip: 280,
                theme,
                items: vec![
                    PopupItem::ActionRow {
                        id: 1,
                        label: "Toggle Primary".into(),
                        right_label: Some("-> OFF".into()),
                        icon: PopupIcon::Power,
                        tone: RowTone::Highlight,
                    },
                    PopupItem::PillStrip(vec![
                        PopupPill {
                            id: 2,
                            label: "Off".into(),
                            active: false,
                        },
                        PopupPill {
                            id: 3,
                            label: "On".into(),
                            active: true,
                        },
                        PopupPill {
                            id: 4,
                            label: "Dim".into(),
                            active: false,
                        },
                    ]),
                    PopupItem::Separator,
                    PopupItem::StatusRow {
                        id: 5,
                        label: "Desk Lamp".into(),
                        status_text: "ON".into(),
                        dot_rgb: 0xff_b038,
                        active: true,
                        muted: false,
                    },
                    PopupItem::Separator,
                    PopupItem::ToggleRow {
                        id: 6,
                        label: "Start with Windows".into(),
                        icon: PopupIcon::Bolt,
                        checked: true,
                        keep_open: true,
                    },
                    PopupItem::ActionRow {
                        id: 7,
                        label: "Quit".into(),
                        right_label: None,
                        icon: PopupIcon::Quit,
                        tone: RowTone::Danger,
                    },
                ],
            };
            let h = spec.logical_height();
            let (slots, seps) = layout_slots(&spec);
            assert_eq!(slots.len(), 7);
            let max_y = slots
                .iter()
                .map(|s| s.rect.y + s.rect.h)
                .fold(0.0f32, f32::max);
            assert!(max_y <= f32::from(u16::try_from(h).unwrap_or(u16::MAX)));

            let mut cv = Canvas::new().ok();
            assert!(cv.is_some());
            if let Some(ref mut cv) = cv {
                let mut buf = vec![0u32; (spec.width_dip * h) as usize];
                let toggles = [(6, 1.0f32, 0.0f32)];
                let anim = RenderAnimState {
                    hovered_id: Some(7),
                    pressed: false,
                    pill_y: slots[6].rect.y,
                    pill_vel: 0.0,
                    pill_vis: 1.0,
                    pill_press: 0.0,
                    pill_danger: 1.0,
                    toggle_states: &toggles,
                };
                render_popup_premultiplied(
                    cv,
                    &spec,
                    Accessibility::default(),
                    &slots,
                    &seps,
                    spec.width_dip,
                    h,
                    h,
                    1.0,
                    &anim,
                    &mut buf,
                );
                assert!(buf.iter().any(|&p| (p >> 24) > 200));
            }
        }
    }
}
