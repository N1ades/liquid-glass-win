//! Apple Liquid Glass 2026 UI framework: owned spring motion, keyboard focus + Tab trapping,
//! full single-line text editing with CJK IME preview, core widgets, draggable modal sheets,
//! floating sidebar + header chrome, and plug-and-play localized Appearance Studio.

pub mod appearance;
pub mod edit;
pub mod focus;
pub mod modal;
pub mod motion;
pub mod shell;
pub mod widgets;

pub use appearance::{
    AppearanceConfig, AppearanceOutcome, AppearanceState, draw_appearance_studio,
};
pub use edit::{
    EditKeyOutcome, TextEditState, TextFilter, TextInputStyle, clamp_char_boundary,
    next_char_boundary, next_word_boundary, prev_char_boundary, prev_word_boundary, word_bounds_at,
};
pub use focus::FocusManager;
pub use modal::{ModalFrame, ModalState, begin_modal, end_modal, rect_union};
pub use motion::{AnimBank, anim_key, integrate_spring, stable_id};
pub use shell::{
    DEFAULT_HEADER_H, DEFAULT_RAIL_W, HeaderEvent, HeaderToolbarItem, SidebarNavItem,
    SidebarSection, draw_header, draw_sidebar,
};
pub use widgets::{
    ButtonStyle, UiKit, draw_btn, draw_card, draw_loupe, draw_scrollbar, draw_segment, draw_slider,
    draw_status_pill, draw_text_input, draw_toast, draw_toggle, draw_toggle_ex,
};
