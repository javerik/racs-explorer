//! `rx.ui`: windows and panels of a script.
//!
//! The script describes a tree of widgets ([`UiNode`]); the host draws its own copy every frame and
//! sends [`UiEvent`]s back. Requests of the namespace `ui`:
//! - `open(instance)` with a [`UiNode`] as payload,
//! - `patch(window)` with a `Vec<`[`UiPatch`]`>` as payload,
//! - `close(window)`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;

use rust_lua::{Error, Function, Lua, Table, Value};

use crate::ctx::{KeepAlive, ScriptCtx};
use crate::host::{HookEvent, Payload};
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

mod tree;

pub use tree::{apply, diff, Kind, Props, Spec, UiChild, UiNode, UiPatch, SPECS};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DEPTH: usize = 32;
const MAX_WINDOWS: usize = 32;

/// What the user did with a widget, delivered as the hook `ui_event`.
#[derive(Debug, Clone, PartialEq)]
pub struct UiEvent {
    pub window: String,
    /// Number of the `open` request, so that a late event does not reach a new window of the same id.
    pub instance: i64,
    pub id: String,
    /// `click`, `change`, `submit` or `close`
    pub event: String,
    pub value: HostValue,
}

impl UiEvent {
    pub const HOOK: &'static str = "ui_event";

    pub fn into_hook(self) -> HookEvent {
        let payload = BTreeMap::from([
            ("window".into(), self.window.into()),
            ("instance".into(), self.instance.into()),
            ("id".into(), self.id.into()),
            ("event".into(), self.event.into()),
            ("value".into(), self.value),
        ]);
        HookEvent {
            name: Self::HOOK.into(),
            payload: HostValue::Map(payload),
        }
    }

    pub fn from_hook(event: &HookEvent) -> Option<Self> {
        let HostValue::Map(payload) = &event.payload else {
            return None;
        };
        let text = |name| match payload.get(name) {
            Some(HostValue::Str(text)) => Some(text.clone()),
            _ => None,
        };
        let Some(HostValue::Int(instance)) = payload.get("instance") else {
            return None;
        };
        (event.name == Self::HOOK).then_some(Self {
            window: text("window")?,
            instance: *instance,
            id: text("id")?,
            event: text("event")?,
            value: payload.get("value").cloned().unwrap_or_default(),
        })
    }
}

struct Window {
    instance: i64,
    /// What the host shows, with the values it reported.
    tree: UiNode,
    handlers: Handlers,
    /// The Lua object.
    handle: Table,
    _alive: KeepAlive,
}

/// Lua functions by widget id and event.
pub(crate) type Handlers = HashMap<(String, String), Function>;

#[derive(Default)]
struct Windows {
    open: HashMap<String, Window>,
    opened: i64,
}

type Shared = Rc<RefCell<Windows>>;

pub struct UiApi;

impl ApiModule for UiApi {
    fn name(&self) -> &'static str {
        "ui"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let windows = Shared::default();
        install_methods(lua, ctx, reg, &windows)?;

        // Window objects find their methods in `rx.ui.Window`.
        let rx: Table = lua.get_global("rx")?;
        let ui: Table = rx.get(lua, "ui")?;
        let methods: Table = ui.get(lua, "Window")?;
        let meta = lua.create_table();
        meta.set(lua, "__index", &methods)?;
        let setmetatable: Function = lua.get_global("setmetatable")?;

        for spec in SPECS {
            let binding = Binding::new("ui", spec.name)
                .doc(&describe(spec))
                .example(&example(spec));
            if !spec.kind.is_root() {
                let binding = binding.signature("(props: table): table");
                reg.function(lua, ctx, binding, |lua, _, props: Table| {
                    props.set(lua, "kind", spec.name)?;
                    Ok(props)
                })?;
                continue;
            }
            let binding = binding.signature("(props: table): Window");
            let (windows, meta, setmetatable) =
                (windows.clone(), meta.clone(), setmetatable.clone());
            reg.function(lua, ctx, binding, move |lua, ctx, props: Table| {
                props.set(lua, "kind", spec.name)?;
                let id = open(lua, ctx, &windows, &props, |lua, id| {
                    let handle = lua.create_table();
                    handle.set(lua, "id", id)?;
                    setmetatable.call::<Table>(lua, (&handle, &meta))
                })?;
                Ok(windows.borrow().open.get(&id).map(|w| w.handle.clone()))
            })?;
        }

