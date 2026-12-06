//! `rx.image`, `rx.view` and `rx.app`: the image view, the analysis views and the window.
//!
//! Every function is a thin wrapper that sends a request to the GUI host (namespace `image`,
//! `view` or `app`) and turns its answer back into a Lua value. The host runs the same
//! [`AppAction`]s the menus use, so scripts and users do the same thing.
//!
//! `AppAction` is in the app crate; the script crate only knows the operation names.

use rust_lua::{Error, Lua, Value};

use crate::capability::Capability;
use crate::ctx::ScriptCtx;
use crate::paths::ScriptPaths;
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

/// `rx.image`: palettes, scale, zoom, range, data view, readout, shapes and overlays.
pub struct ImageApi;

/// `rx.view`: analysis views, their settings, AOI and wizards.
pub struct ViewApi;

/// `rx.app`: panels, screenshots and the generic action escape hatch.
pub struct AppApi;

impl ApiModule for ImageApi {
    fn name(&self) -> &'static str {
        "image"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let set_palette = Binding::new("image", "set_palette")
            .signature("(name_or_path: string)")
            .doc(
                "Use a bundled palette by name (see `rx.image.palettes`, case-insensitive) or load a \
                 `.pal` file. Former palette names (e.g. `\"IRON\"`, `\"greyscal\"`, `\"cntour12\"`) \
                 still work and select the closest bundled palette. Loading a file needs the \
                 `fs-read` permission for it.",
            )
            .example("rx.image.set_palette(\"thermal\")")
            .requires_scoped("fs-read");
        let paths = ScriptPaths::new(ctx)?;
        reg.function(lua, ctx, set_palette, move |lua, ctx, name: String| {
            let name = if is_path(&name) {
                path_text(paths.read(ctx, &name)?)
            } else {
                name
            };
            call(lua, ctx, "image", "set_palette", vec![name.into()])
        })?;

        let palettes_doc = format!(
            "Names of the bundled palettes, in menu order, starting with the default `grey`. {}.",
            rx_data::palette::bundled_palette_docs()
                .map(|(name, about)| format!("`{name}`: {about}"))
                .collect::<Vec<_>>()
                .join("; ")
        );
        let palettes = Binding::new("image", "palettes")
            .signature("(): {string}")
            .doc(&palettes_doc)
            .example("for _, name in ipairs(rx.image.palettes()) do print(name) end");
        reg.function(lua, ctx, palettes, |lua, ctx, ()| {
            call(lua, ctx, "image", "palettes", vec![])
        })?;

        let set_scale = Binding::new("image", "set_scale")
            .signature("(mode: string)")
            .doc("Scale the image: `\"S\"` (fit), `\"F\"` (fill) or `\"O\"` (original size).")
            .example("rx.image.set_scale(\"S\")");
        reg.function(lua, ctx, set_scale, |lua, ctx, mode: String| {
            call(lua, ctx, "image", "set_scale", vec![mode.into()])
        })?;

        let zoom = Binding::new("image", "zoom")
            .signature("(factor: number)")
            .doc("Show the image at this zoom (1 = original size). Switches to original size.")
            .example("rx.image.zoom(2)");
        reg.function(lua, ctx, zoom, |lua, ctx, factor: f64| {
            call(lua, ctx, "image", "zoom", vec![factor.into()])
        })?;

        let fit = Binding::new("image", "fit")
            .signature("()")
            .doc("Fit the image into the view.")
            .example("rx.image.fit()");
        reg.function(lua, ctx, fit, |lua, ctx, ()| {
            call(lua, ctx, "image", "fit", vec![])
        })?;

        let data_view = Binding::new("image", "set_data_view")
            .signature("(part: integer|string)")
            .doc("Show part `part` of the image (0 = first) or the part with this label.")
            .example("rx.image.set_data_view(0)");
        reg.function(lua, ctx, data_view, |lua, ctx, part: Value| {
            let part = HostValue::from_lua(lua, &part)?;
            call(lua, ctx, "image", "set_data_view", vec![part])
        })?;

