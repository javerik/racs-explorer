//! Draws the Markdown of chat answers ([`rx_data::markdown`]): headings, lists, task lists, quotes
//! and alerts, rules, links and tables. Code blocks are drawn by the caller, which adds its buttons.
//!
//! The theme has no bold font, so bold text is `strong()`: brighter, not thicker.

use egui::text::LayoutJob;
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontSelection, Layout, Margin, Rect,
    RichText, Sense, Shape, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, UiBuilder, WidgetText,
};
use rx_data::markdown::{Alert, Block, Item, Span, Table, Text};

use crate::{icons, theme};

/// Draws a code block: `(ui, lang, code)`.
pub type CodeUi<'a> = dyn FnMut(&mut Ui, &str, &str) + 'a;

/// Space around the text of a table cell.
const CELL_PAD: egui::Vec2 = vec2(8.0, 4.0);
/// A table column with more text than fits wraps, but not narrower than this, nor than its widest
/// word up to [`MAX_WORD`].
const MIN_COLUMN: f32 = 72.0;
/// Longer words (addresses, long names) may break.
const MAX_WORD: f32 = 220.0;

pub fn show(ui: &mut Ui, blocks: &[Block], code: &mut CodeUi) {
    blocks_ui(ui, blocks, 0, code);
}

/// `depth`: how deep in lists the blocks are.
fn blocks_ui(ui: &mut Ui, blocks: &[Block], depth: usize, code: &mut CodeUi) {
    for block in blocks {
        match block {
            Block::Paragraph(text) => text_ui(ui, text, None, false),
            Block::Heading { level, text } => {
                ui.add_space(if *level <= 2 { 6.0 } else { 2.0 });
                text_ui(ui, text, Some(heading_size(*level)), true);
            }
            Block::List { start, items } => list_ui(ui, *start, items, depth, code),
            Block::Quote { alert, blocks } => quote_ui(ui, *alert, blocks, depth, code),
            Block::Code { lang, code: text } => code(ui, lang, text),
            Block::Table(table) => table_ui(ui, table),
            Block::Rule => {
                ui.separator();
            }
        }
    }
}

fn heading_size(level: u8) -> f32 {
    match level {
        1 => 22.0,
        2 => 19.0,
        3 => 16.5,
        4 => 15.0,
        _ => 14.0,
    }
}

/// Text in the width of `ui`. `size`: font size of a heading; `strong`: all of it bold.
fn text_ui(ui: &mut Ui, text: &Text, size: Option<f32>, strong: bool) {
    if text.iter().all(|span| span.link.is_none()) {
        ui.label(job(ui, text, size, strong));
        return;
    }
    // Links are widgets of their own; the pieces wrap like one text.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for run in text.chunk_by(|a, b| a.link == b.link) {
            let piece = job(ui, run, size, strong);
            match &run[0].link {
                Some(url) => {
                    ui.add(egui::Hyperlink::from_label_and_url(piece, url));
                }
                None => {
                    ui.label(piece);
                }
            }
        }
    });
}

fn job(ui: &Ui, spans: &[Span], size: Option<f32>, strong: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    for span in spans {
        let mut text = RichText::new(&span.text);
        if span.bold || strong {
            text = text.strong();
        }
        if span.italic {
            text = text.italics();
        }
        if span.strike {
            text = text.strikethrough();
        }
        if span.code {
            text = text.code();
        }
        if let Some(size) = size {
            text = text.size(size);
        }
        if span.link.is_some() {
            text = text.color(ui.visuals().hyperlink_color);
        }
        text.append_to(&mut job, ui.style(), FontSelection::Default, Align::BOTTOM);
    }
    job
}

fn list_ui(ui: &mut Ui, start: Option<u64>, items: &[Item], depth: usize, code: &mut CodeUi) {
    let font = TextStyle::Body.resolve(ui.style());
    let line = ui.text_style_height(&TextStyle::Body);
    // Wide enough for the longest number, so that the texts line up.
    let marker_width = match start {
        Some(start) => {
            let last = format!("{}.", start + items.len().saturating_sub(1) as u64);
            let galley = WidgetText::from(last).into_galley(
                ui,
                Some(TextWrapMode::Extend),
                f32::INFINITY,
                TextStyle::Body,
            );
            galley.size().x + 6.0
        }
        None => 16.0,
    };
    for (n, item) in items.iter().enumerate() {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(4.0);
            let size = vec2(marker_width, line);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter();
            let color = ui.visuals().text_color();
            if let Some(done) = item.task {
                task_box(ui, rect, done);
            } else if let Some(start) = start {
                let number = format!("{}.", start + n as u64);
                let at = rect.right_center() - vec2(4.0, 0.0);
                painter.text(at, Align2::RIGHT_CENTER, number, font.clone(), color);
            } else {
                let at = rect.center() - vec2(2.0, 0.0);
                let _ = match depth {
                    0 => painter.circle_filled(at, 2.5, color),
                    1 => painter.circle_stroke(at, 2.5, Stroke::new(1.0, color)),
                    _ => {
                        let square = Rect::from_center_size(at, vec2(4.5, 4.5));
                        painter.rect_filled(square, 0, color)
                    }
                };
            }
            ui.vertical(|ui| blocks_ui(ui, &item.blocks, depth + 1, code));
        });
    }
}

