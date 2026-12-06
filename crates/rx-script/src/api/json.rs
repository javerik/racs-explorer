//! `rx.json`: convert between Lua values and JSON text.
//!
//! Arrays and objects follow [`HostValue`]: a table whose keys are exactly the integers `1..=n`
//! is a JSON array, everything else with string keys is an object. The empty table is therefore
//! `[]`, because there is no Lua table that can be told apart from an empty array.
//!
//! JSON `null` becomes the light constant `rx.json.null` (not Lua `nil`), so that `[1, null, 2]`
//! keeps its length and object members with a null value stay present. Encode that constant back
//! to `null`; comparing with `==` works.
//!
//! `encode` is pretty by default. Pass `{pretty = false}` for compact output.

use rust_lua::{Error, IntoLua, Lua, UserData, Value};
use serde_json::Value as Json;

use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;
use crate::ScriptCtx;

const MAX_DEPTH: usize = 64;

/// The opaque value behind `rx.json.null`.
struct JsonNull;

impl UserData for JsonNull {}

/// The `rx.json` namespace.
pub struct JsonApi;

impl ApiModule for JsonApi {
    fn name(&self) -> &'static str {
        "json"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let null_value = lua.create_userdata(JsonNull).to_value();
        let null = Binding::new("json", "null")
            .signature(": userdata")
            .doc(
                "The JSON `null` value. It is not Lua `nil`, so it survives in arrays and objects.",
            )
            .example("local value = rx.json.decode(\"[1, null, 2]\")");
        reg.constant(lua, null, null_value.clone())?;

        let encode = Binding::new("json", "encode")
            .signature("(value: any [, opts: table]): string")
            .doc(
                "Encodes a value as JSON. Arrays are tables with the keys 1..n; the empty table is \
                 `[]`. `null` is `rx.json.null`. Pretty by default; pass `{pretty = false}` for \
                 compact text.",
            )
            .example("local text = rx.json.encode({name = \"camera\", frames = 3}, {pretty = false})");
        let sentinel = null_value.clone();
        reg.function(
            lua,
            ctx,
            encode,
            move |lua, _, (value, opts): (Value, Option<Value>)| {
                let pretty = pretty(lua, opts.as_ref())?;
                let json = to_json(lua, &value, &sentinel, 0)?;
                let encoded = if pretty {
                    serde_json::to_string_pretty(&json)
                } else {
                    serde_json::to_string(&json)
                };
                encoded
                    .map_err(|error| Error::runtime(format!("cannot encode JSON: {error}")))
                    .and_then(|text| text.into_lua())
            },
        )?;

        let decode = Binding::new("json", "decode")
            .signature("(text: string): any")
            .doc("Decodes JSON text. `null` becomes `rx.json.null`, not Lua `nil`.")
            .example("local value = rx.json.decode(\"{\\\"gain\\\": 7}\")\nprint(value.gain)");
        let sentinel = null_value;
        reg.function(lua, ctx, decode, move |lua, _, text: String| {
            let json: Json = serde_json::from_str(&text)
                .map_err(|error| Error::runtime(format!("cannot decode JSON: {error}")))?;
            from_json(lua, &json, &sentinel)
        })
    }
}

fn pretty(lua: &mut Lua, opts: Option<&Value>) -> Result<bool, Error> {
    let Some(opts) = opts else {
        return Ok(true);
    };
    if opts.is_nil() {
        return Ok(true);
    }
    let HostValue::Map(opts) = HostValue::from_lua(lua, opts)? else {
        return Err(Error::runtime("the options must be a table"));
    };
    match opts.get("pretty") {
        None | Some(HostValue::Nil) => Ok(true),
        Some(HostValue::Bool(pretty)) => Ok(*pretty),
        Some(_) => Err(Error::runtime("`pretty` must be a boolean")),
    }
}

fn to_json(lua: &mut Lua, value: &Value, null: &Value, depth: usize) -> Result<Json, Error> {
    if depth > MAX_DEPTH {
        return Err(Error::runtime("value is nested too deeply or cyclic"));
    }
    if value == null {
        return Ok(Json::Null);
    }
    let Value::Table(table) = value else {
        if matches!(value, Value::Userdata(_)) {
            return Err(Error::runtime("cannot encode a userdata value as JSON"));
        }
        return scalar(lua, value);
    };
    let pairs = table.pairs(lua)?;
    if pairs
        .iter()
        .all(|(key, _)| matches!(key, Value::Integer(_)))
    {
        let mut items = vec![None; pairs.len()];
        for (key, item) in &pairs {
            let Value::Integer(key) = key else { continue };
            let slot = usize::try_from(*key)
                .ok()
                .and_then(|key| items.get_mut(key.checked_sub(1)?))
                .ok_or_else(|| Error::runtime("array has gaps"))?;
            *slot = Some(to_json(lua, item, null, depth + 1)?);
        }
        Ok(Json::Array(items.into_iter().flatten().collect::<Vec<_>>()))
    } else {
        let mut entries = serde_json::Map::new();
        for (key, item) in &pairs {
            let key = key.as_str().ok_or_else(|| {
                Error::runtime("table keys must be all strings or the numbers 1 to n")
            })?;
            entries.insert(key.to_owned(), to_json(lua, item, null, depth + 1)?);
        }
        Ok(Json::Object(entries))
    }
}

fn scalar(lua: &mut Lua, value: &Value) -> Result<Json, Error> {
    Ok(match HostValue::from_lua(lua, value)? {
        HostValue::Nil => Json::Null,
        HostValue::Bool(value) => Json::Bool(value),
        HostValue::Int(value) => Json::from(value),
        HostValue::Float(value) => serde_json::Number::from_f64(value)
            .map(Json::Number)
            .ok_or_else(|| Error::runtime("cannot encode a non-finite number as JSON"))?,
        HostValue::Str(value) => Json::String(value),
        HostValue::Bytes(bytes) => Json::Array(bytes.into_iter().map(Json::from).collect()),
        HostValue::List(_) | HostValue::Map(_) => {
            return Err(Error::runtime("cannot encode a table as a JSON scalar"))
        }
    })
}

fn from_json(lua: &mut Lua, value: &Json, null: &Value) -> Result<Value, Error> {
    Ok(match value {
        Json::Null => null.clone(),
        Json::Bool(value) => Value::Boolean(*value),
        Json::Number(value) => {
            if let Some(value) = value.as_i64() {
                Value::Integer(value)
            } else if let Some(value) = value.as_u64() {
                match i64::try_from(value) {
                    Ok(value) => Value::Integer(value),
                    Err(_) => Value::Float(value as f64),
                }
            } else {
                Value::Float(value.as_f64().unwrap_or(f64::NAN))
            }
        }
        Json::String(value) => value.as_str().into_lua()?,
        Json::Array(items) => {
            let table = lua.create_table();
            for (index, item) in (1i64..).zip(items) {
                let item = from_json(lua, item, null)?;
                table.set(lua, index, item)?;
            }
            table.to_value()
        }
        Json::Object(entries) => {
            let table = lua.create_table();
            for (key, item) in entries {
                let item = from_json(lua, item, null)?;
                table.set(lua, key.as_str(), item)?;
            }
            table.to_value()
        }
    })
}
