//! [`ScriptCtx`]: what bindings use on the script thread, and the driver that runs Lua functions.

use std::cell::{Cell, OnceCell, RefCell};
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, select, Receiver, Sender, TrySendError};
use rust_lua::{Error, ErrorKind, Function, IntoLua, IntoLuaMulti, Lua, Value};

use crate::capability::{Capability, Denied, PermissionGate};
use crate::host::{
    HookEvent, HostError, HostReply, HostRequest, OutputStream, Payload, ReplySender, ScriptInfo,
    ScriptOutput,
};
use crate::registry::HookDoc;
use crate::value::HostValue;

/// Bindings that call Lua functions that call bindings …: each level uses the Rust stack.
const MAX_CALL_DEPTH: usize = 32;

/// An uncaught error of a Lua function. `Display` includes the traceback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    pub message: String,
    pub traceback: Option<String>,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        match &self.traceback {
            Some(traceback) => write!(f, "\n{traceback}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for ScriptError {}

impl From<Error> for ScriptError {
    fn from(error: Error) -> Self {
        Self {
            message: error.message().into(),
            traceback: error.traceback().map(Into::into),
        }
    }
}

impl From<ScriptError> for Error {
    fn from(error: ScriptError) -> Self {
        Error::runtime(error.message)
    }
}

impl From<HostError> for Error {
    fn from(error: HostError) -> Self {
        Error::runtime(error.to_string())
    }
}

impl From<Denied> for Error {
    fn from(error: Denied) -> Self {
        Error::runtime(error.to_string())
    }
}

type Handler = Rc<dyn Fn(&mut Lua, &ScriptCtx, Vec<Value>) -> Result<Vec<Value>, Error>>;
type Dispatcher = Rc<dyn Fn(&mut Lua, &ScriptCtx, &HookEvent) -> Result<(), ScriptError>>;

/// The channels that connect a script thread to the outside.
pub(crate) struct Links {
    pub gate: Arc<dyn PermissionGate>,
    pub requests: Sender<HostRequest>,
    pub output: Sender<ScriptOutput>,
    pub inbox: Receiver<HookEvent>,
    /// Disconnected when the script is to stop; never carries a message.
    pub stop: Receiver<()>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
    pub call_timeout: Duration,
    /// [`SpawnOptions::data_dir`](crate::SpawnOptions::data_dir)
    pub data_dir: Option<PathBuf>,
}

struct Inner {
    info: ScriptInfo,
    links: Links,
    /// `bind` and `start` of `prelude.lua`.
    glue: OnceCell<(Function, Function)>,
    /// Every hook of the installed modules.
    hooks: OnceCell<Vec<HookDoc>>,
    handlers: RefCell<Vec<Handler>>,
    dispatchers: RefCell<Vec<Dispatcher>>,
    dispatching: Cell<bool>,
    depth: Cell<usize>,
    /// Set once the script called `os.exit`.
    exit_code: Cell<Option<i32>>,
    alive: Rc<()>,
}

/// The script as seen by its bindings. Cheap to clone; stays on the script thread.
#[derive(Clone)]
pub struct ScriptCtx(Rc<Inner>);

/// Keeps the script running after its main chunk returned, until dropped.
#[derive(Debug, Clone)]
pub struct KeepAlive(#[allow(dead_code)] Rc<()>);

impl ScriptCtx {
    pub(crate) fn new(info: ScriptInfo, links: Links) -> Self {
        Self(Rc::new(Inner {
            info,
            links,
            glue: OnceCell::new(),
            hooks: OnceCell::new(),
            handlers: RefCell::default(),
            dispatchers: RefCell::default(),
            dispatching: Cell::new(false),
            depth: Cell::new(0),
            exit_code: Cell::new(None),
            alive: Rc::new(()),
        }))
    }

    /// The data folder chosen when the script was started.
    pub(crate) fn data_dir(&self) -> Option<&Path> {
        self.0.links.data_dir.as_deref()
    }

    pub(crate) fn load_prelude(&self, lua: &mut Lua) -> Result<(), Error> {
        let ctx = self.clone();
        let interrupt = lua.interrupt_handle();
        let rearm = lua.create_function(move |()| {
            if ctx.stopped() {
                interrupt.interrupt();
            }
            Ok(())
        });
        let prelude = lua
            .load(include_str!("prelude.lua"))
            .set_name("=[rx]")
            .into_function()?;
        let glue = prelude.call(lua, rearm)?;
        let _ = self.0.glue.set(glue);
        Ok(())
    }

    /// Drops the registered closures, which may hold this context themselves.
    pub(crate) fn clear(&self) {
        self.0.handlers.take();
        self.0.dispatchers.take();
    }

    fn glue(&self) -> Result<&(Function, Function), Error> {
        let glue = self.0.glue.get();
        glue.ok_or_else(|| Error::runtime("the script prelude is not loaded"))
    }

    pub fn info(&self) -> &ScriptInfo {
        &self.0.info
    }

    pub(crate) fn set_hooks(&self, hooks: Vec<HookDoc>) {
        let _ = self.0.hooks.set(hooks);
    }

    /// The hooks all modules registered. Empty while modules are installed.
    pub fn hooks(&self) -> &[HookDoc] {
        self.0.hooks.get().map_or(&[], Vec::as_slice)
    }

    /// Ends the script when the current binding returns; no more Lua code of it runs.
    pub(crate) fn exit(&self, code: i32) {
        self.0.exit_code.set(Some(code));
    }

    pub(crate) fn exit_code(&self) -> Option<i32> {
        self.0.exit_code.get()
    }

    /// Whether the script was asked to stop or ended itself. Long-running bindings should check this.
    pub fn stopped(&self) -> bool {
        self.exit_code().is_some()
            || self.0.links.stop.try_recv() == Err(crossbeam_channel::TryRecvError::Disconnected)
    }

    /// Asks the permission gate; may block until the user decided.
    pub fn require(&self, capability: &Capability) -> Result<(), Denied> {
        self.0.links.gate.check(&self.0.info, capability)
    }

    /// Writes to the script's output. Waits if the host does not keep up.
    pub fn output(&self, stream: OutputStream, text: impl Into<String>) {
        let links = &self.0.links;
        let output = ScriptOutput {
            script: self.0.info.id,
            stream,
            text: text.into(),
        };
        if let Err(TrySendError::Full(output)) = links.output.try_send(output) {
            select! {
                send(links.output, output) -> _ => {}
                recv(links.stop) -> _ => {}
            }
        }
        (links.wake)();
    }

    /// Asks the host to do something and waits for the result values.
    pub fn call(
        &self,
        ns: &str,
        op: &str,
        args: Vec<HostValue>,
    ) -> Result<Vec<HostValue>, HostError> {
        let timeout = self.0.links.call_timeout;
        Ok(self.request(ns, op, args, None, timeout)?.0)
    }

    /// Like [`call`](Self::call) with typed payloads and its own timeout.
    pub fn request(
        &self,
        ns: &str,
        op: &str,
        args: Vec<HostValue>,
        payload: Option<Payload>,
        timeout: Duration,
    ) -> HostReply {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let links = &self.0.links;
        let (reply, answer) = bounded(1);
        let request = HostRequest {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            script: self.0.info.id,
            ns: ns.into(),
            op: op.into(),
            args,
            payload,
            reply: ReplySender(reply),
        };
        links
            .requests
            .send(request)
            .map_err(|_| HostError::Closed)?;
        (links.wake)();
        select! {
            recv(answer) -> reply => reply.unwrap_or(Err(HostError::Closed)),
            recv(links.stop) -> _ => Err(HostError::Stopped),
            default(timeout) => Err(HostError::Timeout),
        }
    }

    /// Keeps the script running while it has subscriptions, windows, ….
    pub fn keep_alive(&self) -> KeepAlive {
        KeepAlive(self.0.alive.clone())
    }

    /// Registers a receiver for every [`HookEvent`]. Events arrive while the script sleeps and after
    /// its main chunk returned, one at a time. Errors are reported and do not end the script.
    pub fn on_event(
        &self,
        f: impl Fn(&mut Lua, &ScriptCtx, &HookEvent) -> Result<(), ScriptError> + 'static,
    ) {
        self.0.dispatchers.borrow_mut().push(Rc::new(f));
    }

    /// A Lua function that runs `f` in the driver, with access to the Lua state. Kept until the script
    /// ends, so create functions once, not per call.
    pub fn create_function(
        &self,
        lua: &mut Lua,
        f: impl Fn(&mut Lua, &ScriptCtx, Vec<Value>) -> Result<Vec<Value>, Error> + 'static,
    ) -> Result<Function, Error> {
        let id = self.0.handlers.borrow().len();
        self.0.handlers.borrow_mut().push(Rc::new(f));
        self.glue()?.0.call(lua, id)
    }

    /// Calls a Lua function. Use this instead of [`Function::call`], which cannot run functions that
    /// use bindings.
    pub fn call_function(
        &self,
        lua: &mut Lua,
        function: &Function,
        args: impl IntoLuaMulti,
    ) -> Result<Vec<Value>, ScriptError> {
        let depth = self.0.depth.get();
        if depth >= MAX_CALL_DEPTH {
            return Err(Error::runtime("too many nested callbacks").into());
        }
        self.0.depth.set(depth + 1);
        let result = self.drive(lua, function, args);
        self.0.depth.set(depth);
        result
    }

    fn drive(
        &self,
        lua: &mut Lua,
        function: &Function,
        args: impl IntoLuaMulti,
    ) -> Result<Vec<Value>, ScriptError> {
        let step: Function = self.glue()?.1.call(lua, (function,))?;
        let mut input = args.into_lua_multi()?;
        loop {
            if self.exit_code().is_some() {
                return Err(Error::from(HostError::Stopped).into());
            }
            let output = match step.call::<Vec<Value>>(lua, input) {
                Ok(output) => output,
                // An argument with no Rust equivalent (a coroutine): the binding call fails.
                Err(error) if error.kind() == ErrorKind::Conversion => {
                    input = vec![Value::Boolean(false), error.message().into_lua()?];
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if self.stopped() {
                return Err(Error::from(HostError::Stopped).into());
            }
            let mut output = output.into_iter();
            let kind = output.next();
            match kind.as_ref().and_then(Value::as_str) {
                Some("done") => return Ok(output.collect()),
                Some("call") => {
                    input = match self.run_handler(lua, output) {
                        Ok(mut results) => {
                            results.insert(0, Value::Boolean(true));
                            results
                        }
                        Err(error) => vec![Value::Boolean(false), error.message().into_lua()?],
                    };
                }
                Some("yield") => {
                    // `coroutine.yield()` outside the script's own coroutines handles events.
                    self.pump(lua, Instant::now()).map_err(Error::from)?;
                    input = Vec::new();
                }
                _ => {
                    let mut text =
                        || Some(String::from_utf8_lossy(output.next()?.as_bytes()?).into());
                    return Err(ScriptError {
                        message: text().unwrap_or_default(),
                        traceback: text(),
                    });
                }
            }
        }
    }

    fn run_handler(
        &self,
        lua: &mut Lua,
        mut args: impl Iterator<Item = Value>,
    ) -> Result<Vec<Value>, Error> {
        let handler = match args.next() {
            Some(Value::Integer(id)) => self.0.handlers.borrow().get(id as usize).cloned(),
            _ => None,
        };
        let handler = handler.ok_or_else(|| Error::runtime("unknown function"))?;
        handler(lua, self, args.collect())
    }

    /// Dispatches the events that are waiting and those that arrive before `until`.
    ///
    /// Inside an event receiver it only waits: events are handled one at a time.
    pub fn pump(&self, lua: &mut Lua, until: Instant) -> Result<(), HostError> {
        let links = &self.0.links;
        if self.0.dispatching.get() {
            let left = until.saturating_duration_since(Instant::now());
            return match links.stop.recv_timeout(left) {
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => Ok(()),
                _ => Err(HostError::Stopped),
            };
        }
        // Bounded, so that a steady flow of events cannot hold up the script beyond `until`.
        let mut waiting = links.inbox.len();
        loop {
            if self.stopped() {
                return Err(HostError::Stopped);
            }
            let left = until.saturating_duration_since(Instant::now());
            if waiting == 0 && left.is_zero() {
                return Ok(());
            }
            waiting = waiting.saturating_sub(1);
            select! {
                recv(links.inbox) -> event => {
                    self.dispatch(lua, &event.map_err(|_| HostError::Stopped)?);
                }
                recv(links.stop) -> _ => return Err(HostError::Stopped),
                default(left) => return Ok(()),
            }
        }
    }

    /// Handles events until `done`, which is checked after each of them. Not for event receivers.
    pub fn pump_until(&self, lua: &mut Lua, done: impl Fn() -> bool) -> Result<(), HostError> {
        if self.0.dispatching.get() {
            let message = "cannot wait for events while handling one";
            return Err(HostError::Failed(message.into()));
        }
        let links = &self.0.links;
        while !done() {
            select! {
                recv(links.inbox) -> event => {
                    self.dispatch(lua, &event.map_err(|_| HostError::Stopped)?);
                }
                recv(links.stop) -> _ => return Err(HostError::Stopped),
            }
        }
        Ok(())
    }

    /// Open windows or hooks keep the script alive after its main chunk.
    pub(crate) fn keeps_running(&self) -> bool {
        Rc::strong_count(&self.0.alive) > 1 && !self.stopped()
    }

    /// Dispatches events until nothing keeps the script alive or it is stopped.
    pub(crate) fn idle(&self, lua: &mut Lua) {
        let links = &self.0.links;
        while self.keeps_running() {
            select! {
                recv(links.inbox) -> event => match event {
                    Ok(event) => self.dispatch(lua, &event),
                    Err(_) => return,
                },
                recv(links.stop) -> _ => return,
            }
        }
    }

    fn dispatch(&self, lua: &mut Lua, event: &HookEvent) {
        let dispatchers = self.0.dispatchers.borrow().clone();
        self.0.dispatching.set(true);
        for dispatcher in dispatchers {
            if let Err(error) = dispatcher(lua, self, event) {
                if !self.stopped() {
                    self.output(OutputStream::Error, error.to_string());
                }
            }
        }
        self.0.dispatching.set(false);
    }
}
