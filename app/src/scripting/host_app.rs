//! Host side of `rx.app`, `rx.view` and `rx.image` (#11).
//!
//! Every operation runs an [`AppAction`] through [`ExplorerApp::dispatch`] or reads the live
//! [`AppState`](crate::app::AppState). Script shapes live in [`State`] so that view operations can
//! refer to them by id.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use rx_script::{ApiModule, HostRequest, HostValue};
use serde_json::Value as Json;

use crate::actions::{AppAction, Panel};
use crate::app::ExplorerApp;
use crate::image_view::ScaleMode;
use crate::lineplot::ExportKind;
use crate::shapes::{Shape, ShapeKind};
use crate::views::ViewKind;
use crate::wizard::WizardKind;

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![
        Arc::new(rx_script::api::view::ImageApi),
        Arc::new(rx_script::api::view::ViewApi),
        Arc::new(rx_script::api::view::AppApi),
    ]
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    shapes: ShapeStore,
    /// Image overlays of scripts (#33).
    pub overlays: super::overlays::State,
}

#[derive(Default)]
struct ShapeStore {
    map: BTreeMap<u32, Shape>,
    next_id: u32,
}

impl ShapeStore {
    fn add(&mut self, shape: Shape) -> u32 {
        self.next_id = self.next_id.saturating_add(1).max(1);
        let id = self.next_id;
        self.map.insert(id, shape);
        id
    }

    fn get(&self, id: u32) -> Option<Shape> {
        self.map.get(&id).copied()
    }

    fn remove(&mut self, id: u32) -> Option<Shape> {
        self.map.remove(&id)
    }

    fn move_to(&mut self, id: u32, shape: Shape) -> bool {
        match self.map.get_mut(&id) {
            Some(slot) => {
                *slot = shape;
                true
            }
            None => false,
        }
    }
}

/// Answers a request of this namespace (now, or later from [`tick`]).
pub fn handle(app: &mut ExplorerApp, ctx: &egui::Context, req: HostRequest) {
    if req.ns == "image" && req.op.starts_with("overlay") {
        return super::overlays::handle(app, req);
    }
    if req.ns == "app" && req.op == "screenshot" {
        screenshot(ctx, req);
        return;
    }
    if req.ns == "app" && req.op == "fullscreen" {
        return super::stock_central::fullscreen(app, req);
    }
    let result = match req.ns.as_str() {
        "image" => image(app, ctx, &req.op, req.args.as_slice()),
        "view" => view(app, ctx, &req.op, req.args.as_slice()),
        "app" => app_op(app, ctx, &req.op, req.args.as_slice()),
        _ => None,
    };
    match result {
        None => req.unsupported(),
        Some(Ok(value)) => req.reply.ok(vec![value]),
        Some(Err(error)) => req.reply.fail(error),
    }
}

/// Once per frame.
pub fn tick(app: &mut ExplorerApp, _ctx: &egui::Context) {
    super::overlays::tick(app);
}

