//! Scripts against a mock host.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rx_script::{
    AllowAll, ApiModule, Binding, Capability, DenyAll, HookEvent, HostSide, HostValue, Lua,
    LuaError, Origin, OutputStream, PermissionGate, Registry, ScriptConfig, ScriptCtx,
    ScriptHandle, ScriptRuntime, ScriptState, SpawnOptions, UserData, UserDataMethods, Value,
};

/// Stands in for the modules of later issues.
struct TestApi;

struct Frame(Arc<Vec<u8>>);

impl UserData for Frame {
    fn add_methods(methods: &mut UserDataMethods<Self>) {
        methods.add_method("len", |this, ()| Ok(this.0.len() as i64));
    }
}

impl ApiModule for TestApi {
    fn name(&self) -> &'static str {
        "test"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), LuaError> {
        let ask = Binding::new("test", "ask")
            .signature("(value: any): any")
            .doc("Asks the host.");
        reg.function(lua, ctx, ask, |lua, ctx, value: Value| {
            let value = HostValue::from_lua(lua, &value)?;
            let reply = ctx.call("test", "ask", vec![value])?;
            reply
                .into_iter()
                .map(|value| value.into_lua(lua))
                .collect::<Result<Vec<_>, _>>()
        })?;

        let write = Binding::new("test", "write").requires(Capability::CameraWrite);
        reg.function(lua, ctx, write, |_, ctx, ()| {
            ctx.call("test", "write", vec![])?;
            Ok(())
        })?;

        let frame = Binding::new("test.frame", "get");
        reg.function(lua, ctx, frame, |lua, ctx, ()| {
            let timeout = Duration::from_secs(5);
            let (_, payload) = ctx.request("test", "frame", vec![], None, timeout)?;
            let frame = payload.and_then(|p| p.downcast::<Arc<Vec<u8>>>().ok());
            let frame = frame.ok_or_else(|| LuaError::runtime("no frame"))?;
            Ok(lua.create_userdata(Frame(*frame)))
        })?;

        // A minimal subscription: alive until the function returns false.
        let on = Binding::new("test", "on");
        reg.function(lua, ctx, on, |_, ctx, function: rx_script::Function| {
            let alive = std::cell::RefCell::new(Some(ctx.keep_alive()));
            ctx.on_event(move |lua, ctx, event| {
                let payload = event.payload.clone().into_lua(lua)?;
                let name = event.name.as_str();
                let result = ctx.call_function(lua, &function, (name, payload))?;
                if result.first() == Some(&Value::Boolean(false)) {
                    alive.take();
                }
                Ok(())
            });
            Ok(())
        })?;

        let each = Binding::new("test", "apply");
        reg.function(lua, ctx, each, |lua, ctx, function: rx_script::Function| {
            Ok(ctx.call_function(lua, &function, ())?)
        })?;
        reg.hook("tick", "counter: number");
        Ok(())
    }
}

fn runtime(config: ScriptConfig) -> (ScriptRuntime, HostSide) {
    ScriptRuntime::new(ScriptConfig {
        modules: vec![Arc::new(TestApi)],
        ..config
    })
}

fn spawn(runtime: &ScriptRuntime, source: &str) -> ScriptHandle {
    runtime.spawn(source, Origin::Console, Arc::new(AllowAll))
}

/// Runs a script that needs no host and returns its final state and output.
fn run(source: &str) -> (ScriptState, Vec<(OutputStream, String)>) {
    let (runtime, host) = runtime(ScriptConfig::default());
    let state = spawn(&runtime, source).join();
    let output = host.output.try_iter().map(|o| (o.stream, o.text));
    (state, output.collect())
}

fn stdout(source: &str) -> Vec<String> {
    let (state, output) = run(source);
    assert_eq!(state, ScriptState::Finished, "{output:?}");
    output.into_iter().map(|(_, text)| text).collect()
}

fn wait_for_output(host: &HostSide, text: &str) {
    let output = host.output.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(output.text, text);
}

fn event(name: &str, payload: i64) -> HookEvent {
    HookEvent {
        name: name.into(),
        payload: payload.into(),
    }
}

