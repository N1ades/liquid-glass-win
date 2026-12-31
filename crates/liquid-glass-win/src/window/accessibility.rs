//! Windows OS accessibility preference queries (`Reduce Transparency`, `Reduce Motion`,
//! and `High Contrast`).
//!
//! Call once at window creation and refresh only when Windows broadcasts `WM_SETTINGCHANGE`,
//! `WM_THEMECHANGED`, or `WM_DWMCOLORIZATIONCOLORCHANGED` — never poll per-frame.

use crate::theme::Accessibility;

/// Reads Windows accessibility flags (transparency effects, UI animations, high contrast).
#[must_use]
pub fn read_accessibility() -> Accessibility {
    #[cfg(feature = "gpu")]
    {
        use windows::UI::ViewManagement::{AccessibilitySettings, UISettings};
        let options = UISettings::new().ok();
        let high_contrast = AccessibilitySettings::new()
            .and_then(|a| a.HighContrast())
            .unwrap_or(false);
        let still = options.as_ref().and_then(|o| o.AnimationsEnabled().ok()) == Some(false);
        let solid = options
            .as_ref()
            .and_then(|o| o.AdvancedEffectsEnabled().ok())
            == Some(false);
        Accessibility {
            solid,
            still,
            high_contrast,
        }
    }
    #[cfg(not(feature = "gpu"))]
    {
        read_accessibility_win32()
    }
}

#[cfg(not(feature = "gpu"))]
fn read_accessibility_win32() -> Accessibility {
    const SPI_GETHIGHCONTRAST: u32 = 0x0042;
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    const HCF_HIGHCONTRASTON: u32 = 0x0000_0001;
    const HKEY_CURRENT_USER: isize = -2_147_483_647_i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const REG_DWORD: u32 = 4;

    #[repr(C)]
    struct HighContrastW {
        size: u32,
        flags: u32,
        scheme: *mut u16,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            pv_param: *mut std::ffi::c_void,
            win_ini: u32,
        ) -> i32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            key: isize,
            subkey: *const u16,
            options: u32,
            access: u32,
            result: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            key: isize,
            name: *const u16,
            reserved: *const u32,
            ty: *mut u32,
            data: *mut u8,
            len: *mut u32,
        ) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }

    let mut hc = HighContrastW {
        size: u32::try_from(size_of::<HighContrastW>()).unwrap_or(16),
        flags: 0,
        scheme: std::ptr::null_mut(),
    };
    // SAFETY: `hc` is initialized with its exact byte size and valid for the duration of the call.
    let high_contrast = unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.size, (&raw mut hc).cast(), 0) != 0
    } && (hc.flags & HCF_HIGHCONTRASTON) != 0;

    let mut anim_on: i32 = 1;
    // SAFETY: `anim_on` is a valid out-pointer to a 4-byte Win32 BOOL.
    let still = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut anim_on).cast(), 0) != 0
    } && anim_on == 0;

    let mut solid = false;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let val_name: Vec<u16> = "EnableTransparency".encode_utf16().chain(Some(0)).collect();
    let mut hkey: isize = 0;
    // SAFETY: NUL-terminated UTF-16 subkey and valid out-pointer `hkey`.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_READ,
            &raw mut hkey,
        )
    } == 0
    {
        let mut ty = 0u32;
        let mut val = 1u32;
        let mut len = 4u32;
        // SAFETY: `hkey` is an open registry handle, `val` holds 4 bytes.
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                std::ptr::null(),
                &raw mut ty,
                (&raw mut val).cast(),
                &raw mut len,
            )
        };
        if rc == 0 && ty == REG_DWORD && val == 0 {
            solid = true;
        }
        // SAFETY: `hkey` was opened by `RegOpenKeyExW`.
        unsafe {
            let _ = RegCloseKey(hkey);
        }
    }

    Accessibility {
        solid,
        still,
        high_contrast,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_accessibility_succeeds_without_panicking() {
        let _acc = read_accessibility();
    }
}
