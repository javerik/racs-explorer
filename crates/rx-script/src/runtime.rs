//! [`ScriptRuntime`] starts scripts on their own threads; [`ScriptHandle`] controls one of them.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use rust_lua::{Error, InterruptHandle, Lua, StdLib, Value};

use crate::capability::{DenyAll, PermissionGate};
use crate::core_api;
use crate::ctx::{Links, ScriptCtx, ScriptError};
use crate::host::{
    HookEvent, HostRequest, Origin, OutputStream, ScriptId, ScriptInfo, ScriptOutput,
};
use crate::registry::{ApiModule, Registry};
use crate::value::HostValue;

/// Lines of output that may wait for the host before a script has to wait.
const OUTPUT_CAPACITY: usize = 10_000;
/// Events that may wait for a script before [`ScriptHandle::deliver`] refuses more.
const INBOX_CAPACITY: usize = 1024;
/// Deeply nested Lua calls use the Rust stack.
const STACK_SIZE: usize = 16 << 20;

/// Settings shared by all scripts of a [`ScriptRuntime`].
#[derive(Clone)]
pub struct ScriptConfig {
    /// The namespaces scripts get in addition to the core functions.
    pub modules: Vec<Arc<dyn ApiModule>>,
    /// Lua memory per script, in bytes.
    pub memory_limit: usize,
    /// How long [`ScriptCtx::call`] waits for the host.
    pub call_timeout: Duration,
    /// Called from script threads after a request, output or state change, e.g. to request a repaint.
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            modules: Vec::new(),
            memory_limit: 256 << 20,
            call_timeout: Duration::from_secs(30),
            wake: Arc::new(|| {}),
        }
    }
}

/// What the host drains, every frame or on its own thread.
#[derive(Debug)]
pub struct HostSide {
    pub requests: Receiver<HostRequest>,
    /// Bounded: scripts wait when it is full. Drop it to discard all output.
    pub output: Receiver<ScriptOutput>,
}

#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    /// Shown to the user and in error messages; by default made from the origin.
    pub name: Option<String>,
    /// `rx.args`
    pub args: Vec<HostValue>,
    /// `rx.io.data_dir()`; by default made from the origin.
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptState {
    Running,
    /// Also after `os.exit`, see [`ScriptHandle::exit_code`].
    Finished,
    /// Error message with traceback.
    Failed(String),
    Stopped,
}

pub struct ScriptRuntime {
    config: ScriptConfig,
    requests: Sender<HostRequest>,
    output: Sender<ScriptOutput>,
}

impl ScriptRuntime {
    pub fn new(config: ScriptConfig) -> (Self, HostSide) {
        let (requests, host_requests) = unbounded();
        let (output, host_output) = bounded(OUTPUT_CAPACITY);
        let runtime = Self {
            config,
            requests,
            output,
        };
        let host = HostSide {
            requests: host_requests,
            output: host_output,
        };
        (runtime, host)
    }

    /// Runs a chunk on a new thread.
    pub fn spawn(
        &self,
        source: impl Into<String>,
        origin: Origin,
        gate: Arc<dyn PermissionGate>,
    ) -> ScriptHandle {
        self.spawn_with(source, origin, gate, SpawnOptions::default())
    }

