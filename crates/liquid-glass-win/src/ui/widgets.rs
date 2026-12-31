//! Apple Liquid Glass 2026 interactive widgets (`UiKit`, cards, buttons, toggles, segments,
//! sliders, scrollbars, text inputs, status pills, toasts, and optical chart loupe).

use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::theme::{Paint, blend, ensure_contrast, legible};
use crate::ui::edit::{TextEditState, TextInputStyle, clamp_char_boundary, word_bounds_at};
use crate::ui::focus::FocusManager;
use crate::ui::motion::{AnimBank, anim_key};
use crate::window::InputState;
use std::time::{Duration, Instant};

/// Visual style for [`draw_btn`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonStyle {
    /// Translucent Liquid Glass secondary control button.
    #[default]
    Secondary,
    /// Saturated accent crystal jewel CTA button (WCAG >= 4.6:1 contrast verified).
    Primary,
    /// Semantic danger / destructive confirmation CTA button.
    Danger,
    /// Subtle low-emphasis ghost button that reveals glass on hover.
    Ghost,
}

/// Owned per-window UI interaction kit bundling spring motion, keyboard focus, slider/scroll drags,
/// text cursor blink, and transient toast banners (zero `thread_local!`).
#[derive(Clone, Debug)]
pub struct UiKit {
    pub anim: AnimBank,
    pub focus: FocusManager,
    pub drag_slider: Option<u64>,
    pub scroll_drag: Option<(u64, f32, f32)>,
    pub hover_input: bool,
    pub input_hit: bool,
    pub caret_blink_visible: bool,
    pub toast: Option<(String, Instant)>,
    last_frame_at: Instant,
}

impl Default for UiKit {
    fn default() -> Self {
        Self::new()
    }
}

impl UiKit {
    /// Creates a fresh UI kit for a window.
    #[must_use]
    pub fn new() -> Self {
        Self {
            anim: AnimBank::new(),
            focus: FocusManager::new(),
            drag_slider: None,
            scroll_drag: None,
            hover_input: false,
            input_hit: false,
            caret_blink_visible: true,
            toast: None,
            last_frame_at: Instant::now(),
        }
    }

    /// Shows a transient bottom-center Liquid Glass toast notification for `duration`.
    pub fn show_toast(&mut self, msg: impl Into<String>, duration: Duration, now: Instant) {
        self.toast = Some((msg.into(), now + duration));
    }

    /// Advances timers (toast expiry and caret blink). Returns `true` if a repaint is needed.
    pub fn tick(
        &mut self,
        now: Instant,
        active_edit: Option<&TextEditState>,
        reduce_motion: bool,
    ) -> bool {
        let mut changed = false;
        if self.toast.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.toast = None;
            changed = true;
        }
        if let Some(ed) = active_edit {
            let phase = reduce_motion
                || ed.drag_selecting
                || (now.saturating_duration_since(ed.caret_blink_at).as_millis() / 530)
                    .is_multiple_of(2);
            if phase != self.caret_blink_visible {
                self.caret_blink_visible = phase;
                changed = true;
            }
        }
        changed
    }

    /// Releases active slider/scroll drags when mouse button is released or window blurs.
    pub fn release_drags(&mut self) {
        self.drag_slider = None;
        self.scroll_drag = None;
    }

    /// Starts a new UI frame: advances `AnimBank`, clears per-frame input hit flags, and prepares
    /// keyboard-augmented [`InputState`].
    #[must_use]
    pub fn begin_frame(&mut self, inp: InputState, still: bool) -> InputState {
        let dt = inp
            .now
            .saturating_duration_since(self.last_frame_at)
            .as_secs_f32()
            .clamp(0.001, 0.032);
        self.last_frame_at = inp.now;
        self.anim.begin(dt, still);
        self.hover_input = false;
        self.input_hit = false;
        if !inp.down {
            self.drag_slider = None;
            self.scroll_drag = None;
        }
        self.focus.prepare_input(inp)
    }

    /// Finishes the UI frame, renders the WCAG keyboard focus ring (if in keyboard mode) and any
    /// active toast banner, prunes stale animations, and returns `true` while still animating.
    pub fn end_frame(
        &mut self,
        cv: &mut Canvas,
        p: Paint,
        lw: f32,
        lh: f32,
        route_changed: bool,
    ) -> bool {
        if let Some((ref msg, _)) = self.toast {
            draw_toast(cv, p, lw, lh, msg);
        }
        self.focus.finish(cv, p, route_changed);
        self.anim.end()
    }

    /// True while any animation or active pointer drag requires high-refresh framing.
    #[must_use]
    pub fn wants_animation(&self, active_edit: Option<&TextEditState>) -> bool {
        self.anim.is_active()
            || self.drag_slider.is_some()
            || self.scroll_drag.is_some()
            || active_edit.is_some_and(|e| e.drag_selecting)
    }
}

