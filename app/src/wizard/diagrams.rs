//! Trigger / sequencer diagrams of the 3D Wizard, painted as timing diagrams: one lane per signal,
//! with the edge or pulse that starts, stops or gates the acquisition marked and labelled.

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Shape, Stroke, TextStyle};

use super::logic::Diagram;
use crate::theme::{self, Palette};

/// Times are fractions of the time axis.
enum Signal {
    /// Low, and high in these spans.
    Pulses(Vec<(f32, f32)>),
    /// A value per step.
    Counter(&'static [u8]),
}

/// What of the signal has the effect.
enum At {
    Rise(f32),
    Fall(f32),
    /// The pulse as a whole.
    Pulse(f32, f32),
}

impl At {
    fn start(&self) -> f32 {
        match *self {
            At::Rise(t) | At::Fall(t) | At::Pulse(t, _) => t,
        }
    }
}

#[derive(Clone, Copy)]
enum Effect {
    Start,
    Stop,
    Profile,
}

impl Effect {
    fn color(self, p: &Palette) -> Color32 {
        match self {
            Effect::Start => p.success,
            Effect::Stop => p.danger,
            Effect::Profile => p.link,
        }
    }
}

struct Mark {
    at: At,
    effect: Effect,
    text: String,
}

struct Lane {
    name: &'static str,
    signal: Signal,
    /// In the order of time.
    marks: Vec<Mark>,
}

struct Spec {
    caption: &'static str,
    lanes: Vec<Lane>,
}

const START: &str = "Sequencer start (frame trigger)";
const STOP: &str = "Sequencer stop";

/// Every rising edge of an input acquires a profile.
fn profiles(name: &'static str, pulses: Vec<(f32, f32)>) -> Lane {
    let mark = |(i, &(rise, _)): (usize, &(f32, f32))| Mark {
        at: At::Rise(rise),
        effect: Effect::Profile,
        text: format!("Profile acquisition {}", i + 1),
    };
    Lane {
        name,
        marks: pulses.iter().enumerate().map(mark).collect(),
        signal: Signal::Pulses(pulses),
    }
}

/// A pulse starts or stops the sequencer.
fn pulse(name: &'static str, from: f32, effect: Effect, text: &str) -> Lane {
    let to = from + 0.1;
    Lane {
        name,
        signal: Signal::Pulses(vec![(from, to)]),
        marks: vec![Mark {
            at: At::Pulse(from, to),
            effect,
            text: text.into(),
        }],
    }
}

fn spec(d: Diagram) -> Spec {
    let input = |name| Spec {
        caption: "",
        lanes: vec![profiles(
            name,
            (0..4)
                .map(|i| 0.04 + 0.24 * i as f32)
                .map(|t| (t, t + 0.12))
                .collect(),
        )],
    };
    match d {
        Diagram::TriggerCameraInput1 => input("IN1"),
        Diagram::TriggerCameraInput2 => input("IN2"),
        Diagram::TriggerCameraLink1 => input("CC1"),
        Diagram::SequencerStartInput => Spec {
            caption: "",
            lanes: vec![pulse("IN1 / CC2", 0.06, Effect::Start, START)],
        },
        Diagram::SequencerStartStopInput => Spec {
            caption: "",
            lanes: vec![
                pulse("IN1 / CC2", 0.06, Effect::Start, START),
                pulse("IN2 / CC3", 0.74, Effect::Stop, STOP),
            ],
        },
        Diagram::SequencerGateInput => {
            let (rise, fall) = (0.15, 0.65);
            let mark = |at, effect, text: &str| Mark {
                at,
                effect,
                text: text.into(),
            };
            Spec {
                caption: "Gate function",
                lanes: vec![Lane {
                    name: "IN1",
                    signal: Signal::Pulses(vec![(rise, fall)]),
                    marks: vec![
                        mark(At::Rise(rise), Effect::Start, "Sequencer start"),
                        mark(At::Fall(fall), Effect::Stop, STOP),
                    ],
                }],
            }
        }
        Diagram::TriggerRs422 => {
            // B follows A by one step; the counter reloads, and triggers, every 4 steps.
            const STEPS: &[u8] = &[1, 4, 3, 2, 1, 4, 3, 2, 1, 4, 3, 2, 1];
            let pulses = |first: usize| -> Vec<(f32, f32)> {
                let t = |step: usize| step as f32 / STEPS.len() as f32;
                (0..3)
                    .map(|i| first + 4 * i)
                    .map(|s| (t(s), t(s + 2)))
                    .collect()
            };
            let plain = |name, signal| Lane {
                name,
                signal,
                marks: Vec::new(),
            };
            Spec {
                caption: "Example: trigger after 4 steps",
                lanes: vec![
                    plain("RS422 A", Signal::Pulses(pulses(1))),
                    plain("RS422 B", Signal::Pulses(pulses(2))),
                    plain("Counter", Signal::Counter(STEPS)),
                    profiles("Internal trigger", pulses(1)),
                ],
            }
        }
    }
}

fn arrow_head(tip: Pos2, dir: egui::Vec2, size: f32, color: Color32) -> Shape {
    let back = tip - dir * size;
    let side = dir.rot90() * size * 0.55;
    Shape::convex_polygon(vec![tip, back + side, back - side], color, Stroke::NONE)
}

fn paint(ui: &egui::Ui, rect: Rect, d: Diagram) {
    let p = theme::of(ui);
    let painter = ui.painter();
    let scale = (rect.width() / 480.0).clamp(0.7, 1.0);
    let font = FontId::proportional(TextStyle::Small.resolve(ui.style()).size * scale);
    let text = |s: &str, color, wrap| painter.layout(s.to_owned(), font.clone(), color, wrap);
    let Spec { caption, lanes } = spec(d);

    // Names on the left, the end of the time axis on the right.
    let names: Vec<_> = lanes
        .iter()
        .map(|l| text(l.name, p.text, f32::INFINITY))
        .collect();
    let gutter = names.iter().map(|g| g.size().x).fold(0.0, f32::max) + 10.0;
    let time = Rect::from_x_y_ranges(
        rect.left() + gutter..=rect.right() - 24.0 * scale,
        rect.y_range(),
    );
    let x = |t: f32| time.left() + t * time.width();

    let mut y = rect.top() + 2.0;
    if !caption.is_empty() {
        let g = text(caption, p.muted, rect.width());
        let height = g.size().y;
        painter.galley(pos2(time.right() - g.size().x, y), g, p.muted);
        y += height + 2.0;
    }

    // Labels above the signal, each up to the next one.
    let labels: Vec<Vec<_>> = lanes
        .iter()
        .map(|l| {
            let ends = l.marks.iter().skip(1).map(|m| x(m.at.start()));
            let ends = ends.chain([rect.right()]);
            let label = |(m, end): (&Mark, f32)| {
                text(&m.text, p.text, (end - x(m.at.start()) - 6.0).max(1.0))
            };
            l.marks.iter().zip(ends).map(label).collect()
        })
        .collect();
    let label_heights: Vec<f32> = labels
        .iter()
        .map(|l| l.iter().map(|g| g.size().y + 3.0).fold(0.0, f32::max))
        .collect();
    let gap = 7.0;
    let n = lanes.len() as f32;
    let free = rect.bottom() - 4.0 - y - label_heights.iter().sum::<f32>() - gap * (n - 1.0);
    let high = (free / n).clamp(8.0, 56.0);
    y += ((free - high * n) / 2.0).max(0.0);

    let top = y;
    let line = Stroke::new(1.5, p.text);
    let axis = Stroke::new(1.0, p.muted);
    for (((lane, name), labels), label_height) in
        lanes.iter().zip(names).zip(labels).zip(label_heights)
    {
        let (up, down) = (y + label_height, y + label_height + high);
        let name_pos = pos2(
            time.left() - 10.0 - name.size().x,
            (up + down - name.size().y) / 2.0,
        );
        painter.galley(name_pos, name, p.text);

        match &lane.signal {
            Signal::Pulses(pulses) => {
                let end = pos2(rect.right() - 12.0 * scale, down);
                painter.line_segment([pos2(time.left(), down), end], axis);
                painter.add(arrow_head(end, vec2(1.0, 0.0), 7.0, p.muted));
                painter.text(
                    pos2(rect.right(), down),
                    Align2::RIGHT_BOTTOM,
                    "t",
                    font.clone(),
                    p.muted,
                );
                let mut points = vec![pos2(time.left(), down)];
                for &(rise, fall) in pulses {
                    let (l, r) = (x(rise), x(fall));
                    points.extend([pos2(l, down), pos2(l, up), pos2(r, up), pos2(r, down)]);
                }
                points.push(pos2(time.right(), down));
                painter.line(points, line);
            }
            Signal::Counter(values) => {
                let step = 1.0 / values.len() as f32;
                let mid = (up + down) / 2.0;
                let slant = 3.0 * scale;
                for (i, v) in values.iter().enumerate() {
                    let (l, r) = (x(i as f32 * step), x((i + 1) as f32 * step));
                    let cell = vec![
                        pos2(l, mid),
                        pos2(l + slant, up),
                        pos2(r - slant, up),
                        pos2(r, mid),
                        pos2(r - slant, down),
                        pos2(l + slant, down),
                    ];
                    painter.add(Shape::closed_line(cell, Stroke::new(1.0, p.text)));
                    let center = pos2((l + r) / 2.0, mid);
                    painter.text(center, Align2::CENTER_CENTER, v, font.clone(), p.text);
                }
            }
        }

        for (mark, label) in lane.marks.iter().zip(labels) {
            let color = mark.effect.color(p);
            let thick = Stroke::new(2.5, color);
            let left = x(mark.at.start());
            match mark.at {
                At::Rise(_) | At::Fall(_) => {
                    let dir = if matches!(mark.at, At::Rise(_)) {
                        -1.0
                    } else {
                        1.0
                    };
                    painter.line_segment([pos2(left, up), pos2(left, down)], thick);
                    let size = (high * 0.5).min(10.0);
                    let tip = pos2(left, (up + down + dir * size) / 2.0);
                    painter.add(arrow_head(tip, vec2(0.0, dir), size, color));
                }
                At::Pulse(_, to) => {
                    let pulse = Rect::from_x_y_ranges(left..=x(to), up..=down);
                    painter.rect_filled(pulse, 0.0, color.gamma_multiply(0.25));
                    painter.line(
                        vec![
                            pulse.left_bottom(),
                            pulse.left_top(),
                            pulse.right_top(),
                            pulse.right_bottom(),
                        ],
                        thick,
                    );
                }
            }
            // Where the trigger comes from in the signals above.
            if up - label_height > top {
                let from = [pos2(left, top), pos2(left, up - label_height)];
                if matches!(mark.effect, Effect::Profile) {
                    let guide = Stroke::new(1.0, color);
                    painter.extend(Shape::dashed_line(&from, guide, 3.0, 3.0));
                }
            }
            let pos = pos2(left, up - 3.0 - label.size().y);
            painter.galley(pos, label, p.text);
        }
        y = down + gap;
    }
}

/// Decode a PNG of any colour type / bit depth into RGBA8.
pub fn decode_png(data: &[u8]) -> Option<egui::ColorImage> {
    let mut dec = png::Decoder::new(data);
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let px = &buf[..info.buffer_size()];
    let (w, h) = (info.width as usize, info.height as usize);
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::Grayscale => px.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => px
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        // normalize_to_color8 expands palettes.
        png::ColorType::Indexed => return None,
    };
    (rgba.len() == w * h * 4).then(|| egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

/// Paints the diagrams; they need no state.
#[derive(Default)]
pub struct Cache {}

impl Cache {
    /// Show a diagram in the available width (a blank area when `d` is `None`, e.g. free run,
    /// so the page layout does not jump).
    pub fn show(&mut self, ui: &mut egui::Ui, d: Option<Diagram>, height: f32) {
        let size = vec2(ui.available_width(), height);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if let Some(d) = d.filter(|_| ui.is_rect_visible(rect)) {
            paint(ui, rect, d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "Sequencer start (frame trigger)";
    const PROFILES: [&str; 4] = [
        "Profile acquisition 1",
        "Profile acquisition 2",
        "Profile acquisition 3",
        "Profile acquisition 4",
    ];

    /// The texts of the diagram, which must lie inside its area.
    fn texts(theme: crate::actions::Theme, d: Diagram, width: f32) -> Vec<String> {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme);
        let mut area = Rect::NOTHING;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(width);
            let top = ui.cursor().min;
            Cache::default().show(ui, Some(d), 150.0);
            area = Rect::from_min_size(top, vec2(width, 150.0));
        });
        out.textures_delta.clear();
        let text = |s: egui::epaint::ClippedShape| match s.shape {
            Shape::Text(t) => {
                let r = t.visual_bounding_rect();
                assert!(
                    area.expand(1.0).contains_rect(r),
                    "{d:?} {width}: {:?} at {r:?} outside {area:?}",
                    t.galley.text()
                );
                Some(t.galley.text().to_owned())
            }
            _ => None,
        };
        out.shapes.into_iter().filter_map(text).collect()
    }

    #[test]
    fn every_diagram_draws_its_labels() {
        let input = |name| [&[name][..], &PROFILES].concat();
        let rs422 = [
            &["RS422 A", "RS422 B", "Counter", "Internal trigger"][..],
            &["Example: trigger after 4 steps"],
            &PROFILES[..3],
        ];
        let start_stop = vec!["IN1 / CC2", START, "IN2 / CC3", "Sequencer stop"];
        let gate = vec!["IN1", "Gate function", "Sequencer start", "Sequencer stop"];
        for (d, labels) in [
            (Diagram::SequencerStartStopInput, start_stop),
            (Diagram::SequencerStartInput, vec!["IN1 / CC2", START]),
            (Diagram::SequencerGateInput, gate),
            (Diagram::TriggerCameraInput1, input("IN1")),
            (Diagram::TriggerCameraInput2, input("IN2")),
            (Diagram::TriggerCameraLink1, input("CC1")),
            (Diagram::TriggerRs422, rs422.concat()),
        ] {
            for (theme, ..) in theme::THEMES {
                for width in [400.0, 560.0, 900.0] {
                    let drawn = texts(theme, d, width);
                    for l in &labels {
                        assert!(drawn.iter().any(|t| t == l), "{d:?}: {l:?} in {drawn:?}");
                    }
                }
            }
        }
    }
}
