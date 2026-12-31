//! Windows system tray primitives: single-instance mutex, `NOTIFYICON_VERSION` v3 routing,
//! multi-state dynamic icons, `TaskbarCreated` recovery, cursor-monitor `HiDPI` popup placement,
//! `Shell_NotifyIconGetRect` keyboard anchoring, framed child IPC, and startup registration.

pub mod child;
pub mod pipe;
pub mod startup;

pub use child::{UiChild, should_wait_for_starting_child};
pub use pipe::{MAX_IPC_FRAME, read_frame, read_u32_words, write_frame, write_u32_words};
pub use startup::{
    ProcessWatch, StartupRegistry, current_exe_display, format_local_hms, local_clock_parts,
    local_utc_offset_secs, now_unix_secs, strip_win_extended_prefix, trim_working_set,
    win_dow_to_iso,
};

use std::io;
use std::mem::zeroed;
use std::thread;
use std::time::Duration;

type H = isize;

const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct NotifyIconDataW {
    size: u32,
    window: H,
    id: u32,
    flags: u32,
    callback: u32,
    icon: H,
    tip: [u16; 128],
    state: u32,
    mask: u32,
    info: [u16; 256],
    version: u32,
    title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon: H,
}

#[repr(C)]
struct NotifyIconIdentifier {
    size: u32,
    hwnd: H,
    id: u32,
    guid: [u32; 4],
}

#[repr(C)]
struct MonitorInfo {
    size: u32,
    bounds: [i32; 4],
    work: [i32; 4],
    flags: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> H;
    fn GetCurrentThreadId() -> u32;
    fn CreateMutexW(attributes: usize, owner: i32, name: *const u16) -> H;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmDisableIME(tid: u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn FindWindowW(class: *const u16, title: *const u16) -> H;
    fn GetWindowThreadProcessId(hwnd: H, pid: *mut u32) -> u32;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn PostMessageW(hwnd: H, msg: u32, w: usize, l: isize) -> i32;
    fn LoadImageW(instance: H, name: *const u16, ty: u32, cx: i32, cy: i32, flags: u32) -> H;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn MonitorFromPoint(point: Point, flags: u32) -> H;
    fn GetMonitorInfoW(monitor: H, info: *mut std::ffi::c_void) -> i32;
    fn GetDpiForWindow(hwnd: H) -> u32;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn RegisterSuspendResumeNotification(recipient: H, flags: u32) -> H;
    fn UnregisterSuspendResumeNotification(handle: H) -> i32;
}

#[link(name = "shcore")]
unsafe extern "system" {
    fn GetDpiForMonitor(hmonitor: H, dpi_type: u32, dpi_x: *mut u32, dpi_y: *mut u32) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(action: u32, data: *const NotifyIconDataW) -> i32;
    fn Shell_NotifyIconGetRect(
        identifier: *const NotifyIconIdentifier,
        icon_location: *mut [i32; 4],
    ) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Disables IME on the tray message thread to avoid unnecessary `imm32`/TSF DLL overhead.
pub fn disable_ime_for_current_thread() {
    // SAFETY: Pure thread-local Win32 opt-out.
    unsafe {
        let _ = ImmDisableIME(GetCurrentThreadId());
    }
}

/// Registers the `"TaskbarCreated"` message broadcast by Explorer after a shell restart.
#[must_use]
pub fn register_taskbar_created_message() -> u32 {
    let name = wide("TaskbarCreated");
    // SAFETY: Valid NUL-terminated UTF-16 message name.
    unsafe { RegisterWindowMessageW(name.as_ptr()) }
}

/// RAII Windows single-instance named mutex guard.
pub struct SingleInstanceMutex(H);

/// Result of attempting to acquire a single-instance mutex.
pub enum SingleInstanceLock {
    /// This process is the primary instance and owns the mutex until dropped.
    Acquired(SingleInstanceMutex),
    /// Another instance is already running.
    AlreadyRunning,
}

impl SingleInstanceMutex {
    /// Acquires `name` (e.g. `"Local\\Nyades.QuotaWatch"`).
    ///
    /// # Errors
    /// Returns [`io::Error`] if `CreateMutexW` fails.
    pub fn acquire(name: &str) -> io::Result<SingleInstanceLock> {
        let wname = wide(name);
        // SAFETY: Valid NUL-terminated UTF-16 mutex name.
        let handle = unsafe { CreateMutexW(0, 0, wname.as_ptr()) };
        if handle == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Read-only error query immediately after `CreateMutexW`.
        let exists = unsafe { GetLastError() } == 183;
        if exists {
            // SAFETY: Close duplicate handle before returning `AlreadyRunning`.
            unsafe {
                let _ = CloseHandle(handle as *mut std::ffi::c_void);
            }
            Ok(SingleInstanceLock::AlreadyRunning)
        } else {
            Ok(SingleInstanceLock::Acquired(Self(handle)))
        }
    }
}

impl Drop for SingleInstanceMutex {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: Owned handle from `CreateMutexW`.
            unsafe {
                let _ = CloseHandle(self.0 as *mut std::ffi::c_void);
            }
            self.0 = 0;
        }
    }
}