#[test]
fn captures_output() {
    let (state, output) = run("print('a', 1) print('b\\nc') rx.log('logged') warn('careful')");
    assert_eq!(state, ScriptState::Finished);
    let expected = [
        (OutputStream::Stdout, "a\t1"),
        (OutputStream::Stdout, "b"),
        (OutputStream::Stdout, "c"),
        (OutputStream::Stderr, "logged"),
        (OutputStream::Stderr, "Lua warning: careful"),
    ];
    assert_eq!(output, expected.map(|(s, t)| (s, t.to_owned())));
}

#[test]
fn core_functions() {
    let (runtime, host) = runtime(ScriptConfig::default());
    let options = SpawnOptions {
        args: vec!["x".into(), 2.into()],
        ..Default::default()
    };
    let source = "rx.sleep(5) print(rx.version, #rx.args, rx.args[1], rx.args[2])";
    let script = runtime.spawn_with(source, Origin::Editor, Arc::new(AllowAll), options);
    assert_eq!(script.join(), ScriptState::Finished);
    wait_for_output(&host, &format!("{}\t2\tx\t2", env!("CARGO_PKG_VERSION")));
}

#[test]
fn no_file_access() {
    let globals = "print(io, os.execute, package, require, dofile, loadfile, debug.getregistry)";
    assert_eq!(stdout(globals), [["nil"; 7].join("\t")]);
    let os = "for name in pairs(os) do print(name) end";
    assert_eq!(stdout(os), ["exit"]);
}

#[test]
fn os_exit_ends_the_script_with_a_code() {
    for (source, code) in [
        ("os.exit()", 0),
        ("os.exit(false)", 1),
        ("rx.exit(3)", 3),
        // Neither protected calls nor coroutines continue after it.
        ("pcall(os.exit, 4) print('no')", 4),
        ("coroutine.wrap(function() os.exit(5) end)() print('no')", 5),
        (
            "local t <close> = setmetatable({}, {__close = function() print('no') end}) os.exit(6)",
            6,
        ),
    ] {
        let (runtime, host) = runtime(ScriptConfig::default());
        let script = runtime.spawn(source, Origin::Console, Arc::new(AllowAll));
        let start = Instant::now();
        while script.state() == ScriptState::Running {
            assert!(start.elapsed() < Duration::from_secs(10), "{source}");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(script.state(), ScriptState::Finished, "{source}");
        assert_eq!(script.exit_code(), Some(code), "{source}");
        assert_eq!(host.output.try_iter().count(), 0, "{source}");
    }
    let (state, _) = run("os.exit('x')");
    assert!(matches!(state, ScriptState::Failed(e) if e.contains("must be an integer")));
}

#[test]
fn errors_have_position_and_traceback() {
    let (state, output) = run("local function f()\n  error('boom')\nend\nf()");
    let ScriptState::Failed(error) = state else {
        panic!("{state:?}")
    };
    assert!(
        error.starts_with("console:2: boom\nstack traceback:"),
        "{error}"
    );
    assert!(error.contains("console:4:"), "{error}");
    assert_eq!(output, [(OutputStream::Error, error)]);

    let (state, _) = run("x = = 1");
    assert!(matches!(state, ScriptState::Failed(e) if e.starts_with("console:1:")));
}

#[test]
fn binding_errors_point_to_the_script() {
    let output = stdout("\nprint(pcall(function()\n rx.sleep('x')\nend))");
    assert!(output[0].starts_with("false\tconsole:3: "), "{output:?}");
    let output = stdout("print(pcall(rx.sleep, coroutine.create(print)))");
    assert!(output[0].contains("thread"), "{output:?}");
}

#[test]
fn stops_whatever_the_script_does() {
    for source in [
        "print('go') while true do end",
        "print('go') while true do pcall(function() while true do end end) end",
        "print('go') while true do xpcall(function() while true do end end, function() while true do end end) end",
        "print('go') while true do coroutine.resume(coroutine.create(function() while true do end end)) end",
        "print('go') local x <close> = setmetatable({}, {__close = function() while true do end end}) while true do end",
        "setmetatable({}, {__gc = function() print('go') while true do end end})",
        "print('go') while true do pcall(rx.sleep, 1e6) end",
        "print('go') while true do pcall(rx.test.ask, 1) end",
        "rx.test.on(print) print('go')",
    ] {
        let (runtime, host) = runtime(ScriptConfig::default());
        let script = spawn(&runtime, source);
        wait_for_output(&host, "go");
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(script.state(), ScriptState::Running, "{source}");
        let start = Instant::now();
        script.stop();
        assert_eq!(script.join(), ScriptState::Stopped, "{source}");
        let time = start.elapsed();
        assert!(time < Duration::from_millis(100), "{source}: {time:?}");
    }
}

#[test]
fn memory_limit() {
    let (runtime, _host) = runtime(ScriptConfig {
        memory_limit: 4 << 20,
        ..Default::default()
    });
    let script = spawn(&runtime, "local t = {} while true do t[#t + 1] = {} end");
    let state = script.join();
    assert!(
        matches!(&state, ScriptState::Failed(e) if e.contains("not enough memory")),
        "{state:?}"
    );
}

#[test]
fn request_and_reply() {
    let (runtime, host) = runtime(ScriptConfig::default());
    let script = spawn(
        &runtime,
        "local r, n = rx.test.ask({a = {1, 2}}) print(r.a[2], n) print(pcall(rx.test.ask))",
    );
    let request = host.requests.recv().unwrap();
    assert_eq!((request.ns.as_str(), request.op.as_str()), ("test", "ask"));
    assert_eq!(request.script, script.info().id);
    // Answered later and from another thread.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        let mut values = request.args;
        values.push(7.into());
        request.reply.ok(values);
    });
    wait_for_output(&host, "2\t7");
    host.requests.recv().unwrap().unsupported();
    assert_eq!(script.join(), ScriptState::Finished);
    wait_for_output(&host, "false\t'test.ask' is not supported here");
}

