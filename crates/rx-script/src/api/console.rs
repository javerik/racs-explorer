//! The session behind the Lua console: a read-eval-print loop that keeps its globals and goes on
//! handling events while it waits for input.
//!
//! The host sends each submitted line as an [`INPUT`] event. Host request (namespace `console`):
//! `prompt(incomplete)` when the session waits for a line; `incomplete` if the last statement goes on.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use rust_lua::{Error, Function, Lua};

use crate::ctx::ScriptCtx;
use crate::host::{Origin, OutputStream};
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

/// Name of the event that carries a line of input.
pub const INPUT: &str = "console_input";

/// Main chunk of a console session.
pub const SESSION: &str = "rx.console.run()";

/// Results stay in Lua: some values (coroutines) have no Rust equivalent.
const EVAL: &str = "
local print, select = print, select
local function show(...)
  if select('#', ...) > 0 then print(...) end
end
return function(f) show(f()) end";

pub struct ConsoleApi;

impl ApiModule for ConsoleApi {
    fn name(&self) -> &'static str {
        "console"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let lines = Rc::new(RefCell::new(VecDeque::new()));
        let queue = lines.clone();
        ctx.on_event(move |_, _, event| {
            if let (INPUT, HostValue::Str(line)) = (event.name.as_str(), &event.payload) {
                queue.borrow_mut().push_back(line.clone());
            }
            Ok(())
        });

        let eval = lua.load(EVAL).set_name("=[console]").into_function()?;
        let eval: Function = eval.call(lua, ())?;
        let running = Cell::new(false);
        let run = Binding::new("console", "run")
            .doc("Runs the lines typed into the Lua console. Only for the console itself.")
            .example("-- Internal: the console session calls rx.console.run() itself.");
        reg.function(lua, ctx, run, move |lua, ctx, ()| {
            if ctx.info().origin != Origin::Console || running.replace(true) {
                return Err(Error::runtime("only the Lua console can do this"));
            }
            session(lua, ctx, &lines, &eval)
        })
    }
}

/// Runs until the script is stopped.
fn session(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    lines: &RefCell<VecDeque<String>>,
    eval: &Function,
) -> Result<(), Error> {
    let mut source = String::new();
    let mut incomplete = false;
    loop {
        // Only shows the prompt, so a host that is busy for long does not matter.
        let _ = ctx.call("console", "prompt", vec![incomplete.into()]);
        ctx.pump_until(lua, || !lines.borrow().is_empty())?;
        let line = lines.borrow_mut().pop_front().unwrap_or_default();
        let prompt = if incomplete { ">>" } else { ">" };
        ctx.output(OutputStream::Stdout, format!("{prompt} {line}"));
        if incomplete {
            source.push('\n');
        }
        source.push_str(&line);

        let compiled = compile(lua, &source);
        incomplete = matches!(&compiled, Err(e) if is_incomplete(e.message()));
        if incomplete {
            continue;
        }
        source.clear();
        let result = match compiled {
            Ok(f) => ctx.call_function(lua, eval, (f,)).map(drop),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = result {
            if ctx.stopped() {
                return Err(error.into());
            }
            ctx.output(OutputStream::Error, error.to_string());
        }
    }
}

/// An expression, else statements.
fn compile(lua: &mut Lua, source: &str) -> Result<Function, Error> {
    let expression = format!("return {source}");
    if let Ok(f) = lua.load(expression).set_name("=console").into_function() {
        return Ok(f);
    }
    lua.load(source).set_name("=console").into_function()
}

fn is_incomplete(syntax_error: &str) -> bool {
    syntax_error.trim_end_matches('\'').ends_with("<eof>")
}
