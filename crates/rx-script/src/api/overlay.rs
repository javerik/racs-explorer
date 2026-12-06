//! `rx.image.overlay`, `rx.image.overlays` and `rx.image.clear_overlays` (#33): live text,
//! markers, lines, rectangles and circles over the image stream, in image pixel coordinates.
//!
//! Fields are checked here, on the script thread, so mistakes are errors at the call; the host
//! gets typed [`ImageOverlay`]s. Every call is one request, also `overlays(list)` with hundreds of
//! entries: per frame a script sends one batch, waits for the GUI's next frame and so never gets
//! ahead of it, and the GUI swaps the whole list at once (no half-updated frame).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;

use rust_lua::{Error, Function, Lua, Table, Value};

use crate::ctx::{KeepAlive, ScriptCtx};
use crate::host::Payload;
use crate::registry::{Binding, Registry};
use crate::value::HostValue;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Most overlays one `overlays` call may draw.
pub const MAX_OVERLAYS: usize = 10_000;
/// Default colour: yellow, visible on the grey and colour palettes.
pub const DEFAULT_COLOR: [u8; 4] = [255, 214, 0, 255];
const FIELDS: &[&str] = &[
    "kind", "x", "y", "x0", "y0", "x1", "y1", "r", "color", "fill", "width", "size", "text",
];

/// What an overlay draws. Points are image pixel coordinates: `(x, y)` is the centre of pixel
/// `(x, y)`, fractions are allowed.
#[derive(Debug, Clone, PartialEq)]
pub enum OverlayShape {
    /// Text with its top-left corner at the point.
    Text {
        at: [f64; 2],
        text: String,
    },
    /// A `+` centred on the point.
    Marker {
        at: [f64; 2],
    },
    Line {
        from: [f64; 2],
        to: [f64; 2],
    },
    /// Corners at two points.
    Rect {
        from: [f64; 2],
        to: [f64; 2],
    },
    /// Radius `r` in image pixels.
    Circle {
        at: [f64; 2],
        r: f64,
    },
}

/// One overlay as the image view draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageOverlay {
    pub shape: OverlayShape,
    /// RGBA, not premultiplied.
    pub color: [u8; 4],
    /// Rectangle and circle fill, text background.
    pub fill: Option<[u8; 4]>,
    /// Line width in screen points.
    pub width: f32,
    /// Text height or marker size in screen points.
    pub size: f32,
}

/// `overlay_put`: adds or replaces the overlay `id` of the script.
#[derive(Debug, Clone)]
pub struct OverlayPut {
    pub id: i64,
    pub overlay: ImageOverlay,
}

/// Checks an overlay's fields (keys of the Lua table) and builds it.
pub fn parse(fields: &BTreeMap<String, HostValue>) -> Result<ImageOverlay, String> {
    if let Some(key) = fields.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        return Err(format!(
            "unknown overlay field '{key}' (fields: {})",
            FIELDS.join(", ")
        ));
    }
    let kind = match fields.get("kind") {
        Some(HostValue::Str(kind)) => kind.as_str(),
        Some(_) => return Err("kind must be a string".into()),
        None => return Err("kind is required".into()),
    };
    let point = |x: &str, y: &str| -> Result<[f64; 2], String> {
        Ok([coordinate(fields, x)?, coordinate(fields, y)?])
    };
    let shape = match kind {
        "text" => OverlayShape::Text {
            at: point("x", "y")?,
            text: match fields.get("text") {
                Some(HostValue::Str(text)) => text.clone(),
                Some(HostValue::Int(v)) => v.to_string(),
                Some(HostValue::Float(v)) => v.to_string(),
                Some(_) => return Err("text must be a string".into()),
                None => return Err("text is required".into()),
            },
        },
        "marker" => OverlayShape::Marker {
            at: point("x", "y")?,
        },
        "line" => OverlayShape::Line {
            from: point("x0", "y0")?,
            to: point("x1", "y1")?,
        },
        "rect" => OverlayShape::Rect {
            from: point("x0", "y0")?,
            to: point("x1", "y1")?,
        },
        "circle" => {
            let r = coordinate(fields, "r")?;
            if r < 0.0 {
                return Err("r must not be negative".into());
            }
            OverlayShape::Circle {
                at: point("x", "y")?,
                r,
            }
        }
        other => {
            return Err(format!(
                "unknown overlay kind '{other}' (text, marker, line, rect or circle)"
            ))
        }
    };
    let default_size = if kind == "text" { 14.0 } else { 12.0 };
    Ok(ImageOverlay {
        shape,
        color: match fields.get("color") {
            None => DEFAULT_COLOR,
            Some(value) => color(value).map_err(|e| format!("color: {e}"))?,
        },
        fill: match fields.get("fill") {
            None | Some(HostValue::Bool(false)) => None,
            Some(value) => Some(color(value).map_err(|e| format!("fill: {e}"))?),
        },
        width: number(fields, "width", 1.5, 0.1, 50.0)?,
        size: number(fields, "size", default_size, 4.0, 200.0)?,
    })
}

