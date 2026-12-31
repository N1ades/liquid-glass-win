//! Windows Startup (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`),
//! parent process watch, working-set trim, and local wall-clock utilities.

use crate::error::{GlassError, Result};
use std::env;
use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

const SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_TIMEOUT: u32 = 258;
const HKEY_CURRENT_USER: isize = -2_147_483_647_i32 as isize;
const KEY_READ: u32 = 0x20019;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

type Handle = *mut c_void;

#[repr(C)]
struct SystemTimeWin {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

#[repr(C)]
struct TimeZoneInfo {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: SystemTimeWin,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: SystemTimeWin,
    daylight_bias: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn GetTimeZoneInformation(info: *mut TimeZoneInfo) -> u32;
    fn GetLocalTime(st: *mut SystemTimeWin);
    fn GetCurrentProcess() -> Handle;
    fn SetProcessWorkingSetSize(process: Handle, min: usize, max: usize) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        key: isize,
        subkey: *const u16,
        options: u32,
        access: u32,
        result: *mut isize,
    ) -> i32;
    fn RegCreateKeyExW(
        key: isize,
        subkey: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        access: u32,
        security: *const c_void,
        result: *mut isize,
        disposition: *mut u32,
    ) -> i32;
    fn RegQueryValueExW(
        key: isize,
        name: *const u16,
        reserved: *const u32,
        ty: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: isize,
        name: *const u16,
        reserved: u32,
        ty: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Watches a parent process PID so child UI / menu processes exit cleanly if the daemon terminates.
pub struct ProcessWatch(OwnedHandle);

impl ProcessWatch {
    /// Opens a `SYNCHRONIZE` handle for `pid`.
    ///
    /// # Errors
    /// Returns [`io::Error`] if `OpenProcess` fails (e.g., process already exited).
    pub fn for_pid(pid: u32) -> io::Result<Self> {
        // SAFETY: `OpenProcess` with `SYNCHRONIZE` returns either null or an owned process handle.
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Non-null handle returned by `OpenProcess` is transferred to `OwnedHandle`.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    /// True once the watched parent process has exited.
    #[must_use]
    pub fn exited(&self) -> bool {
        // SAFETY: Valid owned process handle queried with zero timeout.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) != WAIT_TIMEOUT }
    }
}

/// Trims the current process's working set so idle background tray daemons stay around ~4–6 MB RAM.
pub fn trim_working_set() {
    // SAFETY: Standard Windows memory hint (`(SIZE_T)-1, (SIZE_T)-1`).
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Strips Windows extended-length path prefixes (`\\?\` and `\\?\UNC\`) for clean registry entries.
#[must_use]
pub fn strip_win_extended_prefix(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        raw.to_owned()
    }
}

/// Returns the current executable path cleaned of Windows extended prefixes.
#[must_use]
pub fn current_exe_display() -> String {
    env::current_exe()
        .map(|p| strip_win_extended_prefix(&p.to_string_lossy()))
        .unwrap_or_default()
}

/// Returns the local UTC offset in seconds (including active DST bias).
#[must_use]
pub fn local_utc_offset_secs() -> i64 {
    // SAFETY: `TimeZoneInfo` is plain-old-data.
    let mut info: TimeZoneInfo = unsafe { std::mem::zeroed() };
    // SAFETY: Valid out-pointer.
    let mode = unsafe { GetTimeZoneInformation(&raw mut info) };
    let bias_mins = match mode {
        1 => info.bias + info.standard_bias,
        2 => info.bias + info.daylight_bias,
        _ => info.bias,
    };
    -i64::from(bias_mins) * 60
}

/// Formats a Unix epoch timestamp into local `HH:MM:SS` given `offset_secs`.
#[must_use]
pub fn format_local_hms(epoch_secs: u64, offset_secs: i64) -> String {
    #[allow(clippy::cast_possible_wrap)]
    let shifted = (epoch_secs as i64 + offset_secs).rem_euclid(86_400);
    #[allow(clippy::cast_sign_loss)]
    let shifted = shifted as u64;
    let h = shifted / 3600;
    let m = (shifted % 3600) / 60;
    let s = shifted % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Current Unix epoch seconds.
#[must_use]
pub fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Converts Windows `SYSTEMTIME.wDayOfWeek` (`0=Sun, 1=Mon..6=Sat`) to ISO weekday (`1=Mon..7=Sun`).
#[must_use]
pub fn win_dow_to_iso(day_of_week: u16) -> u8 {
    if day_of_week == 0 {
        7
    } else {
        u8::try_from(day_of_week.min(6)).unwrap_or(6)
    }
}

/// Returns local `(hour 0..23, minute 0..59, second 0..59, iso_weekday 1=Mon..7=Sun)`.
#[must_use]
pub fn local_clock_parts() -> (u8, u8, u8, u8) {
    // SAFETY: `SystemTimeWin` is plain-old-data.
    let mut st: SystemTimeWin = unsafe { std::mem::zeroed() };
    // SAFETY: Valid out-pointer.
    unsafe {
        GetLocalTime(&raw mut st);
    }
    (
        u8::try_from(st.hour.min(23)).unwrap_or(0),
        u8::try_from(st.minute.min(59)).unwrap_or(0),
        u8::try_from(st.second.min(59)).unwrap_or(0),
        win_dow_to_iso(st.day_of_week),
    )
}

struct KeyGuard(isize);
impl Drop for KeyGuard {
    fn drop(&mut self) {
        // SAFETY: Registry handle opened by `RegOpenKeyExW` or `RegCreateKeyExW`.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// App-agnostic `HKCU\...\Run` startup registration helper.
#[derive(Clone, Copy, Debug)]
pub struct StartupRegistry<'a> {
    /// Registry value name under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
    pub value_name: &'a str,
    /// Arguments appended after the quoted executable path (e.g. `"--background"`).
    pub args: &'a str,
}

impl<'a> StartupRegistry<'a> {
    /// Creates a startup registry descriptor.
    #[must_use]
    pub const fn new(value_name: &'a str, args: &'a str) -> Self {
        Self { value_name, args }
    }

    /// Computes the exact command line written to the `Run` key for the running executable.
    ///
    /// # Errors
    /// Returns [`GlassError::Io`] if `std::env::current_exe()` fails.
    pub fn expected_command(&self) -> Result<String> {
        let exe = env::current_exe()?;
        let clean = strip_win_extended_prefix(&exe.to_string_lossy());
        if self.args.is_empty() {
            Ok(format!("\"{clean}\""))
        } else {
            Ok(format!("\"{clean}\" {}", self.args))
        }
    }

    /// Reads the currently registered command string (if any).
    #[must_use]
    pub fn registered_command(&self) -> Option<String> {
        let subkey = wide(RUN_SUBKEY);
        let mut hkey: isize = 0;
        // SAFETY: Valid NUL-terminated UTF-16 subkey and out-pointer.
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_READ,
                &raw mut hkey,
            )
        };
        if rc != 0 {
            return None;
        }
        let _guard = KeyGuard(hkey);
        let name = wide(self.value_name);
        let mut ty = 0u32;
        let mut len = 0u32;
        // SAFETY: Query required buffer size.
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null(),
                &raw mut ty,
                std::ptr::null_mut(),
                &raw mut len,
            )
        };
        if rc != 0 || ty != REG_SZ || len < 2 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        // SAFETY: `buf` has exact byte capacity `len`.
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null(),
                &raw mut ty,
                buf.as_mut_ptr(),
                &raw mut len,
            )
        };
        if rc != 0 || ty != REG_SZ {
            return None;
        }
        let used = (len as usize).min(buf.len());
        let u16s: Vec<u16> = buf[..used]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        Some(String::from_utf16_lossy(&u16s))
    }

    /// Returns `true` if the current executable is registered to start with Windows.
    ///
    /// # Errors
    /// Returns [`GlassError`] if the current executable path cannot be queried.
    pub fn status(&self) -> Result<bool> {
        let Some(current) = self.registered_command() else {
            return Ok(false);
        };
        let expected = self.expected_command()?;
        Ok(current.eq_ignore_ascii_case(&expected))
    }

    /// Registers the current executable under `HKCU\...\Run`.
    ///
    /// # Errors
    /// Returns [`GlassError::Platform`] if registry creation/write fails.
    pub fn register(&self) -> Result<()> {
        let subkey = wide(RUN_SUBKEY);
        let mut hkey: isize = 0;
        let mut disp = 0u32;
        // SAFETY: Valid NUL-terminated UTF-16 subkey and out-pointers.
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &raw mut hkey,
                &raw mut disp,
            )
        };
        if rc != 0 {
            return Err(GlassError::platform(format!(
                "RegCreateKeyExW failed ({rc})"
            )));
        }
        let _guard = KeyGuard(hkey);
        let name = wide(self.value_name);
        let cmd = wide(&self.expected_command()?);
        let bytes: Vec<u8> = cmd.iter().flat_map(|w| w.to_le_bytes()).collect();
        let byte_len = u32::try_from(bytes.len())
            .map_err(|_| GlassError::invalid_state("Command too long"))?;
        // SAFETY: Open key handle, NUL-terminated value name and UTF-16 string payload.
        let rc =
            unsafe { RegSetValueExW(hkey, name.as_ptr(), 0, REG_SZ, bytes.as_ptr(), byte_len) };
        if rc != 0 {
            return Err(GlassError::platform(format!(
                "RegSetValueExW failed ({rc})"
            )));
        }
        Ok(())
    }

    /// Removes the startup registration under `HKCU\...\Run`.
    ///
    /// # Errors
    /// Returns [`GlassError::Platform`] if registry deletion fails for reasons other than missing value.
    pub fn unregister(&self) -> Result<()> {
        let subkey = wide(RUN_SUBKEY);
        let mut hkey: isize = 0;
        // SAFETY: Valid NUL-terminated UTF-16 subkey and out-pointer.
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &raw mut hkey,
            )
        };
        if rc == 2 {
            return Ok(());
        }
        if rc != 0 {
            return Err(GlassError::platform(format!("RegOpenKeyExW failed ({rc})")));
        }
        let _guard = KeyGuard(hkey);
        let name = wide(self.value_name);
        // SAFETY: Open key handle and NUL-terminated value name.
        let rc = unsafe { RegDeleteValueW(hkey, name.as_ptr()) };
        if rc != 0 && rc != 2 {
            return Err(GlassError::platform(format!(
                "RegDeleteValueW failed ({rc})"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_prefix_stripping_and_time_formatting() {
        assert_eq!(
            strip_win_extended_prefix(r"\\?\C:\Programs\App\app.exe"),
            r"C:\Programs\App\app.exe"
        );
        assert_eq!(
            strip_win_extended_prefix(r"\\?\UNC\server\share\app.exe"),
            r"\\server\share\app.exe"
        );
        assert_eq!(format_local_hms(0, 0), "00:00:00");
        assert_eq!(format_local_hms(0, 3 * 3600), "03:00:00");
        assert_eq!(format_local_hms(60, -3600), "23:01:00");
        assert_eq!(format_local_hms(86_399, 2), "00:00:01");
        assert_eq!(win_dow_to_iso(0), 7);
        assert_eq!(win_dow_to_iso(1), 1);
        assert_eq!(win_dow_to_iso(6), 6);
    }
}
