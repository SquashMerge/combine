//! The JSON Schema subset the daemon checks Combine's own record schemas with (proposal
//! section 10). A schema outside the subset is refused when it is loaded, so a checked value
//! never meets a keyword this module doesn't implement.

use std::collections::BTreeMap;
use std::fmt;

use regex::Regex;
use serde_json::Value;

use super::time::parse_rfc3339_ms;
use crate::model::json_len;

/// The keywords a schema may use. Anything else, `$ref` included, is refused.
pub const SCHEMA_KEYWORDS: [&str; 18] = [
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
    NotJson,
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
            SchemaRefusal::NotJson => f.write_str("isn't JSON"),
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

/// The first thing wrong with a value: where, and what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub pointer: String,
    pub message: String,
}

impl Violation {
    pub(super) fn new(pointer: &str, message: impl Into<String>) -> Violation {
        Violation {
            pointer: pointer.to_owned(),
            message: message.into(),
        }
    }
}

/// A schema in the subset, with its patterns compiled.
#[derive(Debug)]
pub struct Schema {
    root: Value,
    patterns: BTreeMap<String, Regex>,
}

impl Schema {
    /// Parses a schema and refuses anything outside the subset.
    pub fn load(text: &str) -> Result<Schema, SchemaError> {
        let root: Value = serde_json::from_str(text).map_err(|_| SchemaError {
            pointer: String::new(),
            refusal: SchemaRefusal::NotJson,
        })?;
        Schema::from_value(root)
    }

    /// Takes a schema already parsed as JSON and refuses anything outside the subset, as
    /// [`Schema::load`] does for text.
    pub fn from_value(root: Value) -> Result<Schema, SchemaError> {
        let mut patterns = BTreeMap::new();
        load_node(&root, "", &mut patterns, None)?;
        Ok(Schema { root, patterns })
    }

    /// Takes a schema under D13's limits: at most 16,384 bytes of compact JSON text, 16 levels
    /// of subschemas, 64 properties and 64 enum values per node, and patterns of at most 1,024
    /// bytes. With [`SchemaRoot::Object`] the root's `type` must be exactly `"object"`.
    pub fn from_value_limited(root: Value, shape: SchemaRoot) -> Result<Schema, SchemaError> {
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
        let mut patterns = BTreeMap::new();
        load_node(&root, "", &mut patterns, Some(1))?;
        Ok(Schema { root, patterns })
    }

    /// Checks a value, reporting the first violation. Keywords run in a fixed order at each
    /// node, and object keys in byte order, so the same value always fails the same way.
    pub fn validate(&self, value: &Value) -> Result<(), Violation> {
        self.node(&self.root, value, "")
    }

    /// The schema as JSON.
    pub fn json(&self) -> &Value {
        &self.root
    }