fn coordinate(fields: &BTreeMap<String, HostValue>, key: &str) -> Result<f64, String> {
    let value = match fields.get(key) {
        Some(HostValue::Int(v)) => *v as f64,
        Some(HostValue::Float(v)) => *v,
        Some(_) => return Err(format!("{key} must be a number")),
        None => return Err(format!("{key} is required")),
    };
    if !value.is_finite() || value.abs() > 1e7 {
        return Err(format!("{key} is out of range"));
    }
    Ok(value)
}

fn number(
    fields: &BTreeMap<String, HostValue>,
    key: &str,
    default: f32,
    min: f32,
    max: f32,
) -> Result<f32, String> {
    let value = match fields.get(key) {
        None => return Ok(default),
        Some(HostValue::Int(v)) => *v as f64,
        Some(HostValue::Float(v)) => *v,
        Some(_) => return Err(format!("{key} must be a number")),
    };
    if !(f64::from(min)..=f64::from(max)).contains(&value) {
        return Err(format!("{key} must be between {min} and {max}"));
    }
    Ok(value as f32)
}

/// `"#rrggbb"`, `"#rrggbbaa"` or `{r, g, b [, a]}` with 0–255.
pub fn color(value: &HostValue) -> Result<[u8; 4], String> {
    let wrong = || "use '#rrggbb', '#rrggbbaa' or {r, g, b [, a]} with 0-255".to_string();
    match value {
        HostValue::Str(text) => {
            let hex = text.strip_prefix('#').ok_or_else(wrong)?;
            if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(wrong());
            }
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| wrong());
            let alpha = if hex.len() == 8 { byte(6)? } else { 255 };
            Ok([byte(0)?, byte(2)?, byte(4)?, alpha])
        }
        HostValue::List(parts) if (3..=4).contains(&parts.len()) => {
            let mut rgba = [255u8; 4];
            for (slot, part) in rgba.iter_mut().zip(parts) {
                *slot = match part {
                    HostValue::Int(v) => u8::try_from(*v).map_err(|_| wrong())?,
                    HostValue::Float(v) if v.fract() == 0.0 && (0.0..=255.0).contains(v) => {
                        *v as u8
                    }
                    _ => return Err(wrong()),
                };
            }
            Ok(rgba)
        }
        _ => Err(wrong()),
    }
}

/// The fields of a Lua table (an empty table has none).
fn fields_of(lua: &mut Lua, value: &Value) -> Result<BTreeMap<String, HostValue>, Error> {
    match HostValue::from_lua(lua, value) {
        Ok(HostValue::Map(fields)) => Ok(fields),
        Ok(HostValue::List(items)) if items.is_empty() => Ok(BTreeMap::new()),
        _ => Err(Error::runtime(
            "an overlay is a table like {kind = 'marker', x = 10, y = 20}",
        )),
    }
}

/// Script side: the fields of every handle (for `set`) and what keeps the script running.
#[derive(Default)]
struct Overlays {
    next: i64,
    fields: HashMap<i64, BTreeMap<String, HostValue>>,
    handles: Option<KeepAlive>,
    batch: Option<KeepAlive>,
}

impl Overlays {
    fn keep(&mut self, ctx: &ScriptCtx) {
        if self.fields.is_empty() {
            self.handles = None;
        } else if self.handles.is_none() {
            self.handles = Some(ctx.keep_alive());
        }
    }
}

type Shared = Rc<RefCell<Overlays>>;

