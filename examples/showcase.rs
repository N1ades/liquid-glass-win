//! Interactive & deterministic GPU Apple Liquid Glass 2026 showcase for `liquid-glass-win`.
//!
//! Run interactively:
//!   `cargo run --release --example showcase`
//!
//! Capture real D3D11 GPU Liquid Glass audit screenshots headlessly (never steals focus):
//!   `cargo run --release --example showcase --features audit -- --capture-dir docs/previews`

use liquid_glass_win::{
    AppearanceConfig, AppearanceState, ButtonStyle, Canvas, DEFAULT_HEADER_H, DEFAULT_RAIL_W,
    EditKeyOutcome, Font, FrameUniforms, GlassCorner, HeaderEvent, HeaderToolbarItem, InputState,
    Key, Lang, LoopCadence, Paint, PopupIcon, PopupItem, PopupPill, PopupSpec, Rect, RowTone,
    SidebarNavItem, SidebarSection, TextEditState, TextInputStyle, Theme, UI_SCALE_STOPS, UiKit,
    UiStrings, WindowConfig, WindowSurface, adaptive_wait_duration, draw_appearance_studio,
    draw_btn, draw_card, draw_header, draw_loupe, draw_segment, draw_sidebar, draw_slider,
    draw_status_pill, draw_text_input, draw_toggle, render_popup_preview_png, stable_id,
    step_ui_scale,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const LOGICAL_W: f32 = 1120.0;
const LOGICAL_H: f32 = 680.0;
const SEARCH_FIELD_ID: u64 = 0x5000_0001;

struct ShowcaseApp {
    page: usize,
    lang: Lang,
    theme: Theme,
    ui_scale: u16,
    show_appearance: bool,
    appearance: AppearanceState,
    kit: UiKit,
    header_exclusions: Vec<Rect>,
    toggle_a: bool,
    toggle_b: bool,
    segment_idx: usize,
    slider_val: f32,
    sample_text: String,
    active_edit: Option<TextEditState>,
}

impl ShowcaseApp {
    fn new() -> Self {
        Self {
            page: 0,
            lang: Lang::En,
            theme: Theme::default(),
            ui_scale: 100,
            show_appearance: false,
            appearance: AppearanceState::default(),
            kit: UiKit::new(),
            header_exclusions: Vec::new(),
            toggle_a: true,
            toggle_b: false,
            segment_idx: 1,
            slider_val: 72.0,
            sample_text: "Liquid Glass 2026".into(),
            active_edit: None,
        }
    }

    fn commit_edit(&mut self) {
        if let Some(ed) = self.active_edit.take()
            && ed.id == SEARCH_FIELD_ID
        {
            self.sample_text = ed.text;
        }
        let _ = self.appearance.commit_hex(&mut self.theme);
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn draw_frame(
        &mut self,
        cv: &mut Canvas,
        w_px: u32,
        h_px: u32,
        scale: f32,
        acc: liquid_glass_win::Accessibility,
        layered: bool,
        window_active: bool,
        ime_preedit: Option<&str>,
        raw_inp: InputState,
    ) -> HeaderEvent {
        let p = Paint::from_theme(self.theme, acc, layered);
        cv.begin(w_px, h_px, scale, p.bg);
        cv.ambient_wash(280.0, 140.0, 440.0, p.accent, if p.dark { 42 } else { 28 });
        cv.ambient_wash(
            LOGICAL_W - 200.0,
            LOGICAL_H - 120.0,
            380.0,
            p.secondary,
            if p.dark { 34 } else { 22 },
        );
        cv.begin_ink_layer(true);

        let inp = self.kit.begin_frame(raw_inp, p.still);
        let bg_inp = if self.show_appearance {
            inp.masked()
        } else {
            inp
        };

        let sections = [
            SidebarSection {
                y: 72.0,
                label: "SHOWCASE",
            },
            SidebarSection {
                y: 232.0,
                label: "SYSTEM",
            },
        ];
        let nav_items = [
            SidebarNavItem {
                center_y: 112.0,
                label: "Overview",
                badge_dot: Some(p.ok),
            },
            SidebarNavItem {
                center_y: 150.0,
                label: "Controls",
                badge_dot: None,
            },
            SidebarNavItem {
                center_y: 188.0,
                label: "Optics & Loupe",
                badge_dot: Some(p.accent),
            },
            SidebarNavItem {
                center_y: 270.0,
                label: "Languages",
                badge_dot: None,
            },
        ];
        if let Some(next_page) = draw_sidebar(
            &mut self.kit,
            cv,
            p,
            DEFAULT_RAIL_W,
            LOGICAL_H,
            &sections,
            &nav_items,
            self.page,
            bg_inp,
            |cv, idx, x, y, col| match idx {
                0 => {
                    cv.polyline(
                        &[
                            (x + 2.0, y + 12.0),
                            (x + 6.0, y + 6.0),
                            (x + 10.0, y + 10.0),
                            (x + 15.0, y + 3.0),
                        ],
                        1.5,
                        col,
                        false,
                    );
                }
                1 => {
                    cv.ring(Rect::new(x + 2.0, y + 4.0, 14.0, 9.0), 4.5, 1.4, col);
                    cv.dot(x + 11.5, y + 8.5, 2.6, col);
                }
                2 => {
                    cv.ring(Rect::new(x + 2.0, y + 2.0, 13.0, 13.0), 6.5, 1.4, col);
                    cv.dot(x + 8.5, y + 8.5, 2.2, col);
                }
                _ => {
                    cv.ring(Rect::new(x + 2.0, y + 2.0, 13.0, 13.0), 6.5, 1.4, col);
                    cv.line(x + 2.5, y + 8.5, x + 14.5, y + 8.5, 1.2, col);
                }
            },
        ) {
            self.commit_edit();
            self.page = next_page;
        }

        // Sidebar brand mark & footer.
        cv.ring_alpha(
            Rect::new(22.0, 22.0, 20.0, 20.0),
            6.0,
            1.5,
            p.accent_ui(),
            235,
        );
        cv.rounded_ink(Rect::new(26.0, 27.0, 12.0, 3.6), 1.8, p.accent_ui(), 255);
        cv.rounded_ink(Rect::new(26.0, 33.0, 8.0, 3.6), 1.8, p.secondary, 255);
        cv.text(Font::Semibold, 16.0, 50.0, 22.0, p.fg, "Liquid Glass");
        cv.fill_ink(
            Rect::new(20.0, LOGICAL_H - 54.0, DEFAULT_RAIL_W - 40.0, 1.0),
            p.line,
            140,
        );
        cv.dot(28.0, LOGICAL_H - 31.0, 3.8, p.ok);
        cv.text(
            Font::Semibold,
            12.5,
            39.0,
            LOGICAL_H - 39.0,
            p.fg,
            "D3D11 SM 5.0",
        );
        cv.text_right(
            Font::Mono,
            11.0,
            DEFAULT_RAIL_W - 18.0,
            LOGICAL_H - 38.0,
            p.muted,
            "v0.1.0",
        );

        let page_title = match self.page {
            0 => "Liquid Glass Overview",
            1 => "Interactive Controls",
            2 => "Refraction & Optical Loupe",
            _ => "5-Language Localization",
        };
        let lang_lbl = self.lang.code().to_ascii_uppercase();
        let toolbar = [
            HeaderToolbarItem {
                label: &lang_lbl,
                width: 58.0,
                badge_dot: false,
            },
            HeaderToolbarItem {
                label: self.lang.tr("Appearance"),
                width: 112.0,
                badge_dot: false,
            },
        ];
        let header_ev = draw_header(
            &mut self.kit,
            cv,
            p,
            DEFAULT_RAIL_W,
            DEFAULT_HEADER_H,
            LOGICAL_W,
            page_title,
            Some("GPU · 60–165 Hz"),
            &toolbar,
            &mut self.header_exclusions,
            bg_inp,
        );
        match header_ev {
            HeaderEvent::ToolbarItemClicked(0) => {
                let idx = Lang::ALL.iter().position(|&l| l == self.lang).unwrap_or(0);
                self.lang = Lang::ALL[(idx + 1) % Lang::ALL.len()];
            }
            HeaderEvent::ToolbarItemClicked(1) => {
                self.commit_edit();
                self.show_appearance = !self.show_appearance;
            }
            _ => {}
        }

        // Main content region.
        let cx = DEFAULT_RAIL_W + 24.0;
        let cy = DEFAULT_HEADER_H + 18.0;
        let cw = LOGICAL_W - cx - 22.0;

        // Top hero metrics card + optical chart with live Loupe.
        let hero_r = Rect::new(cx, cy, cw, 232.0);
        draw_card(&mut self.kit, cv, p, hero_r, bg_inp);
        cv.text(
            Font::Semibold,
            15.0,
            hero_r.x + 20.0,
            hero_r.y + 16.0,
            p.fg,
            "Real-Time Optical Refraction & Cauchy RGB Prism",
        );
        draw_status_pill(
            cv,
            p,
            Rect::new(hero_r.x + hero_r.w - 166.0, hero_r.y + 14.0, 146.0, 26.0),
            p.ok,
            "WCAG 2.2 AA",
        );

        // Chart curve with live optical GlassKind::Loupe!
        let chart = Rect::new(hero_r.x + 20.0, hero_r.y + 52.0, hero_r.w - 40.0, 158.0);
        cv.register_continuous_zone(chart);
        let samples = [
            34.0f32, 46.0, 42.0, 58.0, 74.0, 68.0, 82.0, 78.0, 91.0, 85.0, 94.0, 88.0,
        ];
        let mut pts = Vec::with_capacity(samples.len());
        let mut baseline = Vec::with_capacity(samples.len());
        for (i, &val) in samples.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let frac = i as f32 / (samples.len() - 1) as f32;
            let px = chart.x + 12.0 + (chart.w - 24.0) * frac;
            let py = chart.y + chart.h - 16.0 - (chart.h - 32.0) * (val / 100.0);
            pts.push((px, py));
            baseline.push((px, chart.y + chart.h - 16.0));
        }
        cv.chart_area(&pts, chart.y + chart.h - 16.0, p.accent);
        cv.polyline(&pts, 2.4, p.accent_ui(), false);
        cv.polyline(&baseline, 1.0, p.line, true);

        let loupe_idx = if chart.contains(bg_inp.mx, bg_inp.my) {
            let rel = ((bg_inp.mx - chart.x) / chart.w.max(1.0)).clamp(0.0, 1.0);
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let i = (rel * (samples.len() - 1) as f32).round() as usize;
            Some(i.min(samples.len() - 1))
        } else {
            Some(8) // Showcase default spotlight point
        };
        if let Some(li) = loupe_idx {
            let (lx, ly) = pts[li];
            let val_s = format!("{:.0}% throughput", samples[li]);
            draw_loupe(
                cv,
                p,
                lx,
                ly,
                22.0,
                "GPU Glass Pass",
                &[(&val_s, p.accent_ui()), ("0.35 ms · 60–165 Hz", p.muted)],
                chart,
            );
        }

        // Bottom two-column interactive showcase cards.
        let card_y = cy + 248.0;
        let card_h = LOGICAL_H - card_y - 22.0;
        let half_w = (cw - 16.0) * 0.5;
        let left_card = Rect::new(cx, card_y, half_w, card_h);
        let right_card = Rect::new(cx + half_w + 16.0, card_y, half_w, card_h);
        draw_card(&mut self.kit, cv, p, left_card, bg_inp);
        draw_card(&mut self.kit, cv, p, right_card, bg_inp);

        // Left card: Controls & Motion.
        let lx = left_card.x + 20.0;
        let lw_in = left_card.w - 40.0;
        cv.text(
            Font::Semibold,
            14.5,
            lx,
            left_card.y + 16.0,
            p.fg,
            "Liquid Glass Controls",
        );
        if let Some(seg) = draw_segment(
            &mut self.kit,
            cv,
            p,
            Rect::new(lx, left_card.y + 46.0, lw_in, 34.0),
            &["Clear", "Frost", "Prism", "Subtle"],
            self.segment_idx,
            bg_inp,
        ) {
            self.segment_idx = seg;
            self.theme.apply_glass_preset(seg);
        }
        if draw_toggle(
            &mut self.kit,
            cv,
            p,
            Rect::new(lx, left_card.y + 94.0, lw_in, 30.0),
            "Live desktop lens refraction",
            self.toggle_a,
            bg_inp,
        ) {
            self.toggle_a = !self.toggle_a;
        }
        if draw_toggle(
            &mut self.kit,
            cv,
            p,
            Rect::new(lx, left_card.y + 130.0, lw_in, 30.0),
            "Cauchy RGB prism highlights",
            self.toggle_b,
            bg_inp,
        ) {
            self.toggle_b = !self.toggle_b;
        }
        let s_txt = format!("{:.0}%", self.slider_val);
        let _ = draw_slider(
            &mut self.kit,
            cv,
            p,
            stable_id(0x5000, "demo_slider"),
            Rect::new(lx, left_card.y + 170.0, lw_in, 34.0),
            "Crystal optical depth",
            &s_txt,
            &mut self.slider_val,
            0.0,
            100.0,
            bg_inp,
        );
        if draw_btn(
            &mut self.kit,
            cv,
            p,
            Rect::new(lx, left_card.y + 220.0, 152.0, 34.0),
            self.lang.tr("Appearance"),
            ButtonStyle::Primary,
            bg_inp,
        ) {
            self.commit_edit();
            self.show_appearance = true;
        }
        if draw_btn(
            &mut self.kit,
            cv,
            p,
            Rect::new(lx + 164.0, left_card.y + 220.0, 130.0, 34.0),
            "Show Toast",
            ButtonStyle::Secondary,
            bg_inp,
        ) {
            self.kit.show_toast(
                "Liquid Glass toast · WCAG verified",
                Duration::from_secs(3),
                bg_inp.now,
            );
        }

        // Right card: Text Input + 5-Language Preview + Semantic Status.
        let rx = right_card.x + 20.0;
        let rw_in = right_card.w - 40.0;
        cv.text(
            Font::Semibold,
            14.5,
            rx,
            right_card.y + 16.0,
            p.fg,
            "Text, IME & Localization",
        );
        let _ = draw_text_input(
            &mut self.kit,
            &mut self.active_edit,
            cv,
            p,
            SEARCH_FIELD_ID,
            Rect::new(rx, right_card.y + 48.0, rw_in, 34.0),
            &self.sample_text,
            "Type text, Cyrillic, 日本語, 中文, 한국어…",
            TextInputStyle::default(),
            ime_preedit,
            bg_inp,
        );

        let lang_names: [&str; 5] = ["EN", "RU", "JA", "ZH", "KO"];
        let cur_lang = Lang::ALL.iter().position(|&l| l == self.lang).unwrap_or(0);
        if let Some(li) = draw_segment(
            &mut self.kit,
            cv,
            p,
            Rect::new(rx, right_card.y + 96.0, rw_in, 32.0),
            &lang_names,
            cur_lang,
            bg_inp,
        ) {
            self.lang = Lang::ALL[li];
        }

        let _ = cv.text_wrapped(
            Font::Regular,
            12.0,
            Rect::new(rx, right_card.y + 136.0, rw_in, 34.0),
            15.5,
            2,
            p.muted,
            self.lang.tr("Live desktop lens refraction + curved squircle glass & RGB prism on every control."),
        );
        // Semantic status colors (never hue-shifted!)
        let sw = (rw_in - 16.0) / 3.0;
        draw_status_pill(
            cv,
            p,
            Rect::new(rx, right_card.y + 174.0, sw, 28.0),
            p.ok,
            "Healthy",
        );
        draw_status_pill(
            cv,
            p,
            Rect::new(rx + sw + 8.0, right_card.y + 174.0, sw, 28.0),
            p.warn,
            "Pending",
        );
        draw_status_pill(
            cv,
            p,
            Rect::new(rx + (sw + 8.0) * 2.0, right_card.y + 174.0, sw, 28.0),
            p.err,
            "Alert",
        );

        cv.text_clip(
            Font::Mono,
            11.5,
            Rect::new(rx, right_card.y + 218.0, rw_in, 22.0),
            p.muted,
            &format!(
                "Hue {:+}° · Opacity {}% · Blur {}% · Prism {}%",
                self.theme.hue_shift,
                self.theme.background_opacity,
                self.theme.background_blur,
                self.theme.glass_dispersion,
            ),
            false,
        );

        if self.show_appearance {
            let outcome = draw_appearance_studio(
                &mut self.appearance,
                &mut self.kit,
                cv,
                p,
                &mut self.theme,
                &mut self.ui_scale,
                AppearanceConfig::default(),
                &self.lang,
                LOGICAL_W,
                LOGICAL_H,
                ime_preedit,
                inp,
            );
            if outcome.closed {
                self.show_appearance = false;
            }
        }

        let _ = self.kit.end_frame(cv, p, LOGICAL_W, LOGICAL_H, false);

        cv.uniforms = FrameUniforms::from_theme_paint(
            w_px,
            h_px,
            scale,
            self.theme,
            p,
            window_active,
            (raw_inp.mx, raw_inp.my),
            DEFAULT_RAIL_W,
            8.0,
            GlassCorner::Squircle,
        );
        header_ev
    }
}

#[cfg(feature = "audit")]
fn run_capture(dir: &std::path::Path) -> liquid_glass_win::Result<()> {
    use liquid_glass_win::AuditRunner;

    std::fs::create_dir_all(dir)?;
    let mut runner = AuditRunner::new("LiquidGlassWin.Showcase.Audit", LOGICAL_W, LOGICAL_H)?;
    let (w_px, h_px) = runner.size();
    let scale = runner.scale();
    let mut cv = Canvas::new()?;
    let idle = InputState {
        mx: -999.0,
        my: -999.0,
        press_x: -999.0,
        press_y: -999.0,
        pressed: false,
        down: false,
        clicked: false,
        right_clicked: false,
        wheel: 0.0,
        ctrl: false,
        shift: false,
        now: Instant::now(),
    };

    let scenarios: [(&str, u8, i16, usize, bool, bool); 5] = [
        ("dark-overview.png", 0, 0, 0, false, false),
        ("light-overview.png", 1, 0, 1, false, false),
        ("appearance-modal.png", 4, 0, 2, true, false),
        ("hue-shift-prism.png", 0, 135, 2, false, false),
        ("reduce-transparency.png", 0, 0, 0, false, true),
    ];

    for (file, preset, hue, glass_preset, show_app, reduce_tr) in scenarios {
        let mut app = ShowcaseApp::new();
        app.theme.apply_preset(preset);
        app.theme.apply_glass_preset(glass_preset);
        app.theme.hue_shift = hue;
        app.theme.reduce_transparency = reduce_tr;
        app.show_appearance = show_app;
        app.segment_idx = glass_preset;

        // Warm 2 frames so entrance animations settle cleanly to 1.0 under Reduce Motion = true.
        let settled_acc = liquid_glass_win::Accessibility {
            still: true,
            ..Default::default()
        };
        for _ in 0..2 {
            let _ = app.draw_frame(
                &mut cv,
                u32::try_from(w_px).unwrap_or(1120),
                u32::try_from(h_px).unwrap_or(680),
                scale,
                settled_acc,
                !reduce_tr,
                true,
                None,
                idle,
            );
        }
        let report = runner.capture(&cv, app.theme.resolved_colors()[0])?;
        assert!(
            report.premultiplied_valid,
            "{file}: invalid premultiplied BGRA"
        );
        let [bg, _, _, _, _, _, _, _] = app.theme.resolved_colors();
        report.save_png(&dir.join(file), bg)?;
        println!(
            "Captured {file} ({}x{}, gpu={})",
            report.width, report.height, report.layered_gpu
        );
    }

    // Also render 2× offscreen Acrylic tray popup preview!
    let popup_spec = PopupSpec {
        class_name: "LiquidGlassWin.ShowcasePopup".into(),
        title: "Liquid Glass — Tray".into(),
        heading: "Liquid Glass".into(),
        badge: "v0.1.0".into(),
        width_dip: 288,
        theme: Theme::default(),
        items: vec![
            PopupItem::ActionRow {
                id: 1,
                label: "Open Showcase".into(),
                right_label: Some("Live".into()),
                icon: PopupIcon::Window,
                tone: RowTone::Highlight,
            },
            PopupItem::PillStrip(vec![
                PopupPill {
                    id: 2,
                    label: "Clear".into(),
                    active: false,
                },
                PopupPill {
                    id: 3,
                    label: "Prism".into(),
                    active: true,
                },
                PopupPill {
                    id: 4,
                    label: "Frost".into(),
                    active: false,
                },
            ]),
            PopupItem::Separator,
            PopupItem::StatusRow {
                id: 5,
                label: "D3D11 Compositor".into(),
                status_text: "ACTIVE".into(),
                dot_rgb: 0x34_d399,
                active: true,
                muted: false,
            },
            PopupItem::Separator,
            PopupItem::ToggleRow {
                id: 6,
                label: "Start with Windows".into(),
                icon: PopupIcon::Bolt,
                checked: true,
                keep_open: true,
            },
            PopupItem::ActionRow {
                id: 7,
                label: "Quit".into(),
                right_label: None,
                icon: PopupIcon::Quit,
                tone: RowTone::Danger,
            },
        ],
    };
    render_popup_preview_png(&dir.join("tray-popup.png"), &popup_spec, 2.0, Some(1))?;
    println!("Captured tray-popup.png");
    Ok(())
}

fn main() -> liquid_glass_win::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--capture-dir") {
        let dir = args
            .get(pos + 1)
            .map_or_else(|| PathBuf::from("previews"), PathBuf::from);
        #[cfg(feature = "audit")]
        return run_capture(&dir);
        #[cfg(not(feature = "audit"))]
        {
            let _ = dir;
            return Err(liquid_glass_win::GlassError::invalid_state(
                "Rebuild with `--features audit` to use `--capture-dir`",
            ));
        }
    }

    let mut surface = WindowSurface::new(WindowConfig::fixed(
        "Liquid Glass Showcase",
        "LiquidGlassWin.Showcase.Main",
        LOGICAL_W,
        LOGICAL_H,
    ))?;
    let mut cv = Canvas::new()?;
    let mut app = ShowcaseApp::new();
    let mut last_hover_sig = 0u64;

    loop {
        let editing = app.active_edit.is_some() || app.appearance.hex_edit.is_some();
        let Some(frame) = surface.poll(editing) else {
            break;
        };
        if frame.blurred {
            app.kit.focus.blur();
            app.kit.release_drags();
            app.appearance.modal.end_drag();
        }
        for k in frame.keys {
            if let Some(ed) = app.appearance.hex_edit.as_mut() {
                match ed.on_key(k, frame.input.now) {
                    EditKeyOutcome::Commit => {
                        let _ = app.appearance.commit_hex(&mut app.theme);
                    }
                    EditKeyOutcome::Cancel => {
                        app.appearance.hex_edit = None;
                    }
                    EditKeyOutcome::Modified | EditKeyOutcome::Ignored => {}
                }
                surface.dirty = true;
                continue;
            }
            if let Some(ed) = app.active_edit.as_mut() {
                match ed.on_key(k, frame.input.now) {
                    EditKeyOutcome::Commit => app.commit_edit(),
                    EditKeyOutcome::Cancel => {
                        app.active_edit = None;
                    }
                    EditKeyOutcome::Modified | EditKeyOutcome::Ignored => {}
                }
                surface.dirty = true;
                continue;
            }
            match k {
                Key::Escape if app.show_appearance => {
                    if app.appearance.handle_escape() {
                        app.show_appearance = false;
                    }
                    surface.dirty = true;
                }
                Key::ScaleUp => {
                    app.ui_scale = step_ui_scale(app.ui_scale, 1);
                    surface.resize_for_scale(app.ui_scale);
                }
                Key::ScaleDown => {
                    app.ui_scale = step_ui_scale(app.ui_scale, -1);
                    surface.resize_for_scale(app.ui_scale);
                }
                Key::ScaleReset => {
                    app.ui_scale = UI_SCALE_STOPS[2];
                    surface.resize_for_scale(app.ui_scale);
                }
                Key::Screenshot => {
                    let _ = surface.copy_screenshot_to_clipboard();
                    app.kit.show_toast(
                        "Screenshot copied to clipboard",
                        Duration::from_secs(3),
                        frame.input.now,
                    );
                    surface.dirty = true;
                }
                other => {
                    if app.kit.focus.on_key(other, false) {
                        surface.dirty = true;
                    }
                }
            }
        }
        for ch in frame.chars {
            if let Some(ed) = app.appearance.hex_edit.as_mut() {
                if ed.insert_char(ch, frame.input.now) {
                    let _ = app.appearance.sync_live_hex(&mut app.theme);
                    surface.dirty = true;
                }
            } else if let Some(ed) = app.active_edit.as_mut()
                && ed.insert_char(ch, frame.input.now)
            {
                surface.dirty = true;
            }
        }
        if frame.input.ctrl && frame.input.wheel.abs() > 0.01 {
            app.ui_scale =
                step_ui_scale(app.ui_scale, if frame.input.wheel > 0.0 { 1 } else { -1 });
            surface.resize_for_scale(app.ui_scale);
        }

        let live_refract = app.theme.live_desktop_refraction && !app.theme.reduce_transparency;
        let desktop_dirty = surface.poll_desktop_dirty(live_refract);
        let cur_edit = app
            .appearance
            .hex_edit
            .as_ref()
            .or(app.active_edit.as_ref());
        let timer_dirty = app
            .kit
            .tick(frame.input.now, cur_edit, app.theme.reduce_motion);
        let hov_sig = cv.hover_signature(
            frame.input.mx,
            frame.input.my,
            DEFAULT_RAIL_W,
            DEFAULT_HEADER_H,
        );
        if hov_sig != last_hover_sig {
            last_hover_sig = hov_sig;
            surface.dirty = true;
        }
        let anim_active = app.kit.wants_animation(cur_edit) || app.appearance.modal.is_dragging();

        if surface.dirty || timer_dirty || anim_active {
            surface.dirty = false;
            let (w_px, h_px) = surface.size();
            let scale = surface.scale();
            let prev_theme = app.theme;
            let prev_scale = app.ui_scale;
            let ev = app.draw_frame(
                &mut cv,
                u32::try_from(w_px).unwrap_or(1120),
                u32::try_from(h_px).unwrap_or(680),
                scale,
                surface.accessibility(),
                surface.layered,
                surface.focused(),
                frame.ime_preedit.as_deref(),
                frame.input,
            );
            if app.theme != prev_theme {
                surface.apply_frame_chrome(&app.theme);
            }
            if app.ui_scale != prev_scale {
                surface.resize_for_scale(app.ui_scale);
            }
            let modal_r = if app.show_appearance {
                app.appearance.modal.rect
            } else {
                None
            };
            surface.set_drag_region(
                scale,
                app.ui_scale,
                DEFAULT_HEADER_H,
                &app.header_exclusions,
                modal_r,
            );
            surface.set_cursor(
                app.kit.hover_input,
                cv.point_in_glass(frame.input.mx, frame.input.my),
            );
            let [bg, _, _, _, _, _, _, _] = app.theme.resolved_colors();
            surface.present(&cv, bg, live_refract)?;

            match ev {
                HeaderEvent::DragWindow => surface.begin_drag(),
                HeaderEvent::Minimize => surface.minimize(),
                HeaderEvent::Close => break,
                HeaderEvent::None
                | HeaderEvent::ContextPillClicked
                | HeaderEvent::ToolbarItemClicked(_) => {}
            }
        } else if desktop_dirty {
            let _ = surface.present_backdrop_only();
        } else if surface.focused() && cv.point_in_glass(frame.input.mx, frame.input.my) {
            let _ = surface.present_pointer_only(frame.input.mx, frame.input.my);
        }

        let wait = adaptive_wait_duration(LoopCadence {
            animating: anim_active,
            dragging: surface.is_dragging() || app.appearance.modal.is_dragging(),
            focused: surface.focused(),
            minimized: surface.minimized(),
            live_desktop_refraction: live_refract,
            desktop_occluded: surface.is_desktop_occluded(),
        });
        surface.wait(wait);
    }

    Ok(())
}
