//! Image blitting (including opaque media plane bypass), Porter-Duff BGRA blending,
//! and pure-Rust PNG / BMP encoders.

use super::raster::blend_px;
use super::{Canvas, Rect, cmd_hash4};
use crate::error::{GlassError, Result};
use std::path::Path;

impl Canvas {
    /// Blits a `BGRA8` image scaled cleanly into logical rect `r`.
    /// When `split_planes` is active and `!skip_surfaces`, writes onto the translucent `surfaces` plane.
    pub fn blit_bgra(&mut self, r: Rect, src_w: u32, src_h: u32, bgra: &[u8]) {
        if self.split_planes && !self.skip_surfaces {
            self.writing_surfaces = true;
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            std::mem::swap(&mut self.ink_tiles, &mut self.surf_tiles);
            self.blit_plane(r, src_w, src_h, bgra);
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            std::mem::swap(&mut self.ink_tiles, &mut self.surf_tiles);
            self.writing_surfaces = false;
            return;
        }
        self.blit_plane(r, src_w, src_h, bgra);
    }

    /// Blits a `BGRA8` image directly onto the foreground `pixels` plane so photos, video stages,
    /// and media previews stay 100% opaque even at 0-9% Liquid Glass window opacity.
    pub fn blit_plane(&mut self, r: Rect, src_w: u32, src_h: u32, bgra: &[u8]) {
        if r.w <= 0.0
            || r.h <= 0.0
            || src_w == 0
            || src_h == 0
            || bgra.len() < (src_w as usize) * (src_h as usize) * 4
        {
            return;
        }
        let (clip_x0, clip_y0, clip_x1, clip_y1) = self.active_clip();
        let x0 = (self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize).max(clip_x0);
        let y0 = (self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize).max(clip_y0);
        let x1 = (self.sx(r.x + self.origin_x + r.w).clamp(0, self.w as i32) as usize).min(clip_x1);
        let y1 = (self.sx(r.y + self.origin_y + r.h).clamp(0, self.h as i32) as usize).min(clip_y1);
        let dw = x1.saturating_sub(x0);
        let dh = y1.saturating_sub(y0);
        if dw == 0 || dh == 0 {
            return;
        }

        // Fingerprint the image via strided sampling so dynamic video frames invalidate GPU ink tiles cleanly.
        let mut img_h = src_w ^ src_h.rotate_left(16);
        let step = (bgra.len() / 64).max(4) & !3;
        let mut off = 0usize;
        while off + 4 <= bgra.len() {
            let v = u32::from_le_bytes([bgra[off], bgra[off + 1], bgra[off + 2], bgra[off + 3]]);
            img_h = img_h.wrapping_mul(0x0100_0193) ^ v;
            off += step;
        }
        let ch = cmd_hash4(0x0E, x0, y0, x1, y1, img_h, bgra.len() as u32);
        self.mark_ink_rect_cmd(x0, y0, x1, y1, ch);

        let cw = self.w as usize;
        let sw = src_w as usize;
        let sh = src_h as usize;
        for dy in 0..dh {
            let sy = (dy * sh) / dh;
            let dst_row = (y0 + dy) * cw + x0;
            for dx in 0..dw {
                let sx = (dx * sw) / dw;
                let si = (sy * sw + sx) * 4;
                if let (Some(&b), Some(&g), Some(&rr), Some(&a), Some(dst)) = (
                    bgra.get(si),
                    bgra.get(si + 1),
                    bgra.get(si + 2),
                    bgra.get(si + 3),
                    self.pixels.get_mut(dst_row + dx),
                ) {
                    let rgb = (u32::from(rr) << 16) | (u32::from(g) << 8) | u32::from(b);
                    *dst = if a == 255 {
                        rgb | 0xFF00_0000
                    } else {
                        blend_px(*dst, rgb, a)
                    };
                }
            }
        }
    }

    /// Saves a CPU-flattened opaque PNG preview (`flatten_opaque(bg)`).
    pub fn save_png(&self, path: &Path, bg: u32) -> Result<()> {
        let flat = self.flatten_opaque(bg);
        write_rgb_png(path, self.w, self.h, &flat)
    }