fn image(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    op: &str,
    args: &[HostValue],
) -> Option<Result<HostValue, String>> {
    Some(match (op, args) {
        ("set_palette", [HostValue::Str(name)]) => set_palette(app, ctx, name),
        ("palettes", []) => Ok(palettes()),
        ("set_scale", [HostValue::Str(mode)]) => match scale_mode(mode) {
            Ok(mode) => dispatch(app, ctx, AppAction::SetScale { mode }),
            Err(error) => Err(error),
        },
        ("zoom", [HostValue::Int(zoom)]) => {
            dispatch(app, ctx, AppAction::SetZoom { zoom: *zoom as f32 })
        }
        ("zoom", [HostValue::Float(zoom)]) => {
            dispatch(app, ctx, AppAction::SetZoom { zoom: *zoom as f32 })
        }
        ("fit", []) => dispatch(
            app,
            ctx,
            AppAction::SetScale {
                mode: ScaleMode::Fit,
            },
        ),
        ("set_data_view", [part]) => set_data_view(app, ctx, part),
        ("set_range", [HostValue::Int(lo), HostValue::Int(hi)]) => dispatch(
            app,
            ctx,
            AppAction::SetRange {
                mode: rx_data::range::RangeMode::Manual,
                window: Some((*lo, *hi)),
            },
        ),
        ("auto_range", []) => dispatch(
            app,
            ctx,
            AppAction::SetRange {
                mode: rx_data::range::RangeMode::Auto,
                window: None,
            },
        ),
        ("readout", [HostValue::Int(x), HostValue::Int(y)]) => readout(app, *x, *y),
        (
            "add_line",
            [HostValue::Int(x0), HostValue::Int(y0), HostValue::Int(x1), HostValue::Int(y1)],
        ) => {
            let id = app.scripting.app.shapes.add(Shape::new(
                ShapeKind::Line,
                [*x0 as i32, *y0 as i32],
                [*x1 as i32, *y1 as i32],
            ));
            Ok(HostValue::Int(i64::from(id)))
        }
        (
            "add_area",
            [HostValue::Int(x), HostValue::Int(y), HostValue::Int(w), HostValue::Int(h)],
        ) => {
            if *w <= 0 || *h <= 0 {
                return Some(Err("the width and height must be positive".into()));
            }
            let id = app.scripting.app.shapes.add(Shape::new(
                ShapeKind::Rect,
                [*x as i32, *y as i32],
                [(*x + *w - 1) as i32, (*y + *h - 1) as i32],
            ));
            Ok(HostValue::Int(i64::from(id)))
        }
        ("shapes", []) => Ok(HostValue::List(
            app.scripting
                .app
                .shapes
                .map
                .iter()
                .map(|(id, shape)| shape_entry(*id, *shape))
                .collect(),
        )),
        ("remove", [HostValue::Int(id)]) => remove_shape(app, ctx, *id),
        ("move", [HostValue::Int(id), HostValue::Map(target)]) => move_shape(app, ctx, *id, target),
        _ => return None,
    })
}

fn view(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    op: &str,
    args: &[HostValue],
) -> Option<Result<HostValue, String>> {
    Some(match (op, args) {
        ("open", [HostValue::Str(kind), settings]) => open_view(app, ctx, kind, settings),
        ("close", [HostValue::Int(id)]) => {
            dispatch(app, ctx, AppAction::CloseView { view: *id as u32 })
        }
        ("list", []) => Ok(list_views(app)),
        ("settings", [HostValue::Int(id)]) => view_settings(app, *id as u32),
        ("set", [HostValue::Int(id), settings]) => set_view_settings(app, *id as u32, settings),
        ("export", [HostValue::Int(id), HostValue::Str(path), HostValue::Str(format)]) => {
            export_view(app, ctx, *id as u32, path, format)
        }
        ("set_aoi", [HostValue::Int(id)]) => set_aoi(app, ctx, *id as u32),
        ("reset_aoi", []) => dispatch(app, ctx, AppAction::ResetAoi),
        ("wizard", [HostValue::Str(kind)]) => match wizard_kind(kind) {
            Ok(wizard) => dispatch(app, ctx, AppAction::OpenWizard { wizard }),
            Err(error) => Err(error),
        },
        _ => return None,
    })
}

fn app_op(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    op: &str,
    args: &[HostValue],
) -> Option<Result<HostValue, String>> {
    Some(match (op, args) {
        ("show", [HostValue::Str(name), HostValue::Bool(show)]) => match panel(name) {
            Ok(panel) => dispatch(app, ctx, AppAction::ShowPanel { panel, show: *show }),
            Err(error) => Err(error),
        },
        ("action", [HostValue::Str(name), params]) => {
            let params = host_to_json(params.clone());
            match AppAction::from_name(name, params) {
                Ok(action) => dispatch(app, ctx, action),
                Err(error) => Err(error),
            }
        }
        ("actions", []) => Ok(actions()),
        _ => return None,
    })
}

fn dispatch(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    action: AppAction,
) -> Result<HostValue, String> {
    app.dispatch(ctx, action).map(json_to_host)
}

fn set_palette(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    name: &str,
) -> Result<HostValue, String> {
    let action = if is_path(name) {
        AppAction::LoadPalette {
            path: Some(PathBuf::from(name)),
        }
    } else {
        AppAction::SetPalette {
            name: name.to_owned(),
        }
    };
    dispatch(app, ctx, action)
}

fn is_path(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".pal") || name.contains('/') || name.contains('\\')
}

fn palettes() -> HostValue {
    HostValue::List(
        rx_data::palette::bundled_palettes()
            .iter()
            .map(|p| HostValue::Str(p.name.clone()))
            .collect(),
    )
}

