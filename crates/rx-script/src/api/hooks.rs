//! `rx.on`, `rx.off`, `rx.once` and `rx.hooks`.
//!
//! Host requests (namespace `hooks`): `subscribe(name)` and `unsubscribe(name)` when a script gets its
//! first or loses its last function for a hook, `veto_reply(request, allow, reason)` to answer a
//! `before_*` event, whose payload has the id in the field [`REQUEST`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rust_lua::{Error, Function, Lua, Value};

use crate::ctx::{KeepAlive, ScriptCtx, ScriptError};
use crate::host::{HookEvent, OutputStream};
use crate::registry::{ApiModule, Binding, HookDoc, Registry};
use crate::value::HostValue;

/// Payload field of events that wait for an answer. Scripts do not see it.
pub const REQUEST: &str = "request";

/// Event subscriptions. `hooks`: the events the host sends.
pub struct HooksApi {
    pub hooks: Vec<HookDoc>,
}

#[derive(Clone)]
struct Subscription {
    id: i64,
    name: String,
    function: Function,
    once: bool,
}

#[derive(Default)]
struct Subscriptions {
    list: RefCell<Vec<Subscription>>,
    last_id: Cell<i64>,
    /// Set while the list is not empty.
    alive: RefCell<Option<KeepAlive>>,
}

impl Subscriptions {
    fn has(&self, name: &str) -> bool {
        self.list.borrow().iter().any(|s| s.name == name)
    }

    fn add(
        &self,
        ctx: &ScriptCtx,
        name: String,
        function: Function,
        once: bool,
    ) -> Result<i64, Error> {
        if !ctx.hooks().iter().any(|hook| hook.name == name) {
            return Err(Error::runtime(format!("unknown hook '{name}'")));
        }
        if !self.has(&name) {
            ctx.call("hooks", "subscribe", vec![name.as_str().into()])?;
        }
        let id = self.last_id.get() + 1;
        self.last_id.set(id);
        self.list.borrow_mut().push(Subscription {
            id,
            name,
            function,
            once,
        });
        *self.alive.borrow_mut() = Some(ctx.keep_alive());
        Ok(id)
    }

    fn remove(&self, id: i64) -> Option<Subscription> {
        let mut list = self.list.borrow_mut();
        let index = list.iter().position(|s| s.id == id)?;
        let removed = list.remove(index);
        if list.is_empty() {
            self.alive.take();
        }
        Some(removed)
    }

    /// Tells the host if nothing listens to `name` any more.
    fn release(&self, ctx: &ScriptCtx, name: &str) -> Result<(), Error> {
        if !self.has(name) {
            ctx.call("hooks", "unsubscribe", vec![name.into()])?;
        }
        Ok(())
    }

    fn dispatch(
        &self,
        lua: &mut Lua,
        ctx: &ScriptCtx,
        event: &HookEvent,
    ) -> Result<(), ScriptError> {
        let mut payload = event.payload.clone();
        let request = match &mut payload {
            HostValue::Map(fields) if event.name.starts_with("before_") => fields.remove(REQUEST),
            _ => None,
        };
        let matching: Vec<Subscription> = {
            let list = self.list.borrow();
            list.iter()
                .filter(|s| s.name == event.name)
                .cloned()
                .collect()
        };
        let mut veto = None;
        let mut once = false;
        for s in matching {
            // An earlier function may have removed this one.
            if !self.list.borrow().iter().any(|other| other.id == s.id) {
                continue;
            }
            if s.once {
                self.remove(s.id);
                once = true;
            }
            let argument = payload.clone().into_lua(lua)?;
            match ctx.call_function(lua, &s.function, (argument,)) {
                Ok(result) if result.first() == Some(&Value::Boolean(false)) => {
                    let reason = result.get(1).and_then(Value::as_bytes);
                    let reason = reason.map(|text| String::from_utf8_lossy(text).into_owned());
                    veto.get_or_insert(reason.unwrap_or_else(|| "no reason given".into()));
                }
                Ok(_) => {}
                Err(error) if ctx.stopped() => return Err(error),
                // The other functions still run.
                Err(error) => ctx.output(OutputStream::Error, error.to_string()),
            }
        }
        if let Some(request) = request {
            let allow = veto.is_none().into();
            let reason = veto.map_or(HostValue::Nil, HostValue::Str);
            ctx.call("hooks", "veto_reply", vec![request, allow, reason])
                .map_err(Error::from)?;
        }
        if once {
            self.release(ctx, &event.name)?;
        }
        Ok(())
    }
}

impl ApiModule for HooksApi {
    fn name(&self) -> &'static str {
        "hooks"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        for hook in &self.hooks {
            reg.hook(&hook.name, &hook.payload);
        }
        let subs = Rc::new(Subscriptions::default());

        let on = Binding::new("", "on")
            .signature("(name: string, fn: function(event: table)): integer")
            .doc(
                "Calls `fn` whenever the hook `name` happens; the script keeps running until \
                 `rx.off`. A function for a `before_*` hook can cancel the action with \
                 `return false, \"reason\"`, if it answers in time.",
            )
            .example(
                "local id = rx.on(\"frame_shown\", function(event) print(event.frame_id) end)",
            );
        let s = subs.clone();
        reg.function(lua, ctx, on, move |_, ctx, (name, function)| {
            s.add(ctx, name, function, false)
        })?;

        let once = Binding::new("", "once")
            .signature("(name: string, fn: function(event: table)): integer")
            .doc("Like `rx.on`, for the next event only.")
            .example("rx.once(\"device_opened\", function(event) print(event.model) end)");
        let s = subs.clone();
        reg.function(lua, ctx, once, move |_, ctx, (name, function)| {
            s.add(ctx, name, function, true)
        })?;

        let off = Binding::new("", "off")
            .signature("(subscription: integer): boolean")
            .doc("Ends a subscription of `rx.on` or `rx.once`. False if it had ended already.")
            .example("rx.off(id)");
        let s = subs.clone();
        reg.function(lua, ctx, off, move |_, ctx, id: i64| {
            let Some(removed) = s.remove(id) else {
                return Ok(false);
            };
            s.release(ctx, &removed.name)?;
            Ok(true)
        })?;

        let hooks = Binding::new("", "hooks")
            .signature("(): {{name: string, payload: string}}")
            .doc("All hooks and what their events contain.")
            .example("for _, hook in ipairs(rx.hooks()) do print(hook.name) end");
        reg.function(lua, ctx, hooks, |lua, ctx, ()| {
            let list = lua.create_table();
            for (i, hook) in (1i64..).zip(ctx.hooks()) {
                let entry = lua.create_table();
                entry.set(lua, "name", hook.name.as_str())?;
                entry.set(lua, "payload", hook.payload.as_str())?;
                list.set(lua, i, entry)?;
            }
            Ok(list)
        })?;

        ctx.on_event(move |lua, ctx, event| subs.dispatch(lua, ctx, event));
        Ok(())
    }
}