/// Signals an existing tray daemon window (`class_name`) by granting foreground rights and posting `msg`.
/// Retries briefly up to 1 second in case the primary instance is still creating its hidden window.
#[must_use]
pub fn signal_existing_instance(class_name: &str, msg: u32) -> bool {
    let class = wide(class_name);
    for _ in 0..50 {
        // SAFETY: Valid NUL-terminated UTF-16 class name.
        let other = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if other != 0 {
            let mut pid = 0u32;
            // SAFETY: Valid HWND and out-pointer.
            unsafe {
                let _ = GetWindowThreadProcessId(other, &raw mut pid);
                if pid != 0 {
                    let _ = AllowSetForegroundWindow(pid);
                }
                let _ = PostMessageW(other, msg, 0, 0);
            }
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Loads a shared small tray icon (`SM_CXSMICON × SM_CYSMICON`) from embedded Win32 resource `id`.
#[must_use]
pub fn load_tray_icon_resource(resource_id: u16) -> isize {
    // SAFETY: Standard Win32 `LoadImageW(IMAGE_ICON, LR_SHARED)`.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let cx = GetSystemMetrics(SM_CXSMICON).max(16);
        let cy = GetSystemMetrics(SM_CYSMICON).max(16);
        LoadImageW(
            inst,
            std::ptr::dangling::<u16>().with_addr(usize::from(resource_id)),
            1,
            cx,
            cy,
            0x8000,
        )
    }
}

/// Adds (`action = 0`), modifies (`action = 1`), or deletes (`action = 2`) a `NOTIFYICON_VERSION` v3 tray icon.
pub fn notify_icon_command(
    hwnd: isize,
    icon_id: u32,
    callback_msg: u32,
    icon_handle: isize,
    action: u32,
    tooltip: &str,
) -> bool {
    // SAFETY: `NotifyIconDataW` is plain-old-data.
    let mut n: NotifyIconDataW = unsafe { zeroed() };
    n.size = u32::try_from(size_of::<NotifyIconDataW>()).unwrap_or(0);
    n.window = hwnd;
    n.id = icon_id;
    n.icon = icon_handle;
    n.callback = callback_msg;
    n.flags = if action == 0 { 7 } else { 6 };
    for (out, ch) in n.tip.iter_mut().take(127).zip(tooltip.encode_utf16()) {
        *out = ch;
    }
    // SAFETY: `n` has valid `cbSize` and NUL-terminated `tip`.
    let ok = unsafe { Shell_NotifyIconW(action, &raw const n) != 0 };
    if ok && action == 0 {
        n.version = 3; // NOTIFYICON_VERSION (enables NIN_KEYSELECT & WM_CONTEXTMENU)
        // SAFETY: `NIM_SETVERSION = 4` on the just-added icon.
        unsafe {
            let _ = Shell_NotifyIconW(4, &raw const n);
        }
    }
    ok
}

/// Normalized event produced by a `NOTIFYICON_VERSION` (v3) tray icon callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEventRoute {
    None,
    LeftClick,
    SuppressedLeftClick,
    DoubleClick,
    KeySelect,
    MiddleClick,
    ContextMenu,
}

/// Routes a `NOTIFYICON_VERSION` v3 tray callback code cleanly:
/// - Ignores `NIN_SELECT (0x0400)` so custom left-click actions are never hijacked.
/// - Ignores `WM_RBUTTONUP (0x0205)` because Windows immediately follows with `WM_CONTEXTMENU (0x007B)`.
/// - Preserves `NIN_KEYSELECT (0x0401)` for keyboard Enter/Space activation on the tray icon.
#[must_use]
pub const fn route_notify_v3(code: u32, suppress_lbuttonup: bool) -> TrayEventRoute {
    match code & 0xFFFF {
        0x0202 => {
            if suppress_lbuttonup {
                TrayEventRoute::SuppressedLeftClick
            } else {
                TrayEventRoute::LeftClick
            }
        }
        0x0203 => TrayEventRoute::DoubleClick,
        0x0401 => TrayEventRoute::KeySelect,
        0x0208 => TrayEventRoute::MiddleClick,
        0x007B => TrayEventRoute::ContextMenu,
        _ => TrayEventRoute::None,
    }
}

/// Resolved physical placement and DPI for a tray popup window on the cursor/icon monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopupPlacement {
    pub x: i32,
    pub y: i32,
    pub dpi: u32,
    pub scale: f32,
    pub work_height: i32,
}