        let set_range = Binding::new("image", "set_range")
            .signature("(lo: integer, hi: integer)")
            .doc("Use the manual colour range `lo` to `hi` (inclusive).")
            .example("rx.image.set_range(0, 4095)");
        reg.function(lua, ctx, set_range, |lua, ctx, (lo, hi): (i64, i64)| {
            call(lua, ctx, "image", "set_range", vec![lo.into(), hi.into()])
        })?;

        let auto_range = Binding::new("image", "auto_range")
            .signature("()")
            .doc("Let the colour range follow the image values.")
            .example("rx.image.auto_range()");
        reg.function(lua, ctx, auto_range, |lua, ctx, ()| {
            call(lua, ctx, "image", "auto_range", vec![])
        })?;

        let readout = Binding::new("image", "readout")
            .signature(
                "(x: integer, y: integer): {x: integer, y: integer, value: integer, z: number}",
            )
            .doc("Raw value and normed `z` of the pixel at `x`, `y` of the shown part.")
            .example("local pixel = rx.image.readout(100, 20)\nprint(pixel.value, pixel.z)");
        reg.function(lua, ctx, readout, |lua, ctx, (x, y): (i64, i64)| {
            call(lua, ctx, "image", "readout", vec![x.into(), y.into()])
        })?;

        let add_line = Binding::new("image", "add_line")
            .signature("(x0: integer, y0: integer, x1: integer, y1: integer): integer")
            .doc("Add a line from `(x0, y0)` to `(x1, y1)`; returns the shape id.")
            .example("local line = rx.image.add_line(10, 20, 300, 20)");
        reg.function(
            lua,
            ctx,
            add_line,
            |lua, ctx, (x0, y0, x1, y1): (i64, i64, i64, i64)| {
                call(
                    lua,
                    ctx,
                    "image",
                    "add_line",
                    vec![x0.into(), y0.into(), x1.into(), y1.into()],
                )
            },
        )?;

        let add_area = Binding::new("image", "add_area")
            .signature("(x: integer, y: integer, w: integer, h: integer): integer")
            .doc("Add a rectangle at `x`, `y` with width `w` and height `h`; returns the shape id.")
            .example("local area = rx.image.add_area(0, 0, 100, 100)");
        reg.function(
            lua,
            ctx,
            add_area,
            |lua, ctx, (x, y, w, h): (i64, i64, i64, i64)| {
                call(
                    lua,
                    ctx,
                    "image",
                    "add_area",
                    vec![x.into(), y.into(), w.into(), h.into()],
                )
            },
        )?;

        let shapes = Binding::new("image", "shapes")
            .signature("(): {{id: integer, kind: string, start: {integer}, end: {integer}}}")
            .doc("All shapes made by scripts.")
            .example(
                "for _, shape in ipairs(rx.image.shapes()) do print(shape.id, shape.kind) end",
            );
        reg.function(lua, ctx, shapes, |lua, ctx, ()| {
            call(lua, ctx, "image", "shapes", vec![])
        })?;

        let remove = Binding::new("image", "remove")
            .signature("(id: integer): boolean")
            .doc("Remove a script shape. Lines are also removed from every line plot.")
            .example("rx.image.remove(line)");
        reg.function(lua, ctx, remove, |lua, ctx, id: i64| {
            call(lua, ctx, "image", "remove", vec![id.into()])
        })?;

        let move_shape = Binding::new("image", "move")
            .signature("(id: integer, x0: integer, y0: integer, x1: integer, y1: integer)")
            .doc(
                "Move a shape to the corners `(x0, y0)` and `(x1, y1)`. A table with \
                 `{dx=, dy=}` translates it; `{x=, y=, w=, h=}` sets its bounds.",
            )
            .example("rx.image.move(line, {dx = 5, dy = 0})");
        reg.function(
            lua,
            ctx,
            move_shape,
            |lua, ctx, (id, a, b, c, d): (i64, Value, Option<Value>, Option<Value>, Option<Value>)| {
                let target = move_target(lua, &a, b.as_ref(), c.as_ref(), d.as_ref())?;
                call(lua, ctx, "image", "move", vec![id.into(), target])
            },
        )?;

        crate::api::overlay::install(lua, ctx, reg)
    }
}

