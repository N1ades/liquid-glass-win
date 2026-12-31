//! On-demand child UI / popup process supervisor (`--window-child` / `--menu-child`).
//!
//! Ensures background tray daemons keep minimal RAM (`~4–6 MB`) when closed, grants foreground
//! focus cleanly (`AllowSetForegroundWindow`), respects a 3-second startup grace window so rapid
//! double-clicks never kill a still-initializing window, and cleans up pipes/processes on `Drop`.

use std::io;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type H = isize;

#[link(name = "user32")]
unsafe extern "system" {
    fn FindWindowExW(parent: H, after: H, class: *const u16, title: *const u16) -> H;
    fn GetWindowThreadProcessId(hwnd: H, pid: *mut u32) -> u32;
    fn PostMessageW(hwnd: H, msg: u32, w: usize, l: isize) -> i32;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn SetForegroundWindow(hwnd: H) -> i32;
    fn BringWindowToTop(hwnd: H) -> i32;
    fn SetWindowPos(hwnd: H, after: H, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn ShowWindow(hwnd: H, how: i32) -> i32;
    fn ShowWindowAsync(hwnd: H, how: i32) -> i32;
    fn IsIconic(hwnd: H) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Returns `true` when a recently spawned child process has not created its window yet and is
/// still within its 3-second startup grace period.
#[must_use]
pub fn should_wait_for_starting_child(has_hwnd: bool, exited: bool, elapsed: Duration) -> bool {
    !has_hwnd && !exited && elapsed < Duration::from_secs(3)
}

/// Supervised child UI or tray menu process communicating over piped stdin/stdout.
pub struct UiChild {
    process: Child,
    title: String,
    spawned_at: Instant,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl UiChild {
    /// Spawns the current executable with `arg` (e.g. `"--window-child"` or `"--menu-child"`),
    /// runs `serve(stdout, stdin)` on a full-stack worker thread, and posts `done_msg` with the
    /// child PID to `notify_hwnd` when `serve` finishes.
    ///
    /// # Errors
    /// Returns [`io::Error`] if spawning the child process or worker thread fails.
    pub fn launch(
        arg: &str,
        title: impl Into<String>,
        notify_hwnd: isize,
        done_msg: u32,
        serve: impl FnOnce(ChildStdout, ChildStdin) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let mut process = Command::new(std::env::current_exe()?)
            .arg(arg)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let pid = process.id();
        // SAFETY: Standard Win32 foreground permission grant to our newly spawned child PID.
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
        }
        let input = process
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Child stdout pipe unavailable"))?;
        let output = process
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Child stdin pipe unavailable"))?;
        // Use Rust's default worker thread stack size so deep JSON/theme/UI IPC handlers never overflow.
        let worker = thread::Builder::new()
            .name("lgw-tray-child".into())
            .spawn(move || {
                let result = serve(input, output);
                if notify_hwnd != 0 {
                    // SAFETY: `PostMessageW` safely posts a completion notification to the tray window.
                    unsafe {
                        let _ = PostMessageW(notify_hwnd, done_msg, pid as usize, 0);
                    }
                }
                result
            })?;
        Ok(Self {
            process,
            title: title.into(),
            spawned_at: Instant::now(),
            worker: Some(worker),
        })
    }

    /// Child process ID.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    /// Finds the top-level window owned by this child process matching `self.title`.
    #[must_use]
    pub fn window(&self) -> Option<isize> {
        let title = wide(&self.title);
        let mut hwnd = 0;
        loop {
            // SAFETY: Enumerating top-level windows with a NUL-terminated UTF-16 title.
            hwnd = unsafe { FindWindowExW(0, hwnd, std::ptr::null(), title.as_ptr()) };
            if hwnd == 0 {
                return None;
            }
            let mut pid = 0u32;
            // SAFETY: Valid HWND and out-pointer.
            unsafe {
                let _ = GetWindowThreadProcessId(hwnd, &raw mut pid);
            }
            if pid == self.process.id() {
                return Some(hwnd);
            }
        }
    }

    /// Restores and brings an existing child window to the foreground. Returns `true` if found.
    #[must_use]
    pub fn focus_existing(&self, tray_hwnd: isize) -> bool {
        let Some(hwnd) = self.window() else {
            return false;
        };
        let pid = self.process.id();
        // SAFETY: Standard Win32 restore + foreground activation sequence.
        unsafe {
            if tray_hwnd != 0 {
                let _ = SetForegroundWindow(tray_hwnd);
            }
            let _ = AllowSetForegroundWindow(pid);
            if IsIconic(hwnd) != 0 {
                let _ = ShowWindow(hwnd, 9);
                let _ = ShowWindowAsync(hwnd, 9);
            } else {
                let _ = ShowWindow(hwnd, 5);
            }
            let _ = SetWindowPos(hwnd, -1, 0, 0, 0, 0, 0x0043);
            let _ = SetWindowPos(hwnd, -2, 0, 0, 0, 0, 0x0043);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
        true
    }

    /// True if the child process is still initializing within its 3-second startup grace period.
    #[must_use]
    pub fn is_starting_grace(&mut self) -> bool {
        let has_hwnd = self.window().is_some();
        let exited = self.is_exited();
        should_wait_for_starting_child(has_hwnd, exited, self.spawned_at.elapsed())
    }

    /// True once either the IPC worker thread or the OS child process has exited.
    pub fn is_exited(&mut self) -> bool {
        self.worker.as_ref().is_some_and(JoinHandle::is_finished)
            || self.process.try_wait().ok().flatten().is_some()
    }

    /// True if a Win32 message matches this child's completion message or the process already exited.
    pub fn finished(&mut self, msg_code: u32, msg_w: usize, done_msg: u32) -> bool {
        (msg_code == done_msg && msg_w == self.process.id() as usize) || self.is_exited()
    }

    /// Joins the IPC worker thread and reaps the child exit status.
    ///
    /// # Errors
    /// Returns [`io::Error`] if the worker panicked, returned an I/O error, or `wait()` fails.
    pub fn finish(mut self) -> io::Result<ExitStatus> {
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| io::Error::other("Tray child UI worker stopped unexpectedly"))??;
        }
        self.process.wait()
    }
}

impl Drop for UiChild {
    fn drop(&mut self) {
        if self.process.try_wait().ok().flatten().is_none() {
            if let Some(hwnd) = self.window() {
                // SAFETY: Valid child HWND; request clean close (`WM_CLOSE = 0x0010`).
                unsafe {
                    let _ = PostMessageW(hwnd, 0x0010, 0, 0);
                }
                for _ in 0..20 {
                    if self.process.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            }
            if self.process.try_wait().ok().flatten().is_none() {
                let _ = self.process.kill();
            }
            let _ = self.process.wait();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_grace_prevents_double_click_respawn_race() {
        assert!(should_wait_for_starting_child(
            false,
            false,
            Duration::from_millis(250)
        ));
        assert!(!should_wait_for_starting_child(
            true,
            false,
            Duration::from_millis(250)
        ));
        assert!(!should_wait_for_starting_child(
            false,
            true,
            Duration::from_millis(250)
        ));
        assert!(!should_wait_for_starting_child(
            false,
            false,
            Duration::from_secs(4)
        ));
    }
}
