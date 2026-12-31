//! Drag-region geometry, left-handed primary button detection, and titlebar clamping helpers
//! shared by the zero-lag `DwmFlush` `VBlank` atomic drag loop.

use crate::canvas::Rect;

/// Frameless window `WM_NCHITTEST` caption geometry in logical DIPs.
#[derive(Clone, Debug)]
pub struct DragRegion {
    /// Current logical-to-physical scale factor.
    pub scale: f32,
    /// User UI scale percentage (`75..=150`).
    pub ui_scale_pct: u16,
    /// Draggable header bar height in logical DIPs from the top of the window.
    pub header_h: f32,
    /// Interactive rects inside the header bar that stay `HTCLIENT` (buttons, tabs, pills).
    pub exclusions: Vec<Rect>,
    /// Optional open modal rect that stays `HTCLIENT` so dragging the modal moves the sheet.
    pub modal_rect: Option<Rect>,
}

impl Default for DragRegion {
    fn default() -> Self {
        Self {
            scale: 1.0,
            ui_scale_pct: 100,
            header_h: 64.0,
            exclusions: Vec::new(),
            modal_rect: None,
        }
    }
}

impl DragRegion {
    /// Evaluates whether a client-area physical point `(px, py)` hits the frameless caption bar.
    #[must_use]
    pub fn hits_caption(&self, px: i32, py: i32) -> bool {
        let sc = self.scale.max(0.5);
        #[allow(clippy::cast_precision_loss)]
        let lx = px as f32 / sc;
        #[allow(clippy::cast_precision_loss)]
        let ly = py as f32 / sc;
        let in_modal = self.modal_rect.is_some_and(|mr| mr.contains(lx, ly));
        !in_modal
            && ly >= 0.0
            && ly < self.header_h
            && lx >= 0.0
            && !self.exclusions.iter().any(|er| er.contains(lx, ly))
    }
}

/// Clamps a dragged window's top coordinate so the titlebar stays reachable within the monitor work area.
#[must_use]
pub fn clamp_drag_y(raw_y: i32, work_top: i32, work_bottom: i32, min_visible_h: i32) -> i32 {
    let max_y = (work_bottom.saturating_sub(min_visible_h.max(24))).max(work_top);
    raw_y.clamp(work_top, max_y)
}

/// Computes the primary mouse button virtual-key code respecting Windows's left-handed mouse swap
/// (`SM_SWAPBUTTON = 23`).
#[must_use]
pub fn primary_mouse_vk() -> i32 {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
    }
    // SAFETY: `GetSystemMetrics(23)` is a pure read-only Win32 query.
    if unsafe { GetSystemMetrics(23) } != 0 {
        0x02 // VK_RBUTTON
    } else {
        0x01 // VK_LBUTTON
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_region_respects_exclusions_and_modals() {
        let reg = DragRegion {
            scale: 2.0,
            ui_scale_pct: 100,
            header_h: 64.0,
            exclusions: vec![Rect::new(900.0, 10.0, 80.0, 32.0)],
            modal_rect: Some(Rect::new(200.0, 20.0, 400.0, 500.0)),
        };
        assert!(reg.hits_caption(100, 40)); // logical (50, 20) -> caption
        assert!(!reg.hits_caption(1840, 40)); // logical (920, 20) -> excluded button
        assert!(!reg.hits_caption(600, 60)); // logical (300, 30) -> inside modal
        assert!(!reg.hits_caption(100, 160)); // logical (50, 80) -> below header
    }

    #[test]
    fn clamp_drag_y_keeps_titlebar_on_screen() {
        assert_eq!(clamp_drag_y(-120, 0, 1040, 64), 0);
        assert_eq!(clamp_drag_y(1200, 0, 1040, 64), 976);
        assert_eq!(clamp_drag_y(300, 0, 1040, 64), 300);
        // Pathological short work area never panics
        assert_eq!(clamp_drag_y(50, 100, 120, 64), 100);
    }
}
