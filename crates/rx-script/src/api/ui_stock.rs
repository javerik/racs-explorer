//! `rx.ui.stock` (#31): hide and show stock parts of the main window by their ids.
//!
//! The ids and their descriptions live in the app (`app/src/scripting/stock.rs`); `list()` asks
//! for them. What a script hides comes back when the script ends; several scripts combine (a part
//! is hidden while any of them hides it). No permission is needed: Ctrl+Shift+F12 and
//! `--reset-gui` always bring the standard GUI back.
//!
//! `insert` (#32, the block at the end of this file) puts script widgets into stock bars.
//! `central{mode = …}` (#34) chooses what the central area shows; see [`CENTRAL_WINDOW`].

use rust_lua::{Error, Function, Lua, Table, Value};

use crate::ctx::ScriptCtx;
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

pub struct UiStockApi;

impl ApiModule for UiStockApi {
    fn name(&self) -> &'static str {
        "ui.stock"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        insert::install(lua, ctx, reg)?;
        let list = Binding::new("ui.stock", "list")
            .signature("(): {id: string, description: string, shown: boolean}[]")
            .doc(
                "Every stock part of the main window: its id, what it is and whether it is shown \
                 now. Ids are dotted; hiding a part hides the parts below it (`header` hides \
                 `header.menu.file`).",
            )
            .example(
                "for _, part in ipairs(rx.ui.stock.list()) do\n  print(part.id, part.shown, part.description)\nend",
            );
        reg.function(lua, ctx, list, |lua, ctx, ()| {
            let mut values = ctx.call("ui", "stock_list", vec![])?;
            values.pop().unwrap_or_default().into_lua(lua)
        })?;

        let hide = Binding::new("ui.stock", "hide")
            .signature("(ids: string | string[])")
            .doc(
                "Hides stock parts while the script runs. An unknown id is an error naming it. \
                 Ctrl+Shift+F12 always brings the standard GUI back.",
            )
            .example("rx.ui.stock.hide{\"header.menu\", \"stream_bar.snapshot\", \"image.toolbar.palette\"}");
        reg.function(lua, ctx, hide, |lua, ctx, ids: Value| {
            let ids = ids_of(lua, &ids)?;
            ctx.call("ui", "stock_hide", ids)?;
            Ok(())
        })?;

        let show = Binding::new("ui.stock", "show")
            .signature("(ids: string | string[])")
            .doc(
                "Shows stock parts this script hid. A part another script or the applied layout \
                 hides stays hidden.",
            )
            .example("rx.ui.stock.show(\"header.menu\")");
        reg.function(lua, ctx, show, |lua, ctx, ids: Value| {
            let ids = ids_of(lua, &ids)?;
            ctx.call("ui", "stock_show", ids)?;
            Ok(())
        })?;

        install_central(lua, ctx, reg)
    }
}

/// A string or a list of strings.
fn ids_of(lua: &mut Lua, value: &Value) -> Result<Vec<HostValue>, Error> {
    let wrong = || Error::runtime("ids must be a string or a list of strings");
    match HostValue::from_lua(lua, value).map_err(|_| wrong())? {
        id @ HostValue::Str(_) => Ok(vec![id]),
        HostValue::List(ids) if ids.iter().all(|id| matches!(id, HostValue::Str(_))) => Ok(ids),
        _ => Err(wrong()),
    }
}

// -------------------------------------------------------------------------------------------------
// Script widgets in stock bars (#32): `rx.ui.stock.insert` and its handle `rx.ui.stock.Insert`.
// The host keeps a copy of each tree in its slot (`app/src/scripting/stock_slots.rs`) and sends
// `ui_event`s with the window `stock:<id>`. Requests: `stock_slot_insert` (payload
// [`InsertSpec`]), `stock_slot_patch(id)` (payload `Vec<UiPatch>`), `stock_slot_remove(id)`.
// -------------------------------------------------------------------------------------------------

pub use insert::{InsertSpec, WINDOW_PREFIX};

mod insert {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;
    use std::time::Duration;

    use rust_lua::{Error, Function, Lua, Table};

