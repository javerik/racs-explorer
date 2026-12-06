//! `rx.ui` against a mock host that keeps the trees but draws nothing.

use std::sync::Arc;
use std::time::Duration;

use rx_script::api::ui::{apply, UiApi, UiEvent, UiNode, UiPatch};
use rx_script::{
    DenyAll, HostRequest, HostSide, HostValue, Origin, ScriptConfig, ScriptHandle, ScriptRuntime,
    ScriptState,
};

struct Host {
    side: HostSide,
    script: ScriptHandle,
    windows: Vec<(i64, UiNode)>,
    /// Number of patches received.
    patches: usize,
    pending: Option<HostRequest>,
}

impl Host {
    fn run(source: &str) -> Self {
        let (runtime, side) = ScriptRuntime::new(ScriptConfig {
            modules: vec![Arc::new(UiApi)],
            ..Default::default()
        });
        Self {
            script: runtime.spawn(source, Origin::Console, Arc::new(DenyAll)),
            side,
            windows: Vec::new(),
            patches: 0,
            pending: None,
        }
    }

    /// Answers requests until the script prints something or ends, and returns its output.
    fn line(&mut self) -> String {
        for _ in 0..5000 {
            let request = self.pending.take();
            let request = request.or_else(|| self.side.requests.try_recv().ok());
            // What the script printed before its request comes first.
            if let Ok(line) = self.side.output.recv_timeout(Duration::from_millis(1)) {
                self.pending = request;
                return line.text;
            }
            if let Some(request) = request {
                self.answer(request);
            }
        }
        panic!("no output, the script is {:?}", self.script.state());
    }

    fn answer(&mut self, req: HostRequest) {
        let payload = req.payload;
        match (req.op.as_str(), &req.args[0]) {
            ("open", HostValue::Int(instance)) => {
                let tree = payload.unwrap().downcast().unwrap();
                self.windows.push((*instance, *tree));
            }
            ("patch", HostValue::Str(id)) => {
                let patches = payload.unwrap().downcast::<Vec<UiPatch>>().unwrap();
                self.patches += patches.len();
                let window = self.windows.iter_mut().find(|w| w.1.id == *id).unwrap();
                patches.into_iter().for_each(|p| apply(&mut window.1, p));
            }
            ("close", HostValue::Str(id)) => self.windows.retain(|w| w.1.id != *id),
            other => panic!("{other:?}"),
        }
        req.reply.ok(vec![]);
    }

    fn event(&self, id: &str, event: &str, value: HostValue) {
        let (instance, tree) = &self.windows[0];
        let event = UiEvent {
            window: tree.id.clone(),
            instance: *instance,
            id: id.into(),
            event: event.into(),
            value,
        };
        assert!(self.script.deliver(event.into_hook()));
    }
}

#[test]
fn events_reach_handlers_and_values() {
    let mut host = Host::run(
        "local w
         w = rx.ui.window{id = 'w', on_close = function() print('closed', w:value('s')) end,
           children = {
             rx.ui.slider{id = 's', value = 1, on_change = function(v) print(v, w:value('s')) end},
             rx.ui.button{id = 'b', on_click = function()
               w:update('b', {text = 'again', on_click = function() print('second') end})
               print('first')
             end},
           }}
         print(rx.ui.get('w') == w, rx.ui.get('x'))",
    );
    assert_eq!(host.line(), "true\tnil");
    host.event("s", "change", 2.5.into());
    assert_eq!(host.line(), "2.5\t2.5");
    host.event("b", "click", HostValue::Nil);
    assert_eq!(host.line(), "first");
    assert_eq!(host.windows[0].1.find("b").unwrap().text("text"), "again");
    host.event("b", "click", HostValue::Nil);
    assert_eq!(host.line(), "second");
    host.event("w", "close", HostValue::Nil);
    assert_eq!(host.line(), "closed\tnil");
    // Nothing keeps the script alive any more.
    assert_eq!(host.script.join(), ScriptState::Finished);
}

#[test]
fn set_children_sends_differences() {
    let mut host = Host::run(
        "local ui = rx.ui
         local w = ui.window{id = 'w'}
         local function show(text, n)
           local children = {ui.label{text = text}, ui.checkbox{value = nil}}
           for i = 1, n do children[#children + 1] = ui.separator{} end
           w:set_children('w', children)
         end
         show('a', 0) print(1)
         show('a', 0) print(2)
         show('b', 0) print(3)
         show('b', 1) print(4)
         w:close()
         print(w:update('w', {title = 'x'}), w:set_children('w', {}), w:value('w'))",
    );
    let mut patches = || {
        host.line();
        host.patches
    };
    assert_eq!([patches(), patches(), patches(), patches()], [1, 1, 2, 3]);
    assert_eq!(host.windows[0].1.children.len(), 3);
    assert_eq!(host.line(), "false\tfalse\tnil");
    assert!(host.windows.is_empty());
}

#[test]
fn mistakes_are_errors() {
    for (source, message) in [
        (
            "rx.ui.window{titel = 'x'}",
            "window has no property 'titel'",
        ),
        ("rx.ui.window{children = {{}}}", "children must be widgets"),
        ("rx.ui.window{rx.ui.label{}}", "children = {…}"),
        (
            "rx.ui.window{children = {rx.ui.label{on_click = print}}}",
            "label has no event 'click'",
        ),
        (
            "rx.ui.window{id = 'a', children = {rx.ui.label{id = 'a'}}}",
            "'a' is used twice",
        ),
        (
            "local g = rx.ui.group{} g.children = {g} rx.ui.window{children = {g}}",
            "nested too deeply",
        ),
    ] {
        let error = Host::run(source).line();
        assert!(error.contains(message), "{source}: {error}");
    }
}
