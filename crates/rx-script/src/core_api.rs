//! The functions every script has: `rx.version`, `rx.args`, `rx.log`, `rx.sleep` and `rx.exit`.

use std::time::{Duration, Instant};

use rust_lua::{Error, IntoLua, Lua, Table, Value};

use crate::ctx::ScriptCtx;
use crate::host::OutputStream;
use crate::registry::{Binding, Registry};
use crate::value::HostValue;

pub(crate) fn install(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    args: Vec<HostValue>,
) -> Result<(), Error> {
    let version = Binding::new("", "version")
        .signature(": string")
        .doc("Version of racs-explorer.")
        .example("print(rx.version)");
    reg.constant(lua, version, env!("CARGO_PKG_VERSION").into_lua()?)?;

    let arguments = Binding::new("", "args")
        .signature(": table")
        .doc("Arguments the script was started with.")
        .example("print(rx.args[1])");
    let args = HostValue::List(args).into_lua(lua)?;
    reg.constant(lua, arguments, args)?;

    let log = Binding::new("", "log")
        .signature("(msg: string)")
        .doc("Writes a message to the script log.")
        .example("rx.log(\"camera opened\")");
    reg.native(lua, ctx, log, |ctx, msg: rust_lua::Value| {
        let text = match msg.as_bytes() {
            Some(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            None => msg.to_string(),
        };
        ctx.output(OutputStream::Stderr, text);
        Ok(())
    })?;

    let sleep = Binding::new("", "sleep")
        .signature("(ms: number)")
        .doc("Waits and handles events meanwhile. `rx.sleep(0)` only handles waiting events.")
        .example("rx.sleep(500)");
    reg.function(lua, ctx, sleep, |lua, ctx, ms: f64| {
        let until = Duration::try_from_secs_f64(ms / 1000.0)
            .ok()
            .and_then(|time| Instant::now().checked_add(time))
            .ok_or_else(|| Error::runtime("the time must be a positive number of milliseconds"))?;
        Ok(ctx.pump(lua, until)?)
    })?;

    let exit = Binding::new("", "exit")
        .signature("(code: integer|boolean|nil)")
        .doc("Ends the script, not the application. With `--headless`, `code` becomes the exit code of the process. Also available as `os.exit`.")
        .example("if not rx.camera.snapshot() then rx.exit(3) end");
    reg.function(lua, ctx, exit, |_, ctx, code: Value| {
        let code = match code {
            Value::Nil | Value::Boolean(true) => Some(0),
            Value::Boolean(false) => Some(1),
            Value::Integer(code) => i32::try_from(code).ok(),
            _ => None,
        };
        ctx.exit(code.ok_or_else(|| Error::runtime("the exit code must be an integer"))?);
        Ok(())
    })?;
    // The rest of `os` is not available to scripts.
    let rx: Table = lua.get_global("rx")?;
    let exit: Value = rx.get(lua, "exit")?;
    let os = lua.create_table();
    os.set(lua, "exit", exit)?;
    lua.set_global("os", os)
}
