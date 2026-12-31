//! Apple Liquid Glass theme system: 6 curated presets + 8-slot `Custom`,
//! 4 optical material profiles (`Clear`, `Frost`, `Prism`, `Subtle`),
//! decorative Accent Hue Shift (never mutating neutral surfaces or semantic statuses),
//! `Reduce transparency` & `Reduce motion`, and WCAG 2.2 contrast solvers.

pub mod paint;
pub mod persist;

pub use paint::{Accessibility, Paint};
pub use persist::{AppearanceSave, IniKeyStyle, atomic_patch_ini, atomic_write_bytes};

/// Canonical theme preset display names (`0..=5` presets + `6` = `Custom`).
pub const NAMES: [&str; 7] = [
    "Dark", "Light", "Violet", "Rose", "Ocean", "Forest", "Custom",
];

/// Canonical `[bg, panel, fg, accent]` base palettes (`0xRRGGBB`).
pub const PRESETS: [[u32; 4]; 6] = [
    [0x08_080a, 0x18_181c, 0xf6_f6f8, 0x78_b7ff], // Dark   · obsidian glass, cool Apple action blue
    [0xfa_fafd, 0xff_ffff, 0x18_1920, 0x06_63cd], // Light  · porcelain glass, deep sapphire
    [0x14_0e21, 0x21_172f, 0xf2_eaff, 0xb8_9aff], // Violet · amethyst glass
    [0x21_1018, 0x32_1a26, 0xff_eaf2, 0xff_9ac4], // Rose   · rose-quartz glass
    [0x0b_1724, 0x14_283b, 0xe6_f4ff, 0x73_caff], // Ocean  · deep-sea glass
    [0x0d_1c16, 0x19_2e24, 0xe8_fff0, 0x89_dbac], // Forest · emerald glass
];

/// Contrasting secondary categorical accent per preset (`slot 7`).
pub const SECONDARY_PRESETS: [u32; 6] = [
    0xff_9f5a, // Dark   · warm amber
    0xd9_683f, // Light  · terracotta
    0xff_a873, // Violet · peach
    0x7f_d4ff, // Rose   · sky cyan
    0xff_a86b, // Ocean  · amber
    0xff_a86b, // Forest · amber
];

/// Minimum supported logical UI scale percentage.
pub const UI_SCALE_MIN: u16 = 75;
/// Maximum supported logical UI scale percentage.
pub const UI_SCALE_MAX: u16 = 150;
/// Standard discrete UI scale stops (`Ctrl+Wheel` / Appearance Studio).
pub const UI_SCALE_STOPS: [u16; 7] = [75, 85, 95, 100, 110, 125, 150];

/// Steps `current` UI scale up (`delta > 0`) or down (`delta < 0`) along [`UI_SCALE_STOPS`].
pub fn step_ui_scale(current: u16, delta: i32) -> u16 {
    let cur = current.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
    match delta.cmp(&0) {
        std::cmp::Ordering::Greater => UI_SCALE_STOPS
            .iter()
            .copied()
            .find(|&s| s > cur)
            .unwrap_or(UI_SCALE_MAX),
        std::cmp::Ordering::Less => UI_SCALE_STOPS
            .iter()
            .rev()
            .copied()
            .find(|&s| s < cur)
            .unwrap_or(UI_SCALE_MIN),
        std::cmp::Ordering::Equal => cur,
    }
}

/// Curated Apple Liquid Glass optical preset profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GlassPreset {
    pub name: &'static str,
    pub opacity: u8,
    pub blur: u8,
    pub refraction: u8,
    pub dispersion: u8,
    pub depth: u8,
}

/// Curated Apple Liquid Glass optical profiles (`Clear`, `Frost`, `Prism`, `Subtle`).
pub const GLASS_PRESETS: [GlassPreset; 4] = [
    GlassPreset {
        name: "Clear",
        opacity: 8,
        blur: 26,
        refraction: 84,
        dispersion: 60,
        depth: 64,
    },
    GlassPreset {
        name: "Frost",
        opacity: 9,
        blur: 69,
        refraction: 72,
        dispersion: 52,
        depth: 58,
    },
    GlassPreset {
        name: "Prism",
        opacity: 6,
        blur: 14,
        refraction: 96,
        dispersion: 94,
        depth: 76,
    },
    GlassPreset {
        name: "Subtle",
        opacity: 22,
        blur: 78,
        refraction: 32,
        dispersion: 16,
        depth: 36,
    },
];

