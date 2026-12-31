//! Apple Liquid Glass 2026 application shell chrome:
//! - Floating translucent sidebar rail (`GlassKind::Sidebar`) with gliding `ActiveBlob` selection
//!   capsule and gliding hover pill (**strictly zero vertical left indicator bars**!).
//! - Free-floating frameless header bar with page title, subtle scroll divider, optional context
//!   status pill, floating toolbar capsule (`Options | Appearance` or custom items), Minimize (`—`)
//!   and Close (`×`) buttons, and automatic `HTCAPTION` drag exclusion tracking.

use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::theme::{Paint, blend, legible};
use crate::ui::widgets::UiKit;
use crate::window::InputState;

/// Default floating sidebar rail width in logical DIPs.
pub const DEFAULT_RAIL_W: f32 = 228.0;
/// Default frameless header bar height in logical DIPs.
pub const DEFAULT_HEADER_H: f32 = 64.0;

/// One navigation row inside the floating Liquid Glass sidebar.
#[derive(Clone, Debug)]
pub struct SidebarNavItem<'a> {
    /// Center Y coordinate (logical DIPs) of the 34px tall row.
    pub center_y: f32,
    /// Localized row label.
    pub label: &'a str,
    /// Optional status dot color drawn on the right edge of the row.
    pub badge_dot: Option<u32>,
}

/// Optional section heading printed inside the sidebar above a group of nav rows.
#[derive(Clone, Copy, Debug)]
pub struct SidebarSection<'a> {
    pub y: f32,
    pub label: &'a str,
}

/// Result produced by [`draw_header`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderEvent {
    None,
    DragWindow,
    Minimize,
    Close,
    ContextPillClicked,
    ToolbarItemClicked(usize),
}

