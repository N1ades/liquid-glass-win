# liquid-glass-win

Native Windows 11 **Apple Liquid Glass 2026** UI framework and GPU optical engine in pure Rust.

Built for zero-bloat desktop utilities, dashboards, studios, and system-tray apps — zero WebView2, zero Electron, zero `wgpu`/Vulkan readback, zero `tiny-skia`.

## Highlights

- **Gen-3 D3D11 SM 5.0 Optical Engine (`gpu`)**
  - Real-time lens refraction, **Cauchy RGB prism dispersion**, 5-level Jorge Jimenez Gaussian blur mipmap pyramid, inner rim shadows, directional specular lighting, and configurable outer window corner rounding.
  - Capture-safe (`WDA_NONE` — OBS, Discord, and Snipping Tool compatible) zero-copy borderless Windows Graphics Capture (`DesktopCapture`) live desktop refraction with automatic `HostBackdropBrush` DWM-26100-safe fallback.
  - Zero-lag `DwmFlush` VBlank-locked atomic drag loop (`0.00 px` backdrop lag), automatic `DXGI_ERROR_DEVICE_REMOVED` recovery, occlusion-aware sleep, and disk-cached FXC shader bytecode.
- **4-Plane 64×64 Dirty-Tile `Canvas`**
  - Decoupled underlay, surface, ink, and modal `overlay_bg` planes, clip-rect stack, bounded OS/CJK glyph atlas (`Segoe UI`, `Consolas`, CJK fallbacks, bundled `BeyondSymbols.ttf`, plus 16 pluggable `Font::Custom(u8)` slots), opaque media plane bypass (`blit_plane`), and CPU Liquid Glass parity renderer.
- **WCAG 2.2 AA Theming & 5-Language Localization**
  - 6 curated presets (`Dark`, `Light`, `Violet`, `Rose`, `Ocean`, `Forest`) + 8-slot `Custom` palette (`Background`, `Panel`, `Text`, `Accent`, `Sidebar`, `Controls`, `Borders`, `Secondary`).
  - Decorative **Accent Hue Shift** (`-180°..+180°`) with immutable semantic status colors (`ok`, `warn`, `err`, `info`), 4 optical profiles (`Clear`, `Frost`, `Prism`, `Subtle`), and backward-compatible atomic INI persistence.
  - Built-in `En` / `Ru` / `Ja` / `Zh` / `Ko` localization via `UiStrings`.
- **Complete UI Kit, Tray Daemon, Acrylic Popup & Floating Mini-Widget**
  - Per-HWND `GWLP_USERDATA` multi-window host (`WindowSurface`) with `FixedAspect` & `Resizable` modes, CJK IME pre-edit, Explorer `WM_DROPFILES`, `WM_POWERBROADCAST`, and `RegisterHotKey`.
  - Owned `AnimBank` (2nd-order underdamped springs, zero `thread_local!`), `FocusManager` (Tab trap, Enter/Space activation, Arrow/Home/End sliders), full `TextEditState` (word nav, double/triple-click, clipboard, IME), widgets (`draw_card`, `draw_btn`, `draw_toggle`, `draw_segment`, `draw_slider`, `draw_scrollbar`, `draw_text_input`, `draw_loupe`, `draw_toast`), draggable modal shell, floating sidebar + header chrome, and plug-and-play **Appearance Studio** with floating 2D HSV Color Popover.
  - Instant (`< 25 ms`) Windows 11 `DWMSBT_TRANSIENTWINDOW` Acrylic tray flyout (`popup`), single-instance `NOTIFYICON_VERSION` v3 tray primitives (`tray`), always-on-top floating HUD capsule (`mini-widget`), and headless non-activating GPU audit harness (`audit`).
- **Companion Build Crate (`liquid-glass-win-build`)**
  - Pure-Rust Win32 `.res` icon group (multi-size 4×4 supersampled BGRA), `PerMonitorV2` + `SegmentHeap` manifest, and `/DELAYLOAD` linker helper.

## Cargo Features

| Feature | Default | Description |
| --- | :---: | --- |
| `gpu` | Yes | D3D11 SM 5.0 optical shader, `DirectComposition`, borderless WGC desktop refraction |
| `tray` | Yes | Single-instance mutex, `NOTIFYICON_VERSION` v3, child process supervisor, framed IPC, HKCU startup |
| `popup` | Yes | Instant `< 25 ms` Windows 11 `DWMSBT_TRANSIENTWINDOW` Acrylic tray popup |
| `mini-widget` | Yes | Floating always-on-top `SW_SHOWNOACTIVATE` layered capsule HUD |
| `audit` | No | Headless non-activating GPU `AuditRunner` & premultiplied BGRA validator |
| `serde` | No | `Serialize`/`Deserialize` derives for `Theme` and `Lang` |

## Previews

| Dark Mode + Optical Loupe | Light Mode (Frost) |
| --- | --- |
| ![Dark Overview](docs/previews/dark-overview.png) | ![Light Overview](docs/previews/light-overview.png) |

| Appearance Studio Modal (Ocean + Prism) | Accent Hue Shift (+135° Prism) |
| --- | --- |
| ![Appearance Modal](docs/previews/appearance-modal.png) | ![Hue Shift Prism](docs/previews/hue-shift-prism.png) |

| Reduce Transparency (Solid Fallback) | Instant `< 25 ms` Acrylic Tray Popup |
| --- | --- |
| ![Reduce Transparency](docs/previews/reduce-transparency.png) | ![Tray Popup](docs/previews/tray-popup.png) |

## Quick Start

```toml
[dependencies]
liquid-glass-win = { git = "https://github.com/N1ades/liquid-glass-win.git", tag = "v0.1.1" }

[build-dependencies]
liquid-glass-win-build = { git = "https://github.com/N1ades/liquid-glass-win.git", tag = "v0.1.1" }
```

## Running the Showcase

```powershell
# Interactive Liquid Glass showcase window
cargo run --release --example showcase

# Headless real-GPU screenshot suite
cargo run --release --example showcase --features audit -- --capture-dir docs/previews
```

## License

MIT License — see [LICENSE](LICENSE).
