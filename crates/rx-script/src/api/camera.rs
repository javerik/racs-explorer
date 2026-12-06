//! `rx.camera`: the camera the application has open. Scripts and the GUI share one session.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rust_lua::{Error, Lua, Value};

use crate::capability::Capability;
use crate::ctx::ScriptCtx;
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

/// The camera answers one command after the other, and some (configurations, files) take long.
const WAIT: Duration = Duration::from_secs(300);
/// Longest `timeout_ms` a script may ask for.
const MAX_TIMEOUT_MS: i64 = 3_600_000;

pub struct CameraApi;

/// Asks the host; `extra_ms` is how long the command itself may take on top of [`WAIT`].
fn ask(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    op: &str,
    args: Vec<HostValue>,
    extra_ms: i64,
) -> Result<Value, Error> {
    let timeout = WAIT + Duration::from_millis(extra_ms.unsigned_abs());
    let (values, _) = ctx.request("camera", op, args, None, timeout)?;
    values.into_iter().next().unwrap_or_default().into_lua(lua)
}

/// The fields `names` of an optional table, in that order; any other field is an error.
fn options<const N: usize>(
    lua: &mut Lua,
    table: &Value,
    names: [&str; N],
) -> Result<[HostValue; N], Error> {
    let mut found = [const { HostValue::Nil }; N];
    match HostValue::from_lua(lua, table)? {
        HostValue::Nil => {}
        HostValue::List(items) if items.is_empty() => {}
        HostValue::Map(entries) => {
            for (key, value) in entries {
                let i = names.iter().position(|n| *n == key);
                let i = i.ok_or_else(|| Error::runtime(format!("unknown option '{key}'")))?;
                found[i] = value;
            }
        }
        _ => {
            let names = names.join(", ");
            return Err(Error::runtime(format!("expected a table with {names}")));
        }
    }
    Ok(found)
}

/// An optional whole number from `min` to `max`: for the host, and as a number (0 if missing).
fn int_arg(name: &str, value: &HostValue, min: i64, max: i64) -> Result<(HostValue, i64), Error> {
    let number = match value {
        HostValue::Nil => return Ok((HostValue::Nil, 0)),
        HostValue::Int(i) => Some(*i),
        HostValue::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => Some(*f as i64),
        _ => None,
    };
    number
        .filter(|n| (min..=max).contains(n))
        .map(|n| (n.into(), n))
        .ok_or_else(|| Error::runtime(format!("{name} must be a number from {min} to {max}")))
}

/// Absolute and without `..`, so that a permission for a directory covers exactly what is below it.
fn full_path(path: &str) -> Result<PathBuf, Error> {
    let path = std::path::absolute(Path::new(path))
        .map_err(|e| Error::runtime(format!("'{path}': {e}")))?;
    let mut full = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(full.pop()),
            Component::CurDir => {}
            part => full.push(part),
        }
    }
    Ok(full)
}

fn path_arg(path: &Path) -> Result<HostValue, Error> {
    let text = path.to_str();
    Ok(text
        .ok_or_else(|| Error::runtime("the path is not valid UTF-8"))?
        .into())
}

impl ApiModule for CameraApi {
    fn name(&self) -> &'static str {
        "camera"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        session(lua, ctx, reg)?;
        features(lua, ctx, reg)?;
        acquisition(lua, ctx, reg)?;
        files(lua, ctx, reg)
    }
}

fn session(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
    let b = Binding::new("camera", "discover")
        .signature("{timeout_ms: number?, loopback: boolean?}: table[]")
        .doc(
            "Searches the network. Every device has `id`, `vendor`, `model`, `serial`, `version`, \
             `ip`, `mac` and `nic` (the network interface it was found on).",
        )
        .example("for _, device in ipairs(rx.camera.discover{timeout_ms = 1000, loopback = true}) do print(device.ip) end");
    reg.function(lua, ctx, b, |lua, ctx, opts: Value| {
        let [timeout, loopback] = options(lua, &opts, ["timeout_ms", "loopback"])?;
        let (timeout, ms) = int_arg("timeout_ms", &timeout, 1, MAX_TIMEOUT_MS)?;
        if !matches!(loopback, HostValue::Nil | HostValue::Bool(_)) {
            return Err(Error::runtime("loopback must be true or false"));
        }
        ask(lua, ctx, "discover", vec![timeout, loopback], ms)
    })?;

    let b = Binding::new("camera", "open")
        .signature("(device: string): table")
        .doc(
            "Opens a camera by IP address, or by id, MAC or serial number if it was discovered; \
             `\"fake\"` is the built-in fake camera. Closes the camera that was open. Returns the \
             same as `rx.camera.info()`.",
        )
        .example("local cam = rx.camera.open(\"192.168.10.101\")");
    reg.function(lua, ctx, b, |lua, ctx, device: String| {
        ask(lua, ctx, "open", vec![device.into()], 0)
    })?;

    for (name, signature, doc, example) in [
        (
            "close",
            "()",
            "Closes the camera. Not while live.",
            "rx.camera.close()",
        ),
        (
            "is_open",
            "(): boolean",
            "Whether a camera is open.",
            "if not rx.camera.is_open() then rx.camera.open(\"fake\") end",
        ),
    ] {
        simple(lua, ctx, reg, name, signature, doc, example)?;
    }
    Ok(())
}