fn scale_mode(mode: &str) -> Result<ScaleMode, String> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "s" | "fit" => Ok(ScaleMode::Fit),
        "f" | "fill" => Ok(ScaleMode::Fill),
        "o" | "original" => Ok(ScaleMode::Original),
        other => Err(format!(
            "unknown scale '{other}'; use \"S\", \"F\" or \"O\""
        )),
    }
}

fn set_data_view(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    part: &HostValue,
) -> Result<HostValue, String> {
    let index = match part {
        HostValue::Int(index) => usize::try_from(*index)
            .map_err(|_| "the data view index must not be negative".to_string())?,
        HostValue::Str(name) => app
            .state
            .image
            .part_labels()
            .iter()
            .position(|label| label == name)
            .ok_or_else(|| format!("no data view '{name}'"))?,
        _ => return Err("the data view must be a number or a name".into()),
    };
    if index >= app.state.image.part_count() {
        return Err("no such data view".into());
    }
    dispatch(app, ctx, AppAction::SelectPart { index })
}

fn readout(app: &ExplorerApp, x: i64, y: i64) -> Result<HostValue, String> {
    let decoded = app.state.image.current.as_ref().ok_or("no image shown")?;
    let (x, y) = (
        usize::try_from(x).map_err(|_| "x must not be negative")?,
        usize::try_from(y).map_err(|_| "y must not be negative")?,
    );
    let value = decoded
        .get(x, y)
        .ok_or_else(|| format!("{x}, {y} is outside the image"))?;
    let z = decoded.norming.z(f64::from(value));
    Ok(HostValue::Map(BTreeMap::from([
        ("x".into(), HostValue::Int(x as i64)),
        ("y".into(), HostValue::Int(y as i64)),
        ("value".into(), HostValue::Int(i64::from(value))),
        ("z".into(), HostValue::Float(z)),
    ])))
}

fn shape_entry(id: u32, shape: Shape) -> HostValue {
    HostValue::Map(BTreeMap::from([
        ("id".into(), HostValue::Int(i64::from(id))),
        ("kind".into(), HostValue::Str(kind_name(shape.kind).into())),
        (
            "start".into(),
            HostValue::List(vec![
                HostValue::Int(i64::from(shape.start[0])),
                HostValue::Int(i64::from(shape.start[1])),
            ]),
        ),
        (
            "end".into(),
            HostValue::List(vec![
                HostValue::Int(i64::from(shape.end[0])),
                HostValue::Int(i64::from(shape.end[1])),
            ]),
        ),
    ]))
}

fn kind_name(kind: ShapeKind) -> &'static str {
    match kind {
        ShapeKind::Line => "line",
        ShapeKind::Rect => "area",
    }
}

fn remove_shape(app: &mut ExplorerApp, ctx: &egui::Context, id: i64) -> Result<HostValue, String> {
    let id = u32::try_from(id).map_err(|_| "the shape id must not be negative")?;
    let Some(shape) = app.scripting.app.shapes.remove(id) else {
        return Ok(HostValue::Bool(false));
    };
    if shape.kind == ShapeKind::Line {
        dispatch(app, ctx, AppAction::RemoveLine { shape })?;
    }
    Ok(HostValue::Bool(true))
}

fn move_shape(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    id: i64,
    target: &BTreeMap<String, HostValue>,
) -> Result<HostValue, String> {
    let id = u32::try_from(id).map_err(|_| "the shape id must not be negative")?;
    let shape = app
        .scripting
        .app
        .shapes
        .get(id)
        .ok_or_else(|| format!("no shape {id}"))?;
    let moved = moved_shape(shape, target)?;
    if !app.scripting.app.shapes.move_to(id, moved) {
        return Err(format!("no shape {id}"));
    }
    let uses: Vec<(u32, usize)> = app
        .state
        .views
        .map
        .values()
        .flat_map(|view| {
            view.shapes
                .iter()
                .enumerate()
                .filter(|(_, used)| **used == shape)
                .map(|(index, _)| (view.id, index))
        })
        .collect();
    for (view, index) in uses {
        dispatch(
            app,
            ctx,
            AppAction::MoveShape {
                view,
                index,
                shape: moved,
                dragging: false,
            },
        )?;
    }
    Ok(shape_entry(id, moved))
}

