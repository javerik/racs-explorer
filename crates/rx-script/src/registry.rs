//! Binding registry: installs functions below the `rx` table and documents them.

use std::fmt::Write;

use rust_lua::{Error, FromLuaMulti, Function, IntoLuaMulti, Lua, Table, Value};
use serde::Serialize;

use crate::capability::Capability;
use crate::ctx::ScriptCtx;

/// A namespace of script functions. Implementations live with the feature they expose; the host
/// lists the ones it offers in [`ScriptConfig::modules`](crate::ScriptConfig::modules).
pub trait ApiModule: Send + Sync {
    fn name(&self) -> &'static str;

    /// Adds the functions to a new Lua state, on the script's thread and before the script runs.
    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error>;
}

/// Description of one `rx` function.
#[derive(Debug, Clone, Serialize)]
pub struct Binding {
    /// Namespace below `rx`, with dots for nested ones; empty for `rx` itself.
    pub ns: String,
    pub name: String,
    /// Parameters and results, e.g. `(name: string): number`.
    pub signature: String,
    pub doc: String,
    /// [`Capability::id`] of the permission the function needs.
    pub capability: Option<String>,
    /// A short, correct call of the function.
    #[serde(default)]
    pub example: String,
    #[serde(skip)]
    gate: Option<Capability>,
}

impl Binding {
    pub fn new(ns: &str, name: &str) -> Self {
        Self {
            ns: ns.into(),
            name: name.into(),
            signature: "()".into(),
            doc: String::new(),
            capability: None,
            example: String::new(),
            gate: None,
        }
    }

    pub fn signature(mut self, signature: &str) -> Self {
        self.signature = signature.into();
        self
    }

    pub fn doc(mut self, doc: &str) -> Self {
        self.doc = doc.into();
        self
    }

    /// A short example call, e.g. `rx.camera.get("Gain")`.
    pub fn example(mut self, example: &str) -> Self {
        self.example = example.into();
        self
    }

    /// The gate is asked for `capability` before every call.
    pub fn requires(mut self, capability: Capability) -> Self {
        self.capability = Some(capability.id().into());
        self.gate = Some(capability);
        self
    }

    /// Documents a capability whose scope depends on the arguments. The function itself must call
    /// [`ScriptCtx::require`] before it acts.
    pub fn requires_scoped(mut self, id: &str) -> Self {
        self.capability = Some(id.into());
        self
    }

    /// Full Lua name, e.g. `rx.camera.set`.
    pub fn path(&self) -> String {
        if self.ns.is_empty() {
            format!("rx.{}", self.name)
        } else {
            format!("rx.{}.{}", self.ns, self.name)
        }
    }
}

/// Description of an event scripts can subscribe to.
#[derive(Debug, Clone, Serialize)]
pub struct HookDoc {
    pub name: String,
    /// What the payload contains.
    pub payload: String,
}

/// All functions and hooks available to scripts.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Registry {
    pub bindings: Vec<Binding>,
    pub hooks: Vec<HookDoc>,
}

impl Registry {
    /// Adds a function with full access to the Lua state. It may block, call Lua functions with
    /// [`ScriptCtx::call_function`] and create userdata.
    ///
    /// Scripts cannot call it where Lua does not allow a yield: in `table.sort` comparators,
    /// `string.gsub` callbacks and finalizers (see ADR 0006). Use [`native`](Self::native) there.
    pub fn function<A, R, F>(
        &mut self,
        lua: &mut Lua,
        ctx: &ScriptCtx,
        binding: Binding,
        f: F,
    ) -> Result<(), Error>
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Lua, &ScriptCtx, A) -> Result<R, Error> + 'static,
    {
        let gate = binding.gate.clone();
        let function = ctx.create_function(lua, move |lua, ctx, args| {
            if let Some(capability) = &gate {
                ctx.require(capability)?;
            }
            f(lua, ctx, A::from_lua_multi(args)?)?.into_lua_multi()
        })?;
        self.add(lua, binding, function)
    }

    /// Adds a function without access to the Lua state, which scripts can call anywhere.
    pub fn native<A, R, F>(
        &mut self,
        lua: &mut Lua,
        ctx: &ScriptCtx,
        binding: Binding,
        f: F,
    ) -> Result<(), Error>
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&ScriptCtx, A) -> Result<R, Error> + 'static,
    {
        let gate = binding.gate.clone();
        let ctx = ctx.clone();
        let function = lua.create_function(move |args: A| {
            if let Some(capability) = &gate {
                ctx.require(capability)?;
            }
            f(&ctx, args)
        });
        self.add(lua, binding, function)
    }

    /// Adds a constant, e.g. `rx.version`.
    pub fn constant(&mut self, lua: &mut Lua, binding: Binding, value: Value) -> Result<(), Error> {
        self.add_value(lua, binding, value)
    }

    /// Documents an event scripts can subscribe to.
    pub fn hook(&mut self, name: &str, payload: &str) {
        self.hooks.push(HookDoc {
            name: name.into(),
            payload: payload.into(),
        });
    }

    fn add(&mut self, lua: &mut Lua, binding: Binding, function: Function) -> Result<(), Error> {
        self.add_value(lua, binding, function.to_value())
    }

    fn add_value(&mut self, lua: &mut Lua, binding: Binding, value: Value) -> Result<(), Error> {
        let mut table: Table = lua.get_global("rx")?;
        for part in binding.ns.split('.').filter(|part| !part.is_empty()) {
            table = match table.get::<Option<Table>>(lua, part)? {
                Some(table) => table,
                None => {
                    let new = lua.create_table();
                    table.set(lua, part, &new)?;
                    new
                }
            };
        }
        if !table.get::<Value>(lua, binding.name.as_str())?.is_nil() {
            let path = binding.path();
            return Err(Error::runtime(format!("{path} is registered twice")));
        }
        table.set(lua, binding.name.as_str(), value)?;
        self.bindings.push(binding);
        Ok(())
    }

    /// `{"bindings": [...], "hooks": [...]}`
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "bindings": self.bindings, "hooks": self.hooks })
    }

    /// API reference, one section per namespace.
    pub fn to_markdown(&self) -> String {
        let mut bindings: Vec<_> = self.bindings.iter().collect();
        bindings.sort_by(|a, b| (&a.ns, &a.name).cmp(&(&b.ns, &b.name)));
        let mut out = String::from("# Script API\n");
        let mut ns = None;
        for binding in bindings {
            if ns != Some(&binding.ns) {
                ns = Some(&binding.ns);
                let dot = if binding.ns.is_empty() { "" } else { "." };
                let _ = write!(out, "\n## `rx{dot}{}`\n", binding.ns);
            }
            let _ = write!(out, "\n### `{}{}`\n", binding.path(), binding.signature);
            if !binding.doc.is_empty() {
                let _ = write!(out, "\n{}\n", binding.doc);
            }
            if !binding.example.is_empty() {
                let _ = write!(out, "\nExample:\n\n```lua\n{}\n```\n", binding.example);
            }
            if let Some(capability) = &binding.capability {
                let _ = write!(out, "\nNeeds permission: `{capability}`\n");
            }
        }
        if !self.hooks.is_empty() {
            out.push_str("\n## Hooks\n\n");
            for hook in &self.hooks {
                let _ = writeln!(out, "- `{}`: {}", hook.name, hook.payload);
            }
        }
        out
    }
}
