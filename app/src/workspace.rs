//! Central area: the image in its fixed place and the analysis views in one shared area
//! (ADR 0005). The layout itself is [`rx_data::plot_area`]; this draws it and handles the mouse:
//! drag a tab within the views to rearrange, drop it anywhere else for its own window.

use egui::{
    Align, CornerRadius, CursorIcon, Id, Key, LayerId, Layout, Margin, Order, PointerButton, Pos2,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use rx_data::plot_area::{Drop, PlotArea, Rect, Side, Target};

use crate::scripting::stock::Hidden;
use crate::{icons, theme};

const HEADER_H: f32 = 34.0;
const WINDOW_SIZE: Vec2 = Vec2::new(460.0, 320.0);
const MIN_WINDOW: Vec2 = Vec2::new(260.0, 180.0);
/// How long a new view keeps its highlighted border.
const FLASH_SECS: f64 = 1.4;

/// What the workspace shows.
pub trait Panes {
    fn image(&mut self, ui: &mut Ui);
    fn view(&mut self, ui: &mut Ui, id: u32);
    fn title(&self, id: u32) -> String;
    /// Context menu of a view's header; nothing by default.
    fn context(&mut self, _ui: &mut Ui, _id: u32) {}
}

struct Drag {
    id: u32,
    /// Pointer offset inside the window being moved; `None` for a docked view.
    grip: Option<Vec2>,
}

#[derive(Default)]
pub struct Workspace {
    pub plots: PlotArea,
    drag: Option<Drag>,
    flash: Option<(u32, f64)>,
    /// Space of the last frame (decides how many views fit side by side).
    area: Rect,
    /// Stock parts scripts hid (#31), set by the app.
    pub hidden: Hidden,
    /// View whose settings the user asked for, taken by the app.
    pub settings: Option<u32>,
}

/// Requests from a pane header, applied after drawing.
enum Op {
    Activate(u32),
    Drag(u32, Option<Vec2>),
    PopOut(u32),
    Dock(u32),
    Settings(u32),
    Close(u32),
}

fn to_egui(r: Rect) -> egui::Rect {
    egui::Rect::from_min_size(Pos2::new(r.x, r.y), Vec2::new(r.w, r.h))
}

fn from_egui(r: egui::Rect) -> Rect {
    Rect::new(r.min.x, r.min.y, r.width(), r.height())
}

impl Workspace {
    pub fn new(plots: PlotArea) -> Self {
        Self {
            plots,
            ..Default::default()
        }
    }

    /// Shows a new view next to the others and highlights it for a moment.
    pub fn open(&mut self, ctx: &egui::Context, id: u32) {
        self.plots.add(id, self.area);
        self.highlight(ctx, id);
    }

    pub fn highlight(&mut self, ctx: &egui::Context, id: u32) {
        self.plots.activate(id);
        self.flash = Some((id, ctx.input(|i| i.time) + FLASH_SECS));
    }

    pub fn set_side(&mut self, side: Side) {
        self.plots.set_side(side, self.area);
    }

    /// Draws everything into the remaining space; returns the views the user closed.
    pub fn show(&mut self, ui: &mut Ui, panes: &mut dyn Panes) -> Vec<u32> {
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        self.area = from_egui(area);
        let g = self.plots.geometry(self.area);
        let now = ui.input(|i| i.time);
        if self.flash.is_some_and(|f| f.1 <= now) {
            self.flash = None;
        } else if let Some(f) = self.flash {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(f.1 - now));
        }

        self.image(ui, to_egui(g.image), panes);
        let mut ops = Vec::new();
        for (slot, rect) in self.plots.slots.iter().zip(&g.slots) {
            self.pane(ui, to_egui(*rect), slot.active, &slot.tabs, panes, &mut ops);
        }
        if let Some(r) = g.splitter {
            let id = ui.scope_id().with("splitter");
            if let Some(p) = handle(ui, to_egui(r), id, self.plots.side() == Side::Beside) {
                self.plots.resize((p.x, p.y), self.area);
            }
        }
        for (i, r) in g.gaps.iter().enumerate() {
            let id = ui.scope_id().with(("slot_gap", i));
            if let Some(p) = handle(ui, to_egui(*r), id, self.plots.side() == Side::Below) {
                self.plots.resize_slots(i, (p.x, p.y), &g);
            }
        }
        self.windows(ui, area, panes, &mut ops);
        self.dragging(ui.ctx(), area, panes);

        let mut closed = Vec::new();
        for op in ops {
            match op {
                Op::Activate(id) => self.plots.activate(id),
                Op::Drag(id, grip) => self.drag = Some(Drag { id, grip }),
                Op::PopOut(id) => {
                    let n = self.plots.windows.len() as f32 * 28.0;
                    let min = to_egui(g.image).min + Vec2::splat(48.0 + n);
                    let r = egui::Rect::from_min_size(min, WINDOW_SIZE);
                    self.plots.float(id, from_egui(r));
                }
                Op::Dock(id) => self.plots.add(id, self.area),
                Op::Settings(id) => self.settings = Some(id),
                Op::Close(id) => {
                    self.plots.remove(id);
                    closed.push(id);
                }
            }
        }
        closed
    }

    fn image(&self, ui: &mut Ui, rect: egui::Rect, panes: &mut dyn Panes) {
        let p = theme::of(ui);
        ui.painter().rect(
            rect,
            p.round(10),
            p.pane,
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
        let mut child = body(ui, rect.shrink(8.0), Id::unique("workspace_image"));
        panes.image(&mut child);
    }

    fn windows(&mut self, ui: &mut Ui, area: egui::Rect, panes: &mut dyn Panes, ops: &mut Vec<Op>) {
        let mut windows = std::mem::take(&mut self.plots.windows);
        for w in &mut windows {
            let mut r = to_egui(w.rect);
            // Keep the header reachable after the main window got smaller.
            r = r.translate(Vec2::new(
                (r.min
                    .x
                    .clamp(area.left(), (area.right() - 120.0).max(area.left())))
                    - r.min.x,
                (r.min
                    .y
                    .clamp(area.top(), (area.bottom() - HEADER_H).max(area.top())))
                    - r.min.y,
            ));
            egui::Area::new(Id::unique(("plot_window", w.id)))
                .fixed_pos(r.min)
                .constrain(false)
                .fade_in(false)
                .show(ui.ctx(), |ui| {
                    ui.set_clip_rect(ui.ctx().content_rect());
                    ui.allocate_rect(r, Sense::click_and_drag());
                    let shadow = ui.visuals().window_shadow;
                    ui.painter()
                        .add(shadow.as_shape(r, theme::of(ui).round(10)));
                    self.pane(ui, r, w.id, &[], panes, ops);
                    // Corner grip, on top of the view.
                    let corner = egui::Rect::from_min_max(r.max - Vec2::splat(16.0), r.max);
                    let resp = ui
                        .interact(corner, ui.scope_id().with("grip"), Sense::drag())
                        .on_hover_and_drag_cursor(CursorIcon::ResizeNwSe);
                    let c = theme::of(ui).muted;
                    for d in [5.0, 9.0] {
                        ui.painter().line_segment(
                            [r.max - Vec2::new(d, 4.0), r.max - Vec2::new(4.0, d)],
                            Stroke::new(1.5, c),
                        );
                    }
                    if let (true, Some(p)) = (resp.dragged(), resp.interact_pointer_pos()) {
                        r.max = p.max(r.min + MIN_WINDOW);
                    }
                });
            w.rect = from_egui(r);
        }
        self.plots.windows = windows;
    }

    /// One pane: header with tabs and buttons, the active view below. `tabs` is empty for a
    /// view in its own window.
    fn pane(
        &self,
        ui: &mut Ui,
        rect: egui::Rect,
        active: u32,
        tabs: &[u32],
        panes: &mut dyn Panes,
        ops: &mut Vec<Op>,
    ) {
        let p = theme::of(ui);
        let floating = tabs.is_empty();
        let own = [active];
        let tabs = if floating { &own[..] } else { tabs };
        let flash = self.flash.is_some_and(|f| f.0 == active);
        let headers = self.hidden.shown("views.headers");
        let height = if headers { HEADER_H } else { 0.0 };
        let header = egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), height));
        let r = p.round(10);
        ui.painter()
            .rect_filled(rect, r, if floating { p.surface } else { p.pane });
        if headers {
            self.header(ui, header, active, tabs, floating, panes, ops);
        }

        let inner = egui::Rect::from_min_max(header.left_bottom(), rect.max).shrink(8.0);
        // The same id wherever the view is, so it keeps its state when it moves.
        let mut child = body(ui, inner, Id::unique(("plot_view", active)));
        panes.view(&mut child, active);

        let line = match (flash, floating) {
            (true, _) => Stroke::new(2.0, theme::of(ui).accent),
            (_, true) => Stroke::new(1.0, p.muted),
            _ => Stroke::new(1.0, p.border),
        };
        ui.painter().rect_stroke(rect, r, line, StrokeKind::Inside);
    }

    /// The header of a pane: tabs (or the title), pop-out / dock and close.
    #[allow(clippy::too_many_arguments)]
    fn header(
        &self,
        ui: &mut Ui,
        header: egui::Rect,
        active: u32,
        tabs: &[u32],
        floating: bool,
        panes: &mut dyn Panes,
        ops: &mut Vec<Op>,
    ) {
        let p = theme::of(ui);
        let r = p.round(10);
        ui.painter()
            .rect_filled(header, CornerRadius { sw: 0, se: 0, ..r }, p.surface);
        ui.painter().hline(
            header.x_range(),
            header.bottom(),
            Stroke::new(1.0, p.border),
        );

        let grip = |resp: &egui::Response| {
            let at = resp.ctx.input(|i| i.pointer.press_origin());
            floating.then(|| at.map_or(Vec2::splat(12.0), |at| at - header.min))
        };
        let bar = ui.interact(
            header,
            Id::unique(("pane_header", active)),
            Sense::click_and_drag(),
        );
        if bar.drag_started_by(PointerButton::Primary) {
            ops.push(Op::Drag(active, grip(&bar)));
        }
        bar.context_menu(|ui| panes.context(ui, active));

        let mut head = ui.new_child(
            UiBuilder::new()
                .max_rect(header.shrink2(Vec2::new(5.0, 3.0)))
                .id_salt(("pane_head", active))
                .layout(Layout::right_to_left(Align::Center)),
        );
        head.set_clip_rect(header.intersect(ui.clip_rect()));
        head.spacing_mut().item_spacing.x = 2.0;
        head.spacing_mut().button_padding = Vec2::new(6.0, 4.0);
        let title = panes.title(active);
        if self.hidden.shown("views.close")
            && theme::tool_button(&mut head, icons::X, "", &format!("Close {title}")).clicked()
        {
            ops.push(Op::Close(active));
        }
        let (icon, tip) = if floating {
            (icons::ARROW_SQUARE_IN, "Put back with the other views")
        } else {
            (icons::ARROW_SQUARE_OUT, "Open in its own window")
        };
        if self.hidden.shown("views.pop_out")
            && theme::tool_button(&mut head, icon, "", tip).clicked()
        {
            ops.push(if floating {
                Op::Dock(active)
            } else {
                Op::PopOut(active)
            });
        }
        // Only the icon next to several tabs or in a small view.
        let text = if tabs.len() > 1 || header.width() < 360.0 {
            ""
        } else {
            "Settings"
        };
        let tip = format!("Settings of {title}");
        if self.hidden.shown("views.settings")
            && theme::tool_button(&mut head, icons::SLIDERS_HORIZONTAL, text, &tip).clicked()
        {
            ops.push(Op::Settings(active));
        }
        head.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let max = (ui.available_width() / tabs.len() as f32 - 2.0).max(30.0);
            for &id in tabs {
                let resp = tab(ui, id, &panes.title(id), id == active, tabs.len() > 1, max);
                if resp.drag_started_by(PointerButton::Primary) {
                    ops.push(Op::Drag(id, grip(&resp)));
                } else if resp.clicked() {
                    ops.push(Op::Activate(id));
                }
            }
        });
    }

    /// Moves the dragged view, shows where it would go and drops it on release.
    fn dragging(&mut self, ctx: &egui::Context, area: egui::Rect, panes: &dyn Panes) {
        let Some(Drag { id, grip }) = self.drag else {
            return;
        };
        let (pos, down, esc) = ctx.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_down(),
                i.key_pressed(Key::Escape),
            )
        });
        let Some(pos) = pos.filter(|_| !esc && self.plots.contains(id)) else {
            self.drag = None;
            return;
        };
        ctx.set_cursor_icon(CursorIcon::Grabbing);
        let mut window = egui::Rect::from_min_size(pos - Vec2::new(60.0, 16.0), WINDOW_SIZE);
        if let Some(grip) = grip {
            if let Some(w) = self.plots.windows.iter_mut().find(|w| w.id == id) {
                window = to_egui(w.rect);
                window = window.translate(pos - grip - window.min);
                w.rect = from_egui(window);
            }
        }
        let drop = self.plots.hit(id, (pos.x, pos.y), self.area);
        if !down {
            self.drag = None;
            if !(grip.is_some() && drop.target == Target::Window) {
                self.plots.apply(id, drop.target, from_egui(window));
            }
            ctx.request_repaint();
            return;
        }
        // A moved window shows itself; everything else gets one preview.
        if grip.is_some() && drop.target == Target::Window {
            return;
        }
        let p = theme::of_ctx(ctx);
        let rect = drop.preview.map_or(window.intersect(area), to_egui);
        let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("drop_preview")));
        painter.rect(
            rect,
            p.round(10),
            p.fill.gamma_multiply(0.3),
            Stroke::new(2.0, p.focus),
            StrokeKind::Inside,
        );
        let text = describe(&drop, self.plots.side(), panes);
        let font = egui::TextStyle::Button.resolve(&ctx.global_style());
        let galley = painter.layout_no_wrap(text, font, egui::Color32::WHITE);
        let label = egui::Rect::from_center_size(rect.center(), galley.size());
        painter.rect_filled(label.expand2(Vec2::new(12.0, 6.0)), p.round(8), p.fill);
        painter.galley(label.min, galley, egui::Color32::WHITE);
    }
}