        let get = Binding::new("ui", "get")
            .signature("(id: string): Window?")
            .doc("The open window or panel with this id.")
            .example("local w = rx.ui.get('tools')");
        let shared = windows.clone();
        reg.function(lua, ctx, get, move |_, _, id: String| {
            Ok(shared.borrow().open.get(&id).map(|w| w.handle.clone()))
        })?;

        reg.hook(
            UiEvent::HOOK,
            "{window, id, event = 'click' | 'change' | 'submit' | 'close', value}",
        );
        ctx.on_event(move |lua, ctx, event| {
            let Some(event) = UiEvent::from_hook(event) else {
                return Ok(());
            };
            let value = event.value.clone().into_lua(lua)?;
            match receive(&windows, event) {
                Some((handler, _closed)) => ctx.call_function(lua, &handler, value).map(|_| ()),
                None => Ok(()),
            }
        });
        Ok(())
    }
}

fn example(spec: &Spec) -> String {
    match spec.name {
        "window" => "local w = rx.ui.window{id = 'main', title = 'Hello', children = {rx.ui.label{text = 'Hi'}}}".into(),
        "panel" => "local p = rx.ui.panel{id = 'tools', title = 'Tools', side = 'right', children = {rx.ui.label{text = 'Hi'}}}".into(),
        "vertical" => "rx.ui.vertical{children = {rx.ui.label{text = 'one'}, rx.ui.label{text = 'two'}}}".into(),
        "horizontal" => "rx.ui.horizontal{children = {rx.ui.button{text = 'A'}, rx.ui.button{text = 'B'}}}".into(),
        "grid" => "rx.ui.grid{columns = 2, children = {rx.ui.label{text = 'A'}, rx.ui.label{text = 'B'}}}".into(),
        "group" => "rx.ui.group{title = 'Settings', children = {rx.ui.label{text = 'Hi'}}}".into(),
        "collapsing" => "rx.ui.collapsing{title = 'Details', open = true, children = {rx.ui.label{text = 'Hi'}}}".into(),
        "scroll" => "rx.ui.scroll{height = 100, children = {rx.ui.label{text = 'Hi'}}}".into(),
        "tabs" => "rx.ui.tabs{options = {'A', 'B'}, children = {rx.ui.label{text = 'one'}, rx.ui.label{text = 'two'}}}".into(),
        "label" => "rx.ui.label{text = 'Hello'}".into(),
        "button" => "rx.ui.button{text = 'Go', on_click = function() print('clicked') end}".into(),
        "checkbox" => "rx.ui.checkbox{text = 'Enabled', value = true, on_change = function(on) print(on) end}".into(),
        "slider" => "rx.ui.slider{value = 5, min = 0, max = 10, on_change = function(v) print(v) end}".into(),
        "drag_value" => "rx.ui.drag_value{value = 1, min = 0, max = 100, integer = true}".into(),
        "text_edit" => "rx.ui.text_edit{hint = 'Name', on_submit = function(text) print(text) end}".into(),
        "combo" => "rx.ui.combo{value = 'A', options = {'A', 'B'}, on_change = function(v) print(v) end}".into(),
        "radio" => "rx.ui.radio{value = 'A', options = {'A', 'B'}, on_change = function(v) print(v) end}".into(),
        "progress" => "rx.ui.progress{value = 0.4, text = 'Working'}".into(),
        "separator" => "rx.ui.separator{}".into(),
        "image" => "rx.ui.image{png = png_bytes, width = 96, height = 96}".into(),
        "plot" => "rx.ui.plot{height = 120, series = {{name = 'line', y = {1, 2, 3}}}}".into(),
        "table" => "rx.ui.table{columns = {'Name', 'Value'}, rows = {{'Width', 2048}}, height = 80}".into(),
        other => format!("rx.ui.{other}{{}}"),
    }
}

fn describe(spec: &Spec) -> String {
    let mut doc = spec.doc.to_string();
    if spec.container {
        doc.push_str(" `children` is a list of widgets.");
    }
    for event in spec.events {
        doc.push_str(&format!(" Handler: `on_{event}`."));
    }
    doc.push_str(" Also `id`, `enabled`, `visible`, `tooltip`.");
    doc
}

