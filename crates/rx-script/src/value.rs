//! [`HostValue`]: plain data that crosses the thread boundary.

use std::collections::BTreeMap;

use rust_lua::{Error, IntoLua, Lua, Value};
use serde::{Deserialize, Serialize};

const MAX_DEPTH: usize = 64;
/// Tables that share subtables can be exponentially larger once copied, so the copy is bounded.
const MAX_ELEMENTS: usize = 4_000_000;

/// A Lua value as plain data. Serializes as natural JSON (`Bytes` become a list of numbers).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HostValue {
    #[default]
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// Table with the keys `1..=n`; also the empty table.
    List(Vec<HostValue>),
    /// Table with string keys.
    Map(BTreeMap<String, HostValue>),
    /// Lua string that is not UTF-8.
    Bytes(Vec<u8>),
}

impl HostValue {
    /// Copies a Lua value. Functions, userdata and tables with other keys are errors.
    pub fn from_lua(lua: &mut Lua, value: &Value) -> Result<Self, Error> {
        copy(lua, value, 0, &mut MAX_ELEMENTS.clone())
    }

    pub fn into_lua(self, lua: &mut Lua) -> Result<Value, Error> {
        Ok(match self {
            Self::Nil => Value::Nil,
            Self::Bool(v) => Value::Boolean(v),
            Self::Int(v) => Value::Integer(v),
            Self::Float(v) => Value::Float(v),
            Self::Str(v) => v.into_lua()?,
            Self::Bytes(v) => v.into_lua()?,
            Self::List(items) => {
                let table = lua.create_table();
                for (i, item) in (1i64..).zip(items) {
                    let item = item.into_lua(lua)?;
                    table.set(lua, i, item)?;
                }
                table.to_value()
            }
            Self::Map(entries) => {
                let table = lua.create_table();
                for (key, item) in entries {
                    let item = item.into_lua(lua)?;
                    table.set(lua, key, item)?;
                }
                table.to_value()
            }
        })
    }
}

fn copy(lua: &mut Lua, value: &Value, depth: usize, left: &mut usize) -> Result<HostValue, Error> {
    if depth > MAX_DEPTH {
        return Err(Error::runtime("table is nested too deeply or cyclic"));
    }
    *left = left
        .checked_sub(1)
        .ok_or_else(|| Error::runtime("table is too large"))?;
    Ok(match value {
        Value::Nil => HostValue::Nil,
        Value::Boolean(v) => HostValue::Bool(*v),
        Value::Integer(v) => HostValue::Int(*v),
        Value::Float(v) => HostValue::Float(*v),
        Value::String(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => HostValue::Str(text.to_owned()),
            Err(_) => HostValue::Bytes(bytes.to_vec()),
        },
        Value::Table(table) => {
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
                        .ok_or_else(|| Error::runtime("list has gaps"))?;
                    *slot = Some(copy(lua, item, depth + 1, left)?);
                }
                HostValue::List(items.into_iter().flatten().collect())
            } else {
                let mut entries = BTreeMap::new();
                for (key, item) in &pairs {
                    let key = key.as_str().ok_or_else(|| {
                        Error::runtime("table keys must be all strings or the numbers 1 to n")
                    })?;
                    entries.insert(key.to_owned(), copy(lua, item, depth + 1, left)?);
                }
                HostValue::Map(entries)
            }
        }
        _ => {
            let kind = value.type_name();
            return Err(Error::runtime(format!("cannot pass a {kind} value here")));
        }
    })
}

macro_rules! impl_from {
    ($($ty:ty => $variant:ident),*) => {
        $(impl From<$ty> for HostValue {
            fn from(value: $ty) -> Self {
                Self::$variant(value.into())
            }
        })*
    };
}
impl_from!(bool => Bool, i64 => Int, f64 => Float, String => Str, &str => Str, Vec<HostValue> => List);

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(source: &str) -> Result<HostValue, Error> {
        let mut lua = Lua::new();
        let value = lua.eval::<Value>(source)?;
        HostValue::from_lua(&mut lua, &value)
    }

    #[test]
    fn round_trip_through_lua() {
        let value = HostValue::Map(BTreeMap::from([
            ("bytes".into(), HostValue::Bytes(vec![0xff, 0])),
            (
                "list".into(),
                vec![1.into(), 2.5.into(), "x".into(), true.into()].into(),
            ),
            (
                "nested".into(),
                HostValue::List(vec![HostValue::List(vec![])]),
            ),
        ]));
        let mut lua = Lua::new();
        let in_lua = value.clone().into_lua(&mut lua).unwrap();
        assert_eq!(HostValue::from_lua(&mut lua, &in_lua).unwrap(), value);
    }

    #[test]
    fn json_is_natural() {
        let value = eval("return {a = {1, 2.5, 'x'}, b = true}").unwrap();
        let json = serde_json::to_string(&value).unwrap();
        assert_eq!(json, r#"{"a":[1,2.5,"x"],"b":true}"#);
        assert_eq!(serde_json::from_str::<HostValue>(&json).unwrap(), value);
    }

    #[test]
    fn rejects_what_is_not_plain_data() {
        for (source, message) in [
            ("return print", "cannot pass a function"),
            ("return {1, nil, 3}", "gaps"),
            ("return {1, a = 2}", "table keys"),
            ("local t = {} t.t = t return t", "cyclic"),
            (
                "local t = {} for _ = 1, 40 do t = {t, t} end return t",
                "too large",
            ),
        ] {
            let error = eval(source).unwrap_err();
            assert!(error.message().contains(message), "{source}: {error}");
        }
    }
}