impl ApiModule for ViewApi {
    fn name(&self) -> &'static str {
        "view"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let open = Binding::new("view", "open")
            .signature("(kind: string [, settings: table]): integer")
            .doc(
                "Open `lineplot`, `statistics` or `3d`; returns the view id. `settings.shape` is a \
                 shape id from `rx.image`; the other keys are the same as `rx.view.set`.",
            )
            .example("local view = rx.view.open(\"lineplot\", {auto_update = false})");
        reg.function(
            lua,
            ctx,
            open,
            |lua, ctx, (kind, settings): (String, Option<Value>)| {
                let settings = settings
                    .as_ref()
                    .filter(|value| !value.is_nil())
                    .map(|value| HostValue::from_lua(lua, value))
                    .transpose()?
                    .unwrap_or(HostValue::Map(Default::default()));
                call(lua, ctx, "view", "open", vec![kind.into(), settings])
            },
        )?;

        let close = Binding::new("view", "close")
            .signature("(id: integer)")
            .doc("Close an analysis view.")
            .example("rx.view.close(view)");
        reg.function(lua, ctx, close, |lua, ctx, id: i64| {
            call(lua, ctx, "view", "close", vec![id.into()])
        })?;

        let list = Binding::new("view", "list")
            .signature("(): {{id: integer, kind: string, title: string, shapes: table}}")
            .doc("All open analysis views.")
            .example("for _, view in ipairs(rx.view.list()) do print(view.id, view.kind) end");
        reg.function(lua, ctx, list, |lua, ctx, ()| {
            call(lua, ctx, "view", "list", vec![])
        })?;

        let settings = Binding::new("view", "settings")
            .signature("(id: integer): table")
            .doc("The settings of a view (auto update, mode, ranges, 3D mode, …).")
            .example("local settings = rx.view.settings(view)");
        reg.function(lua, ctx, settings, |lua, ctx, id: i64| {
            call(lua, ctx, "view", "settings", vec![id.into()])
        })?;

        let set = Binding::new("view", "set")
            .signature("(id: integer, settings: table)")
            .doc("Change some settings of a view; the keys not given keep their value.")
            .example("rx.view.set(view, {auto_update = true})");
        reg.function(lua, ctx, set, |lua, ctx, (id, settings): (i64, Value)| {
            let settings = HostValue::from_lua(lua, &settings)?;
            call(lua, ctx, "view", "set", vec![id.into(), settings])
        })?;

        let export_paths = ScriptPaths::new(ctx)?;
        let export = Binding::new("view", "export")
            .signature("(id: integer, path: string, format: string)")
            .doc(
                "Export a line plot as `csv` or `json` to `path`. Needs the `fs-write` permission \
                 for the file.",
            )
            .example("rx.view.export(view, \"/data/plot.csv\", \"csv\")")
            .requires_scoped("fs-write");
        reg.function(
            lua,
            ctx,
            export,
            move |lua, ctx, (id, path, format): (i64, String, String)| {
                let path = path_text(export_paths.write(ctx, &path)?);
                call(
                    lua,
                    ctx,
                    "view",
                    "export",
                    vec![id.into(), path.into(), format.into()],
                )
            },
        )?;

        let set_aoi = Binding::new("view", "set_aoi")
            .signature("(shape: integer)")
            .doc("Set the camera AOI to the bounds of a script shape. Needs `camera-write`.")
            .example("rx.view.set_aoi(area)")
            .requires(Capability::CameraWrite);
        reg.function(lua, ctx, set_aoi, |lua, ctx, shape: i64| {
            call(lua, ctx, "view", "set_aoi", vec![shape.into()])
        })?;

        let reset_aoi = Binding::new("view", "reset_aoi")
            .signature("()")
            .doc("Reset the camera AOI to the full sensor. Needs `camera-write`.")
            .example("rx.view.reset_aoi()")
            .requires(Capability::CameraWrite);
        reg.function(lua, ctx, reset_aoi, |lua, ctx, ()| {
            call(lua, ctx, "view", "reset_aoi", vec![])
        })?;

        let wizard = Binding::new("view", "wizard")
            .signature("(kind: string)")
            .doc("Open the `image` or `3d` wizard.")
            .example("rx.view.wizard(\"image\")");
        reg.function(lua, ctx, wizard, |lua, ctx, kind: String| {
            call(lua, ctx, "view", "wizard", vec![kind.into()])
        })?;