/// Installs the overlay functions into `rx.image` and the handle methods into `rx.image.Overlay`.
pub(crate) fn install(lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
    let shared = Shared::default();

    let set = Binding::new("image.Overlay", "set")
        .signature("(self, fields: table)")
        .doc(
            "Changes some fields of the overlay; the others keep their value (also `kind`). \
             `fill = false` removes the fill.",
        )
        .example("label:set{text = string.format(\"%.1f\", value), color = \"#ff4040\"}");
    let state = shared.clone();
    reg.function(
        lua,
        ctx,
        set,
        move |lua, ctx, (this, new): (Table, Value)| {
            let id: i64 = this.get(lua, "id")?;
            let new = fields_of(lua, &new)?;
            let mut fields = state
                .borrow()
                .fields
                .get(&id)
                .cloned()
                .ok_or_else(|| Error::runtime("the overlay was removed"))?;
            fields.extend(new);
            let overlay = parse(&fields).map_err(Error::runtime)?;
            send(ctx, "overlay_put", Box::new(OverlayPut { id, overlay }))?;
            state.borrow_mut().fields.insert(id, fields);
            Ok(())
        },
    )?;

    let remove = Binding::new("image.Overlay", "remove")
        .signature("(self)")
        .doc("Removes the overlay from the image. Removing it twice does nothing.")
        .example("marker:remove()");
    let state = shared.clone();
    reg.function(lua, ctx, remove, move |lua, ctx, this: Table| {
        let id: i64 = this.get(lua, "id")?;
        if state.borrow_mut().fields.remove(&id).is_some() {
            ctx.call("image", "overlay_remove", vec![id.into()])?;
        }
        state.borrow_mut().keep(ctx);
        Ok(())
    })?;

    let rx: Table = lua.get_global("rx")?;
    let image: Table = rx.get(lua, "image")?;
    let methods: Table = image.get(lua, "Overlay")?;
    let meta = lua.create_table();
    meta.set(lua, "__index", &methods)?;
    let setmetatable: Function = lua.get_global("setmetatable")?;

    let overlay = Binding::new("image", "overlay")
        .signature(
            "(fields: {kind: 'text'|'marker'|'line'|'rect'|'circle', x?, y?, x0?, y0?, x1?, y1?, \
             r?, text?, color?, fill?, width?, size?}): Overlay",
        )
        .doc(
            "Draws an overlay over the image stream until it is removed or the script stops (it \
             keeps the script running). Coordinates are image pixels, `(x, y)` is the centre of \
             pixel `(x, y)`, fractions are allowed: `text` and `marker` use `x, y` (the text's \
             top-left corner), `circle` `x, y` and the radius `r` in pixels, `line` and `rect` \
             `x0, y0, x1, y1`. `color` and `fill` are `'#rrggbb'`, `'#rrggbbaa'` or \
             `{r, g, b [, a]}` (default yellow, no fill; `fill` is the background of a text). \
             `width` (line width, default 1.5) and `size` (text height, default 14, or marker \
             size, default 12) are screen points, so they stay the same at every zoom. Overlays \
             follow zoom and pan, are drawn above the user's shapes and are neither selectable \
             nor exported. Returns a handle with `set{...}` and `remove()`.",
        )
        .example(
            "local cross = rx.image.overlay{kind = \"marker\", x = 320, y = 240, color = \"#00ff00\"}\nlocal label = rx.image.overlay{kind = \"text\", x = 330, y = 250, text = \"peak\", fill = \"#00000099\"}",
        );
    let state = shared.clone();
    reg.function(lua, ctx, overlay, move |lua, ctx, fields: Value| {
        let fields = fields_of(lua, &fields)?;
        let overlay = parse(&fields).map_err(Error::runtime)?;
        let id = {
            let mut state = state.borrow_mut();
            state.next += 1;
            state.next
        };
        send(ctx, "overlay_put", Box::new(OverlayPut { id, overlay }))?;
        let mut shared = state.borrow_mut();
        shared.fields.insert(id, fields);
        shared.keep(ctx);
        drop(shared);
        let handle = lua.create_table();
        handle.set(lua, "id", id)?;
        let handle = setmetatable.call::<Table>(lua, (&handle, &meta))?;
        Ok(handle.to_value())
    })?;

    let overlays = Binding::new("image", "overlays")
        .signature("(list: table[])")
        .doc(
            "Replaces the overlays of the previous `overlays` call with this list, in one request \
             (each entry like the fields of `overlay`). Use it for many overlays that change every \
             frame, e.g. markers from a `frame_shown` hook; an empty list removes them. They are \
             drawn below the overlays made with `overlay`, which stay. At most 10000 entries.",
        )
        .example(
            "rx.on(\"frame_shown\", function()\n  local list = {}\n  for i = 0, 199 do\n    list[#list + 1] = {kind = \"marker\", x = (i * 37) % 640, y = (i * 53) % 480}\n  end\n  rx.image.overlays(list)\nend)",
        );
    let state = shared.clone();
    reg.function(lua, ctx, overlays, move |lua, ctx, list: Value| {
        let wrong = || Error::runtime("overlays takes a list of overlay tables");
        let items = match HostValue::from_lua(lua, &list).map_err(|_| wrong())? {
            HostValue::List(items) => items,
            _ => return Err(wrong()),
        };
        if items.len() > MAX_OVERLAYS {
            return Err(Error::runtime(format!(
                "at most {MAX_OVERLAYS} overlays per call"
            )));
        }
        let mut parsed = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            let fields = match item {
                HostValue::Map(fields) => fields,
                _ => return Err(Error::runtime(format!("overlay {}: not a table", i + 1))),
            };
            let overlay =
                parse(fields).map_err(|e| Error::runtime(format!("overlay {}: {e}", i + 1)))?;
            parsed.push(overlay);
        }
        let empty = parsed.is_empty();
        send(ctx, "overlays", Box::new(parsed))?;
        let mut state = state.borrow_mut();
        state.batch = if empty { None } else { Some(ctx.keep_alive()) };
        Ok(())
    })?;

    let clear = Binding::new("image", "clear_overlays")
        .signature("()")
        .doc("Removes every overlay of this script (handles and the `overlays` list).")
        .example("rx.image.clear_overlays()");
    reg.function(lua, ctx, clear, move |_lua, ctx, ()| {
        ctx.call("image", "overlay_clear", vec![])?;
        let mut state = shared.borrow_mut();
        state.fields.clear();
        state.batch = None;
        state.keep(ctx);
        Ok(())
    })
}

