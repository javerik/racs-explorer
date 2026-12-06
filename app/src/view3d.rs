//! 3D surface view (F-506).
//!
//! The surface is built on the CPU from a rectangle of the selected image part: one vertex per grid
//! sample (decimation "Grid" 1–16), height `(v − min)/(max − min)` clamped to `[0, 1]` from the
//! image view's colour range (uncalibrated height), vertex colour from the image view's palette
//! through the same LUT (`rx_data::palette::lut_index`). A sample is *invalid* when its raw value
//! is 0 or its height clamps to 0; invalid samples are dropped unless "Zeros" is on. The mesh is
//! cached and only rebuilt when the data generation, rect, range, palette or a geometry setting
//! change.
//!
//! The transform corresponds to the fixed-function OpenGL stack
//! `glOrtho(-1, 1, 1, -1, -1000, 1000) · S(scale) · T(tx, ty, 0) · Rx · Ry · Rz · S(1, 1, zScale)`,
//! except that the orthographic box is centred and keeps the widget's aspect ratio, so nothing is
//! cropped.
//!
//! # Rendering approach
//!
//! eframe 0.38 creates egui's render pass without a depth attachment (`NativeOptions::depth_buffer`
//! defaults to 0) and without MSAA, so the surface cannot be drawn into egui's pass directly with
//! correct occlusion. Instead, per view:
//!
//! 1. [`egui_wgpu::CallbackTrait::prepare`] records an **offscreen render pass** into egui's command
//!    encoder: 4× MSAA `Rgba8Unorm` colour + `Depth32Float` depth, resolved into a single-sample
//!    texture sized to the widget in physical pixels (recreated on resize). Clear colour is
//!    transparent black.
//! 2. [`egui_wgpu::CallbackTrait::paint`] draws a full-viewport triangle into egui's pass that
//!    samples the resolved texture and blends it (premultiplied alpha) over the theme's
//!    background, which egui painted before.
//!
//! The blit pipeline must match egui's render target format, which a paint callback cannot query.
//! Therefore the GPU resources are created once by [`install`], called from the app's creation
//! context (`cc.wgpu_render_state`), and stored in `callback_resources` (a `TypeMap`). The blit
//! pipeline assumes egui's pass has sample count 1 and no depth attachment (eframe defaults); if
//! `NativeOptions::multisampling` or `depth_buffer` is ever changed, adapt [`GpuResources::new`].
//! Without [`install`] the widget shows a placeholder text instead of rendering.
//!
//! Several 3D docks can exist at once: each [`View3d`] has a unique id keying its GPU state
//! (buffers, offscreen targets) inside the shared resources; entries unused for a while are freed.

// Not yet integrated into app.rs (done by the main agent); silence dead-code warnings until then.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, PointerButton, Rect, Sense, Vec2};
use egui_wgpu::wgpu;
use egui_wgpu::wgpu::util::DeviceExt as _;
use serde::{Deserialize, Serialize};

use crate::settings::widgets;
use crate::{icons, theme};

/// Input for one repaint. `values` is row-major width*height raw data of the selected image part.
pub struct SurfaceInput<'a> {
    pub width: usize,
    pub height: usize,
    pub values: &'a [u16],
    /// Rectangle (x, y, w, h) in image pixels to show; clamp to the image.
    pub rect: [usize; 4],
    /// Colour range of the image view (height normalisation and colouring), inclusive.
    pub range: (i64, i64),
    /// Palette entries (<=256) used with rx_data::palette::lut_index for vertex colours.
    pub palette: &'a [[u8; 3]],
    /// Changes whenever the data changes (frame id); lets you skip mesh rebuilds.
    pub generation: u64,
}

/// Primitive mode: points, cell outlines or filled cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderMode {
    #[serde(alias = "points")]
    Points,
    #[serde(alias = "mesh")]
    Mesh,
    #[serde(alias = "filled")]
    Filled,
}

/// Persisted state of one 3D view: the transform and the toolbar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct View3dSettings {
    /// Rotation about X / Y / Z in degrees.
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    /// Translation in model units (before `scale`).
    pub trans_x: f32,
    pub trans_y: f32,
    pub scale: f32,
    pub zscale: f32,
    pub mode: RenderMode,
    /// Grid decimation 1–16.
    pub grid_skip: u32,
    pub show_zeros: bool,
    pub axes: bool,
    /// Fill a unit square (true) or keep the rect's aspect ratio (false).
    pub stretch: bool,
    /// Show the 3D rectangle in the image view.
    pub show_rect: bool,
}

impl Default for View3dSettings {
    fn default() -> Self {
        Self {
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            trans_x: 0.0,
            trans_y: 0.0,
            scale: 1.0,
            zscale: 1.0,
            mode: RenderMode::Filled,
            grid_skip: 4,
            show_zeros: true,
            axes: true,
            stretch: false,
            show_rect: false,
        }
    }
}

impl View3dSettings {
    /// "Reset View": only the transform.
    pub fn reset_view(&mut self) {
        let d = Self::default();
        self.rot_x = d.rot_x;
        self.rot_y = d.rot_y;
        self.rot_z = d.rot_z;
        self.trans_x = d.trans_x;
        self.trans_y = d.trans_y;
        self.scale = d.scale;
        self.zscale = d.zscale;
    }
}

const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.01..=100.0;
const ZSCALE_RANGE: std::ops::RangeInclusive<f32> = 0.0..=50.0;
const MSAA: u32 = 4;
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// GPU state of views not painted for this long is freed (re-created on demand).
const VIEW_GPU_TTL: Duration = Duration::from_secs(30);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn installed_flag_id() -> egui::Id {
    egui::Id::unique("racs_view3d_gpu_installed")
}

// ---------------------------------------------------------------------------------------------
// Pure math: matrices
// ---------------------------------------------------------------------------------------------

/// Column-major 4×4 matrix (`m[column][row]`), the layout WGSL `mat4x4<f32>` expects.
type Mat4 = [[f32; 4]; 4];

const IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

#[cfg(test)]
fn transform(m: &Mat4, p: [f32; 4]) -> [f32; 4] {
    let mut out = [0.0; 4];
    for (r, v) in out.iter_mut().enumerate() {
        *v = (0..4).map(|k| m[k][r] * p[k]).sum();
    }
    out
}

fn scale_mat(x: f32, y: f32, z: f32) -> Mat4 {
    let mut m = IDENTITY;
    m[0][0] = x;
    m[1][1] = y;
    m[2][2] = z;
    m
}

fn translate_mat(x: f32, y: f32, z: f32) -> Mat4 {
    let mut m = IDENTITY;
    m[3][0] = x;
    m[3][1] = y;
    m[3][2] = z;
    m
}

/// Right-handed rotation (as `glRotated`) by `deg` about the unit axis `axis` (0 = X, 1 = Y, 2 = Z).
fn rot_mat(axis: usize, deg: f32) -> Mat4 {
    let (s, c) = deg.to_radians().sin_cos();
    let (i, j) = match axis {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    };
    let mut m = IDENTITY;
    m[i][i] = c;
    m[i][j] = s;
    m[j][i] = -s;
    m[j][j] = c;
    m
}

/// `glOrtho(-ax, ax, ay, -ay, -1000, 1000)` mapped to wgpu clip space (depth 0..1): the longer
/// widget side spans `[-1, 1]`, y points down (image rows), larger z is nearer to the viewer.
fn ortho(width: f32, height: f32) -> Mat4 {
    let w = width.max(1.0);
    let h = height.max(1.0);
    let longest = w.max(h);
    let ax = w / longest;
    let ay = h / longest;
    let mut m = IDENTITY;
    m[0][0] = 1.0 / ax;
    m[1][1] = -1.0 / ay;
    m[2][2] = -1.0 / 2000.0;
    m[3][2] = 0.5;
    m
}

/// Rotation part `Rx · Ry · Rz` (also used to transform normals).
fn rotation(s: &View3dSettings) -> Mat4 {
    mat_mul(
        &mat_mul(&rot_mat(0, s.rot_x), &rot_mat(1, s.rot_y)),
        &rot_mat(2, s.rot_z),
    )
}

/// Model-view-projection for a viewport of `width × height` (any unit, only the ratio matters).
fn mvp(s: &View3dSettings, width: f32, height: f32) -> Mat4 {
    let model = mat_mul(
        &mat_mul(
            &mat_mul(
                &scale_mat(s.scale, s.scale, s.scale),
                &translate_mat(s.trans_x, s.trans_y, 0.0),
            ),
            &rotation(s),
        ),
        &scale_mat(1.0, 1.0, s.zscale),
    );
    mat_mul(&ortho(width, height), &model)
}

/// Model units per screen point at `scale == 1` for a viewport of `width × height` points.
fn units_per_point(width: f32, height: f32) -> f32 {
    2.0 / width.max(height).max(1.0)
}

// ---------------------------------------------------------------------------------------------
// Pure logic: mesh
// ---------------------------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
    color: [u8; 4],
}

/// CPU-side surface: vertices plus indices for `mode`'s topology.
#[derive(Debug, Default)]
struct SurfaceMesh {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    mode: Option<RenderMode>,
}

impl SurfaceMesh {
    fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }
}

/// Clamp `(x, y, w, h)` to a `width × height` image; `None` if nothing remains.
fn clamp_rect(width: usize, height: usize, rect: [usize; 4]) -> Option<[usize; 4]> {
    let x0 = rect[0].min(width);
    let y0 = rect[1].min(height);
    let w = rect[2].min(width - x0);
    let h = rect[3].min(height - y0);
    (w > 0 && h > 0).then_some([x0, y0, w, h])
}

/// Sample offsets `0, skip, 2·skip, …` plus the last index so the grid covers the whole rect.
fn sample_positions(len: usize, skip: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..len).step_by(skip.max(1)).collect();
    if let Some(&last) = v.last() {
        if last + 1 != len {
            v.push(len - 1);
        }
    }
    v
}

/// Height `(v − min)/(max − min)` clamped to `[0, 1]`; a degenerate range gives 0 or 1.
fn norm_height(v: u16, min: i64, max: i64) -> f32 {
    let v = i64::from(v);
    if max <= min {
        return if v > min { 1.0 } else { 0.0 };
    }
    ((v - min) as f64 / (max - min) as f64).clamp(0.0, 1.0) as f32
}

fn vertex_color(v: u16, norm: f32, range: (i64, i64), palette: &[[u8; 3]]) -> [u8; 4] {
    if palette.is_empty() {
        let g = (norm * 255.0).round() as u8;
        return [g, g, g, 255];
    }
    let i = rx_data::palette::lut_index(i64::from(v), range.0, range.1, palette.len());
    let [r, g, b] = palette[i];
    [r, g, b, 255]
}

