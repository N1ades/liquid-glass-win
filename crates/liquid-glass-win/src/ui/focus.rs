//! Keyboard focus navigation, modal/popover Tab trap, slider/HSV arrow nudges,
//! and pointer click-integrity verification.

use crate::canvas::{Canvas, Rect};
use crate::theme::Paint;
use crate::window::{InputState, Key};

/// Manages keyboard Tab focus, visible WCAG focus rings, Enter/Space activation,
/// and Arrow/Home/End nudges for sliders and 2D color pads.
#[derive(Clone, Debug, Default)]
pub struct FocusManager {
    targets: Vec<Rect>,
    current: Option<Rect>,
    by_keyboard: bool,
    activate_pending: bool,
    tab_delta: i8,
    slider_dx: i8,
    slider_dy: i8,
    slider_endpoint: Option<bool>,
}

impl FocusManager {
    /// Creates an empty focus manager.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Processes a keyboard command for focus navigation / activation when not inside a text input.
    /// Returns `true` if the key was consumed by focus navigation.
    pub fn on_key(&mut self, key: Key, editing_text: bool) -> bool {
        if editing_text {
            return false;
        }
        match key {
            Key::Tab => {
                self.tab_delta = 1;
                self.by_keyboard = true;
                true
            }
            Key::BackTab => {
                self.tab_delta = -1;
                self.by_keyboard = true;
                true
            }
            Key::Enter | Key::Space if self.by_keyboard && self.current.is_some() => {
                self.activate_pending = true;
                true
            }
            Key::Left if self.by_keyboard && self.current.is_some() => {
                self.slider_dx = -1;
                true
            }
            Key::Right if self.by_keyboard && self.current.is_some() => {
                self.slider_dx = 1;
                true
            }
            Key::Up if self.by_keyboard && self.current.is_some() => {
                self.slider_dy = 1;
                true
            }
            Key::Down if self.by_keyboard && self.current.is_some() => {
                self.slider_dy = -1;
                true
            }
            Key::Home if self.by_keyboard && self.current.is_some() => {
                self.slider_endpoint = Some(false);
                true
            }
            Key::End if self.by_keyboard && self.current.is_some() => {
                self.slider_endpoint = Some(true);
                true
            }
            _ => false,
        }
    }

    /// Clears pending activation/nudges on window blur while preserving current focus ring if needed.
    pub fn blur(&mut self) {
        self.activate_pending = false;
        self.tab_delta = 0;
        self.slider_dx = 0;
        self.slider_dy = 0;
        self.slider_endpoint = None;
    }

    /// Resets focus completely (e.g. when changing pages or opening/closing a modal).
    pub fn clear(&mut self) {
        self.blur();
        self.current = None;
        self.targets.clear();
        self.by_keyboard = false;
    }

    /// True if keyboard focus is currently active.
    #[must_use]
    pub const fn is_keyboard_mode(&self) -> bool {
        self.by_keyboard
    }

    /// True if `r` is the currently keyboard-focused control.
    #[must_use]
    pub fn is_focused(&self, r: Rect) -> bool {
        self.by_keyboard && self.current == Some(r)
    }

    /// Consumes a pending horizontal Arrow nudge (`-1` or `+1`) if `r` currently has keyboard focus.
    pub fn take_slider_x(&mut self, r: Rect) -> i8 {
        if self.is_focused(r) {
            std::mem::take(&mut self.slider_dx)
        } else {
            0
        }
    }

    /// Consumes pending `(dx, dy)` Arrow nudges if `r` currently has keyboard focus (for 2D HSV pads).
    pub fn take_slider_xy(&mut self, r: Rect) -> (i8, i8) {
        if self.is_focused(r) {
            (
                std::mem::take(&mut self.slider_dx),
                std::mem::take(&mut self.slider_dy),
            )
        } else {
            (0, 0)
        }
    }

