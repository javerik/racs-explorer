//! 2D image view (F-401..F-405): data-view selection, palette colouring through a LUT, S/F/O
//! scaling, wheel zoom at the cursor, pixel readout, display-range control (Full / Manual / Auto
//! over a histogram, as in racs-webapp; the maths is in `rx_data::range`) and the palette legend.
//!
//! Decoding, the histogram and colouring (one LUT lookup per pixel) run on the image render
//! thread (`crate::render`, #52); the view submits the newest frame with its [`Look`] and swaps
//! in the finished image. A wgpu shader path is a possible later optimisation for very large
//! sensors (docs/roadmap.md).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use egui::{Color32, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2};
use rx_camera::acquisition::Frame;
use rx_data::norming::PixelNorming;
use rx_data::palette::{bundled_palette, bundled_palettes, Palette};
use rx_data::plot_area::Side;
use rx_data::range::{self as drange, Edge, RangeMode, HISTOGRAM_BINS};
use rx_data::view::DataView;
use rx_script::api::overlay::{ImageOverlay, OverlayShape};
use rx_script::HostValue;

use crate::actions::AppAction;
use crate::render::{Job, Look, Rendered, Renderer, TokenPrefs};
use crate::scripting::stock::Hidden;
use crate::scripting::stock_slots::Bar;
use crate::scripting::ui_ext::{ContextItem, ScriptClick};
use crate::shapes::{Shape, ShapeKind};
use crate::{icons, theme};

/// Longest wait of [`ImageView::update`] with `settle` for the render thread.
const SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Decoded pixels of one part, kept for readout, profiles, statistics and the 3D view.
#[derive(Clone)]
pub struct Decoded {
    pub label: String,
    pub width: usize,
    pub height: usize,
    /// 8 or 16 (value domain for the LUT).
    pub bits: u8,
    /// Significant bits of the pixel format (top of the display range).
    pub depth: u8,
    /// Always the 16-bit variant (8-bit parts are widened).
    pub view: DataView<'static>,
    pub norming: PixelNorming,
    pub frame_id: u64,
    /// Token parts decoded by TokenDecoderLib: overlay + statistics.
    pub token: Option<TokenExtra>,
}

/// What TokenDecoderLib returned besides the values.
#[derive(Clone, Default)]
pub struct TokenExtra {
    /// ARGB32 (`0xAARRGGBB`) per pixel, drawn over the coloured image.
    pub overlay: Option<Arc<[u32]>>,
    pub stats: String,
}

impl Decoded {
    pub fn values(&self) -> &[u16] {
        match &self.view {
            DataView::U16(v) => &v.data,
            DataView::U8(_) => &[],
        }
    }

    pub fn get(&self, x: usize, y: usize) -> Option<u16> {
        self.view.get(x, y)
    }
}

/// Decodes part `part_idx` of `frame`.
pub fn decode(frame: &Frame, part_idx: usize) -> Option<Decoded> {
    let part = frame.layout.parts.get(part_idx)?;
    if part.purpose == rx_data::region_id::Purpose::Token {
        let start = part.offset.min(frame.data.len());
        let end = (part.offset + rx_token::TOKEN_INPUT_SAMPLES * 2).min(frame.data.len());
        match crate::token::decode(
            &frame.data[start..end],
            part.width,
            part.height,
            part.offset_x,
            part.offset_y,
        ) {
            Ok(out) => {
                let (w, h) = (part.width as usize, part.height as usize);
                return Some(Decoded {
                    label: part.label(),
                    width: w,
                    height: h,
                    bits: 16,
                    depth: 16,
                    view: DataView::from_u16(out.values, w, h),
                    norming: frame.norming(part_idx),
                    frame_id: frame.frame_id,
                    token: Some(TokenExtra {
                        overlay: out.overlay.filter(|o| o.len() == w * h).map(Arc::from),
                        stats: out.stats,
                    }),
                });
            }
            // Shown raw below; logged once per message.
            Err(e) => log_once(&e),
        }
    }
    let view = DataView::from_part(&frame.data, part);
    let (w, h) = (view.width(), view.height());
    let bits = match view {
        DataView::U8(_) => 8,
        DataView::U16(_) => 16,
    };
    let view = match view {
        DataView::U16(v) => DataView::U16(v),
        v8 => {
            let mut values = Vec::with_capacity(w * h);
            for y in 0..h {
                values.extend(v8.row(y));
            }
            DataView::from_u16(values, w, h)
        }
    };
    Some(Decoded {
        label: part.label(),
        width: w,
        height: h,
        bits,
        depth: (part.pixel_format.significant_bits() as u8).clamp(8, 16),
        view,
        norming: frame.norming(part_idx),
        frame_id: frame.frame_id,
        token: None,
    })
}

/// `src` (non-premultiplied ARGB32) drawn over `dst` (QPainter SourceOver).
pub fn blend_argb(dst: Color32, src: u32) -> Color32 {
    let a = src >> 24;
    if a == 0 {
        return dst;
    }
    let mix = |d: u8, s: u32| ((s * a + u32::from(d) * (255 - a) + 127) / 255) as u8;
    Color32::from_rgb(
        mix(dst.r(), (src >> 16) & 0xFF),
        mix(dst.g(), (src >> 8) & 0xFF),
        mix(dst.b(), src & 0xFF),
    )
}

fn log_once(msg: &str) {
    use std::sync::Mutex;
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != msg {
        log::warn!("{msg}");
        *last = msg.to_string();
    }
}

/// Image view mouse tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    #[default]
    Select,
    Area,
    Line,
}

/// Kind of analysis view the context menu creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewViewKind {
    Plot3d,
    LinePlot,
    Statistics,
}

/// A shape owned by an analysis view, drawn over the image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overlay {
    pub view: u32,
    pub index: usize,
    pub shape: Shape,
    pub color: Color32,
}

/// Requests from the image view to the app (drained every frame).
#[derive(Debug, Clone, PartialEq)]
pub enum ImageAction {
    /// New view of the selection, or of a default shape.
    Open(NewViewKind),
    /// Views below / beside the image.
    Side(Side),
    NewView(NewViewKind, Shape),
    Attach(u32, Shape),
    /// Remove this line from every view.
    RemoveLine(Shape),
    /// A view's shape was dragged in Select mode; `done` on release.
    Moved {
        view: u32,
        index: usize,
        shape: Shape,
        done: bool,
    },
    SetAoi(Shape),
    ResetAoi,
    /// Anything that needs no translation (toolbar settings).
    App(AppAction),
}

impl From<ImageAction> for AppAction {
    fn from(a: ImageAction) -> Self {
        match a {
            ImageAction::Open(kind) => Self::CreateView {
                kind: kind.into(),
                shape: None,
            },
            ImageAction::Side(side) => Self::SetSide { side },
            ImageAction::NewView(kind, shape) => Self::CreateView {
                kind: kind.into(),
                shape: Some(shape),
            },
            ImageAction::Attach(view, shape) => Self::AttachShape { view, shape },
            ImageAction::RemoveLine(shape) => Self::RemoveLine { shape },
            ImageAction::Moved {
                view,
                index,
                shape,
                done,
            } => Self::MoveShape {
                view,
                index,
                shape,
                dragging: !done,
            },
            ImageAction::SetAoi(shape) => {
                let [x, y, width, height] = shape.xywh().map(i64::from);
                Self::SetAoi {
                    x,
                    y,
                    width,
                    height,
                }
            }
            ImageAction::ResetAoi => Self::ResetAoi,
            ImageAction::App(a) => a,
        }
    }
}