    pub fn spawn_with(
        &self,
        source: impl Into<String>,
        origin: Origin,
        gate: Arc<dyn PermissionGate>,
        options: SpawnOptions,
    ) -> ScriptHandle {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let info = ScriptInfo {
            id: ScriptId(NEXT_ID.fetch_add(1, Ordering::Relaxed)),
            name: options.name.unwrap_or_else(|| default_name(&origin)),
            origin,
        };
        let (inbox, events) = bounded(INBOX_CAPACITY);
        let (stop, stopped) = bounded(0);
        let mut links = self.links(gate, events, stopped);
        links.data_dir = options.data_dir;
        let control = Arc::new(Control {
            state: Mutex::new(ScriptState::Running),
            returned: Mutex::default(),
            waits_for_events: AtomicBool::new(false),
            stop: Mutex::new(Some(stop)),
            interrupt: OnceLock::new(),
            exit_code: OnceLock::new(),
        });

        let source = source.into();
        let thread = std::thread::Builder::new()
            .name(format!("script {}", info.id))
            .stack_size(STACK_SIZE)
            .spawn({
                let (config, control, info) = (self.config.clone(), control.clone(), info.clone());
                move || run_thread(&config, &control, info, links, &source, options.args)
            });
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(error) => {
                *lock(&control.state) =
                    ScriptState::Failed(format!("cannot start the script thread: {error}"));
                None
            }
        };
        ScriptHandle {
            info,
            control,
            inbox,
            thread,
        }
    }

    /// Everything scripts can use, for the API reference. Installs the modules into a temporary
    /// Lua state.
    pub fn registry(&self) -> Result<Registry, ScriptError> {
        let info = ScriptInfo {
            id: ScriptId(0),
            name: "registry".into(),
            origin: Origin::Console,
        };
        let (_inbox, events) = bounded(0);
        let (_stop, stopped) = bounded(0);
        let ctx = ScriptCtx::new(info, self.links(Arc::new(DenyAll), events, stopped));
        let mut lua = new_lua(&self.config);
        let registry = install(&mut lua, &ctx, &self.config, Vec::new());
        ctx.clear();
        registry
    }

    fn links(
        &self,
        gate: Arc<dyn PermissionGate>,
        inbox: Receiver<HookEvent>,
        stop: Receiver<()>,
    ) -> Links {
        Links {
            gate,
            requests: self.requests.clone(),
            output: self.output.clone(),
            inbox,
            stop,
            wake: self.config.wake.clone(),
            call_timeout: self.config.call_timeout,
            data_dir: None,
        }
    }
}

fn default_name(origin: &Origin) -> String {
    match origin {
        Origin::Console => "console".into(),
        Origin::Editor => "editor".into(),
        Origin::File(path) => path.display().to_string(),
        Origin::Plugin { id, .. } => id.clone(),
        Origin::Agent { client } => format!("agent {client}"),
    }
}

struct Control {
    state: Mutex<ScriptState>,
    returned: Mutex<Vec<HostValue>>,
    /// The main chunk has returned and open windows or hooks keep the script running.
    waits_for_events: AtomicBool,
    /// Dropped to stop the script: wakes everything that waits on the script thread.
    stop: Mutex<Option<Sender<()>>>,
    interrupt: OnceLock<InterruptHandle>,
    /// Set before `state` is.
    exit_code: OnceLock<i32>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Controls a script from any thread. Dropping it stops the script.
pub struct ScriptHandle {
    info: ScriptInfo,
    control: Arc<Control>,
    inbox: Sender<HookEvent>,
    thread: Option<JoinHandle<()>>,
}

impl ScriptHandle {
    pub fn info(&self) -> &ScriptInfo {
        &self.info
    }

    pub fn state(&self) -> ScriptState {
        lock(&self.control.state).clone()
    }

    /// What the main chunk returned; empty until then. Values that are not plain data (functions,
    /// userdata, …) are described as text.
    pub fn returned(&self) -> Vec<HostValue> {
        lock(&self.control.returned).clone()
    }

    /// The main chunk has returned, and the script runs on only for its windows and hooks: it
    /// handles their events until they are closed and removed, or it is stopped.
    pub fn waits_for_events(&self) -> bool {
        self.control.waits_for_events.load(Ordering::Acquire)
            && self.state() == ScriptState::Running
            && !self.stop_requested()
    }

    /// The code the script passed to `os.exit`, if it ended that way.
    pub fn exit_code(&self) -> Option<i32> {
        self.control.exit_code.get().copied()
    }

    /// Whether the script was asked to stop (it may still be running).
    pub fn stop_requested(&self) -> bool {
        lock(&self.control.stop).is_none()
    }

    /// Queues an event for the script. Never blocks; `false` if the script ended or is too far
    /// behind, and the event was dropped.
    pub fn deliver(&self, event: HookEvent) -> bool {
        self.inbox.try_send(event).is_ok()
    }

    /// Events the script has not started to handle.
    pub fn queued(&self) -> usize {
        self.inbox.len()
    }