fn moved_shape(shape: Shape, target: &BTreeMap<String, HostValue>) -> Result<Shape, String> {
    if let (Some(start), Some(end)) = (target.get("start"), target.get("end")) {
        return Ok(Shape::new(
            shape.kind,
            pair(start, "start")?,
            pair(end, "end")?,
        ));
    }
    if let (Some(HostValue::Int(dx)), Some(HostValue::Int(dy))) =
        (target.get("dx"), target.get("dy"))
    {
        return Ok(shape.translated(*dx as i32, *dy as i32));
    }
    let get = |key: &str| -> Result<i64, String> {
        match target.get(key) {
            Some(HostValue::Int(value)) => Ok(*value),
            Some(_) => Err(format!("`{key}` must be a number")),
            None => Err(format!("`{key}` is missing")),
        }
    };
    let (x, y, w, h) = (get("x")?, get("y")?, get("w")?, get("h")?);
    if w <= 0 || h <= 0 {
        return Err("the width and height must be positive".into());
    }
    Ok(Shape::new(
        shape.kind,
        [x as i32, y as i32],
        [(x + w - 1) as i32, (y + h - 1) as i32],
    ))
}

fn pair(value: &HostValue, what: &str) -> Result<[i32; 2], String> {
    match value {
        HostValue::List(items) if items.len() == 2 => {
            let number = |value: &HostValue| match value {
                HostValue::Int(value) => Ok(*value as i32),
                _ => Err(format!("`{what}` must be two numbers")),
            };
            Ok([number(&items[0])?, number(&items[1])?])
        }
        _ => Err(format!("`{what}` must be two numbers")),
    }
}

fn open_view(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    kind: &str,
    settings: &HostValue,
) -> Result<HostValue, String> {
    let kind = view_kind(kind)?;
    let mut settings = match settings {
        HostValue::Nil => Json::Object(Default::default()),
        HostValue::Map(fields) => Json::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), host_to_json(v.clone())))
                .collect(),
        ),
        HostValue::List(items) if items.is_empty() => Json::Object(Default::default()),
        _ => return Err("the settings must be a table".into()),
    };
    let shape = settings
        .as_object_mut()
        .and_then(|fields| fields.remove("shape"))
        .map(|value| match value {
            Json::Number(number) => number
                .as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .ok_or_else(|| "`shape` must be a shape id".to_string()),
            _ => Err("`shape` must be a shape id".into()),
        })
        .transpose()?
        .map(|id| {
            app.scripting
                .app
                .shapes
                .get(id)
                .ok_or_else(|| format!("no shape {id}"))
        })
        .transpose()?;
    let result = dispatch(app, ctx, AppAction::CreateView { kind, shape })?;
    let id = match result {
        HostValue::Int(id) => id as u32,
        _ => return Err("the view was not created".into()),
    };
    if settings
        .as_object()
        .is_some_and(|fields| !fields.is_empty())
    {
        if let Err(error) = app.state.views.update_settings_json(id, settings) {
            let _ = app.dispatch(ctx, AppAction::CloseView { view: id });
            return Err(error);
        }
    }
    Ok(HostValue::Int(i64::from(id)))
}

fn view_kind(kind: &str) -> Result<ViewKind, String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "lineplot" | "line_plot" | "line" => Ok(ViewKind::LinePlot),
        "statistics" | "stats" => Ok(ViewKind::Statistics),
        "3d" | "plot3d" | "three_d" | "three-d" => Ok(ViewKind::Plot3d),
        other => Err(format!(
            "unknown view '{other}'; use \"lineplot\", \"statistics\" or \"3d\""
        )),
    }
}

fn list_views(app: &ExplorerApp) -> HostValue {
    HostValue::List(
        app.state
            .views
            .map
            .values()
            .map(|view| {
                let kind = match view.kind() {
                    ViewKind::LinePlot => "lineplot",
                    ViewKind::Statistics => "statistics",
                    ViewKind::Plot3d => "3d",
                };
                HostValue::Map(BTreeMap::from([
                    ("id".into(), HostValue::Int(i64::from(view.id))),
                    ("kind".into(), HostValue::Str(kind.into())),
                    ("title".into(), HostValue::Str(view.title())),
                    (
                        "shapes".into(),
                        HostValue::List(view.shapes.iter().copied().map(shape_host).collect()),
                    ),
                ]))
            })
            .collect(),
    )
}