fn send(ctx: &ScriptCtx, op: &str, payload: Payload) -> Result<(), Error> {
    ctx.request("image", op, Vec::new(), Some(payload), TIMEOUT)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, HostValue)]) -> BTreeMap<String, HostValue> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn s(text: &str) -> HostValue {
        HostValue::Str(text.into())
    }

    #[test]
    fn every_kind_parses_with_defaults() {
        let marker = parse(&fields(&[
            ("kind", s("marker")),
            ("x", 3.into()),
            ("y", HostValue::Float(4.5)),
        ]))
        .unwrap();
        assert_eq!(marker.shape, OverlayShape::Marker { at: [3.0, 4.5] });
        assert_eq!(marker.color, DEFAULT_COLOR);
        assert_eq!((marker.width, marker.size, marker.fill), (1.5, 12.0, None));

        let text = parse(&fields(&[
            ("kind", s("text")),
            ("x", 1.into()),
            ("y", 2.into()),
            ("text", HostValue::Float(2.5)),
            ("fill", s("#00000080")),
        ]))
        .unwrap();
        assert_eq!(
            text.shape,
            OverlayShape::Text {
                at: [1.0, 2.0],
                text: "2.5".into()
            }
        );
        assert_eq!((text.size, text.fill), (14.0, Some([0, 0, 0, 128])));

        let rect = parse(&fields(&[
            ("kind", s("rect")),
            ("x0", 1.into()),
            ("y0", 2.into()),
            ("x1", 3.into()),
            ("y1", 4.into()),
            (
                "color",
                HostValue::List(vec![255.into(), 0.into(), 0.into()]),
            ),
            ("width", 3.into()),
        ]))
        .unwrap();
        assert_eq!(
            rect.shape,
            OverlayShape::Rect {
                from: [1.0, 2.0],
                to: [3.0, 4.0]
            }
        );
        assert_eq!((rect.color, rect.width), ([255, 0, 0, 255], 3.0));

        let circle = parse(&fields(&[
            ("kind", s("circle")),
            ("x", 10.into()),
            ("y", 10.into()),
            ("r", 5.into()),
        ]))
        .unwrap();
        assert_eq!(
            circle.shape,
            OverlayShape::Circle {
                at: [10.0, 10.0],
                r: 5.0
            }
        );
    }

    #[test]
    fn mistakes_are_named() {
        let error = |pairs: &[(&str, HostValue)]| parse(&fields(pairs)).unwrap_err();
        assert!(error(&[]).contains("kind is required"));
        assert!(error(&[("kind", s("star"))]).contains("'star'"));
        assert!(error(&[("kind", s("marker")), ("x", 1.into())]).contains("y is required"));
        assert!(error(&[("kind", s("marker")), ("xx", 1.into())]).contains("'xx'"));
        let marker = [("kind", s("marker")), ("x", 1.into()), ("y", 1.into())];
        let with = |key: &str, value: HostValue| {
            let mut all = fields(&marker);
            all.insert(key.into(), value);
            parse(&all).unwrap_err()
        };
        assert!(with("color", s("red")).starts_with("color:"));
        assert!(with("color", s("#12345")).starts_with("color:"));
        assert!(with(
            "fill",
            HostValue::List(vec![1.into(), 300.into(), 0.into()])
        )
        .starts_with("fill:"));
        assert!(with("width", 0.into()).contains("width must be between"));
        assert!(with("x", HostValue::Float(f64::NAN)).contains("x is out of range"));
        let circle = fields(&[
            ("kind", s("circle")),
            ("x", 1.into()),
            ("y", 1.into()),
            ("r", (-1).into()),
        ]);
        assert!(parse(&circle).unwrap_err().contains("negative"));
    }

    #[test]
    fn colors() {
        assert_eq!(color(&s("#ff8000")), Ok([255, 128, 0, 255]));
        assert_eq!(color(&s("#FF800040")), Ok([255, 128, 0, 64]));
        let list = HostValue::List(vec![1.into(), 2.into(), 3.into(), HostValue::Float(4.0)]);
        assert_eq!(color(&list), Ok([1, 2, 3, 4]));
        assert!(color(&HostValue::List(vec![1.into(), 2.into()])).is_err());
    }
}
