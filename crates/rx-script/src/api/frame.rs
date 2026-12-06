//! `rx.frame` (#9): read the current / next frame and analyse its parts with `rx-data`.
//!
//! `rx.frame.current()` and `rx.frame.wait{timeout_ms=}` ask the application for a typed payload
//! (the `Arc<Frame>` itself), so pixels never cross into Lua. [`LuaFrame`] is the userdata other
//! namespaces (#10 io, #11 view) accept as an argument without copying.

use std::sync::Arc;
use std::time::Duration;

use rust_lua::{AnyUserData, Error, FromLua, IntoLua, Lua, UserData, UserDataMethods, Value};
use rx_camera::acquisition::Frame;
use rx_data::layout::PartDesc;
use rx_data::linefit;
use rx_data::norming::PixelNorming;
use rx_data::pixel::ViewDepth;
use rx_data::raster::{sample_profile, Line, Point, ProfileOptions};
use rx_data::stats::{rect_stats, Stats, StatsOptions};
use rx_data::view::DataView;

use crate::ctx::ScriptCtx;
use crate::host::Payload;
use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;

/// Largest Lua array [`LuaFrame::to_table`], [`LuaFrame::row`] or [`LuaFrame::column`] build.
const MAX_TABLE_ELEMENTS: usize = 1_000_000;
/// Largest accepted `bins` of [`histogram`].
const MAX_BINS: usize = 65_536;
/// `rx.frame.wait()` without a `timeout_ms`.
const DEFAULT_WAIT_MS: u64 = 5_000;
/// Extra time the script waits for the host to answer a request (the host ticks once per frame).
const HOST_MARGIN: Duration = Duration::from_secs(5);

/// The `Frame` userdata: a cheap `Arc` clone of the frame the script asked for.
pub struct LuaFrame(Arc<Frame>);

impl LuaFrame {
    /// The frame behind this userdata (for `rx.io` / `rx.view` without copying).
    pub fn frame(&self) -> &Arc<Frame> {
        &self.0
    }
}

impl UserData for LuaFrame {
    fn add_methods(_methods: &mut UserDataMethods<Self>) {}

    fn type_name() -> &'static str {
        "Frame"
    }
}

/// The `rx.frame` namespace.
pub struct FrameApi;

impl ApiModule for FrameApi {
    fn name(&self) -> &'static str {
        "frame"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let current = Binding::new("frame", "current")
            .signature("(): Frame|nil")
            .doc("The frame currently shown in the image view, or nil.")
            .example("local frame = rx.frame.current()");
        reg.function(lua, ctx, current, |lua, ctx, ()| {
            let (_, payload) = ctx.request("frame", "current", Vec::new(), None, HOST_MARGIN)?;
            frame_reply(lua, ctx, payload)
        })?;

        let wait = Binding::new("frame", "wait")
            .signature("(opts?: {timeout_ms?: number}): Frame|nil")
            .doc("Waits for the next new frame; nil after `timeout_ms` (default 5000).")
            .example("local frame = rx.frame.wait{timeout_ms = 10000}");
        reg.function(lua, ctx, wait, |lua, ctx, arg: Value| {
            let timeout_ms = wait_timeout(lua, &arg)?;
            let timeout = Duration::from_millis(timeout_ms);
            let request_timeout = timeout.saturating_add(HOST_MARGIN);
            let (_, payload) = ctx.request(
                "frame",
                "wait",
                vec![HostValue::Int(
                    i64::try_from(timeout_ms).unwrap_or(i64::MAX),
                )],
                None,
                request_timeout,
            )?;
            frame_reply(lua, ctx, payload)
        })?;
        Ok(())
    }
}

fn wait_timeout(lua: &mut Lua, value: &Value) -> Result<u64, Error> {
    match value {
        Value::Nil => Ok(DEFAULT_WAIT_MS),
        Value::Table(table) => {
            let ms: Option<i64> = table.get(lua, "timeout_ms")?;
            Ok(ms.map_or(DEFAULT_WAIT_MS, |ms| u64::try_from(ms).unwrap_or(0)))
        }
        value => Ok(u64::try_from(i64::from_lua(value.clone())?).unwrap_or(0)),
    }
}

