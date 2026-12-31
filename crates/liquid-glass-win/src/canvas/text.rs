//! Dynamic Windows OS font loader (`Segoe UI`, `Consolas`, CJK fallbacks), embedded `BeyondSymbols.ttf`,
//! bounded-RAM `GlyphAtlas`, hit-testing, clipped/wrapped text rendering, and standalone CPU BGRA text baking.

use super::image::blend_bgra_over;
use super::raster::blend_px;
use super::{Canvas, Font, Rect, cmd_hash4};
use ab_glyph::{Font as _, FontRef, GlyphId, ScaleFont, point};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

/// Embedded MIT/DejaVu symbols font (arrows, math, geometric marks, currency, punctuation).
pub const FONT_SYMBOLS: &[u8] = include_bytes!("../../assets/BeyondSymbols.ttf");

/// Maximum coverage-atlas RAM before automatically evicting stale entries (prevents unbounded growth in 24/7 apps).
const MAX_ATLAS_BYTES: usize = 8 * 1024 * 1024;
const MAX_ATLAS_TABLES: usize = 64;

#[derive(Clone, Copy)]
pub(crate) struct CachedGlyph {
    pub(crate) advance: f32,
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) w: u16,
    pub(crate) h: u16,
    pub(crate) alpha_off: u32,
}

pub(crate) struct FontSizeCache {
    pub(crate) font_slot: u8,
    pub(crate) key_px: u32,
    pub(crate) ascent_plus_descent: f32,
    pub(crate) ascii: [Option<CachedGlyph>; 96],
    pub(crate) extra: Vec<(char, CachedGlyph)>,
}

impl FontSizeCache {
    fn new(font_slot: u8, key_px: u32, ascent_plus_descent: f32) -> Self {
        Self {
            font_slot,
            key_px,
            ascent_plus_descent,
            ascii: [None; 96],
            extra: Vec::new(),
        }
    }
}

pub(crate) struct GlyphAtlas {
    pub(crate) tables: Vec<FontSizeCache>,
    pub(crate) alpha_data: Vec<u8>,
}