/// Draws the floating Liquid Glass sidebar backdrop, section headings, gliding `ActiveBlob`
/// active-page capsule, gliding hover pill across inactive nav items, and clickable nav rows.
///
/// Selection uses **only** the floating `ActiveBlob` glass capsule + icon tint + `Semibold` label
/// (never a `WinUI` vertical left indicator bar).
///
/// Returns `Some(index)` when the user clicks a navigation item.
#[allow(clippy::too_many_arguments)]
pub fn draw_sidebar<I>(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    rail_w: f32,
    lh: f32,
    sections: &[SidebarSection<'_>],
    items: &[SidebarNavItem<'_>],
    active_index: usize,
    inp: InputState,
    mut draw_icon: I,
) -> Option<usize>
where
    I: FnMut(&mut Canvas, usize, f32, f32, u32),
{
    let rail_r = Rect::new(8.0, 8.0, (rail_w - 14.0).max(120.0), (lh - 16.0).max(120.0));
    if p.solid {
        cv.rounded(rail_r, 18.0, p.sidebar, 255);
        cv.ring_alpha(rail_r, 18.0, 1.0, p.line, 255);
    } else {
        cv.rounded(rail_r, 18.0, p.sidebar, 255);
        cv.push_glass(
            rail_r,
            18.0,
            GlassCorner::Squircle,
            GlassKind::Sidebar,
            0,
            p.sidebar,
            0.52,
            0.0,
            0.0,
            0.0,
            1.0,
        );
    }

    let ink_col = if p.dark { 0xf7_f7fa } else { 0x16_1820 };
    let muted = legible(blend(ink_col, p.sidebar, 0.36), &[p.sidebar, p.bg]);

    for sec in sections {
        cv.text(Font::Semibold, 11.0, 22.0, sec.y, muted, sec.label);
    }

    // Detect click early so ActiveBlob spring accelerates on the exact click frame (0 ms lag).
    let mut picked = None;
    for (idx, item) in items.iter().enumerate() {
        let r = Rect::new(14.0, item.center_y - 17.0, rail_w - 26.0, 34.0);
        cv.register(r);
        if inp.clicked_in(r) {
            picked = Some(idx);
        }
    }
    let eff_active = picked.unwrap_or(active_index);

    // Gliding hover pill across inactive nav items.
    let mut hov_inactive_y = None;
    for (idx, item) in items.iter().enumerate() {
        let r = Rect::new(14.0, item.center_y - 17.0, rail_w - 26.0, 34.0);
        if r.contains(inp.mx, inp.my) && idx != eff_active {
            hov_inactive_y = Some(item.center_y);
            break;
        }
    }
    let prev_hov_vis = kit.anim.peek(0x51de_4001).unwrap_or(0.0);
    let hov_vis = kit.anim.step(
        0x51de_4001,
        if hov_inactive_y.is_some() { 1.0 } else { 0.0 },
        22.0,
    );
    let hov_pt = kit.anim.step(
        0x51de_4003,
        if hov_inactive_y.is_some() && inp.down {
            1.0
        } else {
            0.0
        },
        32.0,
    );
    let fallback_y = items.get(eff_active).map_or(106.0, |i| i.center_y);
    let hov_target = hov_inactive_y
        .or_else(|| kit.anim.spring_peek(0x51de_4002))
        .unwrap_or(fallback_y);
    let (hov_y, hov_vel) = kit.anim.spring_px(
        0x51de_4002,
        hov_target,
        360.0,
        27.0,
        hov_inactive_y.is_some() && prev_hov_vis <= 0.02,
    );
    if hov_vis > 0.01 {
        let stretch = (hov_vel.abs() * 0.008).min(7.0);
        let hr = Rect::new(
            14.0,
            hov_y - 17.0 - stretch * 0.5,
            rail_w - 26.0,
            34.0 + stretch,
        )
        .inflate(-0.8 * hov_pt);
        if p.solid {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            cv.rounded(hr, 10.0, ink_col, ((15.0 + 17.0 * hov_pt) * hov_vis) as u8);
        } else {
            cv.push_glass(
                hr,
                10.0,
                GlassCorner::Squircle,
                GlassKind::Button,
                1,
                p.raised,
                0.34 * hov_vis,
                hov_vis,
                hov_pt,
                0.0,
                0.85 + 0.14 * hov_pt,
            );
        }
    }

    // Gliding ActiveBlob selection capsule (NO vertical left accent bar!).
    let (lens_y, lens_vel) = kit
        .anim
        .spring_px(0x51de_3001, fallback_y, 330.0, 24.5, false);
    if items.get(eff_active).is_some() {
        let stretch = (lens_vel.abs() * 0.010).min(9.0);
        let motion = (lens_vel.abs() / 420.0).clamp(0.0, 1.0);
        let blob_r = Rect::new(
            14.0,
            lens_y - 17.0 - stretch * 0.5,
            rail_w - 26.0,
            34.0 + stretch,
        );
        let blob_fill = blend(p.raised, p.accent, if p.dark { 0.24 } else { 0.16 });
        if p.solid {
            cv.rounded_ink(blob_r, 10.5, blob_fill, 255);
            cv.ring_alpha(blob_r, 10.5, 1.2, p.accent_ui(), 230);
        } else {
            cv.push_glass(
                blob_r,
                10.5,
                GlassCorner::Squircle,
                GlassKind::ActiveBlob,
                2,
                blob_fill,
                (0.56 - 0.14 * motion).max(0.28),
                0.30 + 0.55 * motion,
                0.0,
                1.0,
                0.92 + 0.45 * motion,
            );
        }
    }

    for (idx, item) in items.iter().enumerate() {
        let cy = item.center_y;
        let prox = 1.0 - ((cy - lens_y).abs() / 34.0).clamp(0.0, 1.0);
        let icon_col = blend(
            blend(muted, ink_col, 0.25),
            blend(p.accent_ui(), ink_col, 0.22),
            prox,
        );
        draw_icon(cv, idx, 25.0, cy - 8.5, icon_col);
        cv.text_clip(
            if prox > 0.5 {
                Font::Semibold
            } else {
                Font::Regular
            },
            14.0,
            Rect::new(50.0, cy - 12.0, (rail_w - 76.0).max(40.0), 24.0),
            ink_col,
            item.label,
            false,
        );
        if let Some(dot_col) = item.badge_dot {
            cv.dot(rail_w - 22.0, cy, 3.3, dot_col);
        }
    }

    picked
}

/// Toolbar button inside the floating header capsule.
#[derive(Clone, Copy, Debug)]
pub struct HeaderToolbarItem<'a> {
    pub label: &'a str,
    pub width: f32,
    pub badge_dot: bool,
}

/// Draws the free-floating Liquid Glass header bar with page title, hairline scroll divider,
/// optional context pill, floating toolbar capsule with gliding hover pill, Minimize (`—`) &
/// Close (`×`) buttons, and records interactive control rects into `header_exclusions` for
/// `WindowSurface::set_drag_region`.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn draw_header(
    kit: &mut UiKit,
    cv: &mut Canvas,
    p: Paint,
    rail_w: f32,
    header_h: f32,
    lw: f32,
    title: &str,
    context_pill: Option<&str>,
    toolbar_items: &[HeaderToolbarItem<'_>],
    header_exclusions: &mut Vec<Rect>,
    inp: InputState,
) -> HeaderEvent {
    let mut ev = HeaderEvent::None;
    let ink_col = if p.dark { 0xf7_f7fa } else { 0x16_1820 };

    cv.text(Font::Semibold, 22.0, rail_w + 24.0, 19.0, ink_col, title);
    cv.fill_ink(
        Rect::new(rail_w, header_h, (lw - rail_w).max(0.0), 1.0),
        ink_col,
        if p.solid { 36 } else { 24 },
    );

    let start_ctrl = cv.controls.len();
    let cap_tint = p.raised;

    // Right-to-left layout: Minimize (—), Close (×), floating toolbar capsule, optional context pill.
    let close_r = Rect::new(lw - 46.0, 14.0, 36.0, 36.0);
    let min_r = Rect::new(lw - 88.0, 14.0, 36.0, 36.0);
    let mut cursor_x = min_r.x - 10.0;

    // Floating toolbar capsule.
    if !toolbar_items.is_empty() {
        let toolbar_w: f32 = toolbar_items.iter().map(|i| i.width).sum();
        let toolbar_x = cursor_x - toolbar_w;
        cursor_x = toolbar_x - 10.0;
        let toolbar_r = Rect::new(toolbar_x, 14.0, toolbar_w, 36.0);
        let tb_hov = toolbar_r.contains(inp.mx, inp.my);
        let tb_ht = kit.anim.step(0xca03, if tb_hov { 1.0 } else { 0.0 }, 18.0);
        let tb_pt = kit
            .anim
            .step(0xca04, if tb_hov && inp.down { 1.0 } else { 0.0 }, 30.0);
        if p.solid {
            cv.rounded_ink(toolbar_r, 18.0, cap_tint, 240);
            cv.ring_alpha(toolbar_r, 18.0, 1.0, p.ctrl_border(), 220);
        } else {
            cv.push_glass(
                toolbar_r,
                18.0,
                GlassCorner::Capsule,
                GlassKind::Capsule,
                1,
                cap_tint,
                0.40,
                tb_ht,
                tb_pt,
                0.0,
                1.0 + 0.1 * tb_pt,
            );
        }

        let mut item_rects = Vec::with_capacity(toolbar_items.len());
        let mut ix = toolbar_x;
        for (i, item) in toolbar_items.iter().enumerate() {
            let r = Rect::new(ix, 14.0, item.width, 36.0);
            item_rects.push(r);
            if i + 1 < toolbar_items.len() {
                cv.fill_ink(Rect::new(ix + item.width, 22.0, 1.0, 20.0), ink_col, 36);
            }
            ix += item.width;
        }

        let hovered_rect = item_rects
            .iter()
            .copied()
            .find(|r| r.contains(inp.mx, inp.my));
        let prev_tb_vis = kit.anim.peek(0xca10).unwrap_or(0.0);
        let tb_vis = kit
            .anim
            .step(0xca10, if hovered_rect.is_some() { 1.0 } else { 0.0 }, 22.0);
        let tb_prs = kit.anim.step(
            0xca13,
            if hovered_rect.is_some() && inp.down {
                1.0
            } else {
                0.0
            },
            32.0,
        );
        let snap_tb = hovered_rect.is_some() && prev_tb_vis <= 0.02;
        let first_r = item_rects.first().copied().unwrap_or(toolbar_r);
        let tgt_x = hovered_rect
            .map(|r| r.x)
            .or_else(|| kit.anim.spring_peek(0xca11))
            .unwrap_or(first_r.x);
        let tgt_w = hovered_rect
            .map(|r| r.w)
            .or_else(|| kit.anim.spring_peek(0xca12))
            .unwrap_or(first_r.w);
        let (hx, hvx) = kit.anim.spring_px(0xca11, tgt_x, 380.0, 27.0, snap_tb);
        let (hw, _) = kit.anim.spring_px(0xca12, tgt_w, 380.0, 27.0, snap_tb);
        if tb_vis > 0.01 {
            let stretch = (hvx.abs() * 0.008).min(8.0);
            let min_x = toolbar_x + 2.0;
            let max_r = toolbar_x + toolbar_w - 2.0;
            let x0 = (hx + 2.0 - stretch * 0.5).clamp(min_x, (max_r - 24.0).max(min_x));
            let x1 = (hx + hw - 2.0 + stretch * 0.5).clamp(x0 + 24.0, max_r);
            let pill_draw = Rect::new(x0, 16.0, x1 - x0, 32.0).inflate(-0.8 * tb_prs);
            if p.solid {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                cv.rounded_ink(
                    pill_draw,
                    16.0,
                    ink_col,
                    ((16.0 + 18.0 * tb_prs) * tb_vis) as u8,
                );
            } else {
                let motion = (hvx.abs() / 600.0).clamp(0.0, 1.0);
                cv.push_glass(
                    pill_draw,
                    16.0,
                    GlassCorner::Capsule,
                    GlassKind::ActiveBlob,
                    2,
                    blend(cap_tint, p.accent, 0.25),
                    (0.42 - 0.10 * motion) * tb_vis,
                    tb_vis,
                    tb_prs,
                    0.65 * tb_vis,
                    0.82 + 0.30 * motion + 0.16 * tb_prs,
                );
            }
        }

        for (i, (item, r)) in toolbar_items.iter().zip(item_rects).enumerate() {
            cv.register(r);
            let hov = r.contains(inp.mx, inp.my);
            cv.text_clip(
                if hov { Font::Semibold } else { Font::Regular },
                13.5,
                r,
                ink_col,
                item.label,
                true,
            );
            if item.badge_dot {
                cv.dot(r.x + r.w - 9.0, r.y + 10.0, 3.0, p.accent_ui());
            }
            if inp.clicked_in(r) {
                ev = HeaderEvent::ToolbarItemClicked(i);
            }
        }
    }

    // Optional context status pill to the left of the toolbar capsule.
    if let Some(pill_text) = context_pill
        && !pill_text.is_empty()
    {
        let pill_w = (cv.measure(Font::Semibold, 13.0, pill_text) + 28.0).clamp(84.0, 220.0);
        let pill_r = Rect::new(cursor_x - pill_w, 14.0, pill_w, 36.0);
        cv.register(pill_r);
        let hov = pill_r.contains(inp.mx, inp.my);
        let ht = kit.anim.step(0xca01, if hov { 1.0 } else { 0.0 }, 20.0);
        let pt = kit
            .anim
            .step(0xca02, if hov && inp.down { 1.0 } else { 0.0 }, 32.0);
        if p.solid {
            cv.rounded_ink(pill_r, 18.0, cap_tint, 240);
            cv.ring_alpha(pill_r, 18.0, 1.0, p.ctrl_border(), 220);
        } else {
            cv.push_glass(
                pill_r.inflate(-pt),
                18.0,
                GlassCorner::Capsule,
                GlassKind::Capsule,
                1,
                cap_tint,
                0.38,
                ht,
                pt,
                0.0,
                1.0 + 0.14 * pt,
            );
        }
        cv.text_clip(Font::Semibold, 13.0, pill_r, ink_col, pill_text, true);
        if inp.clicked_in(pill_r) {
            ev = HeaderEvent::ContextPillClicked;
        }
    }

    // Minimize (—) & Close (×) frameless window buttons.
    for (i, (r, is_close)) in [(min_r, false), (close_r, true)].into_iter().enumerate() {
        cv.register(r);
        let hov = r.contains(inp.mx, inp.my);
        let ht = kit
            .anim
            .step(0xca30 + i as u64, if hov { 1.0 } else { 0.0 }, 22.0);
        let pt = kit.anim.step(
            0xca40 + i as u64,
            if hov && inp.down { 1.0 } else { 0.0 },
            34.0,
        );
        if ht > 0.01 {
            if p.solid {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let a = if is_close {
                    ((185.0 + 35.0 * pt) * ht) as u8
                } else {
                    ((20.0 + 16.0 * pt) * ht) as u8
                };
                cv.rounded_ink(r, 12.0, if is_close { p.err } else { ink_col }, a);
            } else {
                cv.push_glass(
                    r.inflate(-1.1 * pt),
                    12.0,
                    GlassCorner::Squircle,
                    if is_close {
                        GlassKind::PrimaryBtn
                    } else {
                        GlassKind::Button
                    },
                    2,
                    if is_close { p.err } else { cap_tint },
                    if is_close { 0.90 * ht } else { 0.45 * ht },
                    ht,
                    pt,
                    if is_close { ht } else { 0.0 },
                    0.82 + 0.16 * pt,
                );
            }
        }
        let cx = r.x + 18.0;
        let cy = r.y + 18.0;
        let stroke = if is_close && hov { 0xff_ffff } else { ink_col };
        if is_close {
            cv.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, 1.5, stroke);
            cv.line(cx + 5.0, cy - 5.0, cx - 5.0, cy + 5.0, 1.5, stroke);
        } else {
            cv.line(cx - 5.5, cy, cx + 5.5, cy, 1.5, stroke);
        }
        if inp.clicked_in(r) {
            ev = if is_close {
                HeaderEvent::Close
            } else {
                HeaderEvent::Minimize
            };
        }
    }

    header_exclusions.clear();
    header_exclusions.extend_from_slice(&cv.controls[start_ctrl..]);
    if ev == HeaderEvent::None
        && inp.pressed
        && inp.my >= 0.0
        && inp.my < header_h
        && !header_exclusions.iter().any(|r| r.contains(inp.mx, inp.my))
    {
        ev = HeaderEvent::DragWindow;
    }
    ev
}
