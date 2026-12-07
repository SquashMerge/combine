//! The JSON Schema subset a plugin's schemas are checked against. It mirrors `combined`'s
//! `core/records/schema.rs` load path (`Schema::from_value` and `Schema::from_value_limited`) in
//! order and in refusal text; `tests/kind_parity.rs` and `tests/plugin_parity.rs` lock the two
//! together. Pure: no I/O.

use std::fmt;

use regex::Regex;
use serde_json::Value;

/// The keywords a schema may use. Anything else, `$ref` included, is refused.
const SCHEMA_KEYWORDS: [&str; 18] = [
    "type",
    "properties",
    "required",
    "additionalProperties",
    "enum",
    "const",
    "default",
    "title",
    "description",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "pattern",
    "format",
    "items",
    "minItems",
    "maxItems",
];

const TYPE_NAMES: [&str; 7] = [
    "object", "array", "string", "integer", "number", "boolean", "null",
];

/// The most compact JSON text a schema under the limits holds.
pub const LIMITED_SCHEMA_TEXT_MAX_BYTES: usize = 16_384;
/// The deepest nesting of subschemas under the limits, the root counting as 1.
pub const LIMITED_SCHEMA_DEPTH_MAX: usize = 16;
/// The most properties one schema object holds under the limits.
pub const LIMITED_SCHEMA_PROPERTIES_MAX: usize = 64;
/// The most values one `enum` lists under the limits.
pub const LIMITED_SCHEMA_ENUM_MAX: usize = 64;
/// The longest `pattern`, in bytes, under the limits.
pub const LIMITED_SCHEMA_PATTERN_MAX_BYTES: usize = 1_024;

/// What a limited schema's root must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaRoot {
    /// An object whose `type` is exactly `"object"`.
    Object,
    /// Any schema object.
    Any,
}

/// Why a schema was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaRefusal {
    NotAnObject,
    Ref,
    Keyword(String),
    BadValue(&'static str),
    Pattern(String),
    TooLarge(usize),
    RootNotObject,
    TooDeep,
    TooManyProperties(usize),
    TooManyEnumValues(usize),
    PatternTooLong(usize),
}

impl fmt::Display for SchemaRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SchemaRefusal::NotAnObject => f.write_str("isn't an object"),
            SchemaRefusal::Ref => f.write_str("$ref isn't in the schema subset"),
            SchemaRefusal::Keyword(key) => write!(f, "{key} isn't in the schema subset"),
            SchemaRefusal::BadValue(keyword) => {
                write!(f, "{keyword} has a value the subset refuses")
            }
            SchemaRefusal::Pattern(error) => write!(f, "pattern doesn't compile: {error}"),
            SchemaRefusal::TooLarge(n) => write!(
                f,
                "is {n} bytes of compact JSON text; a schema holds at most {LIMITED_SCHEMA_TEXT_MAX_BYTES}"
            ),
            SchemaRefusal::RootNotObject => f.write_str("must have type object at its root"),
            SchemaRefusal::TooDeep => write!(
                f,
                "nests subschemas deeper than {LIMITED_SCHEMA_DEPTH_MAX}"
            ),
            SchemaRefusal::TooManyProperties(n) => write!(
                f,
                "has {n} properties; a schema object holds at most {LIMITED_SCHEMA_PROPERTIES_MAX}"
            ),
            SchemaRefusal::TooManyEnumValues(n) => write!(
                f,
                "lists {n} enum values; the limit is {LIMITED_SCHEMA_ENUM_MAX}"
            ),
            SchemaRefusal::PatternTooLong(n) => write!(
                f,
                "pattern is {n} bytes; the limit is {LIMITED_SCHEMA_PATTERN_MAX_BYTES}"
            ),
        }
    }
}

/// A refused schema and the pointer of the node that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    pub pointer: String,
    pub refusal: SchemaRefusal,
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.pointer, self.refusal)
    }
}

impl std::error::Error for SchemaError {}

/// Checks a schema as `combined`'s `Schema::from_value` does and keeps only the refusal: the
/// pointer of the node that failed and the refusal's text.
pub fn load_schema(node: &Value, pointer: &str) -> Result<(), (String, String)> {
    load_node(node, pointer, None).map_err(|error| (error.pointer, error.refusal.to_string()))
}

/// Checks a schema as `combined`'s `Schema::from_value_limited` does: at most 16,384 bytes of
/// compact JSON text, 16 levels of subschemas, 64 properties and 64 enum values per node, and
/// patterns of at most 1,024 bytes. With [`SchemaRoot::Object`] the root's `type` must be
/// exactly `"object"`. Returns the schema as given.
pub fn load_limited(root: Value, shape: SchemaRoot) -> Result<Value, SchemaError> {
    let length = serde_json::to_string(&root).map_or(0, |text| text.len());
    if length > LIMITED_SCHEMA_TEXT_MAX_BYTES {
        return Err(refuse("", SchemaRefusal::TooLarge(length)));
    }
    let Value::Object(map) = &root else {
        return Err(refuse("", SchemaRefusal::NotAnObject));
    };
    if shape == SchemaRoot::Object && map.get("type") != Some(&Value::String("object".into())) {
        return Err(refuse("", SchemaRefusal::RootNotObject));
    }
    load_node(&root, "", Some(1))?;
    Ok(root)
}

fn refuse(pointer: &str, refusal: SchemaRefusal) -> SchemaError {
    SchemaError {
        pointer: pointer.to_owned(),
        refusal,
    }
}

