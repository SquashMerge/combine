//! A JSON parse that refuses a key repeated in one object and nesting past 32 levels. plugin.json
//! and trust.json are read with it. It mirrors `combined`'s `model/strict_json.rs`, and
//! `tests/plugin_parity.rs` locks the two together. Pure: no I/O.

use std::collections::BTreeSet;
use std::fmt;

use serde::de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;
use serde_json::{Map, Number, Value};

/// The deepest nesting of arrays and objects a strict parse accepts.
pub const STRICT_DEPTH_MAX: usize = 32;

const DUPLICATE_MARK: &str = "combine:duplicate-key";
const DEEP_MARK: &str = "combine:too-deep";

/// A parsed value that keeps an object's keys in file order.
#[derive(Debug, Clone, PartialEq)]
pub enum StrictValue {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<StrictValue>),
    Object(Vec<(String, StrictValue)>),
}

impl StrictValue {
    /// The value as plain JSON.
    pub fn to_value(&self) -> Value {
        match self {
            StrictValue::Null => Value::Null,
            StrictValue::Bool(flag) => Value::Bool(*flag),
            StrictValue::Number(number) => Value::Number(number.clone()),
            StrictValue::String(text) => Value::String(text.clone()),
            StrictValue::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            StrictValue::Object(entries) => {
                let mut map = Map::new();
                for (key, value) in entries {
                    map.insert(key.clone(), value.to_value());
                }
                Value::Object(map)
            }
        }
    }

    /// The entries when this is an object.
    pub fn as_object(&self) -> Option<&[(String, StrictValue)]> {
        match self {
            StrictValue::Object(entries) => Some(entries),
            _ => None,
        }
    }

    /// The items when this is an array.
    pub fn as_array(&self) -> Option<&[StrictValue]> {
        match self {
            StrictValue::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The text when this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            StrictValue::String(text) => Some(text),
            _ => None,
        }
    }

    /// The number when this is one.
    pub fn as_number(&self) -> Option<&Number> {
        match self {
            StrictValue::Number(number) => Some(number),
            _ => None,
        }
    }

    /// The value of the key `name` when this is an object that has it.
    pub fn get(&self, name: &str) -> Option<&StrictValue> {
        self.as_object()?
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }
}

/// Why a strict parse refused its input. Positions are 1-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrictJsonError {
    Json { line: usize, column: usize },
    DuplicateKey { line: usize, column: usize },
    TooDeep,
}

impl fmt::Display for StrictJsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StrictJsonError::Json { line, column } => {
                write!(f, "invalid JSON (line {line}, column {column})")
            }
            StrictJsonError::DuplicateKey { line, column } => {
                write!(f, "repeated key (line {line}, column {column})")
            }
            StrictJsonError::TooDeep => {
                write!(f, "nested deeper than {STRICT_DEPTH_MAX} levels")
            }
        }
    }
}

/// Parses `bytes` as one JSON value, refusing a key repeated in any object and nesting past
/// [`STRICT_DEPTH_MAX`] levels.
pub fn parse_strict(bytes: &[u8]) -> Result<StrictValue, StrictJsonError> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let parsed = Seed { depth: 0 }
        .deserialize(&mut deserializer)
        .and_then(|value| deserializer.end().map(|()| value));
    parsed.map_err(|error| {
        let message = error.to_string();
        if message.starts_with(DEEP_MARK) {
            StrictJsonError::TooDeep
        } else if message.starts_with(DUPLICATE_MARK) {
            StrictJsonError::DuplicateKey {
                line: error.line(),
                column: error.column(),
            }
        } else {
            StrictJsonError::Json {
                line: error.line(),
                column: error.column(),
            }
        }
    })
}

#[derive(Clone, Copy)]
struct Seed {
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for Seed {
    type Value = StrictValue;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<StrictValue, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed {
    type Value = StrictValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<StrictValue, E> {
        Ok(StrictValue::Null)
    }

    fn visit_bool<E: serde::de::Error>(self, flag: bool) -> Result<StrictValue, E> {
        Ok(StrictValue::Bool(flag))
    }

    fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<StrictValue, E> {
        Ok(StrictValue::Number(number.into()))
    }

    fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<StrictValue, E> {
        Ok(StrictValue::Number(number.into()))
    }

    fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<StrictValue, E> {
        Number::from_f64(number)
            .map(StrictValue::Number)
            .ok_or_else(|| E::custom("a number JSON can't hold"))
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<StrictValue, E> {
        Ok(StrictValue::String(text.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, text: String) -> Result<StrictValue, E> {
        Ok(StrictValue::String(text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<StrictValue, A::Error> {
        let depth = self.depth + 1;
        if depth > STRICT_DEPTH_MAX {
            return Err(A::Error::custom(DEEP_MARK));
        }
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(Seed { depth })? {
            items.push(item);
        }
        Ok(StrictValue::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<StrictValue, A::Error> {
        let depth = self.depth + 1;
        if depth > STRICT_DEPTH_MAX {
            return Err(A::Error::custom(DEEP_MARK));
        }
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(A::Error::custom(DUPLICATE_MARK));
            }
            let value = map.next_value_seed(Seed { depth })?;
            entries.push((key, value));
        }
        Ok(StrictValue::Object(entries))
    }
}