enum Drag {
    Draw {
        anchor: [i32; 2],
    },
    Move {
        overlay: usize,
        orig: Shape,
        anchor: Pos2,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    /// S: fit, keep aspect ratio.
    Fit,
    /// F: stretch to fill.
    Fill,
    /// O: original size with zoom and pan.
    Original,
}

/// What a drag on the range control holds.
#[derive(Clone, Copy)]
enum RangeGrab {
    Edge(Edge),
    Window,
}

#[derive(Clone, Copy)]
struct RangeDrag {
    grab: RangeGrab,
    start: (i64, i64),
    from: f64,
}

pub struct ImageView {
    palette: Palette,
    mode: ScaleMode,
    zoom: f32,
    pan: Vec2,
    part_idx: usize,
    /// Colour range in effect (resolved from `range_mode`).
    range: (i64, i64),
    range_mode: RangeMode,
    /// Window of `RangeMode::Manual`.
    manual: (i64, i64),
    /// "Zeros": ignore zeros in Auto and in the histogram.
    no_zeros: bool,
    /// Manual window per data view (every part keeps its own).
    part_ranges: HashMap<String, (i64, i64)>,
    hist: Vec<u32>,
    range_drag: Option<RangeDrag>,
    /// Last layout of the range control (tests).
    range_rect: Rect,
    tex: Option<TextureHandle>,
    /// Render thread, started with the first frame.
    renderer: Option<Renderer>,
    /// Display key and look of the last job sent to the render thread.
    submitted: Option<(u64, Look)>,
    /// Display key of the shown image.
    shown_seq: Option<u64>,
    /// Display key and look of the shown image (equal to `submitted` once it caught up).
    shown_job: Option<(u64, Look)>,
    /// Frame of the shown image: `current` is decoded from it.
    shown_frame: Option<Arc<Frame>>,
    /// Token decoder preferences, set by the app.
    pub token: TokenPrefs,
    pub current: Option<Arc<Decoded>>,
    data_range: Option<(u16, u16)>,
    part_labels: Vec<String>,
    /// Frames shown (for the display rate).
    pub displayed: u64,
    hover: Option<(usize, usize, u16)>,
    pub tool: Tool,
    /// Line / area being drawn or last drawn.
    pub selection: Option<Shape>,
    /// Shapes of the analysis views (set by the app before `ui`).
    pub overlays: Vec<Overlay>,
    /// Views the selection can be attached to: (id, title).
    pub attach_targets: Vec<(u32, String)>,
    /// Script entries of the image and view context menus (#20), set by the app.
    pub script_image_menu: Vec<ContextItem>,
    pub script_view_menu: Vec<ContextItem>,
    /// Context-menu clicks for the app to deliver to their scripts.
    pub script_events: Vec<ScriptClick>,
    /// Newest line plot (offered for a drawn line).
    pub last_line_plot: Option<(u32, String)>,
    /// Where the analysis views are.
    pub side: Side,
    /// Set/Reset AOI available (Areascan, not grabbing).
    pub aoi_enabled: bool,
    /// Stock parts scripts hid (#31), set by the app.
    pub hidden: Hidden,
    /// Overlays of scripts (#33), set by the app; drawn above the shapes, never hit-tested.
    pub script_overlays: crate::scripting::overlays::Shown,
    /// Script widgets at the end of the toolbar (#32), kept here for the app.
    pub script_slot: Bar,
    pub actions: Vec<ImageAction>,
    drag: Option<Drag>,
    hover_overlay: Option<usize>,
    menu_line: Option<Shape>,
}

impl Default for ImageView {
    fn default() -> Self {
        Self {
            palette: Palette::grey(),
            mode: ScaleMode::Fit,
            zoom: 1.0,
            pan: Vec2::ZERO,
            part_idx: 0,
            range: (0, 255),
            range_mode: RangeMode::Auto,
            manual: (0, 255),
            no_zeros: false,
            part_ranges: HashMap::new(),
            hist: Vec::new(),
            range_drag: None,
            range_rect: Rect::NOTHING,
            tex: None,
            renderer: None,
            submitted: None,
            shown_seq: None,
            shown_job: None,
            shown_frame: None,
            token: TokenPrefs::default(),
            current: None,
            data_range: None,
            part_labels: Vec::new(),
            displayed: 0,
            hover: None,
            tool: Tool::Select,
            selection: None,
            overlays: Vec::new(),
            attach_targets: Vec::new(),
            script_image_menu: Vec::new(),
            script_view_menu: Vec::new(),
            script_events: Vec::new(),
            last_line_plot: None,
            side: Side::Below,
            aoi_enabled: false,
            hidden: Hidden::default(),
            script_overlays: Default::default(),
            script_slot: Bar::default(),
            actions: Vec::new(),
            drag: None,
            hover_overlay: None,
            menu_line: None,
        }
    }
}

impl ImageView {
    /// Sends the newest frame to the render thread when it or the look changed, and shows the
    /// newest finished image. With `settle` it waits (bounded) until the image of this frame is
    /// shown, for actions that work on the image the previous one opened.
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        frame: Option<Arc<Frame>>,
        seq: u64,
        settle: bool,
    ) {
        let Some(frame) = frame else {
            self.current = None;
            self.shown_frame = None;
            self.shown_seq = None;
            self.shown_job = None;
            self.submitted = None;
            self.part_labels.clear();
            return;
        };
        self.part_labels = frame.layout.parts.iter().map(|p| p.label()).collect();
        if self.part_idx >= self.part_labels.len() {
            self.part_idx = 0;
        }
        let look = self.look();
        let job = (seq, look);
        let renderer = self.renderer.get_or_insert_with(|| {
            let ctx = ctx.clone();
            Renderer::spawn(move || ctx.request_repaint())
        });
        if self.submitted.as_ref() != Some(&job) {
            renderer.submit(Job {
                frame,
                seq,
                look: job.1.clone(),
            });
            self.submitted = Some(job);
        }
        if let Some(r) = renderer.take() {
            self.show(ctx, r);
        }
        if settle {
            let deadline = std::time::Instant::now() + SETTLE_TIMEOUT;
            while self.shown_job != self.submitted {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                match self.renderer.as_ref().and_then(|r| r.wait(left)) {
                    Some(r) => self.show(ctx, r),
                    None => break,
                }
            }
        }
        self.resolve_range();
    }

    /// Swaps in a finished image.
    fn show(&mut self, ctx: &egui::Context, r: Rendered) {
        if self.shown_seq != Some(r.seq) {
            self.displayed += 1;
        }
        self.shown_seq = Some(r.seq);
        self.shown_job = Some((r.seq, r.look));
        self.shown_frame = Some(r.frame);
        self.current = r.decoded;
        self.data_range = r.data_range;
        self.hist = r.hist;
        if let Some(image) = r.image {
            match &mut self.tex {
                Some(t) => t.set(image, TextureOptions::NEAREST),
                None => {
                    self.tex = Some(ctx.load_texture("image_view", image, TextureOptions::NEAREST))
                }
            }
        }
    }

    /// What the next image is made with.
    fn look(&self) -> Look {
        Look {
            part: self.part_idx,
            mode: self.range_mode,
            manual: self.manual,
            no_zeros: self.no_zeros,
            palette: self.palette.clone(),
            token: self.token.clone(),
        }
    }

    /// Frame of the shown image and its display key.
    pub fn shown(&self) -> Option<(&Arc<Frame>, u64)> {
        self.shown_frame.as_ref().zip(self.shown_seq)
    }

    /// Index of the displayed part.
    pub fn part_index(&self) -> usize {
        self.part_idx
    }

    /// Labels of the parts of the shown frame.
    pub(crate) fn part_labels(&self) -> &[String] {
        &self.part_labels
    }

    /// Colour range (inclusive).
    pub fn range(&self) -> (i64, i64) {
        self.range
    }

    /// Palette entries as RGB triples.
    pub fn palette_rgb(&self) -> Vec<[u8; 3]> {
        (0..self.palette.len())
            .map(|i| self.palette.rgb(i))
            .collect()
    }

    /// Asks the app to run `action` after the frame.
    fn request(&mut self, action: AppAction) {
        self.actions.push(ImageAction::App(action));
    }

    fn request_manual(&mut self, window: (i64, i64)) {
        self.request(AppAction::SetRange {
            mode: RangeMode::Manual,
            window: Some(window),
        });
    }

    /// A bundled palette by name; former names resolve to their replacement
    /// (`rx_data::palette::resolve_palette_name`).
    pub fn set_palette(&mut self, name: &str) -> Result<(), String> {
        self.palette = bundled_palette(name).ok_or_else(|| format!("no palette '{name}'"))?;
        Ok(())
    }

    pub fn load_palette(&mut self, path: &std::path::Path) -> Result<(), String> {
        let fail = |e: String| format!("palette {}: {e}", path.display());
        let text = std::fs::read_to_string(path).map_err(|e| fail(e.to_string()))?;
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.palette = Palette::parse(&name, &text).map_err(|e| fail(e.to_string()))?;
        Ok(())
    }

    pub fn set_scale(&mut self, mode: ScaleMode) {
        if mode == ScaleMode::Original && self.mode != ScaleMode::Original {
            self.pan = Vec2::ZERO;
        }
        self.mode = mode;
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.set_scale(ScaleMode::Original);
        self.zoom = zoom.clamp(1.0 / 64.0, 64.0);
    }

