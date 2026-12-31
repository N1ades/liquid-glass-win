//! Frameless Windows 11 Liquid Glass window host, drag, accessibility, and adaptive sleep loop.

pub mod accessibility;
pub mod drag;
pub mod host;
pub mod loop_runner;

pub use accessibility::read_accessibility;
pub use drag::{DragRegion, clamp_drag_y, primary_mouse_vk};
pub use host::{
    InputState, Key, PollFrame, PowerEvent, WindowConfig, WindowSizeMode, WindowSurface, WorkArea,
    fitted_dpi_rect, map_vk, primary_work_area, set_window_icon_resource,
};
pub use loop_runner::{LoopCadence, adaptive_wait_duration};