/// Safely clamps a tray popup rectangle inside `work = [left, top, right, bottom]` without ever
/// panicking when the popup is taller or wider than the monitor work area (e.g., 1080p @ 200% DPI).
#[must_use]
pub fn clamp_popup_position(
    anchor: [i32; 2],
    size: [i32; 2],
    pad: i32,
    work: [i32; 4],
) -> [i32; 2] {
    let [l, t, r, b] = work;
    let [w, h] = size;
    let pad = pad.max(0);
    let x_min = l.saturating_add(pad);
    let x_max = r.saturating_sub(w).saturating_sub(pad);
    let x = if x_min <= x_max {
        anchor[0].saturating_sub(w / 2).clamp(x_min, x_max)
    } else {
        l
    };
    let y_min = t.saturating_add(pad);
    let y_max = b.saturating_sub(h).saturating_sub(pad);
    let y = if y_min <= y_max {
        anchor[1]
            .saturating_sub(h)
            .saturating_sub(pad)
            .clamp(y_min, y_max)
    } else {
        t
    };
    [x, y]
}

/// Resolves multi-monitor cursor DPI, keyboard-invoked `Shell_NotifyIconGetRect` anchoring, and
/// clamped physical screen coordinates for a tray popup window.
#[must_use]
pub fn resolve_tray_popup_placement(
    tray_hwnd: isize,
    icon_id: u32,
    logical_w: u32,
    logical_h: u32,
    pad_dip: f32,
) -> PopupPlacement {
    let mut cursor = Point::default();
    // SAFETY: Read-only cursor query.
    unsafe {
        let _ = GetCursorPos(&raw mut cursor);
    }

    // If invoked via keyboard (Shift+F10 / Menu key) while mouse is far away, anchor to tray icon.
    let ident = NotifyIconIdentifier {
        size: u32::try_from(size_of::<NotifyIconIdentifier>()).unwrap_or(0),
        hwnd: tray_hwnd,
        id: icon_id,
        guid: [0; 4],
    };
    let mut icon_rc = [0i32; 4];
    // SAFETY: `ident` has valid `cbSize` and `icon_rc` is a 4-i32 `RECT`.
    if unsafe { Shell_NotifyIconGetRect(&raw const ident, &raw mut icon_rc) } == 0
        && icon_rc[2] > icon_rc[0]
        && icon_rc[3] > icon_rc[1]
    {
        let near_icon = cursor.x >= icon_rc[0] - 48
            && cursor.x <= icon_rc[2] + 48
            && cursor.y >= icon_rc[1] - 48
            && cursor.y <= icon_rc[3] + 48;
        if !near_icon {
            cursor = Point {
                x: i32::midpoint(icon_rc[0], icon_rc[2]),
                y: icon_rc[1],
            };
        }
    }

    // Query DPI from the CURSOR/ICON monitor (never from the hidden tray HWND, which always
    // stays pinned to primary monitor DPI!).
    // SAFETY: Pure monitor query.
    let hmon = unsafe { MonitorFromPoint(cursor, 2) };
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    // SAFETY: Valid `HMONITOR` and out-pointers.
    let dpi = if hmon != 0
        && unsafe { GetDpiForMonitor(hmon, 0, &raw mut dpi_x, &raw mut dpi_y) } == 0
        && dpi_x >= 48
    {
        dpi_x
    } else {
        // SAFETY: Fallback to tray window DPI.
        unsafe { GetDpiForWindow(tray_hwnd) }.max(96)
    };
    #[allow(clippy::cast_precision_loss)]
    let scale = dpi.clamp(48, 384) as f32 / 96.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let width = (logical_w as f32 * scale).round() as i32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let height = (logical_h as f32 * scale).round() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let pad = (pad_dip * scale).round() as i32;

    // SAFETY: `MonitorInfo` is plain-old-data.
    let mut monitor: MonitorInfo = unsafe { zeroed() };
    monitor.size = u32::try_from(size_of::<MonitorInfo>()).unwrap_or(40);
    // SAFETY: `monitor` has valid `cbSize`.
    let (pos, work_height) = if hmon != 0
        && unsafe { GetMonitorInfoW(hmon, (&raw mut monitor).cast()) } != 0
    {
        let pos = clamp_popup_position([cursor.x, cursor.y], [width, height], pad, monitor.work);
        (pos, monitor.work[3].saturating_sub(monitor.work[1]))
    } else {
        ([cursor.x, cursor.y], 1040)
    };

    PopupPlacement {
        x: pos[0],
        y: pos[1],
        dpi,
        scale,
        work_height,
    }
}