    pub fn set_range(&mut self, mode: RangeMode, window: Option<(i64, i64)>) {
        match window {
            Some(w) if mode == RangeMode::Manual => self.set_manual(w),
            _ => self.set_range_mode(mode),
        }
    }

    pub fn set_ignore_zeros(&mut self, on: bool) {
        self.no_zeros = on;
    }

    /// Parts of the shown frame.
    pub fn part_count(&self) -> usize {
        self.part_labels.len()
    }

    pub fn select_part(&mut self, idx: usize) {
        if let Some(old) = self.part_labels.get(self.part_idx) {
            self.part_ranges.insert(old.clone(), self.manual);
        }
        self.part_idx = idx;
        if let Some(r) = self
            .part_labels
            .get(idx)
            .and_then(|l| self.part_ranges.get(l))
        {
            self.manual = *r;
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let hidden = self.hidden.clone();
        if hidden.shown("image.toolbar") {
            self.toolbar(ui);
        }
        if hidden.shown("image.toolbar.range") {
            self.range_bar(ui);
        } else if hidden.shown("image.readout") {
            ui.horizontal(|ui| self.readout(ui));
        }
        if hidden.shown("image.toolbar") || hidden.shown("image.readout") {
            ui.separator();
        }
        let avail = ui.available_rect_before_wrap();
        let legend_w = 56.0;
        let img_area =
            Rect::from_min_max(avail.min, Pos2::new(avail.max.x - legend_w, avail.max.y));
        let legend_area = Rect::from_min_max(
            Pos2::new(avail.max.x - legend_w + 6.0, avail.min.y),
            avail.max,
        );
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        self.image_area(ui, img_area, &resp);
        self.legend(ui, legend_area);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        // Groups are told apart by space alone when the row gets tight.
        let divider = |ui: &mut egui::Ui| {
            if width > 820.0 {
                theme::divider(ui);
            }
        };
        let hidden = self.hidden.clone();
        ui.horizontal_wrapped(|ui| {
            if hidden.shown("image.toolbar.palette") {
                self.palette_menu(ui);
                divider(ui);
            }
            let mut tool = self.tool;
            if hidden.shown("image.toolbar.tools") && theme::segmented(
                ui,
                &mut tool,
                &[
                    (Tool::Select, icons::CURSOR, "Select / move lines and 3D areas (Alt: end point, Ctrl: full width, Shift: horizontal)"),
                    (Tool::Area, icons::SELECTION, "Draw an area (Ctrl: full width/height, Shift: one row/column)"),
                    (Tool::Line, icons::LINE_SEGMENT, "Draw a directed line (Ctrl: full width/height, Shift: horizontal/vertical)"),
                ],
            ) {
                self.request(AppAction::SetTool { tool });
            }
            if self.aoi_enabled && hidden.shown("image.toolbar.aoi") {
                let rect_sel = self.selection.filter(|s| s.kind == ShapeKind::Rect);
                if ui
                    .add_enabled(
                        rect_sel.is_some(),
                        egui::Button::new(format!("{}  Set AOI", icons::CROP)),
                    )
                    .on_hover_text("Set the camera AOI to the drawn area")
                    .on_disabled_hover_text("Draw an area first (Area tool)")
                    .clicked()
                {
                    if let Some(s) = rect_sel {
                        self.actions.push(ImageAction::SetAoi(s));
                    }
                }
                if theme::tool_button(ui, icons::CORNERS_OUT, "", "Reset AOI (full sensor)").clicked() {
                    self.actions.push(ImageAction::ResetAoi);
                }
            }
            divider(ui);
            if hidden.shown("image.toolbar.data_view") {
                self.data_view_menu(ui);
                divider(ui);
            }
            let mut mode = self.mode;
            if hidden.shown("image.toolbar.scale") && theme::segmented(
                ui,
                &mut mode,
                &[
                    (ScaleMode::Fit, icons::FRAME_CORNERS, "Fit, keep aspect ratio (S)"),
                    (ScaleMode::Fill, icons::ARROWS_OUT, "Stretch to fill (F)"),
                    (ScaleMode::Original, icons::MAGNIFYING_GLASS, "Original size, zoom with the wheel (O)"),
                ],
            ) {
                self.request(AppAction::SetScale { mode });
            }
            if self.mode == ScaleMode::Original && hidden.shown("image.toolbar.scale") {
                let mut z = self.zoom;
                ui.add(
                    egui::DragValue::new(&mut z)
                        .range(1.0 / 64.0..=64.0)
                        .speed(0.05)
                        .prefix("×"),
                );
                if z != self.zoom {
                    self.request(AppAction::SetZoom { zoom: z });
                }
            }
            divider(ui);
            let labels = width > 1060.0;
            if hidden.shown("image.toolbar.new_views") {
                if width > 820.0 {
                    self.new_view_buttons(ui, labels);
                } else {
                    let text = egui::RichText::new(icons::PLUS).size(15.0);
                    ui.menu_button(text, |ui| self.new_view_buttons(ui, true))
                        .response
                        .on_hover_text("New line plot, 3D view or statistics");
                }
            }
            let mut side = self.side;
            if hidden.shown("image.toolbar.side") && theme::segmented(
                ui,
                &mut side,
                &[
                    (Side::Below, icons::ROWS, "Views below the image"),
                    (Side::Beside, icons::COLUMNS, "Views beside the image"),
                ],
            ) {
                self.actions.push(ImageAction::Side(side));
            }
            self.script_slot.draw(ui);
        });
    }

    fn palette_menu(&mut self, ui: &mut egui::Ui) {
        egui::ComboBox::from_id_salt("palette")
            .selected_text(format!("{}  {}", icons::PALETTE, self.palette.name))
            .show_ui(ui, |ui| {
                for palette in bundled_palettes() {
                    if ui
                        .selectable_label(self.palette.name == palette.name, &palette.name)
                        .clicked()
                    {
                        self.request(AppAction::SetPalette {
                            name: palette.name.clone(),
                        });
                    }
                }
                ui.separator();
                if ui.button("Load .pal file…").clicked() {
                    self.request(AppAction::LoadPalette { path: None });
                }
            });
    }

    fn data_view_menu(&mut self, ui: &mut egui::Ui) {
        let label = self
            .part_labels
            .get(self.part_idx)
            .cloned()
            .unwrap_or_else(|| "—".into());
        let mut chosen = self.part_idx;
        egui::ComboBox::from_id_salt("data_view")
            .selected_text(label)
            .show_ui(ui, |ui| {
                for (i, l) in self.part_labels.iter().enumerate() {
                    ui.selectable_value(&mut chosen, i, l);
                }
            });
        if chosen != self.part_idx {
            self.request(AppAction::SelectPart { index: chosen });
        }
    }

    fn new_view_buttons(&mut self, ui: &mut egui::Ui, labels: bool) {
        for (kind, icon, text, tip) in [
            (
                NewViewKind::LinePlot,
                icons::CHART_LINE,
                "Line plot",
                "New line plot",
            ),
            (NewViewKind::Plot3d, icons::CUBE, "3D", "New 3D view"),
            (
                NewViewKind::Statistics,
                icons::CHART_BAR,
                "Statistics",
                "New statistics",
            ),
        ] {
            let tip = format!("{tip} of the drawn line or area (else the whole image)");
            if theme::tool_button(ui, icon, if labels { text } else { "" }, &tip).clicked() {
                self.actions.push(ImageAction::Open(kind));
            }
        }
    }

    /// Pixel under the pointer, right-aligned in the rest of the row.
    fn readout(&self, ui: &mut egui::Ui) {
        let text = self.readout_text();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let text = egui::RichText::new(text).monospace().size(12.0);
            ui.add(egui::Label::new(text).truncate());
        });
    }

    fn readout_text(&self) -> String {
        match (self.hover, &self.current) {
            (Some((x, y, v)), Some(d)) => {
                let z = d.norming.z(f64::from(v));
                format!("x,y,z {x}, {y}, {v}   [pixel] {x}.00, {y}.00, {z:.2}")
            }
            _ => "x,y,z —".into(),
        }
    }

    /// Only the image, for the central-area mode `image` of scripts (#34): no toolbar, range bar
    /// or legend. Zoom, pan, tools and context menus work as usual; the pixel under the pointer
    /// is shown in the bottom right corner (unless `image.readout` is hidden).
    pub fn image_only(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        self.image_area(ui, area, &resp);
        if self.hover.is_none() || !self.hidden.shown("image.readout") {
            return;
        }
        let painter = ui.painter_at(area);
        let text_color = ui.visuals().strong_text_color();
        let galley = painter.layout_no_wrap(
            self.readout_text(),
            egui::FontId::monospace(12.0),
            text_color,
        );
        let pad = Vec2::new(6.0, 3.0);
        let min = area.right_bottom() - galley.size() - pad * 2.0 - Vec2::splat(8.0);
        let back = Rect::from_min_size(min, galley.size() + pad * 2.0);
        let fill = ui.visuals().extreme_bg_color.gamma_multiply(0.85);
        painter.rect_filled(back, 4.0, fill);
        painter.galley(back.min + pad, galley, text_color);
    }

    /// Top of the display range for the shown part.
    fn range_top(&self) -> i64 {
        drange::top(self.current.as_ref().map_or(8, |d| d.depth))
    }

    fn resolve_range(&mut self) {
        self.range = drange::resolve(
            self.range_mode,
            self.manual,
            self.data_range,
            self.range_top(),
        );
    }

    fn set_range_mode(&mut self, mode: RangeMode) {
        if mode == RangeMode::Manual && self.range_mode != RangeMode::Manual {
            // Start the manual window from what is on screen.
            self.manual = self.range;
        }
        self.range_mode = mode;
        self.resolve_range();
    }

    fn set_manual(&mut self, win: (i64, i64)) {
        self.range_mode = RangeMode::Manual;
        self.manual = win;
        self.resolve_range();
    }

    /// Mode switch, exact values and info line above the histogram control.
    fn range_bar(&mut self, ui: &mut egui::Ui) {
        let top = self.range_top();
        let depth = self.current.as_ref().map_or(8, |d| d.depth);
        let p = theme::of(ui);
        ui.horizontal(|ui| {
            ui.label(p.name("Range"));
            let mut mode = self.range_mode;
            theme::segmented(
                ui,
                &mut mode,
                &[
                    (RangeMode::Full, "Full", "The whole range of the bit depth"),
                    (
                        RangeMode::Manual,
                        "Manual",
                        "A fixed window: drag its edges or the window in the histogram below",
                    ),
                    (
                        RangeMode::Auto,
                        "Auto",
                        "The image's own min to max, every frame",
                    ),
                ],
            );
            if mode != self.range_mode {
                self.request(AppAction::SetRange { mode, window: None });
            }
            match self.range_mode {
                RangeMode::Auto => {
                    if ui
                        .button(format!("{}  Lock", icons::LOCK_SIMPLE))
                        .on_hover_text("Keep the current auto range as a manual window")
                        .clicked()
                    {
                        self.request_manual(self.range);
                    }
                }
                RangeMode::Manual => {
                    let speed = (top as f64 / 500.0).max(1.0);
                    let (mut lo, mut hi) = self.range;
                    let r1 = ui.add(egui::DragValue::new(&mut lo).range(0..=top).speed(speed));
                    ui.label(egui::RichText::new("↔").color(p.muted));
                    let r2 = ui.add(egui::DragValue::new(&mut hi).range(0..=top).speed(speed));
                    if r1.changed() {
                        self.request_manual(drange::move_edge(self.range, Edge::Lo, lo, top));
                    } else if r2.changed() {
                        self.request_manual(drange::move_edge(self.range, Edge::Hi, hi, top));
                    }
                }
                RangeMode::Full => {}
            }
            let mut no_zeros = self.no_zeros;
            if theme::tool_toggle(
                ui,
                &mut no_zeros,
                icons::PROHIBIT,
                "",
                "Zeros: ignore zero values (invalid pixels) in Auto and in the histogram",
            )
            .changed()
            {
                self.request(AppAction::SetIgnoreZeros { on: no_zeros });
            }
            if self.hidden.shown("image.readout") {
                self.readout(ui);
            }
        });
        self.range_control(ui, top, depth);
    }

    /// Histogram (log scale) over `0..=top` with the window marked on it; it is also the manual
    /// control: drag an edge or the whole window, press outside to bring the nearer edge there,
    /// double-click for the full range. Dragging in Full or Auto switches to Manual. The scale is
    /// fixed, so nothing moves under the pointer while dragging.
    fn range_control(&mut self, ui: &mut egui::Ui, top: i64, depth: u8) {
        let p = theme::of(ui);
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 34.0),
            Sense::click_and_drag(),
        );
        self.range_rect = rect;
        let span = (top + 1) as f64;
        let to_x = |v: i64| rect.left() + (v as f64 / span) as f32 * rect.width();
        let frac_at = |x: f32| f64::from((x - rect.left()) / rect.width().max(1.0));
        let (lo_x, hi_x) = (to_x(self.range.0), to_x(self.range.1 + 1));
        let grab_at = |x: f32| -> Option<RangeGrab> {
            let (dl, dh) = ((x - lo_x).abs(), (x - hi_x).abs());
            if dl.min(dh) <= 6.0 {
                Some(RangeGrab::Edge(if dl <= dh { Edge::Lo } else { Edge::Hi }))
            } else if x > lo_x && x < hi_x {
                Some(RangeGrab::Window)
            } else {
                None
            }
        };

        // Interaction.
        if resp.double_clicked() {
            self.range_drag = None;
            self.set_range_mode(RangeMode::Full);
        } else if resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked() {
            // egui reports a drag only after the pointer moved a few pixels: decide what is
            // grabbed where the button went down, else pressing the left edge and moving right
            // lands inside the window and drags both edges.
            let origin = ui.input(|i| i.pointer.press_origin());
            if let Some(pos) = origin.or(resp.interact_pointer_pos()) {
                let frac = frac_at(pos.x);
                let mut start = self.range;
                let grab = grab_at(pos.x).unwrap_or_else(|| {
                    // Outside the window: the nearer edge jumps here and follows the pointer.
                    let e = drange::nearest_edge(start, frac * span);
                    start = drange::move_edge(start, e, drange::edge_value(frac, top, e), top);
                    RangeGrab::Edge(e)
                });
                if start != self.range {
                    self.set_manual(start);
                }
                if resp.drag_started() {
                    self.range_drag = Some(RangeDrag {
                        grab,
                        start,
                        from: frac,
                    });
                }
            }
        } else if resp.dragged() {
            if let (Some(d), Some(pos)) = (self.range_drag, resp.interact_pointer_pos()) {
                let frac = frac_at(pos.x);
                let win = match d.grab {
                    RangeGrab::Window => {
                        drange::shift_window(d.start, ((frac - d.from) * span).round() as i64, top)
                    }
                    RangeGrab::Edge(e) => {
                        drange::move_edge(d.start, e, drange::edge_value(frac, top, e), top)
                    }
                };
                if win != self.range || self.range_mode != RangeMode::Manual {
                    self.set_manual(win);
                }
            }
        }
        if resp.drag_stopped() {
            self.range_drag = None;
        }
        let dragging = self.range_drag.is_some();
        if let Some(pos) = resp.hover_pos() {
            let icon = match self.range_drag.map(|d| d.grab).or(grab_at(pos.x)) {
                Some(RangeGrab::Window) if dragging => egui::CursorIcon::Grabbing,
                Some(RangeGrab::Window) => egui::CursorIcon::Grab,
                _ => egui::CursorIcon::ResizeHorizontal,
            };
            ui.ctx().set_cursor_icon(icon);
        }
        let hovered = resp.hovered();
        resp.on_hover_text("Drag the edges or the window · double-click for the full range");

        // Painting (after interaction, so this frame already shows the new window).
        let (lo_x, hi_x) = (to_x(self.range.0), to_x(self.range.1 + 1));
        let painter = ui.painter_at(rect);
        let bg = ui.visuals().extreme_bg_color;
        painter.rect_filled(rect, theme::of(ui).round(6), bg);
        let peak = self.hist.iter().copied().max().unwrap_or(0);
        if peak > 0 {
            let scale = (peak as f32).ln_1p();
            let bw = rect.width() / HISTOGRAM_BINS as f32;
            let inner = rect.height() - 4.0;
            let bar = p.muted.gamma_multiply(0.45);
            for (i, &n) in self.hist.iter().enumerate() {
                if n == 0 {
                    continue;
                }
                let h = (n as f32).ln_1p() / scale * inner;
                let x0 = rect.left() + i as f32 * bw;
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(x0, rect.bottom() - 2.0 - h),
                        Pos2::new(x0 + bw.max(1.0), rect.bottom() - 2.0),
                    ),
                    0.0,
                    bar,
                );
            }
        }
        // Shade what renders as the first / last palette colour.
        let shade = bg.gamma_multiply(0.7);
        painter.rect_filled(
            Rect::from_x_y_ranges(rect.left()..=lo_x, rect.y_range()),
            0.0,
            shade,
        );
        painter.rect_filled(
            Rect::from_x_y_ranges(hi_x..=rect.right(), rect.y_range()),
            0.0,
            shade,
        );
        let show_tabs = self.range_mode == RangeMode::Manual || dragging || hovered;
        for x in [lo_x, hi_x] {
            painter.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                egui::Stroke::new(1.5, theme::of(ui).accent),
            );
            if show_tabs {
                painter.rect_filled(
                    Rect::from_center_size(Pos2::new(x, rect.top() + 3.5), Vec2::splat(7.0)),
                    1.0,
                    theme::of(ui).accent,
                );
            }
        }
        // Values in the top-right corner (window, scale, image min–max).
        let mut info = format!("{} ↔ {}  / {top} · {depth} bit", self.range.0, self.range.1);
        if let Some((a, b)) = self.data_range {
            info += &format!(" · image {a}–{b}");
        }
        let font = egui::FontId::monospace(11.0);
        let galley = painter.layout_no_wrap(info, font, p.muted);
        let at = Pos2::new(rect.right() - 6.0 - galley.size().x, rect.top() + 3.0);
        let back = Rect::from_min_size(at, galley.size()).expand(2.0);
        painter.rect_filled(back, 3.0, bg.gamma_multiply(0.8));
        painter.galley(at, galley, p.muted);
        painter.rect_stroke(
            rect,
            p.round(6),
            egui::Stroke::new(1.0, p.border),
            egui::StrokeKind::Inside,
        );
    }

    fn image_area(&mut self, ui: &mut egui::Ui, area: Rect, resp: &egui::Response) {
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, ui.visuals().extreme_bg_color);
        let (Some(tex), Some(d)) = (&self.tex, self.current.clone()) else {
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                "No image",
                egui::FontId::proportional(16.0),
                ui.visuals().weak_text_color(),
            );
            self.hover = None;
            return;
        };
        let size = Vec2::new(d.width as f32, d.height as f32);
        // Wheel: ×2 / ÷2 anchored at the cursor (switches to original-size mode).
        if let Some(pos) = resp.hover_pos().filter(|p| area.contains(*p)) {
            let scroll: f32 = ui.input(|i| {
                i.raw
                    .events
                    .iter()
                    .map(|e| match e {
                        egui::Event::MouseWheel { delta, .. } => delta.y,
                        _ => 0.0,
                    })
                    .sum()
            });
            if scroll != 0.0 {
                let img_rect = self.image_rect(area, size);
                let rel = (pos - img_rect.min) / img_rect.size();
                if self.mode != ScaleMode::Original {
                    self.zoom = img_rect.width() / size.x;
                    self.mode = ScaleMode::Original;
                }
                let factor = if scroll > 0.0 { 2.0 } else { 0.5 };
                self.zoom = (self.zoom * factor).clamp(1.0 / 64.0, 64.0);
                let new_size = size * self.zoom;
                let new_min = pos - rel * new_size;
                self.pan = new_min - self.centered_min(area, new_size);
            }
        }
        if self.mode == ScaleMode::Original
            && (resp.dragged_by(egui::PointerButton::Middle)
                || resp.dragged_by(egui::PointerButton::Secondary))
        {
            self.pan += resp.drag_delta();
        }
        let img_rect = self.image_rect(area, size);
        painter.image(
            tex.id(),
            img_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        self.hover = resp
            .hover_pos()
            .filter(|p| img_rect.contains(*p))
            .and_then(|p| {
                let rel = (p - img_rect.min) / img_rect.size();
                let (x, y) = ((rel.x * size.x) as usize, (rel.y * size.y) as usize);
                d.get(x, y).map(|v| (x, y, v))
            });
        self.interact(ui, resp, img_rect, d.width, d.height);
        self.selection_bar(ui, area, img_rect, size);
        let clipped = painter.with_clip_rect(img_rect.intersect(area));
        self.paint_overlays(&clipped, img_rect, size);
        paint_script_overlays(&painter, img_rect, size, &self.script_overlays);
        if let (Some(Drag::Draw { .. }), Some(sel), Some(p)) =
            (&self.drag, self.selection, resp.interact_pointer_pos())
        {
            let [x, y, w, h] = sel.xywh();
            let text = match sel.kind {
                ShapeKind::Rect => format!("x = {x}, y = {y}, w = {w}, h = {h}"),
                ShapeKind::Line => format!(
                    "({}, {}) → ({}, {})",
                    sel.start[0], sel.start[1], sel.end[0], sel.end[1]
                ),
            };
            let galley = painter.layout_no_wrap(
                text,
                egui::FontId::monospace(11.0),
                ui.visuals().strong_text_color(),
            );
            let pos = p + Vec2::new(14.0, 14.0);
            painter.rect_filled(
                Rect::from_min_size(pos, galley.size()).expand(3.0),
                3.0,
                ui.visuals().extreme_bg_color.gamma_multiply(0.9),
            );
            painter.galley(pos, galley, Color32::WHITE);
        }
    }

    /// Select / Area / Line mouse handling and the context menu.
    fn interact(
        &mut self,
        ui: &mut egui::Ui,
        resp: &egui::Response,
        img: Rect,
        w: usize,
        h: usize,
    ) {
        let size = Vec2::new(w as f32, h as f32);
        let to_px = |p: Pos2| {
            let v = (p - img.min) / img.size() * size;
            [
                (v.x.floor() as i32).clamp(0, w as i32 - 1),
                (v.y.floor() as i32).clamp(0, h as i32 - 1),
            ]
        };
        let mods = ui.input(|i| i.modifiers);
        if self.drag.is_none() {
            self.hover_overlay = resp.hover_pos().and_then(|p| self.hit_test(p, img, size));
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                match self.tool {
                    Tool::Select => {
                        if let Some(i) = self.hover_overlay {
                            self.drag = Some(Drag::Move {
                                overlay: i,
                                orig: self.overlays[i].shape,
                                anchor: p,
                            });
                        }
                    }
                    Tool::Area | Tool::Line => {
                        let a = to_px(p);
                        let kind = if self.tool == Tool::Area {
                            ShapeKind::Rect
                        } else {
                            ShapeKind::Line
                        };
                        self.selection = Some(Shape::new(kind, a, a));
                        self.drag = Some(Drag::Draw { anchor: a });
                    }
                }
            }
        }
        let stopped = resp.drag_stopped();
        if resp.dragged_by(egui::PointerButton::Primary) || stopped {
            if let Some(p) = resp.interact_pointer_pos() {
                match &self.drag {
                    Some(Drag::Draw { anchor }) => {
                        if let Some(sel) = self.selection {
                            self.selection = Some(draw_shape(
                                sel.kind,
                                *anchor,
                                to_px(p),
                                mods.command,
                                mods.shift,
                                w,
                                h,
                            ));
                        }
                    }
                    Some(Drag::Move {
                        overlay,
                        orig,
                        anchor,
                    }) => {
                        let dv = (p - *anchor) / img.size() * size;
                        let shape = move_shape(
                            *orig,
                            [dv.x.round() as i32, dv.y.round() as i32],
                            to_px(p),
                            mods,
                            w,
                            h,
                        );
                        let o = &mut self.overlays[*overlay];
                        if o.shape != shape || stopped {
                            o.shape = shape;
                            self.actions.push(ImageAction::Moved {
                                view: o.view,
                                index: o.index,
                                shape,
                                done: stopped,
                            });
                        }
                    }
                    None => {}
                }
            }
        }
        if stopped {
            self.drag = None;
        }
        if resp.clicked() && self.tool != Tool::Select {
            self.selection = None;
        }
        if self.selection.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.request(AppAction::SetSelection { shape: None });
        }
        if resp.secondary_clicked() {
            self.menu_line = self
                .hover_overlay
                .map(|i| self.overlays[i].shape)
                .filter(|s| s.kind == ShapeKind::Line);
        }
        resp.context_menu(|ui| self.context_menu(ui, w, h));
    }

    /// What to do with the line or area just drawn, right next to it.
    fn selection_bar(&mut self, ui: &egui::Ui, area: Rect, img: Rect, size: Vec2) {
        let Some(sel) = self.selection.filter(|_| self.drag.is_none()) else {
            return;
        };
        let r = px_rect(img, size, sel).intersect(area);
        if !r.is_positive() {
            return;
        }
        const ROOM: f32 = 60.0;
        let (pivot, y) = if r.bottom() + ROOM < area.bottom() {
            (egui::Align2::CENTER_TOP, r.bottom() + 12.0)
        } else if r.top() - ROOM > area.top() {
            (egui::Align2::CENTER_BOTTOM, r.top() - 12.0)
        } else {
            (egui::Align2::CENTER_BOTTOM, area.bottom() - 8.0)
        };
        egui::Area::new(egui::Id::unique("selection_bar"))
            .pivot(pivot)
            .fixed_pos(Pos2::new(r.center().x, y))
            .constrain_to(area)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            self.selection_buttons(ui, sel);
                        });
                    });
            });
    }

    fn selection_buttons(&mut self, ui: &mut egui::Ui, sel: Shape) {
        let mut done = None;
        let (main, kind) = match sel.kind {
            ShapeKind::Line => ("New line plot", NewViewKind::LinePlot),
            ShapeKind::Rect => ("New 3D view", NewViewKind::Plot3d),
        };
        if ui.add(theme::cta(main, theme::of(ui).fill)).clicked() {
            done = Some(ImageAction::NewView(kind, sel));
        }
        let second = egui::vec2(0.0, 32.0);
        match (&self.last_line_plot, sel.kind) {
            (Some((id, title)), ShapeKind::Line) => {
                let b = egui::Button::new(format!("Add to {title}")).min_size(second);
                if ui.add(b).clicked() {
                    done = Some(ImageAction::Attach(*id, sel));
                }
            }
            (None, ShapeKind::Line) => {}
            (_, ShapeKind::Rect) => {
                if ui
                    .add(egui::Button::new("Statistics").min_size(second))
                    .clicked()
                {
                    done = Some(ImageAction::NewView(NewViewKind::Statistics, sel));
                }
            }
        }
        let discard = theme::tool_button(ui, icons::X, "", "Discard (Esc)").clicked();
        if discard {
            self.request(AppAction::SetSelection { shape: None });
        }
        if done.is_some() {
            self.selection = None;
        }
        self.actions.extend(done);
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, w: usize, h: usize) {
        let sel = self.selection;
        let new_view = |me: &mut Self, ui: &mut egui::Ui, kind: NewViewKind, shape: Shape| {
            me.actions.push(ImageAction::NewView(kind, shape));
            me.selection = None;
            ui.close();
        };
        if ui.button("New 3D View").clicked() {
            let s = sel.map_or(Shape::full_rect(w, h), |s| s.with_kind(ShapeKind::Rect));
            new_view(self, ui, NewViewKind::Plot3d, s);
        }
        if ui.button("New 2D LinePlot-View").clicked() {
            let s = sel.map_or(Shape::middle_line(w, h), |s| s.with_kind(ShapeKind::Line));
            new_view(self, ui, NewViewKind::LinePlot, s);
        }
        if ui.button("New Statistics-View").clicked() {
            let s = sel.unwrap_or(Shape::full_rect(w, h));
            new_view(self, ui, NewViewKind::Statistics, s);
        }
        let can_attach = sel.is_some() && !self.attach_targets.is_empty();
        ui.add_enabled_ui(can_attach, |ui| {
            ui.menu_button("Attach to existing View", |ui| {
                for (id, title) in self.attach_targets.clone() {
                    if ui.button(title).clicked() {
                        if let Some(s) = sel {
                            self.actions.push(ImageAction::Attach(id, s));
                        }
                        self.selection = None;
                        ui.close();
                    }
                }
            });
        });
        ui.separator();
        if ui
            .add_enabled(self.menu_line.is_some(), egui::Button::new("Remove Line"))
            .clicked()
        {
            if let Some(s) = self.menu_line.take() {
                self.actions.push(ImageAction::RemoveLine(s));
            }
            ui.close();
        }
        if !self.script_image_menu.is_empty() {
            ui.separator();
            let (x, y) = self.hover.map_or((0, 0), |(x, y, _)| (x, y));
            let part = (self.part_idx + 1) as i64;
            let mut clicked = None;
            for item in &self.script_image_menu {
                let response = ui
                    .button(&item.label)
                    .on_hover_text(format!("Added by {}", item.owner));
                if response.clicked() {
                    clicked = Some((item.script, item.id));
                    ui.close();
                }
            }
            if let Some((script, id)) = clicked {
                let value = HostValue::Map(BTreeMap::from([
                    ("x".to_string(), HostValue::Int(x as i64)),
                    ("y".to_string(), HostValue::Int(y as i64)),
                    ("part".to_string(), HostValue::Int(part)),
                ]));
                self.script_events.push(ScriptClick { script, id, value });
            }
        }
    }

    /// Script entries of a view's context menu (#20).
    pub fn view_context_menu(&mut self, ui: &mut egui::Ui, view: u32) {
        if self.script_view_menu.is_empty() {
            return;
        }
        let mut clicked = None;
        for item in &self.script_view_menu {
            let response = ui
                .button(&item.label)
                .on_hover_text(format!("Added by {}", item.owner));
            if response.clicked() {
                clicked = Some((item.script, item.id));
                ui.close();
            }
        }
        if let Some((script, id)) = clicked {
            let value = HostValue::Map(BTreeMap::from([(
                "view".to_string(),
                HostValue::Int(view as i64),
            )]));
            self.script_events.push(ScriptClick { script, id, value });
        }
    }

    /// Overlay under the pointer: lines within half a cell + 4 px, then areas containing it.
    fn hit_test(&self, p: Pos2, img: Rect, size: Vec2) -> Option<usize> {
        let cell = img.size() / size;
        let center = |px: [i32; 2]| {
            img.min + Vec2::new((px[0] as f32 + 0.5) * cell.x, (px[1] as f32 + 0.5) * cell.y)
        };
        let tol = cell.x.max(cell.y) * 0.5 + 4.0;
        let lines = self
            .overlays
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, o)| o.shape.kind == ShapeKind::Line);
        for (i, o) in lines {
            if dist_to_segment(p, center(o.shape.start), center(o.shape.end)) <= tol {
                return Some(i);
            }
        }
        self.overlays
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, o)| o.shape.kind == ShapeKind::Rect)
            .find(|(_, o)| px_rect(img, size, o.shape).contains(p))
            .map(|(i, _)| i)
    }

    fn paint_overlays(&self, painter: &egui::Painter, img: Rect, size: Vec2) {
        let cell = img.size() / size;
        let quantised = cell.x >= 2.0 && cell.y >= 2.0;
        let hovered = match &self.drag {
            Some(Drag::Move { overlay, .. }) => Some(*overlay),
            _ => self.hover_overlay.filter(|_| self.tool == Tool::Select),
        };
        for (i, o) in self.overlays.iter().enumerate() {
            if o.shape.kind == ShapeKind::Rect {
                let r = px_rect(img, size, o.shape);
                painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(128, 128, 128, 70));
                let width = if hovered == Some(i) { 3.0 } else { 1.5 };
                let stroke = egui::Stroke::new(width, o.color);
                painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
            }
        }
        for (i, o) in self.overlays.iter().enumerate() {
            if o.shape.kind == ShapeKind::Line {
                paint_line(
                    painter,
                    img,
                    size,
                    o.shape,
                    o.color,
                    quantised,
                    hovered == Some(i),
                );
            }
        }
        // Number of the view at the shape's start, kept inside the visible image.
        let visible = painter.clip_rect().shrink(10.0);
        for o in &self.overlays {
            let start = Shape::new(o.shape.kind, o.shape.start, o.shape.start);
            let at = match o.shape.kind {
                ShapeKind::Line => px_rect(img, size, start).center(),
                ShapeKind::Rect => px_rect(img, size, o.shape).min + Vec2::splat(10.0),
            };
            if visible.is_positive() && painter.clip_rect().expand(1.0).contains(at) {
                let chip = Rect::from_center_size(visible.clamp(at), Vec2::splat(18.0));
                theme::view_chip(painter, chip, o.view);
            }
        }
        if let Some(sel) = self.selection {
            match sel.kind {
                ShapeKind::Rect => {
                    let r = px_rect(img, size, sel);
                    painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(80, 80, 80, 90));
                    painter.rect_stroke(
                        r,
                        0.0,
                        egui::Stroke::new(1.5, Color32::from_white_alpha(220)),
                        egui::StrokeKind::Inside,
                    );
                }
                ShapeKind::Line => paint_line(
                    painter,
                    img,
                    size,
                    sel,
                    Color32::from_white_alpha(150),
                    quantised,
                    false,
                ),
            }
        }
    }

    fn centered_min(&self, area: Rect, size: Vec2) -> Pos2 {
        area.center() - size / 2.0
    }

    fn image_rect(&self, area: Rect, size: Vec2) -> Rect {
        match self.mode {
            ScaleMode::Fill => area,
            ScaleMode::Fit => {
                let s = (area.width() / size.x).min(area.height() / size.y);
                Rect::from_center_size(area.center(), size * s)
            }
            ScaleMode::Original => {
                let sz = size * self.zoom;
                Rect::from_min_size(self.centered_min(area, sz) + self.pan, sz)
            }
        }
    }

    fn legend(&self, ui: &mut egui::Ui, area: Rect) {
        let painter = ui.painter_at(area);
        let bar = Rect::from_min_max(
            Pos2::new(area.left(), area.top() + 16.0),
            Pos2::new(area.left() + 16.0, area.bottom() - 16.0),
        );
        let n = self.palette.len().max(1);
        let h = bar.height() / n as f32;
        for i in 0..n {
            let [r, g, b] = self.palette.rgb(n - 1 - i);
            let y = bar.top() + i as f32 * h;
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(bar.left(), y),
                    Pos2::new(bar.right(), y + h + 0.5),
                ),
                0.0,
                Color32::from_rgb(r, g, b),
            );
        }
        let font = egui::FontId::monospace(10.0);
        let c = ui.visuals().text_color();
        painter.text(
            Pos2::new(bar.left(), area.top()),
            egui::Align2::LEFT_TOP,
            self.range.1.to_string(),
            font.clone(),
            c,
        );
        painter.text(
            Pos2::new(bar.left(), area.bottom()),
            egui::Align2::LEFT_BOTTOM,
            self.range.0.to_string(),
            font,
            c,
        );
    }
}

