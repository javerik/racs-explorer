//! `rx.io`: plain files, images, containers and exports, limited by `fs-read` / `fs-write`.
//!
//! Plain-file functions run on the script thread with `std::fs`. Image functions ask the host to run
//! the same [`AppAction`]s as the GUI, so their output is identical. Every path is resolved and
//! checked against the capabilities before it is used (see [`crate::paths`]). Functions that take an
//! optional `Frame` (from `rx.frame`) send it to the host instead of using the shown image.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rust_lua::{Error as LuaError, Lua, Value};
use rx_io::profile_export::{self, Profile, Rect};

use crate::ctx::ScriptCtx;
use crate::paths::ScriptPaths;
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

/// The `rx.io` namespace.
pub struct IoApi;

impl ApiModule for IoApi {
    fn name(&self) -> &'static str {
        "io"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), LuaError> {
        let paths = ScriptPaths::new(ctx)?;

        let data_dir = Binding::new("io", "data_dir")
            .signature(": string")
            .doc("The script's writable folder below the user data directory. Needs no permission.")
            .example("local dir = rx.io.data_dir()");
        let binding_paths = paths.clone();
        reg.function(lua, ctx, data_dir, move |_, _, ()| {
            Ok(binding_paths.data_dir()?.to_string_lossy().into_owned())
        })?;

        let read_text = Binding::new("io", "read_text")
            .signature("(path: string): string")
            .doc("Reads a UTF-8 text file.")
            .example("local text = rx.io.read_text(\"/data/config.json\")")
            .requires_scoped("fs-read");
        let binding_paths = paths.clone();
        reg.function(lua, ctx, read_text, move |_, ctx, path: String| {
            let path = binding_paths.read(ctx, path)?;
            std::fs::read_to_string(&path).map_err(|e| io_error(&path, e))
        })?;

        let write_text = Binding::new("io", "write_text")
            .signature("(path: string, text: string)")
            .doc("Writes a UTF-8 text file, replacing it.")
            .example("rx.io.write_text(\"/data/result.txt\", \"done\")")
            .requires_scoped("fs-write");
        let binding_paths = paths.clone();
        reg.function(
            lua,
            ctx,
            write_text,
            move |_, ctx, (path, text): (String, String)| {
                let path = binding_paths.write(ctx, path)?;
                std::fs::write(&path, text).map_err(|e| io_error(&path, e))
            },
        )?;

        let append_text = Binding::new("io", "append_text")
            .signature("(path: string, text: string)")
            .doc("Appends UTF-8 text to a file, creating it if needed.")
            .example("rx.io.append_text(\"/data/log.csv\", \"1,2,3\\n\")")
            .requires_scoped("fs-write");
        let binding_paths = paths.clone();
        reg.function(
            lua,
            ctx,
            append_text,
            move |_, ctx, (path, text): (String, String)| {
                use std::io::Write;
                let path = binding_paths.write(ctx, path)?;
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|e| io_error(&path, e))?;
                file.write_all(text.as_bytes())
                    .map_err(|e| io_error(&path, e))
            },
        )?;

        let list_dir = Binding::new("io", "list_dir")
            .signature("(path: string): string[]")
            .doc("The names in a directory, sorted.")
            .example("for _, name in ipairs(rx.io.list_dir(\"/data\")) do print(name) end")
            .requires_scoped("fs-read");
        let binding_paths = paths.clone();
        reg.function(lua, ctx, list_dir, move |lua, ctx, path: String| {
            let path = binding_paths.read(ctx, path)?;
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&path).map_err(|e| io_error(&path, e))? {
                let entry = entry.map_err(|e| io_error(&path, e))?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            names.sort();
            let table = lua.create_table();
            for (i, name) in names.into_iter().enumerate() {
                table.set(lua, i as i64 + 1, name)?;
            }
            Ok(table.to_value())
        })?;

        let exists = Binding::new("io", "exists")
            .signature("(path: string): boolean")
            .doc("Whether a file or directory exists.")
            .example("if rx.io.exists(\"/data/result.txt\") then print(\"there\") end")
            .requires_scoped("fs-read");
        let binding_paths = paths.clone();
        reg.function(lua, ctx, exists, move |_, ctx, path: String| {
            let path = binding_paths.read(ctx, path)?;
            Ok(path.exists())
        })?;

        let mkdir = Binding::new("io", "mkdir")
            .signature("(path: string)")
            .doc("Creates a directory and its missing parents.")
            .example("rx.io.mkdir(\"/data/exports\")")
            .requires_scoped("fs-write");
        let binding_paths = paths.clone();
        reg.function(lua, ctx, mkdir, move |_, ctx, path: String| {
            let path = binding_paths.write(ctx, path)?;
            std::fs::create_dir_all(&path).map_err(|e| io_error(&path, e))
        })?;

        let save_tiff = Binding::new("io", "save_tiff")
            .signature("(path: string [, frame: Frame])")
            .doc("Saves every part of `frame` (default: the shown image) as TIFF, like File → Save Image As Tiff.")
            .example("rx.io.save_tiff(\"/data/image.tif\", rx.frame.current())")
            .requires_scoped("fs-write");
        let binding_paths = paths.clone();
        reg.function(
            lua,
            ctx,
            save_tiff,
            move |lua, ctx, (path, frame): (String, Value)| {
                let path = binding_paths.write(ctx, path)?;
                frame_op(lua, ctx, "save_tiff", path, &frame)
            },
        )?;

        let save_gendc = Binding::new("io", "save_gendc")
            .signature("(path: string [, frame: Frame])")
            .doc("Saves `frame` (default: the shown image) as a GenDC container.")
            .example("rx.io.save_gendc(\"/data/image.gendc\")")
            .requires_scoped("fs-write");
        let binding_paths = paths.clone();
        reg.function(
            lua,
            ctx,
            save_gendc,
            move |lua, ctx, (path, frame): (String, Value)| {
                let path = binding_paths.write(ctx, path)?;
                frame_op(lua, ctx, "save_gendc", path, &frame)
            },
        )?;

        let export = Binding::new("io", "export")
            .signature("(path: string, format: string [, frame: Frame])")
            .doc("Exports `frame` (default: the shown image) as `bin`, `xyz` or `stl`, like File → Export Image.")
            .example("rx.io.export(\"/data/cloud.xyz\", \"xyz\")")
            .requires_scoped("fs-write");
        let binding_paths = paths.clone();
        reg.function(
            lua,
            ctx,
            export,
            move |lua, ctx, (path, format, frame): (String, String, Value)| {
                let path = with_extension(&path, &format, &["bin", "xyz", "stl"])?;
                let path = binding_paths.write(ctx, path)?;
                frame_op(lua, ctx, "export_image", path, &frame)
            },
        )?;

        let open_image = Binding::new("io", "open_image")
            .signature("(path: string): Frame")
            .doc("Opens a TIFF like File → Open Graphics File, shows it and returns it.")
            .example("local frame = rx.io.open_image(\"/data/image.tif\")")
            .requires_scoped("fs-read");
        let binding_paths = paths.clone();
        reg.function(lua, ctx, open_image, move |lua, ctx, path: String| {
            let path = binding_paths.read(ctx, path)?;
            image_op(ctx, "open_image", path)?;
            crate::api::frame::current(lua, ctx)
        })?;

        let open_gendc = Binding::new("io", "open_gendc")
            .signature("(path: string): Frame")
            .doc("Opens a GenDC container like File → Open GenDC Container, shows it and returns it.")
            .example("local frame = rx.io.open_gendc(\"/data/image.gendc\")")
            .requires_scoped("fs-read");
        let binding_paths = paths.clone();
        reg.function(lua, ctx, open_gendc, move |lua, ctx, path: String| {
            let path = binding_paths.read(ctx, path)?;
            image_op(ctx, "open_gendc", path)?;
            crate::api::frame::current(lua, ctx)
        })?;

        let show = Binding::new("io", "show")
            .signature("(frame: Frame)")
            .doc("Shows `frame` in the image view until the camera delivers a newer one.")
            .example("rx.io.show(rx.frame.current())");
        reg.function(lua, ctx, show, move |lua, ctx, frame: Value| {
            let frame = crate::api::frame::frame_of(lua, &frame)?;
            ctx.request("io", "show", Vec::new(), Some(Box::new(frame)), IO_TIMEOUT)?;
            Ok(())
        })?;

        let save_profile = Binding::new("io", "save_profile")
            .signature("(profile: table, path: string, format: string)")
            .doc("Exports a line profile as `csv` or `json` with the same schema as the GUI. The profile is a table `{name, color, points}` or `{series = {…}, plotOptions = …, rects = …}`.")
            .example("rx.io.save_profile({name = \"row\", points = {{0, 1}, {1, 2}}}, \"/data/profile.csv\", \"csv\")")
            .requires_scoped("fs-write");
        let binding_paths = paths.clone();
        reg.function(
            lua,
            ctx,
            save_profile,
            move |lua, ctx, (profile, path, format): (Value, String, String)| {
                let profile = HostValue::from_lua(lua, &profile)?;
                let path = with_extension(&path, &format, &["csv", "json"])?;
                let path = binding_paths.write(ctx, path)?;
                save_profile_file(&path, &format, profile)
            },
        )?;

        Ok(())
    }
}

