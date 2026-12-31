//! Plug-and-play Apple Liquid Glass 2026 **Appearance Studio** modal + floating 2D HSV Color
//! Popover with full 5-language localization (`En`, `Ru`, `Ja`, `Zh`, `Ko`).
//!
//! Includes:
//! - 6 curated presets + 8-slot `Custom` palette with gliding `ActiveBlob` selection pill
//! - Floating 2D HSV Color Popover with `opened_popup_this_frame` click-through guard, keyboard
//!   Tab trap, 12 surface/ink swatches, live hex editor, and role-aware WCAG contrast badge
//! - Base-accent-aligned Accent Hue Shift rainbow slider (`-180°..+180°`) + `Reset hue`
//! - 4 optical profiles (`Clear` / `Frost` / `Prism` / `Subtle`) + 5 optical sliders
//! - Windows Transparency pause hint (`p.os_solid`), Live Desktop Refraction, Reduce Transparency,
//!   Reduce Motion, optional UI Scale (`75%..150%`), single-step Undo, Reset Appearance, and Done.

use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::i18n::UiStrings;
use crate::theme::{
    COLOR_SLOT_COUNT, GLASS_PRESETS, NAMES, PRESETS, Paint, Theme, UI_SCALE_STOPS, blend,
    hsv_to_rgb, ink, legible, ratio, rgb_to_hsv,
};
use crate::ui::edit::{TextEditState, TextFilter, TextInputStyle};
use crate::ui::focus::FocusManager;
use crate::ui::modal::{ModalState, begin_modal, end_modal, rect_union};
use crate::ui::motion::stable_id;
use crate::ui::widgets::{
    ButtonStyle, UiKit, draw_btn, draw_segment, draw_slider, draw_text_input, draw_toggle,
};
use crate::window::InputState;

const SURFACE_SWATCHES: [u32; 12] = [
    0x08_080a, 0x18_181c, 0x0b_1724, 0x14_283b, 0x14_0e21, 0x21_1018, 0x0d_1c16, 0x1f_1b18,
    0x2c_2c34, 0xee_f2f7, 0xfa_fafd, 0xff_ffff,
];
const INK_SWATCHES: [u32; 12] = [
    0x78_b7ff, 0x06_63cd, 0x5e_ead4, 0x89_dbac, 0xb8_9aff, 0xff_9ac4, 0xff_9f5a, 0xfb_bf24,
    0xf8_7171, 0xff_ffff, 0xd8_dce6, 0x18_1920,
];
const HEX_FIELD_ID: u64 = 0x0a99_0001;

/// Configuration for [`draw_appearance_studio`].
#[derive(Clone, Copy, Debug)]
pub struct AppearanceConfig {
    /// Whether to display the `UI SCALE (CTRL + WHEEL)` segmented bar.
    pub show_ui_scale: bool,
    /// Theme restored when clicking `Reset appearance`.
    pub default_theme: Theme,
    /// UI scale percentage restored when clicking `Reset appearance`.
    pub default_ui_scale: u16,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            show_ui_scale: true,
            default_theme: Theme::default(),
            default_ui_scale: 100,
        }
    }
}

/// Persistent UI state owned by the application for the Appearance Studio modal.
#[derive(Clone, Debug, Default)]
pub struct AppearanceState {
    pub modal: ModalState,
    pub color_slot: usize,
    pub color_popup: Option<usize>,
    pub color_popup_backdrop_pressed: bool,
    pub picker_hsv: Option<(usize, f32, f32, f32)>,
    pub hex_edit: Option<TextEditState>,
    /// Single-step snapshot captured before Reset or Preset switch so users can Undo cleanly.
    pub undo_theme: Option<Theme>,
}

impl AppearanceState {
    /// Resets transient popover/drag state when closing Appearance Studio.
    pub fn reset_transient(&mut self) {
        self.modal.reset();
        self.color_popup = None;
        self.color_popup_backdrop_pressed = false;
        self.hex_edit = None;
    }

    /// Commits any in-progress `#RRGGBB` hex input onto `theme`.
    pub fn commit_hex(&mut self, theme: &mut Theme) -> bool {
        let Some(ed) = self.hex_edit.take() else {
            return false;
        };
        let hex = ed.text.trim().trim_start_matches('#');
        if hex.len() == 6
            && let Ok(val) = u32::from_str_radix(hex, 16)
        {
            let slot = self.color_slot.min(COLOR_SLOT_COUNT - 1);
            theme.set_color_slot(slot, val);
            let (h, s, v) = rgb_to_hsv(val);
            self.picker_hsv = Some((slot, h, s, v));
            return true;
        }
        false
    }

    /// Applies live valid 6-digit hex text while typing inside the Color Popover.
    pub fn sync_live_hex(&mut self, theme: &mut Theme) -> bool {
        let Some(ed) = self.hex_edit.as_ref() else {
            return false;
        };
        let hex = ed.text.trim().trim_start_matches('#');
        if hex.len() == 6
            && let Ok(val) = u32::from_str_radix(hex, 16)
        {
            let slot = self.color_slot.min(COLOR_SLOT_COUNT - 1);
            if theme.color_slot(slot) != val {
                theme.set_color_slot(slot, val);
                let (h, s, v) = rgb_to_hsv(val);
                self.picker_hsv = Some((slot, h, s, v));
                return true;
            }
        }
        false
    }

    /// Handles `Escape` cascade: hex edit -> color popover -> close modal (`true`).
    pub fn handle_escape(&mut self) -> bool {
        if self.hex_edit.take().is_some() {
            return false;
        }
        if self.color_popup.take().is_some() {
            return false;
        }
        self.reset_transient();
        true
    }
}

