//! `HiDPI` 4-plane 64×64 dirty-tile raster canvas, clip stack, GPU glass element registry,
//! bounded OS typography atlas, and pure-Rust PNG/BMP encoders.

pub mod image;
pub mod parity;
pub mod raster;
pub mod text;

pub use image::{blend_bgra_over, write_rgb_bmp, write_rgb_png};
pub use raster::blend_px;
pub use text::{FONT_SYMBOLS, draw_text_onto_bgra, load_windows_font_bytes};

use crate::error::{GlassError, Result};
use crate::theme::Accessibility;
use ab_glyph::FontRef;
use std::cell::RefCell;

/// Maximum optical [`GlassElement`]s uploaded per frame to D3D11 `StructuredBuffer<GlassElement>`.
pub const MAX_GLASS_ELEMENTS: usize = 256;

/// Physical pixel dimension of each dirty-tracking tile (`64 × 64 px`).
pub const TILE_SHIFT: usize = 6;
/// Physical pixel dimension of each dirty-tracking tile (`64 px`).
pub const TILE_SIZE: usize = 1 << TILE_SHIFT;

/// Logical 2D rectangle in DIP coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// Creates a new logical rectangle.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Expands (or shrinks if negative) all 4 edges by `delta`.
    pub fn inflate(self, delta: f32) -> Self {
        Self::new(
            self.x - delta,
            self.y - delta,
            self.w + 2.0 * delta,
            self.h + 2.0 * delta,
        )
    }

    /// Returns true if `(px, py)` lies inside or on the border of this rectangle.
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    /// Translates the rectangle by `(dx, dy)`.
    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// Intersects two rectangles, returning `None` if empty.
    pub fn intersect(self, other: Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        if x1 > x0 && y1 > y0 {
            Some(Self::new(x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }
}

/// Built-in OS typography faces plus up to 16 app-registered custom font slots (`Custom(0..=15)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Font {
    /// Windows `Segoe UI` Regular (400). Automatically promoted to `Semibold` at `<= 13px` over clear glass.
    Regular,
    /// Windows `Segoe UI` Semibold (600).
    Semibold,
    /// Windows `Segoe UI` Bold (700).
    Bold,
    /// Windows `Consolas` / `Cascadia Mono` tabular monospace.
    Mono,
    /// App-registered custom font slot (`0..=15`), e.g. watch-face preview or brand display faces.
    Custom(u8),
}

impl Font {
    pub(crate) fn slot_index(self) -> u8 {
        match self {
            Self::Regular => 0,
            Self::Semibold => 1,
            Self::Bold => 2,
            // Slot 3 is reserved internally for embedded `BeyondSymbols.ttf`.
            Self::Mono => 4,
            Self::Custom(i) => 5 + (i & 0x0f),
        }
    }
}

/// Apple continuous curvature corner SDF shape (`MasterKPG/rust-glass`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassCorner {
    /// Continuous squircle (`n = 2.83`, `want = r * 1.35`).
    Squircle = 0,
    /// Continuous capsule (`n = 2.18`, `want = half_min * 1.16`).
    Capsule = 1,
    /// Pure circular lens (`n = 2.0`).
    Circle = 2,
}

/// All 11 optical Liquid Glass material profiles evaluated by `material.hlsl`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassKind {
    Card = 0,
    Sidebar = 1,
    ActiveBlob = 2,
    Capsule = 3,
    Button = 4,
    PrimaryBtn = 5,
    Segment = 6,
    Input = 7,
    Toggle = 8,
    Modal = 9,
    Loupe = 10,
}

/// 64-byte GPU-aligned optical glass element uploaded to D3D11 `StructuredBuffer<GlassElement>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlassElement {
    /// Logical `(x, y, w, h)`.
    pub rect: [f32; 4],
    /// `(corner_radius, corner_kind, material_kind, z_layer)`.
    pub shape: [f32; 4],
    /// Normalized sRGB tint `(r, g, b, tint_strength 0..=1)`.
    pub tint: [f32; 4],
    /// `(hover 0..=1, pressed 0..=1, active 0..=1, bevel_scale)`.
    pub state: [f32; 4],
}