fn install_methods(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    reg: &mut Registry,
    windows: &Shared,
) -> Result<(), Error> {
    let update = Binding::new("ui.Window", "update")
        .signature("(self, id: string, props: table): boolean")
        .doc("Changes properties and handlers of a widget. `false` if the window is closed.")
        .example("w:update('label1', {text = 'Changed'})");
    let shared = windows.clone();
    reg.function(lua, ctx, update, move |lua, ctx, args| {
        let (this, id, props): (Table, String, Table) = args;
        let window = this.get::<String>(lua, "id")?;
        let Some(node) = find(&shared, &window, &id)? else {
            return Ok(false);
        };
        let (patch, handlers) = props_update(lua, &node, &props)?;
        if let Some(patch) = patch {
            send_patches(ctx, &shared, &window, vec![patch])?;
        }
        if let Some(window) = shared.borrow_mut().open.get_mut(&window) {
            window.handlers.extend(handlers);
        }
        Ok(true)
    })?;

    let set_children = Binding::new("ui.Window", "set_children")
        .signature("(self, id: string, children: table): boolean")
        .doc(
            "Replaces the children of a container. Only differences reach the window: widgets with \
             the same id (or, without ids, the same position) and kind stay, and inputs keep their \
             value unless a new one is given. `false` if the window is closed.",
        )
        .example("w:set_children('list', {rx.ui.label{text = 'first'}, rx.ui.label{text = 'second'}})");
    let shared = windows.clone();
    reg.function(lua, ctx, set_children, move |lua, ctx, args| {
        let (this, id, children): (Table, String, Table) = args;
        let window = this.get::<String>(lua, "id")?;
        let tree = match shared.borrow().open.get(&window) {
            Some(window) => window.tree.clone(),
            None => return Ok(false),
        };
        let mut update = children_update(lua, &tree, &id, &children)?;
        if !update.patches.is_empty() {
            send_patches(ctx, &shared, &window, std::mem::take(&mut update.patches))?;
        }
        if let Some(window) = shared.borrow_mut().open.get_mut(&window) {
            update.handlers_into(&mut window.handlers);
        }
        Ok(true)
    })?;

    let value = Binding::new("ui.Window", "value")
        .signature("(self, id: string): any")
        .doc("The current value of an input widget. `nil` if the window is closed.")
        .example("local value = w:value('slider')");
    let shared = windows.clone();
    reg.function(lua, ctx, value, move |lua, _, args| {
        let (this, id): (Table, String) = args;
        let window = this.get::<String>(lua, "id")?;
        let node = find(&shared, &window, &id)?;
        let value = node.and_then(|mut node| node.props.remove("value"));
        value.unwrap_or_default().into_lua(lua)
    })?;

    let close = Binding::new("ui.Window", "close")
        .signature("(self)")
        .doc("Closes the window, without calling `on_close`.")
        .example("w:close()");
    let shared = windows.clone();
    reg.function(lua, ctx, close, move |lua, ctx, this: Table| {
        let id = this.get::<String>(lua, "id")?;
        let window = shared.borrow_mut().open.remove(&id);
        if window.is_some() {
            ctx.call("ui", "close", vec![id.into()])?;
        }
        Ok(())
    })
}

/// A copy of a widget; `None` if the window is closed.
fn find(windows: &Shared, window: &str, id: &str) -> Result<Option<UiNode>, Error> {
    let windows = windows.borrow();
    let Some(window) = windows.open.get(window) else {
        return Ok(None);
    };
    match window.tree.find(id) {
        Some(node) => Ok(Some(node.clone())),
        None => Err(Error::runtime(format!("no widget with the id '{id}'"))),
    }
}

fn send_patches(
    ctx: &ScriptCtx,
    windows: &Shared,
    window: &str,
    patches: Vec<UiPatch>,
) -> Result<(), Error> {
    let payload: Payload = Box::new(patches.clone());
    ctx.request("ui", "patch", vec![window.into()], Some(payload), TIMEOUT)?;
    if let Some(window) = windows.borrow_mut().open.get_mut(window) {
        patches.into_iter().for_each(|p| apply(&mut window.tree, p));
    }
    Ok(())
}