/// Total number of customizable element color slots:
/// `[0: BG, 1: Panel, 2: Text, 3: Accent, 4: Sidebar, 5: Controls, 6: Borders, 7: Secondary]`.
pub const COLOR_SLOT_COUNT: usize = 8;

/// Complete persisted theme & Liquid Glass optical configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Theme {
    /// `0..=5` preset index or `6` for `Custom`.
    pub index: u8,
    /// Decorative accent hue rotation in degrees (`-180..=180`). Never shifts neutral surfaces or statuses.
    pub hue_shift: i16,
    /// Background glass tint opacity (`0..=100`, default `9`).
    pub background_opacity: u8,
    /// Background Gaussian mipmap/backdrop blur (`0..=100`, default `69`).
    pub background_blur: u8,
    /// Curved squircle bevel lens refraction strength (`0..=100`, default `72`).
    pub glass_refraction: u8,
    /// Cauchy RGB spectral prism dispersion strength (`0..=100`, default `52`).
    pub glass_dispersion: u8,
    /// Optical glass thickness, bevel width, caustics, and specular rim (`0..=100`, default `58`).
    pub glass_depth: u8,
    /// Captures underlying windows via capture-safe borderless WGC (`WDA_NONE`) so every card,
    /// button, sidebar, modal, and window bevel physically bends and disperses live desktop content.
    pub live_desktop_refraction: bool,
    /// Disables spring/motion animations and snaps transitions immediately.
    pub reduce_motion: bool,
    /// Forces high-contrast opaque surfaces while preserving all optical slider values.
    pub reduce_transparency: bool,
    /// Base 4 element colors: `[BG, Panel, Text, Accent]` as `0xRRGGBB`.
    pub custom: [u32; 4],
    /// Extended 4 element group colors: `[Sidebar, Controls, Borders, Secondary]` as `0xRRGGBB`.
    pub custom_ext: [u32; 4],
    /// Bitmask (`bit 0..=3`) of which `custom_ext` slots have explicit user overrides.
    pub custom_ext_mask: u8,
}

impl Default for Theme {
    fn default() -> Self {
        let base = PRESETS[0];
        let ext = derive_ext(base, SECONDARY_PRESETS[0]);
        Self {
            index: 0,
            hue_shift: 0,
            background_opacity: 9,
            background_blur: 69,
            glass_refraction: 72,
            glass_dispersion: 52,
            glass_depth: 58,
            live_desktop_refraction: true,
            reduce_motion: false,
            reduce_transparency: false,
            custom: base,
            custom_ext: ext,
            custom_ext_mask: 0,
        }
    }
}

/// Derives `[Sidebar, Controls, Borders, Secondary]` from `[BG, Panel, Text, Accent]`.
///
/// Uses contrast-safe `blend(panel, fg, 0.075)` for Light-mode controls so recessed pill tracks
/// and inputs stay clearly visible on porcelain white cards.
pub fn derive_ext(base: [u32; 4], secondary: u32) -> [u32; 4] {
    let [bg, panel, fg, _accent] = base;
    let dark = is_dark(bg);
    let sidebar = if dark {
        blend(bg, panel, 0.65)
    } else {
        blend(bg, panel, 0.45)
    };
    let controls = if dark {
        blend(panel, fg, 0.085)
    } else {
        blend(panel, fg, 0.075)
    };
    let borders = blend(panel, fg, if dark { 0.34 } else { 0.28 });
    [sidebar, controls, borders, secondary]
}

impl Theme {
    /// Clamps all numeric fields to their valid documented ranges.
    pub fn clamped(mut self) -> Self {
        if self.index > 6 {
            self.index = 0;
        }
        self.hue_shift = self.hue_shift.clamp(-180, 180);
        self.background_opacity = self.background_opacity.min(100);
        self.background_blur = self.background_blur.min(100);
        self.glass_refraction = self.glass_refraction.min(100);
        self.glass_dispersion = self.glass_dispersion.min(100);
        self.glass_depth = self.glass_depth.min(100);
        self.custom_ext_mask &= 0x0f;
        for c in &mut self.custom {
            *c &= 0x00ff_ffff;
        }
        for c in &mut self.custom_ext {
            *c &= 0x00ff_ffff;
        }
        self
    }