fn build_mesh(
    input: &SurfaceInput<'_>,
    mode: RenderMode,
    skip: usize,
    show_zeros: bool,
    stretch: bool,
) -> SurfaceMesh {
    let mut mesh = SurfaceMesh {
        mode: Some(mode),
        ..Default::default()
    };
    if input.values.len() < input.width * input.height {
        return mesh;
    }
    let Some([x0, y0, rw, rh]) = clamp_rect(input.width, input.height, input.rect) else {
        return mesh;
    };
    let xs = sample_positions(rw, skip);
    let ys = sample_positions(rh, skip);
    let (nx, ny) = (xs.len(), ys.len());

    // Model extent: stretch → unit square, else the longer rect side spans 1.
    let span_x = (rw - 1).max(1) as f32;
    let span_y = (rh - 1).max(1) as f32;
    let (sx, sy) = if stretch {
        (1.0 / span_x, 1.0 / span_y)
    } else {
        let s = 1.0 / span_x.max(span_y);
        (s, s)
    };
    let cx = (rw - 1) as f32 * 0.5;
    let cy = (rh - 1) as f32 * 0.5;

    let mut valid = Vec::with_capacity(nx * ny);
    mesh.vertices.reserve(nx * ny);
    for &dy in &ys {
        let row = (y0 + dy) * input.width + x0;
        for &dx in &xs {
            let v = input.values[row + dx];
            let h = norm_height(v, input.range.0, input.range.1);
            valid.push(show_zeros || (v != 0 && h > 0.0));
            mesh.vertices.push(Vertex {
                pos: [(dx as f32 - cx) * sx, (dy as f32 - cy) * sy, h - 0.5],
                normal: [0.0, 0.0, 1.0],
                color: vertex_color(v, h, input.range, input.palette),
            });
        }
    }

    // Normals from central differences over valid neighbours (model space, before zScale).
    let idx = |i: usize, j: usize| j * nx + i;
    for j in 0..ny {
        for i in 0..nx {
            let k = idx(i, j);
            if !valid[k] {
                continue;
            }
            let pick = |a: usize| if valid[a] { a } else { k };
            let l = pick(idx(i.saturating_sub(1), j));
            let r = pick(idx((i + 1).min(nx - 1), j));
            let u = pick(idx(i, j.saturating_sub(1)));
            let d = pick(idx(i, (j + 1).min(ny - 1)));
            let p = |a: usize| mesh.vertices[a].pos;
            let ddx = if l != r {
                (p(r)[2] - p(l)[2]) / (p(r)[0] - p(l)[0])
            } else {
                0.0
            };
            let ddy = if u != d {
                (p(d)[2] - p(u)[2]) / (p(d)[1] - p(u)[1])
            } else {
                0.0
            };
            let len = (ddx * ddx + ddy * ddy + 1.0).sqrt();
            mesh.vertices[k].normal = [-ddx / len, -ddy / len, 1.0 / len];
        }
    }

    let ix = |i: usize, j: usize| idx(i, j) as u32;
    match mode {
        RenderMode::Points => {
            mesh.indices = (0..nx * ny)
                .filter(|&k| valid[k])
                .map(|k| k as u32)
                .collect();
        }
        RenderMode::Mesh => {
            for j in 0..ny {
                for i in 0..nx {
                    if !valid[idx(i, j)] {
                        continue;
                    }
                    if i + 1 < nx && valid[idx(i + 1, j)] {
                        mesh.indices.extend([ix(i, j), ix(i + 1, j)]);
                    }
                    if j + 1 < ny && valid[idx(i, j + 1)] {
                        mesh.indices.extend([ix(i, j), ix(i, j + 1)]);
                    }
                }
            }
            // Cells with exactly three valid corners close their triangle with a diagonal
            // (the outline runs over the valid corners).
            for j in 0..ny.saturating_sub(1) {
                for i in 0..nx.saturating_sub(1) {
                    let c = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
                    let ok = c.map(|(a, b)| valid[idx(a, b)]);
                    if ok.iter().filter(|&&v| v).count() == 3 {
                        let missing = ok.iter().position(|&v| !v).unwrap_or(0);
                        let a = c[(missing + 1) % 4];
                        let b = c[(missing + 3) % 4];
                        mesh.indices.extend([ix(a.0, a.1), ix(b.0, b.1)]);
                    }
                }
            }
        }
        RenderMode::Filled => {
            for j in 0..ny.saturating_sub(1) {
                for i in 0..nx.saturating_sub(1) {
                    let c = [ix(i, j), ix(i + 1, j), ix(i + 1, j + 1), ix(i, j + 1)];
                    let ok = c.map(|k| valid[k as usize]);
                    match ok.iter().filter(|&&v| v).count() {
                        4 => mesh.indices.extend([c[0], c[1], c[2], c[0], c[2], c[3]]),
                        3 => mesh
                            .indices
                            .extend(c.iter().zip(ok).filter(|(_, v)| *v).map(|(k, _)| *k)),
                        _ => {}
                    }
                }
            }
        }
    }
    mesh
}

/// Coordinate axes (from −0.5 to 1 along each axis, with arrow heads), muted
/// colours: X red, Y green, Z blue. Line list.
fn axes_vertices() -> Vec<Vertex> {
    const L: f32 = 1.0;
    const A: f32 = 0.02;
    let cols: [[u8; 4]; 3] = [
        [200, 96, 96, 255],
        [96, 180, 112, 255],
        [100, 140, 220, 255],
    ];
    let mut out = Vec::new();
    let mut line = |a: [f32; 3], b: [f32; 3], c: [u8; 4]| {
        for pos in [a, b] {
            out.push(Vertex {
                pos,
                normal: [0.0, 0.0, 1.0],
                color: c,
            });
        }
    };
    let [cx, cy, cz] = cols;
    line([-0.5 * L, 0.0, 0.0], [L, 0.0, 0.0], cx);
    line([0.0, -0.5 * L, 0.0], [0.0, L, 0.0], cy);
    line([0.0, 0.0, -0.5 * L], [0.0, 0.0, L], cz);
    line([L, 0.0, 0.0], [L - 4.0 * A, A, 0.0], cx);
    line([L, 0.0, 0.0], [L - 4.0 * A, -A, 0.0], cx);
    line([0.0, L, 0.0], [0.0, L - 4.0 * A, A], cy);
    line([0.0, L, 0.0], [0.0, L - 4.0 * A, -A], cy);
    line([0.0, 0.0, L], [0.0, A, L - 4.0 * A], cz);
    line([0.0, 0.0, L], [0.0, -A, L - 4.0 * A], cz);
    out
}

// ---------------------------------------------------------------------------------------------
// Widget
// ---------------------------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct MeshKey {
    generation: u64,
    width: usize,
    height: usize,
    rect: [usize; 4],
    range: (i64, i64),
    palette: Vec<[u8; 3]>,
    mode: RenderMode,
    skip: u32,
    zeros: bool,
    stretch: bool,
}

struct CachedMesh {
    key: MeshKey,
    id: u64,
    mesh: Arc<SurfaceMesh>,
}

