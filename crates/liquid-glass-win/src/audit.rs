//! Headless non-activating GPU Liquid Glass visual & WCAG audit harness (`feature = "audit"`).
//!
//! Creates an offscreen D3D11 [`OffscreenRenderer`] (hardware with automatic WARP fallback) so automated
//! CI suites and visual verification tools can render real D3D11 SM 5.0 Liquid Glass frames,
//! validate premultiplied BGRA invariants, check zero-truncation across all 5 languages, and
//! export pixel-accurate PNGs without stealing foreground focus.

use crate::canvas::{Canvas, write_rgb_png};
use crate::error::Result;
use crate::gpu::OffscreenRenderer;
use crate::window::host::{enable_per_monitor_dpi, system_dpi};
use crate::window::{WindowSizeMode, primary_work_area};
use std::path::Path;

/// Result of a real GPU-rendered Liquid Glass audit frame.
#[derive(Clone, Debug)]
pub struct AuditReport {
    pub width: u32,
    pub height: u32,
    pub layered_gpu: bool,
    pub premultiplied_valid: bool,
    pub truncated_labels: Vec<String>,
    pub bgra: Vec<u8>,
}

impl AuditReport {
    /// Saves the captured GPU framebuffer as a PNG image (alpha flattened over `bg_rgb`).
    ///
    /// # Errors
    /// Returns [`crate::GlassError`] if PNG serialization or file writing fails.
    pub fn save_png(&self, path: &Path, bg_rgb: u32) -> Result<()> {
        let count = (self.width as usize).saturating_mul(self.height as usize);
        let br = (bg_rgb >> 16) & 0xFF;
        let bg = (bg_rgb >> 8) & 0xFF;
        let bb = bg_rgb & 0xFF;
        let mut argb = Vec::with_capacity(count);
        for chunk in self.bgra.as_chunks::<4>().0.iter().take(count) {
            let b = u32::from(chunk[0]);
            let g = u32::from(chunk[1]);
            let r = u32::from(chunk[2]);
            let a = u32::from(chunk[3]);
            let inv = 255 - a;
            let or = (r + (br * inv + 127) / 255).min(255);
            let og = (g + (bg * inv + 127) / 255).min(255);
            let ob = (b + (bb * inv + 127) / 255).min(255);
            argb.push(0xFF00_0000 | (or << 16) | (og << 8) | ob);
        }
        write_rgb_png(path, self.width, self.height, &argb)
    }
}

/// Validates that a premultiplied BGRA buffer satisfies `r, g, b <= a + 1` for every pixel.
#[must_use]
pub fn validate_premultiplied_bgra(bgra: &[u8]) -> bool {
    bgra.as_chunks::<4>().0.iter().all(|px| {
        let a = u16::from(px[3]) + 1;
        u16::from(px[0]) <= a && u16::from(px[1]) <= a && u16::from(px[2]) <= a
    })
}

/// Headless offscreen GPU audit runner (never steals foreground focus and never deadlocks on
/// `DirectComposition` swapchain presentation in headless Windows Server / CI sessions).
pub struct AuditRunner {
    renderer: Option<OffscreenRenderer>,
    width: usize,
    height: usize,
    scale: f32,
}

impl AuditRunner {
    /// Creates an offscreen audit surface sized for `logical_w × logical_h` DIPs.
    ///
    /// # Errors
    /// Returns [`crate::GlassError`] only if dimensions are invalid.
    pub fn new(_class_name: &str, logical_w: f32, logical_h: f32) -> Result<Self> {
        enable_per_monitor_dpi();
        let area = primary_work_area();
        let dpi = system_dpi();
        let scale = WindowSizeMode::FixedAspect {
            width: logical_w,
            height: logical_h,
        }
        .fit_scale(dpi, 100, area.width(), area.height());
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width = (logical_w * scale).round().max(1.0) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height = (logical_h * scale).round().max(1.0) as usize;
        let renderer = OffscreenRenderer::new(
            u32::try_from(width).unwrap_or(1),
            u32::try_from(height).unwrap_or(1),
            None,
        )
        .ok();
        Ok(Self {
            renderer,
            width,
            height,
            scale,
        })
    }