    /// Returns the display name of the active theme preset (`"Dark"`..`"Custom"`).
    pub fn name(self) -> &'static str {
        NAMES
            .get(usize::from(self.index))
            .copied()
            .unwrap_or(NAMES[0])
    }

    /// True if the resolved base background has dark polarity.
    pub fn is_dark(self) -> bool {
        is_dark(self.palette()[0])
    }

    /// Applies one of the 4 curated optical presets (`0=Clear, 1=Frost, 2=Prism, 3=Subtle`).
    pub fn apply_glass_preset(&mut self, idx: usize) {
        if let Some(p) = GLASS_PRESETS.get(idx) {
            self.background_opacity = p.opacity;
            self.background_blur = p.blur;
            self.glass_refraction = p.refraction;
            self.glass_dispersion = p.dispersion;
            self.glass_depth = p.depth;
            self.reduce_transparency = false;
        }
    }

    /// Returns the index into [`GLASS_PRESETS`] if the current optical sliders match exactly.
    pub fn active_glass_preset(self) -> Option<usize> {
        if self.reduce_transparency {
            return None;
        }
        GLASS_PRESETS.iter().position(|p| {
            p.opacity == self.background_opacity
                && p.blur == self.background_blur
                && p.refraction == self.glass_refraction
                && p.dispersion == self.glass_dispersion
                && p.depth == self.glass_depth
        })
    }

    /// Returns the un-normalized base `[BG, Panel, Text, Accent]` colors for the current theme.
    pub fn original(self) -> [u32; 4] {
        if self.index == 6 {
            self.custom
        } else {
            PRESETS
                .get(usize::from(self.index))
                .copied()
                .unwrap_or(PRESETS[0])
        }
    }

    /// Returns normalized, WCAG-legible `[BG, Panel, Text, Accent]` with `hue_shift` applied to `Accent`.
    pub fn palette(self) -> [u32; 4] {
        let [bg, panel, fg, accent] = self.original();
        let dark = is_dark(bg);
        let normalize = |c| {
            let target_ink = if dark { 0x00ff_ffff } else { 0 };
            let anchor = if dark { 0x0b_111d } else { 0xf6_f8fb };
            let mut out = c;
            if self.index == 6 {
                for step in 1..=16 {
                    if ratio(out, target_ink) > 8.5 {
                        break;
                    }
                    out = blend(c, anchor, step as f32 / 16.0);
                }
            }
            out
        };
        let bg = normalize(bg);
        let panel = normalize(panel);
        [
            bg,
            panel,
            legible(fg, &[panel, bg]),
            hue(accent, self.hue_shift),
        ]
    }

    /// Selects one of the 6 curated color presets (`0..=5`), resetting `hue_shift` and extended overrides.
    pub fn apply_preset(&mut self, idx: u8) {
        let i = usize::from(idx.min(5));
        self.index = i as u8;
        self.hue_shift = 0;
        self.custom = PRESETS[i];
        self.custom_ext = derive_ext(PRESETS[i], SECONDARY_PRESETS[i]);
        self.custom_ext_mask = 0;
    }

    /// Copies the currently active resolved palette into `Custom` (`index = 6`) without changing visual appearance.
    pub fn copy_to_custom(&mut self) {
        let cur = self.resolved_colors();
        self.custom = [cur[0], cur[1], cur[2], cur[3]];
        self.custom_ext = [cur[4], cur[5], cur[6], cur[7]];
        self.hue_shift = 0;
        self.index = 6;
    }

    /// Returns all 8 resolved colors `[BG, Panel, Text, Accent, Sidebar, Controls, Borders, Secondary]`.
    pub fn resolved_colors(self) -> [u32; COLOR_SLOT_COUNT] {
        let [bg, panel, fg, accent] = self.palette();
        let sec_default = match self.index {
            6 => complementary_accent(panel, accent),
            i => SECONDARY_PRESETS
                .get(usize::from(i))
                .copied()
                .unwrap_or(SECONDARY_PRESETS[0]),
        };
        let mut ext = derive_ext([bg, panel, fg, accent], sec_default);
        if self.index == 6 {
            for (bit, (dst, src)) in ext.iter_mut().zip(self.custom_ext.iter()).enumerate() {
                if self.custom_ext_mask & (1 << bit) != 0 {
                    *dst = *src;
                }
            }
        }
        [bg, panel, fg, accent, ext[0], ext[1], ext[2], ext[3]]
    }

    /// Returns the resolved `0xRRGGBB` value of slot `0..=7`.
    pub fn color_slot(self, slot: usize) -> u32 {
        let all = self.resolved_colors();
        all[slot.min(COLOR_SLOT_COUNT - 1)]
    }

    /// Edits any of the 8 element-group colors directly, seamlessly transitioning to `Custom`
    /// while preserving every other element group's current color.
    pub fn set_color_slot(&mut self, slot: usize, rgb: u32) {
        let rgb = rgb & 0x00ff_ffff;
        if self.index != 6 {
            self.copy_to_custom();
        }
        match slot {
            0..=3 => self.custom[slot] = rgb,
            4..=7 => {
                let idx = slot - 4;
                self.custom_ext[idx] = rgb;
                self.custom_ext_mask |= 1 << idx;
            }
            _ => {}
        }
    }

    /// Clears a manual override on an extended slot (`4..=7`), returning it to automatic derivation.
    pub fn clear_custom_ext_slot(&mut self, slot: usize) {
        if let 4..=7 = slot {
            self.custom_ext_mask &= !(1 << (slot - 4));
        }
    }

    /// Returns true if the user explicitly overrode the `Borders` slot (`slot 6`) in `Custom` mode.
    pub fn has_custom_border(self) -> bool {
        self.index == 6 && (self.custom_ext_mask & (1 << 2)) != 0
    }

    /// Returns true if extended slot `4..=7` has a manual override active in `Custom` mode.
    pub fn has_custom_ext_slot(self, slot: usize) -> bool {
        if self.index != 6 || !(4..=7).contains(&slot) {
            return false;
        }
        (self.custom_ext_mask & (1 << (slot - 4))) != 0
    }
}