fn describe(d: &Drop, side: Side, panes: &dyn Panes) -> String {
    let near = d.near.map(|(id, after)| (panes.title(id), after));
    match (d.target, near) {
        (Target::Window, _) => "Own window".into(),
        (Target::Stay, _) => "Stays here".into(),
        (Target::Tab(_), Some((t, _))) => format!("As a tab with {t}"),
        (_, Some((t, _))) if side == Side::Below => format!("Next to {t}"),
        (_, Some((t, true))) => format!("Below {t}"),
        (_, Some((t, false))) => format!("Above {t}"),
        (_, None) if side == Side::Below => "Below the image".into(),
        (_, None) => "Beside the image".into(),
    }
}

/// Child `Ui` clipped to `rect` with an id independent of its place.
fn body(ui: &mut Ui, rect: egui::Rect, id: Id) -> Ui {
    let rect = egui::Rect::from_min_size(rect.min, rect.size().max(Vec2::splat(1.0)));
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .scope_id(id)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(rect.expand(2.0).intersect(ui.clip_rect()));
    child
}

/// Resize handle; returns the pointer while dragged.
fn handle(ui: &Ui, rect: egui::Rect, id: Id, vertical: bool) -> Option<Pos2> {
    let cursor = if vertical {
        CursorIcon::ResizeHorizontal
    } else {
        CursorIcon::ResizeVertical
    };
    let r = ui
        .interact(rect, id, Sense::drag())
        .on_hover_and_drag_cursor(cursor);
    let color = if r.hovered() || r.dragged() {
        theme::of(ui).accent
    } else {
        theme::of(ui).border
    };
    let size = if vertical {
        Vec2::new(3.0, 36.0)
    } else {
        Vec2::new(36.0, 3.0)
    };
    ui.painter().rect_filled(
        egui::Rect::from_center_size(rect.center(), size),
        CornerRadius::same(2),
        color,
    );
    r.dragged().then(|| r.interact_pointer_pos()).flatten()
}