    use crate::api::ui::{
        apply, children_update, extension_tree, props_update, Handlers, UiEvent, UiNode, UiPatch,
    };
    use crate::ctx::{KeepAlive, ScriptCtx};
    use crate::host::Payload;
    use crate::registry::{Binding, Registry};

    const TIMEOUT: Duration = Duration::from_secs(30);

    /// The `window` of `ui_event`s from inserted widgets is this prefix and the insert's id.
    pub const WINDOW_PREFIX: &str = "stock:";

    /// One `insert` call, for the host.
    #[derive(Debug, Clone)]
    pub struct InsertSpec {
        pub id: i64,
        /// The slot, e.g. `stream_bar`; the host checks it.
        pub at: String,
        /// A `panel` whose children go into the slot.
        pub tree: UiNode,
    }

    struct Insert {
        /// What the host shows, with the values it reported.
        tree: UiNode,
        handlers: Handlers,
        _alive: KeepAlive,
    }

    #[derive(Default)]
    struct Inserts {
        next: i64,
        open: HashMap<i64, Insert>,
    }

    type Shared = Rc<RefCell<Inserts>>;

    pub(super) fn install(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let shared = Shared::default();
        install_methods(lua, ctx, reg, &shared)?;

        // Handles find their methods in `rx.ui.stock.Insert`.
        let rx: Table = lua.get_global("rx")?;
        let ui: Table = rx.get(lua, "ui")?;
        let stock: Table = ui.get(lua, "stock")?;
        let methods: Table = stock.get(lua, "Insert")?;
        let meta = lua.create_table();
        meta.set(lua, "__index", &methods)?;
        let setmetatable: Function = lua.get_global("setmetatable")?;

        let insert = Binding::new("ui.stock", "insert")
            .signature(
                "(opts: {at: 'header' | 'stream_bar' | 'status_bar' | 'image.toolbar', children: table}): Insert",
            )
            .doc(
                "Puts script widgets (the `rx.ui` widget tree, with the same handlers as in \
                 windows) into a stock bar: `header` (menu row, after the menus), `stream_bar` \
                 (after Snapshot), `status_bar` (right part) or `image.toolbar` (end of the image \
                 view toolbar). Several inserts in one slot keep their order. They are hidden with \
                 their bar (`rx.ui.stock.hide`) and removed when the script stops. An unknown slot \
                 is an error naming it.",
            )
            .example(
                "local bar = rx.ui.stock.insert{at = \"stream_bar\", children = {\n  rx.ui.button{text = \"Grab 10\", on_click = function() print(\"grab\") end},\n  rx.ui.label{id = \"count\", text = \"0 frames\"},\n}}\nbar:update(\"count\", {text = \"10 frames\"})",
            );
        let events = shared.clone();
        reg.function(lua, ctx, insert, move |lua, ctx, opts: Table| {
            let at: Option<String> = opts.get(lua, "at")?;
            let at = at.ok_or_else(|| {
                Error::runtime("at is required: header, stream_bar, status_bar or image.toolbar")
            })?;
            let children: Option<Table> = opts.get(lua, "children")?;
            let children =
                children.ok_or_else(|| Error::runtime("children must be a list of widgets"))?;
            let id = {
                let mut inserts = shared.borrow_mut();
                inserts.next += 1;
                inserts.next
            };
            let root = lua.create_table();
            root.set(lua, "kind", "panel")?;
            root.set(lua, "children", children)?;
            let (tree, handlers) = extension_tree(lua, &root, format!("stock{id}"))?;
            let spec = InsertSpec {
                id,
                at,
                tree: tree.clone(),
            };
            let payload: Payload = Box::new(spec);
            ctx.request(
                "ui",
                "stock_slot_insert",
                Vec::new(),
                Some(payload),
                TIMEOUT,
            )?;
            let insert = Insert {
                tree,
                handlers,
                _alive: ctx.keep_alive(),
            };
            shared.borrow_mut().open.insert(id, insert);
            let handle = lua.create_table();
            handle.set(lua, "id", id)?;
            setmetatable.call::<Table>(lua, (&handle, &meta))
        })?;

        ctx.on_event(move |lua, ctx, event| {
            let Some(event) = UiEvent::from_hook(event) else {
                return Ok(());
            };
            let Some(id) = event
                .window
                .strip_prefix(WINDOW_PREFIX)
                .and_then(|id| id.parse::<i64>().ok())
            else {
                return Ok(());
            };
            let handler = {
                let mut inserts = events.borrow_mut();
                let Some(insert) = inserts.open.get_mut(&id) else {
                    return Ok(());
                };
                if let Some(node) = insert.tree.find_mut(&event.id) {
                    if let Ok(value) = node.kind.check("value", event.value.clone()) {
                        node.props.insert("value".into(), value);
                    }
                }
                let key = (event.id, event.event);
                insert.handlers.get(&key).cloned()
            };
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

    fn install_methods(
        lua: &mut Lua,
        ctx: &ScriptCtx,
        reg: &mut Registry,
        shared: &Shared,
    ) -> Result<(), Error> {
        let update = Binding::new("ui.stock.Insert", "update")
            .signature("(self, id: string, props: table): boolean")
            .doc("Changes properties and handlers of an inserted widget. `false` if it is removed.")
            .example("bar:update(\"count\", {text = \"10 frames\"})");
        let inserts = shared.clone();
        reg.function(lua, ctx, update, move |lua, ctx, args| {
            let (this, id, props): (Table, String, Table) = args;
            let insert: i64 = this.get(lua, "id")?;
            let Some(node) = find(&inserts, insert, &id)? else {
                return Ok(false);
            };
            let (patch, handlers) = props_update(lua, &node, &props)?;
            if let Some(patch) = patch {
                send_patches(ctx, &inserts, insert, vec![patch])?;
            }
            if let Some(insert) = inserts.borrow_mut().open.get_mut(&insert) {
                insert.handlers.extend(handlers);
            }
            Ok(true)
        })?;

        let set_children = Binding::new("ui.stock.Insert", "set_children")
            .signature("(self, id: string, children: table): boolean")
            .doc(
                "Replaces the children of a container, like `Window:set_children`. The insert's \
                 own top level has the id `stock<n>` (`n` is the handle's `id`). `false` if it is \
                 removed.",
            )
            .example("bar:set_children(\"stock\" .. bar.id, {rx.ui.label{text = \"Done\"}})");
        let inserts = shared.clone();
        reg.function(lua, ctx, set_children, move |lua, ctx, args| {
            let (this, id, children): (Table, String, Table) = args;
            let insert: i64 = this.get(lua, "id")?;
            let tree = match inserts.borrow().open.get(&insert) {
                Some(insert) => insert.tree.clone(),
                None => return Ok(false),
            };
            let mut update = children_update(lua, &tree, &id, &children)?;
            if !update.patches.is_empty() {
                let patches = std::mem::take(&mut update.patches);
                send_patches(ctx, &inserts, insert, patches)?;
            }
            if let Some(insert) = inserts.borrow_mut().open.get_mut(&insert) {
                update.handlers_into(&mut insert.handlers);
            }
            Ok(true)
        })?;

        let value = Binding::new("ui.stock.Insert", "value")
            .signature("(self, id: string): any")
            .doc("The current value of an inserted input widget. `nil` if it is removed.")
            .example("local level = bar:value(\"level\")");
        let inserts = shared.clone();
        reg.function(lua, ctx, value, move |lua, _, args| {
            let (this, id): (Table, String) = args;
            let insert: i64 = this.get(lua, "id")?;
            let node = find(&inserts, insert, &id)?;
            let value = node.and_then(|mut node| node.props.remove("value"));
            value.unwrap_or_default().into_lua(lua)
        })?;

        let remove = Binding::new("ui.stock.Insert", "remove")
            .signature("(self)")
            .doc("Removes the inserted widgets from their bar.")
            .example("bar:remove()");
        let inserts = shared.clone();
        reg.function(lua, ctx, remove, move |lua, ctx, this: Table| {
            let id: i64 = this.get(lua, "id")?;
            let removed = inserts.borrow_mut().open.remove(&id);
            if removed.is_some() {
                ctx.call("ui", "stock_slot_remove", vec![id.into()])?;
            }
            Ok(())
        })
    }

    /// A copy of a widget; `None` if the insert is removed.
    fn find(inserts: &Shared, insert: i64, id: &str) -> Result<Option<UiNode>, Error> {
        let inserts = inserts.borrow();
        let Some(insert) = inserts.open.get(&insert) else {
            return Ok(None);
        };
        match insert.tree.find(id) {
            Some(node) => Ok(Some(node.clone())),
            None => Err(Error::runtime(format!("no widget with the id '{id}'"))),
        }
    }

    fn send_patches(
        ctx: &ScriptCtx,
        inserts: &Shared,
        insert: i64,
        patches: Vec<UiPatch>,
    ) -> Result<(), Error> {
        let payload: Payload = Box::new(patches.clone());
        let args = vec![insert.into()];
        ctx.request("ui", "stock_slot_patch", args, Some(payload), TIMEOUT)?;
        if let Some(insert) = inserts.borrow_mut().open.get_mut(&insert) {
            patches.into_iter().for_each(|p| apply(&mut insert.tree, p));
        }
        Ok(())
    }
}

// Central area (#34) ------------------------------------------------------------------------------

/// The id of the `rx.ui` window that holds a script's tree in the central area. The app draws it
/// there instead of as a window.
pub const CENTRAL_WINDOW: &str = "rx.central";

/// `rx.ui.stock.central{mode = …}` requests `stock_central(mode)`. For `script` it first opens the
/// tree as the window [`CENTRAL_WINDOW`] with `rx.ui.window`, so the handle, its methods and the
/// events are those of a window.
fn install_central(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
    let central = Binding::new("ui.stock", "central")
        .signature("(opts: {mode: 'views' | 'image' | 'script', children?: table}): Window?")
        .doc(
            "Chooses what the central area shows: `views` the stock image and analysis views, \
             `image` only the image stream (no tabs, view headers or image toolbar; zoom, pan, \
             tools and the pixel readout keep working), `script` the widget tree `children` with \
             its events. For `script` it returns a `Window` handle (`update`, `set_children`, \
             `value`); the next call replaces the tree. The views keep their settings and the \
             stream keeps running meanwhile. The last script that sets a mode wins; when it \
             stops, and on Ctrl+Shift+F12, the area shows the views again.",
        )
        .example(
            "local wizard = rx.ui.stock.central{mode = 'script', children = {\n  rx.ui.label{id = 'step', text = 'Step 1: connect the camera'},\n  rx.ui.button{text = 'Next', on_click = function()\n    rx.ui.stock.central{mode = 'image'}\n  end},\n}}",
        );
    reg.function(lua, ctx, central, |lua, ctx, opts: Table| {
        let mode: Option<String> = opts.get(lua, "mode")?;
        let mode = mode.unwrap_or_default();
        if !["views", "image", "script"].contains(&mode.as_str()) {
            return Err(Error::runtime("mode must be 'views', 'image' or 'script'"));
        }
        let children: Option<Table> = opts.get(lua, "children")?;
        if mode == "script" && children.is_none() {
            return Err(Error::runtime("mode 'script' needs children = {…}"));
        }
        let rx: Table = lua.get_global("rx")?;
        let ui: Table = rx.get(lua, "ui")?;

        // The tree of an earlier call goes.
        let get: Function = ui.get(lua, "get")?;
        let old = ctx.call_function(lua, &get, (CENTRAL_WINDOW,))?;
        if let Some(old) = old.first().and_then(Value::as_table) {
            // Handles find their methods in `rx.ui.Window` (not with a raw get).
            let methods: Table = ui.get(lua, "Window")?;
            let close: Function = methods.get(lua, "close")?;
            ctx.call_function(lua, &close, (old,))?;
        }

        let mut handle = Value::Nil;
        if let (Some(children), "script") = (children, mode.as_str()) {
            let props = lua.create_table();
            props.set(lua, "id", CENTRAL_WINDOW)?;
            props.set(lua, "children", children)?;
            let window: Function = ui.get(lua, "window")?;
            let opened = ctx.call_function(lua, &window, (props,))?;
            handle = opened.into_iter().next().unwrap_or(Value::Nil);
        }
        ctx.call("ui", "stock_central", vec![mode.into()])?;
        Ok(handle)
    })
}