/// RAII Modern Standby (S0ix) & sleep/resume notification registration for a window handle.
pub struct SuspendResumeGuard(H);

impl SuspendResumeGuard {
    /// Registers `hwnd` to receive `WM_POWERBROADCAST` notifications (including Modern Standby).
    #[must_use]
    pub fn register(hwnd: isize) -> Self {
        // SAFETY: `DEVICE_NOTIFY_WINDOW_HANDLE = 0`.
        let handle = unsafe { RegisterSuspendResumeNotification(hwnd, 0) };
        Self(handle)
    }
}

impl Drop for SuspendResumeGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: Valid handle from `RegisterSuspendResumeNotification`.
            unsafe {
                let _ = UnregisterSuspendResumeNotification(self.0);
            }
            self.0 = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_notify_v3_handles_rbutton_contextmenu_and_nin_select_correctly() {
        assert_eq!(route_notify_v3(0x0202, false), TrayEventRoute::LeftClick);
        assert_eq!(
            route_notify_v3(0x0202, true),
            TrayEventRoute::SuppressedLeftClick
        );
        assert_eq!(route_notify_v3(0x0203, false), TrayEventRoute::DoubleClick);
        assert_eq!(route_notify_v3(0x0400, false), TrayEventRoute::None); // NIN_SELECT ignored
        assert_eq!(route_notify_v3(0x0401, false), TrayEventRoute::KeySelect); // keyboard works
        assert_eq!(route_notify_v3(0x0205, false), TrayEventRoute::None); // WM_RBUTTONUP ignored
        assert_eq!(route_notify_v3(0x007B, false), TrayEventRoute::ContextMenu); // opens once
        assert_eq!(route_notify_v3(0x0208, false), TrayEventRoute::MiddleClick);
    }

    #[test]
    fn clamp_popup_position_handles_200pct_dpi_and_negative_monitors() {
        let pos = clamp_popup_position([1850, 1030], [656, 1032], 16, [0, 0, 1920, 1040]);
        assert_eq!(pos[1], 0);
        assert!(pos[0] >= 16 && pos[0] + 656 <= 1920 - 16);

        let neg = clamp_popup_position([-200, 900], [328, 392], 8, [-1920, 0, 0, 1040]);
        assert!(neg[0] >= -1912 && neg[0] + 328 <= -8);
        assert!(neg[1] >= 8 && neg[1] + 392 <= 1032);

        assert_eq!(
            clamp_popup_position([100, 100], [5000, 5000], 16, [10, 20, 800, 600]),
            [10, 20]
        );
    }
}