/// The modules of this namespace, as [`crate::ScriptConfig::modules`] wants them.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![Arc::new(IoApi)]
}

fn io_error(path: &Path, error: std::io::Error) -> LuaError {
    LuaError::runtime(format!("{}: {error}", path.display()))
}

/// Sends an image/container request to the host, which runs the matching [`AppAction`].
/// How long the host may take for a file operation on a large frame.
const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// An image operation on `frame` (a `Frame` userdata) or, when it is nil, on the shown image.
fn frame_op(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    op: &str,
    path: PathBuf,
    frame: &Value,
) -> Result<(), LuaError> {
    if frame.is_nil() {
        return image_op(ctx, op, path);
    }
    let frame = crate::api::frame::frame_of(lua, frame)?;
    ctx.request(
        "io",
        op,
        vec![HostValue::Str(path.to_string_lossy().into())],
        Some(Box::new(frame)),
        IO_TIMEOUT,
    )?;
    Ok(())
}

fn image_op(ctx: &ScriptCtx, op: &str, path: PathBuf) -> Result<(), LuaError> {
    ctx.call(
        "io",
        op,
        vec![HostValue::Str(path.to_string_lossy().into())],
    )?;
    Ok(())
}

/// Appends `format` when `path` has no extension; a different extension is an error.
fn with_extension(path: &str, format: &str, allowed: &[&str]) -> Result<String, LuaError> {
    let format = format.to_ascii_lowercase();
    if !allowed.contains(&format.as_str()) {
        return Err(LuaError::runtime(format!(
            "unknown format '{format}' (use {})",
            allowed.join(", ")
        )));
    }
    let mut path = PathBuf::from(path);
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
    {
        None => {
            path.set_extension(format);
            Ok(path.to_string_lossy().into_owned())
        }
        Some(ext) if ext == format => Ok(path.to_string_lossy().into_owned()),
        Some(ext) => Err(LuaError::runtime(format!(
            "the path ends in .{ext}, not .{format}"
        ))),
    }
}