/// The box of a task list item, not clickable: the answer is not a form.
fn task_box(ui: &Ui, rect: Rect, done: bool) {
    let pal = theme::of(ui);
    let rect = Rect::from_center_size(rect.center() - vec2(2.0, 0.0), vec2(13.0, 13.0));
    let painter = ui.painter();
    if !done {
        painter.rect_stroke(rect, 3, Stroke::new(1.0, pal.muted), StrokeKind::Inside);
        return;
    }
    painter.rect_filled(rect, 3, theme::of(ui).accent);
    let r = rect.shrink(3.0);
    let check = [
        pos2(r.left(), r.center().y),
        pos2(r.center().x - 1.0, r.bottom() - 1.0),
        pos2(r.right(), r.top() + 1.0),
    ];
    painter.add(Shape::line(check.into(), Stroke::new(1.6, Color32::WHITE)));
}

fn quote_ui(ui: &mut Ui, alert: Option<Alert>, blocks: &[Block], depth: usize, code: &mut CodeUi) {
    let pal = theme::of(ui);
    let bar = match alert {
        None => pal.border,
        Some(Alert::Note) => theme::of(ui).accent,
        Some(Alert::Tip) => theme::of(ui).success,
        Some(Alert::Important) => Color32::from_rgb(163, 113, 247),
        Some(Alert::Warning) => theme::of(ui).warn,
        Some(Alert::Caution) => theme::of(ui).danger,
    };
    let margin = Margin {
        left: 12,
        right: 0,
        top: 2,
        bottom: 2,
    };
    let frame = egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        match alert {
            Some(alert) => {
                let icon = match alert {
                    Alert::Warning | Alert::Caution => icons::WARNING,
                    _ => icons::INFO,
                };
                let title = format!("{icon}  {}", alert.title());
                ui.label(RichText::new(title).strong().color(bar));
            }
            None => ui.visuals_mut().override_text_color = Some(pal.muted),
        }
        blocks_ui(ui, blocks, depth, code);
    });
    let rect = frame.response.rect;
    let line = Rect::from_min_size(rect.min, vec2(3.0, rect.height()));
    ui.painter().rect_filled(line, 1.5, bar);
}

/// A grid with a header, lines and stripes. Columns with much text share the width of the panel
/// and wrap; if even that is too wide, the table scrolls sideways.
fn table_ui(ui: &mut Ui, table: &Table) {
    let columns = table.head.len();
    if columns == 0 {
        return;
    }
    let rows: Vec<(&[Text], bool)> = std::iter::once((table.head.as_slice(), true))
        .chain(table.rows.iter().map(|row| (row.as_slice(), false)))
        .collect();
    let width_of = |spans: &[Span], head: bool| {
        let text = WidgetText::from(job(ui, spans, None, head));
        let galley = text.into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Body,
        );
        galley.size().x.ceil() + 1.0 + 2.0 * CELL_PAD.x
    };
    let mut natural = vec![0.0_f32; columns];
    let mut min = vec![MIN_COLUMN; columns];
    for (cells, head) in &rows {
        for (c, cell) in cells.iter().enumerate().take(columns) {
            natural[c] = natural[c].max(width_of(cell, *head));
            for span in cell {
                for word in span.text.split_whitespace() {
                    let word = Span {
                        text: word.into(),
                        ..span.clone()
                    };
                    let width = width_of(&[word], *head).min(MAX_WORD);
                    min[c] = min[c].max(width);
                }
            }
        }
    }
    let widths = column_widths(&natural, ui.available_width(), &min);
    let total: f32 = widths.iter().sum();
    let pal = theme::of(ui);
    let stripe = ui.visuals().faint_bg_color;
    let scroll = egui::ScrollArea::horizontal()
        .id_salt(ui.auto_id_with("markdown_table"))
        .auto_shrink([true, true]);
    scroll.show(ui, |ui| {
        let origin = ui.cursor().min;
        let background = ui.painter().add(Shape::Noop);
        let mut y = origin.y;
        let mut lines = Vec::new();
        let mut fills = Vec::new();
        for (r, (cells, head)) in rows.iter().enumerate() {
            let mut x = origin.x;
            let mut height = 0.0_f32;
            for (c, width) in widths.iter().enumerate() {
                let cross = match table.align.get(c) {
                    Some(rx_data::markdown::Align::Center) => Align::Center,
                    Some(rx_data::markdown::Align::Right) => Align::Max,
                    _ => Align::Min,
                };
                let size = vec2(width - 2.0 * CELL_PAD.x, f32::INFINITY);
                let rect = Rect::from_min_size(pos2(x, y) + CELL_PAD, size);
                let builder = UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(cross));
                let mut cell = ui.new_child(builder);
                if let Some(text) = cells.get(c) {
                    text_ui(&mut cell, text, None, *head);
                }
                height = height.max(cell.min_rect().height());
                x += width;
            }
            let row =
                Rect::from_min_size(pos2(origin.x, y), vec2(total, height + 2.0 * CELL_PAD.y));
            let last = r + 1 == rows.len();
            let corners = CornerRadius {
                nw: if r == 0 { 4 } else { 0 },
                ne: if r == 0 { 4 } else { 0 },
                sw: if last { 4 } else { 0 },
                se: if last { 4 } else { 0 },
            };
            if r == 0 {
                fills.push(Shape::rect_filled(row, corners, pal.raised));
            } else if r % 2 == 0 {
                fills.push(Shape::rect_filled(row, corners, stripe.gamma_multiply(0.5)));
            }
            if r > 0 {
                let stroke = Stroke::new(1.0, pal.border);
                lines.push(Shape::hline(row.x_range(), row.top(), stroke));
            }
            y = row.bottom();
        }
        let outer = Rect::from_min_max(origin, pos2(origin.x + total, y));
        let mut x = origin.x;
        for width in &widths[..columns - 1] {
            x += width;
            let stroke = Stroke::new(1.0, pal.border);
            lines.push(Shape::vline(x, outer.y_range(), stroke));
        }
        let border = Stroke::new(1.0, pal.border);
        lines.push(Shape::rect_stroke(outer, 4, border, StrokeKind::Inside));
        fills.extend(lines);
        ui.painter().set(background, Shape::Vec(fills));
        ui.advance_cursor_after_rect(outer);
    });
}