/// Tab: number chip in the colour of the view's shape in the image, then the title.
fn tab(ui: &mut Ui, id: u32, title: &str, on: bool, several: bool, max: f32) -> egui::Response {
    const CHIP: f32 = 18.0;
    let p = theme::of(ui);
    let pad = Margin::symmetric(5, 0);
    let color = if on { p.text } else { p.muted };
    let text = egui::WidgetText::from(egui::RichText::new(title).color(color));
    let fixed = CHIP + 7.0 + pad.sum().x + 3.0;
    let galley = text.into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (max - fixed).max(0.0),
        egui::TextStyle::Button,
    );
    let size = Vec2::new((galley.size().x + fixed).min(max), 28.0);
    let (_, rect) = ui.allocate_space(size);
    let resp = ui.interact(rect, Id::unique(("plot_tab", id)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, title));
    let fill = if several && on {
        p.raised
    } else if resp.hovered() {
        p.raised.gamma_multiply(0.6)
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, p.round(7), fill);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            p.round(7),
            Stroke::new(2.0, theme::of(ui).focus),
            StrokeKind::Inside,
        );
    }
    let chip = egui::Rect::from_min_size(
        Pos2::new(rect.left() + 5.0, rect.center().y - CHIP / 2.0),
        Vec2::splat(CHIP),
    );
    theme::view_chip(ui.painter(), chip, id);
    let at = Pos2::new(chip.right() + 7.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    resp.on_hover_text("Drag to move: within the views to rearrange, elsewhere for its own window")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records where everything was drawn.
    #[derive(Default)]
    struct Fake {
        image: Option<egui::Rect>,
        views: Vec<(u32, egui::Rect)>,
    }

    impl Panes for Fake {
        fn image(&mut self, ui: &mut Ui) {
            self.image = Some(ui.max_rect());
        }
        fn view(&mut self, ui: &mut Ui, id: u32) {
            self.views.push((id, ui.max_rect()));
        }
        fn title(&self, id: u32) -> String {
            format!("View {id}")
        }
    }

    struct Rig {
        ctx: egui::Context,
        ws: Workspace,
        out: Fake,
        closed: Vec<u32>,
        t: f64,
    }

    impl Rig {
        fn new(views: u32) -> Self {
            let mut r = Self {
                ctx: egui::Context::default(),
                ws: Workspace::default(),
                out: Fake::default(),
                closed: Vec::new(),
                t: 0.0,
            };
            theme::install(&r.ctx, crate::actions::Theme::System);
            r.frame(vec![]);
            for id in 1..=views {
                r.ws.open(&r.ctx.clone(), id);
            }
            r.frame(vec![]);
            r.frame(vec![]);
            r
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.t += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(1100.0, 800.0),
                )),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            self.out = Fake::default();
            let (ws, out, closed) = (&mut self.ws, &mut self.out, &mut self.closed);
            let mut o = self.ctx.run_ui(input, |ui| closed.extend(ws.show(ui, out)));
            o.textures_delta.clear();
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.button(from, true);
            for i in 1..=8 {
                let p = from + (to - from) * (i as f32 / 8.0);
                self.frame(vec![egui::Event::PointerMoved(p)]);
            }
            self.button(to, false);
            self.frame(vec![]);
        }

        fn view(&self, id: u32) -> egui::Rect {
            self.out.views.iter().find(|v| v.0 == id).unwrap().1
        }

        /// On the tab of the only or first view of a pane.
        fn tab(&self, id: u32) -> Pos2 {
            self.view(id).min + Vec2::new(20.0, -8.0 - HEADER_H / 2.0)
        }
    }

    #[test]
    fn image_is_always_visible() {
        for n in 0..6 {
            let r = Rig::new(n);
            let img = r.out.image.unwrap();
            assert!(img.height() > 300.0);
            assert!(r.out.views.iter().all(|v| !v.1.intersects(img)));
        }
    }

    #[test]
    fn drag_out_and_back() {
        let mut r = Rig::new(1);
        let image = r.out.image.unwrap();
        r.drag(r.tab(1), image.center());
        assert_eq!(r.ws.plots.windows.len(), 1, "dropped on the image: window");
        assert!(r.ws.plots.slots.is_empty());
        // Moving the window keeps it a window.
        let before = r.view(1);
        r.drag(r.tab(1), r.tab(1) - Vec2::new(100.0, 50.0));
        let moved = before.min - r.view(1).min;
        assert!((moved - Vec2::new(100.0, 50.0)).length() < 2.0, "{moved:?}");
        r.drag(r.tab(1), Pos2::new(550.0, 760.0));
        assert!(r.ws.plots.windows.is_empty());
        assert_eq!(r.ws.plots.slots.len(), 1);
    }

    #[test]
    fn drag_onto_another_view_makes_tabs() {
        let mut r = Rig::new(2);
        assert_eq!(r.ws.plots.slots.len(), 2);
        r.drag(r.tab(2), r.view(1).center());
        assert_eq!(r.ws.plots.slots.len(), 1);
        assert_eq!(r.ws.plots.slots[0].tabs, [1, 2]);
        // A click (no drag) selects the tab.
        let p = r.tab(2);
        r.frame(vec![egui::Event::PointerMoved(p)]);
        r.button(p, true);
        r.button(p, false);
        r.frame(vec![]);
        assert_eq!(r.ws.plots.slots[0].active, 1);
    }

    #[test]
    fn escape_cancels_a_drag() {
        let mut r = Rig::new(1);
        let (from, to) = (r.tab(1), r.out.image.unwrap().center());
        r.frame(vec![egui::Event::PointerMoved(from)]);
        r.button(from, true);
        r.frame(vec![egui::Event::PointerMoved(to)]);
        r.frame(vec![egui::Event::PointerMoved(to)]);
        assert!(r.ws.drag.is_some());
        r.frame(vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        r.button(to, false);
        assert_eq!(r.ws.plots.slots.len(), 1);
    }

    #[test]
    fn close_button_reports_the_view() {
        let mut r = Rig::new(1);
        let v = r.view(1);
        let x = Pos2::new(v.right() - 6.0, v.top() - 8.0 - HEADER_H / 2.0);
        r.frame(vec![egui::Event::PointerMoved(x)]);
        r.button(x, true);
        r.button(x, false);
        assert_eq!(r.closed, [1]);
        assert!(!r.ws.plots.contains(1));
    }
}