        Ok(())
    }
}

impl ApiModule for AppApi {
    fn name(&self) -> &'static str {
        "app"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let show = Binding::new("app", "show")
            .signature("(panel: string, show: boolean)")
            .doc("Show or hide a panel: `cameras`, `features`, `info` or `log`.")
            .example("rx.app.show(\"log\", true)");
        reg.function(lua, ctx, show, |lua, ctx, (panel, show): (String, bool)| {
            call(lua, ctx, "app", "show", vec![panel.into(), show.into()])
        })?;

        let fullscreen = Binding::new("app", "fullscreen")
            .signature("(on: boolean)")
            .doc(
                "Turns the window's full-screen mode on or off. The window leaves full screen when \
                 the script that turned it on stops, and on Ctrl+Shift+F12.",
            )
            .example("rx.app.fullscreen(true)");
        reg.function(lua, ctx, fullscreen, |lua, ctx, on: bool| {
            call(lua, ctx, "app", "fullscreen", vec![on.into()])
        })?;

        let screenshot = Binding::new("app", "screenshot")
            .signature("(path: string)")
            .doc("Save a PNG of the window to `path`. Needs the `fs-write` permission for it.")
            .example("rx.app.screenshot(\"/data/window.png\")")
            .requires_scoped("fs-write");
        let paths = ScriptPaths::new(ctx)?;
        let screenshot_paths = paths.clone();
        reg.function(lua, ctx, screenshot, move |lua, ctx, path: String| {
            let path = path_text(screenshot_paths.write(ctx, &path)?);
            call(lua, ctx, "app", "screenshot", vec![path.into()])
        })?;

        let action = Binding::new("app", "action")
            .signature("(name: string [, params: table]): any")
            .doc(
                "Run any `AppAction` by name; `rx.app.actions()` lists them. Camera writes need \
                 `camera-write`, camera file transfers `camera-files`, preferences, theme and exit \
                 `app-control`, and a `path` needs `fs-read` or `fs-write` for it (relative paths \
                 are inside the script's data folder). Without `path` the user picks the file.",
            )
            .example("rx.app.action(\"write_feature\", {name = \"Gain\", value = 7})")
            .requires_scoped("camera-write");
        reg.function(
            lua,
            ctx,
            action,
            move |lua, ctx, (name, params): (String, Option<Value>)| {
                let mut params = params
                    .as_ref()
                    .filter(|value| !value.is_nil())
                    .map(|value| HostValue::from_lua(lua, value))
                    .transpose()?
                    .unwrap_or(HostValue::Nil);
                require_action(ctx, &paths, &name, &mut params)?;
                call(lua, ctx, "app", "action", vec![name.into(), params])
            },
        )?;

        let actions = Binding::new("app", "actions")
            .signature("(): {{name: string, doc: string, params: {{name: string, type: string}}}}")
            .doc("Every action `rx.app.action` accepts.")
            .example("for _, action in ipairs(rx.app.actions()) do print(action.name) end");
        reg.function(lua, ctx, actions, |lua, ctx, ()| {
            call(lua, ctx, "app", "actions", vec![])
        })?;

        Ok(())
    }
}

/// Sends a request and returns its single answer as a Lua value.
fn call(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    ns: &str,
    op: &str,
    args: Vec<HostValue>,
) -> Result<Value, Error> {
    let mut result = ctx.call(ns, op, args)?;
    match result.len() {
        0 => Ok(Value::Nil),
        1 => result.remove(0).into_lua(lua),
        _ => HostValue::List(result).into_lua(lua),
    }
}

fn is_path(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".pal") || name.contains('/') || name.contains('\\')
}

