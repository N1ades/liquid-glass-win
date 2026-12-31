//! Build-script helper for Windows 11 Liquid Glass native applications.
//!
//! Generates compiled Win32 `.res` files containing:
//! - Multi-resolution (`16..=64 px`) 32-bit BGRA icon groups (one or more icon IDs for dynamic tray states).
//! - An embedded `PerMonitorV2` DPI-awareness + `SegmentHeap` application manifest.
//! - Optional MSVC `/DELAYLOAD` linker directives so idle tray daemons avoid loading D3D11/DXGI/DWM/GDI DLLs.

use std::io;
use std::path::{Path, PathBuf};

/// Standard icon resolutions packed into each Win32 icon group (`16..=64 px`, 100%-200% DPI).
pub const STANDARD_ICON_SIZES: [usize; 5] = [16, 24, 32, 48, 64];

/// Standard Windows graphics/DWM/GDI/registry DLLs safe to `/DELAYLOAD` in multi-process tray apps.
pub const DEFAULT_DELAYLOAD_DLLS: &[&str] = &[
    "GDI32.dll",
    "ADVAPI32.dll",
    "dwmapi.dll",
    "d3d11.dll",
    "dxgi.dll",
    "d3dcompiler_47.dll",
];

/// Configuration for generating a Win32 resource object and Cargo linker directives.
#[derive(Clone, Debug)]
pub struct WinResourceConfig {
    /// Cargo binary target name (used for `cargo:rustc-link-arg-bin=<bin>=...`).
    pub bin_name: String,
    /// Manifest `assemblyIdentity name="..."` (e.g. `"Nyades.QuotaWatch"`).
    pub assembly_name: String,
    /// 3-component `CARGO_PKG_VERSION` string (`.0` is appended automatically).
    pub version: String,
    /// Whether to emit `/DELAYLOAD` linker arguments.
    pub delayload_dlls: Vec<String>,
}

impl WinResourceConfig {
    /// Creates a new resource configuration using `CARGO_PKG_VERSION` (or `"0.1.0"`).
    pub fn new(bin_name: impl Into<String>, assembly_name: impl Into<String>) -> Self {
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
        Self {
            bin_name: bin_name.into(),
            assembly_name: assembly_name.into(),
            version,
            delayload_dlls: Vec::new(),
        }
    }

    /// Adds standard graphics/DWM/GDI `/DELAYLOAD` entries.
    pub fn with_default_delayloads(mut self) -> Self {
        self.delayload_dlls = DEFAULT_DELAYLOAD_DLLS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        self
    }

    /// Appends extra DLL names (e.g. `"winhttp.dll"`) to `/DELAYLOAD`.
    pub fn with_extra_delayload(mut self, dll: impl Into<String>) -> Self {
        self.delayload_dlls.push(dll.into());
        self
    }
}

/// Builder that packs one or more procedural icon groups + a `PerMonitorV2` manifest into a Win32 `.res` file.
#[derive(Debug)]
pub struct ResourceBuilder {
    res: Vec<u8>,
    next_icon_id: u16,
}

impl Default for ResourceBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourceBuilder {
    /// Starts a new Win32 `.res` binary stream with the required empty header record.
    pub fn new() -> Self {
        let mut res = Vec::with_capacity(64 * 1024);
        push_resource(&mut res, 0, 0, &[]);
        Self {
            res,
            next_icon_id: 1,
        }
    }

    /// Adds an `RT_GROUP_ICON` (`group_id`, starting at `1`) rasterized via 4×4 supersampling.
    ///
    /// `sample` receives normalized coordinates `(x, y)` in `[-1.0, 1.0]` and returns `Some([r, g, b])`
    /// for opaque coverage or `None` for transparent background.
    pub fn add_icon_group<F>(&mut self, group_id: u16, sizes: &[usize], mut sample: F) -> &mut Self
    where
        F: FnMut(f64, f64) -> Option<[u8; 3]>,
    {
        let mut group = Vec::with_capacity(6 + sizes.len() * 14);
        push_word(&mut group, 0);
        push_word(&mut group, 1);
        push_word(&mut group, sizes.len() as u16);

        for &size in sizes {
            let icon_id = self.next_icon_id;
            self.next_icon_id = self.next_icon_id.saturating_add(1);
            let dib = rasterize_icon_dib(size, &mut sample);
            push_resource(&mut self.res, 3, icon_id, &dib);

            let dim = if size >= 256 { 0 } else { size as u8 };
            group.extend([dim, dim, 0, 0]);
            push_word(&mut group, 1);
            push_word(&mut group, 32);
            push_dword(&mut group, dib.len() as u32);
            push_word(&mut group, icon_id);
        }

        push_resource(&mut self.res, 14, group_id, &group);
        self
    }