fn child(pointer: &str, segment: &str) -> String {
    let mut out = String::with_capacity(pointer.len() + segment.len() + 1);
    out.push_str(pointer);
    out.push('/');
    for c in segment.chars() {
        match c {
            '~' => out.push_str("~0"),
            '/' => out.push_str("~1"),
            other => out.push(other),
        }
    }
    out
}

fn load_node(node: &Value, pointer: &str, depth: Option<usize>) -> Result<(), SchemaError> {
    if depth.is_some_and(|depth| depth > LIMITED_SCHEMA_DEPTH_MAX) {
        return Err(refuse(pointer, SchemaRefusal::TooDeep));
    }
    let Value::Object(map) = node else {
        return Err(refuse(pointer, SchemaRefusal::NotAnObject));
    };
    if map.contains_key("$ref") {
        return Err(refuse(pointer, SchemaRefusal::Ref));
    }
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    if let Some(key) = keys
        .iter()
        .find(|key| !SCHEMA_KEYWORDS.contains(&key.as_str()))
    {
        return Err(refuse(pointer, SchemaRefusal::Keyword((*key).clone())));
    }
    for key in keys {
        let value = &map[key];
        match key.as_str() {
            "type" => {
                let names: Option<Vec<&str>> = match value {
                    Value::String(name) => Some(vec![name.as_str()]),
                    Value::Array(names) if !names.is_empty() => {
                        names.iter().map(Value::as_str).collect()
                    }
                    _ => None,
                };
                let distinct = names.as_ref().is_some_and(|names| {
                    names.iter().all(|name| TYPE_NAMES.contains(name))
                        && names
                            .iter()
                            .enumerate()
                            .all(|(at, name)| !names[..at].contains(name))
                });
                if !distinct {
                    return Err(refuse(pointer, SchemaRefusal::BadValue("type")));
                }
            }
            "properties" => {
                let Value::Object(properties) = value else {
                    return Err(refuse(pointer, SchemaRefusal::BadValue("properties")));
                };
                if depth.is_some() && properties.len() > LIMITED_SCHEMA_PROPERTIES_MAX {
                    return Err(refuse(
                        pointer,
                        SchemaRefusal::TooManyProperties(properties.len()),
                    ));
                }
                let mut names: Vec<&String> = properties.keys().collect();
                names.sort();
                for name in names {
                    let at = child(&child(pointer, "properties"), name);
                    load_node(&properties[name], &at, depth.map(|d| d + 1))?;
                }
            }
            "required" => {
                let names: Option<Vec<&str>> = match value {
                    Value::Array(names) => names.iter().map(Value::as_str).collect(),
                    _ => None,
                };
                let distinct = names.as_ref().is_some_and(|names| {
                    names
                        .iter()
                        .enumerate()
                        .all(|(at, name)| !names[..at].contains(name))
                });
                if !distinct {
                    return Err(refuse(pointer, SchemaRefusal::BadValue("required")));
                }
            }
            "additionalProperties" => {
                if value != &Value::Bool(false) {
                    return Err(refuse(
                        pointer,
                        SchemaRefusal::BadValue("additionalProperties"),
                    ));
                }
            }
            "enum" => {
                let Some(items) = value.as_array().filter(|items| !items.is_empty()) else {
                    return Err(refuse(pointer, SchemaRefusal::BadValue("enum")));
                };
                if depth.is_some() && items.len() > LIMITED_SCHEMA_ENUM_MAX {
                    return Err(refuse(
                        pointer,
                        SchemaRefusal::TooManyEnumValues(items.len()),
                    ));
                }
            }
            "title" => text_keyword(value, pointer, "title")?,
            "description" => text_keyword(value, pointer, "description")?,
            "minLength" => count_keyword(value, pointer, "minLength")?,
            "maxLength" => count_keyword(value, pointer, "maxLength")?,
            "minItems" => count_keyword(value, pointer, "minItems")?,
            "maxItems" => count_keyword(value, pointer, "maxItems")?,
            "minimum" => number_keyword(value, pointer, "minimum")?,
            "maximum" => number_keyword(value, pointer, "maximum")?,
            "pattern" => {
                let Value::String(pattern) = value else {
                    return Err(refuse(pointer, SchemaRefusal::BadValue("pattern")));
                };
                if depth.is_some() && pattern.len() > LIMITED_SCHEMA_PATTERN_MAX_BYTES {
                    return Err(refuse(
                        pointer,
                        SchemaRefusal::PatternTooLong(pattern.len()),
                    ));
                }
                Regex::new(pattern)
                    .map_err(|error| refuse(pointer, SchemaRefusal::Pattern(error.to_string())))?;
            }
            "format" => {
                if !matches!(value.as_str(), Some("date-time" | "uri")) {
                    return Err(refuse(pointer, SchemaRefusal::BadValue("format")));
                }
            }
            "items" => {
                if value.is_array() {
                    return Err(refuse(pointer, SchemaRefusal::BadValue("items")));
                }
                load_node(value, &child(pointer, "items"), depth.map(|d| d + 1))?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn text_keyword(value: &Value, pointer: &str, keyword: &'static str) -> Result<(), SchemaError> {
    if value.is_string() {
        Ok(())
    } else {
        Err(refuse(pointer, SchemaRefusal::BadValue(keyword)))
    }
}

fn count_keyword(value: &Value, pointer: &str, keyword: &'static str) -> Result<(), SchemaError> {
    if value.as_u64().is_some() {
        Ok(())
    } else {
        Err(refuse(pointer, SchemaRefusal::BadValue(keyword)))
    }
}

fn number_keyword(value: &Value, pointer: &str, keyword: &'static str) -> Result<(), SchemaError> {
    if value.is_number() {
        Ok(())
    } else {
        Err(refuse(pointer, SchemaRefusal::BadValue(keyword)))
    }
}