impl GlyphAtlas {
    pub(crate) fn new() -> Self {
        Self {
            tables: Vec::with_capacity(24),
            alpha_data: Vec::with_capacity(64 * 1024),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.tables.clear();
        self.alpha_data.clear();
    }

    fn maybe_evict(&mut self) {
        if self.alpha_data.len() > MAX_ATLAS_BYTES || self.tables.len() > MAX_ATLAS_TABLES {
            self.clear();
        }
    }

    pub(crate) fn table_index(
        &mut self,
        fonts: &[FontRef<'static>; 5],
        custom: &[Option<FontRef<'static>>],
        font_slot: u8,
        key_px: u32,
        spx: f32,
    ) -> usize {
        if let Some(idx) = self
            .tables
            .iter()
            .position(|t| t.font_slot == font_slot && t.key_px == key_px)
        {
            return idx;
        }
        self.maybe_evict();
        let f_main = resolve_slot_font(fonts, custom, font_slot);
        let primary = f_main.as_scaled(em(f_main, spx));
        let idx = self.tables.len();
        self.tables.push(FontSizeCache::new(
            font_slot,
            key_px,
            primary.ascent() + primary.descent(),
        ));
        idx
    }

    #[inline]
    pub(crate) fn get_or_rasterize(
        &mut self,
        fonts: &[FontRef<'static>; 5],
        custom: &[Option<FontRef<'static>>],
        table_idx: usize,
        font_slot: u8,
        spx: f32,
        ch: char,
    ) -> CachedGlyph {
        let b = ch as u32;
        if let Some(tbl) = self.tables.get(table_idx) {
            if (32..128).contains(&b) {
                if let Some(g) = tbl.ascii[(b - 32) as usize] {
                    return g;
                }
            } else if let Some(&(_, g)) = tbl.extra.iter().find(|&&(c, _)| c == ch) {
                return g;
            }
        }

        let f_main = resolve_slot_font(fonts, custom, font_slot);
        let f_sym = &fonts[3];
        let primary = f_main.as_scaled(em(f_main, spx));
        let gid = primary.glyph_id(ch);
        let (use_font, use_gid, advance): (&FontRef<'static>, GlyphId, f32) = if gid.0 != 0 {
            (f_main, gid, primary.h_advance(gid))
        } else {
            let symbols = f_sym.as_scaled(em(f_sym, spx));
            let sg = symbols.glyph_id(ch);
            if sg.0 != 0 {
                (f_sym, sg, symbols.h_advance(sg))
            } else if let Some((_, fb, fg)) = resolve_fallback(ch) {
                (fb, fg, fb.as_scaled(em(fb, spx)).h_advance(fg))
            } else {
                let fallback_ch = if matches!(ch, '♥' | '♡') {
                    '*'
                } else {
                    ' '
                };
                let sp = primary.glyph_id(fallback_ch);
                (f_main, sp, primary.h_advance(sp))
            }
        };

        let cg = rasterize_glyph_into(use_font, use_gid, spx, advance, &mut self.alpha_data);
        if let Some(tbl) = self.tables.get_mut(table_idx) {
            if (32..128).contains(&b) {
                tbl.ascii[(b - 32) as usize] = Some(cg);
            } else {
                tbl.extra.push((ch, cg));
            }
        }
        cg
    }
}

fn resolve_slot_font<'a>(
    fonts: &'a [FontRef<'static>; 5],
    custom: &'a [Option<FontRef<'static>>],
    slot: u8,
) -> &'a FontRef<'static> {
    if slot < 5 {
        &fonts[usize::from(slot)]
    } else if let Some(Some(cf)) = custom.get(usize::from(slot - 5)) {
        cf
    } else {
        &fonts[0]
    }
}

fn windows_fonts_dir() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("Fonts")
}

/// Loads the first available font file from `%SystemRoot%\Fonts` among `candidates`.
pub fn load_windows_font_bytes(candidates: &[&str]) -> Option<Vec<u8>> {
    let dir = windows_fonts_dir();
    candidates
        .iter()
        .find_map(|file| std::fs::read(dir.join(file)).ok())
}

// Licensed through the user's OS; never embed proprietary Windows font files.
pub(crate) fn system_font(slot: usize) -> &'static [u8] {
    static REG: OnceLock<Vec<u8>> = OnceLock::new();
    static SEMI: OnceLock<Vec<u8>> = OnceLock::new();
    static BOLD: OnceLock<Vec<u8>> = OnceLock::new();
    static MONO: OnceLock<Vec<u8>> = OnceLock::new();
    let (cell, files): (&OnceLock<Vec<u8>>, &[&str]) = match slot {
        1 => (&SEMI, &["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"]),
        2 => (&BOLD, &["segoeuib.ttf", "seguisb.ttf", "arialbd.ttf"]),
        4 => (
            &MONO,
            &[
                "consola.ttf",
                "CascadiaMono.ttf",
                "lucon.ttf",
                "segoeui.ttf",
            ],
        ),
        _ => (&REG, &["segoeui.ttf", "arial.ttf", "tahoma.ttf"]),
    };
    cell.get_or_init(|| load_windows_font_bytes(files).unwrap_or_default())
}

fn fallback_fonts() -> &'static [FontRef<'static>] {
    static DATA: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    static REFS: OnceLock<Vec<FontRef<'static>>> = OnceLock::new();
    REFS.get_or_init(|| {
        let blobs = DATA.get_or_init(|| {
            let groups: [&[&str]; 4] = [
                &["YuGothM.ttc", "YuGothR.ttc", "meiryo.ttc", "msgothic.ttc"],
                &["msyh.ttc", "msyhl.ttc", "simhei.ttf"],
                &["malgun.ttf", "malgunsl.ttf"],
                &["segoeui.ttf", "arial.ttf", "consola.ttf"],
            ];
            groups
                .iter()
                .filter_map(|g| load_windows_font_bytes(g))
                .collect()
        });
        blobs
            .iter()
            .filter_map(|b| {
                FontRef::try_from_slice_and_index(b, 0)
                    .or_else(|_| FontRef::try_from_slice(b))
                    .ok()
            })
            .collect()
    })
}