    fn node(&self, schema: &Value, value: &Value, pointer: &str) -> Result<(), Violation> {
        let Some(schema) = schema.as_object() else {
            return Ok(());
        };
        if let Some(types) = schema.get("type") {
            let names = type_names(types);
            if !names.iter().any(|name| is_type(name, value)) {
                let wanted: Vec<&str> = names.iter().map(|name| describe_type(name)).collect();
                return Err(Violation::new(
                    pointer,
                    format!("must be {}", wanted.join(" or ")),
                ));
            }
        }
        if let Some(constant) = schema.get("const") {
            if constant != value {
                return Err(Violation::new(pointer, format!("must be {constant}")));
            }
        }
        if let Some(Value::Array(allowed)) = schema.get("enum") {
            if !allowed.contains(value) {
                let words: Vec<String> = allowed
                    .iter()
                    .map(|item| match item {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect();
                return Err(Violation::new(
                    pointer,
                    format!("must be one of {}", words.join(", ")),
                ));
            }
        }
        match value {
            Value::String(text) => self.string(schema, text, pointer),
            Value::Number(_) => number(schema, value, pointer),
            Value::Array(items) => self.array(schema, items, pointer),
            Value::Object(_) => self.object(schema, value, pointer),
            _ => Ok(()),
        }
    }

    fn string(
        &self,
        schema: &serde_json::Map<String, Value>,
        text: &str,
        pointer: &str,
    ) -> Result<(), Violation> {
        let length = json_len(text);
        if let Some(least) = schema.get("minLength").and_then(Value::as_u64) {
            if (length as u64) < least {
                return Err(Violation::new(
                    pointer,
                    format!("is {length} bytes of JSON text; the least is {least}"),
                ));
            }
        }
        if let Some(most) = schema.get("maxLength").and_then(Value::as_u64) {
            if length as u64 > most {
                return Err(Violation::new(
                    pointer,
                    format!("is {length} bytes of JSON text; the limit is {most}"),
                ));
            }
        }
        if let Some(Value::String(pattern)) = schema.get("pattern") {
            let matches = self
                .patterns
                .get(pattern)
                .is_none_or(|regex| regex.is_match(text));
            if !matches {
                return Err(Violation::new(
                    pointer,
                    format!("doesn't match the pattern {pattern}"),
                ));
            }
        }
        match schema.get("format").and_then(Value::as_str) {
            Some("date-time") if parse_rfc3339_ms(text).is_none() => {
                Err(Violation::new(pointer, "must be an RFC 3339 time"))
            }
            Some("uri") if !valid_url(text) => Err(Violation::new(
                pointer,
                "must be an absolute https or http URL with no edge whitespace or control characters",
            )),
            _ => Ok(()),
        }
    }

    fn array(
        &self,
        schema: &serde_json::Map<String, Value>,
        items: &[Value],
        pointer: &str,
    ) -> Result<(), Violation> {
        let count = items.len();
        if let Some(least) = schema.get("minItems").and_then(Value::as_u64) {
            if (count as u64) < least {
                return Err(Violation::new(
                    pointer,
                    format!("holds {count} entries; the least is {least}"),
                ));
            }
        }
        if let Some(most) = schema.get("maxItems").and_then(Value::as_u64) {
            if count as u64 > most {
                return Err(Violation::new(
                    pointer,
                    format!("holds {count} entries; the limit is {most}"),
                ));
            }
        }
        if let Some(item_schema) = schema.get("items") {
            for (index, item) in items.iter().enumerate() {
                self.node(item_schema, item, &format!("{pointer}/{index}"))?;
            }
        }
        Ok(())
    }

    fn object(
        &self,
        schema: &serde_json::Map<String, Value>,
        value: &Value,
        pointer: &str,
    ) -> Result<(), Violation> {
        let Some(map) = value.as_object() else {
            return Ok(());
        };
        if let Some(Value::Array(required)) = schema.get("required") {
            for name in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(name) {
                    return Err(Violation::new(&child(pointer, name), "is required"));
                }
            }
        }
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        let properties = schema.get("properties").and_then(Value::as_object);
        if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
            for key in &keys {
                if !properties.is_some_and(|props| props.contains_key(key.as_str())) {
                    return Err(Violation::new(
                        &child(pointer, key),
                        "isn't an allowed field",
                    ));
                }
            }
        }
        if let Some(properties) = properties {
            for key in keys {
                if let (Some(property), Some(item)) = (properties.get(key.as_str()), map.get(key)) {
                    self.node(property, item, &child(pointer, key))?;
                }
            }
        }
        Ok(())
    }
}