    /// Consumes a pending `Home` (`Some(false)`) or `End` (`Some(true)`) jump if `r` is focused.
    pub fn take_slider_endpoint(&mut self, r: Rect) -> Option<bool> {
        if self.is_focused(r) {
            self.slider_endpoint.take()
        } else {
            None
        }
    }

    /// Applies Tab traversal and synthesizes a clean centered click on `Enter`/`Space` activation.
    #[must_use]
    pub fn prepare_input(&mut self, mut inp: InputState) -> InputState {
        if inp.pressed {
            self.by_keyboard = false;
            self.current = self
                .targets
                .iter()
                .rev()
                .find(|r| r.contains(inp.mx, inp.my))
                .copied();
        }
        if self.tab_delta != 0 && !self.targets.is_empty() {
            let count = self.targets.len();
            let index = self.targets.iter().position(|r| Some(*r) == self.current);
            let next = if self.tab_delta > 0 {
                index.map_or(0, |i| (i + 1) % count)
            } else {
                index.map_or(count - 1, |i| (i + count - 1) % count)
            };
            self.current = self.targets.get(next).copied();
            self.by_keyboard = true;
        }
        self.tab_delta = 0;

        if std::mem::take(&mut self.activate_pending)
            && self.by_keyboard
            && let Some(r) = self.current
        {
            let cx = r.x + r.w * 0.5;
            let cy = r.y + r.h * 0.5;
            inp.mx = cx;
            inp.my = cy;
            inp.press_x = cx;
            inp.press_y = cy;
            inp.clicked = true;
            inp.pressed = false;
            inp.down = false;
        }
        inp
    }

    /// Traps keyboard focus strictly inside the controls registered after this call (call right
    /// before drawing the topmost modal sheet or floating popover).
    pub fn trap_controls(cv: &mut Canvas) {
        cv.controls.clear();
    }

    /// Captures the frame's registered controls (`cv.controls`) and draws a crisp high-contrast
    /// keyboard focus ring when keyboard navigation is active.
    pub fn finish(&mut self, cv: &mut Canvas, p: Paint, route_changed: bool) {
        self.slider_dx = 0;
        self.slider_dy = 0;
        self.slider_endpoint = None;
        if route_changed {
            self.clear();
            cv.controls.clear();
            return;
        }
        self.targets.clear();
        self.targets.extend_from_slice(&cv.controls);
        if let Some(r) = self.current {
            if !self.targets.contains(&r) {
                self.current = None;
            } else if self.by_keyboard {
                let rad = (r.h.min(34.0) * 0.45 + 2.0).min(18.0);
                cv.ring_alpha(r.inflate(2.0), rad, 2.0, p.accent_ui(), 255);
                cv.ring_alpha(r.inflate(3.5), rad + 1.5, 1.0, p.fg, 180);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn tab_cycles_and_enter_synthesizes_centered_click_inside_focused_rect() {
        let mut fm = FocusManager::new();
        let r1 = Rect::new(20.0, 20.0, 120.0, 34.0);
        let r2 = Rect::new(160.0, 20.0, 120.0, 34.0);
        fm.targets = vec![r1, r2];

        let idle = InputState {
            mx: -10.0,
            my: -10.0,
            press_x: -10.0,
            press_y: -10.0,
            pressed: false,
            down: false,
            clicked: false,
            right_clicked: false,
            wheel: 0.0,
            ctrl: false,
            shift: false,
            now: Instant::now(),
        };

        assert!(fm.on_key(Key::Tab, false));
        let _ = fm.prepare_input(idle);
        assert!(fm.is_focused(r1));

        assert!(fm.on_key(Key::Tab, false));
        let _ = fm.prepare_input(idle);
        assert!(fm.is_focused(r2));

        assert!(fm.on_key(Key::Enter, false));
        let act = fm.prepare_input(idle);
        assert!(act.clicked_in(r2));
        assert!(!act.clicked_in(r1));

        // BackTab wraps back to r1
        assert!(fm.on_key(Key::BackTab, false));
        let _ = fm.prepare_input(idle);
        assert!(fm.is_focused(r1));
    }
}