/// Widths of table columns that want `natural` widths in `available`: narrow columns keep theirs,
/// the wide ones share the rest, but get at least their `min` (and then the table is wider).
fn column_widths(natural: &[f32], available: f32, min: &[f32]) -> Vec<f32> {
    if natural.iter().sum::<f32>() <= available {
        return natural.to_vec();
    }
    let min: Vec<f32> = natural.iter().zip(min).map(|(n, m)| n.min(*m)).collect();
    // Columns whose minimum is above the share of the others keep their minimum.
    let mut pinned = vec![false; natural.len()];
    loop {
        let rest = available
            - (0..min.len())
                .filter(|&c| pinned[c])
                .map(|c| min[c])
                .sum::<f32>();
        let free: Vec<f32> = (0..natural.len())
            .filter(|&c| !pinned[c])
            .map(|c| natural[c])
            .collect();
        let cap = share_cap(&free, rest).floor();
        let mut changed = false;
        for c in 0..natural.len() {
            if !pinned[c] && min[c] > cap {
                pinned[c] = true;
                changed = true;
            }
        }
        if !changed {
            let width = |c: usize| match pinned[c] {
                true => min[c],
                false => natural[c].min(cap.max(min[c])),
            };
            return (0..natural.len()).map(width).collect();
        }
    }
}

/// The largest width `cap` with which the columns, each `min(natural, cap)` wide, fill `available`.
fn share_cap(natural: &[f32], available: f32) -> f32 {
    let mut sorted = natural.to_vec();
    sorted.sort_by(f32::total_cmp);
    let mut rest = available.max(0.0);
    for (i, width) in sorted.iter().enumerate() {
        let share = rest / (sorted.len() - i) as f32;
        if *width > share {
            return share;
        }
        rest -= width;
    }
    f32::INFINITY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_share_the_width() {
        let min = [60.0; 3];
        assert_eq!(column_widths(&[50.0, 100.0], 300.0, &min), [50.0, 100.0]);
        assert_eq!(
            column_widths(&[50.0, 100.0, 300.0], 300.0, &min),
            [50.0, 100.0, 150.0]
        );
        assert_eq!(
            column_widths(&[400.0, 50.0, 300.0], 300.0, &min),
            [125.0, 50.0, 125.0]
        );
        // A long word keeps its column wide.
        assert_eq!(
            column_widths(&[400.0, 50.0, 300.0], 300.0, &[200.0, 60.0, 60.0]),
            [200.0, 50.0, 60.0]
        );
        // Too narrow even for the smallest: wider than the panel, the table scrolls.
        assert_eq!(
            column_widths(&[50.0, 100.0, 300.0], 100.0, &min),
            [50.0, 60.0, 60.0]
        );
    }

    /// Every kind of block is drawn, also while an answer arrives in pieces.
    #[test]
    fn draws_any_prefix() {
        let text = "# T\n> [!TIP]\n> q\n\n1. a\n   - [x] b\n\n| a | b |\n|:-|-:|\n| [x](https://x) | **y** |\n\n---\n```lua\nprint(1)\n```";
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, crate::actions::Theme::System);
        for (i, _) in text.char_indices() {
            let blocks = rx_data::markdown::parse_partial(&text[..i]);
            let mut codes = 0;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, &blocks, &mut |_, _, _| codes += 1);
            });
            out.textures_delta.clear();
            assert!(codes <= 1);
        }
    }
}