fn shape_host(shape: Shape) -> HostValue {
    HostValue::Map(BTreeMap::from([
        ("kind".into(), HostValue::Str(kind_name(shape.kind).into())),
        (
            "start".into(),
            HostValue::List(vec![
                HostValue::Int(i64::from(shape.start[0])),
                HostValue::Int(i64::from(shape.start[1])),
            ]),
        ),
        (
            "end".into(),
            HostValue::List(vec![
                HostValue::Int(i64::from(shape.end[0])),
                HostValue::Int(i64::from(shape.end[1])),
            ]),
        ),
    ]))
}

fn view_settings(app: &ExplorerApp, id: u32) -> Result<HostValue, String> {
    let settings = app
        .state
        .views
        .settings_json(id)
        .ok_or_else(|| format!("no view {id}"))?;
    Ok(json_to_host(settings))
}

fn set_view_settings(
    app: &mut ExplorerApp,
    id: u32,
    settings: &HostValue,
) -> Result<HostValue, String> {
    let patch = match settings {
        HostValue::Map(_) => host_to_json(settings.clone()),
        HostValue::List(items) if items.is_empty() => Json::Object(Default::default()),
        _ => return Err("the settings must be a table".into()),
    };
    app.state.views.update_settings_json(id, patch)?;
    Ok(HostValue::Nil)
}

fn export_view(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    id: u32,
    path: &str,
    format: &str,
) -> Result<HostValue, String> {
    let format = match format.trim().to_ascii_lowercase().as_str() {
        "csv" => ExportKind::Csv,
        "json" => ExportKind::Json,
        other => return Err(format!("unknown export format '{other}'; use csv or json")),
    };
    dispatch(
        app,
        ctx,
        AppAction::ExportProfile {
            view: id,
            format,
            path: Some(PathBuf::from(path)),
        },
    )
}

fn set_aoi(app: &mut ExplorerApp, ctx: &egui::Context, id: u32) -> Result<HostValue, String> {
    let shape = app
        .scripting
        .app
        .shapes
        .get(id)
        .ok_or_else(|| format!("no shape {id}"))?;
    let [x, y, width, height] = shape.xywh();
    dispatch(
        app,
        ctx,
        AppAction::SetAoi {
            x: i64::from(x),
            y: i64::from(y),
            width: i64::from(width),
            height: i64::from(height),
        },
    )
}

fn wizard_kind(kind: &str) -> Result<WizardKind, String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "image" => Ok(WizardKind::Image),
        "3d" | "three_d" | "three-d" => Ok(WizardKind::ThreeD),
        other => Err(format!("unknown wizard '{other}'; use image or 3d")),
    }
}

fn panel(panel: &str) -> Result<Panel, String> {
    match panel.trim().to_ascii_lowercase().as_str() {
        "cameras" | "camera" => Ok(Panel::Cameras),
        "features" | "feature" => Ok(Panel::Features),
        "info" | "details" => Ok(Panel::Info),
        "log" => Ok(Panel::Log),
        "console" => Ok(Panel::Console),
        "chat" => Ok(Panel::Chat),
        other => Err(format!("unknown panel '{other}'")),
    }
}

fn actions() -> HostValue {
    HostValue::List(
        AppAction::REFERENCE
            .iter()
            .map(|entry| {
                HostValue::Map(BTreeMap::from([
                    ("name".into(), HostValue::Str(entry.name.into())),
                    ("doc".into(), HostValue::Str(entry.doc.into())),
                    (
                        "params".into(),
                        HostValue::List(
                            entry
                                .params
                                .iter()
                                .map(|(name, ty)| {
                                    HostValue::Map(BTreeMap::from([
                                        ("name".into(), HostValue::Str((*name).into())),
                                        ("type".into(), HostValue::Str((*ty).into())),
                                    ]))
                                })
                                .collect(),
                        ),
                    ),
                ]))
            })
            .collect(),
    )
}

/// Answers when the backend has read the rendered pixels. It may never run without a window.
fn screenshot(ctx: &egui::Context, req: HostRequest) {
    let [HostValue::Str(path)] = req.args.as_slice() else {
        return req.unsupported();
    };
    let path = PathBuf::from(path);
    let reply = req.reply;
    let repaint = ctx.clone();
    ctx.request_screenshot(move |image| {
        match crate::app::write_png(&path, &image) {
            Ok(()) => reply.ok(vec![HostValue::Str(path.display().to_string())]),
            Err(error) => reply.fail(format!("screenshot: {error}")),
        }
        repaint.request_repaint();
    });
}