/// Whether `text` is an absolute http or https URL. It must parse with the WHATWG parser of the
/// `url` crate, the same version the app's `open_url` pins, so a record holds no link the app
/// can't open. On top of that: the scheme is followed by `//` and a non-empty authority; there is no whitespace, control
/// character or backslash anywhere (a browser reads `\\` as `/` in these schemes); and every `%`
/// starts an escape of two hex digits, which the parser would otherwise pass through.
pub fn valid_url(text: &str) -> bool {
    if text
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let lower_start = |scheme: &str| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    let rest = if lower_start("https://") {
        &text["https://".len()..]
    } else if lower_start("http://") {
        &text["http://".len()..]
    } else {
        return false;
    };
    if rest.split(['/', '?', '#']).next().unwrap_or("").is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let escapes_ok = bytes.iter().enumerate().all(|(at, byte)| {
        *byte != b'%'
            || bytes
                .get(at + 1..at + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    });
    escapes_ok
        && url::Url::parse(text).is_ok_and(|parsed| {
            matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
        })
}

/// `pointer` plus one RFC 6901 segment.
pub(super) fn child(pointer: &str, segment: &str) -> String {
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

fn number(
    schema: &serde_json::Map<String, Value>,
    value: &Value,
    pointer: &str,
) -> Result<(), Violation> {
    let Some(actual) = value.as_f64() else {
        return Ok(());
    };
    if let Some(least) = schema.get("minimum").filter(|m| m.is_number()) {
        if least.as_f64().is_some_and(|least_f| actual < least_f) {
            return Err(Violation::new(
                pointer,
                format!("must be at least {}", number_text(least)),
            ));
        }
    }
    if let Some(most) = schema.get("maximum").filter(|m| m.is_number()) {
        if most.as_f64().is_some_and(|most_f| actual > most_f) {
            return Err(Violation::new(
                pointer,
                format!("must be at most {}", number_text(most)),
            ));
        }
    }
    Ok(())
}

fn number_text(value: &Value) -> String {
    if let Some(whole) = value.as_i64() {
        return whole.to_string();
    }
    if let Some(whole) = value.as_u64() {
        return whole.to_string();
    }
    match value.as_f64() {
        Some(float) if float.fract() == 0.0 && float.abs() < 1e15 => format!("{float:.0}"),
        Some(float) => float.to_string(),
        None => value.to_string(),
    }
}

fn type_names(types: &Value) -> Vec<&str> {
    match types {
        Value::String(name) => vec![name.as_str()],
        Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn is_type(name: &str, value: &Value) -> bool {
    match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => match value {
            Value::Number(n) => {
                n.is_i64()
                    || n.is_u64()
                    || n.as_f64()
                        .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
            }
            _ => false,
        },
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn describe_type(name: &str) -> &'static str {
    match name {
        "object" => "an object",
        "array" => "an array",
        "string" => "a string",
        "integer" => "an integer",
        "number" => "a number",
        "boolean" => "a boolean",
        _ => "null",
    }
}

fn refuse(pointer: &str, refusal: SchemaRefusal) -> SchemaError {
    SchemaError {
        pointer: pointer.to_owned(),
        refusal,
    }
}

fn load_node(
    node: &Value,
    pointer: &str,
    patterns: &mut BTreeMap<String, Regex>,
    depth: Option<usize>,
) -> Result<(), SchemaError> {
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
                    load_node(&properties[name], &at, patterns, depth.map(|d| d + 1))?;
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
            "title" | "description" => {
                if !value.is_string() {
                    let keyword = if key == "title" {
                        "title"
                    } else {
                        "description"
                    };
                    return Err(refuse(pointer, SchemaRefusal::BadValue(keyword)));
                }
            }
            "minLength" | "maxLength" | "minItems" | "maxItems" => {
                if value.as_u64().is_none() {
                    let keyword = match key.as_str() {
                        "minLength" => "minLength",
                        "maxLength" => "maxLength",
                        "minItems" => "minItems",
                        _ => "maxItems",
                    };
                    return Err(refuse(pointer, SchemaRefusal::BadValue(keyword)));
                }
            }
            "minimum" | "maximum" => {
                if !value.is_number() {
                    let keyword = if key == "minimum" {
                        "minimum"
                    } else {
                        "maximum"
                    };
                    return Err(refuse(pointer, SchemaRefusal::BadValue(keyword)));
                }
            }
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
                let regex = Regex::new(pattern)
                    .map_err(|error| refuse(pointer, SchemaRefusal::Pattern(error.to_string())))?;
                patterns.insert(pattern.clone(), regex);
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
                load_node(
                    value,
                    &child(pointer, "items"),
                    patterns,
                    depth.map(|d| d + 1),
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}
