//! Draggable Liquid Glass modal sheet shell with entrance spring, pre-checked close button
//! (eliminating 1-frame empty modal flash), settled backdrop snapshot caching, scrim, and
//! keyboard focus trapping.

use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::theme::{Paint, blend, legible};
use crate::ui::focus::FocusManager;
use crate::ui::motion::anim_key;
use crate::ui::widgets::UiKit;
use crate::window::InputState;

/// Per-modal persistent interaction & drag state.
#[derive(Clone, Debug, Default)]
pub struct ModalState {
    pub offset: (f32, f32),
    pub drag_anchor: Option<(f32, f32, f32, f32)>,
    pub backdrop_pressed: bool,
    pub rect: Option<Rect>,
    /// Optional settled backdrop fingerprint for zero-re-rasterize static modal caching.
    pub backdrop_key: u64,
    pub backdrop_pending_key: u64,
    pub backdrop_reused: bool,
}

impl ModalState {
    /// Resets drag and position state when a modal closes.
    pub fn reset(&mut self) {
        self.offset = (0.0, 0.0);
        self.drag_anchor = None;
        self.backdrop_pressed = false;
        self.rect = None;
        self.backdrop_reused = false;
    }

    /// True while the user is actively dragging the modal header.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.drag_anchor.is_some()
    }

    /// Computes the clamped logical modal [`Rect`] for `(mw, mh)` inside `(lw, lh)`.
    #[must_use]
    pub fn clamped_rect(&self, mw: f32, mh: f32, lw: f32, lh: f32) -> Rect {
        let base_x = (lw - mw) * 0.5;
        let base_y = (lh - mh) * 0.5;
        let min_x = 160.0 - mw - base_x;
        let max_x = lw - 160.0 - base_x;
        let min_y = 8.0 - base_y;
        let max_y = lh - 64.0 - base_y;
        let ox = self.offset.0.clamp(min_x.min(max_x), min_x.max(max_x));
        let oy = self.offset.1.clamp(min_y.min(max_y), min_y.max(max_y));
        Rect::new(base_x + ox, base_y + oy, mw, mh)
    }

    /// Releases any active modal titlebar drag when mouse is released or window blurs.
    pub fn end_drag(&mut self) {
        self.drag_anchor = None;
        self.backdrop_pressed = false;
    }
}

/// Active modal sheet frame returned by [`begin_modal`].
#[derive(Clone, Copy, Debug)]
pub struct ModalFrame {
    /// Visible animated sheet rectangle (use for laying out modal contents).
    pub rect: Rect,
    /// Modal-safe input (`clicked` cleared during drags).
    pub input: InputState,
    /// Inner content area below the 50px header divider.
    pub body: Rect,
}