/// A function without parameters.
fn simple(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    name: &'static str,
    signature: &str,
    doc: &str,
    example: &str,
) -> Result<(), Error> {
    let b = Binding::new("camera", name)
        .signature(signature)
        .doc(doc)
        .example(example);
    reg.function(lua, ctx, b, move |lua, ctx, ()| {
        ask(lua, ctx, name, vec![], 0)
    })
}

fn features(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
    let b = Binding::new("camera", "info")
        .signature("(feature: string?): table")
        .doc(
            "Without a name: the open camera (`vendor`, `model`, `serial`, `version`, `mac`, `ip`, \
             `key`, `live`). With the name of a feature: `name`, `display_name`, `type`, \
             `category`, `visibility`, `access` (`RO`, `WO` or `RW`), `description`, `unit`, \
             `min`, `max`, `inc`, `entries` (each with `name`, `display_name`, `value`, \
             `available`), `available`, `locked` and the current `value`.",
        )
        .example("local width = rx.camera.info(\"Width\")\nprint(width.value, width.min, width.max)");
    reg.function(lua, ctx, b, |lua, ctx, name: Option<String>| {
        let name = name.map_or(HostValue::Nil, Into::into);
        ask(lua, ctx, "info", vec![name], 0)
    })?;

    let b = Binding::new("camera", "get")
        .signature("(feature: string): any")
        .doc("Reads a feature from the camera; nil if it has no value now.")
        .example("local gain = rx.camera.get(\"Gain\")");
    reg.function(lua, ctx, b, |lua, ctx, name: String| {
        ask(lua, ctx, "get", vec![name.into()], 0)
    })?;

    let b = Binding::new("camera", "set")
        .signature("(feature: string, value: number|boolean|string)")
        .doc(
            "Writes a feature; enumerations take the name of the entry. Restarts the live image \
             if the camera needs it.",
        )
        .example("rx.camera.set(\"ExposureTime\", 5000)")
        .requires(Capability::CameraWrite);
    reg.function(lua, ctx, b, |lua, ctx, (name, value): (String, Value)| {
        let value = HostValue::from_lua(lua, &value)?;
        ask(lua, ctx, "set", vec![name.into(), value], 0)
    })?;

    let b = Binding::new("camera", "execute")
        .signature("(feature: string)")
        .doc("Executes a command feature.")
        .example("rx.camera.execute(\"TriggerSoftware\")")
        .requires(Capability::CameraWrite);
    reg.function(lua, ctx, b, |lua, ctx, name: String| {
        ask(lua, ctx, "execute", vec![name.into()], 0)
    })?;

    let b = Binding::new("camera", "list")
        .signature("{category: string?, visibility: string?}: table[]")
        .doc(
            "The features, or those below a category. `visibility`: `Beginner`, `Expert` or `Guru` \
             (default, all of them). Every feature has `name`, `display_name`, `type`, \
             `category`, `visibility` and `access`.",
        )
        .example("local features = rx.camera.list{category = \"Scan3dControl\", visibility = \"guru\"}");
    reg.function(lua, ctx, b, |lua, ctx, opts: Value| {
        let args = options(lua, &opts, ["category", "visibility"])?;
        ask(lua, ctx, "list", args.into(), 0)
    })?;

    let b = Binding::new("camera", "search")
        .signature("(text: string): table[]")
        .doc("The features with `text` in their name, like `rx.camera.list`.")
        .example("local found = rx.camera.search(\"exposure\")");
    reg.function(lua, ctx, b, |lua, ctx, text: String| {
        ask(lua, ctx, "search", vec![text.into()], 0)
    })
}

fn acquisition(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
    let b = Binding::new("camera", "start")
        .signature("{packet_size: number?}")
        .doc("Starts the live image. Without `packet_size` the preferences decide.")
        .example("rx.camera.start{packet_size = 1500}");
    reg.function(lua, ctx, b, |lua, ctx, opts: Value| {
        let [size] = options(lua, &opts, ["packet_size"])?;
        let (size, _) = int_arg("packet_size", &size, 576, 65535)?;
        ask(lua, ctx, "start", vec![size], 0)
    })?;

    let b = Binding::new("camera", "snapshot")
        .signature("{timeout_ms: number?}: boolean")
        .doc(
            "Grabs a single image and waits for it; false if none arrived in time. Without \
             `timeout_ms` the preferences decide.",
        )
        .example("if rx.camera.snapshot{timeout_ms = 5000} then\n  local frame = rx.frame.current()\nend");
    reg.function(lua, ctx, b, |lua, ctx, opts: Value| {
        let [timeout] = options(lua, &opts, ["timeout_ms"])?;
        let (timeout, ms) = int_arg("timeout_ms", &timeout, 1, MAX_TIMEOUT_MS)?;
        ask(lua, ctx, "snapshot", vec![timeout], ms)
    })?;

    for (name, signature, doc, example) in [
        ("stop", "()", "Stops the live image.", "rx.camera.stop()"),
        (
            "is_live",
            "(): boolean",
            "Whether the live image runs.",
            "print(rx.camera.is_live())",
        ),
        (
            "stats",
            "(): table",
            "The last live image or snapshot: `running`, `frames`, `corrupt` (frames), \
             `frame_rate` (Hz) and `bandwidth` (MiB/s).",
            "local stats = rx.camera.stats()\nprint(stats.frame_rate, stats.bandwidth)",
        ),
    ] {
        simple(lua, ctx, reg, name, signature, doc, example)?;
    }
    Ok(())
}