/// Typed GPU frame uniforms matching `cbuffer Frame : register(b0)` in `material.hlsl` (112 bytes, 0 dead fields).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameUniforms {
    /// `[width_px, height_px, dpi_scale, dark (0/1)]`
    pub frame: [f32; 4],
    /// `[opacity (0..1), window_active (0/1), blur (0..1), solid (0/1)]`
    pub state: [f32; 4],
    /// `[accent_r, accent_g, accent_b, border_tint_mix (0..1)]`
    pub accent: [f32; 4],
    /// `[border_r, border_g, border_b, has_desktop (0/1)]`
    pub border_col: [f32; 4],
    /// `[refraction (0..1), dispersion (0..1), depth (0..1), elem_count]`
    pub optics: [f32; 4],
    /// `[bg_r, bg_g, bg_b, pointer_x]`
    pub bg_ptr: [f32; 4],
    /// `[pointer_y, win_corner_radius, win_corner_kind (0=Squircle,1=Capsule,2=Circle), rail_w]`
    pub extra: [f32; 4],
}

impl Default for FrameUniforms {
    fn default() -> Self {
        Self {
            frame: [1.0, 1.0, 1.0, 1.0],
            state: [0.09, 1.0, 0.69, 0.0],
            accent: [0.47, 0.72, 1.0, 0.0],
            border_col: [1.0, 1.0, 1.0, 0.0],
            optics: [0.72, 0.52, 0.58, 0.0],
            bg_ptr: [0.03, 0.03, 0.04, -999.0],
            extra: [-999.0, 8.0, 0.0, 224.0],
        }
    }
}

impl FrameUniforms {
    /// Populates all optical, theme, pointer, and window-shape uniforms from resolved paint & theme state.
    #[allow(clippy::too_many_arguments)]
    pub fn from_theme_paint(
        w_px: u32,
        h_px: u32,
        dpi_scale: f32,
        theme: crate::theme::Theme,
        paint: crate::theme::Paint,
        window_active: bool,
        pointer: (f32, f32),
        rail_w: f32,
        win_corner_radius: f32,
        win_corner_kind: GlassCorner,
    ) -> Self {
        let ch = |rgb: u32, shift: u32| f32::from(((rgb >> shift) & 0xFF) as u8) / 255.0;
        let opacity = if paint.solid {
            1.0
        } else {
            f32::from(theme.background_opacity) / 100.0
        };
        let blur = if paint.solid {
            0.0
        } else {
            f32::from(theme.background_blur) / 100.0
        };
        Self {
            frame: [
                w_px as f32,
                h_px as f32,
                dpi_scale.clamp(0.5, 4.0),
                if paint.dark { 1.0 } else { 0.0 },
            ],
            state: [
                opacity,
                if window_active { 1.0 } else { 0.0 },
                blur,
                if paint.solid { 1.0 } else { 0.0 },
            ],
            accent: [
                ch(paint.accent, 16),
                ch(paint.accent, 8),
                ch(paint.accent, 0),
                if paint.custom_border { 0.92 } else { 0.0 },
            ],
            border_col: [
                ch(paint.edge, 16),
                ch(paint.edge, 8),
                ch(paint.edge, 0),
                0.0,
            ],
            optics: [
                f32::from(theme.glass_refraction) / 100.0,
                f32::from(theme.glass_dispersion) / 100.0,
                f32::from(theme.glass_depth) / 100.0,
                0.0,
            ],
            bg_ptr: [
                ch(paint.bg, 16),
                ch(paint.bg, 8),
                ch(paint.bg, 0),
                pointer.0,
            ],
            extra: [
                pointer.1,
                win_corner_radius.max(0.0),
                f32::from(win_corner_kind as u8),
                rail_w.max(0.0),
            ],
        }
    }

    /// Background opacity (`0.0..=1.0`).
    pub const fn opacity(&self) -> f32 {
        self.state[0]
    }

    /// Background blur (`0.0..=1.0`).
    pub const fn blur(&self) -> f32 {
        self.state[2]
    }

    /// Whether solid opaque fallback is active.
    pub fn is_solid(&self) -> bool {
        self.state[3] > 0.5 || self.state[0] >= 0.999
    }

    /// Whether dark polarity is active.
    pub fn is_dark(&self) -> bool {
        self.frame[3] > 0.5
    }

    /// Whether live desktop capture was active for this uniform snapshot.
    pub fn has_desktop(&self) -> bool {
        self.border_col[3] > 0.5
    }
}

#[inline]
pub(crate) fn valid_tile_row_mask(tile_cols: usize) -> u64 {
    if tile_cols >= 64 {
        !0u64
    } else if tile_cols == 0 {
        0
    } else {
        (1u64 << tile_cols) - 1
    }
}

