//! Canonical JSON (SPEC.md, Canonical JSON) and the hash of its text. Pure: no I/O.

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::model::ContentHash;

/// The canonical text of `value`: object keys in byte order at every level, no whitespace, and
/// each leaf as `serde_json` writes it. Keys are sorted here, not left to the order of
/// `serde_json::Map`, which depends on the crate's features.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out);
    out
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push('{');
            for (at, (key, item)) in entries.into_iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                out.push_str(&leaf(&Value::String(key.clone())));
                out.push(':');
                write_value(item, out);
            }
            out.push('}');
        }
        other => out.push_str(&leaf(other)),
    }
}

fn leaf(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

/// The SHA-256 of `text` as 64 lowercase hex digits.
pub fn sha256_hex(text: &str) -> String {
    ContentHash(Sha256::digest(text.as_bytes()).into()).to_hex()
}