fn files(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
    let b = Binding::new("camera", "save_config")
        .signature("(path: string): string[]")
        .doc("Saves the camera configuration (.cfg) and returns messages. Not while live.")
        .example("rx.camera.save_config(\"/data/camera.cfg\")")
        .requires_scoped("fs-write");
    reg.function(lua, ctx, b, |lua, ctx, path: String| {
        let path = full_path(&path)?;
        let arg = path_arg(&path)?;
        ctx.require(&Capability::FsWrite { scope: path })?;
        ask(lua, ctx, "save_config", vec![arg], 0)
    })?;

    let b = Binding::new("camera", "load_config")
        .signature("(path: string): string[]")
        .doc(
            "Loads a camera configuration (.cfg) and returns warnings. Not while live. Also needs \
             `fs-read` for the file.",
        )
        .example("rx.camera.load_config(\"/data/camera.cfg\")")
        .requires(Capability::CameraWrite);
    reg.function(lua, ctx, b, |lua, ctx, path: String| {
        let path = full_path(&path)?;
        let arg = path_arg(&path)?;
        ctx.require(&Capability::FsRead { scope: path })?;
        ask(lua, ctx, "load_config", vec![arg], 0)
    })?;

    simple(
        lua,
        ctx,
        reg,
        "files",
        "(): string[]",
        "Names of the files the camera gives access to.",
        "local names = rx.camera.files()",
    )?;

    let b = Binding::new("camera", "download")
        .signature("(file: string, path: string)")
        .doc(
            "Saves one of `rx.camera.files()` as a local file. Not while live. Also needs `fs-write` \
             for the local file.",
        )
        .example("rx.camera.download(\"UserSetCurrent\", \"/data/camera.bin\")")
        .requires(Capability::CameraFiles);
    reg.function(lua, ctx, b, |lua, ctx, (file, path): (String, String)| {
        let path = full_path(&path)?;
        let arg = path_arg(&path)?;
        ctx.require(&Capability::FsWrite { scope: path })?;
        ask(lua, ctx, "download", vec![file.into(), arg], 0)
    })?;

    let b = Binding::new("camera", "upload")
        .signature("(file: string, path: string)")
        .doc(
            "Sends a local file to the camera as one of `rx.camera.files()`. Not while live. Also \
             needs `camera-write`, and `fs-read` for the local file.",
        )
        .example("rx.camera.upload(\"UserSetCurrent\", \"/data/camera.bin\")")
        .requires(Capability::CameraFiles);
    reg.function(lua, ctx, b, |lua, ctx, (file, path): (String, String)| {
        let path = full_path(&path)?;
        let arg = path_arg(&path)?;
        ctx.require(&Capability::CameraWrite)?;
        ctx.require(&Capability::FsRead { scope: path })?;
        ask(lua, ctx, "upload", vec![file.into(), arg], 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_leave_their_directory() {
        let dir = std::env::temp_dir();
        let path = dir.join("a").join("..").join(".").join("b.cfg");
        assert_eq!(
            full_path(path.to_str().unwrap()).unwrap(),
            dir.join("b.cfg")
        );
        assert!(full_path("b.cfg").unwrap().is_absolute());
        assert!(full_path("").is_err());
    }

    #[test]
    fn options_are_checked() {
        let mut lua = Lua::new();
        let mut opts = |source: &str| {
            let table = lua.eval::<Value>(source).unwrap();
            options(&mut lua, &table, ["timeout_ms"]).map_err(|e| e.message().to_string())
        };
        assert_eq!(opts("return nil").unwrap(), [HostValue::Nil]);
        assert_eq!(opts("return {}").unwrap(), [HostValue::Nil]);
        assert_eq!(opts("return {timeout_ms = 5}").unwrap(), [5.into()]);
        assert!(opts("return {timeout = 5}")
            .unwrap_err()
            .contains("'timeout'"));
        assert!(opts("return 5").unwrap_err().contains("timeout_ms"));
    }

    #[test]
    fn numbers_are_checked() {
        let int = |value| int_arg("n", &value, 1, 10).map(|(arg, _)| arg);
        assert_eq!(int(HostValue::Nil).unwrap(), HostValue::Nil);
        assert_eq!(int(5.0.into()).unwrap(), 5.into());
        for bad in [HostValue::Int(11), 1.5.into(), "5".into()] {
            assert!(int(bad).is_err());
        }
    }
}
