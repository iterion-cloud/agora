//! One way to read JSON, for every format. Languages part on what they forgive:
//! duplicate fields, other spellings of a field or a number, invalid UTF-8.
//! They part on numbers too large or too precise, even in a field they ignore.
//! Here nothing is forgiven, so that two readers never see two documents.

use crate::ids::Number;
use serde::{
    Serialize,
    de::{DeserializeOwned, DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::fmt;

/// How deep a document may nest: its own object is level 1.
pub const DEPTH: usize = 32;

/// The bytes are not one JSON document, or not a document of this type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Malformed(pub(crate) String);

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Malformed {}

/// Any JSON value whose objects give no field twice, and whose numbers are all
/// whole, from 0 to [`Number::MAX`].
pub(crate) fn document(bytes: &[u8]) -> Result<Value, Malformed> {
    let text = std::str::from_utf8(bytes).map_err(|e| Malformed(e.to_string()))?;
    let mut d = serde_json::Deserializer::from_str(text);
    let value = Strict(DEPTH).deserialize(&mut d);
    value.and_then(|v| d.end().map(|()| v)).map_err(|e| Malformed(e.to_string()))
}

/// Reads a type, then checks that what it understood is what was written.
pub(crate) fn typed<T: DeserializeOwned + Serialize>(value: &Value) -> Result<T, Malformed> {
    let read = T::deserialize(value).map_err(|e| Malformed(e.to_string()))?;
    let back = serde_json::to_value(&read).map_err(|e| Malformed(e.to_string()))?;
    if holds(value, &back) { Ok(read) } else { Err(Malformed("another spelling".into())) }
}

/// Everything in `read` is in `written`, spelled the same way. `written` may
/// have more fields. It catches an array taken for an object, for one.
fn holds(written: &Value, read: &Value) -> bool {
    match (written, read) {
        (Value::Object(w), Value::Object(r)) => {
            r.iter().all(|(k, v)| w.get(k).is_some_and(|w| holds(w, v)))
        }
        (Value::Array(w), Value::Array(r)) => {
            w.len() == r.len() && w.iter().zip(r).all(|(w, r)| holds(w, r))
        }
        (w, r) => w == r,
    }
}

/// Holds how many levels are left.
#[derive(Clone, Copy)]
struct Strict(usize);

impl<'de> DeserializeSeed<'de> for Strict {
    type Value = Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl Strict {
    /// Goes into an object or an array, empty or not.
    fn inside<E: serde::de::Error>(self) -> Result<Self, E> {
        self.0.checked_sub(1).map(Self).ok_or_else(|| E::custom("nested too deep"))
    }
}

impl<'de> Visitor<'de> for Strict {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value, its numbers whole and from 0")
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Value, E> {
        Number::try_from(v).map(|n| n.get().into()).map_err(E::custom)
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let inside = self.inside()?;
        let mut out = Vec::new();
        while let Some(v) = seq.next_element_seed(inside)? {
            out.push(v);
        }
        Ok(out.into())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let inside = self.inside()?;
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value_seed(inside)?;
            if out.contains_key(&key) {
                return Err(A::Error::custom("a field is given twice"));
            }
            out.insert(key, value);
        }
        Ok(out.into())
    }
}