/// Computes exact WCAG 2.1/2.2 contrast ratio between two `0xRRGGBB` colors (`1.0..=21.0`).
pub fn ratio(a: u32, b: u32) -> f32 {
    let light = |c: u32| {
        let ch = |n: u32| {
            let x = f32::from(((c >> n) & 255) as u8) / 255.0;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0) + 0.05
    };
    let x = light(a);
    let y = light(b);
    x.max(y) / x.min(y)
}

/// Picks pure black (`0x000000`) or pure white (`0xFFFFFF`), whichever yields higher WCAG contrast against `fill`.
pub fn ink(fill: u32) -> u32 {
    if ratio(fill, 0) > ratio(fill, 0x00ff_ffff) {
        0
    } else {
        0x00ff_ffff
    }
}

/// Selects the smallest tone adjustment toward `ink(layers[0])` achieving `>= 4.6:1` WCAG AA+
/// contrast against every background layer in `layers`.
pub fn legible(color: u32, layers: &[u32]) -> u32 {
    let Some(&first) = layers.first() else {
        return color;
    };
    let text = ink(first);
    for n in 0..=32 {
        let c = blend(color, text, n as f32 / 32.0);
        if layers.iter().all(|bg| ratio(*bg, c) >= 4.6) {
            return c;
        }
    }
    text
}

/// Nudges `color` toward `toward` (falling back to black/white) until WCAG contrast against
/// `surface` meets `min_ratio`. Returns `color` untouched when it already passes.
pub fn ensure_contrast(color: u32, toward: u32, surface: u32, min_ratio: f32) -> u32 {
    if ratio(color, surface) >= min_ratio {
        return color;
    }
    for step in 1..=32 {
        let c = blend(color, toward, step as f32 / 32.0);
        if ratio(c, surface) >= min_ratio {
            return c;
        }
    }
    let fallback = ink(surface);
    for step in 1..=32 {
        let c = blend(color, fallback, step as f32 / 32.0);
        if ratio(c, surface) >= min_ratio {
            return c;
        }
    }
    fallback
}