/// Draws an elevated Liquid Glass card. Uses modal-gated `inp` so cards beneath an open modal
/// never hover-glow through the modal sheet.
pub fn draw_card(kit: &mut UiKit, cv: &mut Canvas, p: Paint, r: Rect, inp: InputState) {
    let bg = p.card_bg();
    let hov_now = r.contains(inp.mx, inp.my);
    let ht = kit
        .anim
        .step(anim_key(0xc001, r), if hov_now { 0.36 } else { 0.0 }, 12.0);
    cv.rounded(r, 16.0, bg, 255);
    if p.solid {
        cv.ring_alpha(r, 16.0, 1.0, p.line, 255);
    } else {
        cv.push_glass(
            r,
            16.0,
            GlassCorner::Squircle,
            GlassKind::Card,
            1,
            bg,
            0.46,
            ht,
            0.0,
            0.0,
            1.0 + 0.04 * ht,
        );
    }
}

/// Draws a Liquid Glass button (`Secondary`, `Primary`, `Danger`, or `Ghost`) with WCAG-verified
/// label contrast and press-inside/release-inside click integrity.
pub fn draw_btn(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    label: &str,
    style: ButtonStyle,
    inp: InputState,
) -> bool {
    cv.register(r);
    let hover = r.contains(inp.mx, inp.my);
    let ht = kit
        .anim
        .step(anim_key(0xb001, r), if hover { 1.0 } else { 0.0 }, 20.0);
    let pt = kit.anim.step(
        anim_key(0xb002, r),
        if hover && inp.down { 1.0 } else { 0.0 },
        34.0,
    );
    let part = r.inflate(-1.35 * pt + 0.35 * ht * (1.0 - pt));
    let rad = (part.h * 0.45).min(16.0);

    let (label_col, bold) = match style {
        ButtonStyle::Primary | ButtonStyle::Danger => {
            let raw = if style == ButtonStyle::Danger {
                p.err
            } else {
                p.accent
            };
            let raw_hov = blend(raw, p.fg, 0.14 * ht);
            let (fill, text_ink) = p.primary_button_colors(raw_hov, p.card_bg());
            if p.solid {
                cv.rounded_ink(part, rad, fill, 255);
            } else {
                cv.rounded(part, rad, fill, 255);
                cv.push_glass(
                    part,
                    rad,
                    GlassCorner::Capsule,
                    GlassKind::PrimaryBtn,
                    2,
                    fill,
                    0.88,
                    ht,
                    pt,
                    1.0,
                    0.90 + 0.12 * ht + 0.22 * pt,
                );
            }
            (text_ink, true)
        }
        ButtonStyle::Secondary => {
            let fill = blend(p.raised, p.fg, 0.10 * ht);
            if p.solid {
                cv.rounded(part, rad, fill, 255);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let ba = (180.0 + 75.0 * ht).min(255.0) as u8;
                cv.ring_alpha(part, rad, 1.0, p.ctrl_border(), ba);
            } else {
                cv.rounded(part, rad, fill, 255);
                cv.push_glass(
                    part,
                    rad,
                    GlassCorner::Capsule,
                    GlassKind::Button,
                    2,
                    fill,
                    0.46,
                    ht,
                    pt,
                    0.0,
                    0.90 + 0.12 * ht + 0.22 * pt,
                );
            }
            let surf = p.glass_surface(p.panel, fill, 0.46);
            (legible(p.fg, &[surf]), hover)
        }
        ButtonStyle::Ghost => {
            if ht > 0.01 {
                if p.solid {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let a = ((18.0 + 18.0 * pt) * ht).min(255.0) as u8;
                    cv.rounded_ink(part, rad, p.fg, a);
                } else {
                    cv.push_glass(
                        part,
                        rad,
                        GlassCorner::Squircle,
                        GlassKind::Button,
                        1,
                        p.raised,
                        0.38 * ht,
                        ht,
                        pt,
                        0.0,
                        0.84,
                    );
                }
            }
            (if hover { p.fg } else { p.muted }, hover)
        }
    };

    cv.text_clip(
        if bold { Font::Semibold } else { Font::Regular },
        if r.h <= 28.0 { 12.5 } else { 13.5 },
        part,
        label_col,
        label,
        true,
    );
    inp.clicked_in(r)
}

/// Draws an Apple Liquid Glass underdamped spring toggle switch row with crystal-droplet thumb.
pub fn draw_toggle(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    label: &str,
    on: bool,
    inp: InputState,
) -> bool {
    draw_toggle_ex(kit, cv, p, r, label, on, true, inp)
}