/// One 3D view dock.
pub struct View3d {
    pub settings: View3dSettings,
    id: u64,
    cache: Option<CachedMesh>,
}

impl View3d {
    pub fn new(settings: View3dSettings) -> Self {
        Self {
            settings,
            id: next_id(),
            cache: None,
        }
    }

    /// 3D viewport (draw [`View3d::toolbar`] first). Returns true if "show rectangle in image view" is on.
    pub fn ui(&mut self, ui: &mut egui::Ui, input: Option<SurfaceInput<'_>>) -> bool {
        match &input {
            Some(input) => self.update_mesh(input),
            None => self.cache = None,
        }

        let size = ui.available_size().max(Vec2::splat(32.0));
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        self.handle_input(ui, &response, rect);

        let installed = ui
            .ctx()
            .data(|d| d.get_temp::<bool>(installed_flag_id()))
            .unwrap_or(false);
        let mesh = self.cache.as_ref().filter(|c| !c.mesh.is_empty());
        let ppp = ui.ctx().pixels_per_point();
        let size_px = [
            (rect.width() * ppp).round() as u32,
            (rect.height() * ppp).round() as u32,
        ];
        let painter = ui.painter_at(rect);
        let p = theme::of(ui);
        paint_gradient(&painter, rect, p.scene);
        match mesh {
            Some(cached) if installed && size_px[0] > 0 && size_px[1] > 0 => {
                let s = &self.settings;
                let uniforms = Uniforms {
                    mvp: mvp(s, rect.width(), rect.height()),
                    rot: rotation(s),
                    params: [
                        s.zscale,
                        f32::from(u8::from(s.mode == RenderMode::Filled)),
                        0.0,
                        0.0,
                    ],
                };
                painter.add(egui_wgpu::Callback::new_paint_callback(
                    rect,
                    SurfaceCallback {
                        view_id: self.id,
                        mesh_id: cached.id,
                        mesh: Arc::clone(&cached.mesh),
                        size_px,
                        uniforms,
                        axes: s.axes,
                    },
                ));
            }
            _ => {
                let text = if !installed {
                    "3D rendering unavailable (wgpu resources not installed)"
                } else if input.is_none() {
                    "No data"
                } else {
                    "Nothing to show in the selected rectangle"
                };
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    text,
                    egui::FontId::proportional(14.0),
                    p.scene_text,
                );
            }
        }
        self.settings.show_rect
    }

    /// Toolbar items for a wrapping row; a narrow view has the details only on its settings page.
    pub fn toolbar(&mut self, ui: &mut egui::Ui, narrow: bool) {
        let s = &mut self.settings;
        theme::segmented(
            ui,
            &mut s.mode,
            &[
                (
                    RenderMode::Points,
                    icons::DOTS_NINE,
                    "Points: draw sample points",
                ),
                (
                    RenderMode::Mesh,
                    icons::CUBE_TRANSPARENT,
                    "Mesh: draw a wireframe",
                ),
                (
                    RenderMode::Filled,
                    icons::CUBE,
                    "Filled: draw a filled surface",
                ),
            ],
        );
        if theme::tool_button(
            ui,
            icons::ARROW_COUNTER_CLOCKWISE,
            "",
            "Reset View: default rotation, position, scale and zScale",
        )
        .clicked()
        {
            s.reset_view();
        }
        if !narrow {
            theme::divider(ui);
            Self::details(ui, s);
            theme::divider(ui);
            Self::scales(ui, s);
        }
    }

    /// The settings page of the view, below its preview.
    pub fn settings_ui(&mut self, ui: &mut egui::Ui, auto_update: &mut bool) {
        let s = &mut self.settings;
        widgets::columns(ui, |ui, left| {
            if left {
                widgets::group(ui, "Surface");
                widgets::row(ui, "Draw as", "", |ui| {
                    let options = [
                        (RenderMode::Points, "Points", ""),
                        (RenderMode::Mesh, "Mesh", ""),
                        (RenderMode::Filled, "Filled", ""),
                    ];
                    theme::segmented(ui, &mut s.mode, &options);
                });
                widgets::row(ui, "Grid", "Use every n-th pixel, 1 to 16", |ui| {
                    ui.add(egui::DragValue::new(&mut s.grid_skip).range(1..=16));
                });
                widgets::switch_row(ui, &mut s.show_zeros, "Show invalid (zero) pixels", "");
                widgets::switch_row(ui, auto_update, "Update on every new frame", "");
            } else {
                widgets::group(ui, "Scale and guides");
                widgets::row(ui, "Scale", "", |ui| {
                    let slider = egui::Slider::new(&mut s.scale, SCALE_RANGE);
                    ui.add(slider.logarithmic(true).max_decimals(2));
                });
                widgets::row(ui, "Height scale", "", |ui| {
                    ui.add(egui::Slider::new(&mut s.zscale, ZSCALE_RANGE).max_decimals(2));
                });
                widgets::switch_row(ui, &mut s.stretch, "Stretch to a square", "");
                widgets::switch_row(ui, &mut s.axes, "Coordinate axes", "");
                widgets::switch_row(ui, &mut s.show_rect, "Show the area in the image", "");
            }
        });
    }

    fn details(ui: &mut egui::Ui, s: &mut View3dSettings) {
        ui.label(egui::RichText::new("Grid").color(theme::of(ui).muted));
        ui.add(egui::DragValue::new(&mut s.grid_skip).range(1..=16))
            .on_hover_text("Grid: use every n-th pixel (1–16)");
        theme::divider(ui);
        theme::tool_toggle(
            ui,
            &mut s.show_zeros,
            icons::NUMBER_ZERO,
            "Zeros",
            "Zeros: show invalid (zero) pixels",
        );
        theme::tool_toggle(
            ui,
            &mut s.axes,
            icons::CROSSHAIR_SIMPLE,
            "Axes",
            "Axes: draw the coordinate axes",
        );
        theme::tool_toggle(
            ui,
            &mut s.stretch,
            icons::ARROWS_OUT,
            "Stretch",
            "Stretch: fill a unit square instead of keeping the aspect ratio",
        );
        theme::tool_toggle(
            ui,
            &mut s.show_rect,
            icons::EYE,
            "Rect",
            "Rectangle: show the 3D rectangle in the image view",
        );
    }

    fn scales(ui: &mut egui::Ui, s: &mut View3dSettings) {
        let muted = theme::of(ui).muted;
        ui.spacing_mut().slider_width = 70.0;
        // A slider is a nested layout that horizontal_wrapped cannot wrap: break manually
        // (available_width() reports the whole row in a wrapping layout).
        const SLIDER_GROUP_W: f32 = 180.0;
        let room = |ui: &egui::Ui| ui.max_rect().right() - ui.cursor().min.x;
        if room(ui) < SLIDER_GROUP_W {
            ui.end_row();
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Scale").color(muted));
            ui.add(
                egui::Slider::new(&mut s.scale, SCALE_RANGE)
                    .logarithmic(true)
                    .max_decimals(2),
            );
        });
        if room(ui) < SLIDER_GROUP_W {
            ui.end_row();
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("zScale").color(muted));
            ui.add(egui::Slider::new(&mut s.zscale, ZSCALE_RANGE).max_decimals(2));
        });
    }

    fn update_mesh(&mut self, input: &SurfaceInput<'_>) {
        let s = &self.settings;
        let key = MeshKey {
            generation: input.generation,
            width: input.width,
            height: input.height,
            rect: input.rect,
            range: input.range,
            palette: input.palette.to_vec(),
            mode: s.mode,
            skip: s.grid_skip.clamp(1, 16),
            zeros: s.show_zeros,
            stretch: s.stretch,
        };
        if self.cache.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let mesh = build_mesh(input, key.mode, key.skip as usize, key.zeros, key.stretch);
        self.cache = Some(CachedMesh {
            key,
            id: next_id(),
            mesh: Arc::new(mesh),
        });
    }

    fn handle_input(&mut self, ui: &egui::Ui, response: &egui::Response, rect: Rect) {
        let s = &mut self.settings;
        let (w, h) = (rect.width().max(1.0), rect.height().max(1.0));
        let ctrl = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let mut changed = false;

        if response.hovered() {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            if zoom != 1.0 {
                // egui reports Ctrl+wheel as zoom.
                s.zscale =
                    (s.zscale.max(0.01) * zoom).clamp(*ZSCALE_RANGE.start(), *ZSCALE_RANGE.end());
                changed = true;
            } else if scroll != 0.0 {
                s.scale = (s.scale * (scroll * 0.003).exp())
                    .clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
                changed = true;
            }
        }

        let d = response.drag_delta();
        if d != Vec2::ZERO {
            let scale_z = |s: &mut View3dSettings| {
                s.scale = (s.scale * (4.0 * d.x / w).exp())
                    .clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
                s.zscale =
                    (s.zscale + 4.0 * d.y / h).clamp(*ZSCALE_RANGE.start(), *ZSCALE_RANGE.end());
            };
            if response.dragged_by(PointerButton::Secondary) {
                if ctrl {
                    s.rot_z += d.x + d.y;
                } else {
                    s.rot_x += d.y;
                    s.rot_y += d.x;
                }
                changed = true;
            } else if response.dragged_by(PointerButton::Middle) {
                scale_z(s);
                changed = true;
            } else if response.dragged_by(PointerButton::Primary) {
                if ctrl {
                    scale_z(s);
                } else {
                    // Follow the cursor: translation is applied before `scale`.
                    let k = units_per_point(w, h) / s.scale.max(1e-3);
                    s.trans_x += d.x * k;
                    s.trans_y += d.y * k;
                }
                changed = true;
            }
        }
        for r in [&mut s.rot_x, &mut s.rot_y, &mut s.rot_z] {
            *r = r.rem_euclid(360.0);
        }
        if changed {
            ui.ctx().request_repaint();
        }
    }
}