/// File of "Load .pal file…".
pub fn pick_palette() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Palette", &["pal", "PAL"])
        .pick_file()
}

/// Screen rectangle covering the inclusive pixel bounds of `s`.
/// Screen position of an image point; `(x, y)` is the centre of pixel `(x, y)`.
fn image_to_screen(img: Rect, size: Vec2, p: [f64; 2]) -> Pos2 {
    let cell = img.size() / size;
    img.min + Vec2::new((p[0] + 0.5) as f32 * cell.x, (p[1] + 0.5) as f32 * cell.y)
}

/// Overlays of scripts (#33): positions follow zoom and pan, widths and text sizes are points.
fn paint_script_overlays(
    painter: &egui::Painter,
    img: Rect,
    size: Vec2,
    overlays: &[ImageOverlay],
) {
    let rgba = |[r, g, b, a]: [u8; 4]| Color32::from_rgba_unmultiplied(r, g, b, a);
    let to_screen = |p| image_to_screen(img, size, p);
    let cell = img.size() / size;
    for o in overlays {
        let stroke = egui::Stroke::new(o.width, rgba(o.color));
        match &o.shape {
            OverlayShape::Marker { at } => {
                let (c, h) = (to_screen(*at), o.size / 2.0);
                painter.line_segment([c - Vec2::X * h, c + Vec2::X * h], stroke);
                painter.line_segment([c - Vec2::Y * h, c + Vec2::Y * h], stroke);
            }
            OverlayShape::Line { from, to } => {
                painter.line_segment([to_screen(*from), to_screen(*to)], stroke);
            }
            OverlayShape::Rect { from, to } => {
                let r = Rect::from_two_pos(to_screen(*from), to_screen(*to));
                if let Some(fill) = o.fill {
                    painter.rect_filled(r, 0.0, rgba(fill));
                }
                painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Middle);
            }
            OverlayShape::Circle { at, r } => {
                // An ellipse when the image is stretched (F).
                let (c, radius) = (to_screen(*at), cell * *r as f32);
                if let Some(fill) = o.fill {
                    painter.add(egui::Shape::ellipse_filled(c, radius, rgba(fill)));
                }
                painter.add(egui::Shape::ellipse_stroke(c, radius, stroke));
            }
            OverlayShape::Text { at, text } => {
                let font = egui::FontId::proportional(o.size);
                let galley = painter.layout_no_wrap(text.clone(), font, rgba(o.color));
                let pos = to_screen(*at);
                match o.fill {
                    Some(fill) => {
                        let back = Rect::from_min_size(pos, galley.size()).expand(2.0);
                        painter.rect_filled(back, 2.0, rgba(fill));
                    }
                    None => {
                        // A shadow keeps the text readable on bright and dark pixels.
                        let shadow = Color32::from_black_alpha(160);
                        let at = pos + Vec2::splat(1.0);
                        painter.galley_with_override_text_color(at, galley.clone(), shadow);
                    }
                }
                painter.galley(pos, galley, Color32::WHITE);
            }
        }
    }
}