    /// Adds a raw pre-rasterized 32-bit BGRA icon group (`RT_GROUP_ICON`).
    ///
    /// Each entry is `(size, bgra_top_down)` with `bgra_top_down.len() == size * size * 4`.
    pub fn add_raw_icon_group(&mut self, group_id: u16, frames: &[(usize, &[u8])]) -> &mut Self {
        let mut group = Vec::with_capacity(6 + frames.len() * 14);
        push_word(&mut group, 0);
        push_word(&mut group, 1);
        push_word(&mut group, frames.len() as u16);

        for &(size, bgra) in frames {
            let icon_id = self.next_icon_id;
            self.next_icon_id = self.next_icon_id.saturating_add(1);
            let dib = pack_bgra_icon_dib(size, bgra);
            push_resource(&mut self.res, 3, icon_id, &dib);

            let dim = if size >= 256 { 0 } else { size as u8 };
            group.extend([dim, dim, 0, 0]);
            push_word(&mut group, 1);
            push_word(&mut group, 32);
            push_dword(&mut group, dib.len() as u32);
            push_word(&mut group, icon_id);
        }

        push_resource(&mut self.res, 14, group_id, &group);
        self
    }

    /// Embeds the standard Windows 11 `PerMonitorV2` + `SegmentHeap` manifest (`RT_MANIFEST = 24`, ID `1`).
    pub fn add_per_monitor_v2_manifest(&mut self, assembly_name: &str, version: &str) -> &mut Self {
        let normalized_ver = normalize_manifest_version(version);
        let manifest = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                "\n",
                r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">"#,
                "\n",
                r#"<assemblyIdentity name="{name}" version="{ver}" type="win32" processorArchitecture="amd64"/>"#,
                "\n",
                r#"<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>"#,
                r#"<dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware>"#,
                r#"<dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>"#,
                r#"<heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>"#,
                r#"</windowsSettings></application>"#,
                "\n</assembly>"
            ),
            name = assembly_name,
            ver = normalized_ver
        );
        push_resource(&mut self.res, 24, 1, manifest.as_bytes());
        self
    }

    /// Writes the compiled `.res` bytes to `path`.
    pub fn write_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, &self.res)
    }

    /// Embeds the manifest, writes `<OUT_DIR>/<bin_name>.res`, and prints Cargo linker instructions.
    pub fn emit_for_bin(&mut self, cfg: &WinResourceConfig) -> io::Result<PathBuf> {
        self.add_per_monitor_v2_manifest(&cfg.assembly_name, &cfg.version);
        let out_dir = std::env::var_os("OUT_DIR")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("OUT_DIR environment variable is missing"))?;
        let res_path = out_dir.join(format!("{}.res", cfg.bin_name));
        self.write_to(&res_path)?;

        let bin = &cfg.bin_name;
        println!("cargo:rustc-link-arg-bin={bin}={}", res_path.display());
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:NO");
        if !cfg.delayload_dlls.is_empty() {
            println!("cargo:rustc-link-arg-bin={bin}=delayimp.lib");
            println!("cargo:rustc-link-arg-bin={bin}=/IGNORE:4199");
            for dll in &cfg.delayload_dlls {
                println!("cargo:rustc-link-arg-bin={bin}=/DELAYLOAD:{dll}");
            }
        }
        Ok(res_path)
    }
}