/// Multi-plane 64×64 dirty-tile software rasterizer driving the D3D11 Liquid Glass compositor.
pub struct Canvas {
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) buf_w: u32,
    pub(crate) buf_h: u32,
    pub(crate) scale: f32,
    /// Logical coordinate origin offset X (e.g. sidebar rail width for workspace-local coordinates).
    pub origin_x: f32,
    /// Logical coordinate origin offset Y.
    pub origin_y: f32,
    /// Foreground semantic ink plane (straight-alpha BGRA: `0xAARRGGBB`).
    pub pixels: Vec<u32>,
    /// Underlay scene plane (ambient glows, chart washes, opaque base).
    pub content: Vec<u32>,
    /// Matte surface plane for cards/controls modulated once by background opacity.
    pub surfaces: Vec<u32>,
    /// Enables split-plane rendering (`surfaces` separated from crisp `pixels`).
    pub split_planes: bool,
    /// True when D3D11 live desktop refraction is active (skips unused CPU `content`/`surfaces`).
    pub live_desktop: bool,
    /// Skips CPU writes into `surfaces` when GPU glass handles all element fills.
    pub skip_surfaces: bool,
    /// True when the host window is currently focused.
    pub window_active: bool,
    /// Cached OS accessibility constraints mirrored from Windows.
    pub accessibility: Accessibility,
    /// Typed GPU frame uniforms uploaded to `cbuffer Frame : register(b0)`.
    pub uniforms: FrameUniforms,
    /// Straight-alpha modal/loupe backdrop snapshot composited over live desktop before blurring.
    pub overlay_bg: Vec<u32>,
    /// True if `overlay_bg` contains valid modal/loupe backdrop pixels on this frame.
    pub has_overlay_bg: bool,
    /// Tight physical bounding rect `(x0, y0, x1, y1)` of `overlay_bg` written on this frame.
    pub overlay_rect: Option<(usize, usize, usize, usize)>,
    /// Monotonic generation incremented only when `overlay_bg` pixels change.
    pub overlay_gen: u64,
    /// Minimum z-layer boost added to glass elements pushed inside an elevated modal sheet.
    pub glass_z_boost: u8,
    /// Optical Liquid Glass UI elements evaluated by `material.hlsl`.
    pub glass_elements: Vec<GlassElement>,
    /// Registered interactive control hitboxes (for cursor shape, Tab focus, and hover fingerprinting).
    pub controls: Vec<Rect>,
    /// Discrete enter/leave hover zones (cards, rows, strips).
    pub hover_zones: Vec<Rect>,
    /// Continuous pixel-tracking zones (2D color pickers, chart loupe areas).
    pub continuous_zones: Vec<Rect>,
    /// Optional physical pixel clip rect restricting `surfaces` writes to an open modal backdrop.
    pub surface_clip: Option<(usize, usize, usize, usize)>,
    /// Stack of physical pixel clip rects `(x0, y0, x1, y1)` for nested scrollable containers.
    pub(crate) clip_stack: Vec<(usize, usize, usize, usize)>,
    /// Number of 64px tile columns.
    pub tile_cols: usize,
    /// Number of 64px tile rows.
    pub tile_rows: usize,
    /// Current-frame dirty tile bitmask rows for `pixels`.
    pub ink_tiles: Vec<u64>,
    /// Previous-frame dirty tile bitmask rows for `pixels`.
    pub prev_ink_tiles: Vec<u64>,
    /// Per-tile command hash fingerprints for O(touched tiles) GPU upload diffing.
    pub ink_tile_hashes: Vec<u64>,
    /// Forces full-plane upload/clear on resize or non-tiled frames.
    pub ink_all_dirty: bool,
    pub(crate) surf_tiles: Vec<u64>,
    pub(crate) prev_surf_tiles: Vec<u64>,
    pub(crate) surf_all_dirty: bool,
    pub(crate) writing_surfaces: bool,
    pub(crate) dirty_overlay_rect: Option<(usize, usize, usize, usize)>,
    pub(crate) overlay_cleared_this_frame: bool,
    pub(crate) in_fast_ink_frame: bool,
    /// When true, records every rendered text run's logical rect & color into [`Self::audit_text`].
    pub audit_labels: bool,
    /// Recorded text labels for automated WCAG contrast & truncation audits.
    pub audit_text: Vec<(Rect, u32, String)>,
    pub(crate) fonts: [FontRef<'static>; 5],
    pub(crate) custom_fonts: Vec<Option<FontRef<'static>>>,
    pub(crate) atlas: RefCell<text::GlyphAtlas>,
}

impl std::fmt::Debug for Canvas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Canvas")
            .field("w", &self.w)
            .field("h", &self.h)
            .field("scale", &self.scale)
            .field("split_planes", &self.split_planes)
            .field("live_desktop", &self.live_desktop)
            .field("glass_elements", &self.glass_elements.len())
            .finish_non_exhaustive()
    }
}