#[test]
fn typed_payload_becomes_userdata() {
    let (runtime, host) = runtime(ScriptConfig::default());
    let script = spawn(&runtime, "print(rx.test.frame.get():len())");
    let request = host.requests.recv().unwrap();
    let frame = Arc::new(vec![0u8; 12]);
    request.reply.send(Ok((vec![], Some(Box::new(frame)))));
    assert_eq!(script.join(), ScriptState::Finished);
    wait_for_output(&host, "12");
}

#[test]
fn host_timeout_and_shutdown() {
    let (runtime, host) = runtime(ScriptConfig {
        call_timeout: Duration::from_millis(20),
        ..Default::default()
    });
    let script = spawn(&runtime, "print(pcall(rx.test.ask, 1))");
    wait_for_output(&host, "false\tthe application did not answer in time");
    script.join();

    let (runtime, host) = self::runtime(ScriptConfig::default());
    let HostSide { requests, output } = host;
    let script = spawn(&runtime, "for _ = 1, 2 do print(pcall(rx.test.ask, 1)) end");
    while requests.is_empty() {
        std::thread::yield_now();
    }
    drop(requests); // with the request still queued
    assert_eq!(script.join(), ScriptState::Finished);
    let lines: Vec<_> = output.try_iter().map(|o| o.text).collect();
    assert_eq!(lines, ["false\tthe application is not available"; 2]);
}

#[test]
fn gate_denies_before_the_host_is_asked() {
    let (runtime, host) = runtime(ScriptConfig::default());
    let gate: Arc<dyn PermissionGate> = Arc::new(DenyAll);
    let script = runtime.spawn("rx.test.write()", Origin::Console, gate);
    let state = script.join();
    assert!(
        matches!(&state, ScriptState::Failed(e) if e.contains("permission denied: camera-write")),
        "{state:?}"
    );
    assert!(host.requests.is_empty());
}

