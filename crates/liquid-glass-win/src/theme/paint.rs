//! Resolved per-frame semantic paint tokens and OS accessibility constraints.

use super::{Theme, blend, ensure_contrast, ensure_primary_button_fill, is_dark, legible};

/// Transient OS rendering constraints mirrored from Windows `UISettings` & `AccessibilitySettings`.
///
/// These constrain live rendering without ever overwriting the user's persisted preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accessibility {
    /// OS Transparency effects are disabled (`AdvancedEffectsEnabled == false`).
    pub solid: bool,
    /// OS Animations are disabled (`AnimationsEnabled == false`).
    pub still: bool,
    /// Windows High Contrast mode is active.
    pub high_contrast: bool,
}

/// Resolved, WCAG-verified per-frame color and rendering-mode tokens derived from [`Theme`] + [`Accessibility`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    /// Base window background (`0xRRGGBB`).
    pub bg: u32,
    /// Card / elevated panel tint (`0xRRGGBB`).
    pub panel: u32,
    /// Floating sidebar tint (`0xRRGGBB`).
    pub sidebar: u32,
    /// Recessed control / input / track tint (`0xRRGGBB`).
    pub raised: u32,
    /// Primary foreground text ink (WCAG >= 4.6:1 against `panel` and `bg`).
    pub fg: u32,
    /// Secondary muted text ink (WCAG >= 4.6:1 against `card_bg`, `panel`, and `bg`).
    pub muted: u32,
    /// Subtle hairline divider (`1px`).
    pub line: u32,
    /// Glass border / rim tint.
    pub edge: u32,
    /// Decorative hue-shifted accent color.
    pub accent: u32,
    /// Contrasting secondary categorical accent (e.g. chart comparison / family series).
    pub secondary: u32,
    /// True if user explicitly overrode the `Borders` slot (`slot 6`) in Custom mode.
    pub custom_border: bool,
    /// Normalized background opacity (`0.0..=1.0`).
    pub bg_opacity: f32,
    /// Fixed semantic OK / healthy color (never hue-shifted).
    pub ok: u32,
    /// Fixed semantic warning / pending color (never hue-shifted).
    pub warn: u32,
    /// Fixed semantic error / danger color (never hue-shifted).
    pub err: u32,
    /// Fixed semantic informational color (never hue-shifted).
    pub info: u32,
    /// Dark polarity (`true`) vs Light polarity (`false`).
    pub dark: bool,
    /// Effective solid-surface fallback (`reduce_transparency || acc.solid || acc.high_contrast || !layered`).
    pub solid: bool,
    /// True specifically when Windows OS disabled transparency or enabled High Contrast.
    pub os_solid: bool,
    /// True when Windows High Contrast is active.
    pub high_contrast: bool,
    /// Effective reduced motion (`reduce_motion || acc.still || acc.high_contrast`).
    pub still: bool,
}

impl Paint {
    /// Resolves a complete WCAG-verified [`Paint`] snapshot from `theme`, transient OS `acc`, and
    /// whether the window currently has an active `DirectComposition` layered surface (`layered`).
    pub fn from_theme(theme: Theme, acc: Accessibility, layered: bool) -> Self {
        let [bg, panel, fg, accent, sidebar, raised, edge, secondary] = theme.resolved_colors();
        let dark = is_dark(bg);
        let os_solid = acc.solid || acc.high_contrast;
        let solid = theme.reduce_transparency || os_solid || !layered;
        let still = theme.reduce_motion || acc.still || acc.high_contrast;
        let custom_border = theme.has_custom_border();
        let bg_opacity = f32::from(theme.background_opacity) / 100.0;
        let card_bg = if dark { blend(panel, fg, 0.025) } else { panel };
        let muted_raw = blend(fg, panel, if dark { 0.32 } else { 0.33 });
        let muted = legible(muted_raw, &[card_bg, panel, bg]);
        let line = if custom_border {
            blend(panel, edge, 0.56)
        } else {
            blend(panel, fg, if dark { 0.16 } else { 0.14 })
        };
        let ok_raw = if dark { 0x34_d399 } else { 0x0f_9d58 };
        let ok = ensure_contrast(ensure_contrast(ok_raw, fg, card_bg, 3.05), fg, bg, 3.05);
        let warn = legible(
            if dark { 0xfb_bf24 } else { 0xb4_5309 },
            &[card_bg, panel, bg],
        );
        let err = legible(
            if dark { 0xf8_7171 } else { 0xdc_2626 },
            &[card_bg, panel, bg],
        );
        let info = legible(
            if dark { 0x60_a5fa } else { 0x1d_4ed8 },
            &[card_bg, panel, bg],
        );
        Self {
            bg,
            panel,
            sidebar,
            raised,
            fg,
            muted,
            line,
            edge,
            accent,
            secondary,
            custom_border,
            bg_opacity,
            ok,
            warn,
            err,
            info,
            dark,
            solid,
            os_solid,
            high_contrast: acc.high_contrast,
            still,
        }
    }