/// Draws a toggle switch row supporting a disabled (`enabled = false`) state.
#[allow(clippy::too_many_arguments)]
pub fn draw_toggle_ex(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    label: &str,
    on: bool,
    enabled: bool,
    inp: InputState,
) -> bool {
    if enabled {
        cv.register(r);
    }
    let hover = enabled && r.contains(inp.mx, inp.my);
    let clicked = enabled && inp.clicked_in(r);
    let eff_on = if clicked { !on } else { on };
    let sw_w = 40.0;
    let sw_h = 22.0;
    let sw = Rect::new(r.x + r.w - sw_w, r.y + (r.h - sw_h) * 0.5, sw_w, sw_h);
    let (tt_raw, vel) = kit.anim.spring(
        anim_key(0x7001, r),
        if eff_on { 1.0 } else { 0.0 },
        380.0,
        26.0,
    );
    let tt = tt_raw.clamp(0.0, 1.0);
    let ht = kit
        .anim
        .step(anim_key(0x7002, r), if hover { 1.0 } else { 0.0 }, 20.0);
    let pt = kit.anim.step(
        anim_key(0x7003, r),
        if hover && inp.down { 1.0 } else { 0.0 },
        34.0,
    );

    let off_raw = blend(p.raised, p.fg, if p.dark { 0.28 } else { 0.48 } + 0.10 * ht);
    let off_col = ensure_contrast(off_raw, p.fg, p.card_bg(), 3.05);
    let on_col = p.accent_ui();
    let base = if enabled {
        blend(off_col, on_col, tt)
    } else {
        blend(p.panel, p.muted, 0.32)
    };
    let label_col = if !enabled {
        p.muted
    } else if eff_on || hover {
        p.fg
    } else {
        p.muted
    };
    cv.text_clip(
        Font::Semibold,
        13.5,
        Rect::new(r.x, r.y, (r.w - sw_w - 8.0).max(20.0), r.h),
        label_col,
        label,
        false,
    );
    let sw_draw = sw.inflate(-0.6 * pt);
    if p.solid || !enabled {
        cv.rounded_ink(
            sw_draw,
            sw_draw.h * 0.5,
            base,
            if enabled { 255 } else { 150 },
        );
    } else {
        cv.push_glass(
            sw_draw,
            sw_draw.h * 0.5,
            GlassCorner::Capsule,
            if tt > 0.5 {
                GlassKind::PrimaryBtn
            } else {
                GlassKind::Toggle
            },
            2,
            base,
            0.52 + 0.34 * tt,
            ht,
            pt,
            tt,
            0.78 + 0.18 * pt,
        );
    }

    // Crystal droplet thumb stretches and liquefies mid-glide.
    let speed = vel.abs();
    let motion = (speed / 7.5).clamp(0.0, 1.0);
    let travel = sw_w - sw_h;
    let kx = sw.x + sw_h * 0.5 + travel * tt_raw;
    let ky = sw.y + sw_h * 0.5;
    let stretch = (speed * 1.15).min(8.5) + 3.2 * pt;
    let kw = 16.8 + stretch;
    let kh = 16.8 + 1.2 * motion + 1.0 * pt;
    let knob = Rect::new(
        (kx - kw * 0.5).clamp(sw.x + 2.2, sw.x + sw.w - kw - 2.2),
        ky - kh * 0.5,
        kw,
        kh,
    );
    let crystal = motion.max(pt);
    if crystal > 0.08 && !p.solid && enabled {
        let halo = knob.inflate(1.6 * crystal);
        cv.push_glass(
            halo,
            halo.h * 0.5,
            GlassCorner::Capsule,
            GlassKind::ActiveBlob,
            3,
            0xff_ffff,
            0.22 * crystal,
            1.0,
            pt,
            1.0,
            1.20 + 0.25 * motion,
        );
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let core_a = if !enabled {
        170u8
    } else if p.solid {
        255u8
    } else {
        (255.0 - 95.0 * motion.max(pt * 0.65))
            .round()
            .clamp(145.0, 255.0) as u8
    };
    let knob_rgb = 0xff_ffff;
    cv.rounded_ink(knob, kh * 0.5, knob_rgb, core_a);
    cv.ring_alpha(
        knob,
        kh * 0.5,
        0.85,
        0x0c_1018,
        if p.dark { 70 } else { 48 },
    );
    clicked
}

/// Draws a Liquid Glass segmented control with an underdamped spring gliding `ActiveBlob` pill.
/// Pass `current = usize::MAX` for an unselected state.
pub fn draw_segment(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    labels: &[&str],
    current: usize,
    inp: InputState,
) -> Option<usize> {
    let count = labels.len().max(1);
    let pad = 3.0;
    #[allow(clippy::cast_precision_loss)]
    let cell_w = (r.w - pad * 2.0) / count as f32;

    let mut picked = None;
    for i in 0..count {
        #[allow(clippy::cast_precision_loss)]
        let item = Rect::new(
            r.x + pad + cell_w * i as f32,
            r.y + pad,
            cell_w,
            r.h - pad * 2.0,
        );
        cv.register(item);
        if inp.clicked_in(item) {
            picked = Some(i);
        }
    }
    let eff_current = picked.unwrap_or(current);
    let has_active = eff_current < count;

    let track = blend(p.raised, p.panel, if p.dark { 0.45 } else { 0.35 });
    let tr_ht = kit.anim.step(
        anim_key(0x5e01, r),
        if r.contains(inp.mx, inp.my) {
            0.55
        } else {
            0.0
        },
        16.0,
    );
    cv.rounded(r, 10.0, track, 255);
    if p.solid {
        cv.ring_alpha(r, 10.0, 1.0, p.ctrl_border(), 220);
    } else {
        cv.push_glass(
            r,
            10.0,
            GlassCorner::Squircle,
            GlassKind::Segment,
            2,
            track,
            0.40,
            tr_ht,
            0.0,
            0.0,
            0.85,
        );
    }

    let slide_key = anim_key(0x5e02, r);
    let vis_key = anim_key(0x5e04, r);
    let prev_vis = kit
        .anim
        .peek(vis_key)
        .unwrap_or(if has_active { 1.0 } else { 0.0 });
    let pill_vis = kit
        .anim
        .step(vis_key, if has_active { 1.0 } else { 0.0 }, 24.0);
    #[allow(clippy::cast_precision_loss)]
    let target_idx = if has_active {
        eff_current as f32
    } else {
        kit.anim.spring_peek(slide_key).unwrap_or(0.0)
    };
    let (slide_idx, vel) = kit.anim.spring_snap(
        slide_key,
        target_idx,
        330.0,
        24.5,
        has_active && prev_vis <= 0.02,
    );

    let active_fill = if p.dark {
        blend(p.raised, p.fg, 0.16)
    } else {
        0xff_ffff
    };

    if pill_vis > 0.01 {
        let speed = vel.abs();
        let motion = (speed / 9.0).clamp(0.0, 1.0);
        let stretch_x = (speed * 2.2).min(cell_w * 0.34);
        let swell_y = motion * 2.2;
        let raw_x = r.x + pad + cell_w * slide_idx - stretch_x * 0.5;
        let raw_w = cell_w + stretch_x;
        let min_x = r.x + 1.0;
        let max_right = r.x + r.w - 1.0;
        let x0 = raw_x.clamp(min_x, (max_right - 12.0).max(min_x));
        let x1 = (raw_x + raw_w).clamp(x0 + 12.0, max_right);
        let active_pill = Rect::new(
            x0,
            r.y + pad - swell_y * 0.5,
            x1 - x0,
            r.h - pad * 2.0 + swell_y,
        );
        let ap_hov = active_pill.contains(inp.mx, inp.my);
        let ap_pt = kit.anim.step(
            anim_key(0x5e03, r),
            if ap_hov && inp.down { 1.0 } else { 0.0 },
            34.0,
        );
        let ap_draw = active_pill.inflate(-0.8 * ap_pt);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let vis_a = (255.0 * pill_vis).clamp(0.0, 255.0) as u8;
        if p.solid {
            cv.rounded_ink(ap_draw, 7.5, active_fill, vis_a);
            cv.ring_alpha(ap_draw, 7.5, 1.0, p.accent_ui(), vis_a);
        } else {
            cv.push_glass(
                ap_draw,
                7.5,
                GlassCorner::Squircle,
                GlassKind::ActiveBlob,
                2,
                blend(active_fill, p.accent, if p.dark { 0.22 } else { 0.12 }),
                (0.62 - 0.18 * motion) * pill_vis,
                (if ap_hov { 0.85_f32 } else { 0.25_f32 }).max(0.95 * motion) * pill_vis,
                ap_pt,
                pill_vis,
                0.86 + 0.52 * motion + 0.18 * ap_pt,
            );
        }
        cv.rounded_ink(
            Rect::new(
                ap_draw.x + ap_draw.w * 0.34,
                ap_draw.y + ap_draw.h - 2.4,
                ap_draw.w * 0.32,
                1.8,
            ),
            0.9,
            legible(p.accent, &[active_fill]),
            vis_a,
        );
    }

    for (i, &lbl) in labels.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let item = Rect::new(
            r.x + pad + cell_w * i as f32,
            r.y + pad,
            cell_w,
            r.h - pad * 2.0,
        );
        let hov = item.contains(inp.mx, inp.my);
        let active = has_active && i == eff_current;
        #[allow(clippy::cast_precision_loss)]
        let prox = if has_active {
            (1.0 - (i as f32 - slide_idx).abs()).clamp(0.0, 1.0) * pill_vis
        } else {
            0.0
        };
        let ht = kit.anim.step(
            anim_key(0x5e10 + i as u64, r),
            if hov && !active { 1.0 } else { 0.0 },
            22.0,
        );
        if ht > 0.01 && !active {
            let hfill = blend(track, p.fg, 0.09);
            if p.solid {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                cv.rounded_ink(item, 7.5, hfill, (200.0 * ht) as u8);
            } else {
                cv.push_glass(
                    item,
                    7.5,
                    GlassCorner::Squircle,
                    GlassKind::Button,
                    2,
                    hfill,
                    0.32 * ht,
                    ht,
                    if hov && inp.down { 1.0 } else { 0.0 },
                    0.0,
                    0.75,
                );
            }
        }
        let col_idle = legible(p.fg, &[track]);
        let col_act = legible(p.fg, &[active_fill]);
        let col = blend(col_idle, col_act, prox);
        cv.text_clip(
            if prox > 0.5 {
                Font::Semibold
            } else {
                Font::Regular
            },
            if r.h <= 28.0 { 12.0 } else { 13.0 },
            item,
            col,
            lbl,
            true,
        );
    }
    picked
}