fn move_target(
    lua: &mut Lua,
    a: &Value,
    b: Option<&Value>,
    c: Option<&Value>,
    d: Option<&Value>,
) -> Result<HostValue, Error> {
    if matches!(a, Value::Table(_)) {
        return HostValue::from_lua(lua, a);
    }
    let mut number = |value: Option<&Value>| -> Result<i64, Error> {
        let value = value.ok_or_else(|| Error::runtime("move needs four coordinates"))?;
        let value = HostValue::from_lua(lua, value)?;
        match value {
            HostValue::Int(value) => Ok(value),
            HostValue::Float(value) if value.fract() == 0.0 => Ok(value as i64),
            _ => Err(Error::runtime("the coordinates must be numbers")),
        }
    };
    let (x0, y0, x1, y1) = (number(Some(a))?, number(b)?, number(c)?, number(d)?);
    Ok(HostValue::Map(
        [
            (
                "start".to_string(),
                HostValue::List(vec![x0.into(), y0.into()]),
            ),
            (
                "end".to_string(),
                HostValue::List(vec![x1.into(), y1.into()]),
            ),
        ]
        .into(),
    ))
}

/// Actions that change the camera's configuration.
pub const CAMERA_WRITE_ACTIONS: &[&str] = &[
    "write_feature",
    "execute_feature",
    "set_aoi",
    "reset_aoi",
    "load_config",
];
/// Actions that transfer files to or from the camera.
pub const CAMERA_FILES_ACTIONS: &[&str] = &["file_upload", "file_download"];
/// Actions that change preferences or end the application.
pub const APP_CONTROL_ACTIONS: &[&str] = &["set_preferences", "set_theme", "exit"];
/// Actions whose optional `path` is written.
pub const WRITE_PATH_ACTIONS: &[&str] = &[
    "save_tiff",
    "save_gendc",
    "export_image",
    "export_profile",
    "save_config",
    "file_download",
];
/// Actions whose optional `path` is read.
pub const READ_PATH_ACTIONS: &[&str] = &[
    "open_image",
    "open_gendc",
    "load_palette",
    "load_config",
    "file_upload",
];
/// Actions that need no permission: discovery, connecting, streaming, views, image display and
/// dialogs the user answers. The app's tests check that every action is in one of these lists.
pub const UNRESTRICTED_ACTIONS: &[&str] = &[
    "discover",
    "connect",
    "connect_fake",
    "disconnect",
    "start_live",
    "stop_live",
    "snapshot",
    "create_view",
    "close_view",
    "undo_close_view",
    "attach_shape",
    "move_shape",
    "remove_line",
    "set_side",
    "reset_layout",
    "set_tool",
    "set_selection",
    "select_part",
    "set_palette",
    "set_scale",
    "set_zoom",
    "set_range",
    "set_ignore_zeros",
    "open_wizard",
    "show_panel",
    "show_preferences",
    "show_help",
    "open_editor",
    "show_plugin_manager",
];

/// Asks for the capabilities an action needs. A `path` parameter is resolved like every other
/// script path (relative to the data folder, `..` and symlinks resolved) and replaced by the
/// checked absolute path, so the host uses exactly what was granted.
fn require_action(
    ctx: &ScriptCtx,
    paths: &ScriptPaths,
    name: &str,
    params: &mut HostValue,
) -> Result<(), Error> {
    if CAMERA_WRITE_ACTIONS.contains(&name) {
        ctx.require(&Capability::CameraWrite)?;
    }
    if name == "open_gendc" {
        if let HostValue::Map(fields) = &*params {
            if matches!(fields.get("upload_config"), Some(HostValue::Bool(true))) {
                ctx.require(&Capability::CameraWrite)?;
            }
        }
    }
    if CAMERA_FILES_ACTIONS.contains(&name) {
        ctx.require(&Capability::CameraFiles)?;
    }
    if APP_CONTROL_ACTIONS.contains(&name) {
        ctx.require(&Capability::AppControl)?;
    }
    if let HostValue::Map(fields) = params {
        if let Some(path) = fields.get_mut("path") {
            match path {
                HostValue::Nil => {}
                HostValue::Str(text) => {
                    let checked = if WRITE_PATH_ACTIONS.contains(&name) {
                        paths.write(ctx, &*text)?
                    } else if READ_PATH_ACTIONS.contains(&name) {
                        paths.read(ctx, &*text)?
                    } else {
                        return Err(Error::runtime(format!("{name} takes no path")));
                    };
                    *text = path_text(checked);
                }
                _ => return Err(Error::runtime("path must be a string")),
            }
        }
    }
    Ok(())
}

fn path_text(path: std::path::PathBuf) -> String {
    path.to_string_lossy().into_owned()
}