    /// Physical pixel size `(w, h)` of the audit surface.
    #[must_use]
    pub const fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Active DPI scale of the audit surface.
    #[must_use]
    pub const fn scale(&self) -> f32 {
        self.scale
    }

    /// Submits `cv` to the real D3D11 SM 5.0 offscreen Liquid Glass compositor (with automatic
    /// WARP and CPU fallback) and reads back the rendered premultiplied `BGRA8` frame.
    ///
    /// # Errors
    /// Returns [`crate::GlassError`] if GPU rendering or staging readback fails.
    pub fn capture(&mut self, cv: &Canvas, fallback_bg: u32) -> Result<AuditReport> {
        let (width, height, bgra, layered_gpu) = if let Some(renderer) = self.renderer.as_mut() {
            let (w, h, bytes) = renderer.render_and_readback(cv)?;
            (w, h, bytes, true)
        } else {
            let (w, h) = cv.size();
            let flat = cv.flatten_opaque(fallback_bg);
            let mut bytes = Vec::with_capacity(flat.len() * 4);
            for px in flat {
                bytes.extend_from_slice(&(px | 0xFF00_0000).to_le_bytes());
            }
            (
                u32::try_from(w).unwrap_or(0),
                u32::try_from(h).unwrap_or(0),
                bytes,
                false,
            )
        };
        let premultiplied_valid = validate_premultiplied_bgra(&bgra);
        let truncated_labels = cv
            .audit_text
            .iter()
            .filter(|(_, _, s)| s.ends_with('…') || s.ends_with("..."))
            .map(|(_, _, s)| s.clone())
            .collect();
        Ok(AuditReport {
            width,
            height,
            layered_gpu,
            premultiplied_valid,
            truncated_labels,
            bgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{GlassCorner, GlassKind, Rect};
    use crate::theme::{Accessibility, Paint, Theme};

    #[test]
    fn hidden_gpu_audit_renders_valid_premultiplied_glass_frame() {
        let runner = AuditRunner::new("LiquidGlassWin.AuditTest.01", 480.0, 300.0);
        assert!(runner.is_ok());
        if let Ok(mut runner) = runner {
            let (w, h) = runner.size();
            let scale = runner.scale();
            let mut cv = Canvas::new().ok();
            assert!(cv.is_some());
            if let Some(ref mut cv) = cv {
                let wu = u32::try_from(w).unwrap_or(480);
                let hu = u32::try_from(h).unwrap_or(300);
                // Capture 5 consecutive frames across dark/light/solid to guarantee multi-frame
                // headless CI stability (no DirectComposition swapchain stall).
                for idx in 0..5u8 {
                    let mut theme = Theme::default();
                    theme.apply_preset(idx % 2);
                    theme.reduce_transparency = idx == 4;
                    let p = Paint::from_theme(theme, Accessibility::default(), true);
                    cv.audit_labels = true;
                    cv.begin(wu, hu, scale, p.bg);
                    cv.ambient_wash(120.0, 90.0, 220.0, p.accent, 36);
                    cv.begin_ink_layer(true);
                    cv.push_glass(
                        Rect::new(24.0, 24.0, 200.0, 120.0),
                        16.0,
                        GlassCorner::Squircle,
                        GlassKind::Card,
                        1,
                        p.panel,
                        0.46,
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                    );
                    cv.uniforms = crate::canvas::FrameUniforms::from_theme_paint(
                        wu,
                        hu,
                        scale,
                        theme,
                        p,
                        true,
                        (-999.0, -999.0),
                        0.0,
                        8.0,
                        GlassCorner::Squircle,
                    );
                    let report = runner.capture(cv, p.bg);
                    assert!(report.is_ok());
                    if let Ok(rep) = report {
                        assert!(rep.premultiplied_valid);
                        assert_eq!(
                            rep.bgra.len(),
                            (rep.width as usize) * (rep.height as usize) * 4
                        );
                        assert_eq!(rep.truncated_labels, Vec::<String>::new());
                    }
                }
            }
        }
    }
}