fn resolve_fallback(ch: char) -> Option<(usize, &'static FontRef<'static>, GlyphId)> {
    for (i, f) in fallback_fonts().iter().enumerate() {
        let g = f.glyph_id(ch);
        if g.0 != 0 {
            return Some((100 + i, f, g));
        }
    }
    None
}

fn em<F: ab_glyph::Font>(face: &F, px: f32) -> f32 {
    px * face.height_unscaled() / face.units_per_em().unwrap_or(1000.0)
}

fn rasterize_glyph_into<F: ab_glyph::Font>(
    fref: &F,
    use_gid: GlyphId,
    spx: f32,
    advance: f32,
    atlas_buf: &mut Vec<u8>,
) -> CachedGlyph {
    let face = fref.as_scaled(em(fref, spx));
    let glyph = use_gid.with_scale_and_position(face.scale(), point(0.0, 0.0));
    if let Some(og) = fref.outline_glyph(glyph) {
        let bb = og.px_bounds();
        let gw = (bb.width().ceil() as usize).max(1);
        let gh = (bb.height().ceil() as usize).max(1);
        let off = atlas_buf.len();
        atlas_buf.resize(off + gw * gh, 0);
        if let Some(dst) = atlas_buf.get_mut(off..off + gw * gh) {
            og.draw(|gx, gy, cov| {
                if let Some(slot) = dst.get_mut((gy as usize) * gw + (gx as usize)) {
                    *slot = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            });
        }
        CachedGlyph {
            advance,
            left: bb.min.x.floor() as i32,
            top: bb.min.y.floor() as i32,
            w: gw.min(usize::from(u16::MAX)) as u16,
            h: gh.min(usize::from(u16::MAX)) as u16,
            alpha_off: off as u32,
        }
    } else {
        CachedGlyph {
            advance,
            left: 0,
            top: 0,
            w: 0,
            h: 0,
            alpha_off: 0,
        }
    }
}

impl Canvas {
    fn typeface(&self, font: Font, px: f32) -> Font {
        if self.split_planes
            && self.uniforms.opacity() < 0.36
            && matches!(font, Font::Regular)
            && px <= 13.5
        {
            Font::Semibold
        } else {
            font
        }
    }

    /// Measures logical width of `text` in DIPs.
    pub fn measure(&self, font: Font, px: f32, text: &str) -> f32 {
        self.run_span(font, px, text, f32::INFINITY, false).1
    }

    /// Returns the UTF-8 byte count that fits inside `width` DIPs (from start or from `tail`).
    pub fn fitting_bytes(&self, font: Font, px: f32, text: &str, width: f32, tail: bool) -> usize {
        self.run_span(font, px, text, width, tail).0
    }

    /// Maps logical horizontal offset `local_x` relative to the start of `text` to the nearest
    /// UTF-8 byte boundary (snapping at glyph midpoints for native caret placement).
    pub fn hit_test_text(&self, font: Font, px: f32, text: &str, local_x: f32) -> usize {
        if local_x <= 0.0 || text.is_empty() {
            return 0;
        }
        let font = self.typeface(font, px);
        let spx = px * self.scale;
        let key_px = (spx * 16.0).round() as u32;
        let font_slot = font.slot_index();
        let mut atlas = self.atlas.borrow_mut();
        let tidx = atlas.table_index(&self.fonts, &self.custom_fonts, font_slot, key_px, spx);
        let target_px = local_x * self.scale;
        let mut cx = 0.0f32;
        for (byte_idx, ch) in text.char_indices() {
            let g =
                atlas.get_or_rasterize(&self.fonts, &self.custom_fonts, tidx, font_slot, spx, ch);
            if target_px < cx + g.advance * 0.5 {
                return byte_idx;
            }
            cx += g.advance;
        }
        text.len()
    }

    fn run_span(&self, font: Font, px: f32, text: &str, width: f32, tail: bool) -> (usize, f32) {
        if text.is_empty() {
            return (0, 0.0);
        }
        let font = self.typeface(font, px);
        let spx = px * self.scale;
        let key_px = (spx * 16.0).round() as u32;
        let font_slot = font.slot_index();
        let mut atlas = self.atlas.borrow_mut();
        let tidx = atlas.table_index(&self.fonts, &self.custom_fonts, font_slot, key_px, spx);
        let max_px = width * self.scale;
        let mut cursor = 0.0f32;
        let mut bytes = 0;
        let mut chars = text.chars();
        while let Some(ch) = if tail {
            chars.next_back()
        } else {
            chars.next()
        } {
            let adv = atlas
                .get_or_rasterize(&self.fonts, &self.custom_fonts, tidx, font_slot, spx, ch)
                .advance;
            if cursor + adv > max_px {
                break;
            }
            cursor += adv;
            bytes += ch.len_utf8();
        }
        (bytes, cursor / self.scale)
    }

    /// Draws `text` onto the semantic ink plane at logical `(x, y)` respecting the active clip stack.
    pub fn text(&mut self, font: Font, px: f32, x: f32, y: f32, rgb: u32, text: &str) {
        let (cx0, cy0, cx1, cy1) = self.active_clip();
        self.text_clipped_bounds(
            font, px, x, y, cx0 as i32, cx1 as i32, cy0 as i32, cy1 as i32, rgb, text,
        );
    }

    /// Draws `text` starting at `(x, y)` hard-clipped to logical `clip` (intersected with clip stack).
    #[allow(clippy::too_many_arguments)]
    pub fn text_in_clip(
        &mut self,
        font: Font,
        px: f32,
        x: f32,
        y: f32,
        clip: Rect,
        rgb: u32,
        text: &str,
    ) {
        let sc = self.scale;
        let (acx0, acy0, acx1, acy1) = self.active_clip();
        let cx0 = (((clip.x + self.origin_x) * sc)
            .floor()
            .clamp(0.0, self.w as f32) as i32)
            .max(acx0 as i32);
        let cx1 = (((clip.x + clip.w + self.origin_x) * sc)
            .ceil()
            .clamp(0.0, self.w as f32) as i32)
            .min(acx1 as i32);
        let cy0 = (((clip.y + self.origin_y) * sc)
            .floor()
            .clamp(0.0, self.h as f32) as i32)
            .max(acy0 as i32);
        let cy1 = (((clip.y + clip.h + self.origin_y) * sc)
            .ceil()
            .clamp(0.0, self.h as f32) as i32)
            .min(acy1 as i32);
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        self.text_clipped_bounds(font, px, x, y, cx0, cx1, cy0, cy1, rgb, text);
    }

    #[allow(clippy::too_many_arguments)]
    fn text_clipped_bounds(
        &mut self,
        font: Font,
        px: f32,
        x: f32,
        y: f32,
        clip_x0: i32,
        clip_x1: i32,
        clip_y0: i32,
        clip_y1: i32,
        rgb: u32,
        text: &str,
    ) {
        if text.is_empty() || clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
            return;
        }
        let font = self.typeface(font, px);
        let spx = px * self.scale;
        let key_px = (spx * 16.0).round() as u32;
        let font_slot = font.slot_index();
        let mut atlas = self.atlas.borrow_mut();
        let tidx = atlas.table_index(&self.fonts, &self.custom_fonts, font_slot, key_px, spx);
        let asc_desc = atlas
            .tables
            .get(tidx)
            .map_or(spx * 0.6, |t| t.ascent_plus_descent);
        let baseline =
            ((y + self.origin_y) * self.scale + f32::midpoint(spx, asc_desc)).round() as i32;
        let start_cx = (x + self.origin_x) * self.scale;
        let mut cx = start_cx;
        let w = self.w as usize;
        let fg_rgb = rgb & 0x00FF_FFFF;
        let fg_opaque = fg_rgb | 0xFF00_0000;
        let mut dirty_x0 = usize::MAX;
        let mut dirty_y0 = usize::MAX;
        let mut dirty_x1 = 0usize;
        let mut dirty_y1 = 0usize;

        for ch in text.chars() {
            let g =
                atlas.get_or_rasterize(&self.fonts, &self.custom_fonts, tidx, font_slot, spx, ch);
            let gw = usize::from(g.w);
            let gh = usize::from(g.h);
            if gw > 0 && gh > 0 {
                let gx0 = cx.round() as i32 + g.left;
                let gy0 = baseline + g.top;
                let r0 = (clip_y0 - gy0).max(0) as usize;
                let r1 = (clip_y1 - gy0).min(gh as i32).max(0) as usize;
                let c0 = (clip_x0 - gx0).max(0) as usize;
                let c1 = (clip_x1 - gx0).min(gw as i32).max(0) as usize;
                if r0 < r1 && c0 < c1 {
                    let dx0 = (gx0 + c0 as i32) as usize;
                    let dx1 = (gx0 + c1 as i32) as usize;
                    let dy0 = (gy0 + r0 as i32) as usize;
                    let dy1 = (gy0 + r1 as i32) as usize;
                    dirty_x0 = dirty_x0.min(dx0);
                    dirty_y0 = dirty_y0.min(dy0);
                    dirty_x1 = dirty_x1.max(dx1);
                    dirty_y1 = dirty_y1.max(dy1);
                    let alpha_base = g.alpha_off as usize;
                    let alpha_buf = &atlas.alpha_data;
                    for row in r0..r1 {
                        let py = (gy0 + row as i32) as usize;
                        let src_start = alpha_base + row * gw + c0;
                        let (Some(dst_slice), Some(src_slice)) = (
                            self.pixels.get_mut(py * w + dx0..py * w + dx1),
                            alpha_buf.get(src_start..src_start + (c1 - c0)),
                        ) else {
                            continue;
                        };
                        for (dst, &a) in dst_slice.iter_mut().zip(src_slice) {
                            if a == 0 {
                                continue;
                            }
                            if a == 255 {
                                *dst = fg_opaque;
                            } else if *dst == 0 {
                                *dst = fg_rgb | (u32::from(a) << 24);
                            } else {
                                *dst = blend_px(*dst, rgb, a);
                            }
                        }
                    }
                }
            }
            cx += g.advance;
        }
        drop(atlas);
        if dirty_x0 < dirty_x1 && dirty_y0 < dirty_y1 {
            let draw_x_px = start_cx.round() as i32 as u32;
            let mut th = cmd_hash4(
                0x09,
                dirty_x0,
                dirty_y0,
                dirty_x1,
                dirty_y1,
                rgb ^ (u32::from(font_slot) << 24) ^ key_px,
                baseline as u32,
            );
            th = (th ^ u64::from(draw_x_px)).wrapping_mul(0x0000_0100_0000_01b3);
            for b in text.as_bytes() {
                th = (th ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
            self.mark_ink_rect_cmd(dirty_x0, dirty_y0, dirty_x1, dirty_y1, th);
        }
        if self.audit_labels && !text.trim().is_empty() {
            let left = x + self.origin_x;
            let width = ((cx - start_cx) / self.scale.max(0.5)).max(0.0);
            self.audit_text.push((
                Rect::new(left, y + self.origin_y, width, px),
                rgb,
                text.to_owned(),
            ));
        }
    }

    /// Draws ellipsis-clipped text inside `r`, centered vertically and optionally horizontally.
    pub fn text_clip(&mut self, font: Font, px: f32, r: Rect, rgb: u32, text: &str, center: bool) {
        let max_w = (r.w - 8.0).max(8.0);
        let (bytes, measured) = self.run_span(font, px, text, max_w, false);
        let shortened;
        let (shown, tw) = if bytes < text.len() {
            let room = (max_w - self.measure(font, px, "…")).max(4.0);
            let n = self.fitting_bytes(font, px, text, room, false);
            shortened = format!("{}…", text.get(..n).unwrap_or_default());
            (shortened.as_str(), self.measure(font, px, &shortened))
        } else {
            (text, measured)
        };
        let x = if center {
            r.x + ((r.w - tw) * 0.5).max(4.0)
        } else {
            r.x
        };
        let y = r.y + (r.h - px) * 0.5 - 1.0;
        self.text(font, px, x, y, rgb, shown);
    }

    /// Draws right-aligned text ending at `right_x`.
    pub fn text_right(&mut self, font: Font, px: f32, right_x: f32, y: f32, rgb: u32, text: &str) {
        let tw = self.measure(font, px, text);
        self.text(font, px, right_x - tw, y, rgb, text);
    }

    /// Draws multi-line word-wrapped text inside `r` up to `max_lines`, returning total lines drawn.
    #[allow(clippy::too_many_arguments)]
    pub fn text_wrapped(
        &mut self,
        font: Font,
        px: f32,
        r: Rect,
        line_h: f32,
        max_lines: usize,
        rgb: u32,
        text: &str,
    ) -> usize {
        if text.is_empty() || max_lines == 0 || r.w <= 8.0 {
            return 0;
        }
        let mut lines: Vec<String> = Vec::new();
        for paragraph in text.split('\n') {
            let mut current = String::new();
            for word in paragraph.split_whitespace() {
                if current.is_empty() {
                    current.push_str(word);
                } else {
                    let candidate = format!("{current} {word}");
                    if self.measure(font, px, &candidate) <= r.w {
                        current = candidate;
                    } else {
                        lines.push(std::mem::take(&mut current));
                        if lines.len() >= max_lines {
                            break;
                        }
                        current.push_str(word);
                    }
                }
            }
            if lines.len() >= max_lines {
                break;
            }
            if !current.is_empty() {
                lines.push(current);
            }
        }
        let count = lines.len().min(max_lines);
        for (i, line) in lines.iter().take(count).enumerate() {
            let y = r.y + i as f32 * line_h;
            self.text_clip(font, px, Rect::new(r.x, y, r.w, line_h), rgb, line, false);
        }
        count
    }
}

struct OwnedGlyph {
    left: i32,
    top: i32,
    w: usize,
    alpha: Vec<u8>,
}

fn rasterize_visible<F: ab_glyph::Font>(
    fref: &F,
    use_gid: GlyphId,
    spx: f32,
    left: f32,
    right: f32,
    extents: &mut (f32, f32),
) -> OwnedGlyph {
    if extents.1 <= left || extents.0 >= right {
        return OwnedGlyph {
            left: 0,
            top: 0,
            w: 0,
            alpha: Vec::new(),
        };
    }
    let face = fref.as_scaled(em(fref, spx));
    let glyph = use_gid.with_scale_and_position(face.scale(), point(0.0, 0.0));
    if let Some(og) = fref.outline_glyph(glyph) {
        let bb = og.px_bounds();
        *extents = (bb.min.x, bb.max.x);
        if bb.max.x <= left || bb.min.x >= right {
            return OwnedGlyph {
                left: 0,
                top: 0,
                w: 0,
                alpha: Vec::new(),
            };
        }
        let gw = (bb.width().ceil() as usize).max(1);
        let gh = (bb.height().ceil() as usize).max(1);
        let mut alpha = vec![0u8; gw * gh];
        og.draw(|gx, gy, cov| {
            if let Some(slot) = alpha.get_mut((gy as usize) * gw + (gx as usize)) {
                *slot = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        });
        OwnedGlyph {
            left: bb.min.x.floor() as i32,
            top: bb.min.y.floor() as i32,
            w: gw,
            alpha,
        }
    } else {
        *extents = (f32::INFINITY, f32::NEG_INFINITY);
        OwnedGlyph {
            left: 0,
            top: 0,
            w: 0,
            alpha: Vec::new(),
        }
    }
}

/// Blends anti-aliased centered Latin/Cyrillic/CJK text onto an arbitrary `w × h` straight-alpha
/// `BGRA8` buffer (ideal for offscreen texture baking such as watch faces and video overlays).
#[allow(clippy::too_many_arguments)]
pub fn draw_text_onto_bgra(
    bgra: &mut [u8],
    w: u32,
    h: u32,
    bold_font: bool,
    px: f32,
    center_x: f32,
    center_y: f32,
    rgb: u32,
    shadow: bool,
    text: &str,
) {
    if text.is_empty() || w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
        return;
    }
    let Ok(f_main) = FontRef::try_from_slice(system_font(if bold_font { 2 } else { 1 })) else {
        return;
    };
    let Ok(f_sym) = FontRef::try_from_slice(FONT_SYMBOLS) else {
        return;
    };
    let primary = f_main.as_scaled(em(&f_main, px));
    let symbols = f_sym.as_scaled(em(&f_sym, px));

    let plan = text.chars().map(|ch| {
        let gid = primary.glyph_id(ch);
        if gid.0 != 0 {
            (0usize, None, gid, primary.h_advance(gid))
        } else {
            let sg = symbols.glyph_id(ch);
            if sg.0 != 0 {
                (1, None, sg, symbols.h_advance(sg))
            } else if let Some((fi, fb, fg)) = resolve_fallback(ch) {
                (fi, Some(fb), fg, fb.as_scaled(em(fb, px)).h_advance(fg))
            } else {
                let sp = primary.glyph_id(' ');
                (0, None, sp, primary.h_advance(sp))
            }
        }
    });
    let total_w = plan
        .clone()
        .fold(0.0f32, |width, (_, _, _, advance)| width + advance);

    let start_x = center_x - total_w * 0.5;
    let baseline = (center_y + f32::midpoint(primary.ascent(), primary.descent())).round() as i32;
    let passes: [(i32, i32, u32, u8); 2] = if shadow {
        let sh = (px * 0.07).round().clamp(1.0, 4.0) as i32;
        [(sh, sh, 0x00_0000, 195), (0, 0, rgb, 255)]
    } else {
        [(0, 0, 0, 0), (0, 0, rgb, 255)]
    };

    let mut extents = HashMap::new();
    for (ox, oy, col, max_a) in passes {
        if max_a == 0 {
            continue;
        }
        let (sr, sg, sb) = (
            ((col >> 16) & 0xFF) as u8,
            ((col >> 8) & 0xFF) as u8,
            (col & 0xFF) as u8,
        );
        let mut cx = start_x;
        for (kind, fb_ref, gid, adv) in plan.clone() {
            let left = -cx.round() - ox as f32;
            let right = left + w as f32;
            let bb = extents
                .entry((kind, gid))
                .or_insert((f32::NEG_INFINITY, f32::INFINITY));
            let g = if let Some(fb) = fb_ref {
                rasterize_visible(fb, gid, px, left, right, bb)
            } else if kind == 1 {
                rasterize_visible(&f_sym, gid, px, left, right, bb)
            } else {
                rasterize_visible(&f_main, gid, px, left, right, bb)
            };
            if let Some(gh) = g.alpha.len().checked_div(g.w) {
                let gx0 = cx.round() as i32 + g.left + ox;
                let gy0 = baseline + g.top + oy;
                for row in 0..gh {
                    let py = gy0 + row as i32;
                    if py < 0 || py >= h as i32 {
                        continue;
                    }
                    let dst_row = (py as usize) * (w as usize) * 4;
                    let src_row = row * g.w;
                    for col_i in 0..g.w {
                        let px_i = gx0 + col_i as i32;
                        if px_i < 0 || px_i >= w as i32 {
                            continue;
                        }
                        if let Some(&cov) = g.alpha.get(src_row + col_i)
                            && cov > 0
                        {
                            let sa = ((u16::from(cov) * u16::from(max_a)) / 255) as u8;
                            let idx = dst_row + (px_i as usize) * 4;
                            if let Some(dst) = bgra.get_mut(idx..idx + 4) {
                                blend_bgra_over(dst, sb, sg, sr, sa);
                            }
                        }
                    }
                }
            }
            cx += adv;
        }
    }
}