fn paint_gradient(painter: &egui::Painter, rect: Rect, [top, bottom]: [Color32; 2]) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

// ---------------------------------------------------------------------------------------------
// GPU
// ---------------------------------------------------------------------------------------------

/// Create the shared GPU resources (pipelines) once; call with `cc.egui_ctx` and
/// `cc.wgpu_render_state` from the app's creation context. Idempotent.
pub fn install(ctx: &egui::Context, render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if !renderer.callback_resources.contains::<GpuResources>() {
        let res = GpuResources::new(&render_state.device, render_state.target_format);
        renderer.callback_resources.insert(res);
    }
    ctx.data_mut(|d| d.insert_temp(installed_flag_id(), true));
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    mvp: Mat4,
    /// Rotation for normals.
    rot: Mat4,
    /// x: zScale, y: lighting on (1) / off (0).
    params: [f32; 4],
}

const SURFACE_WGSL: &str = r"
struct Uniforms { mvp: mat4x4<f32>, rot: mat4x4<f32>, params: vec4<f32> };
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
};
struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) normal: vec3<f32>,
};

@vertex fn vs_main(v: VIn) -> VOut {
    var o: VOut;
    o.clip = u.mvp * vec4<f32>(v.pos, 1.0);
    // Inverse transpose of S(1, 1, zScale).
    let zs = max(abs(u.params.x), 1e-4);
    o.normal = (u.rot * vec4<f32>(v.normal.xy, v.normal.z / zs, 0.0)).xyz;
    o.color = v.color;
    return o;
}

@fragment fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    if (u.params.y < 0.5) {
        return i.color;
    }
    let len = length(i.normal);
    if (len < 1e-6) {
        return i.color;
    }
    let l = normalize(vec3<f32>(-0.35, -0.45, 0.82));
    let shade = 0.55 + 0.45 * abs(dot(i.normal / len, l));
    return vec4<f32>(i.color.rgb * shade, 1.0);
}
";

