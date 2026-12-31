//! GPU Apple Liquid Glass rendering engine (`DirectComposition` + D3D11 + borderless WGC).

pub mod compositor;
pub mod desktop_capture;
pub mod host_glass;
pub mod shader_cache;

pub use compositor::{OffscreenRenderer, Scene};
pub use desktop_capture::{DesktopCapture, ScreenRect};
pub use host_glass::HostOptics;
