//! Anti-aliased 2D raster primitives, SWAR alpha blending, modal/loupe backdrop snapshots,
//! and zero-allocation capsule stroke rasterization.

use super::{Canvas, Rect, TILE_SHIFT, cmd_hash4, valid_tile_row_mask};

impl Canvas {
    /// Fused modal backdrop snapshot + rounded ink cutout in one L1-hot pass.
    pub fn snapshot_and_cut_modal(&mut self, region: Rect, radius: f32, do_snapshot: bool) {
        let sc = self.scale;
        let left = (region.x + self.origin_x) * sc;
        let right = (region.x + region.w + self.origin_x) * sc;
        let top = (region.y + self.origin_y) * sc;
        let bottom = (region.y + region.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(region.h.min(region.w) * 0.5) * sc;
        let rad_sq = rad * rad;
        let bx0 = left.floor().clamp(0.0, self.w as f32) as usize;
        let by0 = top.floor().clamp(0.0, self.h as f32) as usize;
        let bx1 = right.ceil().clamp(0.0, self.w as f32) as usize;
        let by1 = bottom.ceil().clamp(0.0, self.h as f32) as usize;
        if do_snapshot {
            self.prepare_overlay_bg(bx0, by0, bx1, by1, true);
        }
        if bx0 >= bx1 || by0 >= by1 {
            return;
        }
        if !do_snapshot || !self.in_fast_ink_frame {
            if do_snapshot {
                self.snapshot_backdrop_region(region);
            }
            self.cut_ink(region, radius);
            return;
        }

        let ch = cmd_hash4(0x01, bx0, by0, bx1, by1, radius.to_bits(), 0);
        self.mark_ink_rect_cmd(bx0, by0, bx1, by1, ch);
        let w = self.w as usize;
        let len = w * (self.h as usize);
        let has_surf = self.surfaces.len() == len;
        let clear_surf = !self.skip_surfaces && has_surf;
        let surf_alpha_scale = self.uniforms.opacity().clamp(0.18, 0.85);
        let scale_q8 = (surf_alpha_scale * 256.0).round() as u32;

        for y in by0..by1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = if dy > 0.0 {
                rad - (rad_sq - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let cx0 = (left + inset).floor().clamp(bx0 as f32, bx1 as f32) as usize;
            let cx1 = (right - inset).ceil().clamp(bx0 as f32, bx1 as f32) as usize;
            let base = y * w;
            let (Some(ov_row), Some(px_row)) = (
                self.overlay_bg.get_mut(base + bx0..base + bx1),
                self.pixels.get_mut(base + bx0..base + bx1),
            ) else {
                continue;
            };

            if has_surf {
                if let Some(sf_row) = self.surfaces.get_mut(base + bx0..base + bx1) {
                    for ((ov, s), ink) in ov_row.iter_mut().zip(sf_row.iter()).zip(px_row.iter()) {
                        let sv = *s;
                        let iv = *ink;
                        if iv == 0 {
                            *ov = scale_surface_px(sv, scale_q8);
                        } else {
                            let ia = (iv >> 24) as u8;
                            if ia == 255 {
                                *ov = iv;
                            } else {
                                let base_ov = scale_surface_px(sv, scale_q8);
                                *ov = blend_px(base_ov, iv, ia);
                            }
                        }
                    }
                    if cx0 < cx1 {
                        let rx0 = cx0 - bx0;
                        let rx1 = cx1 - bx0;
                        if let Some(s) = px_row.get_mut(rx0..rx1) {
                            s.fill(0);
                        }
                        if clear_surf && let Some(s) = sf_row.get_mut(rx0..rx1) {
                            s.fill(0);
                        }
                    }
                }
            } else {
                ov_row.copy_from_slice(px_row);
                if cx0 < cx1
                    && let Some(s) = px_row.get_mut(cx0 - bx0..cx1 - bx0)
                {
                    s.fill(0);
                }
            }
        }
    }

    /// Snapshots rendered `content` + `surfaces` + `pixels` inside `region` into `overlay_bg`
    /// so elevated glass modals refract live UI behind them.
    pub fn snapshot_backdrop_region(&mut self, region: Rect) {
        let x0 = self.sx(region.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(region.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self
            .sx(region.x + region.w + self.origin_x)
            .clamp(0, self.w as i32) as usize;
        let y1 = self
            .sx(region.y + region.h + self.origin_y)
            .clamp(0, self.h as i32) as usize;
        self.prepare_overlay_bg(x0, y0, x1, y1, true);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.w as usize;
        let len = w * (self.h as usize);
        let has_surf = self.surfaces.len() == len;
        let surf_alpha_scale = self.uniforms.opacity().clamp(0.18, 0.85);
        let scale_q8 = (surf_alpha_scale * 256.0).round() as u32;

        if self.in_fast_ink_frame {
            for y in y0..y1 {
                let base = y * w;
                let (Some(ov_row), Some(px_row)) = (
                    self.overlay_bg.get_mut(base + x0..base + x1),
                    self.pixels.get(base + x0..base + x1),
                ) else {
                    continue;
                };
                if has_surf && let Some(sf_row) = self.surfaces.get(base + x0..base + x1) {
                    for ((ov, &s), &ink) in ov_row.iter_mut().zip(sf_row).zip(px_row) {
                        if ink == 0 {
                            *ov = scale_surface_px(s, scale_q8);
                        } else {
                            let ia = (ink >> 24) as u8;
                            if ia == 255 {
                                *ov = ink;
                            } else {
                                let base_ov = scale_surface_px(s, scale_q8);
                                *ov = blend_px(base_ov, ink, ia);
                            }
                        }
                    }
                } else {
                    ov_row.copy_from_slice(px_row);
                }
            }
            return;
        }

        if self.content.len() != len {
            return;
        }
        for y in y0..y1 {
            let row = y * w;
            for x in x0..x1 {
                let i = row + x;
                let Some(&c_raw) = self.content.get(i) else {
                    continue;
                };
                let mut c = c_raw | 0xFF00_0000;
                let mut ov = 0u32;
                if has_surf
                    && let Some(&s) = self.surfaces.get(i)
                    && s != 0
                {
                    let sa = (((s >> 24) * scale_q8 + 128) >> 8).min(255) as u8;
                    if sa > 0 {
                        c = blend_px(c, s, sa);
                        ov = (s & 0x00FF_FFFF) | (u32::from(sa) << 24);
                    }
                }
                let ink = self.pixels.get(i).copied().unwrap_or(0);
                let ia = (ink >> 24) as u8;
                if ia == 255 {
                    c = ink;
                    ov = ink | 0xFF00_0000;
                } else if ia > 0 {
                    c = blend_px(c, ink, ia);
                    ov = blend_px(ov, ink, ia);
                }
                if let Some(dst) = self.content.get_mut(i) {
                    *dst = c | 0xFF00_0000;
                }
                if let Some(dst) = self.overlay_bg.get_mut(i) {
                    *dst = ov;
                }
            }
        }
    }

    /// Snapshots a rectangular region of `pixels` into `content` and `overlay_bg` so a circular
    /// [`crate::canvas::GlassKind::Loupe`] magnifies live curves and grids over the desktop.
    pub fn snapshot_rect_to_content(&mut self, r: Rect) {
        let x0 = self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self.sx(r.x + r.w + self.origin_x).clamp(0, self.w as i32) as usize;
        let y1 = self.sx(r.y + r.h + self.origin_y).clamp(0, self.h as i32) as usize;
        self.prepare_overlay_bg(x0, y0, x1, y1, false);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.w as usize;
        if self.in_fast_ink_frame {
            for y in y0..y1 {
                let base = y * w;
                let (Some(ov_row), Some(px_row)) = (
                    self.overlay_bg.get_mut(base + x0..base + x1),
                    self.pixels.get(base + x0..base + x1),
                ) else {
                    continue;
                };
                for (ov, &ink) in ov_row.iter_mut().zip(px_row) {
                    if (ink >> 24) > 0 {
                        *ov = ink;
                    }
                }
            }
            return;
        }
        let len = w * (self.h as usize);
        if self.content.len() != len {
            return;
        }
        for y in y0..y1 {
            let row = y * w;
            for x in x0..x1 {
                let idx = row + x;
                let ink = self.pixels.get(idx).copied().unwrap_or(0);
                let ia = (ink >> 24) as u8;
                if ia > 0 {
                    if let Some(c) = self.content.get_mut(idx) {
                        let base = *c | 0xFF00_0000;
                        *c = if ia == 255 {
                            ink | 0xFF00_0000
                        } else {
                            blend_px(base, ink, ia) | 0xFF00_0000
                        };
                    }
                    if let Some(ov) = self.overlay_bg.get_mut(idx) {
                        *ov = ink;
                    }
                }
            }
        }
    }

    /// Soft radial ambient glow drawn onto the current active pixel buffer (tracks dirty tiles!).
    pub fn ambient_wash(&mut self, cx: f32, cy: f32, radius: f32, rgb: u32, max_alpha: u8) {
        if radius <= 1.0 || max_alpha == 0 {
            return;
        }
        let sc = self.scale;
        let pcx = (cx + self.origin_x) * sc;
        let pcy = (cy + self.origin_y) * sc;
        let pr = radius * sc;
        let inv_r2 = 1.0 / (pr * pr).max(1.0);
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let x0 = ((pcx - pr).floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
        let y0 = ((pcy - pr).floor().clamp(0.0, self.h as f32) as usize).max(clip_y0);
        let x1 = ((pcx + pr).ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
        let y1 = ((pcy + pr).ceil().clamp(0.0, self.h as f32) as usize).min(clip_y1);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let ch = cmd_hash4(
            0x0B,
            x0,
            y0,
            x1,
            y1,
            rgb ^ radius.to_bits().rotate_left(5),
            u32::from(max_alpha),
        );
        self.mark_ink_rect_cmd(x0, y0, x1, y1, ch);
        let w = self.w as usize;
        let a_max = f32::from(max_alpha);
        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - pcy;
            let dy2 = dy * dy;
            let row = y * w;
            if let Some(span) = self.pixels.get_mut(row + x0..row + x1) {
                for (dx_i, dst) in span.iter_mut().enumerate() {
                    let dx = ((x0 + dx_i) as f32 + 0.5) - pcx;
                    let d2 = (dx * dx + dy2) * inv_r2;
                    if d2 < 1.0 {
                        let f = 1.0 - d2;
                        let a = (f * f * a_max).round() as u8;
                        if a > 0 {
                            *dst = blend_px(*dst, rgb, a);
                        }
                    }
                }
            }
        }
    }

    /// Always fills directly onto the semantic ink plane (for gauge bars, hairlines, dividers).
    pub fn fill_ink(&mut self, r: Rect, rgb: u32, alpha: u8) {
        self.fill_plane(r, rgb, alpha);
    }

    /// Fills a rectangle (routes large areas to `surfaces` when `split_planes` is enabled).
    pub fn fill(&mut self, r: Rect, rgb: u32, alpha: u8) {
        if self.split_planes && r.w.min(r.h) > 2.5 {
            if self.skip_surfaces {
                return;
            }
            self.writing_surfaces = true;
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            std::mem::swap(&mut self.ink_tiles, &mut self.surf_tiles);
            self.fill_plane(r, rgb, alpha);
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            std::mem::swap(&mut self.ink_tiles, &mut self.surf_tiles);
            self.writing_surfaces = false;
            return;
        }
        self.fill_plane(r, rgb, alpha);
    }

    /// Draws a 1-logical-pixel axis-aligned rectangular border on the ink plane.
    pub fn border(&mut self, r: Rect, rgb: u32) {
        self.fill_ink(Rect::new(r.x, r.y, r.w, 1.0), rgb, 255);
        self.fill_ink(Rect::new(r.x, r.y + r.h - 1.0, r.w, 1.0), rgb, 255);
        self.fill_ink(Rect::new(r.x, r.y, 1.0, r.h), rgb, 255);
        self.fill_ink(Rect::new(r.x + r.w - 1.0, r.y, 1.0, r.h), rgb, 255);
    }

    fn fill_plane(&mut self, r: Rect, rgb: u32, alpha: u8) {
        if r.w <= 0.0 || r.h <= 0.0 || alpha == 0 {
            return;
        }
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let x0 = (self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize).max(clip_x0);
        let y0 = (self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize).max(clip_y0);
        let x1 = (self.sx(r.x + self.origin_x + r.w).clamp(0, self.w as i32) as usize).min(clip_x1);
        let y1 = (self.sx(r.y + self.origin_y + r.h).clamp(0, self.h as i32) as usize).min(clip_y1);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let ch = cmd_hash4(0x02, x0, y0, x1, y1, rgb, u32::from(alpha));
        self.mark_ink_rect_cmd(x0, y0, x1, y1, ch);
        let w = self.w as usize;
        if alpha == 255 {
            let opaque = rgb | 0xFF00_0000;
            for y in y0..y1 {
                if let Some(row) = self.pixels.get_mut(y * w + x0..y * w + x1) {
                    row.fill(opaque);
                }
            }
        } else {
            let pre = (rgb & 0x00FF_FFFF) | (u32::from(alpha) << 24);
            for y in y0..y1 {
                if let Some(row) = self.pixels.get_mut(y * w + x0..y * w + x1) {
                    for px in row {
                        *px = if *px == 0 {
                            pre
                        } else {
                            blend_px(*px, rgb, alpha)
                        };
                    }
                }
            }
        }
    }

    fn rect_layer(
        &mut self,
        r: Rect,
        radius: f32,
        width: f32,
        rgb: u32,
        alpha: u8,
        extra_clip: Option<(usize, usize, usize, usize)>,
    ) {
        if r.w <= 0.0 || r.h <= 0.0 || alpha == 0 {
            return;
        }
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let stroke = (width * sc).max(0.0);
        let (mut clip_x0, mut clip_y0, mut clip_x1, mut clip_y1) = self.active_clip();
        if let Some((cx0, cy0, cx1, cy1)) = extra_clip {
            clip_x0 = clip_x0.max(cx0);
            clip_y0 = clip_y0.max(cy0);
            clip_x1 = clip_x1.min(cx1);
            clip_y1 = clip_y1.min(cy1);
        }
        let y0 = (top.floor().clamp(0.0, self.h as f32) as usize).max(clip_y0);
        let y1 = (bottom.ceil().clamp(0.0, self.h as f32) as usize).min(clip_y1);
        let bx0 = (left.floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
        let bx1 = (right.ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
        if y0 >= y1 || bx0 >= bx1 {
            return;
        }
        let ch = cmd_hash4(
            0x03,
            bx0,
            y0,
            bx1,
            y1,
            rgb ^ radius.to_bits().rotate_left(7),
            u32::from(alpha) | (width.to_bits() << 8),
        );
        self.mark_ink_rect_cmd(bx0, y0, bx1, y1, ch);
        let rad_sq = rad * rad;
        let inner = (rad - stroke).max(0.0);
        let inner_sq = inner * inner;
        let max_rad_stroke = rad.max(stroke);
        let opaque = rgb | 0xFF00_0000;
        let pre = (rgb & 0x00FF_FFFF) | (u32::from(alpha) << 24);
        let a_f = f32::from(alpha);
        let w = self.w as usize;
        for y in y0..y1 {
            let row = y * w;
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = if dy > 0.0 {
                rad - (rad_sq - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let x0 = ((left + inset).floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
            let x1 = ((right - inset).ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
            if x1 <= x0 {
                continue;
            }
            let edge = (py - top).min(bottom - py);
            let hollow = stroke > 0.0 && edge > stroke;
            let cut = if hollow {
                if dy > 0.0 {
                    max_rad_stroke - (inner_sq - dy * dy).max(0.0).sqrt()
                } else {
                    stroke
                }
            } else {
                0.0
            };
            let Some(span) = self.pixels.get_mut(row + x0..row + x1) else {
                continue;
            };
            let mut margin = span.len();
            if !hollow && span.len() > 2 && edge >= 0.5 {
                let last = span.len() - 1;
                if let Some(full) = span.get_mut(1..last) {
                    if alpha == 255 {
                        full.fill(opaque);
                    } else {
                        for px in full {
                            *px = if *px == 0 {
                                pre
                            } else {
                                blend_px(*px, rgb, alpha)
                            };
                        }
                    }
                }
                margin = 1;
            } else if hollow {
                margin = ((cut - inset + 1.5).ceil() as usize).min(span.len());
            }
            let end = span.len().saturating_sub(margin).max(margin);
            for dx in (0..margin).chain(end..span.len()) {
                let Some(px_slot) = span.get_mut(dx) else {
                    continue;
                };
                let x = (x0 + dx) as f32 + 0.5;
                let offset = (x - left).min(right - x);
                let mut cov = (offset - inset + 0.5)
                    .clamp(0.0, 1.0)
                    .min((edge + 0.5).clamp(0.0, 1.0));
                if hollow {
                    cov = cov.min((cut - offset + 0.5).clamp(0.0, 1.0));
                }
                if cov > 0.0 {
                    let a = (cov * a_f + 0.5) as u8;
                    if a == 255 {
                        *px_slot = opaque;
                    } else if a > 0 {
                        *px_slot = blend_px(*px_slot, rgb, a);
                    }
                }
            }
        }
    }

    /// Rounded fill routing large shapes to `surfaces` when `split_planes` is active.
    pub fn rounded(&mut self, r: Rect, radius: f32, rgb: u32, alpha: u8) {
        if self.split_planes && r.w.min(r.h) > 2.5 {
            if self.skip_surfaces {
                return;
            }
            let clip = self.surface_clip;
            self.writing_surfaces = true;
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            std::mem::swap(&mut self.ink_tiles, &mut self.surf_tiles);
            self.rect_layer(r, radius, 0.0, rgb, alpha, clip);
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            std::mem::swap(&mut self.ink_tiles, &mut self.surf_tiles);
            self.writing_surfaces = false;
            return;
        }
        self.rect_layer(r, radius, 0.0, rgb, alpha, None);
    }

    /// Rounded fill directly onto the semantic ink layer (data bars, badges, active fills).
    pub fn rounded_ink(&mut self, r: Rect, radius: f32, rgb: u32, alpha: u8) {
        self.rect_layer(r, radius, 0.0, rgb, alpha, None);
    }

    /// Solid base + diagonal hatched stripe fill on the ink layer (tracks stripe color in tile hash!).
    pub fn hatched_ink(&mut self, r: Rect, radius: f32, base_rgb: u32, stripe_rgb: u32) {
        self.rounded_ink(r, radius, base_rgb, 255);
        if r.w <= 1.0 || r.h <= 1.0 {
            return;
        }
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let rad_sq = rad * rad;
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let y0 = (top.floor().clamp(0.0, self.h as f32) as usize).max(clip_y0);
        let y1 = (bottom.ceil().clamp(0.0, self.h as f32) as usize).min(clip_y1);
        let bx0 = (left.floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
        let bx1 = (right.ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
        if y0 >= y1 || bx0 >= bx1 {
            return;
        }
        let ch = cmd_hash4(0x0C, bx0, y0, bx1, y1, base_rgb, stripe_rgb);
        self.mark_ink_rect_cmd(bx0, y0, bx1, y1, ch);
        let period = (6.0 * sc).round().max(4.0) as usize;
        let stripe_w = (period / 2).max(2);
        let w = self.w as usize;
        let stripe_opaque = stripe_rgb | 0xFF00_0000;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = if dy > 0.0 {
                rad - (rad_sq - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let x0 = ((left + inset).floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
            let x1 = ((right - inset).ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
            if x1 <= x0 {
                continue;
            }
            let row = y * w;
            if let Some(span) = self.pixels.get_mut(row + x0..row + x1) {
                for (dx, dst) in span.iter_mut().enumerate() {
                    if ((x0 + dx + y) % period) < stripe_w {
                        *dst = stripe_opaque;
                    }
                }
            }
        }
    }

    /// Clears underlying ink & surface pixels inside a rounded modal rectangle so
    /// translucent glass modals never show background text bleeding through.
    pub fn cut_ink(&mut self, r: Rect, radius: f32) {
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let rad_sq = rad * rad;
        let y0 = top.floor().clamp(0.0, self.h as f32) as usize;
        let y1 = bottom.ceil().clamp(0.0, self.h as f32) as usize;
        let bx0 = left.floor().clamp(0.0, self.w as f32) as usize;
        let bx1 = right.ceil().clamp(0.0, self.w as f32) as usize;
        let w = self.w as usize;
        let clear_surf = !self.skip_surfaces && self.surfaces.len() == w * (self.h as usize);
        let tiled_skip =
            self.in_fast_ink_frame && !self.ink_all_dirty && self.tile_cols <= 64 && !clear_surf;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = if dy > 0.0 {
                rad - (rad_sq - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let x0 = (left + inset).floor().clamp(0.0, self.w as f32) as usize;
            let x1 = (right - inset).ceil().clamp(0.0, self.w as f32) as usize;
            if x1 > x0 {
                let row = y * w;
                if tiled_skip {
                    let ty = y >> TILE_SHIFT;
                    let valid_mask = valid_tile_row_mask(self.tile_cols);
                    let mut bits = self.ink_tiles.get(ty).copied().unwrap_or(0) & valid_mask;
                    let tx0 = (x0 >> TILE_SHIFT).min(self.tile_cols.saturating_sub(1));
                    let tx1 = ((x1 - 1) >> TILE_SHIFT).min(self.tile_cols.saturating_sub(1));
                    let cnt = tx1 - tx0 + 1;
                    let rmask = if cnt >= 64 {
                        !0u64
                    } else {
                        ((1u64 << cnt) - 1) << tx0
                    };
                    bits &= rmask;
                    while bits != 0 {
                        let t = bits.trailing_zeros() as usize;
                        let run = (bits >> t).trailing_ones() as usize;
                        let m = if run >= 64 {
                            !0u64
                        } else {
                            ((1u64 << run) - 1) << t
                        };
                        bits &= !m;
                        let sx0 = (t << TILE_SHIFT).max(x0);
                        let sx1 = ((t + run) << TILE_SHIFT).min(x1);
                        if sx0 < sx1
                            && let Some(span) = self.pixels.get_mut(row + sx0..row + sx1)
                        {
                            span.fill(0);
                        }
                    }
                } else {
                    if let Some(span) = self.pixels.get_mut(row + x0..row + x1) {
                        span.fill(0);
                    }
                    if clear_surf && let Some(span) = self.surfaces.get_mut(row + x0..row + x1) {
                        span.fill(0);
                    }
                }
            }
        }
        if bx0 < bx1 && y0 < y1 {
            let ch = cmd_hash4(0x04, bx0, y0, bx1, y1, radius.to_bits(), 0);
            self.mark_ink_rect_cmd(bx0, y0, bx1, y1, ch);
        }
    }

    /// Renders a rounded 2D Saturation (X) × Value/Brightness (Y) color pad onto crisp ink.
    pub fn hsv_square(&mut self, r: Rect, hue_deg: f32, radius: f32) {
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let y0 = (top.floor().clamp(0.0, self.h as f32) as usize).max(clip_y0);
        let y1 = (bottom.ceil().clamp(0.0, self.h as f32) as usize).min(clip_y1);
        let bx0 = (left.floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
        let bx1 = (right.ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
        if y0 >= y1 || bx0 >= bx1 {
            return;
        }
        let ch = cmd_hash4(0x05, bx0, y0, bx1, y1, hue_deg.to_bits(), radius.to_bits());
        self.mark_ink_rect_cmd(bx0, y0, bx1, y1, ch);
        let w = self.w as usize;
        let span_x = (right - left).max(1.0);
        let span_y = (bottom - top).max(1.0);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = rad - (rad * rad - dy * dy).max(0.0).sqrt();
            let x0 = ((left + inset).floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
            let x1 = ((right - inset).ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
            if x1 <= x0 {
                continue;
            }
            let edge = (py - top).min(bottom - py);
            let val = (1.0 - (py - top) / span_y).clamp(0.0, 1.0);
            let row = y * w;
            if let Some(span) = self.pixels.get_mut(row + x0..row + x1) {
                for (dx, dst) in span.iter_mut().enumerate() {
                    let px = (x0 + dx) as f32 + 0.5;
                    let sat = ((px - left) / span_x).clamp(0.0, 1.0);
                    let rgb = crate::theme::hsv_to_rgb(hue_deg, sat, val);
                    let offset = (px - left).min(right - px);
                    let cov = (offset - inset + 0.5)
                        .clamp(0.0, 1.0)
                        .min((edge + 0.5).clamp(0.0, 1.0));
                    if cov >= 0.99 {
                        *dst = rgb | 0xFF00_0000;
                    } else if cov > 0.0 {
                        *dst = blend_px(*dst, rgb, (cov * 255.0).round() as u8);
                    }
                }
            }
        }
    }

    /// Renders a rounded horizontal 0°..360° rainbow Hue spectrum bar onto crisp ink.
    pub fn hue_bar(&mut self, r: Rect, radius: f32, start_deg: f32) {
        self.gradient_bar(r, radius, start_deg.to_bits(), |frac| {
            crate::theme::hsv_to_rgb(start_deg + frac * 360.0, 0.92, 0.98)
        });
    }

    /// Generic rounded horizontal gradient bar (`sample(frac ∈ 0..=1) -> 0xRRGGBB`), e.g. Hue or Kelvin bars.
    pub fn gradient_bar<F>(&mut self, r: Rect, radius: f32, hash_salt: u32, mut sample: F)
    where
        F: FnMut(f32) -> u32,
    {
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let y0 = (top.floor().clamp(0.0, self.h as f32) as usize).max(clip_y0);
        let y1 = (bottom.ceil().clamp(0.0, self.h as f32) as usize).min(clip_y1);
        let bx0 = (left.floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
        let bx1 = (right.ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
        if y0 >= y1 || bx0 >= bx1 {
            return;
        }
        let ch = cmd_hash4(0x06, bx0, y0, bx1, y1, hash_salt, radius.to_bits());
        self.mark_ink_rect_cmd(bx0, y0, bx1, y1, ch);
        let w = self.w as usize;
        let span_x = (right - left).max(1.0);
        // Pre-sample the horizontal gradient row once instead of re-evaluating per vertical scanline.
        let cols = bx1 - bx0;
        let mut ramp = Vec::with_capacity(cols);
        for dx in 0..cols {
            let px = (bx0 + dx) as f32 + 0.5;
            let frac = ((px - left) / span_x).clamp(0.0, 1.0);
            ramp.push(sample(frac));
        }
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = rad - (rad * rad - dy * dy).max(0.0).sqrt();
            let x0 = ((left + inset).floor().clamp(0.0, self.w as f32) as usize).max(clip_x0);
            let x1 = ((right - inset).ceil().clamp(0.0, self.w as f32) as usize).min(clip_x1);
            if x1 <= x0 {
                continue;
            }
            let edge = (py - top).min(bottom - py);
            let row = y * w;
            if let Some(span) = self.pixels.get_mut(row + x0..row + x1) {
                for (dx, dst) in span.iter_mut().enumerate() {
                    let x = x0 + dx;
                    let rgb = ramp.get(x.saturating_sub(bx0)).copied().unwrap_or(0);
                    let px = x as f32 + 0.5;
                    let offset = (px - left).min(right - px);
                    let cov = (offset - inset + 0.5)
                        .clamp(0.0, 1.0)
                        .min((edge + 0.5).clamp(0.0, 1.0));
                    if cov >= 0.99 {
                        *dst = rgb | 0xFF00_0000;
                    } else if cov > 0.0 {
                        *dst = blend_px(*dst, rgb, (cov * 255.0).round() as u8);
                    }
                }
            }
        }
    }

    /// Vertical linear-fade luminance wash under a polyline (`pts` in logical coordinates).
    pub fn chart_area(&mut self, pts: &[(f32, f32)], baseline: f32, rgb: u32) {
        if pts.len() < 2 {
            return;
        }
        let s = self.scale;
        let width = self.w as usize;
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let bottom = ((baseline + self.origin_y) * s)
            .round()
            .clamp(0.0, self.h as f32) as usize;
        let bottom = bottom.min(clip_y1);
        let fade = (s * 225.0).max(1.0);
        let mut dirty_x0 = usize::MAX;
        let mut dirty_y0 = usize::MAX;
        let mut dirty_x1 = 0usize;
        let mut dirty_y1 = 0usize;

        for pair in pts.windows(2) {
            let (x0, y0) = pair[0];
            let (x1, y1) = pair[1];
            let l = (x0 + self.origin_x) * s;
            let r = (x1 + self.origin_x) * s;
            let start = (l.round().clamp(0.0, self.w as f32) as usize).max(clip_x0);
            let end = (r.round().clamp(0.0, self.w as f32) as usize).min(clip_x1);
            if start >= end {
                continue;
            }
            for x in start..end {
                let t = ((x as f32 + 0.5 - l) / (r - l).max(0.001)).clamp(0.0, 1.0);
                let top = (((y0 + (y1 - y0) * t) + self.origin_y) * s)
                    .round()
                    .clamp(0.0, bottom as f32) as usize;
                let top = top.max(clip_y0);
                if top < bottom {
                    dirty_x0 = dirty_x0.min(x);
                    dirty_x1 = dirty_x1.max(x + 1);
                    dirty_y0 = dirty_y0.min(top);
                    dirty_y1 = dirty_y1.max(bottom);
                    for y in top..bottom {
                        if let Some(p) = self.pixels.get_mut(y * width + x) {
                            let a = (((bottom - y) as f32 / fade) * 84.0).min(95.0) as u8;
                            *p = blend_px(*p, rgb, a);
                        }
                    }
                }
            }
        }
        if dirty_x0 < dirty_x1 && dirty_y0 < dirty_y1 {
            let ch = cmd_hash4(
                0x0D,
                dirty_x0,
                dirty_y0,
                dirty_x1,
                dirty_y1,
                rgb,
                pts.len() as u32,
            );
            self.mark_ink_rect_cmd(dirty_x0, dirty_y0, dirty_x1, dirty_y1, ch);
        }
    }

    /// Opaque anti-aliased hollow rounded border stroke.
    pub fn ring(&mut self, r: Rect, radius: f32, width: f32, rgb: u32) {
        self.rect_layer(r, radius, width, rgb, 255, None);
    }

    /// Alpha-blended anti-aliased hollow rounded border stroke.
    pub fn ring_alpha(&mut self, r: Rect, radius: f32, width: f32, rgb: u32, alpha: u8) {
        self.rect_layer(r, radius, width, rgb, alpha, None);
    }

    /// Anti-aliased filled circle on the ink plane.
    pub fn dot(&mut self, cx: f32, cy: f32, radius: f32, rgb: u32) {
        let r = Rect::new(cx - radius, cy - radius, 2.0 * radius, 2.0 * radius);
        self.rect_layer(r, radius, 0.0, rgb, 255, None);
    }

    /// Anti-aliased straight line segment on the ink plane.
    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, rgb: u32) {
        self.polyline(&[(x1, y1), (x2, y2)], width, rgb, false);
    }

    /// Zero-allocation analytical AA capsule segment rasterizer with scanline X-clamping.
    #[allow(clippy::too_many_arguments)]
    fn draw_aa_segment(&mut self, ax: f32, ay: f32, bx: f32, by: f32, hr: f32, rgb: u32) {
        let pad = hr + 1.0;
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let wf = self.w as f32;
        let hf = self.h as f32;
        let y0 = ((ay.min(by) - pad).floor().clamp(0.0, hf) as usize).max(clip_y0);
        let y1 = ((ay.max(by) + pad).ceil().clamp(0.0, hf) as usize).min(clip_y1);
        let x_min = ((ax.min(bx) - pad).floor().clamp(0.0, wf) as usize).max(clip_x0) as f32;
        let x_max = ((ax.max(bx) + pad).ceil().clamp(0.0, wf) as usize).min(clip_x1) as f32;
        if y0 >= y1 || x_min >= x_max {
            return;
        }
        let ch = cmd_hash4(
            0x07,
            x_min as usize,
            y0,
            x_max as usize,
            y1,
            rgb ^ ax.to_bits().rotate_left(5) ^ ay.to_bits().rotate_left(13),
            bx.to_bits() ^ by.to_bits().rotate_left(11) ^ hr.to_bits(),
        );
        self.mark_ink_rect_cmd(x_min as usize, y0, x_max as usize, y1, ch);

        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;
        let fg_rgb = rgb & 0x00FF_FFFF;
        let fg_opaque = fg_rgb | 0xFF00_0000;
        let r_outer = hr + 0.5;
        let r_outer_sq = r_outer * r_outer;
        let r_inner = (hr - 0.5).max(0.0);
        let r_inner_sq = r_inner * r_inner;
        let max_cov = (2.0 * hr).min(1.0);
        let w = self.w as usize;

        if len_sq < 1e-4 {
            let rx0 = x_min as usize;
            let rx1 = x_max as usize;
            for y in y0..y1 {
                let vy = (y as f32 + 0.5) - ay;
                let vy2 = vy * vy;
                let Some(span) = self.pixels.get_mut(y * w + rx0..y * w + rx1) else {
                    continue;
                };
                for (x_off, dst) in span.iter_mut().enumerate() {
                    let vx = ((rx0 + x_off) as f32 + 0.5) - ax;
                    let d2 = vx * vx + vy2;
                    if d2 >= r_outer_sq {
                        continue;
                    }
                    if d2 <= r_inner_sq {
                        *dst = fg_opaque;
                    } else {
                        let cov = (r_outer - d2.sqrt()).min(max_cov);
                        write_aa_px(dst, fg_rgb, fg_opaque, rgb, (cov * 255.0 + 0.5) as u8);
                    }
                }
            }
            return;
        }

        let inv_len_sq = 1.0 / len_sq;
        let abs_dy = dy.abs();
        let has_slope = abs_dy > 1e-3;
        let slope = if has_slope { dx / dy } else { 0.0 };
        let hx = if has_slope {
            (pad * len_sq.sqrt() / abs_dy).min(x_max - x_min)
        } else {
            x_max - x_min
        };
        let min_y = ay.min(by);
        let max_y = ay.max(by);

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let (rx0, rx1) = if has_slope {
                let cy = py.clamp(min_y, max_y);
                let xc = ax + (cy - ay) * slope;
                (
                    (xc - hx).floor().max(x_min) as usize,
                    (xc + hx).ceil().min(x_max) as usize,
                )
            } else {
                (x_min as usize, x_max as usize)
            };
            if rx0 >= rx1 {
                continue;
            }
            let vy = py - ay;
            let vy_dy = vy * dy;
            let Some(span) = self.pixels.get_mut(y * w + rx0..y * w + rx1) else {
                continue;
            };
            for (x_off, dst) in span.iter_mut().enumerate() {
                let vx = ((rx0 + x_off) as f32 + 0.5) - ax;
                let t = ((vx * dx + vy_dy) * inv_len_sq).clamp(0.0, 1.0);
                let ex = vx - dx * t;
                let ey = vy - dy * t;
                let d2 = ex * ex + ey * ey;
                if d2 >= r_outer_sq {
                    continue;
                }
                if d2 <= r_inner_sq {
                    *dst = fg_opaque;
                } else {
                    let cov = (r_outer - d2.sqrt()).min(max_cov);
                    write_aa_px(dst, fg_rgb, fg_opaque, rgb, (cov * 255.0 + 0.5) as u8);
                }
            }
        }
    }

    /// Anti-aliased solid or dashed polyline (`pts` in logical DIP coordinates).
    pub fn polyline(&mut self, pts: &[(f32, f32)], width: f32, rgb: u32, dashed: bool) {
        if pts.len() < 2 || width <= 0.0 {
            return;
        }
        let sc = self.scale;
        let ox = self.origin_x;
        let oy = self.origin_y;
        let hr = (width * sc * 0.5).max(0.35);

        if !dashed {
            for pair in pts.windows(2) {
                let (x0, y0) = pair[0];
                let (x1, y1) = pair[1];
                self.draw_aa_segment(
                    (x0 + ox) * sc,
                    (y0 + oy) * sc,
                    (x1 + ox) * sc,
                    (y1 + oy) * sc,
                    hr,
                    rgb,
                );
            }
            return;
        }

        let dash_len = (4.0 * f64::from(sc)).max(1.0);
        let period = (7.0 * f64::from(sc)).max(2.0);
        let mut phase = 0.0f64;
        for pair in pts.windows(2) {
            let ax = (pair[0].0 + ox) * sc;
            let ay = (pair[0].1 + oy) * sc;
            let bx = (pair[1].0 + ox) * sc;
            let by = (pair[1].1 + oy) * sc;
            let dx = bx - ax;
            let dy = by - ay;
            let seg_len = f64::from(dx.hypot(dy));
            if !seg_len.is_finite() || seg_len < 1e-4 {
                continue;
            }
            let inv_len = 1.0 / seg_len;
            let mut pos = 0.0f64;
            while pos + 1e-6 < seg_len {
                let rem = seg_len - pos;
                let step = if phase < dash_len - 1e-6 {
                    let take = (dash_len - phase).min(rem);
                    let t0 = (pos * inv_len) as f32;
                    let t1 = ((pos + take) * inv_len) as f32;
                    self.draw_aa_segment(
                        ax + dx * t0,
                        ay + dy * t0,
                        ax + dx * t1,
                        ay + dy * t1,
                        hr,
                        rgb,
                    );
                    take
                } else {
                    (period - phase).min(rem)
                };
                let adv = step.max(1e-4_f64.min(rem));
                let next_pos = pos + adv;
                if next_pos <= pos {
                    break;
                }
                pos = next_pos;
                phase += adv;
                if phase >= period - 1e-6 {
                    phase %= period;
                    if period - phase < 1e-6 {
                        phase = 0.0;
                    }
                }
            }
        }
    }
}

#[inline]
fn scale_surface_px(sv: u32, scale_q8: u32) -> u32 {
    if sv == 0 {
        return 0;
    }
    let sa = (((sv >> 24) * scale_q8 + 128) >> 8).min(255);
    if sa > 0 {
        (sv & 0x00FF_FFFF) | (sa << 24)
    } else {
        0
    }
}

#[inline]
fn write_aa_px(dst: &mut u32, fg_rgb: u32, fg_opaque: u32, rgb: u32, a: u8) {
    if a == 255 {
        *dst = fg_opaque;
    } else if a > 0 {
        if *dst == 0 {
            *dst = fg_rgb | (u32::from(a) << 24);
        } else if (*dst & 0x00FF_FFFF) == fg_rgb {
            let old_a = (*dst >> 24) as u8;
            *dst = fg_rgb | (u32::from(old_a.max(a)) << 24);
        } else {
            *dst = blend_px(*dst, rgb, a);
        }
    }
}

/// Fast straight-alpha Porter-Duff `source-over` pixel blend (`0xAARRGGBB`).
#[inline]
pub fn blend_px(bg: u32, fg: u32, alpha: u8) -> u32 {
    let a = u32::from(alpha);
    if a == 0 {
        return bg;
    }
    if a == 255 {
        return fg | 0xFF00_0000;
    }
    let ba = bg >> 24;
    if ba == 0 {
        return (fg & 0x00FF_FFFF) | (a << 24);
    }
    if ba == 255 {
        let inv = 255 - a;
        let rb = ((bg & 0x00FF_00FF) * inv + (fg & 0x00FF_00FF) * a) + 0x0080_0080;
        let rb = ((rb + ((rb >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
        let g = (((bg >> 8) & 0xFF) * inv + ((fg >> 8) & 0xFF) * a) + 128;
        let g = (g + (g >> 8)) >> 8;
        return 0xFF00_0000 | rb | (g << 8);
    }
    let b = ba * (255 - a);
    let a255 = a * 255;
    let weight = a255 + b;
    if weight == 0 {
        return 0;
    }
    let half = weight >> 1;
    let r = ((((fg >> 16) & 255) * a255 + ((bg >> 16) & 255) * b + half) / weight) << 16;
    let g = ((((fg >> 8) & 255) * a255 + ((bg >> 8) & 255) * b + half) / weight) << 8;
    let bl = ((fg & 255) * a255 + (bg & 255) * b + half) / weight;
    let w128 = weight + 128;
    let out_a = (w128 + (w128 >> 8)) >> 8;
    (out_a << 24) | r | g | bl
}