/// Outcome returned by [`draw_appearance_studio`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppearanceOutcome {
    /// True if the user closed Appearance Studio this frame (Done, `×`, or outside click).
    pub closed: bool,
    /// True if `theme` was modified this frame.
    pub theme_changed: bool,
    /// True if `ui_scale` was modified this frame.
    pub ui_scale_changed: bool,
}

fn slot_label(strings: &dyn UiStrings, slot: usize) -> &str {
    match slot {
        0 => strings.tr("Background"),
        1 => strings.tr("Panel"),
        2 => strings.tr("Text"),
        3 => strings.tr("Accent"),
        4 => strings.tr("Sidebar"),
        5 => strings.tr("Controls"),
        6 => strings.tr("Borders"),
        _ => strings.secondary_slot_label(),
    }
}

fn appearance_metrics(modal: Rect) -> (f32, f32, f32, f32, f32) {
    let pad = 22.0;
    let gap = 28.0;
    let col_w = (modal.w - pad * 2.0 - gap) * 0.5;
    let lx = modal.x + pad;
    let rx = lx + col_w + gap;
    let top_y = modal.y + 62.0;
    (pad, col_w, lx, rx, top_y)
}

fn color_chip_rect(modal: Rect, slot: usize) -> Rect {
    let (_, col_w, lx, _, top_y) = appearance_metrics(modal);
    let cw = (col_w - 8.0) * 0.5;
    #[allow(clippy::cast_precision_loss)]
    let col = (slot % 2) as f32;
    #[allow(clippy::cast_precision_loss)]
    let row = (slot / 2) as f32;
    Rect::new(lx + col * (cw + 8.0), top_y + 138.0 + row * 42.0, cw, 34.0)
}

fn color_popover_rect(modal: Rect, slot: usize, lw: f32, lh: f32) -> Rect {
    let chip = color_chip_rect(modal, slot);
    let pop_w = 324.0;
    let pop_h = 294.0;
    let x = (chip.x + chip.w + 12.0).clamp(14.0, (lw - pop_w - 14.0).max(14.0));
    let y = (chip.y - 54.0).clamp(14.0, (lh - pop_h - 14.0).max(14.0));
    Rect::new(x, y, pop_w, pop_h)
}

