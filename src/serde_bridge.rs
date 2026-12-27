//! Serde bridge (feature `serde`): serde support for the runtime
//! [`Value`] tree plus the [`ScribeModelRef`] / [`ScribeModelValue`]
//! wrappers, so any `ScribeModel` type (derived or hand-written)
//! composes with the serde ecosystem (JSON, TOML and other
//! map-friendly formats) without giving up the binary wire format.
//!
//! A blanket `impl<T: ScribeModel> Serialize for T` would violate the
//! orphan rule (E0210: foreign trait, uncovered type parameter), so
//! models go through the local wrapper types instead:
//!
//! ```text
//! serde_json::to_string(&ScribeModelRef(&player))
//! serde_json::from_str::<ScribeModelValue<Player>>(&json)
//! ```
//!
//! Mapping (serde data model <-> wire row):
//!
//! - a model serializes as a map of member name -> [`Value`];
//! - `Value::DateTimeTicks` / `TimeSpanTicks` serialize as the raw
//!   i64 tick count; `Value::Guid` / `Value::Decimal` as their string
//!   forms; `Value::Float16` widened to f64; `Value::DateTimeOffset`
//!   as `{ "ticks": <utc ticks>, "offsetMinutes": <minutes> }`;
//! - `Value::Bytes` uses serde bytes; `Value::Union` serializes as
//!   `{ "tag": <tag>, "value": { ...case row... } }` (and a map of
//!   exactly that shape deserializes back to a union value);
//! - `Value::Custom` is not serializable and errors.
//!
//! Derived-struct deserialization funnels through `from_row`, so
//! missing/invalid members produce the same errors as the binary path.

use std::fmt::Formatter;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::derived::ScribeModel;
use crate::types::{Row, Value};

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Value::Null => serializer.serialize_none(),
            Value::Bool(b) => serializer.serialize_bool(*b),
            Value::Int(i) => serializer.serialize_i64(*i),
            Value::UInt(u) => serializer.serialize_u64(*u),
            Value::Float(f) => serializer.serialize_f64(*f),
            Value::Float16(bits) => serializer.serialize_f64(crate::float16::f16_bits_to_f64(*bits)),
            Value::Str(s) => serializer.serialize_str(s),
            Value::Bytes(b) => serializer.serialize_bytes(b),
            Value::Guid(g) => serializer.serialize_str(&g.to_string()),
            Value::Decimal(d) => serializer.serialize_str(&d.to_string()),
            Value::DateTimeTicks(t) | Value::TimeSpanTicks(t) => serializer.serialize_i64(*t),
            Value::DateTimeOffset(dto) => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("ticks", &dto.utc_ticks)?;
                map.serialize_entry("offsetMinutes", &(dto.offset_minutes as i64))?;
                map.end()
            }
            Value::Model(row) => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(row.len()))?;
                for (k, v) in row {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
            Value::List(items) => serializer.collect_seq(items.iter()),
            Value::Union { tag, value } => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("tag", &u64::from(*tag))?;
                map.serialize_entry("value", &Value::Model((**value).clone()))?;
                map.end()
            }
            Value::Custom(_) => Err(serde::ser::Error::custom(
                "custom converter values are not serde-serializable",
            )),
        }
    }
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("any StreamScribe value")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Int(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(Value::UInt(v))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Ok(Value::Float(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
        Ok(Value::Str(v.to_string()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Value, E> {
        Ok(Value::Str(v))
    }

    fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Value, E> {
        Ok(Value::Bytes(v.to_vec()))
    }

    fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Value, E> {
        Ok(Value::Bytes(v))
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        Value::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(v) = seq.next_element::<Value>()? {
            items.push(v);
        }
        Ok(Value::List(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut row: Row = Vec::with_capacity(map.size_hint().unwrap_or(0));
        while let Some((k, v)) = map.next_entry::<String, Value>()? {
            row.push((k, v));
        }
        if row.len() == 2 {
            let tag = row.iter().find(|(k, _)| k == "tag");
            let val = row.iter().find(|(k, _)| k == "value");
            if let (Some((_, Value::UInt(t))), Some((_, Value::Model(case)))) = (tag, val) {
                let t = *t;
                if t <= u64::from(u32::MAX) {
                    return Ok(Value::Union {
                        tag: t as u32,
                        value: Box::new(case.clone()),
                    });
                }
            }
            if let (Some((_, Value::Int(t))), Some((_, Value::Model(case)))) = (tag, val) {
                let t = *t;
                if (0..=i64::from(u32::MAX)).contains(&t) {
                    return Ok(Value::Union {
                        tag: t as u32,
                        value: Box::new(case.clone()),
                    });
                }
            }
        }
        Ok(Value::Model(row))
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(ValueVisitor)
    }
}

// Wrapper types for the model bridge. A blanket
// `impl<T: ScribeModel> Serialize for T` is illegal Rust: `Serialize`
// is a foreign trait and `T` would be an uncovered type parameter
// (E0210) -- a local-trait bound does not cover it. The wrappers below
// are local types, so the impls are legal for every modeled type,
// derived or hand-written.

/// Borrowing serde wrapper: serializes the wrapped model as a map of
/// member name -> `Value`, exactly like the binary row form.
///
/// ```text
/// serde_json::to_string(&ScribeModelRef(&player))
/// ```
pub struct ScribeModelRef<'a, T>(pub &'a T);

impl<T: ScribeModel> Serialize for ScribeModelRef<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let row = self.0.to_row();
        let mut map = serializer.serialize_map(Some(row.len()))?;
        for (k, v) in &row {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// Owned serde wrapper: serializes like [`ScribeModelRef`] and
/// deserializes through `from_row`, so missing/invalid members produce
/// the same errors as the binary path. Unwrap with `.0`.
pub struct ScribeModelValue<T>(pub T);

impl<T: ScribeModel> Serialize for ScribeModelValue<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ScribeModelRef(&self.0).serialize(serializer)
    }
}

struct ModelVisitor<T>(std::marker::PhantomData<T>);

impl<'de, T: ScribeModel> Visitor<'de> for ModelVisitor<T> {
    type Value = ScribeModelValue<T>;

    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("a StreamScribe model map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ScribeModelValue<T>, A::Error> {
        let mut row: Row = Vec::with_capacity(map.size_hint().unwrap_or(0));
        while let Some((k, v)) = map.next_entry::<String, Value>()? {
            row.push((k, v));
        }
        T::from_row(&row).map(ScribeModelValue).map_err(de::Error::custom)
    }
}

impl<'de, T: ScribeModel> Deserialize<'de> for ScribeModelValue<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ScribeModelValue<T>, D::Error> {
        deserializer.deserialize_map(ModelVisitor::<T>(std::marker::PhantomData))
    }
}