    /// Saves the current `pixels` buffer as a 24-bit uncompressed BMP.
    pub fn save_bmp(&self, path: &Path) -> Result<()> {
        write_rgb_bmp(path, self.w, self.h, &self.pixels)
    }

    /// Saves an arbitrary `w × h` BGRA frame buffer (`0xAARRGGBB`) as a 24-bit BMP.
    pub fn save_composite(&self, path: &Path, frame: &[u32]) -> Result<()> {
        if frame.len() != (self.w as usize) * (self.h as usize) {
            return Err(GlassError::InvalidState(
                "composite frame size does not match canvas dimensions".into(),
            ));
        }
        write_rgb_bmp(path, self.w, self.h, frame)
    }
}

/// Porter-Duff `source-over` alpha composite onto a 4-byte straight-alpha `BGRA8` pixel slice.
pub fn blend_bgra_over(dst: &mut [u8], sb: u8, sg: u8, sr: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    let Some([db, dg, dr, da_ref]) = dst.first_chunk_mut::<4>() else {
        return;
    };
    if sa == 255 {
        *db = sb;
        *dg = sg;
        *dr = sr;
        *da_ref = 255;
        return;
    }
    let da = u32::from(*da_ref);
    let sa32 = u32::from(sa);
    let inv = 255 - sa32;
    let out_a = sa32 + (da * inv) / 255;
    if out_a == 0 {
        return;
    }
    let denom = out_a * 255;
    *db = ((u32::from(sb) * sa32 * 255 + u32::from(*db) * da * inv) / denom).min(255) as u8;
    *dg = ((u32::from(sg) * sa32 * 255 + u32::from(*dg) * da * inv) / denom).min(255) as u8;
    *dr = ((u32::from(sr) * sa32 * 255 + u32::from(*dr) * da * inv) / denom).min(255) as u8;
    *da_ref = out_a.min(255) as u8;
}

/// Pure-Rust zero-dependency 24-bit RGB PNG encoder (uncompressed DEFLATE stored blocks).
pub fn write_rgb_png(path: &Path, width: u32, height: u32, pixels: &[u32]) -> Result<()> {
    let w = width as usize;
    let h = height as usize;
    if pixels.len() < w * h {
        return Err(GlassError::InvalidState(
            "pixel buffer smaller than width * height".into(),
        ));
    }
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0); // Filter type 0 (None)
        let row = &pixels[y * w..y * w + w];
        for &px in row {
            raw.push(((px >> 16) & 0xFF) as u8);
            raw.push(((px >> 8) & 0xFF) as u8);
            raw.push((px & 0xFF) as u8);
        }
    }
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_last = offset + chunk_len >= raw.len();
        zlib.push(u8::from(is_last));
        zlib.extend_from_slice(&(chunk_len as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(chunk_len as u16)).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit RGB
    ihdr[9] = 2; // truecolor
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    push_png_chunk(&mut png, *b"IDAT", &zlib);
    push_png_chunk(&mut png, *b"IEND", &[]);
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, png)?;
    Ok(())
}

/// Pure-Rust zero-dependency 24-bit BGR BMP encoder.
pub fn write_rgb_bmp(path: &Path, width: u32, height: u32, pixels: &[u32]) -> Result<()> {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w * 3;
    let pad = (4 - (row_bytes % 4)) % 4;
    let img_size = ((row_bytes + pad) * h) as u32;
    let mut out = Vec::with_capacity(54 + img_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + img_size).to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0u8; 24]);
    for y in (0..h).rev() {
        for x in 0..w {
            let p = pixels.get(y * w + x).copied().unwrap_or(0);
            out.push((p & 0xFF) as u8);
            out.push(((p >> 8) & 0xFF) as u8);
            out.push(((p >> 16) & 0xFF) as u8);
        }
        out.extend(std::iter::repeat_n(0u8, pad));
    }
    if let Some(par) = path.parent() {
        std::fs::create_dir_all(par)?;
    }
    std::fs::write(path, out)?;
    Ok(())
}

fn png_crc32(kind: [u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn push_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&png_crc32(kind, data).to_be_bytes());
}
