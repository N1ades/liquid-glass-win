//! CPU Liquid Glass software parity renderer (`Canvas::flatten_opaque`) matching
//! `material.hlsl` per-kind tint & specular rim optics for GDI fallback and deterministic PNG previews.

use super::Canvas;
use super::raster::blend_px;

impl Canvas {
    /// Flattens all planes (`content` + `surfaces` + Z-sorted CPU Liquid Glass `glass_elements` +
    /// foreground semantic `pixels`) into an opaque `0xFFRRGGBB` buffer.
    pub fn flatten_opaque(&self, bg: u32) -> Vec<u32> {
        let len = self.pixels.len();
        let w = self.w as usize;
        let h = self.h as usize;
        let mut out = Vec::with_capacity(len);
        let op = if self.split_planes {
            self.uniforms.opacity().clamp(0.18, 1.0)
        } else {
            1.0
        };
        let dark = self.uniforms.is_dark();
        let scale = self.scale.max(0.5);

        // 1) Base content + translucent surface plane
        for i in 0..len {
            let base = if self.content.len() == len {
                self.content[i]
            } else {
                bg | 0xFF00_0000
            };
            let surf = if self.split_planes && self.surfaces.len() == len {
                let s = self.surfaces[i];
                let sa = (((s >> 24) as f32) * op).round().clamp(0.0, 255.0) as u8;
                if sa > 0 {
                    blend_px(base | 0xFF00_0000, s, sa)
                } else {
                    base | 0xFF00_0000
                }
            } else {
                base | 0xFF00_0000
            };
            out.push(surf);
        }

        // 2) CPU Liquid Glass pass for `glass_elements` (stably Z-sorted to match GPU compositor)
        if self.split_planes && !self.glass_elements.is_empty() {
            let mut order: Vec<usize> = (0..self.glass_elements.len()).collect();
            order.sort_by(|&a, &b| {
                self.glass_elements[a].shape[3]
                    .partial_cmp(&self.glass_elements[b].shape[3])
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.cmp(&b))
            });
            let custom_border_mix = self.uniforms.accent[3].clamp(0.0, 1.0);
            let default_rim = if dark { 0x00ff_ffff } else { 0x8a_98b2 };
            let rim_rgb = if custom_border_mix > 0.01 {
                let br = (self.uniforms.border_col[0].clamp(0.0, 1.0) * 255.0).round() as u32;
                let bg_c = (self.uniforms.border_col[1].clamp(0.0, 1.0) * 255.0).round() as u32;
                let bb = (self.uniforms.border_col[2].clamp(0.0, 1.0) * 255.0).round() as u32;
                crate::theme::blend(
                    default_rim,
                    (br << 16) | (bg_c << 8) | bb,
                    custom_border_mix,
                )
            } else {
                default_rim
            };

            for idx in order {
                let el = self.glass_elements[idx];
                let kind = el.shape[2].round() as i32;
                let rx = el.rect[0] * scale;
                let ry = el.rect[1] * scale;
                let rw = el.rect[2] * scale;
                let rh = el.rect[3] * scale;
                if rw < 1.0 || rh < 1.0 {
                    continue;
                }
                let rad = (el.shape[0] * scale).min(rw * 0.5).min(rh * 0.5).max(1.0);
                let tr = (el.tint[0].clamp(0.0, 1.0) * 255.0).round() as u32;
                let tg = (el.tint[1].clamp(0.0, 1.0) * 255.0).round() as u32;
                let tb = (el.tint[2].clamp(0.0, 1.0) * 255.0).round() as u32;
                let tint_rgb = (tr << 16) | (tg << 8) | tb;
                let tint_a = el.tint[3].clamp(0.0, 1.0);

                let body_frac = match kind {
                    5 => (0.92 + 0.06 * (op + 0.25).clamp(0.0, 1.0)).clamp(0.92, 0.98),
                    8 => (0.90 + 0.08 * el.state[2]).clamp(0.90, 0.98),
                    2 => (0.24 + 0.44 * op + el.state[2] * 0.16).clamp(0.24, 0.84),
                    9 => 0.94,
                    10 => 0.08,
                    _ => ((op + 0.20).clamp(0.20, 1.0) * tint_a).clamp(0.0, 0.96),
                };
                let rim_base = match kind {
                    5 => {
                        if dark {
                            72.0
                        } else {
                            105.0
                        }
                    }
                    2 | 3 | 9 | 10 => {
                        if dark {
                            64.0
                        } else {
                            125.0
                        }
                    }
                    4 | 8 => {
                        if dark {
                            54.0
                        } else {
                            155.0
                        }
                    }
                    6 => {
                        if dark {
                            38.0
                        } else {
                            105.0
                        }
                    }
                    _ => {
                        if dark {
                            34.0
                        } else {
                            88.0
                        }
                    }
                };

                let x0 = (rx.floor() as isize - 1).clamp(0, w as isize) as usize;
                let y0 = (ry.floor() as isize - 1).clamp(0, h as isize) as usize;
                let x1 = ((rx + rw).ceil() as isize + 1).clamp(0, w as isize) as usize;
                let y1 = ((ry + rh).ceil() as isize + 1).clamp(0, h as isize) as usize;
                let cx = rx + rw * 0.5;
                let cy = ry + rh * 0.5;
                let hx = rw * 0.5;
                let hy = rh * 0.5;
                let bx = (hx - rad).max(0.0);
                let by = (hy - rad).max(0.0);

                for py in y0..y1 {
                    let dy = (py as f32 + 0.5) - cy;
                    let qy = dy.abs() - by;
                    let top_bias =
                        (1.0 - ((py as f32 - ry) / rh.max(1.0)).clamp(0.0, 1.0)) * 0.55 + 0.45;
                    let row_off = py * w;
                    for px in x0..x1 {
                        let dx = (px as f32 + 0.5) - cx;
                        let qx = dx.abs() - bx;
                        let sd = if qx > 0.0 && qy > 0.0 {
                            (qx * qx + qy * qy).sqrt() - rad
                        } else {
                            qx.max(qy) - rad
                        };
                        if sd >= 0.75 {
                            continue;
                        }
                        let cov = (0.5 - sd).clamp(0.0, 1.0);
                        let depth = (-sd).max(0.0);
                        let ba = (body_frac * cov * 255.0).round().clamp(0.0, 255.0) as u8;
                        if let Some(dst) = out.get_mut(row_off + px) {
                            if ba > 0 {
                                *dst = blend_px(*dst, tint_rgb, ba);
                            }
                            if depth < 1.65 {
                                let rim_w = (1.0 - (depth / 1.65)).clamp(0.0, 1.0);
                                let ra = (rim_base * top_bias * rim_w * cov)
                                    .round()
                                    .clamp(0.0, 255.0)
                                    as u8;
                                if ra > 0 {
                                    *dst = blend_px(*dst, rim_rgb, ra);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3) Crisp foreground semantic ink layer on top
        for (dst, &ink) in out.iter_mut().zip(self.pixels.iter()) {
            let ia = (ink >> 24) as u8;
            if ia == 255 {
                *dst = ink;
            } else if ia > 0 {
                *dst = blend_px(*dst, ink, ia);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn os_cjk_and_symbol_fonts_rasterize_cleanly_with_audit_labels() -> crate::error::Result<()> {
        let mut c = Canvas::new()?;
        c.audit_labels = true;
        c.begin(320, 64, 1.0, 0x08_080a);
        assert!(c.measure(Font::Bold, 22.0, "Liquid Glass") > 80.0);
        for sample in ["Оформление", "外観", "外观", "외관", "%=−–—≠·(°…↑↗›)"]
        {
            c.text(Font::Regular, 14.0, 4.0, 4.0, 0x00ff_ffff, sample);
        }
        assert_eq!(c.audit_text.len(), 5);
        assert!(c.pixels.iter().any(|&p| (p & 0x00ff_ffff) != 0x08_080a));
        Ok(())
    }

    #[test]
    fn clip_stack_restricts_fills_and_text() -> crate::error::Result<()> {
        let mut c = Canvas::new()?;
        c.begin(100, 100, 1.0, 0x00_0000);
        c.push_clip(Rect::new(20.0, 20.0, 30.0, 30.0));
        c.fill_ink(Rect::new(0.0, 0.0, 100.0, 100.0), 0x00ff_0000, 255);
        c.pop_clip();
        assert_eq!(c.pixels[0] & 0x00ff_ffff, 0x00_0000);
        assert_eq!(c.pixels[30 * 100 + 30] & 0x00ff_ffff, 0x00ff_0000);
        assert_eq!(c.pixels[80 * 100 + 80] & 0x00ff_ffff, 0x00_0000);
        Ok(())
    }

    #[test]
    fn draw_text_onto_bgra_supports_cyrillic_symbols_and_shadow() {
        let mut row = vec![0u8; 240 * 64 * 4];
        draw_text_onto_bgra(
            &mut row,
            240,
            64,
            true,
            24.0,
            120.0,
            32.0,
            0x78_b7ff,
            true,
            "Пульс 74",
        );
        assert!(row.as_chunks::<4>().0.iter().any(|p| p[3] != 0));
    }

    #[test]
    fn dashed_polyline_terminates_cleanly_across_non_dyadic_scales() -> crate::error::Result<()> {
        let mut c = Canvas::new()?;
        let scales = [
            0.65_f32,
            0.669_f32,
            0.73_f32,
            0.808_333_34_f32,
            0.85_f32,
            1000.0_f32 / 1160.0_f32,
            0.95_f32,
            1.10_f32,
            1.333_333_4_f32,
            1.73_f32,
            2.37_f32,
        ];
        for sc in scales {
            c.begin(256, 64, sc, 0x08_080a);
            c.polyline(&[(8.0, 20.0), (1400.0, 20.0)], 1.5, 0x78_b7ff, true);
        }
        assert!(c.pixels.iter().any(|&p| (p & 0x00ff_ffff) != 0x08_080a));
        Ok(())
    }
}