fn save_profile_file(path: &Path, format: &str, value: HostValue) -> Result<(), LuaError> {
    let (series, plot_options, rects) = profiles(value)?;
    let result = if format.eq_ignore_ascii_case("csv") {
        profile_export::save_csv(path, &series)
    } else {
        profile_export::save_json(path, &series, plot_options, &rects)
    };
    result.map_err(|e| LuaError::runtime(format!("{}: {e}", path.display())))
}

fn profiles(value: HostValue) -> Result<(Vec<Profile>, serde_json::Value, Vec<Rect>), LuaError> {
    match value {
        HostValue::Map(mut map) => match map.remove("series") {
            Some(series) => {
                let series = match series {
                    HostValue::List(items) => items
                        .iter()
                        .map(profile_from_value)
                        .collect::<Result<Vec<_>, _>>()?,
                    other => vec![profile_from_value(&other)?],
                };
                let options = map
                    .remove("plotOptions")
                    .or_else(|| map.remove("plot_options"))
                    .map(|v| serde_json::to_value(v).unwrap_or(serde_json::Value::Null))
                    .unwrap_or(serde_json::Value::Null);
                let rects = match map.remove("rects") {
                    Some(rects) => rects_from_value(&rects)?,
                    None => Vec::new(),
                };
                Ok((series, options, rects))
            }
            None => Ok((
                vec![profile_from_value(&HostValue::Map(map))?],
                serde_json::Value::Null,
                Vec::new(),
            )),
        },
        HostValue::List(items)
            if items
                .iter()
                .all(|item| matches!(item, HostValue::Map(map) if map.contains_key("points"))) =>
        {
            Ok((
                items
                    .iter()
                    .map(profile_from_value)
                    .collect::<Result<Vec<_>, _>>()?,
                serde_json::Value::Null,
                Vec::new(),
            ))
        }
        other => Ok((
            vec![Profile {
                name: "line".into(),
                color: [0, 0, 0],
                points: points_from_value(&other)?,
            }],
            serde_json::Value::Null,
            Vec::new(),
        )),
    }
}