fn normalize_manifest_version(version: &str) -> String {
    let core = version.split(['-', '+']).next().unwrap_or("0.1.0");
    let mut parts = core.split('.').map(|s| s.parse::<u16>().unwrap_or(0));
    let a = parts.next().unwrap_or(0);
    let b = parts.next().unwrap_or(0);
    let c = parts.next().unwrap_or(0);
    let d = parts.next().unwrap_or(0);
    format!("{a}.{b}.{c}.{d}")
}

fn rasterize_icon_dib<F>(size: usize, sample: &mut F) -> Vec<u8>
where
    F: FnMut(f64, f64) -> Option<[u8; 3]>,
{
    let mut dib = Vec::with_capacity(40 + size * size * 4 + size.div_ceil(32) * 4 * size);
    push_dib_header(&mut dib, size);
    for row in (0..size).rev() {
        for col in 0..size {
            let mut sum = [0u32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = (col as f64 + (f64::from(sx) + 0.5) / 4.0) / size as f64 * 2.0 - 1.0;
                    let y = (row as f64 + (f64::from(sy) + 0.5) / 4.0) / size as f64 * 2.0 - 1.0;
                    if let Some([r, g, b]) = sample(x, y) {
                        sum[0] += u32::from(b);
                        sum[1] += u32::from(g);
                        sum[2] += u32::from(r);
                        sum[3] += 1;
                    }
                }
            }
            let n = sum[3].max(1);
            dib.extend([
                (sum[0] / n) as u8,
                (sum[1] / n) as u8,
                (sum[2] / n) as u8,
                (sum[3] * 255 / 16) as u8,
            ]);
        }
    }
    dib.resize(dib.len() + size.div_ceil(32) * 4 * size, 0);
    dib
}

fn pack_bgra_icon_dib(size: usize, bgra_top_down: &[u8]) -> Vec<u8> {
    let mut dib = Vec::with_capacity(40 + size * size * 4 + size.div_ceil(32) * 4 * size);
    push_dib_header(&mut dib, size);
    for row in (0..size).rev() {
        let start = row * size * 4;
        let end = start + size * 4;
        if let Some(slice) = bgra_top_down.get(start..end) {
            dib.extend_from_slice(slice);
        } else {
            dib.resize(dib.len() + size * 4, 0);
        }
    }
    dib.resize(dib.len() + size.div_ceil(32) * 4 * size, 0);
    dib
}

fn push_dib_header(dib: &mut Vec<u8>, size: usize) {
    for n in [40u32, size as u32, (2 * size) as u32] {
        push_dword(dib, n);
    }
    push_word(dib, 1);
    push_word(dib, 32);
    for n in [0u32, (size * size * 4) as u32, 0, 0, 0, 0] {
        push_dword(dib, n);
    }
}

fn push_word(v: &mut Vec<u8>, n: u16) {
    v.extend(n.to_le_bytes());
}

fn push_dword(v: &mut Vec<u8>, n: u32) {
    v.extend(n.to_le_bytes());
}

fn align4(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

fn push_resource(out: &mut Vec<u8>, ty: u16, id: u16, data: &[u8]) {
    align4(out);
    push_dword(out, data.len() as u32);
    push_dword(out, 32);
    for n in [0xffff, ty, 0xffff, id] {
        push_word(out, n);
    }
    push_dword(out, 0);
    push_word(out, 0);
    push_word(out, 0);
    push_dword(out, 0);
    push_dword(out, 0);
    out.extend_from_slice(data);
    align4(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_semver_with_prerelease_to_four_part_manifest_version() {
        assert_eq!(normalize_manifest_version("0.8.0"), "0.8.0.0");
        assert_eq!(normalize_manifest_version("1.2.3-rc.4+meta"), "1.2.3.0");
        assert_eq!(normalize_manifest_version("2.4.6.8"), "2.4.6.8");
    }

    #[test]
    fn builds_aligned_res_with_icons_and_manifest() {
        let mut b = ResourceBuilder::new();
        b.add_icon_group(1, &[16, 32], |x, y| {
            (x * x + y * y < 0.8).then_some([120, 183, 255])
        });
        b.add_per_monitor_v2_manifest("Test.App", "0.1.0");
        assert!(b.res.len() > 256);
        assert!(b.res.len().is_multiple_of(4));
    }
}