/// Opens, drags, pre-checks dismissal, draws scrim + Liquid Glass modal sheet + header bar,
/// sets `cv.glass_z_boost = 4`, and traps keyboard focus inside the modal.
///
/// Returns `None` if the user dismissed the modal this frame (outside click or header `×` click),
/// ensuring zero 1-frame empty-shell flash. Always pair a `Some(frame)` with [`end_modal`].
#[allow(clippy::too_many_arguments)]
pub fn begin_modal(
    state: &mut ModalState,
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    tag: u64,
    title: &str,
    mw: f32,
    mh: f32,
    lw: f32,
    lh: f32,
    has_child_popover: bool,
    inp: InputState,
) -> Option<ModalFrame> {
    if !inp.down {
        state.drag_anchor = None;
    }
    let base_x = (lw - mw) * 0.5;
    let base_y = (lh - mh) * 0.5;
    let clamp_off = |ox: f32, oy: f32| -> (f32, f32) {
        let min_x = 160.0 - mw - base_x;
        let max_x = lw - 160.0 - base_x;
        let min_y = 8.0 - base_y;
        let max_y = lh - 64.0 - base_y;
        (
            ox.clamp(min_x.min(max_x), min_x.max(max_x)),
            oy.clamp(min_y.min(max_y), min_y.max(max_y)),
        )
    };
    state.offset = clamp_off(state.offset.0, state.offset.1);
    let mut modal = Rect::new(base_x + state.offset.0, base_y + state.offset.1, mw, mh);

    let drag_bar = Rect::new(modal.x, modal.y, (modal.w - 54.0).max(0.0), 50.0);
    if inp.pressed {
        state.backdrop_pressed = !has_child_popover && !modal.contains(inp.mx, inp.my);
        if !has_child_popover && drag_bar.contains(inp.mx, inp.my) {
            state.drag_anchor = Some((inp.mx, inp.my, state.offset.0, state.offset.1));
        }
    }
    if let Some((sx, sy, ax, ay)) = state.drag_anchor
        && inp.down
    {
        state.offset = clamp_off(ax + (inp.mx - sx), ay + (inp.my - sy));
        modal = Rect::new(base_x + state.offset.0, base_y + state.offset.1, mw, mh);
    }
    state.rect = Some(modal);

    // Outside-click dismissal (only when pressed & released outside and no slider/modal drag active).
    if !has_child_popover
        && inp.clicked
        && state.backdrop_pressed
        && kit.drag_slider.is_none()
        && state.drag_anchor.is_none()
        && !modal.contains(inp.mx, inp.my)
    {
        state.reset();
        kit.focus.clear();
        return None;
    }

    // Pre-check header close (×) BEFORE painting scrim or sheet (zero 1-frame empty shell flash!).
    let close_r = Rect::new(modal.x + modal.w - 46.0, modal.y + 11.0, 30.0, 30.0);
    if !has_child_popover
        && inp.clicked_in(close_r)
        && kit.drag_slider.is_none()
        && state.drag_anchor.is_none()
    {
        state.reset();
        kit.focus.clear();
        return None;
    }

    let enter_t = kit.anim.step_from(0x000a_1000 + tag, 0.0, 1.0, 26.0);
    let inset = -5.0 * (1.0 - enter_t);
    let vis_modal = Rect::new(
        modal.x - inset,
        modal.y - inset + 4.0 * (1.0 - enter_t),
        modal.w + inset * 2.0,
        modal.h + inset * 2.0,
    );

    // Subtle dim scrim behind open modal.
    cv.fill_ink(
        Rect::new(0.0, 0.0, lw, lh),
        if p.dark { 0x04_0509 } else { 0x10_1828 },
        if p.dark { 128 } else { 62 },
    );

    if cv.live_desktop && !p.solid && !has_child_popover {
        cv.disable_surfaces();
        cv.snapshot_and_cut_modal(vis_modal, 20.0, true);
    } else {
        if !p.solid {
            cv.snapshot_backdrop_region(vis_modal);
        }
        cv.cut_ink(vis_modal, 20.0);
    }

    let sheet_bg = if p.dark {
        blend(p.panel, p.bg, 0.18)
    } else {
        0xfd_fdff
    };
    cv.rounded(vis_modal, 20.0, sheet_bg, 255);
    if p.solid {
        cv.ring_alpha(vis_modal, 20.0, 1.15, p.bg_ctrl_border(), 255);
    } else {
        cv.push_glass(
            vis_modal,
            20.0,
            GlassCorner::Squircle,
            GlassKind::Modal,
            6,
            sheet_bg,
            0.54,
            0.0,
            0.0,
            0.0,
            1.15,
        );
    }

    cv.glass_z_boost = 7;
    FocusManager::trap_controls(cv);

    let modal_inp = if has_child_popover {
        inp.masked()
    } else if kit.drag_slider.is_some() || state.drag_anchor.is_some() {
        InputState {
            clicked: false,
            ..inp
        }
    } else {
        inp
    };

    // Draw modal drag grip + title + close (×) button + 50px hairline divider.
    let grip = Rect::new(
        vis_modal.x + (vis_modal.w - 38.0) * 0.5,
        vis_modal.y + 6.0,
        38.0,
        3.5,
    );
    cv.rounded_ink(grip, 1.75, p.fg, if p.dark { 46 } else { 36 });
    cv.text(
        Font::Semibold,
        18.0,
        vis_modal.x + 22.0,
        vis_modal.y + 16.0,
        p.fg,
        title,
    );

    let vis_close = Rect::new(
        vis_modal.x + vis_modal.w - 46.0,
        vis_modal.y + 11.0,
        30.0,
        30.0,
    );
    cv.register(vis_close);
    let hov = vis_close.contains(modal_inp.mx, modal_inp.my);
    let ht = kit.anim.step(
        anim_key(0xc105, vis_close),
        if hov { 1.0 } else { 0.0 },
        24.0,
    );
    let pt = kit.anim.step(
        anim_key(0xc106, vis_close),
        if hov && modal_inp.down { 1.0 } else { 0.0 },
        34.0,
    );
    if ht > 0.01 {
        let cr = vis_close.inflate(-pt);
        if p.solid {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            cv.rounded_ink(cr, 9.0, p.fg, ((20.0 + 18.0 * pt) * ht) as u8);
        } else {
            cv.push_glass(
                cr,
                9.0,
                GlassCorner::Squircle,
                GlassKind::Button,
                1,
                p.raised,
                0.44 * ht,
                ht,
                pt,
                0.0,
                0.85,
            );
        }
    }
    let cx = vis_close.x + 15.0;
    let cy = vis_close.y + 15.0;
    let close_bg = if ht > 0.01 && !p.solid {
        p.glass_surface(p.panel, p.raised, 0.44 * ht)
    } else {
        p.panel
    };
    let close_col = legible(p.fg, &[close_bg]);
    cv.line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, 1.5, close_col);
    cv.line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, 1.5, close_col);
    cv.fill_ink(
        Rect::new(
            vis_modal.x + 22.0,
            vis_modal.y + 50.0,
            vis_modal.w - 44.0,
            1.0,
        ),
        p.line,
        190,
    );

    let body = Rect::new(
        vis_modal.x + 22.0,
        vis_modal.y + 60.0,
        (vis_modal.w - 44.0).max(40.0),
        (vis_modal.h - 76.0).max(40.0),
    );
    Some(ModalFrame {
        rect: vis_modal,
        input: modal_inp,
        body,
    })
}

/// Restores `cv.glass_z_boost` after drawing a modal sheet's contents.
pub fn end_modal(cv: &mut Canvas) {
    cv.glass_z_boost = 0;
}

/// Returns the bounding rectangle of two rectangles.
#[must_use]
pub fn rect_union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}
