//! App chrome around the dock: the stream bar (Start/Stop, Snapshot, live timer and large
//! FPS / bandwidth / display-rate / frame tiles with a bandwidth sparkline) and the empty-state
//! hero shown in the image view before a camera or file is open.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use egui::{Color32, Margin, RichText, Stroke};
use rx_camera::acquisition::AcqStats;

use crate::scripting::stock::Hidden;
use crate::scripting::stock_slots::Bar;
use crate::{icons, theme};

/// Samples kept for the sparklines (one per 500 ms = 60 s).
const HISTORY: usize = 120;

/// Rate history for the sparklines and the live timer.
#[derive(Default)]
pub struct Metrics {
    /// (frames/s, MiB/s)
    hist: VecDeque<(f32, f32)>,
    last: Option<Instant>,
    pub live_since: Option<Instant>,
}

impl Metrics {
    /// Records the current rates every 500 ms while live.
    pub fn sample(&mut self, st: &AcqStats, live: bool) {
        if !live {
            self.live_since = None;
            return;
        }
        if self.live_since.is_none() {
            self.live_since = Some(Instant::now());
            self.hist.clear();
        }
        if self
            .last
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
        {
            self.last = Some(Instant::now());
            self.hist
                .push_back((st.frame_rate as f32, st.bandwidth_mib as f32));
            while self.hist.len() > HISTORY {
                self.hist.pop_front();
            }
        }
    }
}

pub enum StreamAction {
    Start,
    Stop,
    Snapshot,
}

/// Inputs of the stream bar.
pub struct StreamBar<'a> {
    pub connected: bool,
    pub live: bool,
    /// Acquisition may start (device idle, no wizard).
    pub can_start: bool,
    pub stats: &'a AcqStats,
    pub display_rate: f64,
    /// Screen refresh rate, when it is what bounds the display rate (`rx_data::display`).
    pub display_limit: Option<f64>,
    pub metrics: &'a Metrics,
    pub packet: Option<&'a str>,
    /// Stock parts scripts hid (#31).
    pub hidden: &'a Hidden,
    /// Script widgets after Snapshot (#32).
    pub slot: &'a mut Bar,
}

/// The stream bar contents (one row).
pub fn stream_bar(ui: &mut egui::Ui, b: &mut StreamBar<'_>) -> Option<StreamAction> {
    let mut action = None;
    let p = theme::of(ui);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    ui.horizontal(|ui| {
        ui.set_min_height(48.0);
        let (btn, hover) = if b.live {
            let btn = theme::stop(p, "■   Stop stream");
            (btn, "Stop the live image (Space)")
        } else {
            let btn = theme::cta("▶   Start stream", p.accent);
            (btn, "Start the live image (Space)")
        };
        let btn = btn.min_size(egui::vec2(150.0, 38.0));
        let enabled = if b.live { true } else { b.can_start };
        if b.hidden.shown("stream_bar.start") {
            let resp = ui.add_enabled(enabled, btn);
            let resp = if b.connected {
                resp.on_hover_text(hover)
            } else {
                resp.on_disabled_hover_text("Connect a camera in the sidebar first")
            };
            if resp.clicked() {
                action = Some(if b.live {
                    StreamAction::Stop
                } else {
                    StreamAction::Start
                });
            }
        }
        let snap = egui::Button::new(format!("{}  Snapshot", icons::CAMERA))
            .min_size(egui::vec2(0.0, 38.0));
        if b.hidden.shown("stream_bar.snapshot")
            && ui
                .add_enabled(b.can_start && !b.live, snap)
                .on_hover_text("Grab one frame (Ctrl+H)")
                .clicked()
        {
            action = Some(StreamAction::Snapshot);
        }
        b.slot.draw(ui);
        ui.add_space(8.0);
        match b.metrics.live_since {
            _ if !b.hidden.shown("stream_bar.status") => {}
            Some(t) if b.live => {
                theme::dot(ui, theme::of(ui).success);
                let s = t.elapsed().as_secs();
                ui.label(
                    RichText::new(format!(
                        "LIVE  {:02}:{:02}:{:02}",
                        s / 3600,
                        s / 60 % 60,
                        s % 60
                    ))
                    .color(theme::of(ui).success)
                    .strong()
                    .monospace(),
                );
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            }
            _ => {
                theme::dot(ui, p.muted);
                ui.label(
                    RichText::new(if b.connected { "Idle" } else { "No camera" }).color(p.muted),
                );
            }
        }

        // Metric tiles, right-aligned by last frame's measured width.
        if !b.hidden.shown("stream_bar.metrics") {
            return;
        }
        let wid = ui.scope_id().with("tiles_width");
        let last_w: f32 = ui.data(|d| d.get_temp(wid)).unwrap_or(0.0);
        let spare = ui.available_width() - last_w;
        if spare > 0.0 {
            ui.add_space(spare);
        }
        let st = b.stats;
        let live = b.live;
        let r = ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            if let Some(ps) = b.packet {
                ui.vertical(|ui| {
                    ui.add_space(14.0);
                    ui.label(RichText::new(format!("packet {ps}")).color(p.muted).small());
                });
            }
            let fps: Vec<f32> = b.metrics.hist.iter().map(|h| h.0).collect();
            tile(
                ui,
                "Frame rate",
                &fmt_rate(st.frame_rate, live),
                "fps",
                live.then_some(p.live_value),
                Some(&fps),
            );
            let bw: Vec<f32> = b.metrics.hist.iter().map(|h| h.1).collect();
            tile(
                ui,
                "Bandwidth",
                &fmt_rate(st.bandwidth_mib, live),
                "MB/s",
                None,
                Some(&bw),
            );
            let unit = match b.display_limit {
                Some(hz) => format!("fps · screen {hz:.0} Hz"),
                None => "fps".into(),
            };
            ui.scope(|ui| {
                tile(
                    ui,
                    "Display",
                    &fmt_rate(b.display_rate, live),
                    &unit,
                    None,
                    None,
                )
            })
            .response
            .on_hover_text(match b.display_limit {
                Some(_) => {
                    "The screen refreshes slower than the camera delivers: each refresh shows \
                     the newest frame and the frames in between are skipped (none are lost)."
                }
                None => "Frames shown per second in the image view",
            });
            let lost = st.corrupt;
            tile(
                ui,
                "Frames",
                &st.frames.to_string(),
                &format!("{lost} corrupt"),
                (lost > 0).then_some(theme::of(ui).warn),
                None,
            );
        });
        let w = r.response.rect.width();
        if (w - last_w).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(wid, w));
            ui.ctx().request_repaint();
        }
    });
    action
}