fn frame_reply(lua: &mut Lua, ctx: &ScriptCtx, payload: Option<Payload>) -> Result<Value, Error> {
    let Some(payload) = payload else {
        return Ok(Value::Nil);
    };
    let frame = payload
        .downcast::<Arc<Frame>>()
        .map_err(|_| Error::runtime("the application sent no frame"))?;
    Ok(frame_userdata(lua, ctx, (*frame).clone())?.to_value())
}

/// Wraps `frame`, installing the methods into its metatable the first time in this Lua state.
fn frame_userdata(lua: &mut Lua, ctx: &ScriptCtx, frame: Arc<Frame>) -> Result<AnyUserData, Error> {
    let userdata = lua.create_userdata(LuaFrame(frame));
    let metatable = userdata
        .metatable(lua)?
        .ok_or_else(|| Error::runtime("the Frame userdata has no metatable"))?;
    let index: Value = metatable.get(lua, "__index")?;
    if index.is_nil() {
        let methods = lua.create_table();
        for (name, method) in METHODS {
            let function = ctx.create_function(lua, method)?;
            methods.set(lua, name, function)?;
        }
        metatable.set(lua, "__index", methods)?;
    }
    Ok(userdata)
}

type Method = fn(&mut Lua, &ScriptCtx, Vec<Value>) -> Result<Vec<Value>, Error>;

const METHODS: [(&str, Method); 14] = [
    ("id", method_id),
    ("timestamp", method_timestamp),
    ("parts", method_parts),
    ("get", method_get),
    ("get_normed", method_get_normed),
    ("row", method_row),
    ("column", method_column),
    ("to_table", method_to_table),
    ("stats", method_stats),
    ("profile", method_profile),
    ("linefit", method_linefit),
    ("detrend", method_detrend),
    ("histogram", method_histogram),
    ("threshold_count", method_threshold_count),
];

/// Documentation of one `Frame` userdata method, for the generated API reference.
pub struct FrameMethodDoc {
    pub name: &'static str,
    pub signature: &'static str,
    pub doc: &'static str,
    pub example: &'static str,
}

/// Every method installed by [`frame_userdata`], in [`METHODS`] order.
pub const METHOD_DOCS: &[FrameMethodDoc] = &[
    FrameMethodDoc {
        name: "id",
        signature: "(): integer",
        doc: "Number of the frame in the camera's stream.",
        example: "local id = frame:id()",
    },
    FrameMethodDoc {
        name: "timestamp",
        signature: "(): integer",
        doc: "Capture timestamp in nanoseconds.",
        example: "local ns = frame:timestamp()",
    },
    FrameMethodDoc {
        name: "parts",
        signature: "(): table[]",
        doc: "Every part with `index` (1-based), `purpose`, `region_id`, `region`, `width`, `height`, `pixel_format`, `offset` and `stride`.",
        example: "for _, part in ipairs(frame:parts()) do print(part.index, part.width, part.height) end",
    },
    FrameMethodDoc {
        name: "get",
        signature: "(part: integer, x: integer, y: integer): integer|nil",
        doc: "Raw value of the pixel at the 0-based `x`, `y` in part `part` (1-based); nil outside the part.",
        example: "local value = frame:get(1, 100, 20)",
    },
    FrameMethodDoc {
        name: "get_normed",
        signature: "(part: integer, x: integer, y: integer): number|nil",
        doc: "Value of the pixel at `x`, `y` after the part's PixelNorming, in its physical unit (often sub-pixels).",
        example: "local z = frame:get_normed(1, 100, 20)",
    },
    FrameMethodDoc {
        name: "row",
        signature: "(part: integer, y: integer): integer[]",
        doc: "The raw values of one 0-based row of a part.",
        example: "local row = frame:row(1, 20)",
    },
    FrameMethodDoc {
        name: "column",
        signature: "(part: integer, x: integer): integer[]",
        doc: "The raw values of one 0-based column of a part.",
        example: "local column = frame:column(1, 100)",
    },
    FrameMethodDoc {
        name: "to_table",
        signature: "(part: integer): integer[][]",
        doc: "All values of a part as rows of raw numbers. Large parts may exceed the table limit.",
        example: "local pixels = frame:to_table(1)",
    },
    FrameMethodDoc {
        name: "stats",
        signature: "(part: integer [, rect: table]): table",
        doc: "Statistics of a part or of `rect = {x0, y0, x1, y1}` (0-based, inclusive): `count`, `min`, `max`, `mean`, `std` and `range`.",
        example: "local stats = frame:stats(1, {x0 = 0, y0 = 0, x1 = 99, y1 = 99})",
    },
    FrameMethodDoc {
        name: "profile",
        signature: "(part: integer, x0: integer, y0: integer, x1: integer, y1: integer): table[]",
        doc: "Samples a line through the part. Every point has `x`, `z` (normed), `raw`, `px` and `py`.",
        example: "local points = frame:profile(1, 0, 20, 999, 20)",
    },
    FrameMethodDoc {
        name: "linefit",
        signature: "(values: number[]): table|nil",
        doc: "Robust line fit of a list of numbers. Returns `slope`, `intercept`, `residual_std`, `iterations`, `outlier_percent` and `inliers`; nil if there are too few points.",
        example: "local fit = frame:linefit({1, 2.1, 3.2, 4.1})",
    },
    FrameMethodDoc {
        name: "detrend",
        signature: "(values: number[]): number[]",
        doc: "Removes the robust line from a list of numbers and returns the residuals around the fitted line's mean.",
        example: "local residuals = frame:detrend({1, 2.1, 3.2, 4.1})",
    },
    FrameMethodDoc {
        name: "histogram",
        signature: "(part: integer, bins: integer [, rect: table]): table",
        doc: "Histogram of a part or rectangle: `counts`, `lo`, `hi`, `min`, `max` and `total`.",
        example: "local histogram = frame:histogram(1, 256)",
    },
    FrameMethodDoc {
        name: "threshold_count",
        signature: "(part: integer, lo: integer, hi: integer [, rect: table]): integer",
        doc: "Number of pixels whose raw value is between `lo` and `hi` (inclusive).",
        example: "local bright = frame:threshold_count(1, 1000, 65535)",
    },
];