/// Draws the complete Apple Liquid Glass 2026 **Appearance Studio** modal and floating 2D HSV
/// Color Popover, updating `theme` and `ui_scale` live.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn draw_appearance_studio(
    state: &mut AppearanceState,
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    theme: &mut Theme,
    ui_scale: &mut u16,
    cfg: AppearanceConfig,
    strings: &dyn UiStrings,
    lw: f32,
    lh: f32,
    ime_preedit: Option<&str>,
    raw_inp: InputState,
) -> AppearanceOutcome {
    let mut out = AppearanceOutcome::default();
    let mw = 760.0f32.min((lw - 24.0).max(640.0));
    let mh = (if cfg.show_ui_scale {
        586.0f32
    } else {
        566.0f32
    })
    .min((lh - 24.0).max(480.0));

    let pre_modal = state.modal.clamped_rect(mw, mh, lw, lh);
    let active_pop_pre = state.color_popup.map(|s| {
        let slot = s.min(COLOR_SLOT_COUNT - 1);
        (slot, color_popover_rect(pre_modal, slot, lw, lh))
    });
    let pointer_on_chip = (0..COLOR_SLOT_COUNT)
        .any(|i| color_chip_rect(pre_modal, i).contains(raw_inp.mx, raw_inp.my));
    if raw_inp.pressed {
        if let Some((_, pop_r)) = active_pop_pre {
            state.color_popup_backdrop_pressed =
                !pop_r.contains(raw_inp.mx, raw_inp.my) && !pointer_on_chip;
        } else {
            state.color_popup_backdrop_pressed = false;
        }
    }
    let mut dismissed_pop_this_frame = false;
    if let Some((_, pop_r)) = active_pop_pre
        && raw_inp.clicked
        && state.color_popup_backdrop_pressed
        && kit.drag_slider.is_none()
        && !state.modal.is_dragging()
        && !pop_r.contains(raw_inp.mx, raw_inp.my)
        && !pointer_on_chip
    {
        if state.commit_hex(theme) {
            out.theme_changed = true;
        }
        state.color_popup = None;
        state.color_popup_backdrop_pressed = false;
        dismissed_pop_this_frame = true;
        kit.focus.clear();
    }

    let before_theme = *theme;
    let before_scale = *ui_scale;
    let has_pop = state.color_popup.is_some();
    let block_modal_body = has_pop || dismissed_pop_this_frame;
    let preset_key = NAMES
        .get(usize::from(theme.index))
        .copied()
        .unwrap_or("Dark");
    let modal_title = format!(
        "{}  ·  {}",
        strings.tr("Appearance"),
        strings.tr(preset_key)
    );
    let modal_raw_inp = if dismissed_pop_this_frame {
        raw_inp.masked()
    } else {
        raw_inp
    };

    let Some(frame) = begin_modal(
        &mut state.modal,
        kit,
        cv,
        p,
        1,
        &modal_title,
        mw,
        mh,
        lw,
        lh,
        block_modal_body,
        modal_raw_inp,
    ) else {
        if state.commit_hex(theme) {
            out.theme_changed = true;
        }
        state.reset_transient();
        out.closed = true;
        return out;
    };

    let modal = frame.rect;
    let inp = if block_modal_body {
        frame.input.masked()
    } else {
        frame.input
    };
    let (pad, col_w, lx, rx, top_y) = appearance_metrics(modal);
    cv.fill_ink(
        Rect::new(lx + col_w + 14.0, top_y, 1.0, (modal.h - 132.0).max(120.0)),
        p.line,
        140,
    );

    // ── Left Column: Presets + 8 Element Colors + optional UI Scale ──
    cv.text(
        Font::Semibold,
        11.0,
        lx,
        top_y,
        p.muted,
        strings.tr("THEME PRESET"),
    );
    let pw = (col_w - 16.0) / 3.0;
    let preset_rect = |i: u8| -> Rect {
        Rect::new(
            lx + f32::from(i % 3) * (pw + 8.0),
            top_y + 20.0 + f32::from(i / 3) * 40.0,
            pw,
            33.0,
        )
    };
    for i in 0..6u8 {
        let r = preset_rect(i);
        cv.register(r);
        if inp.clicked_in(r) {
            let _ = state.commit_hex(theme);
            state.undo_theme = Some(*theme);
            theme.apply_preset(i);
            if let Some(open_slot) = state.color_popup {
                let (h, s, v) = rgb_to_hsv(theme.color_slot(open_slot));
                state.picker_hsv = Some((open_slot, h, s, v));
            }
        }
    }
    let active_preset = (theme.custom_ext_mask == 0 && theme.index < 6).then_some(theme.index);

    for i in 0..6u8 {
        let r = preset_rect(i);
        let active = active_preset == Some(i);
        let hov = r.contains(inp.mx, inp.my);
        let ht = kit
            .anim
            .step(0xaa10 + u64::from(i), if hov { 1.0 } else { 0.0 }, 22.0);
        let pt = kit.anim.step(
            0xaa20 + u64::from(i),
            if hov && inp.down { 1.0 } else { 0.0 },
            34.0,
        );
        let dr = r.inflate(-pt + 0.25 * ht * (1.0 - pt));
        let fill = blend(p.raised, p.fg, 0.09 * ht);
        if p.solid {
            cv.rounded(dr, 9.0, fill, 255);
            if !active {
                let border = blend(p.ctrl_border(), p.fg, 0.16 * ht);
                cv.ring_alpha(dr, 9.0, 1.0, border, 255);
            }
        } else {
            cv.push_glass(
                dr,
                9.0,
                GlassCorner::Squircle,
                GlassKind::Button,
                1,
                fill,
                0.42,
                if active { 0.0 } else { ht },
                pt,
                0.0,
                0.80,
            );
        }
    }

    let prev_pr_vis = kit
        .anim
        .peek(0xaa50_0003)
        .unwrap_or(if active_preset.is_some() { 1.0 } else { 0.0 });
    let pr_vis = kit.anim.step(
        0xaa50_0003,
        if active_preset.is_some() { 1.0 } else { 0.0 },
        24.0,
    );
    let pr_snap = active_preset.is_some() && prev_pr_vis <= 0.02;
    let tgt_pcol = active_preset
        .map(|i| f32::from(i % 3))
        .or_else(|| kit.anim.spring_peek(0xaa50_0001))
        .unwrap_or(0.0);
    let tgt_prow = active_preset
        .map(|i| f32::from(i / 3))
        .or_else(|| kit.anim.spring_peek(0xaa50_0002))
        .unwrap_or(0.0);
    let (pcol_f, pvx) = kit
        .anim
        .spring_snap(0xaa50_0001, tgt_pcol, 330.0, 24.5, pr_snap);
    let (prow_f, pvy) = kit
        .anim
        .spring_snap(0xaa50_0002, tgt_prow, 330.0, 24.5, pr_snap);
    if pr_vis > 0.01 {
        let pmotion = (pvx.hypot(pvy) / 10.0).clamp(0.0, 1.0);
        let blob = Rect::new(
            lx + pcol_f * (pw + 8.0),
            top_y + 20.0 + prow_f * 40.0,
            pw,
            33.0,
        );
        let bfill = blend(p.raised, p.accent, 0.24);
        if p.solid {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let a = (255.0 * pr_vis).clamp(0.0, 255.0) as u8;
            cv.rounded(blob, 9.0, bfill, a);
            cv.ring_alpha(blob, 9.0, 1.6, p.accent_ui(), a);
        } else {
            cv.push_glass(
                blob,
                9.0,
                GlassCorner::Squircle,
                GlassKind::ActiveBlob,
                2,
                bfill,
                (0.60 - 0.18 * pmotion) * pr_vis,
                (0.35 + 0.50 * pmotion) * pr_vis,
                0.0,
                pr_vis,
                0.88 + 0.45 * pmotion,
            );
        }
    }

    for i in 0..6u8 {
        let r = preset_rect(i);
        let pr = PRESETS[usize::from(i)];
        let is_act = active_preset == Some(i);
        let hov = r.contains(inp.mx, inp.my);
        let card_bg = if is_act {
            p.glass_blob_surface(p.panel, blend(p.raised, p.accent, 0.24), 1.0)
        } else {
            p.glass_surface(
                p.panel,
                blend(p.raised, p.fg, if hov { 0.09 } else { 0.0 }),
                0.42,
            )
        };
        for (si, &sw_col) in pr.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            cv.fill_ink(
                Rect::new(r.x + 8.0 + si as f32 * 5.0, r.y + 10.0, 5.0, 13.0),
                sw_col,
                255,
            );
        }
        cv.ring_alpha(
            Rect::new(r.x + 7.5, r.y + 9.5, 21.0, 14.0),
            2.5,
            0.8,
            p.ctrl_border(),
            255,
        );
        cv.text_clip(
            if is_act {
                Font::Semibold
            } else {
                Font::Regular
            },
            12.0,
            Rect::new(r.x + 33.0, r.y, r.w - 37.0, r.h),
            legible(p.fg, &[card_bg]),
            strings.tr(NAMES[usize::from(i)]),
            false,
        );
    }

    cv.fill_ink(Rect::new(lx, top_y + 106.0, col_w, 1.0), p.line, 150);
    cv.text(
        Font::Semibold,
        11.0,
        lx,
        top_y + 118.0,
        p.muted,
        strings.tr("ELEMENT COLORS"),
    );

    let pop_blocks_ptr = state.color_popup.is_some_and(|open| {
        color_popover_rect(modal, open.min(COLOR_SLOT_COUNT - 1), lw, lh)
            .contains(raw_inp.mx, raw_inp.my)
    });
    let mut opened_popup_this_frame = false;
    for i in 0..COLOR_SLOT_COUNT {
        let r = color_chip_rect(modal, i);
        cv.register(r);
        let hov = r.contains(raw_inp.mx, raw_inp.my) && !pop_blocks_ptr;
        if raw_inp.clicked_in(r)
            && !pop_blocks_ptr
            && kit.drag_slider.is_none()
            && !state.modal.is_dragging()
        {
            let _ = state.commit_hex(theme);
            kit.focus.clear();
            if state.color_popup == Some(i) {
                state.color_popup = None;
            } else {
                state.color_slot = i;
                state.color_popup = Some(i);
                opened_popup_this_frame = true;
                let (h, s, v) = rgb_to_hsv(theme.color_slot(i));
                state.picker_hsv = Some((i, h, s, v));
            }
        }
        let open = state.color_popup == Some(i);
        let fill = if open {
            blend(p.raised, p.accent, 0.24)
        } else {
            blend(p.raised, p.fg, if hov { 0.09 } else { 0.0 })
        };
        if p.solid {
            cv.rounded(r, 9.0, fill, 255);
            cv.ring_alpha(
                r,
                9.0,
                if open { 1.5 } else { 1.0 },
                if open { p.accent_ui() } else { p.ctrl_border() },
                255,
            );
        } else {
            cv.push_glass(
                r,
                9.0,
                GlassCorner::Squircle,
                if open {
                    GlassKind::ActiveBlob
                } else {
                    GlassKind::Button
                },
                if open { 2 } else { 1 },
                fill,
                if open { 0.58 } else { 0.42 },
                if hov { 0.7 } else { 0.0 },
                0.0,
                if open { 1.0 } else { 0.0 },
                0.82,
            );
        }
        let chip_bg = if open {
            p.glass_blob_surface(p.panel, fill, 1.0)
        } else {
            p.glass_surface(p.panel, fill, 0.42)
        };
        let col = theme.color_slot(i);
        cv.dot(r.x + 15.0, r.y + r.h * 0.5, 6.0, col);
        cv.ring_alpha(
            Rect::new(r.x + 9.0, r.y + r.h * 0.5 - 6.0, 12.0, 12.0),
            6.0,
            0.9,
            p.ctrl_border(),
            255,
        );
        cv.text_clip(
            if open || hov {
                Font::Semibold
            } else {
                Font::Regular
            },
            12.0,
            Rect::new(r.x + 28.0, r.y, (r.w - 86.0).max(20.0), r.h),
            legible(p.fg, &[chip_bg]),
            slot_label(strings, i),
            false,
        );
        cv.text_right(
            Font::Mono,
            10.0,
            r.x + r.w - 9.0,
            r.y + 11.0,
            if open {
                legible(p.accent, &[chip_bg])
            } else {
                legible(p.muted, &[chip_bg])
            },
            &format!("#{col:06X}"),
        );
    }

    if cfg.show_ui_scale {
        let scale_y = top_y + 324.0;
        cv.fill_ink(Rect::new(lx, top_y + 312.0, col_w, 1.0), p.line, 150);
        cv.text(
            Font::Semibold,
            11.0,
            lx,
            scale_y,
            p.muted,
            strings.tr("UI SCALE (CTRL + WHEEL)"),
        );
        let labels: Vec<String> = UI_SCALE_STOPS.iter().map(|s| format!("{s}%")).collect();
        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let cur_sc = UI_SCALE_STOPS
            .iter()
            .position(|&s| s == *ui_scale)
            .unwrap_or(2);
        if let Some(idx) = draw_segment(
            kit,
            cv,
            p,
            Rect::new(lx, scale_y + 20.0, col_w, 32.0),
            &label_refs,
            cur_sc,
            inp,
        ) {
            *ui_scale = UI_SCALE_STOPS[idx];
        }
    }

    // ── Right Column: Decorative Accent Hue Shift + Apple Liquid Glass Optics ──
    let mut ry = top_y;
    let hue_val = theme.hue_shift;
    let hue_lbl = format!("{}  {hue_val:+}°", strings.tr("Accent hue"));
    cv.text(Font::Semibold, 12.5, rx, ry, p.fg, &hue_lbl);
    let dot_x = rx + cv.measure(Font::Semibold, 12.5, &hue_lbl) + 14.0;
    cv.dot(dot_x, ry + 7.5, 5.5, p.accent);
    cv.ring_alpha(
        Rect::new(dot_x - 5.5, ry + 2.0, 11.0, 11.0),
        5.5,
        0.9,
        p.ctrl_border(),
        255,
    );
    if hue_val != 0
        && draw_btn(
            kit,
            cv,
            p,
            Rect::new(rx + col_w - 88.0, ry - 4.0, 88.0, 24.0),
            strings.tr("Reset hue"),
            ButtonStyle::Secondary,
            inp,
        )
    {
        theme.hue_shift = 0;
    }

    let hue_bar_r = Rect::new(rx, ry + 22.0, col_w, 14.0);
    cv.register(hue_bar_r);
    let hue_dx = kit.focus.take_slider_x(hue_bar_r);
    if hue_dx != 0 {
        theme.hue_shift = (theme.hue_shift + i16::from(hue_dx) * 10).clamp(-180, 180);
    }
    if let Some(to_max) = kit.focus.take_slider_endpoint(hue_bar_r) {
        theme.hue_shift = if to_max { 180 } else { -180 };
    }
    let (orig_h, orig_s, _) = rgb_to_hsv(theme.original()[3]);
    let base_accent_h = if orig_s < 0.05 {
        rgb_to_hsv(0x6d_dbd9).0
    } else {
        orig_h
    };
    let bar_start_deg = (base_accent_h - 180.0).rem_euclid(360.0);
    cv.hue_bar(hue_bar_r, 7.0, bar_start_deg);
    cv.ring_alpha(hue_bar_r, 7.0, 0.9, p.ctrl_border(), 255);
    let hue_t = ((f32::from(theme.hue_shift) + 180.0) / 360.0).clamp(0.0, 1.0);
    let hkx = (hue_bar_r.x + hue_bar_r.w * hue_t)
        .clamp(hue_bar_r.x + 8.2, hue_bar_r.x + hue_bar_r.w - 8.2);
    let hky = hue_bar_r.y + hue_bar_r.h * 0.5;
    cv.dot(hkx, hky, 7.2, 0xff_ffff);
    cv.ring_alpha(
        Rect::new(hkx - 8.2, hky - 8.2, 16.4, 16.4),
        8.2,
        1.3,
        0x10_141c,
        220,
    );
    cv.ring(
        Rect::new(hkx - 7.0, hky - 7.0, 14.0, 14.0),
        7.0,
        1.5,
        p.accent,
    );
    let hue_id = stable_id(0xaa00, "accent_hue");
    if inp.pressed && hue_bar_r.contains(inp.mx, inp.my) {
        kit.drag_slider = Some(hue_id);
    }
    if inp.down && kit.drag_slider == Some(hue_id) {
        let frac = ((inp.mx - hue_bar_r.x) / hue_bar_r.w.max(1.0)).clamp(0.0, 1.0);
        #[allow(clippy::cast_possible_truncation)]
        {
            theme.hue_shift = ((frac * 360.0 - 180.0).round() as i16).clamp(-180, 180);
        }
    }
    ry += 48.0;

    cv.fill_ink(Rect::new(rx, ry - 4.0, col_w, 1.0), p.line, 140);
    cv.text(
        Font::Semibold,
        11.0,
        rx,
        ry + 4.0,
        p.muted,
        strings.tr("APPLE LIQUID GLASS OPTICS"),
    );
    ry += 22.0;

    let g_names: [&str; 4] = [
        strings.tr(GLASS_PRESETS[0].name),
        strings.tr(GLASS_PRESETS[1].name),
        strings.tr(GLASS_PRESETS[2].name),
        strings.tr(GLASS_PRESETS[3].name),
    ];
    let os_solid = p.solid && !theme.reduce_transparency;
    let active_gp = if p.solid {
        usize::MAX
    } else {
        theme.active_glass_preset().unwrap_or(usize::MAX)
    };
    let gp_inp = if os_solid { inp.masked() } else { inp };
    if let Some(idx) = draw_segment(
        kit,
        cv,
        p,
        Rect::new(rx, ry, col_w, 30.0),
        &g_names,
        active_gp,
        gp_inp,
    ) {
        theme.apply_glass_preset(idx);
    }
    if os_solid {
        let len_after = cv.controls.len();
        cv.controls
            .truncate(len_after.saturating_sub(g_names.len()));
    }
    ry += 38.0;

    let optics_paused = p.solid || theme.background_opacity >= 100;
    {
        let mut v = f32::from(theme.background_opacity);
        let txt = format!("{}%", theme.background_opacity);
        if !p.solid
            && draw_slider(
                kit,
                cv,
                p,
                stable_id(0xaa00, "bg_opacity"),
                Rect::new(rx, ry, col_w, 34.0),
                strings.tr("Background opacity"),
                &txt,
                &mut v,
                0.0,
                100.0,
                inp,
            )
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                theme.background_opacity = v.round().clamp(0.0, 100.0) as u8;
            }
        } else if p.solid {
            let pause_note = if os_solid {
                format!("{} · {txt}", strings.tr("Paused by Windows Transparency"))
            } else {
                format!("{} · {txt}", strings.tr("Background opacity"))
            };
            cv.text_clip(
                Font::Semibold,
                12.0,
                Rect::new(rx, ry + 6.0, col_w, 22.0),
                p.muted,
                &pause_note,
                false,
            );
        }
    }
    ry += 42.0;

    let opt_sliders: [(&'static str, &'static str, u8); 4] = [
        ("bg_blur", "Background blur", theme.background_blur),
        ("glass_refraction", "Refraction", theme.glass_refraction),
        (
            "glass_dispersion",
            "Dispersion (RGB prism)",
            theme.glass_dispersion,
        ),
        ("glass_depth", "Glass depth & rim", theme.glass_depth),
    ];
    for (idx, (id, key, cur)) in opt_sliders.into_iter().enumerate() {
        let lbl = strings.tr(key);
        if optics_paused {
            cv.text(Font::Semibold, 12.0, rx, ry + 7.0, p.muted, lbl);
            cv.text_right(
                Font::Mono,
                11.5,
                rx + col_w,
                ry + 7.0,
                p.muted,
                &format!("{cur}%"),
            );
        } else {
            let mut f = f32::from(cur);
            let txt = format!("{cur}%");
            if draw_slider(
                kit,
                cv,
                p,
                stable_id(0xaa00, id),
                Rect::new(rx, ry, col_w, 34.0),
                lbl,
                &txt,
                &mut f,
                0.0,
                100.0,
                inp,
            ) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let nv = f.round().clamp(0.0, 100.0) as u8;
                match idx {
                    0 => theme.background_blur = nv,
                    1 => theme.glass_refraction = nv,
                    2 => theme.glass_dispersion = nv,
                    _ => theme.glass_depth = nv,
                }
            }
        }
        ry += 42.0;
    }

    ry += 6.0;
    cv.fill_ink(Rect::new(rx, ry, col_w, 1.0), p.line, 150);
    ry += 10.0;

    if draw_toggle(
        kit,
        cv,
        p,
        Rect::new(rx, ry, col_w, 28.0),
        strings.tr("Live desktop refraction (GPU)"),
        theme.live_desktop_refraction,
        inp,
    ) {
        theme.live_desktop_refraction = !theme.live_desktop_refraction;
    }
    ry += 30.0;
    if draw_toggle(
        kit,
        cv,
        p,
        Rect::new(rx, ry, col_w, 28.0),
        strings.tr("Reduce transparency"),
        theme.reduce_transparency,
        inp,
    ) {
        theme.reduce_transparency = !theme.reduce_transparency;
    }
    ry += 30.0;
    if draw_toggle(
        kit,
        cv,
        p,
        Rect::new(rx, ry, col_w, 28.0),
        strings.tr("Reduce motion"),
        theme.reduce_motion,
        inp,
    ) {
        theme.reduce_motion = !theme.reduce_motion;
    }

    // ── Footer: Reset appearance (+ optional Undo) + Done ──
    let foot_y = modal.y + modal.h - 50.0;
    cv.fill_ink(
        Rect::new(modal.x + pad, foot_y - 12.0, modal.w - pad * 2.0, 1.0),
        p.line,
        180,
    );
    if draw_btn(
        kit,
        cv,
        p,
        Rect::new(modal.x + pad, foot_y, 148.0, 34.0),
        strings.tr("Reset appearance"),
        ButtonStyle::Secondary,
        inp,
    ) {
        let _ = state.commit_hex(theme);
        state.undo_theme = Some(*theme);
        *theme = cfg.default_theme;
        *ui_scale = cfg.default_ui_scale;
        state.color_popup = None;
    }
    if state.undo_theme.is_some()
        && draw_btn(
            kit,
            cv,
            p,
            Rect::new(modal.x + pad + 158.0, foot_y, 92.0, 34.0),
            strings.tr("Undo"),
            ButtonStyle::Secondary,
            inp,
        )
        && let Some(prev) = state.undo_theme.take()
    {
        *theme = prev;
        state.color_popup = None;
    }
    if draw_btn(
        kit,
        cv,
        p,
        Rect::new(modal.x + modal.w - pad - 108.0, foot_y, 108.0, 34.0),
        strings.tr("Done"),
        ButtonStyle::Primary,
        inp,
    ) {
        let _ = state.commit_hex(theme);
        state.reset_transient();
        kit.focus.clear();
        out.closed = true;
    }

    // ── Floating 2D HSV Color Popover ──
    if !out.closed
        && let Some(slot_raw) = state.color_popup
    {
        let slot = slot_raw.min(COLOR_SLOT_COUNT - 1);
        let pop = color_popover_rect(modal, slot, lw, lh);
        state.modal.rect = Some(rect_union(modal, pop));
        let pop_inp = if opened_popup_this_frame {
            raw_inp.masked()
        } else if kit.drag_slider.is_some() || state.modal.is_dragging() {
            InputState {
                clicked: false,
                ..raw_inp
            }
        } else {
            raw_inp
        };
        FocusManager::trap_controls(cv);
        draw_color_popover(
            state,
            kit,
            cv,
            p,
            theme,
            strings,
            slot,
            pop,
            ime_preedit,
            pop_inp,
        );
    }

    end_modal(cv);
    out.theme_changed |= *theme != before_theme;
    out.ui_scale_changed |= *ui_scale != before_scale;
    out
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn draw_color_popover(
    state: &mut AppearanceState,
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    theme: &mut Theme,
    strings: &dyn UiStrings,
    slot: usize,
    pop: Rect,
    ime_preedit: Option<&str>,
    inp: InputState,
) {
    let close_r = Rect::new(pop.x + pop.w - 42.0, pop.y + 10.0, 26.0, 24.0);
    if inp.clicked_in(close_r) {
        let _ = state.commit_hex(theme);
        state.color_popup = None;
        kit.focus.clear();
        return;
    }

    if !p.solid {
        cv.snapshot_backdrop_region(pop);
    }
    cv.cut_ink(pop, 16.0);
    let pop_bg = if p.dark {
        blend(p.panel, p.bg, 0.10)
    } else {
        0xff_ffff
    };
    cv.rounded(pop, 16.0, pop_bg, 255);
    if p.solid {
        cv.ring_alpha(pop, 16.0, 1.25, p.accent_ui(), 255);
    } else {
        cv.push_glass(
            pop,
            16.0,
            GlassCorner::Squircle,
            GlassKind::Modal,
            3,
            pop_bg,
            0.76,
            0.0,
            0.0,
            0.65,
            1.15,
        );
    }

    let prev_z = cv.glass_z_boost;
    cv.glass_z_boost = 11;
    let pad = 16.0;
    let ix = pop.x + pad;
    let iw = pop.w - pad * 2.0;
    let cur_rgb = theme.color_slot(slot);

    cv.dot(ix + 7.0, pop.y + 22.0, 6.0, cur_rgb);
    cv.ring_alpha(
        Rect::new(ix + 1.0, pop.y + 16.0, 12.0, 12.0),
        6.0,
        0.9,
        p.ctrl_border(),
        255,
    );
    cv.text(
        Font::Semibold,
        14.0,
        ix + 20.0,
        pop.y + 13.5,
        p.fg,
        slot_label(strings, slot),
    );
    let _ = draw_btn(kit, cv, p, close_r, "×", ButtonStyle::Secondary, inp);

    let (mut h, mut s, mut v) = match state.picker_hsv {
        Some((sl, hh, ss, vv)) if sl == slot => (hh, ss, vv),
        _ => {
            let (hh, ss, vv) = rgb_to_hsv(cur_rgb);
            state.picker_hsv = Some((slot, hh, ss, vv));
            (hh, ss, vv)
        }
    };

    // 2D Saturation/Value square.
    let sv_r = Rect::new(ix, pop.y + 44.0, iw, 114.0);
    cv.register(sv_r);
    cv.register_continuous_zone(sv_r);
    let (dx, dy) = kit.focus.take_slider_xy(sv_r);
    if dx != 0 || dy != 0 {
        s = (s + f32::from(dx) * 0.10).clamp(0.0, 1.0);
        v = (v + f32::from(dy) * 0.10).clamp(0.0, 1.0);
        state.picker_hsv = Some((slot, h, s, v));
        theme.set_color_slot(slot, hsv_to_rgb(h, s, v));
    }
    cv.hsv_square(sv_r, h, 8.0);
    cv.ring_alpha(sv_r, 8.0, 1.0, p.ctrl_border(), 255);
    let sv_id = stable_id(0xaa00, "hsv_sv");
    if inp.pressed && sv_r.contains(inp.mx, inp.my) {
        let _ = state.commit_hex(theme);
        kit.drag_slider = Some(sv_id);
    }
    if inp.down && kit.drag_slider == Some(sv_id) {
        s = ((inp.mx - sv_r.x) / sv_r.w.max(1.0)).clamp(0.0, 1.0);
        v = (1.0 - (inp.my - sv_r.y) / sv_r.h.max(1.0)).clamp(0.0, 1.0);
        state.picker_hsv = Some((slot, h, s, v));
        theme.set_color_slot(slot, hsv_to_rgb(h, s, v));
    }
    let sx = (sv_r.x + s * sv_r.w).clamp(sv_r.x + 7.6, sv_r.x + sv_r.w - 7.6);
    let sy = (sv_r.y + (1.0 - v) * sv_r.h).clamp(sv_r.y + 7.6, sv_r.y + sv_r.h - 7.6);
    cv.dot(sx, sy, 6.0, hsv_to_rgb(h, s, v));
    cv.ring_alpha(
        Rect::new(sx - 7.4, sy - 7.4, 14.8, 14.8),
        7.4,
        1.3,
        0x10_141c,
        225,
    );
    cv.ring(
        Rect::new(sx - 6.2, sy - 6.2, 12.4, 12.4),
        6.2,
        1.6,
        0xff_ffff,
    );

    // Hue bar.
    let hb_r = Rect::new(ix, pop.y + 168.0, iw, 14.0);
    cv.register(hb_r);
    let h_dx = kit.focus.take_slider_x(hb_r);
    if h_dx != 0 {
        h = (h + f32::from(h_dx) * 15.0).rem_euclid(360.0);
        state.picker_hsv = Some((slot, h, s, v));
        theme.set_color_slot(slot, hsv_to_rgb(h, s, v));
    }
    cv.hue_bar(hb_r, 7.0, 0.0);
    let hb_id = stable_id(0xaa00, "hsv_hue");
    if inp.pressed && hb_r.contains(inp.mx, inp.my) {
        let _ = state.commit_hex(theme);
        kit.drag_slider = Some(hb_id);
    }
    if inp.down && kit.drag_slider == Some(hb_id) {
        h = (((inp.mx - hb_r.x) / hb_r.w.max(1.0)).clamp(0.0, 1.0) * 359.5).clamp(0.0, 359.5);
        state.picker_hsv = Some((slot, h, s, v));
        theme.set_color_slot(slot, hsv_to_rgb(h, s, v));
    }
    let hx = (hb_r.x + (h / 360.0) * hb_r.w).clamp(hb_r.x + 7.8, hb_r.x + hb_r.w - 7.8);
    let hcy = hb_r.y + 7.0;
    cv.dot(hx, hcy, 7.0, 0xff_ffff);
    cv.ring_alpha(
        Rect::new(hx - 7.8, hcy - 7.8, 15.6, 15.6),
        7.8,
        1.3,
        0x10_141c,
        220,
    );

    // 12 quick-pick swatches.
    let swatches = if matches!(slot, 0 | 1 | 4 | 5) {
        SURFACE_SWATCHES
    } else {
        INK_SWATCHES
    };
    let step = (iw - 12.0 * 18.0) / 11.0;
    for (i, &col) in swatches.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let cx = ix + i as f32 * (18.0 + step) + 9.0;
        let cy = pop.y + 204.0;
        let sr = Rect::new(cx - 9.0, cy - 9.0, 18.0, 18.0);
        cv.register(sr);
        cv.dot(cx, cy, 8.0, col);
        cv.ring_alpha(
            Rect::new(cx - 8.0, cy - 8.0, 16.0, 16.0),
            8.0,
            0.9,
            p.ctrl_border(),
            255,
        );
        if inp.clicked_in(sr) {
            let _ = state.commit_hex(theme);
            theme.set_color_slot(slot, col);
            let (hh, ss, vv) = rgb_to_hsv(col);
            state.picker_hsv = Some((slot, hh, ss, vv));
        }
    }

    // Live hex input + role-aware WCAG contrast badge (surfaces vs fg, inks vs panel).
    let final_rgb = theme.color_slot(slot);
    let hex_str = format!("#{final_rgb:06X}");
    let hex_style = TextInputStyle {
        font_size: 12.5,
        max_chars: 7,
        filter: TextFilter::HexColor,
        masked: false,
        invalid: state.hex_edit.as_ref().is_some_and(|e| {
            let h = e.text.trim().trim_start_matches('#');
            h.len() != 6 || u32::from_str_radix(h, 16).is_err()
        }),
    };
    let _ = draw_text_input(
        kit,
        &mut state.hex_edit,
        cv,
        p,
        HEX_FIELD_ID,
        Rect::new(ix, pop.y + 234.0, 118.0, 32.0),
        &hex_str,
        "#RRGGBB",
        hex_style,
        ime_preedit,
        inp,
    );
    let _ = state.sync_live_hex(theme);

    let cmp_against = if matches!(slot, 0 | 1 | 4 | 5) {
        p.fg
    } else {
        p.panel
    };
    let contrast = ratio(final_rgb, cmp_against);
    let badge_r = Rect::new(ix + 128.0, pop.y + 234.0, iw - 128.0, 32.0);
    cv.rounded_ink(badge_r, 8.0, final_rgb, 240);
    cv.ring_alpha(badge_r, 8.0, 1.0, p.ctrl_border(), 255);
    cv.text_clip(
        Font::Semibold,
        12.0,
        badge_r,
        ink(final_rgb),
        &format!("{contrast:.1}:1"),
        true,
    );

    cv.glass_z_boost = prev_z;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;
    use crate::theme::Accessibility;
    use std::time::Instant;

    #[test]
    fn appearance_studio_renders_cleanly_in_all_five_languages_and_presets() {
        let mut cv = Canvas::new().ok();
        assert!(cv.is_some());
        if let Some(ref mut cv) = cv {
            let mut kit = UiKit::new();
            let mut state = AppearanceState::default();
            let inp = InputState {
                mx: -50.0,
                my: -50.0,
                press_x: -50.0,
                press_y: -50.0,
                pressed: false,
                down: false,
                clicked: false,
                right_clicked: false,
                wheel: 0.0,
                ctrl: false,
                shift: false,
                now: Instant::now(),
            };
            for lang in Lang::ALL {
                let mut theme = Theme::default();
                let mut scale = 100u16;
                let p = Paint::from_theme(theme, Accessibility::default(), true);
                cv.begin(1160, 700, 1.0, p.bg);
                cv.begin_ink_layer(true);
                let _ = kit.begin_frame(inp, false);
                let res = draw_appearance_studio(
                    &mut state,
                    &mut kit,
                    cv,
                    p,
                    &mut theme,
                    &mut scale,
                    AppearanceConfig::default(),
                    &lang,
                    1160.0,
                    700.0,
                    None,
                    inp,
                );
                assert!(!res.closed);
                assert_ne!(cv.controls.len(), 0);
                let _ = kit.end_frame(cv, p, 1160.0, 700.0, false);
            }
        }
    }

    #[test]
    fn dismissing_color_popover_outside_never_clicks_reset_or_done_underneath() {
        if let Ok(mut cv) = Canvas::new() {
            let mut kit = UiKit::new();
            let mut state = AppearanceState::default();
            let mut theme = Theme {
                hue_shift: 42,
                ..Theme::default()
            };
            let mut scale = 100u16;
            let now = Instant::now();
            let idle = InputState {
                mx: -50.0,
                my: -50.0,
                press_x: -50.0,
                press_y: -50.0,
                pressed: false,
                down: false,
                clicked: false,
                right_clicked: false,
                wheel: 0.0,
                ctrl: false,
                shift: false,
                now,
            };

            let p = Paint::from_theme(theme, Accessibility::default(), true);
            cv.begin(1080, 700, 1.0, p.bg);
            cv.begin_ink_layer(true);
            let _ = kit.begin_frame(idle, true);
            let _ = draw_appearance_studio(
                &mut state,
                &mut kit,
                &mut cv,
                p,
                &mut theme,
                &mut scale,
                AppearanceConfig::default(),
                &Lang::En,
                1080.0,
                700.0,
                None,
                idle,
            );
            let _ = kit.end_frame(&mut cv, p, 1080.0, 700.0, false);
            assert!(state.modal.rect.is_some());
            let modal = state.modal.rect.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));

            // Open slot-0 color popover, then press & release directly over the Reset button.
            state.color_popup = Some(0);
            let reset_x = modal.x + 60.0;
            let reset_y = modal.y + modal.h - 33.0;
            let press = InputState {
                mx: reset_x,
                my: reset_y,
                press_x: reset_x,
                press_y: reset_y,
                pressed: true,
                down: true,
                ..idle
            };
            cv.begin(1080, 700, 1.0, p.bg);
            cv.begin_ink_layer(true);
            let _ = kit.begin_frame(press, true);
            let _ = draw_appearance_studio(
                &mut state,
                &mut kit,
                &mut cv,
                p,
                &mut theme,
                &mut scale,
                AppearanceConfig::default(),
                &Lang::En,
                1080.0,
                700.0,
                None,
                press,
            );
            let _ = kit.end_frame(&mut cv, p, 1080.0, 700.0, false);

            let release = InputState {
                pressed: false,
                down: false,
                clicked: true,
                ..press
            };
            cv.begin(1080, 700, 1.0, p.bg);
            cv.begin_ink_layer(true);
            let _ = kit.begin_frame(release, true);
            let res = draw_appearance_studio(
                &mut state,
                &mut kit,
                &mut cv,
                p,
                &mut theme,
                &mut scale,
                AppearanceConfig::default(),
                &Lang::En,
                1080.0,
                700.0,
                None,
                release,
            );
            let _ = kit.end_frame(&mut cv, p, 1080.0, 700.0, false);

            assert!(state.color_popup.is_none());
            assert!(!res.closed);
            assert_eq!(theme.hue_shift, 42);
        }
    }
}
