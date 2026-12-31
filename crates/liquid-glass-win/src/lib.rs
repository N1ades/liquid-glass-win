//! # `liquid-glass-win`
//!
//! Native Windows 11 Apple Liquid Glass UI engine in pure Rust:
//! - D3D11 SM 5.0 optical refraction, Cauchy RGB prism dispersion, 5-level Jorge Jimenez Gaussian mipmap pyramid
//! - Capture-safe (`WDA_NONE`) zero-copy borderless WGC live desktop refraction + DWM-26100-safe `HostBackdropBrush` fallback
//! - 4-plane 64×64 dirty-tile software `Canvas` with bounded OS/CJK glyph atlas & CPU parity renderer
//! - WCAG 2.2 contrast-verified 6-preset + 8-slot Custom theming + decorative Accent Hue Shift + 4 optical profiles
//! - 5-language localization (`En`, `Ru`, `Ja`, `Zh`, `Ko`), spring motion, keyboard/IME focus, widgets, Appearance Studio,
//!   frameless multi-window host, zero-lag `VBlank` drag, tray daemon, `< 25 ms` Acrylic popup, and floating mini-widget.

#[cfg(feature = "audit")]
pub mod audit;
pub mod canvas;
pub mod error;
#[cfg(feature = "gpu")]
pub mod gpu;
pub mod i18n;
#[cfg(feature = "mini-widget")]
pub mod mini_widget;
#[cfg(feature = "popup")]
pub mod popup;
pub mod theme;
#[cfg(feature = "tray")]
pub mod tray;
pub mod ui;
pub mod window;

#[cfg(feature = "audit")]
pub use audit::{AuditReport, AuditRunner, validate_premultiplied_bgra};
pub use canvas::{Canvas, Font, FrameUniforms, GlassCorner, GlassElement, GlassKind, Rect};
pub use error::{GlassError, Result};
#[cfg(feature = "gpu")]
pub use gpu::{DesktopCapture, HostOptics, Scene, ScreenRect};
pub use i18n::{Lang, UiStrings};
#[cfg(feature = "mini-widget")]
pub use mini_widget::{MiniWidgetConfig, MiniWidgetHandle};
#[cfg(feature = "popup")]
pub use popup::{
    POPUP_EX_STYLE, PopupIcon, PopupItem, PopupPill, PopupSpec, RowTone, render_popup_preview_png,
    run_popup,
};
pub use theme::{
    Accessibility, AppearanceSave, GLASS_PRESETS, GlassPreset, IniKeyStyle, NAMES, PRESETS, Paint,
    SECONDARY_PRESETS, Theme, UI_SCALE_MAX, UI_SCALE_MIN, UI_SCALE_STOPS, step_ui_scale,
};
pub use ui::{
    AnimBank, AppearanceConfig, AppearanceOutcome, AppearanceState, ButtonStyle, DEFAULT_HEADER_H,
    DEFAULT_RAIL_W, EditKeyOutcome, FocusManager, HeaderEvent, HeaderToolbarItem, ModalFrame,
    ModalState, SidebarNavItem, SidebarSection, TextEditState, TextFilter, TextInputStyle, UiKit,
    anim_key, begin_modal, draw_appearance_studio, draw_btn, draw_card, draw_header, draw_loupe,
    draw_scrollbar, draw_segment, draw_sidebar, draw_slider, draw_status_pill, draw_text_input,
    draw_toast, draw_toggle, draw_toggle_ex, end_modal, integrate_spring, stable_id,
};
pub use window::{
    DragRegion, InputState, Key, LoopCadence, PollFrame, PowerEvent, WindowConfig, WindowSizeMode,
    WindowSurface, WorkArea, adaptive_wait_duration, read_accessibility,
};
