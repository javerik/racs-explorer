//! `rx.on` and friends against a mock host.

use std::sync::Arc;
use std::time::Duration;

use rx_script::api::hooks::{HooksApi, REQUEST};
use rx_script::{
    AllowAll, HookDoc, HookEvent, HostSide, HostValue, Origin, OutputStream, ScriptConfig,
    ScriptHandle, ScriptRuntime, ScriptState,
};

const WAIT: Duration = Duration::from_secs(10);

fn start(source: &str) -> (ScriptRuntime, HostSide, ScriptHandle) {
    let hooks = ["tick", "before_tick"].map(|name| HookDoc {
        name: name.into(),
        payload: "n: integer".into(),
    });
    let (runtime, host) = ScriptRuntime::new(ScriptConfig {
        modules: vec![Arc::new(HooksApi {
            hooks: hooks.into(),
        })],
        ..Default::default()
    });
    let script = runtime.spawn(source, Origin::Console, Arc::new(AllowAll));
    (runtime, host, script)
}

/// Answers the next request; returns its operation and arguments.
fn answer(host: &HostSide) -> (String, Vec<HostValue>) {
    let req = host.requests.recv_timeout(WAIT).expect("a request");
    assert_eq!(req.ns, "hooks");
    req.reply.ok(vec![]);
    (req.op, req.args)
}

fn expect(host: &HostSide, op: &str, name: &str) {
    assert_eq!(answer(host), (op.to_string(), vec![name.into()]));
}

fn tick(name: &str, n: i64) -> HookEvent {
    let mut fields = vec![("n".to_string(), n.into())];
    if name.starts_with("before_") {
        fields.push((REQUEST.into(), n.into()));
    }
    HookEvent {
        name: name.into(),
        payload: HostValue::Map(fields.into_iter().collect()),
    }
}

fn line(host: &HostSide) -> String {
    host.output.recv_timeout(WAIT).expect("output").text
}

#[test]
fn on_and_off() {
    let (_runtime, host, script) = start(
        "local a, b
         a = rx.on('tick', function(ev) print('a', ev.n) end)
         b = rx.on('tick', function(ev)
           print('b', ev.n)
           if ev.n == 2 then print(rx.off(a), rx.off(a)) rx.off(b) end
         end)",
    );
    // One subscription at the host for both functions.
    expect(&host, "subscribe", "tick");
    script.deliver(tick("tick", 1));
    script.deliver(tick("tick", 2));
    let lines: Vec<_> = (0..5).map(|_| line(&host)).collect();
    assert_eq!(lines, ["a\t1", "b\t1", "a\t2", "b\t2", "true\tfalse"]);
    expect(&host, "unsubscribe", "tick");
    // Nothing keeps the script alive any more.
    assert_eq!(script.join(), ScriptState::Finished);
}

#[test]
fn once_ends_the_script_after_one_event() {
    let (_runtime, host, script) = start("rx.once('tick', function(ev) print(ev.n) end)");
    expect(&host, "subscribe", "tick");
    script.deliver(tick("tick", 7));
    assert_eq!(line(&host), "7");
    expect(&host, "unsubscribe", "tick");
    assert_eq!(script.join(), ScriptState::Finished);
}

#[test]
fn before_hooks_answer() {
    let (_runtime, host, script) = start(
        "rx.on('before_tick', function(ev)
           assert(ev.request == nil)
           if ev.n == 1 then return false, 'not now' end
           if ev.n == 2 then error('broken') end
         end)",
    );
    expect(&host, "subscribe", "before_tick");
    let reply = |n: i64, allow: bool, reason: HostValue| {
        script.deliver(tick("before_tick", n));
        let args = vec![n.into(), allow.into(), reason];
        assert_eq!(answer(&host), ("veto_reply".to_string(), args));
    };
    reply(1, false, "not now".into());
    reply(2, true, HostValue::Nil);
    reply(3, true, HostValue::Nil);
    let error = host.output.recv_timeout(WAIT).unwrap();
    assert_eq!(error.stream, OutputStream::Error);
    assert!(error.text.contains("broken"), "{}", error.text);
    assert_eq!(script.state(), ScriptState::Running);
}

#[test]
fn hooks_are_listed_and_checked() {
    let (_runtime, host, script) = start(
        "for _, h in ipairs(rx.hooks()) do print(h.name, h.payload) end
         print(pcall(rx.on, 'tock', print))",
    );
    assert_eq!(line(&host), "tick\tn: integer");
    assert_eq!(line(&host), "before_tick\tn: integer");
    assert!(line(&host).contains("unknown hook 'tock'"));
    assert_eq!(script.join(), ScriptState::Finished);
}

#[test]
fn a_script_with_hooks_waits_for_events_after_its_main_chunk() {
    let (_runtime, host, script) = start(
        "rx.on('tick', function(ev) print('tick', ev.n) end)
         print('main done')",
    );
    expect(&host, "subscribe", "tick");
    assert_eq!(line(&host), "main done");
    let start = std::time::Instant::now();
    while !script.waits_for_events() {
        assert!(start.elapsed() < WAIT, "never waited for events");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(script.deliver(tick("tick", 3)));
    assert_eq!(line(&host), "tick\t3");
    script.stop();
    assert!(!script.waits_for_events());
}

#[test]
fn a_script_without_hooks_never_waits_for_events() {
    let (_runtime, _host, script) = start("rx.sleep(50)");
    assert!(!script.waits_for_events());
    assert_eq!(script.join(), ScriptState::Finished);
}