fn fmt_rate(v: f64, live: bool) -> String {
    if !live && v == 0.0 {
        "–".into()
    } else if v >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

/// A metric tile: small caption, big value + unit, optional sparkline.
fn tile(
    ui: &mut egui::Ui,
    caption: &str,
    value: &str,
    unit: &str,
    accent: Option<Color32>,
    spark: Option<&[f32]>,
) {
    let p = theme::of(ui);
    egui::Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(p.round(10))
        .inner_margin(Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.set_height(40.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(p.tile_caption(caption));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(
                            RichText::new(value)
                                .family(p.numbers())
                                .size(22.0)
                                .strong()
                                .color(accent.unwrap_or(p.text)),
                        );
                        ui.label(RichText::new(unit).color(p.muted).small());
                    });
                });
                if let Some(s) = spark {
                    sparkline(ui, s);
                }
            });
        });
}

fn sparkline(ui: &mut egui::Ui, values: &[f32]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(80.0, 34.0), egui::Sense::hover());
    if values.len() < 2 {
        return;
    }
    let max = values.iter().copied().fold(0.0f32, f32::max).max(1e-3);
    // Stretch over the samples so far (fills the width from the first second on).
    let n = values.len() - 1;
    let x0 = rect.left();
    let pts: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            egui::pos2(
                x0 + rect.width() * i as f32 / n as f32,
                rect.bottom() - 2.0 - (rect.height() - 4.0) * v / max,
            )
        })
        .collect();
    let mut fill = pts.clone();
    fill.push(egui::pos2(rect.right(), rect.bottom()));
    fill.push(egui::pos2(x0, rect.bottom()));
    let painter = ui.painter_at(rect);
    painter.add(egui::Shape::convex_polygon(
        fill,
        theme::of(ui).spark.linear_multiply(0.15),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::line(
        pts,
        Stroke::new(1.5, theme::of(ui).spark),
    ));
}

pub enum HeroAction {
    OpenFile,
    Fake,
    ShowCameras,
    Start,
}

/// Inputs of the empty state.
pub struct Hero {
    pub connected: bool,
    pub found: usize,
    pub searching: bool,
    pub allow_fake: bool,
    pub can_start: bool,
}

/// Centered empty state for the image view.
pub fn hero(ui: &mut egui::Ui, h: &Hero) -> Option<HeroAction> {
    let mut action = None;
    let p = theme::of(ui);
    let avail = ui.available_size();
    ui.allocate_ui_with_layout(
        avail,
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((avail.y * 0.25).max(20.0));
                if h.connected {
                    ui.label(RichText::new("Camera ready").size(28.0).strong());
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Start the stream to see live data, or grab a single snapshot.",
                        )
                        .color(p.muted),
                    );
                    ui.add_space(18.0);
                    let b = theme::cta(
                        format!("{}   Start stream", icons::PLAY),
                        theme::of(ui).accent,
                    )
                    .min_size(egui::vec2(180.0, 42.0));
                    if ui.add_enabled(h.can_start, b).clicked() {
                        action = Some(HeroAction::Start);
                    }
                } else {
                    ui.label(RichText::new("Connect a camera").size(28.0).strong());
                    ui.add_space(6.0);
                    let sub = if h.searching {
                        "Searching the network for GigE Vision cameras…".to_string()
                    } else if h.found > 0 {
                        format!(
                            "{} camera{} found — pick one in the Cameras sidebar.",
                            h.found,
                            if h.found == 1 { "" } else { "s" }
                        )
                    } else {
                        "No camera found yet. Check the connection or open an image file."
                            .to_string()
                    };
                    ui.label(RichText::new(sub).color(p.muted));
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        // Centre the button row.
                        let w = if h.allow_fake { 470.0 } else { 300.0 };
                        ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                        if ui
                            .add(theme::cta(
                                format!("{}  Show cameras", icons::PLUGS_CONNECTED),
                                theme::of(ui).accent,
                            ))
                            .clicked()
                        {
                            action = Some(HeroAction::ShowCameras);
                        }
                        if ui
                            .add(
                                egui::Button::new(format!(
                                    "{}  Open image file…",
                                    icons::FOLDER_OPEN
                                ))
                                .min_size(egui::vec2(0.0, 32.0)),
                            )
                            .clicked()
                        {
                            action = Some(HeroAction::OpenFile);
                        }
                        if h.allow_fake
                            && ui
                                .add(
                                    egui::Button::new("Try the fake camera")
                                        .min_size(egui::vec2(0.0, 32.0)),
                                )
                                .clicked()
                        {
                            action = Some(HeroAction::Fake);
                        }
                    });
                }
            });
        },
    );
    action
}