fn open(
    lua: &mut Lua,
    ctx: &ScriptCtx,
    windows: &Shared,
    props: &Table,
    handle: impl Fn(&mut Lua, &str) -> Result<Table, Error>,
) -> Result<String, Error> {
    let instance = {
        let mut windows = windows.borrow_mut();
        if windows.open.len() >= MAX_WINDOWS {
            return Err(Error::runtime("too many open windows"));
        }
        windows.opened += 1;
        windows.opened
    };
    let mut handlers = Handlers::new();
    let tree = parse(lua, props, format!("window{instance}"), &mut handlers, 0)?;
    tree.validate().map_err(Error::runtime)?;
    let id = tree.id.clone();
    if windows.borrow().open.contains_key(&id) {
        return Err(Error::runtime(format!("the window '{id}' is already open")));
    }
    let handle = handle(lua, &id)?;
    let payload: Payload = Box::new(tree.clone());
    ctx.request("ui", "open", vec![instance.into()], Some(payload), TIMEOUT)?;
    let window = Window {
        instance,
        tree,
        handlers,
        handle,
        _alive: ctx.keep_alive(),
    };
    windows.borrow_mut().open.insert(id.clone(), window);
    Ok(id)
}

/// Takes over what an event reports. Returns the handler to call and, after `close`, the window,
/// which keeps the script alive until the handler is done.
fn receive(windows: &Shared, event: UiEvent) -> Option<(Function, Option<Window>)> {
    let mut windows = windows.borrow_mut();
    let window = windows.open.get_mut(&event.window)?;
    if window.instance != event.instance {
        return None;
    }
    if let Some(node) = window.tree.find_mut(&event.id) {
        if let Ok(value) = node.kind.check("value", event.value) {
            node.props.insert("value".into(), value);
        }
    }
    let close = event.event == "close";
    let handler = window.handlers.get(&(event.id, event.event)).cloned();
    let closed = close.then(|| windows.open.remove(&event.window)).flatten();
    Some((handler?, closed))
}

/// The entries of a table of properties.
fn named(lua: &mut Lua, table: &Table) -> Result<Vec<(String, Value)>, Error> {
    let pairs = table.pairs(lua)?.into_iter();
    pairs
        .map(|(key, value)| match key.as_str() {
            Some(key) => Ok((key.to_owned(), value)),
            None => Err(Error::runtime(
                "properties need names; widgets belong into children = {…}",
            )),
        })
        .collect()
}

fn property(lua: &mut Lua, kind: Kind, name: &str, value: &Value) -> Result<HostValue, Error> {
    let value = HostValue::from_lua(lua, value)?;
    kind.check(name, value).map_err(Error::runtime)
}

fn handler(
    kind: Kind,
    id: &str,
    event: &str,
    value: &Value,
) -> Result<((String, String), Function), Error> {
    let spec = kind.spec();
    if !spec.events.contains(&event) {
        let message = format!("{} has no event '{event}'", spec.name);
        return Err(Error::runtime(message));
    }
    match value.as_function() {
        Some(function) => Ok(((id.into(), event.into()), function)),
        None => Err(Error::runtime(format!("on_{event} must be a function"))),
    }
}

/// Reads the description of a widget. `id` is used if it has none.
fn parse(
    lua: &mut Lua,
    table: &Table,
    id: String,
    handlers: &mut Handlers,
    depth: usize,
) -> Result<UiNode, Error> {
    if depth > MAX_DEPTH {
        return Err(Error::runtime("widgets are nested too deeply"));
    }
    let kind: Option<String> = table.get(lua, "kind")?;
    let kind = kind
        .as_deref()
        .and_then(Kind::from_name)
        .filter(|kind| kind.is_root() == (depth == 0))
        .ok_or_else(|| Error::runtime("children must be widgets, e.g. rx.ui.label{text='…'}"))?;
    let mut node = UiNode {
        id: table.get::<Option<String>>(lua, "id")?.unwrap_or(id),
        kind,
        props: Props::new(),
        children: Vec::new(),
    };
    for (name, value) in named(lua, table)? {
        match name.as_str() {
            "kind" | "id" => {}
            "children" if kind.spec().container => {
                let children = value.as_table();
                let children =
                    children.ok_or_else(|| Error::runtime("children must be a list of widgets"))?;
                node.children = parse_children(lua, &children, &node.id, handlers, depth + 1)?;
            }
            name => match name.strip_prefix("on_") {
                Some(event) => {
                    let (key, function) = handler(kind, &node.id, event, &value)?;
                    handlers.insert(key, function);
                }
                None => {
                    let value = property(lua, kind, name, &value)?;
                    node.props.insert(name.into(), value);
                }
            },
        }
    }
    Ok(node)
}

