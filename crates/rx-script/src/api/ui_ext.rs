//! `rx.ui` extensions (#20): menu entries, toolbar buttons, context menus, extra feature-panel
//! sections and Details tabs, plus saved layouts in `rx.ui.layout`.
//!
//! Registrations return a handle with `:remove()`. The host draws them with the same widget
//! renderer as [`crate::api::ui`], sends `ui_event` hooks and drops everything when the script ends.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use rust_lua::{Error, Function, Lua, Table, Value};

use crate::api::ui::UiEvent;
use crate::capability::Capability;
use crate::ctx::{KeepAlive, ScriptCtx};
use crate::host::Payload;
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

const TIMEOUT: Duration = Duration::from_secs(30);

/// A menu entry script side; the host parses `shortcut`.
#[derive(Debug, Clone)]
pub struct MenuSpec {
    pub id: i64,
    pub path: Vec<String>,
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ToolbarSpec {
    pub id: i64,
    pub icon: String,
    pub tooltip: String,
}

#[derive(Debug, Clone)]
pub struct ContextSpec {
    pub id: i64,
    pub target: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct TreeSpec {
    pub id: i64,
    pub title: String,
    pub tree: crate::api::ui::UiNode,
}

type HandlerKey = (i64, String, String);

#[derive(Default)]
struct Extensions {
    next: i64,
    handlers: HashMap<HandlerKey, Function>,
    alive: HashMap<i64, KeepAlive>,
}

impl Extensions {
    fn id(&mut self) -> i64 {
        self.next += 1;
        self.next
    }

    fn remove(&mut self, id: i64) {
        self.alive.remove(&id);
        self.handlers.retain(|(handle, _, _), _| *handle != id);
    }
}

type Shared = Rc<RefCell<Extensions>>;

pub struct UiExtApi;

impl ApiModule for UiExtApi {
    fn name(&self) -> &'static str {
        "ui"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let shared = Shared::default();
        install_methods(lua, ctx, reg, &shared)?;

        // Handles find their methods in `rx.ui.Extension`.
        let rx: Table = lua.get_global("rx")?;
        let ui: Table = rx.get(lua, "ui")?;
        let methods: Table = ui.get(lua, "Extension")?;
        let meta = lua.create_table();
        meta.set(lua, "__index", &methods)?;
        let setmetatable: Function = lua.get_global("setmetatable")?;

        install_menu(lua, ctx, reg, &shared, &meta, &setmetatable)?;
        install_toolbar(lua, ctx, reg, &shared, &meta, &setmetatable)?;
        install_context(lua, ctx, reg, &shared, &meta, &setmetatable)?;
        install_tree(
            lua,
            ctx,
            reg,
            &shared,
            &meta,
            &setmetatable,
            "feature_panel_section",
            "ext_section",
            "Adds a section below the feature rows. `title` and `children` are taken from the table.",
        )?;
        install_tree(
            lua,
            ctx,
            reg,
            &shared,
            &meta,
            &setmetatable,
            "details_tab",
            "ext_tab",
            "Adds a tab to the Details drawer. `title` and `children` are taken from the table.",
        )?;
        install_layout(lua, ctx, reg)?;

