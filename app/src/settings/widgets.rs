//! Building blocks of the settings pages: rows with a hairline above, switches, sections.

use egui::{Align, Color32, Layout, Response, RichText, Sense, Stroke, Ui, UiBuilder, Vec2};

use crate::{icons, theme};

/// Least height of a row.
pub const ROW: f32 = 46.0;
/// The pages are no wider than this and centred.
const PAGE: f32 = 960.0;

/// Draws centred in the available width.
pub fn centered<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let mut rect = ui.available_rect_before_wrap();
    let margin = ((rect.width() - PAGE) / 2.0).max(0.0);
    rect = rect.shrink2(Vec2::new(margin, 0.0));
    let builder = UiBuilder::new().max_rect(rect);
    ui.scope_builder(builder, |ui| {
        ui.set_width(rect.width());
        add(ui)
    })
    .inner
}

/// Title of a page with a line below it and a button at the right. True if that was clicked.
pub fn head(ui: &mut Ui, title: &str, text: &str, button: Option<String>) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(button) = button {
                clicked = ui.add(egui::Button::new(button).min_size(tall())).clicked();
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(title).size(24.0).strong()).truncate());
                if !text.is_empty() {
                    ui.label(RichText::new(text).color(theme::of(ui).muted));
                }
            });
        });
    });
    ui.add_space(16.0);
    clicked
}

pub fn restore_defaults() -> Option<String> {
    let icon = icons::ARROW_COUNTER_CLOCKWISE;
    Some(format!("{icon}  Restore defaults"))
}

/// Size of buttons that are not in a toolbar.
pub fn tall() -> Vec2 {
    Vec2::new(0.0, 34.0)
}

/// Heading of a group of rows.
pub fn group(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).size(16.0).strong());
    ui.add_space(6.0);
}

/// Hairline over the whole width.
pub fn line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    let stroke = Stroke::new(1.0, theme::of(ui).border);
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
}

/// Two columns, or one below the other when it gets tight. `add` draws the left one (`true`)
/// first, then the right one.
pub fn columns(ui: &mut Ui, mut add: impl FnMut(&mut Ui, bool)) {
    if ui.available_width() < 700.0 {
        ui.push_id("left", |ui| add(ui, true));
        ui.add_space(20.0);
        ui.push_id("right", |ui| add(ui, false));
        return;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 48.0;
        ui.columns(2, |columns| {
            for (ui, left) in columns.iter_mut().zip([true, false]) {
                ui.spacing_mut().item_spacing.x = 8.0;
                add(ui, left);
            }
        });
    });
}

/// Title and explanation at the left, the controls at the right.
pub fn section(ui: &mut Ui, title: &str, text: &str, add: impl FnOnce(&mut Ui)) {
    const LEFT: f32 = 280.0;
    line(ui);
    ui.add_space(18.0);
    let titles = |ui: &mut Ui| {
        ui.label(RichText::new(title).size(16.0).strong());
        if !text.is_empty() {
            ui.label(RichText::new(text).color(theme::of(ui).muted));
        }
    };
    ui.push_id(title, |ui| {
        if ui.available_width() < 640.0 {
            titles(ui);
            ui.add_space(8.0);
            add(ui);
            return;
        }
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(LEFT);
                titles(ui);
            });
            ui.add_space(32.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                add(ui);
            });
        });
    });
    ui.add_space(18.0);
}

/// A label with a smaller explanation below it.
fn texts(ui: &Ui, label: &str, text: &str) -> egui::text::LayoutJob {
    let p = theme::of(ui);
    let format = |size, color| egui::TextFormat::simple(egui::FontId::proportional(size), color);
    let mut job = egui::text::LayoutJob::default();
    let enabled = ui.is_enabled();
    job.append(
        label,
        0.0,
        format(14.0, if enabled { p.text } else { p.muted }),
    );
    if !text.is_empty() {
        job.append(&format!("\n{text}"), 0.0, format(12.5, p.muted));
    }
    job
}

/// A label at the left, its control at the right. The label gets `sense`.
fn row_with<R>(
    ui: &mut Ui,
    (label, text): (&str, &str),
    sense: Sense,
    control: impl FnOnce(&mut Ui) -> R,
) -> (Response, R) {
    line(ui);
    let size = Vec2::new(ui.available_width(), ROW);
    let layout = Layout::right_to_left(Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.set_min_height(ROW);
        let inner = control(ui);
        let label = ui
            .with_layout(Layout::left_to_right(Align::Center), |ui| {
                let label = egui::Label::new(texts(ui, label, text));
                ui.add(label.wrap().selectable(false).sense(sense))
            })
            .inner;
        (label, inner)
    })
    .inner
}

pub fn row<R>(ui: &mut Ui, label: &str, text: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
    row_with(ui, (label, text), Sense::hover(), control).1
}

/// A row with a switch; a click on the label counts too. True if it was changed.
pub fn switch_row(ui: &mut Ui, on: &mut bool, label: &str, text: &str) -> bool {
    let texts = (label, text);
    let (name, switch) = row_with(ui, texts, Sense::click(), |ui| switch(ui, on, label));
    if name.clicked() {
        *on = !*on;
    }
    name.clicked() || switch.changed()
}

pub fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(38.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, enabled, *on, label));
    let at = ui.ctx().animate_bool_responsive(response.id, *on);
    let off = theme::of(ui).muted.gamma_multiply(0.7);
    let track = off.lerp_to_gamma(theme::of(ui).fill, at);
    let painter = ui.painter();
    painter.rect_filled(rect, 11.0, track);
    let knob = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, at);
    painter.circle_filled(egui::pos2(knob, rect.center().y), 7.5, Color32::WHITE);
    if response.has_focus() {
        let stroke = Stroke::new(2.0, theme::of(ui).focus);
        painter.rect_stroke(rect.expand(2.0), 13.0, stroke, egui::StrokeKind::Outside);
    }
    response
}

/// A colour to choose.
pub fn swatch(ui: &mut Ui, [r, g, b]: [u8; 3], on: bool, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, on, name));
    let (painter, at) = (ui.painter(), rect.center());
    painter.circle_filled(at, 9.0, Color32::from_rgb(r, g, b));
    if on || response.hovered() || response.has_focus() {
        let p = theme::of(ui);
        let color = if on { p.text } else { p.muted };
        painter.circle_stroke(at, 12.0, Stroke::new(2.0, color));
    }
    response.on_hover_text(name)
}

/// A number with its unit.
pub fn number(ui: &mut Ui, value: egui::DragValue<'_>, unit: &str) {
    ui.horizontal(|ui| {
        ui.add_sized([96.0, 30.0], value);
        ui.label(RichText::new(unit).color(theme::of(ui).muted));
    });
}