    /// Elevated card surface color.
    pub fn card_bg(self) -> u32 {
        if self.dark {
            blend(self.panel, self.fg, 0.025)
        } else {
            self.panel
        }
    }

    /// Interactive control border meeting WCAG 1.4.11 (`>= 3.05:1`) against `card_bg`.
    pub fn ctrl_border(self) -> u32 {
        let raw = if self.custom_border {
            self.edge
        } else {
            blend(self.panel, self.fg, if self.dark { 0.39 } else { 0.48 })
        };
        ensure_contrast(raw, self.fg, self.card_bg(), 3.05)
    }

    /// Interactive control border meeting WCAG 1.4.11 (`>= 3.05:1`) against `bg`.
    pub fn bg_ctrl_border(self) -> u32 {
        let raw = if self.custom_border {
            self.edge
        } else {
            blend(self.bg, self.fg, if self.dark { 0.39 } else { 0.48 })
        };
        ensure_contrast(raw, self.fg, self.bg, 3.05)
    }

    /// Non-text interactive accent meeting WCAG 1.4.11 / 2.4.11 (`>= 3.05:1`) against `card_bg`
    /// and `bg`, protecting focus rings, active carets, and ON toggle tracks across all hue angles.
    pub fn accent_ui(self) -> u32 {
        let c = ensure_contrast(self.accent, self.fg, self.card_bg(), 3.05);
        ensure_contrast(c, self.fg, self.bg, 3.05)
    }

    /// Effective rendered interior surface of a regular glass element (exact match to `material.hlsl`
    /// and `Canvas::flatten_opaque`) so text contrast never inverts under custom colors.
    pub fn glass_surface(self, base: u32, tint: u32, tint_a: f32) -> u32 {
        if self.solid {
            tint
        } else {
            let mix = ((self.bg_opacity + 0.20).clamp(0.20, 1.0) * tint_a).clamp(0.0, 0.96);
            blend(base, tint, mix)
        }
    }

    /// Effective rendered interior surface of a `GlassKind::ActiveBlob` element (`kind == 2`).
    pub fn glass_blob_surface(self, base: u32, tint: u32, active: f32) -> u32 {
        if self.solid {
            tint
        } else {
            let mix = (0.24 + 0.44 * self.bg_opacity + active * 0.16).clamp(0.24, 0.84);
            blend(base, tint, mix)
        }
    }

    /// Returns `(fill_rgb, label_ink_rgb)` for a primary/danger crystal jewel button (`kind == 5`).
    pub fn primary_button_colors(self, raw_fill: u32, behind_bg: u32) -> (u32, u32) {
        let mix = if self.solid {
            1.0
        } else {
            (0.92 + 0.06 * (self.bg_opacity + 0.25).clamp(0.0, 1.0)).clamp(0.92, 0.98)
        };
        ensure_primary_button_fill(raw_fill, behind_bg, mix)
    }
}