        ctx.on_event(move |lua, ctx, event| {
            let Some(event) = UiEvent::from_hook(event) else {
                return Ok(());
            };
            let Some(id) = event
                .window
                .strip_prefix("ext:")
                .and_then(|s| s.parse().ok())
            else {
                return Ok(());
            };
            let handler = shared
                .borrow()
                .handlers
                .get(&(id, event.id, event.event))
                .cloned();
            match handler {
                Some(handler) => {
                    let value = event.value.into_lua(lua)?;
                    ctx.call_function(lua, &handler, value).map(|_| ())
                }
                None => Ok(()),
            }
        });
        Ok(())
    }
}

fn install_methods(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    shared: &Shared,
) -> Result<(), Error> {
    let remove = Binding::new("ui.Extension", "remove")
        .signature("(self)")
        .doc("Removes the contributed element from the GUI.")
        .example("local entry = rx.ui.menu{path = \"Tools/Hello\", on_click = function() end}\nentry:remove()");
    let shared = shared.clone();
    reg.function(lua, ctx, remove, move |lua, ctx, this: Table| {
        let id: i64 = this.get(lua, "id")?;
        shared.borrow_mut().remove(id);
        ctx.call("ui", "ext_remove", vec![id.into()])?;
        Ok(())
    })
}

fn install_menu(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    shared: &Shared,
    meta: &Table,
    setmetatable: &Function,
) -> Result<(), Error> {
    let binding = Binding::new("ui", "menu")
        .signature("(opts: {path: string, shortcut?: string, on_click: function}): Extension")
        .doc(
            "Adds a menu entry. `path` uses '/' for submenus, e.g. \"Tools/My entry\". \
             `shortcut` is e.g. \"Ctrl+Shift+L\". Built-in shortcuts cannot be replaced.",
        )
        .example(
            "rx.ui.menu{path = \"Tools/Snapshot\", shortcut = \"Ctrl+Shift+S\",\n  on_click = function() rx.camera.snapshot() end}",
        );
    let (shared, meta, setmetatable) = (shared.clone(), meta.clone(), setmetatable.clone());
    reg.function(lua, ctx, binding, move |lua, ctx, opts: Table| {
        let path: String = required(lua, &opts, "path")?;
        let path: Vec<String> = path
            .split('/')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        if path.is_empty() {
            return Err(Error::runtime("menu path must not be empty"));
        }
        let shortcut: Option<String> = opts.get(lua, "shortcut")?;
        let on_click: Function = required(lua, &opts, "on_click")?;
        let id = shared.borrow_mut().id();
        let spec = MenuSpec { id, path, shortcut };
        send(ctx, "ext_menu", spec)?;
        shared
            .borrow_mut()
            .handlers
            .insert((id, String::new(), "click".into()), on_click);
        shared.borrow_mut().alive.insert(id, ctx.keep_alive());
        make_handle(lua, &meta, &setmetatable, id)
    })
}

fn install_toolbar(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    shared: &Shared,
    meta: &Table,
    setmetatable: &Function,
) -> Result<(), Error> {
    let binding = Binding::new("ui", "toolbar_button")
        .signature("(opts: {icon?: string, tooltip?: string, on_click: function}): Extension")
        .doc("Adds a button to the main toolbar.")
        .example("rx.ui.toolbar_button{icon = \"📷\", tooltip = \"Snapshot\",\n  on_click = function() rx.camera.snapshot() end}");
    let (shared, meta, setmetatable) = (shared.clone(), meta.clone(), setmetatable.clone());
    reg.function(lua, ctx, binding, move |lua, ctx, opts: Table| {
        let icon: Option<String> = opts.get(lua, "icon")?;
        let tooltip: Option<String> = opts.get(lua, "tooltip")?;
        let on_click: Function = required(lua, &opts, "on_click")?;
        let id = shared.borrow_mut().id();
        let spec = ToolbarSpec {
            id,
            icon: icon.unwrap_or_default(),
            tooltip: tooltip.unwrap_or_default(),
        };
        send(ctx, "ext_toolbar", spec)?;
        shared
            .borrow_mut()
            .handlers
            .insert((id, String::new(), "click".into()), on_click);
        shared.borrow_mut().alive.insert(id, ctx.keep_alive());
        make_handle(lua, &meta, &setmetatable, id)
    })
}

fn install_context(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    shared: &Shared,
    meta: &Table,
    setmetatable: &Function,
) -> Result<(), Error> {
    let binding = Binding::new("ui", "context_menu")
        .signature(
            "(opts: {target: 'image'|'view'|'feature', label: string, on_click: function}): Extension",
        )
        .doc(
            "Adds an entry to a context menu. `on_click(ctx)` gets `{x, y, part}` for the image, \
             `{view = id}` for a view and `{feature = name}` for a feature.",
        )
        .example(
            "rx.ui.context_menu{target = \"image\", label = \"Print value\", on_click = function(c)\n  print(rx.frame.current():get(c.part, c.x, c.y))\nend}",
        );
    let (shared, meta, setmetatable) = (shared.clone(), meta.clone(), setmetatable.clone());
    reg.function(lua, ctx, binding, move |lua, ctx, opts: Table| {
        let target: String = required(lua, &opts, "target")?;
        if !["image", "view", "feature"].contains(&target.as_str()) {
            return Err(Error::runtime(
                "target must be 'image', 'view' or 'feature'",
            ));
        }
        let label: String = required(lua, &opts, "label")?;
        let on_click: Function = required(lua, &opts, "on_click")?;
        let id = shared.borrow_mut().id();
        let spec = ContextSpec { id, target, label };
        send(ctx, "ext_context", spec)?;
        shared
            .borrow_mut()
            .handlers
            .insert((id, String::new(), "click".into()), on_click);
        shared.borrow_mut().alive.insert(id, ctx.keep_alive());
        make_handle(lua, &meta, &setmetatable, id)
    })
}

#[allow(clippy::too_many_arguments)]
fn install_tree(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    shared: &Shared,
    meta: &Table,
    setmetatable: &Function,
    name: &'static str,
    op: &'static str,
    doc: &'static str,
) -> Result<(), Error> {
    let binding = Binding::new("ui", name)
        .signature("(opts: {title?: string, children: table}): Extension")
        .doc(doc)
        .example(&format!(
            "rx.ui.{name}{{title = \"Mine\", children = {{rx.ui.label{{text = \"Hello\"}}}}}}"
        ));
    let (shared, meta, setmetatable) = (shared.clone(), meta.clone(), setmetatable.clone());
    reg.function(lua, ctx, binding, move |lua, ctx, opts: Table| {
        let title: Option<String> = opts.get(lua, "title")?;
        let children: Option<Table> = opts.get(lua, "children")?;
        let children =
            children.ok_or_else(|| Error::runtime("children must be a list of widgets"))?;
        let id = shared.borrow_mut().id();
        let root = lua.create_table();
        root.set(lua, "kind", "panel")?;
        root.set(lua, "children", children)?;
        let root_id = format!("ext{id}");
        let (tree, handlers) = crate::api::ui::extension_tree(lua, &root, root_id)?;
        let spec = TreeSpec {
            id,
            title: title.unwrap_or_default(),
            tree,
        };
        send(ctx, op, spec)?;
        shared.borrow_mut().handlers.extend(
            handlers
                .into_iter()
                .map(|((widget, event), f)| ((id, widget, event), f)),
        );
        shared.borrow_mut().alive.insert(id, ctx.keep_alive());
        make_handle(lua, &meta, &setmetatable, id)
    })
}

fn install_layout(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
    let get = Binding::new("ui.layout", "get")
        .signature("(): table")
        .doc(
            "The current layout: panels, panel widths, plot-area split, views, script panels and \
             the hidden stock parts (`hidden`, see `rx.ui.stock`).",
        )
        .example("local layout = rx.ui.layout.get()\nprint(rx.json.encode(layout))");
    reg.function(lua, ctx, get, |lua, ctx, ()| {
        let value = call_value(ctx, "layout_get", vec![])?;
        value.into_lua(lua)
    })?;

    let apply = Binding::new("ui.layout", "apply")
        .signature("(layout: table)")
        .doc(
            "Applies a layout from `get()` / `load()`. Missing views and plugins are skipped. \
             Its `hidden` parts replace those of the previous layout.",
        )
        .example("rx.ui.layout.apply(rx.ui.layout.load(\"inspection\"))")
        .requires(Capability::AppControl);
    reg.function(lua, ctx, apply, |lua, ctx, layout: Value| {
        let layout = HostValue::from_lua(lua, &layout)?;
        ctx.call("ui", "layout_apply", vec![layout])?;
        Ok(())
    })?;

    let save = Binding::new("ui.layout", "save")
        .signature("(name: string): string")
        .doc("Saves the current layout below the app's storage folder; returns the sanitized name.")
        .example("rx.ui.layout.save(\"inspection\")")
        .requires(Capability::AppControl);
    reg.function(lua, ctx, save, |lua, ctx, name: String| {
        let value = call_value(ctx, "layout_save", vec![name.into()])?;
        value.into_lua(lua)
    })?;

    let load = Binding::new("ui.layout", "load")
        .signature("(name: string): table")
        .doc("Loads a saved layout; it is returned, not applied (see `apply`).")
        .example("local layout = rx.ui.layout.load(\"inspection\")");
    reg.function(lua, ctx, load, |lua, ctx, name: String| {
        let value = call_value(ctx, "layout_load", vec![name.into()])?;
        value.into_lua(lua)
    })?;

    let list = Binding::new("ui.layout", "list")
        .signature("(): string[]")
        .doc("Names of the saved layouts.")
        .example("for _, name in ipairs(rx.ui.layout.list()) do print(name) end");
    reg.function(lua, ctx, list, |lua, ctx, ()| {
        let value = call_value(ctx, "layout_list", vec![])?;
        value.into_lua(lua)
    })
}

fn call_value(ctx: &ScriptCtx, op: &str, args: Vec<HostValue>) -> Result<HostValue, Error> {
    let mut values = ctx.call("ui", op, args)?;
    Ok(values.pop().unwrap_or_default())
}

fn send(ctx: &ScriptCtx, op: &str, spec: impl Send + 'static) -> Result<(), Error> {
    let payload: Payload = Box::new(spec);
    ctx.request("ui", op, Vec::new(), Some(payload), TIMEOUT)?;
    Ok(())
}

fn required<T: rust_lua::FromLua>(lua: &mut Lua, table: &Table, name: &str) -> Result<T, Error> {
    let value: Option<T> = table.get(lua, name)?;
    value.ok_or_else(|| Error::runtime(format!("{name} is required")))
}

fn make_handle(
    lua: &mut Lua,
    meta: &Table,
    setmetatable: &Function,
    id: i64,
) -> Result<Value, Error> {
    let handle = lua.create_table();
    handle.set(lua, "id", id)?;
    let handle = setmetatable.call::<Table>(lua, (&handle, meta))?;
    Ok(handle.to_value())
}