const BLIT_WGSL: &str = r"
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex fn vs_main(@builtin(vertex_index) i: u32) -> VOut {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VOut;
    o.pos = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}

@fragment fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(tex, samp, i.uv);
    // Premultiplied (MSAA resolve against a transparent clear).
    return c;
}
";

struct Targets {
    size: [u32; 2],
    msaa_color: wgpu::TextureView,
    resolve: wgpu::TextureView,
    depth: wgpu::TextureView,
    blit_bind_group: wgpu::BindGroup,
}

struct MeshBuffers {
    vertex: wgpu::Buffer,
    index: wgpu::Buffer,
    count: u32,
    mode: RenderMode,
}

struct ViewGpu {
    uniform: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    mesh_id: u64,
    mesh: Option<MeshBuffers>,
    targets: Option<Targets>,
    last_used: Instant,
}

struct GpuResources {
    points: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    triangles: wgpu::RenderPipeline,
    uniform_layout: wgpu::BindGroupLayout,
    blit: wgpu::RenderPipeline,
    blit_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    axes: wgpu::Buffer,
    axes_count: u32,
    views: HashMap<u64, ViewGpu>,
}

impl GpuResources {
    fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let surface_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("view3d_surface"),
            source: wgpu::ShaderSource::Wgsl(SURFACE_WGSL.into()),
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view3d_uniform_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let surface_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("view3d_surface_layout"),
            bind_group_layouts: &[Some(&uniform_layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Unorm8x4];
        let surface_pipeline = |topology: wgpu::PrimitiveTopology, label: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&surface_layout),
                vertex: wgpu::VertexState {
                    module: &surface_module,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::default(),
                    cull_mode: None,
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: MSAA,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &surface_module,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let points = surface_pipeline(wgpu::PrimitiveTopology::PointList, "view3d_points");
        let lines = surface_pipeline(wgpu::PrimitiveTopology::LineList, "view3d_lines");
        let triangles = surface_pipeline(wgpu::PrimitiveTopology::TriangleList, "view3d_triangles");

        let blit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("view3d_blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view3d_blit_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("view3d_blit_pipeline_layout"),
            bind_group_layouts: &[Some(&blit_layout)],
            immediate_size: 0,
        });
        let blit = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("view3d_blit"),
            layout: Some(&blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState::default(),
            // egui's pass (eframe defaults): no depth attachment, sample count 1.
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &blit_module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("view3d_blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let axes = axes_vertices();
        let axes_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("view3d_axes"),
            contents: bytemuck::cast_slice(&axes),
            usage: wgpu::BufferUsages::VERTEX,
        });
        Self {
            points,
            lines,
            triangles,
            uniform_layout,
            blit,
            blit_layout,
            sampler,
            axes: axes_buffer,
            axes_count: axes.len() as u32,
            views: HashMap::new(),
        }
    }

    fn pipeline(&self, mode: RenderMode) -> &wgpu::RenderPipeline {
        match mode {
            RenderMode::Points => &self.points,
            RenderMode::Mesh => &self.lines,
            RenderMode::Filled => &self.triangles,
        }
    }

    fn make_targets(&self, device: &wgpu::Device, size: [u32; 2]) -> Targets {
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let texture = |label: &str, format, samples, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let msaa_color = texture(
            "view3d_msaa_color",
            COLOR_FORMAT,
            MSAA,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let resolve = texture(
            "view3d_resolve",
            COLOR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let depth = texture(
            "view3d_depth",
            DEPTH_FORMAT,
            MSAA,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view3d_blit_bind_group"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&resolve),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        Targets {
            size,
            msaa_color,
            resolve,
            depth,
            blit_bind_group,
        }
    }

    fn new_view(&self, device: &wgpu::Device) -> ViewGpu {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view3d_uniforms"),
            size: std::mem::size_of::<Uniforms>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view3d_uniform_bind_group"),
            layout: &self.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        ViewGpu {
            uniform,
            uniform_bind_group,
            mesh_id: 0,
            mesh: None,
            targets: None,
            last_used: Instant::now(),
        }
    }
}

/// Per-frame paint callback of one view.
struct SurfaceCallback {
    view_id: u64,
    mesh_id: u64,
    mesh: Arc<SurfaceMesh>,
    size_px: [u32; 2],
    uniforms: Uniforms,
    axes: bool,
}

impl egui_wgpu::CallbackTrait for SurfaceCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = callback_resources.get_mut::<GpuResources>() else {
            return Vec::new();
        };
        let now = Instant::now();
        res.views
            .retain(|&id, v| id == self.view_id || now.duration_since(v.last_used) < VIEW_GPU_TTL);
        if !res.views.contains_key(&self.view_id) {
            let v = res.new_view(device);
            res.views.insert(self.view_id, v);
        }

        let max_dim = device.limits().max_texture_dimension_2d;
        let size = self.size_px.map(|v| v.clamp(1, max_dim));
        let needs_targets = res.views[&self.view_id]
            .targets
            .as_ref()
            .is_none_or(|t| t.size != size);
        let new_targets = needs_targets.then(|| res.make_targets(device, size));

        let Some(view) = res.views.get_mut(&self.view_id) else {
            return Vec::new();
        };
        view.last_used = now;
        if let Some(t) = new_targets {
            view.targets = Some(t);
        }
        if view.mesh_id != self.mesh_id {
            view.mesh_id = self.mesh_id;
            view.mesh = (!self.mesh.is_empty()).then(|| MeshBuffers {
                vertex: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("view3d_vertices"),
                    contents: bytemuck::cast_slice(&self.mesh.vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
                index: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("view3d_indices"),
                    contents: bytemuck::cast_slice(&self.mesh.indices),
                    usage: wgpu::BufferUsages::INDEX,
                }),
                count: self.mesh.indices.len() as u32,
                mode: self.mesh.mode.unwrap_or(RenderMode::Filled),
            });
        }
        queue.write_buffer(&view.uniform, 0, bytemuck::bytes_of(&self.uniforms));
        let res = &*res;
        let view = &res.views[&self.view_id];

        let Some(targets) = view.targets.as_ref() else {
            return Vec::new();
        };
        let mut pass = egui_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("view3d_offscreen"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.msaa_color,
                resolve_target: Some(&targets.resolve),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &view.uniform_bind_group, &[]);
        if self.axes {
            pass.set_pipeline(&res.lines);
            pass.set_vertex_buffer(0, res.axes.slice(..));
            pass.draw(0..res.axes_count, 0..1);
        }
        if let Some(mesh) = &view.mesh {
            pass.set_pipeline(res.pipeline(mesh.mode));
            pass.set_vertex_buffer(0, mesh.vertex.slice(..));
            pass.set_index_buffer(mesh.index.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.count, 0, 0..1);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(res) = callback_resources.get::<GpuResources>() else {
            return;
        };
        let Some(targets) = res
            .views
            .get(&self.view_id)
            .and_then(|v| v.targets.as_ref())
        else {
            return;
        };
        render_pass.set_pipeline(&res.blit);
        render_pass.set_bind_group(0, &targets.blit_bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    fn input<'a>(
        w: usize,
        h: usize,
        values: &'a [u16],
        palette: &'a [[u8; 3]],
    ) -> SurfaceInput<'a> {
        SurfaceInput {
            width: w,
            height: h,
            values,
            rect: [0, 0, w, h],
            range: (0, 100),
            palette,
            generation: 1,
        }
    }

    #[test]
    fn identity_view_maps_like_gl_ortho() {
        let s = View3dSettings::default();
        let m = mvp(&s, 100.0, 100.0);
        let p = transform(&m, [0.5, 0.5, 0.0, 1.0]);
        assert!(approx(p[0], 0.5) && approx(p[1], -0.5) && approx(p[2], 0.5));
        // Higher z is nearer (smaller depth).
        let near = transform(&m, [0.0, 0.0, 0.5, 1.0]);
        let far = transform(&m, [0.0, 0.0, -0.5, 1.0]);
        assert!(near[2] < far[2] && (0.0..=1.0).contains(&near[2]));
    }

    #[test]
    fn ortho_keeps_aspect_with_longer_side_unit() {
        let m = mvp(&View3dSettings::default(), 200.0, 100.0);
        let p = transform(&m, [1.0, 0.5, 0.0, 1.0]);
        assert!(approx(p[0], 1.0) && approx(p[1], -1.0));
    }

    #[test]
    fn scale_translate_then_rotate() {
        let s = View3dSettings {
            scale: 2.0,
            trans_x: 0.25,
            ..Default::default()
        };
        let p = transform(&mvp(&s, 1.0, 1.0), [0.1, 0.0, 0.0, 1.0]);
        assert!(approx(p[0], 0.7));

        let s = View3dSettings {
            rot_z: 90.0,
            ..Default::default()
        };
        // Rz(90°) maps +X to +Y, which the flipped ortho shows at clip y = −1.
        let p = transform(&mvp(&s, 1.0, 1.0), [1.0, 0.0, 0.0, 1.0]);
        assert!(approx(p[0], 0.0) && approx(p[1], -1.0));

        let s = View3dSettings {
            zscale: 3.0,
            ..Default::default()
        };
        let a = transform(&mvp(&s, 1.0, 1.0), [0.0, 0.0, 0.1, 1.0]);
        assert!(approx(a[2], 0.5 - 0.3 / 2000.0));
    }

    #[test]
    fn rotation_is_orthonormal() {
        let s = View3dSettings {
            rot_x: 33.0,
            rot_y: -71.0,
            rot_z: 140.0,
            ..Default::default()
        };
        let r = rotation(&s);
        for a in 0..3 {
            for b in 0..3 {
                let dot: f32 = (0..3).map(|k| r[a][k] * r[b][k]).sum();
                assert!(approx(dot, if a == b { 1.0 } else { 0.0 }));
            }
        }
    }

    #[test]
    fn mat_mul_identity_and_order() {
        let t = translate_mat(1.0, 2.0, 3.0);
        assert_eq!(mat_mul(&IDENTITY, &t), t);
        // S · T applies T first.
        let m = mat_mul(&scale_mat(2.0, 2.0, 2.0), &t);
        assert_eq!(transform(&m, [0.0, 0.0, 0.0, 1.0]), [2.0, 4.0, 6.0, 1.0]);
    }

    #[test]
    fn rect_clamping() {
        assert_eq!(clamp_rect(10, 8, [2, 3, 100, 100]), Some([2, 3, 8, 5]));
        assert_eq!(clamp_rect(10, 8, [10, 0, 5, 5]), None);
        assert_eq!(clamp_rect(10, 8, [0, 0, 0, 5]), None);
    }

    #[test]
    fn samples_cover_last_index() {
        assert_eq!(sample_positions(10, 4), vec![0, 4, 8, 9]);
        assert_eq!(sample_positions(9, 4), vec![0, 4, 8]);
        assert_eq!(sample_positions(1, 4), vec![0]);
        assert_eq!(sample_positions(3, 0), vec![0, 1, 2]);
    }

    #[test]
    fn height_normalisation() {
        assert!(approx(norm_height(50, 0, 100), 0.5));
        assert!(approx(norm_height(150, 0, 100), 1.0));
        assert!(approx(norm_height(5, 10, 100), 0.0));
        assert!(approx(norm_height(10, 10, 10), 0.0));
        assert!(approx(norm_height(11, 10, 10), 1.0));
    }

    #[test]
    fn filled_mesh_full_grid() {
        let values: Vec<u16> = (1..=12).collect();
        let m = build_mesh(
            &input(4, 3, &values, &[]),
            RenderMode::Filled,
            1,
            false,
            false,
        );
        assert_eq!(m.vertices.len(), 12);
        assert_eq!(m.indices.len(), 3 * 2 * 6);
        // Aspect kept: x spans 1, y spans 2/3, centred.
        let xs: Vec<f32> = m.vertices.iter().map(|v| v.pos[0]).collect();
        let ys: Vec<f32> = m.vertices.iter().map(|v| v.pos[1]).collect();
        assert!(approx(xs[0], -0.5) && approx(xs[3], 0.5));
        assert!(approx(ys[0], -1.0 / 3.0) && approx(ys[11], 1.0 / 3.0));
        // Heights: (v - 0)/100 - 0.5.
        assert!(approx(m.vertices[0].pos[2], 0.01 - 0.5));
    }

    #[test]
    fn stretch_fills_unit_square() {
        let values = vec![10u16; 4 * 3];
        let m = build_mesh(
            &input(4, 3, &values, &[]),
            RenderMode::Points,
            1,
            false,
            true,
        );
        assert!(approx(m.vertices[0].pos[1], -0.5) && approx(m.vertices[11].pos[1], 0.5));
        assert!(approx(m.vertices[0].pos[0], -0.5) && approx(m.vertices[11].pos[0], 0.5));
    }

    #[test]
    fn zeros_hidden_unless_enabled() {
        // 3×3, centre zero.
        let values = [5, 5, 5, 5, 0, 5, 5, 5, 5];
        let inp = input(3, 3, &values, &[]);
        let pts = build_mesh(&inp, RenderMode::Points, 1, false, false);
        assert_eq!(pts.indices.len(), 8);
        assert!(!pts.indices.contains(&4));
        let filled = build_mesh(&inp, RenderMode::Filled, 1, false, false);
        // Each of the 4 cells has 3 valid corners → one triangle each.
        assert_eq!(filled.indices.len(), 4 * 3);
        assert!(!filled.indices.contains(&4));
        let mesh = build_mesh(&inp, RenderMode::Mesh, 1, false, false);
        // 8 border edges + 4 diagonals.
        assert_eq!(mesh.indices.len(), 2 * 12);
        let all = build_mesh(&inp, RenderMode::Filled, 1, true, false);
        assert_eq!(all.indices.len(), 4 * 6);
    }

    #[test]
    fn values_at_or_below_min_are_invalid() {
        let values = [5u16, 50, 50, 50];
        let mut inp = input(2, 2, &values, &[]);
        inp.range = (10, 100);
        let m = build_mesh(&inp, RenderMode::Points, 1, false, false);
        assert_eq!(m.indices, vec![1, 2, 3]);
    }

    #[test]
    fn grid_decimation_and_rect() {
        let values = vec![7u16; 20 * 10];
        let mut inp = input(20, 10, &values, &[]);
        inp.rect = [5, 2, 100, 5];
        let m = build_mesh(&inp, RenderMode::Points, 4, false, false);
        // x: 15 wide → 0,4,8,12,14; y: 5 high → 0,4.
        assert_eq!(m.vertices.len(), 5 * 2);
    }

    #[test]
    fn colours_follow_palette_lut() {
        let palette = [[0, 0, 0], [10, 20, 30], [40, 50, 60], [255, 255, 255]];
        let values = [1u16, 30, 60, 100];
        let m = build_mesh(
            &input(2, 2, &values, &palette),
            RenderMode::Points,
            1,
            true,
            false,
        );
        for (v, &raw) in m.vertices.iter().zip(&values) {
            let i = rx_data::palette::lut_index(i64::from(raw), 0, 100, palette.len());
            let [r, g, b] = palette[i];
            assert_eq!(v.color, [r, g, b, 255]);
        }
    }

    #[test]
    fn normals_point_up_on_flat_and_tilt_on_slope() {
        let flat = vec![50u16; 9];
        let m = build_mesh(
            &input(3, 3, &flat, &[]),
            RenderMode::Filled,
            1,
            false,
            false,
        );
        assert!(m.vertices.iter().all(|v| approx(v.normal[2], 1.0)));
        let ramp = [10u16, 20, 30, 10, 20, 30, 10, 20, 30];
        let m = build_mesh(
            &input(3, 3, &ramp, &[]),
            RenderMode::Filled,
            1,
            false,
            false,
        );
        // Rising in +x → normal tilts to −x.
        assert!(m.vertices[4].normal[0] < 0.0);
        let n = m.vertices[4].normal;
        assert!(approx(n[0] * n[0] + n[1] * n[1] + n[2] * n[2], 1.0));
    }

    #[test]
    fn empty_or_short_input_gives_empty_mesh() {
        let m = build_mesh(
            &input(4, 4, &[1, 2, 3], &[]),
            RenderMode::Filled,
            1,
            true,
            false,
        );
        assert!(m.is_empty());
        let values = [1u16; 4];
        let mut inp = input(2, 2, &values, &[]);
        inp.rect = [5, 5, 1, 1];
        assert!(build_mesh(&inp, RenderMode::Filled, 1, true, false).is_empty());
        // A single pixel has no cell to fill but is a point.
        let one = [9u16];
        let inp = input(1, 1, &one, &[]);
        assert!(build_mesh(&inp, RenderMode::Filled, 1, true, false).is_empty());
        assert_eq!(
            build_mesh(&inp, RenderMode::Points, 1, true, false).indices,
            vec![0]
        );
    }

    #[test]
    fn settings_serde_defaults_and_reset() {
        let s: View3dSettings = serde_json_like_default();
        assert_eq!(s, View3dSettings::default());
        let mut s = View3dSettings {
            rot_x: 10.0,
            scale: 3.0,
            grid_skip: 2,
            ..Default::default()
        };
        s.reset_view();
        assert_eq!(s.rot_x, 0.0);
        assert_eq!(s.scale, 1.0);
        assert_eq!(s.grid_skip, 2);
    }

    /// `#[serde(default)]` fills missing fields (persisted state from older versions).
    fn serde_json_like_default() -> View3dSettings {
        use serde::de::value::{Error, MapDeserializer};
        let empty: Vec<(String, u8)> = Vec::new();
        View3dSettings::deserialize(MapDeserializer::<_, Error>::new(empty.into_iter())).unwrap()
    }
}