/// The frame inside a `Frame` userdata value, for other namespaces (`rx.io`, `rx.view`).
pub fn frame_of(lua: &mut Lua, value: &Value) -> Result<Arc<Frame>, Error> {
    let userdata = value
        .as_userdata()
        .ok_or_else(|| Error::runtime("expected a Frame"))?;
    userdata
        .borrow::<LuaFrame, _>(lua, |frame| frame.0.clone())
        .map_err(|_| Error::runtime("expected a Frame userdata"))
}

/// `rx.frame.current()` for other namespaces: the shown frame as a `Frame` userdata, or nil.
pub fn current(lua: &mut Lua, ctx: &ScriptCtx) -> Result<Value, Error> {
    let (_, payload) = ctx.request("frame", "current", Vec::new(), None, HOST_MARGIN)?;
    frame_reply(lua, ctx, payload)
}

fn frame_self(lua: &mut Lua, args: &[Value]) -> Result<Arc<Frame>, Error> {
    let userdata = args
        .first()
        .and_then(Value::as_userdata)
        .ok_or_else(|| Error::runtime("a Frame method needs a Frame"))?;
    userdata
        .borrow::<LuaFrame, _>(lua, |frame| frame.0.clone())
        .map_err(|_| Error::runtime("expected a Frame userdata"))
}

fn int_arg(args: &[Value], index: usize, name: &str) -> Result<i64, Error> {
    let value = args
        .get(index)
        .ok_or_else(|| Error::runtime(format!("missing argument #{index}: {name}")))?;
    i64::from_lua(value.clone())
        .map_err(|_| Error::runtime(format!("argument #{index} ({name}) must be an integer")))
}

fn part(frame: &Frame, index: i64) -> Result<(usize, &PartDesc), Error> {
    let zero_based = index
        .checked_sub(1)
        .and_then(|index| usize::try_from(index).ok())
        .ok_or_else(|| {
            Error::runtime(format!(
                "part index must be 1..={}",
                frame.layout.parts.len()
            ))
        })?;
    frame
        .layout
        .parts
        .get(zero_based)
        .map(|part| (zero_based, part))
        .ok_or_else(|| {
            Error::runtime(format!(
                "part {index} does not exist (1..={})",
                frame.layout.parts.len()
            ))
        })
}