fn px_rect(img: Rect, size: Vec2, s: Shape) -> Rect {
    let cell = img.size() / size;
    let (x0, y0, x1, y1) = s.bounds();
    Rect::from_min_max(
        img.min + Vec2::new(x0 as f32 * cell.x, y0 as f32 * cell.y),
        img.min + Vec2::new((x1 + 1) as f32 * cell.x, (y1 + 1) as f32 * cell.y),
    )
}

/// A line: the exact sampled cells when zoomed in, else a thin haloed segment through the
/// endpoint pixel centres.
fn paint_line(
    painter: &egui::Painter,
    img: Rect,
    size: Vec2,
    s: Shape,
    color: Color32,
    quantised: bool,
    emphasis: bool,
) {
    let cell = img.size() / size;
    let center =
        |x: i32, y: i32| img.min + Vec2::new((x as f32 + 0.5) * cell.x, (y as f32 + 0.5) * cell.y);
    let (a, b) = (center(s.start[0], s.start[1]), center(s.end[0], s.end[1]));
    let halo = Color32::from_black_alpha(if emphasis { 220 } else { 140 });
    if quantised {
        if emphasis {
            painter.line_segment([a, b], egui::Stroke::new(cell.x.max(cell.y) + 4.0, halo));
        }
        for p in s.line().points() {
            let ps = Shape::new(s.kind, [p.x, p.y], [p.x, p.y]);
            painter.rect_filled(px_rect(img, size, ps), 0.0, color);
        }
    } else {
        painter.line_segment(
            [a, b],
            egui::Stroke::new(if emphasis { 5.0 } else { 3.5 }, halo),
        );
        painter.line_segment(
            [a, b],
            egui::Stroke::new(if emphasis { 2.5 } else { 1.75 }, color),
        );
    }
    // Direction marker at the start point.
    painter.circle_filled(a, if quantised { cell.x.min(6.0) } else { 3.0 }, color);
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 == 0.0 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Shape while drawing from `a` to `b`: Ctrl spans the full width (or height, when the
/// drag is mostly vertical), Shift makes it one row (column). The direction is kept.
fn draw_shape(
    kind: ShapeKind,
    mut a: [i32; 2],
    mut b: [i32; 2],
    ctrl: bool,
    shift: bool,
    w: usize,
    h: usize,
) -> Shape {
    let horizontal = (b[0] - a[0]).abs() >= (b[1] - a[1]).abs();
    let (w, h) = (w as i32, h as i32);
    if ctrl {
        if horizontal {
            let rev = b[0] < a[0];
            a[0] = if rev { w - 1 } else { 0 };
            b[0] = if rev { 0 } else { w - 1 };
        } else {
            let rev = b[1] < a[1];
            a[1] = if rev { h - 1 } else { 0 };
            b[1] = if rev { 0 } else { h - 1 };
        }
    }
    if shift {
        if horizontal {
            b[1] = a[1];
        } else {
            b[0] = a[0];
        }
    }
    Shape::new(kind, a, b)
}

/// Shape while moving in Select mode: Alt moves the end point to
/// the cursor, Ctrl spans the full width, Shift levels a line; the result stays inside the image.
fn move_shape(
    orig: Shape,
    delta: [i32; 2],
    cursor: [i32; 2],
    mods: egui::Modifiers,
    w: usize,
    h: usize,
) -> Shape {
    let mut r = if mods.alt {
        Shape::new(orig.kind, orig.start, cursor)
    } else {
        orig.translated(delta[0], delta[1])
    };
    if mods.command {
        r.start[0] = 0;
        r.end[0] = w as i32 - 1;
    }
    if mods.shift && r.kind == ShapeKind::Line {
        r.end[1] = r.start[1];
    }
    r.fit_to(w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drives `range_control` with synthetic pointer input.
    fn drag_range(v: &mut ImageView, from_x: f32, to_x: f32) {
        let ctx = egui::Context::default();
        let mut t = 0.0;
        let mut frame = |v: &mut ImageView, events: Vec<egui::Event>| {
            t += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 200.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| v.range_control(ui, 255, 8));
            out.textures_delta.clear();
        };
        let y = 20.0;
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(v, vec![]);
        let start = Pos2::new(from_x, y);
        frame(v, vec![egui::Event::PointerMoved(start)]);
        frame(v, vec![button(start, true)]);
        for i in 1..=10 {
            let x = from_x + (to_x - from_x) * i as f32 / 10.0;
            frame(v, vec![egui::Event::PointerMoved(Pos2::new(x, y))]);
        }
        frame(v, vec![button(Pos2::new(to_x, y), false)]);
        frame(v, vec![]);
    }

    /// x of value `v` on the control (0..=255 over the panel's inner width).
    fn x_of(v: &ImageView, value: i64) -> f32 {
        let r = v.range_rect;
        r.left() + value as f32 / 256.0 * r.width()
    }

    #[test]
    fn range_edges_drag_independently() {
        let mut v = ImageView::default();
        v.set_manual((50, 200));
        drag_range(&mut v, 0.0, 0.0); // lays out the control once
        v.set_manual((50, 200));
        // Left edge to the right (into the window): only lo moves.
        let (a, b) = (x_of(&v, 50), x_of(&v, 100));
        drag_range(&mut v, a, b);
        assert_eq!(v.range_mode, RangeMode::Manual);
        assert!((95..=105).contains(&v.range.0), "{:?}", v.range);
        assert_eq!(v.range.1, 200);
        // Right edge to the left: only hi moves.
        let (a, b) = (x_of(&v, 201), x_of(&v, 150));
        drag_range(&mut v, a, b);
        assert!((95..=105).contains(&v.range.0), "{:?}", v.range);
        assert!((145..=155).contains(&v.range.1), "{:?}", v.range);
        // Inside the window: both move by the same amount.
        let w = v.range.1 - v.range.0;
        let (a, b) = (x_of(&v, 125), x_of(&v, 145));
        drag_range(&mut v, a, b);
        assert_eq!(v.range.1 - v.range.0, w);
        assert!(v.range.0 > 110, "{:?}", v.range);
    }

    /// Draws a line with the mouse, then uses the bar next to it.
    #[test]
    fn drawn_line_opens_a_plot() {
        let ctx = egui::Context::default();
        theme::install(&ctx, crate::actions::Theme::System);
        let mut v = ImageView {
            tool: Tool::Line,
            ..Default::default()
        };
        v.current = Some(Arc::new(Decoded {
            label: "A".into(),
            width: 64,
            height: 64,
            bits: 8,
            depth: 8,
            view: DataView::from_u16(vec![7; 64 * 64], 64, 64),
            norming: PixelNorming::default(),
            frame_id: 0,
            token: None,
        }));
        let img = egui::ColorImage::filled([64, 64], Color32::GRAY);
        v.tex = Some(ctx.load_texture("t", img, TextureOptions::NEAREST));
        let mut t = 0.0;
        let mut frame = |v: &mut ImageView, events: Vec<egui::Event>| {
            t += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 800.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| v.ui(ui));
            out.textures_delta.clear();
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (a, b) = (Pos2::new(350.0, 300.0), Pos2::new(550.0, 400.0));
        frame(&mut v, vec![]);
        frame(&mut v, vec![egui::Event::PointerMoved(a)]);
        frame(&mut v, vec![button(a, true)]);
        for i in 1..=5 {
            let p = a + (b - a) * (i as f32 / 5.0);
            frame(&mut v, vec![egui::Event::PointerMoved(p)]);
        }
        frame(&mut v, vec![button(b, false)]);
        frame(&mut v, vec![]);
        frame(&mut v, vec![]);
        let line = v.selection.expect("line drawn");
        assert_eq!(line.kind, ShapeKind::Line);

        // The bar sits below the line, its main button on the left.
        let bar = egui::AreaState::load(&ctx, egui::Id::unique("selection_bar"))
            .expect("bar shown")
            .rect();
        let p = Pos2::new(bar.left() + 30.0, bar.center().y);
        frame(&mut v, vec![egui::Event::PointerMoved(p)]);
        frame(&mut v, vec![button(p, true)]);
        frame(&mut v, vec![button(p, false)]);
        assert_eq!(
            v.actions,
            [ImageAction::NewView(NewViewKind::LinePlot, line)]
        );
        assert!(v.selection.is_none());
    }

    #[test]
    fn overlay_blend() {
        let grey = Color32::from_rgb(100, 100, 100);
        assert_eq!(blend_argb(grey, 0x00FF_0000), grey);
        assert_eq!(blend_argb(grey, 0xFFFF_0000), Color32::from_rgb(255, 0, 0));
        assert_eq!(
            blend_argb(grey, 0x8000_FF00),
            Color32::from_rgb(50, 178, 50)
        );
    }

    #[test]
    fn draw_modifiers() {
        let s = draw_shape(ShapeKind::Line, [5, 5], [2, 6], true, false, 10, 8);
        assert_eq!((s.start, s.end), ([9, 5], [0, 6]));
        let s = draw_shape(ShapeKind::Line, [5, 5], [6, 1], false, true, 10, 8);
        assert_eq!((s.start, s.end), ([5, 5], [5, 1]));
        let s = draw_shape(ShapeKind::Rect, [1, 1], [3, 7], true, false, 10, 8);
        assert_eq!((s.start, s.end), ([1, 0], [3, 7]));
    }

    #[test]
    fn move_modifiers() {
        let o = Shape::new(ShapeKind::Line, [2, 2], [5, 4]);
        let none = egui::Modifiers::NONE;
        let m = move_shape(o, [1, 1], [0, 0], none, 10, 8);
        assert_eq!((m.start, m.end), ([3, 3], [6, 5]));
        let alt = egui::Modifiers {
            alt: true,
            ..Default::default()
        };
        let m = move_shape(o, [0, 0], [7, 7], alt, 10, 8);
        assert_eq!((m.start, m.end), ([2, 2], [7, 7]));
        let m = move_shape(o, [20, 0], [0, 0], none, 10, 8);
        assert_eq!(m.end[0], 9);
        assert_eq!(m.end[0] - m.start[0], 3);
    }

    #[test]
    fn segment_distance() {
        let d = dist_to_segment(
            Pos2::new(5.0, 3.0),
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
        );
        assert_eq!(d, 3.0);
    }

    #[test]
    fn script_overlay_points_follow_zoom_and_pan() {
        let mut v = ImageView::default();
        let area = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(400.0, 300.0));
        let size = Vec2::new(100.0, 50.0);
        // Fit: 4 points per pixel, the 400×200 image centred vertically.
        let img = v.image_rect(area, size);
        assert_eq!(
            image_to_screen(img, size, [0.0, 0.0]),
            Pos2::new(102.0, 102.0)
        );
        assert_eq!(
            image_to_screen(img, size, [99.0, 49.0]),
            Pos2::new(498.0, 298.0)
        );
        // Original size at zoom 8, panned: the 800×400 image starts at (-100, 0) + pan.
        v.set_zoom(8.0);
        v.pan = Vec2::new(-30.0, 20.0);
        let img = v.image_rect(area, size);
        assert_eq!(
            image_to_screen(img, size, [10.0, 5.0]),
            Pos2::new(-130.0 + 10.5 * 8.0, 20.0 + 5.5 * 8.0)
        );
        assert_eq!(
            image_to_screen(img, size, [2.25, 0.0]),
            Pos2::new(-130.0 + 2.75 * 8.0, 20.0 + 4.0)
        );
    }
}