    /// Asks the script to stop and returns at once. The script cannot catch this.
    pub fn stop(&self) {
        if lock(&self.control.stop).take().is_none() || self.state() != ScriptState::Running {
            return;
        }
        if let Some(interrupt) = self.control.interrupt.get() {
            interrupt.interrupt();
        }
        // An interrupt ends only the code that runs now; finalizers and `__close` handlers may
        // follow, so repeat it until the thread is done.
        let control = self.control.clone();
        let _ = std::thread::Builder::new()
            .name(format!("stop script {}", self.info.id))
            .spawn(move || {
                while *lock(&control.state) == ScriptState::Running {
                    if let Some(interrupt) = control.interrupt.get() {
                        interrupt.interrupt();
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
    }

    /// Waits for the script to end. Not for the GUI thread.
    pub fn join(mut self) -> ScriptState {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.state()
    }
}

impl Drop for ScriptHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_thread(
    config: &ScriptConfig,
    control: &Control,
    info: ScriptInfo,
    links: Links,
    source: &str,
    args: Vec<HostValue>,
) {
    let ctx = ScriptCtx::new(info, links);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut lua = new_lua(config);
        let _ = control.interrupt.set(lua.interrupt_handle());
        run_script(&mut lua, &ctx, config, control, source, args)
        // `lua` is dropped here: its finalizers still count as running.
    }));
    ctx.clear();
    let state = match result {
        _ if ctx.exit_code().is_some() => ScriptState::Finished,
        _ if ctx.stopped() => ScriptState::Stopped,
        Ok(Ok(())) => ScriptState::Finished,
        Ok(Err(error)) => ScriptState::Failed(error.to_string()),
        Err(_) => ScriptState::Failed("internal error: the script thread panicked".into()),
    };
    if let ScriptState::Failed(error) = &state {
        ctx.output(OutputStream::Error, error.clone());
    }
    if let Some(code) = ctx.exit_code() {
        let _ = control.exit_code.set(code);
    }
    *lock(&control.state) = state;
    (config.wake)();
}

fn run_script(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    config: &ScriptConfig,
    control: &Control,
    source: &str,
    args: Vec<HostValue>,
) -> Result<(), ScriptError> {
    lua.set_stdout(line_writer(ctx, OutputStream::Stdout));
    lua.set_stderr(line_writer(ctx, OutputStream::Stderr));
    install(lua, ctx, config, args)?;
    let name = match &ctx.info().origin {
        Origin::File(path) => format!("@{}", path.display()),
        _ => format!("={}", ctx.info().name),
    };
    let main = lua.load(source).set_name(name).into_function()?;
    let returned = ctx.call_function(lua, &main, ())?;
    let plain = |v: &Value| HostValue::from_lua(lua, v).unwrap_or_else(|_| v.to_string().into());
    *lock(&control.returned) = returned.iter().map(plain).collect();
    drop(returned);
    if ctx.keeps_running() {
        control.waits_for_events.store(true, Ordering::Release);
    }
    ctx.idle(lua);
    Ok(())
}

/// A state without `io`, `os` (but see `core_api`) and `package`; the prelude removes the rest of the file access.
fn new_lua(config: &ScriptConfig) -> Lua {
    let libs = [
        StdLib::Base,
        StdLib::Coroutine,
        StdLib::String,
        StdLib::Table,
        StdLib::Math,
        StdLib::Utf8,
        StdLib::Debug,
    ];
    Lua::builder()
        .libs(libs)
        .memory_limit(config.memory_limit)
        .build()
}

fn install(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    config: &ScriptConfig,
    args: Vec<HostValue>,
) -> Result<Registry, ScriptError> {
    ctx.load_prelude(lua)?;
    let rx = lua.create_table();
    lua.set_global("rx", rx)?;
    let mut registry = Registry::default();
    core_api::install(lua, ctx, &mut registry, args)?;
    for module in &config.modules {
        module
            .install(lua, ctx, &mut registry)
            .map_err(|e| Error::runtime(format!("module '{}': {e}", module.name())))?;
    }
    ctx.set_hooks(registry.hooks.clone());
    Ok(registry)
}

/// Collects the pieces Lua writes into lines.
fn line_writer(ctx: &ScriptCtx, stream: OutputStream) -> impl FnMut(&[u8]) + 'static {
    let ctx = ctx.clone();
    let mut line = Vec::new();
    move |bytes| {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(part);
            if line.last() == Some(&b'\n') {
                line.pop();
                ctx.output(stream, String::from_utf8_lossy(&line));
                line.clear();
            }
        }
    }
}