fn profile_from_value(value: &HostValue) -> Result<Profile, LuaError> {
    let HostValue::Map(map) = value else {
        return Err(LuaError::runtime("a profile must be a table"));
    };
    Ok(Profile {
        name: map
            .get("name")
            .and_then(|v| match v {
                HostValue::Str(name) => Some(name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "line".into()),
        color: map
            .get("color")
            .map(color_from_value)
            .transpose()?
            .unwrap_or_default(),
        points: points_from_value(
            map.get("points")
                .ok_or_else(|| LuaError::runtime("a profile needs `points`"))?,
        )?,
    })
}

fn points_from_value(value: &HostValue) -> Result<Vec<[f64; 2]>, LuaError> {
    let HostValue::List(items) = value else {
        return Err(LuaError::runtime("`points` must be a list"));
    };
    items.iter().map(point_from_value).collect()
}

fn point_from_value(value: &HostValue) -> Result<[f64; 2], LuaError> {
    match value {
        HostValue::List(pair) if pair.len() >= 2 => Ok([number(&pair[0])?, number(&pair[1])?]),
        HostValue::Map(map) => Ok([
            number(
                map.get("x")
                    .ok_or_else(|| LuaError::runtime("a point needs `x`"))?,
            )?,
            number(
                map.get("y")
                    .ok_or_else(|| LuaError::runtime("a point needs `y`"))?,
            )?,
        ]),
        _ => Err(LuaError::runtime("a point must be `{x, y}`")),
    }
}

fn number(value: &HostValue) -> Result<f64, LuaError> {
    match value {
        HostValue::Int(v) => Ok(*v as f64),
        HostValue::Float(v) => Ok(*v),
        _ => Err(LuaError::runtime("a coordinate must be a number")),
    }
}

fn color_from_value(value: &HostValue) -> Result<[u8; 3], LuaError> {
    match value {
        HostValue::List(items) if items.len() == 3 => {
            let channel = |v: &HostValue| match v {
                HostValue::Int(v) => u8::try_from(*v)
                    .map_err(|_| LuaError::runtime("a colour channel must be 0–255")),
                HostValue::Float(v) if (0.0..=255.0).contains(v) => Ok(*v as u8),
                _ => Err(LuaError::runtime("a colour channel must be 0–255")),
            };
            Ok([
                channel(&items[0])?,
                channel(&items[1])?,
                channel(&items[2])?,
            ])
        }
        HostValue::Str(text) => {
            let text = text.trim_start_matches('#');
            if text.len() != 6 {
                return Err(LuaError::runtime("a colour string must be `#rrggbb`"));
            }
            let mut channels = [0u8; 3];
            for (i, channel) in channels.iter_mut().enumerate() {
                *channel = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
                    .map_err(|_| LuaError::runtime("a colour string must be `#rrggbb`"))?;
            }
            Ok(channels)
        }
        _ => Err(LuaError::runtime(
            "a colour must be `{r, g, b}` or `#rrggbb`",
        )),
    }
}

fn rects_from_value(value: &HostValue) -> Result<Vec<Rect>, LuaError> {
    let HostValue::List(items) = value else {
        return Err(LuaError::runtime("`rects` must be a list"));
    };
    items.iter().map(rect_from_value).collect()
}

fn rect_from_value(value: &HostValue) -> Result<Rect, LuaError> {
    let host_int = |value: Option<&HostValue>, name: &str| -> Result<i32, LuaError> {
        match value {
            Some(HostValue::Int(v)) => i32::try_from(*v)
                .map_err(|_| LuaError::runtime(format!("`{name}` is out of range"))),
            _ => Err(LuaError::runtime(format!("a rect needs `{name}`"))),
        }
    };
    match value {
        HostValue::List(items) if items.len() >= 4 => Ok(Rect {
            x: host_int(items.first(), "x")?,
            y: host_int(items.get(1), "y")?,
            width: host_int(items.get(2), "width")?,
            height: host_int(items.get(3), "height")?,
        }),
        HostValue::Map(map) => Ok(Rect {
            x: host_int(map.get("x"), "x")?,
            y: host_int(map.get("y"), "y")?,
            width: host_int(map.get("width"), "width")?,
            height: host_int(map.get("height"), "height")?,
        }),
        _ => Err(LuaError::runtime("a rect must be `{x, y, width, height}`")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::capability::{AllowAll, Capability, Denied, PermissionGate};
    use crate::host::{Origin, ScriptInfo};
    use crate::runtime::{ScriptConfig, ScriptRuntime};
    use crate::{HostSide, ScriptState};

    static NEXT: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rx-script-io-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn runtime() -> (ScriptRuntime, HostSide) {
        ScriptRuntime::new(ScriptConfig {
            modules: modules(),
            call_timeout: Duration::from_secs(5),
            ..Default::default()
        })
    }

    fn lua_string(path: &Path) -> String {
        format!("{:?}", path.to_string_lossy())
    }

    fn run(
        runtime: &ScriptRuntime,
        host: &HostSide,
        source: &str,
        gate: Arc<dyn PermissionGate>,
    ) -> (ScriptState, Vec<String>) {
        let script = runtime.spawn(source, Origin::Console, gate);
        let state = script.join();
        let output = host.output.try_iter().map(|o| o.text).collect();
        (state, output)
    }

    #[test]
    fn plain_files_round_trip_with_allow_all() {
        let (runtime, host) = runtime();
        let dir = temp_dir("plain");
        let file = dir.join("note.txt");
        let list = dir.join("list");
        let source = format!(
            "rx.io.mkdir({list})\n\
             rx.io.write_text({file}, 'hello')\n\
             rx.io.append_text({file}, ' world')\n\
             print(rx.io.read_text({file}))\n\
             print(rx.io.exists({file}))\n\
             print(table.concat(rx.io.list_dir({dir}), ','))",
            file = lua_string(&file),
            list = lua_string(&list),
            dir = lua_string(&dir),
        );
        let (state, output) = run(&runtime, &host, &source, Arc::new(AllowAll));
        assert_eq!(state, ScriptState::Finished, "{output:?}");
        assert_eq!(output, ["hello world", "true", "list,note.txt"]);
        std::fs::remove_dir_all(dir).ok();
    }

    struct Only(PathBuf);

    impl PermissionGate for Only {
        fn check(&self, _: &ScriptInfo, capability: &Capability) -> Result<(), Denied> {
            let scope = match capability {
                Capability::FsRead { scope } | Capability::FsWrite { scope } => scope,
                _ => {
                    return Err(Denied {
                        capability: capability.clone(),
                        reason: "not file access".into(),
                    })
                }
            };
            if scope.starts_with(&self.0) {
                Ok(())
            } else {
                Err(Denied {
                    capability: capability.clone(),
                    reason: "outside".into(),
                })
            }
        }
    }

    #[test]
    fn a_gate_that_allows_one_folder_denies_the_rest() {
        let (runtime, host) = runtime();
        let root = temp_dir("denied");
        let allowed = root.join("allowed");
        let outside = root.join("outside.txt");
        std::fs::create_dir_all(&allowed).unwrap();
        let gate: Arc<dyn PermissionGate> = Arc::new(Only(allowed.clone()));

        let source = format!(
            "rx.io.write_text({}, 'ok')",
            lua_string(&allowed.join("in.txt"))
        );
        let (state, output) = run(&runtime, &host, &source, gate.clone());
        assert_eq!(state, ScriptState::Finished, "{output:?}");
        assert_eq!(
            std::fs::read_to_string(allowed.join("in.txt")).unwrap(),
            "ok"
        );

        let source = format!("rx.io.write_text({}, 'no')", lua_string(&outside));
        let (state, output) = run(&runtime, &host, &source, gate);
        assert!(
            matches!(state, ScriptState::Failed(ref e) if e.contains("permission denied")),
            "{state:?} {output:?}"
        );
        assert!(!outside.exists());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn profile_tables_export_as_csv_and_json() {
        let (runtime, host) = runtime();
        let dir = temp_dir("profiles");
        let csv = dir.join("profile.csv");
        let json = dir.join("profile.json");
        let source = format!(
            "local p = {{ name = 'Range #1', color = '#ff0000', points = {{ {{0, 1}}, {{1, 2.5}} }} }}\n\
             rx.io.save_profile(p, {csv}, 'csv')\n\
             rx.io.save_profile(p, {json}, 'json')",
            csv = lua_string(&csv),
            json = lua_string(&json),
        );
        let (state, output) = run(&runtime, &host, &source, Arc::new(AllowAll));
        assert_eq!(state, ScriptState::Finished, "{output:?}");
        let csv = std::fs::read_to_string(csv).unwrap();
        assert!(
            csv.starts_with("line1-x,line1-y\n0.0000000000,1.0000000000"),
            "{csv}"
        );
        let json = std::fs::read_to_string(json).unwrap();
        assert!(
            json.contains("\"Range #1\"") && json.contains("\"#ff0000\""),
            "{json}"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