fn coord(value: i64) -> Result<i32, Error> {
    i32::try_from(value).map_err(|_| Error::runtime(format!("coordinate {value} is out of range")))
}

fn full_rect(view: &DataView<'_>) -> Result<Line, Error> {
    let (width, height) = (view.width(), view.height());
    if width == 0 || height == 0 {
        return Err(Error::runtime("the part has no pixels"));
    }
    Ok(Line::new(
        Point::new(0, 0),
        Point::new(width as i32 - 1, height as i32 - 1),
    ))
}

/// Optional rectangle argument `{x0, y0, x1, y1}` (also `{x0=…, y0=…, x1=…, y1=…}`).
fn parse_rect(lua: &mut Lua, value: Option<&Value>) -> Result<Option<Line>, Error> {
    let Some(value) = value else {
        return Ok(None);
    };
    let table = match value {
        Value::Nil => return Ok(None),
        Value::Table(table) => table.clone(),
        _ => return Err(Error::runtime("the rectangle must be a table")),
    };
    let x0: Option<i64> = table.get(lua, "x0")?;
    let y0: Option<i64> = table.get(lua, "y0")?;
    let x1: Option<i64> = table.get(lua, "x1")?;
    let y1: Option<i64> = table.get(lua, "y1")?;
    if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (x0, y0, x1, y1) {
        return Ok(Some(Line::new(
            Point::new(coord(x0)?, coord(y0)?),
            Point::new(coord(x1)?, coord(y1)?),
        )));
    }
    let mut values = [0i64; 4];
    for (index, value) in values.iter_mut().enumerate() {
        *value = table
            .get::<Option<i64>>(lua, (index + 1) as i64)?
            .ok_or_else(|| Error::runtime("the rectangle needs x0, y0, x1, y1"))?;
    }
    Ok(Some(Line::new(
        Point::new(coord(values[0])?, coord(values[1])?),
        Point::new(coord(values[2])?, coord(values[3])?),
    )))
}

/// Inclusive, clamped rectangle bounds `(x_lo, x_hi, y_lo, y_hi)`.
fn rect_bounds(view: &DataView<'_>, rect: &Line) -> Result<(usize, usize, usize, usize), Error> {
    let (width, height) = (view.width(), view.height());
    if width == 0 || height == 0 {
        return Err(Error::runtime("the part has no pixels"));
    }
    if !rect.is_valid() {
        return Err(Error::runtime("the rectangle has negative coordinates"));
    }
    let rect = rect.clamp_to_size(width as i32, height as i32);
    Ok((
        rect.start.x.min(rect.end.x) as usize,
        rect.start.x.max(rect.end.x) as usize,
        rect.start.y.min(rect.end.y) as usize,
        rect.start.y.max(rect.end.y) as usize,
    ))
}

fn values_arg(lua: &mut Lua, value: Option<&Value>) -> Result<Vec<f64>, Error> {
    let Some(Value::Table(table)) = value else {
        return Err(Error::runtime("expected a table of numbers"));
    };
    let length = table.length(lua)?;
    check_table_size("value list", usize::try_from(length).unwrap_or(usize::MAX))?;
    let mut values = Vec::with_capacity(length as usize);
    for index in 1..=length {
        values.push(table.get::<f64>(lua, index)?);
    }
    Ok(values)
}

fn numbers_table(lua: &mut Lua, values: impl IntoIterator<Item = f64>) -> Result<Value, Error> {
    let table = lua.create_table();
    for (index, value) in (1i64..).zip(values) {
        table.set(lua, index, value)?;
    }
    Ok(table.to_value())
}

fn method_id(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    Ok(vec![(frame.frame_id as i64).into_lua()?])
}

fn method_timestamp(
    lua: &mut Lua,
    _ctx: &ScriptCtx,
    args: Vec<Value>,
) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    Ok(vec![(frame.timestamp_ns as i64).into_lua()?])
}