fn parse_children(
    lua: &mut Lua,
    table: &Table,
    parent: &str,
    handlers: &mut Handlers,
    depth: usize,
) -> Result<Vec<UiNode>, Error> {
    let count = table.length(lua)?;
    (1..=count)
        .map(|i| match table.get::<Value>(lua, i)?.as_table() {
            Some(child) => parse(lua, &child, format!("{parent}.{i}"), handlers, depth),
            None => Err(Error::runtime("children must be a list of widgets")),
        })
        .collect()
}

/// Parses the root of a tree that does not open a window, e.g. a panel section (#20). `root_id`
/// keeps the widget ids of different sections apart; `props` is the table a `panel` would take.
pub(crate) fn extension_tree(
    lua: &mut Lua,
    props: &Table,
    root_id: String,
) -> Result<(UiNode, Handlers), Error> {
    let mut handlers = Handlers::new();
    let tree = parse(lua, props, root_id, &mut handlers, 0)?;
    tree.validate().map_err(Error::runtime)?;
    Ok((tree, handlers))
}

/// What `update(id, props)` changes in a widget of a tree the script keeps (a window, a stock
/// insert): the patch of the properties that differ, if any, and the new handlers.
pub(crate) fn props_update(
    lua: &mut Lua,
    node: &UiNode,
    props: &Table,
) -> Result<(Option<UiPatch>, Handlers), Error> {
    let id = node.id.as_str();
    let mut handlers = Handlers::new();
    let mut changed = Props::new();
    for (name, value) in named(lua, props)? {
        if let Some(event) = name.strip_prefix("on_") {
            handlers.extend([handler(node.kind, id, event, &value)?]);
        } else {
            let value = property(lua, node.kind, &name, &value)?;
            if node.props.get(&name) != Some(&value) {
                changed.insert(name, value);
            }
        }
    }
    let patch = (!changed.is_empty()).then(|| UiPatch::Props {
        id: id.into(),
        props: changed,
    });
    Ok((patch, handlers))
}

/// What `set_children(id, children)` changes in a tree the script keeps.
pub(crate) struct ChildrenUpdate {
    /// Only the differences; checked against the whole tree.
    pub patches: Vec<UiPatch>,
    handlers: Handlers,
    /// Widgets below `id` whose handlers are replaced.
    replaced: std::collections::HashSet<String>,
}

impl ChildrenUpdate {
    /// Drops the handlers of the replaced widgets and adds the new ones.
    pub fn handlers_into(self, handlers: &mut Handlers) {
        handlers.retain(|(id, _), _| !self.replaced.contains(id));
        handlers.extend(self.handlers);
    }
}

pub(crate) fn children_update(
    lua: &mut Lua,
    tree: &UiNode,
    id: &str,
    children: &Table,
) -> Result<ChildrenUpdate, Error> {
    let old = tree
        .find(id)
        .ok_or_else(|| Error::runtime(format!("no widget with the id '{id}'")))?;
    if !old.kind.spec().container {
        return Err(Error::runtime(format!("'{id}' cannot have children")));
    }
    let mut handlers = Handlers::new();
    let new = UiNode {
        children: parse_children(lua, children, id, &mut handlers, 1)?,
        ..old.clone()
    };
    let patches = diff(old, &new);
    let mut checked = tree.clone();
    patches.iter().for_each(|p| apply(&mut checked, p.clone()));
    checked.validate().map_err(Error::runtime)?;
    let mut replaced = std::collections::HashSet::new();
    old.walk(&mut |node| {
        replaced.insert(node.id.clone());
    });
    replaced.remove(id);
    Ok(ChildrenUpdate {
        patches,
        handlers,
        replaced,
    })
}