/// Draws a Liquid Glass horizontal slider with magnifying crystal droplet thumb on drag and
/// keyboard `Left`/`Right`/`Home`/`End` accessibility via [`FocusManager`].
#[allow(clippy::too_many_arguments)]
pub fn draw_slider(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    id: u64,
    r: Rect,
    label: &str,
    value_text: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    inp: InputState,
) -> bool {
    cv.register(r);
    let mut changed = false;

    // Keyboard Left/Right/Home/End nudges when focused.
    let kb_dx = kit.focus.take_slider_x(r);
    if kb_dx != 0 {
        let step = (max - min) * 0.05;
        let next = (*value + f32::from(kb_dx) * step).clamp(min, max);
        if (next - *value).abs() > 1e-4 {
            *value = next;
            changed = true;
        }
    }
    if let Some(to_max) = kit.focus.take_slider_endpoint(r) {
        let next = if to_max { max } else { min };
        if (next - *value).abs() > 1e-4 {
            *value = next;
            changed = true;
        }
    }

    let hov = r.contains(inp.mx, inp.my);
    let active = kit.drag_slider == Some(id);
    let ht = kit.anim.step(
        anim_key(0x5101, r),
        if hov || active { 1.0 } else { 0.0 },
        22.0,
    );
    let pt = kit
        .anim
        .step(anim_key(0x5102, r), if active { 1.0 } else { 0.0 }, 32.0);
    let track_y = r.y + r.h - 10.0;
    let track = Rect::new(r.x, track_y, r.w, 6.0);
    cv.text(Font::Semibold, 12.5, r.x, r.y + 1.0, p.fg, label);
    if !value_text.is_empty() {
        cv.text_right(
            Font::Semibold,
            12.5,
            r.x + r.w,
            r.y + 1.0,
            legible(blend(p.accent, p.fg, 0.28), &[p.card_bg(), p.panel]),
            value_text,
        );
    }

    if inp.pressed && hov {
        kit.drag_slider = Some(id);
    }
    if inp.down && kit.drag_slider == Some(id) {
        let frac = ((inp.mx - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
        let next = min + (max - min) * frac;
        if (next - *value).abs() > 1e-4 {
            *value = next;
            changed = true;
        }
    }

    let t = ((*value - min) / (max - min).max(1e-5)).clamp(0.0, 1.0);
    let bg_track = blend(p.panel, p.fg, if p.dark { 0.22 } else { 0.18 });
    cv.rounded_ink(track, 3.0, bg_track, 255);
    let fill_w = (track.w * t).max(6.0);
    cv.rounded_ink(
        Rect::new(track.x, track.y, fill_w, track.h),
        3.0,
        p.accent_ui(),
        255,
    );
    let kx = track.x + track.w * t;
    let ky = track.y + track.h * 0.5;
    let kr = 6.2 + 1.4 * ht + 1.4 * pt;
    if pt > 0.05 && !p.solid {
        let lens_r = Rect::new(kx - kr * 1.45, ky - kr * 1.05, kr * 2.9, kr * 2.1);
        cv.push_glass(
            lens_r,
            kr * 1.05,
            GlassCorner::Capsule,
            GlassKind::ActiveBlob,
            3,
            0xff_ffff,
            0.22 * pt,
            1.0,
            pt,
            1.0,
            1.15,
        );
    }
    cv.dot(kx, ky, kr, 0xff_ffff);
    cv.ring(
        Rect::new(kx - kr, ky - kr, kr * 2.0, kr * 2.0),
        kr,
        1.4 + 0.4 * pt,
        p.accent_ui(),
    );
    changed
}

/// Interactive grabbable Liquid Glass scrollbar with generous 20px hit strip, track jump-to-click,
/// and smooth spring width expansion on hover/drag.
#[allow(clippy::too_many_arguments)]
pub fn draw_scrollbar(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    id: u64,
    track: Rect,
    scroll: &mut f32,
    visible_items: usize,
    total_items: usize,
    inp: InputState,
) {
    if total_items <= visible_items || track.h < 20.0 {
        *scroll = 0.0;
        return;
    }
    #[allow(clippy::cast_precision_loss)]
    let max_scroll = (total_items - visible_items) as f32;
    *scroll = scroll.clamp(0.0, max_scroll);

    #[allow(clippy::cast_precision_loss)]
    let thumb_h = ((visible_items as f32 / total_items as f32) * track.h).clamp(28.0, track.h);
    let travel = (track.h - thumb_h).max(1.0);
    let thumb_y = track.y + (*scroll / max_scroll) * travel;

    let hit_track = Rect::new(track.x - 10.0, track.y - 4.0, 20.0, track.h + 8.0);
    let hit_thumb = Rect::new(track.x - 10.0, thumb_y - 4.0, 20.0, thumb_h + 8.0);
    cv.register(hit_track);

    let dragging = kit.scroll_drag.is_some_and(|(sid, _, _)| sid == id);
    let hov_thumb = hit_thumb.contains(inp.mx, inp.my);
    let hov_track = hit_track.contains(inp.mx, inp.my);

    if inp.pressed && hov_track {
        if hov_thumb {
            kit.scroll_drag = Some((id, inp.my, *scroll));
        } else {
            let frac = ((inp.my - track.y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
            *scroll = frac * max_scroll;
            kit.scroll_drag = Some((id, inp.my, *scroll));
        }
    }
    if let Some((sid, start_y, start_scroll)) = kit.scroll_drag
        && sid == id
        && inp.down
    {
        let dy = inp.my - start_y;
        *scroll = (start_scroll + (dy / travel) * max_scroll).clamp(0.0, max_scroll);
    }

    let thumb_y = track.y + (*scroll / max_scroll) * travel;
    let ht = kit.anim.step(
        anim_key(0x5c01, track),
        if hov_track || dragging { 1.0 } else { 0.0 },
        20.0,
    );
    let pt = kit.anim.step(
        anim_key(0x5c02, track),
        if dragging { 1.0 } else { 0.0 },
        30.0,
    );

    if ht > 0.02 {
        let tr_w = 4.0 + 3.0 * ht;
        let tr_r = Rect::new(track.x + track.w - tr_w, track.y, tr_w, track.h);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        cv.rounded_ink(tr_r, tr_w * 0.5, p.fg, (24.0 * ht) as u8);
    }

    let w = 4.2 + 2.8 * ht + 1.0 * pt;
    let thumb_r = Rect::new(track.x + track.w - w, thumb_y, w, thumb_h);
    let col = blend(p.muted, p.accent_ui(), 0.35 * ht + 0.55 * pt);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let a = (135.0 + 75.0 * ht + 45.0 * pt).min(255.0) as u8;
    cv.rounded_ink(thumb_r, w * 0.5, col, a);
}

/// Draws a full-featured single-line Liquid Glass text input supporting caret placement,
/// double-click word select, triple-click select-all, drag selection with edge auto-scroll,
/// live CJK IME pre-edit underline, secret bullet masking, and validation error border.
///
/// Returns `true` if a previously active edit on a *different* field was replaced (caller should
/// commit before calling if needed, or inspect `active_edit`).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn draw_text_input(
    kit: &mut UiKit,
    active_edit: &mut Option<TextEditState>,
    cv: &mut Canvas,
    p: Paint,
    field_id: u64,
    r: Rect,
    current: &str,
    placeholder: &str,
    style: TextInputStyle,
    ime_preedit: Option<&str>,
    inp: InputState,
) -> bool {
    cv.register(r);
    let hov = r.contains(inp.mx, inp.my);
    if hov {
        kit.hover_input = true;
    }
    let text_r = Rect::new(r.x + 10.0, r.y, (r.w - 20.0).max(16.0), r.h);
    let font = if style.filter == crate::ui::edit::TextFilter::HexColor {
        Font::Mono
    } else {
        Font::Regular
    };
    let mut started_here = false;

    if inp.pressed && hov {
        kit.input_hit = true;
        let already = active_edit.as_ref().is_some_and(|e| e.id == field_id);
        if !already {
            let hit = if style.masked {
                current.len()
            } else {
                cv.hit_test_text(font, style.font_size, current, inp.mx - text_r.x)
            };
            kit.caret_blink_visible = true;
            *active_edit = Some(TextEditState::begin(
                field_id,
                current.to_owned(),
                hit,
                inp.mx,
                style,
                inp.now,
            ));
            started_here = true;
        } else if let Some(ed) = active_edit.as_mut() {
            let local_x = (inp.mx - text_r.x) + ed.scroll_x;
            let hit = if style.masked {
                ed.text.len()
            } else {
                cv.hit_test_text(font, style.font_size, &ed.text, local_x)
            };
            let rapid = ed.last_click_at.is_some_and(|t| {
                inp.now.saturating_duration_since(t) <= Duration::from_millis(420)
            }) && (inp.mx - ed.last_click_x).abs() <= 8.0;
            ed.click_streak = if rapid { (ed.click_streak % 3) + 1 } else { 1 };
            ed.last_click_at = Some(inp.now);
            ed.last_click_x = inp.mx;
            ed.caret_blink_at = inp.now;
            kit.caret_blink_visible = true;
            match ed.click_streak {
                2 if !style.masked => {
                    let (lo, hi) = word_bounds_at(&ed.text, hit);
                    ed.anchor = lo;
                    ed.cursor = hi;
                    ed.drag_selecting = false;
                }
                3 => {
                    ed.anchor = 0;
                    ed.cursor = ed.text.len();
                    ed.drag_selecting = false;
                }
                _ => {
                    ed.anchor = hit;
                    ed.cursor = hit;
                    ed.drag_selecting = true;
                }
            }
        }
    }

    if inp.down
        && !style.masked
        && let Some(ed) = active_edit
            .as_mut()
            .filter(|e| e.id == field_id && e.drag_selecting)
    {
        if inp.mx < text_r.x {
            ed.scroll_x = (ed.scroll_x - 6.0).max(0.0);
        } else if inp.mx > text_r.x + text_r.w {
            ed.scroll_x += 6.0;
        }
        let local_x = (inp.mx - text_r.x) + ed.scroll_x;
        ed.cursor = cv.hit_test_text(font, style.font_size, &ed.text, local_x);
        ed.caret_blink_at = inp.now;
        kit.caret_blink_visible = true;
    }

    let editing = active_edit.as_ref().is_some_and(|e| e.id == field_id);
    let ht = kit
        .anim
        .step(anim_key(0x1f01, r), if hov { 1.0 } else { 0.0 }, 22.0);
    let ft = kit
        .anim
        .step(anim_key(0x1f02, r), if editing { 1.0 } else { 0.0 }, 26.0);
    let fill = blend(blend(p.raised, p.fg, 0.06 * ht), p.accent, 0.14 * ft);
    cv.rounded(r, 9.0, fill, 255);

    let ring_col = if style.invalid {
        p.err
    } else {
        blend(p.ctrl_border(), p.accent_ui(), ft)
    };
    if p.solid || ft > 0.02 || style.invalid {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ra = if style.invalid {
            255
        } else {
            (180.0 + 75.0 * ft).min(255.0) as u8
        };
        cv.ring_alpha(
            r,
            9.0,
            if style.invalid { 1.5 } else { 1.0 + 0.65 * ft },
            ring_col,
            ra,
        );
    }
    if !p.solid {
        cv.push_glass(
            r,
            9.0,
            GlassCorner::Squircle,
            GlassKind::Input,
            2,
            fill,
            0.48,
            ht,
            0.0,
            ft,
            0.85 + 0.10 * ft,
        );
    }

    let mask_str = |s: &str| -> String {
        if style.masked {
            "•".repeat(s.chars().count())
        } else {
            s.to_owned()
        }
    };

    if editing && let Some(ed) = active_edit.as_mut() {
        let caret_pos = clamp_char_boundary(&ed.text, ed.cursor);
        ed.cursor = caret_pos;
        ed.anchor = clamp_char_boundary(&ed.text, ed.anchor);

        let before_display = mask_str(&ed.text[..caret_pos]);
        let preedit = ime_preedit.unwrap_or("");
        let after_display = mask_str(&ed.text[caret_pos..]);
        let full_display = if preedit.is_empty() {
            format!("{before_display}{after_display}")
        } else {
            format!("{before_display}{preedit}{after_display}")
        };

        let caret_adv = cv.measure(font, style.font_size, &before_display)
            + cv.measure(font, style.font_size, preedit);
        let total_w = cv.measure(font, style.font_size, &full_display);
        if total_w <= text_r.w - 2.0 {
            ed.scroll_x = 0.0;
        } else {
            if caret_adv - ed.scroll_x > text_r.w - 3.0 {
                ed.scroll_x = caret_adv - (text_r.w - 3.0);
            }
            if caret_adv - ed.scroll_x < 2.0 {
                ed.scroll_x = (caret_adv - 2.0).max(0.0);
            }
            ed.scroll_x = ed.scroll_x.clamp(0.0, (total_w - text_r.w + 4.0).max(0.0));
        }

        let (sel_lo, sel_hi) = ed.selection();
        if sel_lo < sel_hi && preedit.is_empty() {
            let lo_disp = mask_str(&ed.text[..sel_lo]);
            let hi_disp = mask_str(&ed.text[..sel_hi]);
            let sx0 = (text_r.x + cv.measure(font, style.font_size, &lo_disp) - ed.scroll_x)
                .clamp(text_r.x, text_r.x + text_r.w);
            let sx1 = (text_r.x + cv.measure(font, style.font_size, &hi_disp) - ed.scroll_x)
                .clamp(text_r.x, text_r.x + text_r.w);
            if sx1 > sx0 + 0.5 {
                cv.rounded_ink(
                    Rect::new(sx0, r.y + 5.0, sx1 - sx0, r.h - 10.0),
                    4.0,
                    p.accent_ui(),
                    if p.dark { 112 } else { 88 },
                );
            }
        }

        let text_y = text_r.y + (text_r.h - style.font_size) * 0.5 - 1.0;
        if full_display.is_empty() {
            cv.text_in_clip(
                font,
                style.font_size,
                text_r.x,
                text_y,
                text_r,
                p.muted,
                placeholder,
            );
        } else {
            cv.text_in_clip(
                font,
                style.font_size,
                text_r.x - ed.scroll_x,
                text_y,
                text_r,
                p.fg,
                &full_display,
            );
            // Underline active CJK IME pre-edit composition span.
            if !preedit.is_empty() {
                let px0 = (text_r.x + cv.measure(font, style.font_size, &before_display)
                    - ed.scroll_x)
                    .clamp(text_r.x, text_r.x + text_r.w);
                let px1 = (px0 + cv.measure(font, style.font_size, preedit))
                    .clamp(px0, text_r.x + text_r.w);
                if px1 > px0 + 1.0 {
                    cv.fill_ink(
                        Rect::new(px0, r.y + r.h - 7.0, px1 - px0, 1.5),
                        p.accent_ui(),
                        235,
                    );
                }
            }
        }

        if p.still || kit.caret_blink_visible || ed.drag_selecting {
            let cx =
                (text_r.x + caret_adv - ed.scroll_x).clamp(text_r.x, text_r.x + text_r.w - 1.8);
            cv.rounded_ink(
                Rect::new(cx, r.y + 6.0, 1.8, r.h - 12.0),
                0.9,
                p.accent_ui(),
                255,
            );
        }
    } else if current.is_empty() {
        cv.text_clip(font, style.font_size, text_r, p.muted, placeholder, false);
    } else {
        let shown = mask_str(current);
        cv.text_clip(font, style.font_size, text_r, p.fg, &shown, false);
    }
    started_here
}

/// Draws a compact Liquid Glass status badge pill with a leading indicator dot.
pub fn draw_status_pill(cv: &mut Canvas, p: Paint, r: Rect, dot_col: u32, text: &str) {
    let rad = r.h * 0.5;
    if p.solid {
        cv.rounded_ink(r, rad, p.raised, 255);
        cv.ring_alpha(r, rad, 1.0, p.ctrl_border(), 220);
    } else {
        cv.push_glass(
            r,
            rad,
            GlassCorner::Capsule,
            GlassKind::Capsule,
            2,
            p.raised,
            0.40,
            0.0,
            0.0,
            0.0,
            0.85,
        );
    }
    cv.dot(r.x + 12.0, r.y + r.h * 0.5, 3.6, dot_col);
    let surf = p.glass_surface(p.panel, p.raised, 0.40);
    cv.text_clip(
        Font::Semibold,
        12.0,
        Rect::new(r.x + 21.0, r.y, (r.w - 29.0).max(16.0), r.h),
        legible(p.fg, &[surf]),
        text,
        false,
    );
}

/// Draws a floating bottom-center Liquid Glass toast banner.
pub fn draw_toast(cv: &mut Canvas, p: Paint, lw: f32, lh: f32, text: &str) {
    if text.is_empty() {
        return;
    }
    let tw = (cv.measure(Font::Semibold, 12.5, text) + 32.0).clamp(120.0, (lw - 48.0).max(120.0));
    let r = Rect::new((lw - tw) * 0.5, lh - 52.0, tw, 34.0);
    let bg = if p.dark {
        blend(p.panel, p.fg, 0.08)
    } else {
        0xff_ffff
    };
    if p.solid {
        cv.rounded_ink(r, 17.0, bg, 250);
        cv.ring_alpha(r, 17.0, 1.1, p.accent_ui(), 255);
    } else {
        cv.push_glass(
            r,
            17.0,
            GlassCorner::Capsule,
            GlassKind::Capsule,
            14,
            bg,
            0.78,
            0.35,
            0.0,
            0.5,
            1.15,
        );
    }
    let surf = p.glass_surface(p.panel, bg, 0.78);
    cv.text_clip(Font::Semibold, 12.5, r, legible(p.fg, &[surf]), text, true);
}

/// Draws a real GPU `GlassKind::Loupe` optical magnifying lens at `(anchor_x, anchor_y)` with a
/// chart-clamped multi-line Liquid Glass readout tooltip card.
#[allow(clippy::too_many_arguments)]
pub fn draw_loupe(
    cv: &mut Canvas,
    p: Paint,
    anchor_x: f32,
    anchor_y: f32,
    radius: f32,
    title: &str,
    lines: &[(&str, u32)],
    bounds: Rect,
) {
    let lens = Rect::new(
        anchor_x - radius,
        anchor_y - radius,
        radius * 2.0,
        radius * 2.0,
    );
    if p.solid {
        cv.ring_alpha(lens, radius, 1.5, p.accent_ui(), 255);
    } else {
        cv.push_glass(
            lens,
            radius,
            GlassCorner::Capsule,
            GlassKind::Loupe,
            2,
            p.raised,
            0.12,
            1.0,
            0.0,
            1.0,
            1.30,
        );
    }
    cv.dot(anchor_x, anchor_y, 3.6, p.accent_ui());
    cv.ring_alpha(
        Rect::new(anchor_x - 5.2, anchor_y - 5.2, 10.4, 10.4),
        5.2,
        1.2,
        0xff_ffff,
        240,
    );

    // Measure and clamp floating readout card cleanly inside `bounds`.
    let mut max_w = cv.measure(Font::Semibold, 12.0, title);
    for (line, _) in lines {
        max_w = max_w.max(cv.measure(Font::Regular, 11.5, line));
    }
    let card_w = (max_w + 34.0).clamp(116.0, (bounds.w - 16.0).max(116.0));
    #[allow(clippy::cast_precision_loss)]
    let card_h = 26.0 + lines.len() as f32 * 16.0 + 8.0;
    let prefer_right = anchor_x + radius + 12.0 + card_w <= bounds.x + bounds.w - 6.0;
    let tx = if prefer_right {
        anchor_x + radius + 12.0
    } else {
        (anchor_x - radius - 12.0 - card_w).max(bounds.x + 6.0)
    };
    let ty = (anchor_y - card_h * 0.5).clamp(
        bounds.y + 6.0,
        (bounds.y + bounds.h - card_h - 6.0).max(bounds.y + 6.0),
    );
    let tip = Rect::new(tx, ty, card_w, card_h);
    let bg = if p.dark {
        blend(p.panel, p.bg, 0.15)
    } else {
        0xff_ffff
    };
    cv.cut_ink(tip, 11.0);
    cv.rounded(tip, 11.0, bg, 255);
    if p.solid {
        cv.rounded_ink(tip, 11.0, bg, 250);
        cv.ring_alpha(tip, 11.0, 1.0, p.ctrl_border(), 255);
    } else {
        cv.push_glass(
            tip,
            11.0,
            GlassCorner::Squircle,
            GlassKind::Modal,
            3,
            bg,
            0.80,
            0.25,
            0.0,
            0.0,
            1.0,
        );
    }
    let surf = p.glass_surface(p.panel, bg, 0.78);
    cv.text_clip(
        Font::Semibold,
        12.0,
        Rect::new(tip.x + 11.0, tip.y + 6.0, tip.w - 22.0, 18.0),
        legible(p.fg, &[surf]),
        title,
        false,
    );
    for (i, &(line, col)) in lines.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let ly = tip.y + 25.0 + i as f32 * 16.0;
        cv.text_clip(
            Font::Regular,
            11.5,
            Rect::new(tip.x + 11.0, ly, tip.w - 22.0, 16.0),
            legible(col, &[surf]),
            line,
            false,
        );
    }
}