/// Ensures `blend(base, c, mix)` meets `min_ratio` against `base` (accounting for Liquid Glass
/// backdrop bleed so rendered pixels pass WCAG 1.4.11 even after GPU/CPU glass compositing).
pub fn ensure_glass_contrast(raw: u32, toward: u32, base: u32, mix: f32, min_ratio: f32) -> u32 {
    if ratio(blend(base, raw, mix), base) >= min_ratio {
        return raw;
    }
    for step in 1..=32 {
        let c = blend(raw, toward, step as f32 / 32.0);
        if ratio(blend(base, c, mix), base) >= min_ratio {
            return c;
        }
    }
    let fallback = ink(base);
    for step in 1..=32 {
        let c = blend(raw, fallback, step as f32 / 32.0);
        if ratio(blend(base, c, mix), base) >= min_ratio {
            return c;
        }
    }
    fallback
}

/// Solves a primary/danger button fill color + text ink so BOTH the glass-composited fill vs
/// `card_bg` (`>= 3.05:1`) AND the button label vs glass-composited fill (`>= 4.9:1` WCAG AA with
/// specular-rim headroom) hold across Light/Dark, all optical profiles, and all hue rotations.
pub fn ensure_primary_button_fill(raw: u32, card_bg: u32, p_mix: f32) -> (u32, u32) {
    let mut fill = ensure_glass_contrast(raw, ink(card_bg), card_bg, p_mix, 3.10);
    let eff = blend(card_bg, fill, p_mix);
    let mut text_ink = ink(eff);
    if ratio(text_ink, eff) < 4.9 {
        let away_from_card = ink(card_bg);
        let desired_ink = ink(away_from_card);
        let mut solved = false;
        for step in 1..=32 {
            let cand = blend(fill, away_from_card, step as f32 / 32.0);
            let cand_eff = blend(card_bg, cand, p_mix);
            if ratio(desired_ink, cand_eff) >= 4.9 && ratio(cand_eff, card_bg) >= 3.05 {
                fill = cand;
                text_ink = desired_ink;
                solved = true;
                break;
            }
        }
        if !solved {
            let target = ink(text_ink);
            for step in 1..=32 {
                let cand = blend(fill, target, step as f32 / 32.0);
                let cand_eff = blend(card_bg, cand, p_mix);
                if ratio(text_ink, cand_eff) >= 4.9 && ratio(cand_eff, card_bg) >= 3.05 {
                    fill = cand;
                    break;
                }
            }
            text_ink = ink(blend(card_bg, fill, p_mix));
        }
    }
    (fill, text_ink)
}