#[test]
fn events_keep_the_script_alive_and_errors_do_not_end_it() {
    let (runtime, host) = runtime(ScriptConfig::default());
    let script = spawn(
        &runtime,
        "rx.test.on(function(name, n)
           rx.sleep(1)
           if n == 2 then error('bad') end
           print(name, n)
           return n < 3
         end)
         print('ready')",
    );
    wait_for_output(&host, "ready");
    for n in 1..=3 {
        assert!(script.deliver(event("tick", n)));
    }
    assert_eq!(script.join(), ScriptState::Finished);
    let output: Vec<_> = host.output.try_iter().collect();
    assert_eq!(output[0].text, "tick\t1");
    assert_eq!(output[1].stream, OutputStream::Error);
    assert!(output[1].text.contains("bad\nstack traceback:"));
    assert_eq!(output[2].text, "tick\t3");
}

#[test]
fn sleep_handles_events() {
    let (runtime, host) = runtime(ScriptConfig::default());
    let script = spawn(
        &runtime,
        "local seen rx.test.on(function(_, n) seen = n return false end)
         print('ready') while not seen do rx.sleep(1) end print(seen)",
    );
    wait_for_output(&host, "ready");
    script.deliver(event("tick", 5));
    assert_eq!(script.join(), ScriptState::Finished);
    wait_for_output(&host, "5");
}

#[test]
fn bindings_work_in_coroutines_and_callbacks() {
    let output = stdout(
        "local co = coroutine.wrap(function(a)
           rx.sleep(0)
           local b = coroutine.yield(a + 1)
           rx.sleep(0)
           return b * 2
         end)
         print(co(1), co(10))
         print(select('#', coroutine.resume(coroutine.create(function() end))))
         print(rx.test.apply(function() rx.sleep(0) return 'cb' end))
         print(pcall(rx.test.apply, function() error('inner', 0) end))
         local t = setmetatable({}, {__index = function(_, k) rx.sleep(0) return k end})
         print(t.key)
         for v in function(_, c) rx.sleep(0) if not c then return 1 end end do print(v) end
         print((('x'):gsub('x', function() rx.log('anywhere') end)))
         local function deep() return rx.test.apply(deep) end
         print(pcall(deep))",
    );
    let expected = [
        "2\t20",
        "1",
        "cb",
        "false\tinner",
        "key",
        "1",
        "anywhere",
        "x",
    ];
    assert_eq!(output[..8], expected);
    assert!(
        output[8].contains("too many nested callbacks"),
        "{output:?}"
    );
}

#[test]
fn registry_export() {
    let (runtime, _host) = runtime(ScriptConfig::default());
    let registry = runtime.registry().unwrap();
    let json = registry.to_json();
    let bindings = json["bindings"].as_array().unwrap();
    let find = |name| bindings.iter().find(|b| b["name"] == name).unwrap();
    assert_eq!(find("ask")["ns"], "test");
    assert_eq!(find("ask")["signature"], "(value: any): any");
    assert_eq!(find("ask")["capability"], serde_json::Value::Null);
    assert_eq!(find("write")["capability"], "camera-write");
    assert_eq!(json["hooks"][0]["name"], "tick");

    let markdown = registry.to_markdown();
    for text in [
        "## `rx`\n",
        "### `rx.sleep(ms: number)`",
        "## `rx.test`\n",
        "Asks the host.",
        "Needs permission: `camera-write`",
        "- `tick`: counter: number",
    ] {
        assert!(markdown.contains(text), "{text} missing in:\n{markdown}");
    }
}

#[test]
fn modules_cannot_replace_each_other() {
    let modules: Vec<Arc<dyn ApiModule>> = vec![Arc::new(TestApi), Arc::new(TestApi)];
    let (runtime, _host) = ScriptRuntime::new(ScriptConfig {
        modules,
        ..Default::default()
    });
    let error = runtime.registry().unwrap_err();
    assert!(
        error.message.contains("rx.test.ask is registered twice"),
        "{error}"
    );
}

#[test]
fn keeps_the_return_values() {
    let (runtime, _host) = runtime(ScriptConfig::default());
    let script = spawn(&runtime, "return 1, nil, {a = 'x'}, print");
    while script.state() == ScriptState::Running {
        std::thread::sleep(Duration::from_millis(1));
    }
    let returned = script.returned();
    let table = HostValue::Map([("a".to_string(), "x".into())].into());
    assert_eq!(returned[..3], [1.into(), HostValue::Nil, table]);
    assert!(matches!(&returned[3], HostValue::Str(s) if s.contains("function")));
}