fn json_to_host(value: Json) -> HostValue {
    match value {
        Json::Null => HostValue::Nil,
        Json::Bool(value) => HostValue::Bool(value),
        Json::Number(value) => match (value.as_i64(), value.as_f64()) {
            (Some(value), _) => HostValue::Int(value),
            (_, Some(value)) => HostValue::Float(value),
            _ => HostValue::Nil,
        },
        Json::String(value) => HostValue::Str(value),
        Json::Array(items) => HostValue::List(items.into_iter().map(json_to_host).collect()),
        Json::Object(fields) => HostValue::Map(
            fields
                .into_iter()
                .map(|(key, value)| (key, json_to_host(value)))
                .collect(),
        ),
    }
}

fn host_to_json(value: HostValue) -> Json {
    match value {
        HostValue::Nil => Json::Null,
        HostValue::Bool(value) => value.into(),
        HostValue::Int(value) => value.into(),
        HostValue::Float(value) => Json::from(value),
        HostValue::Str(value) => value.into(),
        HostValue::Bytes(bytes) => Json::Array(
            bytes
                .into_iter()
                .map(|value| Json::from(i64::from(value)))
                .collect(),
        ),
        HostValue::List(items) => Json::Array(items.into_iter().map(host_to_json).collect()),
        HostValue::Map(fields) => Json::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key, host_to_json(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::test_rig::ScriptRig;
    use rx_script::{DenyAll, ScriptState};
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(20);

    #[test]
    fn image_and_views_run_through_the_host() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        let (state, out) = rig.run(
            r#"
            local palettes = rx.image.palettes()
            assert(#palettes > 0, 'no palettes')
            rx.image.set_palette('grey')
            rx.image.set_scale('S')
            rx.image.set_scale('F')
            rx.image.set_scale('O')
            rx.image.zoom(2)
            rx.image.fit()
            rx.image.set_range(10, 200)
            rx.image.auto_range()

            local line = rx.image.add_line(0, 0, 20, 0)
            local area = rx.image.add_area(1, 2, 5, 6)
            local shapes = rx.image.shapes()
            assert(#shapes == 2, 'expected two shapes')
            assert(shapes[1].id == line and shapes[2].id == area)

            local before = #rx.view.list()
            local view = rx.view.open('lineplot', {shape = line, auto_update = true})
            assert(#rx.view.list() == before + 1, 'view not listed')
            local settings = rx.view.settings(view)
            assert(settings.auto_update == true, 'auto update not set')
            rx.view.set(view, {mode = 'linefit', no_zeros = false})
            settings = rx.view.settings(view)
            assert(settings.mode == 'Linefit', settings.mode)
            assert(settings.no_zeros == false)
            rx.view.close(view)
            assert(#rx.view.list() == before, 'view not closed')

            local actions = rx.app.actions()
            assert(#actions > 0, 'no actions')
            rx.app.action('set_side', {side = 'right'})
            rx.image.remove(line)
            rx.image.remove(area)
            assert(#rx.image.shapes() == 0, 'shapes not removed')
            "#,
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
    }

    #[test]
    fn palettes_list_new_names_and_accept_former_ones() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run(
            r#"
            local names = rx.image.palettes()
            assert(names[1] == 'grey', names[1])
            local seen = {}
            for _, name in ipairs(names) do seen[name] = true end
            assert(seen.thermal and seen.viridis and seen['bands-12'], 'missing palettes')
            assert(not seen.IRON and not seen.greyscal, 'former names listed')
            rx.image.set_palette('IRON')
            assert(not pcall(rx.image.set_palette, 'no-such-palette'), 'unknown name accepted')
            "#,
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
        let thermal = rx_data::palette::bundled_palette("thermal").unwrap();
        assert_eq!(rig.app.state.image.palette_rgb(), thermal.colors());
    }

    #[test]
    fn set_aoi_needs_camera_write() {
        let mut rig = ScriptRig::new();
        let id = rig.spawn_with("rx.view.set_aoi(1)", Arc::new(DenyAll));
        let state = rig.wait_script(id, WAIT);
        let out = rig.output_of(id);
        assert!(
            matches!(state, ScriptState::Failed(ref error) if error.contains("camera-write")),
            "{state:?}: {out}"
        );
    }

    #[test]
    fn generic_action_checks_the_capability_of_the_named_action() {
        let mut rig = ScriptRig::new();
        let id = rig.spawn_with(
            "rx.app.action('write_feature', {name = 'Width', value = 10})",
            Arc::new(DenyAll),
        );
        let state = rig.wait_script(id, WAIT);
        let out = rig.output_of(id);
        assert!(
            matches!(state, ScriptState::Failed(ref error) if error.contains("camera-write")),
            "{state:?}: {out}"
        );
    }

    #[test]
    fn every_action_has_a_permission_class() {
        use rx_script::api::view::{
            APP_CONTROL_ACTIONS, CAMERA_FILES_ACTIONS, CAMERA_WRITE_ACTIONS, READ_PATH_ACTIONS,
            UNRESTRICTED_ACTIONS, WRITE_PATH_ACTIONS,
        };
        let restricted = [
            CAMERA_WRITE_ACTIONS,
            CAMERA_FILES_ACTIONS,
            APP_CONTROL_ACTIONS,
            READ_PATH_ACTIONS,
            WRITE_PATH_ACTIONS,
        ];
        for name in crate::actions::AppAction::names() {
            let unrestricted = UNRESTRICTED_ACTIONS.contains(&name);
            let classified = restricted.iter().any(|list| list.contains(&name));
            assert!(
                unrestricted != classified,
                "action {name} must be in exactly one of UNRESTRICTED_ACTIONS or the restricted \
                 lists in crates/rx-script/src/api/view.rs"
            );
        }
        for name in restricted.concat().iter().chain(UNRESTRICTED_ACTIONS) {
            assert!(
                crate::actions::AppAction::names().any(|known| known == *name),
                "{name} is not an action"
            );
        }
    }

    #[test]
    fn action_paths_and_app_control_ask_the_gate() {
        let mut rig = ScriptRig::new();
        for (source, capability) in [
            (
                "rx.app.action('save_tiff', {path = '/rx-denied/x.tif'})",
                "fs-write",
            ),
            (
                "rx.app.action('open_image', {path = '/rx-denied/x.tif'})",
                "fs-read",
            ),
            ("rx.app.action('exit')", "app-control"),
            (
                "rx.app.action('file_download', {entry = 'x'})",
                "camera-files",
            ),
            (
                "rx.app.action('open_gendc', {upload_config = true})",
                "camera-write",
            ),
        ] {
            let id = rig.spawn_with(source, Arc::new(DenyAll));
            let state = rig.wait_script(id, WAIT);
            assert!(
                matches!(state, ScriptState::Failed(ref error) if error.contains(capability)),
                "{source}: {state:?}"
            );
        }
    }

    #[test]
    fn screenshot_needs_fs_write() {
        let mut rig = ScriptRig::new();
        let id = rig.spawn_with(
            "rx.app.screenshot('/tmp/racs-explorer-test.png')",
            Arc::new(DenyAll),
        );
        let state = rig.wait_script(id, WAIT);
        let out = rig.output_of(id);
        assert!(
            matches!(state, ScriptState::Failed(ref error) if error.contains("fs-write")),
            "{state:?}: {out}"
        );
    }

    #[test]
    fn all_three_view_kinds_open() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run(
            r#"
            local before = #rx.view.list()
            local line = rx.view.open('lineplot', {auto_update = false})
            local stats = rx.view.open('statistics', {auto_update = false, show_region = false})
            local three = rx.view.open('3d', {auto_update = false, mode = 'Points'})
            assert(#rx.view.list() == before + 3, 'not all views opened')
            assert(rx.view.settings(line).auto_update == false)
            assert(rx.view.settings(stats).show_region == false)
            assert(rx.view.settings(three).auto_update == false)
            rx.view.close(line)
            rx.view.close(stats)
            rx.view.close(three)
            assert(#rx.view.list() == before, 'views not closed')
            "#,
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
    }

    #[test]
    fn unknown_actions_are_errors() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run("rx.app.action('no_such_action')");
        assert!(
            matches!(state, ScriptState::Failed(ref error) if error.contains("unknown action")),
            "{state:?}: {out}"
        );
    }
}