/// Rotates decorative accent hue by `degrees` while preserving chroma span `(min, max)`.
/// Monochrome inputs fall back to a canonical chromatic seed (`#6DDBD9`) when rotated.
pub fn hue(color: u32, degrees: i16) -> u32 {
    if degrees % 360 == 0 {
        return color;
    }
    let ch = |shift: u32| f32::from(((color >> shift) & 255) as u8);
    let (r, g, b) = (ch(16), ch(8), ch(0));
    let hi = r.max(g).max(b);
    let lo = r.min(g).min(b);
    let delta = hi - lo;
    if delta < 1.0 {
        return hue(0x6d_dbd9, degrees);
    }
    let h = if (hi - r).abs() < f32::EPSILON {
        (g - b) / delta
    } else if (hi - g).abs() < f32::EPSILON {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    let wheel = (h + f32::from(degrees) / 60.0).rem_euclid(6.0);
    let x = lo + delta * (1.0 - (wheel % 2.0 - 1.0).abs());
    let (r, g, b) = match wheel as u8 {
        0 => (hi, x, lo),
        1 => (x, hi, lo),
        2 => (lo, hi, x),
        3 => (lo, x, hi),
        4 => (x, lo, hi),
        _ => (hi, lo, x),
    };
    ((r.round() as u32) << 16) | ((g.round() as u32) << 8) | b.round() as u32
}

/// Returns true if `rgb` has dark luminance polarity (`Rec.709 < 128`).
pub fn is_dark(rgb: u32) -> bool {
    let r = f32::from(((rgb >> 16) & 0xFF) as u8);
    let g = f32::from(((rgb >> 8) & 0xFF) as u8);
    let b = f32::from((rgb & 0xFF) as u8);
    (0.2126 * r + 0.7152 * g + 0.0722 * b) < 128.0
}

/// Converts `0xRRGGBB` to `(hue_deg 0..360, sat 0..=1, val 0..=1)`.
pub fn rgb_to_hsv(rgb: u32) -> (f32, f32, f32) {
    let r = f32::from(((rgb >> 16) & 0xFF) as u8) / 255.0;
    let g = f32::from(((rgb >> 8) & 0xFF) as u8) / 255.0;
    let b = f32::from((rgb & 0xFF) as u8) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-5 {
        0.0
    } else if (max - r).abs() < 1e-5 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-5 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max < 1e-5 { 0.0 } else { d / max };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// Converts `(hue_deg, sat, val)` to `0xRRGGBB`.
pub fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> u32 {
    let h = h_deg.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match (h / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let r = ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    let g = ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    let b = ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (r << 16) | (g << 8) | b
}

/// Linear channel interpolation between `a` and `b` at factor `t ∈ [0.0, 1.0]`.
pub fn blend(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| -> u32 {
        let av = f32::from(((a >> shift) & 0xFF) as u8);
        let bv = f32::from(((b >> shift) & 0xFF) as u8);
        (av + (bv - av) * t).round().clamp(0.0, 255.0) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn complementary_accent(panel: u32, accent: u32) -> u32 {
    let dark_panel = is_dark(panel);
    let shifted = hue(accent, 155);
    if shifted == accent {
        return if dark_panel { 0xff_9f5a } else { 0xd9_683f };
    }
    legible(shifted, &[panel])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_round_trips_colors_cleanly() {
        for rgb in [
            0x78_b7ff, 0xff_9ac4, 0x06_63cd, 0x18_181c, 0x00_0000, 0xff_ffff, 0x5e_ead4,
        ] {
            let (h, s, v) = rgb_to_hsv(rgb);
            let back = hsv_to_rgb(h, s, v);
            for shift in [16, 8, 0] {
                let a = ((rgb >> shift) & 0xFF) as i32;
                let b = ((back >> shift) & 0xFF) as i32;
                assert!((a - b).abs() <= 1, "rgb={rgb:06x} back={back:06x}");
            }
        }
    }

    #[test]
    fn all_presets_across_361_hue_angles_pass_wcag_and_preserve_semantic_status() {
        let acc = Accessibility::default();
        for preset in 0..=6u8 {
            let mut base_theme = Theme::default();
            if preset < 6 {
                base_theme.apply_preset(preset);
            } else {
                base_theme.index = 6;
                base_theme.custom = [0x00_0500, 0x2c_2c2c, 0xff_ffff, 0xff_ffff];
            }
            let base_paint = Paint::from_theme(base_theme, acc, true);
            for deg in -180..=180i16 {
                let mut t = base_theme;
                t.hue_shift = deg;
                let p = Paint::from_theme(t, acc, true);
                // Neutral surfaces & semantic statuses MUST remain invariant across hue shift.
                assert_eq!(p.bg, base_paint.bg);
                assert_eq!(p.panel, base_paint.panel);
                assert_eq!(p.fg, base_paint.fg);
                assert_eq!(p.ok, base_paint.ok);
                assert_eq!(p.warn, base_paint.warn);
                assert_eq!(p.err, base_paint.err);
                // Text & interactive controls must satisfy WCAG 2.2 AA / 1.4.11.
                assert!(ratio(p.fg, p.bg) >= 4.5, "preset={preset} deg={deg}");
                assert!(ratio(p.fg, p.panel) >= 4.5, "preset={preset} deg={deg}");
                assert!(
                    ratio(p.muted, p.card_bg()) >= 4.5,
                    "preset={preset} deg={deg}"
                );
                assert!(ratio(p.ctrl_border(), p.card_bg()) >= 3.0);
                assert!(ratio(p.accent_ui(), p.card_bg()) >= 3.0);
                let (btn_fill, btn_ink) = p.primary_button_colors(p.accent, p.card_bg());
                let eff = blend(p.card_bg(), btn_fill, 0.94);
                assert!(ratio(btn_ink, eff) >= 4.8);
                assert!(ratio(eff, p.card_bg()) >= 3.0);
            }
        }
    }

    #[test]
    fn hue_endpoints_are_consistent_and_light_controls_are_visible() {
        assert_eq!(hue(0x78_b7ff, -180), hue(0x78_b7ff, 180));
        assert_eq!(hue(0x78_b7ff, 0), 0x78_b7ff);
        let light_ext = derive_ext(PRESETS[1], SECONDARY_PRESETS[1]);
        assert_ne!(light_ext[1], PRESETS[1][1]);
    }
}
