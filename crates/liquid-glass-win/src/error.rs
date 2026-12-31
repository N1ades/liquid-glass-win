//! Typed error model for `liquid-glass-win`.

use std::fmt;
use std::io;

/// Unified error type returned by canvas, GPU compositor, desktop capture, windowing, and persistence APIs.
#[derive(Debug)]
pub enum GlassError {
    /// Failed to load or parse a required OS/embedded font face.
    Font(String),
    /// Transient swapchain/capture size or external-minimize race; caller should keep GPU scene alive and retry next frame.
    TransientFrame(&'static str),
    /// D3D11/DXGI reported `DXGI_ERROR_DEVICE_REMOVED` or `DXGI_ERROR_DEVICE_RESET` (`HRESULT`).
    DeviceLost(i32),
    /// Win32 / COM / `DirectComposition` / D3D11 failure with message and optional `HRESULT`.
    Platform { message: String, code: Option<i32> },
    /// Shader compilation or DXBC cache error.
    Shader(String),
    /// Filesystem I/O or atomic persistence failure.
    Io(io::Error),
    /// Invalid configuration or malformed persisted state.
    InvalidState(String),
}

impl GlassError {
    /// Creates an invalid-state error with a descriptive message.
    pub fn invalid_state(message: impl Into<String>) -> Self {
        Self::InvalidState(message.into())
    }

    /// Creates a platform error with a descriptive message.
    pub fn platform(message: impl Into<String>) -> Self {
        Self::Platform {
            message: message.into(),
            code: None,
        }
    }

    /// Creates a platform error carrying a Win32/COM `HRESULT`.
    pub fn hresult(message: impl Into<String>, code: i32) -> Self {
        const DXGI_ERROR_DEVICE_REMOVED: i32 = 0x887A_0005_u32 as i32;
        const DXGI_ERROR_DEVICE_RESET: i32 = 0x887A_0007_u32 as i32;
        if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
            Self::DeviceLost(code)
        } else {
            Self::Platform {
                message: message.into(),
                code: Some(code),
            }
        }
    }

    /// Returns true if this error represents D3D11/DXGI device loss requiring GPU re-initialization.
    pub const fn is_device_lost(&self) -> bool {
        matches!(self, Self::DeviceLost(_))
    }

    /// Returns true if this error is a transient frame/resize race that should be retried next frame.
    pub const fn is_transient(&self) -> bool {
        matches!(self, Self::TransientFrame(_))
    }
}

impl fmt::Display for GlassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Font(m) => write!(f, "font error: {m}"),
            Self::TransientFrame(m) => write!(f, "transient frame state: {m}"),
            Self::DeviceLost(hr) => write!(f, "D3D11/DXGI device lost (0x{hr:08X})"),
            Self::Platform {
                message,
                code: Some(hr),
            } => {
                write!(f, "platform error ({message}: 0x{hr:08X})")
            }
            Self::Platform {
                message,
                code: None,
            } => write!(f, "platform error: {message}"),
            Self::Shader(m) => write!(f, "shader error: {m}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::InvalidState(m) => write!(f, "invalid state: {m}"),
        }
    }
}

impl std::error::Error for GlassError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for GlassError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[cfg(feature = "gpu")]
impl From<windows_core::Error> for GlassError {
    fn from(value: windows_core::Error) -> Self {
        Self::hresult(value.message(), value.code().0)
    }
}

/// Convenience result alias for `liquid-glass-win`.
pub type Result<T> = std::result::Result<T, GlassError>;