impl Canvas {
    /// Creates a new canvas backed by dynamic Windows OS fonts (`Segoe UI`, `Consolas`, CJK fallbacks)
    /// and embedded `BeyondSymbols.ttf`.
    pub fn new() -> Result<Self> {
        let load = |bytes: &'static [u8]| {
            FontRef::try_from_slice(bytes).map_err(|e| GlassError::Font(format!("{e}")))
        };
        let reg = load(text::system_font(0))?;
        let semi = load(text::system_font(1)).unwrap_or_else(|_| reg.clone());
        let bold = load(text::system_font(2)).unwrap_or_else(|_| semi.clone());
        let sym = load(FONT_SYMBOLS)?;
        let mono = load(text::system_font(4)).unwrap_or_else(|_| reg.clone());
        Ok(Self {
            w: 1,
            h: 1,
            buf_w: 1,
            buf_h: 1,
            scale: 1.0,
            origin_x: 0.0,
            origin_y: 0.0,
            pixels: vec![0],
            content: vec![0],
            surfaces: vec![0],
            split_planes: false,
            live_desktop: false,
            skip_surfaces: false,
            window_active: true,
            accessibility: Accessibility::default(),
            uniforms: FrameUniforms::default(),
            overlay_bg: Vec::new(),
            has_overlay_bg: false,
            overlay_rect: None,
            overlay_gen: 0,
            glass_z_boost: 0,
            glass_elements: Vec::with_capacity(96),
            controls: Vec::new(),
            hover_zones: Vec::new(),
            continuous_zones: Vec::new(),
            surface_clip: None,
            clip_stack: Vec::new(),
            tile_cols: 1,
            tile_rows: 1,
            ink_tiles: vec![0],
            prev_ink_tiles: vec![1],
            ink_tile_hashes: vec![0],
            ink_all_dirty: true,
            surf_tiles: vec![0],
            prev_surf_tiles: vec![1],
            surf_all_dirty: true,
            writing_surfaces: false,
            dirty_overlay_rect: None,
            overlay_cleared_this_frame: false,
            in_fast_ink_frame: false,
            audit_labels: false,
            audit_text: Vec::new(),
            fonts: [reg, semi, bold, sym, mono],
            custom_fonts: vec![None; 16],
            atlas: RefCell::new(text::GlyphAtlas::new()),
        })
    }

    /// Registers a custom static font buffer into slot `0..=15` (accessible via [`Font::Custom`]).
    pub fn register_custom_font(&mut self, slot: u8, bytes: &'static [u8]) -> Result<()> {
        let idx = usize::from(slot & 0x0f);
        let fref = FontRef::try_from_slice_and_index(bytes, 0)
            .or_else(|_| FontRef::try_from_slice(bytes))
            .map_err(|e| GlassError::Font(format!("custom font slot {idx}: {e}")))?;
        self.custom_fonts[idx] = Some(fref);
        self.atlas.borrow_mut().clear();
        Ok(())
    }

    /// Updates target viewport dimensions & `HiDPI` scale without clearing backing pixel buffers.
    pub fn set_viewport(&mut self, w: u32, h: u32, scale: f32) {
        self.w = w.max(1);
        self.h = h.max(1);
        let sc = scale.clamp(0.5, 4.0);
        if (sc - self.scale).abs() > 0.005 {
            self.scale = sc;
            self.atlas.borrow_mut().clear();
        }
    }

    /// Pushes a logical clipping rectangle (intersected with any parent clip) onto the clip stack.
    pub fn push_clip(&mut self, r: Rect) {
        let x0 = self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self.sx(r.x + r.w + self.origin_x).clamp(0, self.w as i32) as usize;
        let y1 = self.sx(r.y + r.h + self.origin_y).clamp(0, self.h as i32) as usize;
        let next = if let Some(&(px0, py0, px1, py1)) = self.clip_stack.last() {
            (x0.max(px0), y0.max(py0), x1.min(px1), y1.min(py1))
        } else {
            (x0, y0, x1, y1)
        };
        self.clip_stack.push(next);
    }

    /// Pops the most recently pushed clipping rectangle.
    pub fn pop_clip(&mut self) {
        self.clip_stack.pop();
    }

    /// Returns the active physical clipping bounds `(x0, y0, x1, y1)`.
    pub(crate) fn active_clip(&self) -> (usize, usize, usize, usize) {
        self.clip_stack
            .last()
            .copied()
            .unwrap_or((0, 0, self.w as usize, self.h as usize))
    }

    /// Starts a full-plane frame clearing both `pixels` and `content`.
    pub fn begin(&mut self, w: u32, h: u32, scale: f32, bg: u32) {
        self.begin_frame(w, h, scale, bg, true, true);
    }

    /// Clears `pixels` to fully transparent (`0x00000000`) and marks all ink tiles dirty.
    pub fn clear_transparent(&mut self) {
        self.pixels.fill(0);
        self.ink_all_dirty = true;
    }

    /// Starts a new frame, clearing ONLY the planes needed by the active compositor mode
    /// and ONLY the 64×64 tiles touched by the previous frame.
    pub fn begin_frame(
        &mut self,
        w: u32,
        h: u32,
        scale: f32,
        bg: u32,
        need_content: bool,
        need_surfaces: bool,
    ) {
        let w = w.max(1);
        let h = h.max(1);
        let resized = self.buf_w != w || self.buf_h != h;
        self.w = w;
        self.h = h;
        self.buf_w = w;
        self.buf_h = h;
        let sc = scale.clamp(0.5, 4.0);
        if (sc - self.scale).abs() > 0.005 {
            self.scale = sc;
            self.atlas.borrow_mut().clear();
        }
        self.origin_x = 0.0;
        self.origin_y = 0.0;
        self.uniforms = FrameUniforms::default();
        self.has_overlay_bg = false;
        self.overlay_rect = None;
        self.overlay_cleared_this_frame = false;
        self.glass_z_boost = 0;
        self.glass_elements.clear();
        self.controls.clear();
        self.hover_zones.clear();
        self.continuous_zones.clear();
        self.surface_clip = None;
        self.clip_stack.clear();
        if self.audit_labels {
            self.audit_text.clear();
        }

        let (wu, hu) = (w as usize, h as usize);
        let len = wu * hu;
        if resized || self.pixels.len() != len {
            self.pixels.resize(len, 0);
            self.reset_tile_grid(wu, hu);
        }

        if need_content {
            self.in_fast_ink_frame = false;
            self.split_planes = false;
            self.skip_surfaces = false;
            self.pixels.fill(bg | 0xFF00_0000);
            if self.content.len() != len {
                self.content.resize(len, bg | 0xFF00_0000);
            }
            self.content.fill(bg | 0xFF00_0000);
            if self.surfaces.len() != len {
                self.surfaces.resize(len, 0);
                self.surf_all_dirty = true;
            }
            Self::clear_tiled_plane(
                &mut self.surfaces,
                wu,
                hu,
                self.tile_cols,
                &self.surf_tiles,
                self.surf_all_dirty,
            );
            self.surf_tiles.fill(0);
            self.prev_surf_tiles.fill(0);
            self.surf_all_dirty = false;
            self.ink_all_dirty = true;
        } else {
            self.in_fast_ink_frame = true;
            self.split_planes = true;
            self.skip_surfaces = !need_surfaces;

            std::mem::swap(&mut self.prev_ink_tiles, &mut self.ink_tiles);
            Self::clear_tiled_plane(
                &mut self.pixels,
                wu,
                hu,
                self.tile_cols,
                &self.prev_ink_tiles,
                self.ink_all_dirty,
            );
            if self.ink_all_dirty || self.tile_cols > 64 {
                self.ink_tile_hashes.fill(0);
            } else {
                let tcols = self.tile_cols;
                let valid_mask = valid_tile_row_mask(tcols);
                for (ty, &row_bits) in self.prev_ink_tiles.iter().enumerate() {
                    let mut bits = row_bits & valid_mask;
                    while bits != 0 {
                        let tx = bits.trailing_zeros() as usize;
                        bits &= bits - 1;
                        if let Some(slot) = self.ink_tile_hashes.get_mut(ty * tcols + tx) {
                            *slot = 0;
                        }
                    }
                }
            }
            self.ink_tiles.fill(0);
            self.ink_all_dirty = self.tile_cols > 64;

            if need_surfaces {
                if self.surfaces.len() != len {
                    self.surfaces.resize(len, 0);
                    self.surf_all_dirty = true;
                }
                std::mem::swap(&mut self.prev_surf_tiles, &mut self.surf_tiles);
                Self::clear_tiled_plane(
                    &mut self.surfaces,
                    wu,
                    hu,
                    self.tile_cols,
                    &self.prev_surf_tiles,
                    self.surf_all_dirty,
                );
                self.surf_tiles.fill(0);
                self.surf_all_dirty = self.tile_cols > 64;
            }
        }
    }

    /// Reuses the previously snapshotted `overlay_bg` buffer without re-compositing or re-uploading
    /// to GPU VRAM (used when an open modal's underlying dashboard has not changed).
    pub fn reuse_cached_overlay_bg(&mut self) -> bool {
        let len = (self.w as usize) * (self.h as usize);
        if self.overlay_bg.len() == len && self.dirty_overlay_rect.is_some() {
            self.overlay_rect = self.dirty_overlay_rect;
            self.has_overlay_bg = true;
            self.overlay_cleared_this_frame = true;
            true
        } else {
            false
        }
    }

    /// Restricts subsequent `surfaces` writes (`rounded()` on split planes) to logical rect `r`.
    pub fn set_surface_clip(&mut self, r: Rect) {
        let x0 = self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self.sx(r.x + r.w + self.origin_x).clamp(0, self.w as i32) as usize;
        let y1 = self.sx(r.y + r.h + self.origin_y).clamp(0, self.h as i32) as usize;
        self.surface_clip = Some((x0, y0, x1, y1));
    }

    /// Disables further CPU writes into `surfaces` for the remainder of the current frame.
    pub fn disable_surfaces(&mut self) {
        self.skip_surfaces = true;
        self.surface_clip = None;
    }

    /// Snapshots the underlay (`pixels` -> `content`) and starts the translucent surface + crisp ink pass.
    pub fn begin_ink_layer(&mut self, split: bool) {
        if self.in_fast_ink_frame {
            self.split_planes = split;
            return;
        }
        let len = (self.w as usize) * (self.h as usize);
        if self.content.len() != len {
            self.content.resize(len, 0);
        }
        std::mem::swap(&mut self.content, &mut self.pixels);
        self.pixels.fill(0);
        self.ink_tiles.fill(0);
        self.prev_ink_tiles
            .fill(valid_tile_row_mask(self.tile_cols));
        self.ink_all_dirty = true;
        if self.surfaces.len() == len {
            Self::clear_tiled_plane(
                &mut self.surfaces,
                self.w as usize,
                self.h as usize,
                self.tile_cols,
                &self.surf_tiles,
                self.surf_all_dirty,
            );
            self.surf_tiles.fill(0);
            self.surf_all_dirty = false;
        }
        self.split_planes = split;
    }

    /// Physical pixel dimensions `(width, height)`.
    pub fn size(&self) -> (usize, usize) {
        (self.w as usize, self.h as usize)
    }

    /// Logical DIP dimensions `(width - origin_x, height - origin_y)`.
    pub fn logical_size(&self) -> (f32, f32) {
        let sc = self.scale.max(0.5);
        (
            self.w as f32 / sc - self.origin_x,
            self.h as f32 / sc - self.origin_y,
        )
    }

    /// Active DPI scale factor (`0.5..=4.0`).
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Borrow the active foreground/canvas pixel plane (`w * h` ARGB u32 pixels).
    #[must_use]
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// Physical pixel dimensions `(w, h)` covered by logical rect `r`.
    pub fn pixel_span(&self, r: Rect) -> (u32, u32) {
        let w = self.sx(r.x + self.origin_x + r.w) - self.sx(r.x + self.origin_x);
        let h = self.sx(r.y + self.origin_y + r.h) - self.sx(r.y + self.origin_y);
        (w.max(1) as u32, h.max(1) as u32)
    }

    /// Registers an interactive control hitbox (translated by current origin).
    pub fn register(&mut self, r: Rect) {
        self.controls.push(r.offset(self.origin_x, self.origin_y));
    }

    /// Registers a discrete enter/leave hover zone (translated by current origin).
    pub fn register_hover_zone(&mut self, r: Rect) {
        self.hover_zones
            .push(r.offset(self.origin_x, self.origin_y));
    }

    /// Registers a continuous pixel-tracking zone (e.g. 2D color pad or chart loupe).
    pub fn register_continuous_zone(&mut self, r: Rect) {
        self.continuous_zones
            .push(r.offset(self.origin_x, self.origin_y));
    }

    /// Computes a compact 64-bit fingerprint of interactive/hoverable UI elements containing `(mx, my)`.
    /// Identical signatures across cursor moves skip CPU redraws in favor of GPU-only pointer specular passes.
    pub fn hover_signature(&self, mx: f32, my: f32, rail_w: f32, header_h: f32) -> u64 {
        let sc = self.scale.max(0.5);
        let lw = self.w as f32 / sc;
        let lh = self.h as f32 / sc;
        if mx < 0.0 || my < 0.0 || mx > lw || my > lh {
            return 0;
        }
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u64| {
            h = (h ^ v).wrapping_mul(0x94d0_49bb_1331_11eb) ^ (h >> 29);
        };
        let in_rail = u64::from(mx <= rail_w);
        let in_hdr = u64::from(my < header_h);
        mix(1 | (in_rail << 1) | (in_hdr << 2));
        for (i, r) in self.controls.iter().enumerate() {
            if r.contains(mx, my) {
                mix(0x1000_0000 | i as u64);
            }
        }
        for (i, r) in self.hover_zones.iter().enumerate() {
            if r.contains(mx, my) {
                mix(0x2000_0000 | i as u64);
            }
        }
        for (i, el) in self.glass_elements.iter().enumerate() {
            let [x, y, w, hh] = el.rect;
            if mx >= x && mx <= x + w && my >= y && my <= y + hh {
                mix(0x3000_0000 | i as u64);
            }
        }
        for (i, r) in self.continuous_zones.iter().enumerate() {
            if r.contains(mx, my) {
                mix(0x4000_0000
                    | ((i as u64) << 40)
                    | (u64::from(mx.round() as i32 as u32) << 20)
                    | u64::from(my.round() as i32 as u32));
            }
        }
        h | 1
    }

    /// Returns true if `(mx, my)` lies inside any registered Liquid Glass element.
    pub fn point_in_glass(&self, mx: f32, my: f32) -> bool {
        self.glass_elements.iter().any(|el| {
            let [x, y, w, hh] = el.rect;
            mx >= x && mx <= x + w && my >= y && my <= y + hh
        })
    }

    /// Registers an optical Liquid Glass UI element for GPU shader evaluation (capped at [`MAX_GLASS_ELEMENTS`]).
    #[allow(clippy::too_many_arguments)]
    pub fn push_glass(
        &mut self,
        r: Rect,
        radius: f32,
        corner: GlassCorner,
        kind: GlassKind,
        z_layer: u8,
        tint_rgb: u32,
        tint_strength: f32,
        hover: f32,
        pressed: f32,
        active: f32,
        bevel_scale: f32,
    ) {
        if r.w <= 1.0 || r.h <= 1.0 || self.glass_elements.len() >= MAX_GLASS_ELEMENTS {
            return;
        }
        let ch = |shift: u32| f32::from(((tint_rgb >> shift) & 0xFF) as u8) / 255.0;
        self.glass_elements.push(GlassElement {
            rect: [r.x + self.origin_x, r.y + self.origin_y, r.w, r.h],
            shape: [
                radius.max(0.0),
                f32::from(corner as u8),
                f32::from(kind as u8),
                f32::from(z_layer.saturating_add(self.glass_z_boost)),
            ],
            tint: [ch(16), ch(8), ch(0), tint_strength.clamp(0.0, 1.0)],
            state: [
                hover.clamp(0.0, 1.0),
                pressed.clamp(0.0, 1.0),
                active.clamp(0.0, 1.0),
                bevel_scale.clamp(0.25, 2.5),
            ],
        });
    }

    pub(crate) fn sx(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    #[inline]
    pub(crate) fn mark_ink_rect_cmd(
        &mut self,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        cmd_hash: u64,
    ) {
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if self.tile_cols > 64 || self.tile_cols == 0 || self.tile_rows == 0 {
            self.ink_all_dirty = true;
            return;
        }
        let max_tx = self.tile_cols - 1;
        let max_ty = self.tile_rows - 1;
        let tx0 = (x0 >> TILE_SHIFT).min(max_tx);
        let tx1 = ((x1 - 1) >> TILE_SHIFT).min(max_tx);
        let ty0 = (y0 >> TILE_SHIFT).min(max_ty);
        let ty1 = ((y1 - 1) >> TILE_SHIFT).min(max_ty);
        if tx0 > tx1 || ty0 > ty1 {
            return;
        }
        let count = tx1 - tx0 + 1;
        let mask = (if count >= 64 {
            !0u64
        } else {
            ((1u64 << count) - 1) << tx0
        }) & valid_tile_row_mask(self.tile_cols);
        if let Some(rows) = self.ink_tiles.get_mut(ty0..=ty1) {
            for slot in rows {
                *slot |= mask;
            }
        }
        if !self.writing_surfaces {
            let tcols = self.tile_cols;
            let mix = cmd_hash | 1;
            for ty in ty0..=ty1 {
                let row = ty * tcols;
                for tx in tx0..=tx1 {
                    if let Some(h) = self.ink_tile_hashes.get_mut(row + tx) {
                        *h = (*h ^ mix).wrapping_mul(0x94d0_49bb_1331_11eb) ^ (*h >> 29);
                        *h |= 1;
                    }
                }
            }
        }
    }

    pub(crate) fn clear_tiled_plane(
        buf: &mut [u32],
        w: usize,
        h: usize,
        tile_cols: usize,
        tiles: &[u64],
        all_dirty: bool,
    ) {
        if all_dirty || tile_cols > 64 {
            buf.fill(0);
            return;
        }
        let valid_mask = valid_tile_row_mask(tile_cols);
        for (ty, &row_bits) in tiles.iter().enumerate() {
            let mut bits = row_bits & valid_mask;
            if bits == 0 {
                continue;
            }
            let y0 = ty << TILE_SHIFT;
            let y1 = (y0 + TILE_SIZE).min(h);
            while bits != 0 {
                let tx0 = bits.trailing_zeros() as usize;
                let run = (bits >> tx0).trailing_ones() as usize;
                let run_mask = if run >= 64 {
                    !0u64
                } else {
                    ((1u64 << run) - 1) << tx0
                };
                bits &= !run_mask;
                let x0 = tx0 << TILE_SHIFT;
                let x1 = ((tx0 + run) << TILE_SHIFT).min(w);
                if x0 < x1 {
                    for y in y0..y1 {
                        let base = y * w;
                        if let Some(span) = buf.get_mut(base + x0..base + x1) {
                            span.fill(0);
                        }
                    }
                }
            }
        }
    }

    fn reset_tile_grid(&mut self, w: usize, h: usize) {
        self.tile_cols = w.div_ceil(TILE_SIZE).max(1);
        self.tile_rows = h.div_ceil(TILE_SIZE).max(1);
        self.ink_tiles.resize(self.tile_rows, 0);
        self.ink_tiles.fill(0);
        self.prev_ink_tiles.resize(self.tile_rows, 0);
        self.prev_ink_tiles.fill(0);
        self.ink_tile_hashes
            .resize(self.tile_cols * self.tile_rows, 0);
        self.ink_tile_hashes.fill(0);
        self.surf_tiles.resize(self.tile_rows, 0);
        self.surf_tiles.fill(0);
        self.prev_surf_tiles.resize(self.tile_rows, 0);
        self.prev_surf_tiles.fill(0);
        self.ink_all_dirty = true;
        self.surf_all_dirty = true;
        self.dirty_overlay_rect = None;
    }

    pub(crate) fn prepare_overlay_bg(
        &mut self,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        overwrites_all: bool,
    ) {
        let w = self.w as usize;
        let h = self.h as usize;
        let len = w * h;
        if self.overlay_bg.len() != len {
            self.overlay_bg.resize(len, 0);
            self.overlay_bg.fill(0);
            self.dirty_overlay_rect = None;
            self.overlay_cleared_this_frame = true;
        } else if !self.overlay_cleared_this_frame {
            if let Some((dx0, dy0, dx1, dy1)) = self.dirty_overlay_rect {
                let fully_covered =
                    overwrites_all && x0 <= dx0 && y0 <= dy0 && x1 >= dx1 && y1 >= dy1;
                if !fully_covered {
                    let cy0 = dy0.min(h);
                    let cy1 = dy1.min(h);
                    let cx0 = dx0.min(w);
                    let cx1 = dx1.min(w);
                    if cx0 < cx1 {
                        for y in cy0..cy1 {
                            let base = y * w;
                            if let Some(span) = self.overlay_bg.get_mut(base + cx0..base + cx1) {
                                span.fill(0);
                            }
                        }
                    }
                }
            }
            self.dirty_overlay_rect = None;
            self.overlay_cleared_this_frame = true;
        }
        if x0 < x1 && y0 < y1 {
            self.overlay_rect = Some(match self.overlay_rect {
                Some((ox0, oy0, ox1, oy1)) => (ox0.min(x0), oy0.min(y0), ox1.max(x1), oy1.max(y1)),
                None => (x0, y0, x1, y1),
            });
            self.dirty_overlay_rect = self.overlay_rect;
        }
        self.has_overlay_bg = true;
        self.overlay_gen = self.overlay_gen.wrapping_add(1).max(1);
    }
}

#[inline]
pub(crate) fn cmd_hash4(
    tag: u64,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    a: u32,
    b: u32,
) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ tag;
    h = (h ^ ((x0 as u64) | ((y0 as u64) << 16) | ((x1 as u64) << 32) | ((y1 as u64) << 48)))
        .wrapping_mul(0x94d0_49bb_1331_11eb);
    h = (h ^ (u64::from(a) | (u64::from(b) << 32))).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^ (h >> 31)
}