fn method_parts(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let parts = lua.create_table();
    for (index, part) in frame.layout.parts.iter().enumerate() {
        let entry = lua.create_table();
        entry.set(lua, "index", index as i64 + 1)?;
        entry.set(lua, "purpose", part.purpose.name())?;
        entry.set(lua, "region_id", i64::from(part.region_id.0))?;
        entry.set(lua, "region", part.region_id.label())?;
        entry.set(lua, "width", i64::from(part.width))?;
        entry.set(lua, "height", i64::from(part.height))?;
        entry.set(lua, "pixel_format", part.pixel_format.name())?;
        entry.set(lua, "offset", part.offset as i64)?;
        entry.set(lua, "stride", part.stride as i64)?;
        parts.set(lua, index as i64 + 1, entry)?;
    }
    Ok(vec![parts.to_value()])
}

fn method_get(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (_, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let x = int_arg(&args, 2, "x")?;
    let y = int_arg(&args, 3, "y")?;
    let view = DataView::from_part(&frame.data, part);
    let value = (x >= 0 && y >= 0)
        .then(|| view.get(x as usize, y as usize))
        .flatten()
        .map(i64::from);
    Ok(vec![value.into_lua()?])
}

fn method_get_normed(
    lua: &mut Lua,
    _ctx: &ScriptCtx,
    args: Vec<Value>,
) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (index, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let x = int_arg(&args, 2, "x")?;
    let y = int_arg(&args, 3, "y")?;
    let view = DataView::from_part(&frame.data, part);
    let value = (x >= 0 && y >= 0)
        .then(|| view.get(x as usize, y as usize))
        .flatten()
        .map(|value| norming(&frame, index).z(f64::from(value)));
    Ok(vec![value.into_lua()?])
}

fn norming(frame: &Frame, index: usize) -> PixelNorming {
    frame.norming(index)
}

fn check_table_size(what: &str, elements: usize) -> Result<(), Error> {
    if elements > MAX_TABLE_ELEMENTS {
        return Err(Error::runtime(format!(
            "{what} is too large ({elements} > {MAX_TABLE_ELEMENTS} elements)"
        )));
    }
    Ok(())
}

fn method_row(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (_, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let y = int_arg(&args, 2, "y")?;
    let view = DataView::from_part(&frame.data, part);
    if y < 0 || y as usize >= view.height() {
        return Err(Error::runtime(format!("row {y} is outside the part")));
    }
    check_table_size("row", view.width())?;
    let row = lua.create_table();
    for (x, value) in view.row(y as usize).enumerate() {
        row.set(lua, x as i64 + 1, i64::from(value))?;
    }
    Ok(vec![row.to_value()])
}

fn method_column(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (_, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let x = int_arg(&args, 2, "x")?;
    let view = DataView::from_part(&frame.data, part);
    if x < 0 || x as usize >= view.width() {
        return Err(Error::runtime(format!("column {x} is outside the part")));
    }
    check_table_size("column", view.height())?;
    let column = lua.create_table();
    for y in 0..view.height() {
        let value = view.get(x as usize, y).unwrap_or(0);
        column.set(lua, y as i64 + 1, i64::from(value))?;
    }
    Ok(vec![column.to_value()])
}

fn method_to_table(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (_, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let view = DataView::from_part(&frame.data, part);
    check_table_size("table", view.width() * view.height())?;
    let rows = lua.create_table();
    for y in 0..view.height() {
        let row = lua.create_table();
        for (x, value) in view.row(y).enumerate() {
            row.set(lua, x as i64 + 1, i64::from(value))?;
        }
        rows.set(lua, y as i64 + 1, row)?;
    }
    Ok(vec![rows.to_value()])
}

fn stats_table(lua: &mut Lua, stats: &Stats) -> Result<Value, Error> {
    let table = lua.create_table();
    table.set(lua, "count", stats.count as i64)?;
    table.set(lua, "min", stats.min)?;
    table.set(lua, "max", stats.max)?;
    table.set(lua, "mean", stats.mean)?;
    table.set(lua, "std", stats.std)?;
    table.set(lua, "range", stats.range)?;
    Ok(table.to_value())
}

/// Statistics of the raw values of a part (`index` from 1), inside the inclusive `rect` or the whole.
pub fn stats_of_part(frame: &Frame, index: i64, rect: Option<Line>) -> Result<Stats, Error> {
    let (_, part) = part(frame, index)?;
    if rect.is_none() {
        if let Some(stats) = direct_full_stats(frame, part) {
            return Ok(stats);
        }
    }
    let view = DataView::from_part(&frame.data, part);
    let rect = match rect {
        Some(rect) => rect,
        None => full_rect(&view)?,
    };
    let (x_lo, x_hi, y_lo, y_hi) = rect_bounds(&view, &rect)?;
    let (width, height) = (view.width(), view.height());
    if (x_lo, x_hi, y_lo, y_hi) == (0, width - 1, 0, height - 1) {
        // Same values as the Statistics view, without its per-pixel `get`/`f64` copies: the
        // whole-part case must stay below the API's performance target.
        return Ok(full_stats(&view));
    }
    rect_stats(&view, &rect, &StatsOptions::default())
        .map_err(|error| Error::runtime(error.to_string()))
}

/// Whole-part statistics straight from the payload, skipping the decoded `DataView` (16-bit
/// little-endian words and 8-bit bytes are stored unchanged by [`DataView`]).
fn direct_full_stats(frame: &Frame, part: &PartDesc) -> Option<Stats> {
    let (width, height) = (part.width as usize, part.height as usize);
    let count = width.checked_mul(height)?;
    if count == 0 || part.pixel_format.is_packed() {
        return None;
    }
    let row_bytes = part.pixel_format.row_bytes(width);
    let stride = part.stride.max(row_bytes);
    let end = part.offset.checked_add(part.size)?;
    let needed = stride
        .saturating_mul(height.saturating_sub(1))
        .saturating_add(row_bytes);
    if end > frame.data.len() || part.size < needed {
        return None;
    }
    let bytes = &frame.data[part.offset..end];
    let (sum, sum_squares, min, max) = match part.pixel_format.view_depth() {
        ViewDepth::U8 => {
            if stride == width {
                accumulate(bytes[..count].iter().copied().map(u16::from))
            } else {
                accumulate(
                    bytes
                        .chunks(stride)
                        .take(height)
                        .flat_map(|row| row[..width].iter().copied().map(u16::from)),
                )
            }
        }
        ViewDepth::U16 => {
            if stride == width * 2 {
                accumulate(
                    bytes[..count * 2]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|word| u16::from_le_bytes(*word)),
                )
            } else {
                accumulate(bytes.chunks(stride).take(height).flat_map(|row| {
                    row[..width * 2]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|word| u16::from_le_bytes(*word))
                }))
            }
        }
    };
    Some(stats_from(sum, sum_squares, min, max, count))
}

fn full_stats(view: &DataView<'_>) -> Stats {
    let (width, height) = (view.width(), view.height());
    let count = width * height;
    if count == 0 {
        return Stats::default();
    }
    let (sum, sum_squares, min, max) = match view {
        DataView::U8(view) => {
            if view.stride == width {
                accumulate(view.data[..count].iter().copied().map(u16::from))
            } else {
                accumulate(
                    view.data
                        .chunks(view.stride.max(1))
                        .take(height)
                        .flat_map(|row| row[..width].iter().copied().map(u16::from)),
                )
            }
        }
        DataView::U16(view) => {
            if view.stride == width {
                accumulate(view.data[..count].iter().copied())
            } else {
                accumulate(
                    view.data
                        .chunks(view.stride.max(1))
                        .take(height)
                        .flat_map(|row| row[..width].iter().copied()),
                )
            }
        }
    };
    stats_from(sum, sum_squares, min, max, count)
}

fn stats_from(sum: u64, sum_squares: u64, min: u16, max: u16, count: usize) -> Stats {
    let n = count as f64;
    let mean = sum as f64 / n;
    let variance = (sum_squares as f64 / n - mean * mean).max(0.0);
    Stats {
        count,
        min: f64::from(min),
        max: f64::from(max),
        mean,
        std: variance.sqrt(),
        range: f64::from(max - min),
    }
}

fn accumulate(values: impl Iterator<Item = u16>) -> (u64, u64, u16, u16) {
    values.fold(
        (0u64, 0u64, u16::MAX, 0u16),
        |(sum, sum_squares, min, max), value| {
            let value64 = u64::from(value);
            (
                sum + value64,
                sum_squares + value64 * value64,
                min.min(value),
                max.max(value),
            )
        },
    )
}

fn method_stats(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let index = int_arg(&args, 1, "part")?;
    let rect = parse_rect(lua, args.get(2))?;
    let stats = stats_of_part(&frame, index, rect)?;
    Ok(vec![stats_table(lua, &stats)?])
}

fn method_profile(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (_, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let line = Line::new(
        Point::new(
            coord(int_arg(&args, 2, "x0")?)?,
            coord(int_arg(&args, 3, "y0")?)?,
        ),
        Point::new(
            coord(int_arg(&args, 4, "x1")?)?,
            coord(int_arg(&args, 5, "y1")?)?,
        ),
    );
    let view = DataView::from_part(&frame.data, part);
    let points = sample_profile(&view, &line, &ProfileOptions::default())
        .map_err(|error| Error::runtime(error.to_string()))?;
    let table = lua.create_table();
    for (index, point) in points.iter().enumerate() {
        let entry = lua.create_table();
        entry.set(lua, "x", point.x)?;
        entry.set(lua, "z", point.z)?;
        entry.set(lua, "raw", i64::from(point.raw))?;
        entry.set(lua, "px", i64::from(point.pixel.x))?;
        entry.set(lua, "py", i64::from(point.pixel.y))?;
        table.set(lua, index as i64 + 1, entry)?;
    }
    Ok(vec![table.to_value()])
}

fn points(values: &[f64]) -> Vec<(f64, f64)> {
    values
        .iter()
        .enumerate()
        .map(|(index, value)| (index as f64, *value))
        .collect()
}

fn method_linefit(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    frame_self(lua, &args)?;
    let values = values_arg(lua, args.get(1))?;
    let Some(fit) = linefit::fit(&points(&values)) else {
        return Ok(vec![Value::Nil]);
    };
    let table = lua.create_table();
    table.set(lua, "slope", fit.slope)?;
    table.set(lua, "intercept", fit.intercept)?;
    table.set(lua, "residual_std", fit.residual_std)?;
    table.set(lua, "iterations", i64::from(fit.iterations))?;
    table.set(lua, "outlier_percent", fit.outlier_percent)?;
    table.set(lua, "inliers", fit.inliers.len() as i64)?;
    Ok(vec![table.to_value()])
}

fn method_detrend(lua: &mut Lua, _ctx: &ScriptCtx, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    frame_self(lua, &args)?;
    let values = values_arg(lua, args.get(1))?;
    let points = points(&values);
    let Some(fit) = linefit::fit(&points) else {
        return Ok(vec![numbers_table(lua, values)?]);
    };
    let mean = Stats::of(fit.line_points().into_iter().map(|point| point.1)).mean;
    let detrended = fit.detrend(&points, Some(mean));
    Ok(vec![numbers_table(
        lua,
        detrended.into_iter().map(|point| point.1),
    )?])
}

fn method_histogram(
    lua: &mut Lua,
    _ctx: &ScriptCtx,
    args: Vec<Value>,
) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (_, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let bins = int_arg(&args, 2, "bins")?;
    let bins = usize::try_from(bins)
        .ok()
        .filter(|bins| (1..=MAX_BINS).contains(bins))
        .ok_or_else(|| Error::runtime(format!("bins must be 1..={MAX_BINS}")))?;
    let rect = parse_rect(lua, args.get(3))?;
    let view = DataView::from_part(&frame.data, part);
    let rect = match rect {
        Some(rect) => rect,
        None => full_rect(&view)?,
    };
    let (x_lo, x_hi, y_lo, y_hi) = rect_bounds(&view, &rect)?;
    let bits = part.pixel_format.significant_bits().clamp(1, 16);
    let top = (1u64 << bits) - 1;
    let mut counts = vec![0i64; bins];
    let (mut min, mut max, mut total) = (None, None, 0i64);
    for y in y_lo..=y_hi {
        for x in x_lo..=x_hi {
            let value = u64::from(view.get(x, y).unwrap_or(0)).min(top);
            let bin = (value * bins as u64 / (top + 1)) as usize;
            counts[bin.min(bins - 1)] += 1;
            min = Some(min.map_or(value, |min: u64| min.min(value)));
            max = Some(max.map_or(value, |max: u64| max.max(value)));
            total += 1;
        }
    }
    let table = lua.create_table();
    let bins_table = lua.create_table();
    for (index, count) in counts.into_iter().enumerate() {
        bins_table.set(lua, index as i64 + 1, count)?;
    }
    table.set(lua, "counts", bins_table)?;
    table.set(lua, "lo", 0i64)?;
    table.set(lua, "hi", top as i64)?;
    table.set(lua, "min", min.map(|value| value as i64))?;
    table.set(lua, "max", max.map(|value| value as i64))?;
    table.set(lua, "total", total)?;
    Ok(vec![table.to_value()])
}

fn method_threshold_count(
    lua: &mut Lua,
    _ctx: &ScriptCtx,
    args: Vec<Value>,
) -> Result<Vec<Value>, Error> {
    let frame = frame_self(lua, &args)?;
    let (_, part) = part(&frame, int_arg(&args, 1, "part")?)?;
    let lo = int_arg(&args, 2, "lo")?;
    let hi = int_arg(&args, 3, "hi")?;
    if lo > hi {
        return Err(Error::runtime("lo must not be greater than hi"));
    }
    let rect = parse_rect(lua, args.get(4))?;
    let view = DataView::from_part(&frame.data, part);
    let rect = match rect {
        Some(rect) => rect,
        None => full_rect(&view)?,
    };
    let (x_lo, x_hi, y_lo, y_hi) = rect_bounds(&view, &rect)?;
    let mut count = 0i64;
    for y in y_lo..=y_hi {
        for x in x_lo..=x_hi {
            let value = i64::from(view.get(x, y).unwrap_or(0));
            if (lo..=hi).contains(&value) {
                count += 1;
            }
        }
    }
    Ok(vec![count.into_lua()?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use rx_data::layout::Layout;
    use rx_data::pixel::PixelFormat;
    use rx_data::region_id::{Purpose, RegionId};

    fn mono_frame(id: u64, width: u32, height: u32, data: Vec<u8>, bits16: bool) -> Frame {
        let pixel_format = if bits16 {
            PixelFormat::Mono16
        } else {
            PixelFormat::Mono8
        };
        let part = PartDesc {
            offset: 0,
            size: data.len(),
            width,
            height,
            pixel_format,
            purpose: Purpose::Range,
            region_id: RegionId(0),
            source_id: 0,
            stride: pixel_format.row_bytes(width as usize),
            padding: 0,
            offset_x: 0,
            offset_y: 0,
        };
        Frame::from_parts(
            id,
            id * 1000,
            Layout { parts: vec![part] },
            data,
            vec![PixelNorming::default()],
        )
    }

    #[test]
    fn every_method_has_documentation() {
        let documented: Vec<&str> = METHOD_DOCS.iter().map(|doc| doc.name).collect();
        let methods: Vec<&str> = METHODS.iter().map(|(name, _)| *name).collect();
        assert_eq!(documented, methods);
        for doc in METHOD_DOCS {
            assert!(!doc.signature.is_empty(), "{} has no signature", doc.name);
            assert!(!doc.doc.is_empty(), "{} has no doc", doc.name);
            assert!(!doc.example.is_empty(), "{} has no example", doc.name);
        }
    }

    #[test]
    fn stats_of_a_large_mono16_part() {
        let (width, height) = (3072u32, 1024u32);
        let mut data = vec![0u8; width as usize * height as usize * 2];
        for (index, chunk) in data.chunks_mut(2).enumerate() {
            let value = (index % 65536) as u16;
            chunk.copy_from_slice(&value.to_le_bytes());
        }
        let frame = mono_frame(1, width, height, data, true);
        let start = std::time::Instant::now();
        let stats = stats_of_part(&frame, 1, None).expect("stats");
        let elapsed = start.elapsed();
        assert_eq!(stats.count, width as usize * height as usize);
        eprintln!("stats on 3072x1024 Mono16: {elapsed:?}");
        if !cfg!(debug_assertions) {
            assert!(elapsed < Duration::from_millis(20), "{elapsed:?}");
        }
    }
}
