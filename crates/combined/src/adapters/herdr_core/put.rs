//! `put_file`: `terminal.put` with the terminal, a name and the base64 of the bytes, nothing
//! else. The core picks the folder beside the terminal, removes it with the terminal, and
//! types nothing.

use std::time::Duration;

use combine_protocol::TermId;
use serde_json::{json, Value};

use super::connection::CallError;
use crate::ports::{BackendError, BackendResult, PutResult};

/// How long a put may wait for its reply: one call carries the whole image.
pub(super) const PUT_TIMEOUT: Duration = Duration::from_secs(30);

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// RFC 4648 base64 with padding.
pub(super) fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied();
        let third = chunk.get(2).copied();
        let group = (u32::from(first) << 16)
            | (u32::from(second.unwrap_or(0)) << 8)
            | u32::from(third.unwrap_or(0));
        out.push(char::from(ALPHABET[(group >> 18) as usize & 63]));
        out.push(char::from(ALPHABET[(group >> 12) as usize & 63]));
        out.push(if second.is_some() {
            char::from(ALPHABET[(group >> 6) as usize & 63])
        } else {
            '='
        });
        out.push(if third.is_some() {
            char::from(ALPHABET[group as usize & 63])
        } else {
            '='
        });
    }
    out
}

/// The request body: the terminal, the name and the data, nothing else.
pub(super) fn params(address: &str, name: &str, bytes: &[u8]) -> Value {
    json!({"terminal": address, "name": name, "data": base64(bytes)})
}

/// The answer to `terminal.put`. `sent` is the byte count the caller put, used when the core
/// answers a path without a count.
pub(super) fn outcome(
    reply: Result<Value, CallError>,
    id: &TermId,
    sent: u64,
) -> BackendResult<PutResult> {
    match reply {
        Ok(result) => match result.get("path").and_then(Value::as_str) {
            Some(path) => Ok(PutResult {
                path: path.to_string(),
                bytes: result.get("bytes").and_then(Value::as_u64).unwrap_or(sent),
            }),
            None => Err(BackendError::Failed(
                "terminal.put answered no path".to_string(),
            )),
        },
        Err(CallError::Rpc(error)) => match error.kind.as_deref() {
            Some("not_found") => Err(BackendError::UnknownTerminal(id.clone())),
            Some("finished") => Err(BackendError::InvalidRequest(
                "the terminal's program has finished".to_string(),
            )),
            Some("machine_unknown") => Err(BackendError::RemoteTerminal(id.clone())),
            _ => Err(error.to_failure()),
        },
        Err(error) => Err(error.to_failure()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::jsonrpc::RpcError;
    use super::*;

    fn id() -> TermId {
        TermId("hc:t7".to_string())
    }

    fn rejected(kind: Option<&str>) -> Result<Value, CallError> {
        Err(CallError::Rpc(RpcError {
            code: -32000,
            message: "no".to_string(),
            kind: kind.map(str::to_string),
        }))
    }

    #[test]
    fn base64_matches_the_rfc_4648_vectors() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded, "{plain:?}");
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn params_are_exactly_terminal_name_and_data() {
        let params = params("t7", "combine-paste-1.png", b"foo");
        assert_eq!(
            params,
            json!({"terminal": "t7", "name": "combine-paste-1.png", "data": "Zm9v"})
        );
        let mut keys: Vec<&String> = params.as_object().expect("an object").keys().collect();
        keys.sort();
        assert_eq!(keys, ["data", "name", "terminal"]);
    }

    #[test]
    fn answers_map_to_put_results_and_errors() {
        let id = id();
        assert_eq!(
            outcome(Ok(json!({"path": "/s/files/t7/a.png", "bytes": 3})), &id, 9),
            Ok(PutResult {
                path: "/s/files/t7/a.png".to_string(),
                bytes: 3
            })
        );
        assert_eq!(
            outcome(Ok(json!({"path": "/s/a.png"})), &id, 9),
            Ok(PutResult {
                path: "/s/a.png".to_string(),
                bytes: 9
            })
        );
        assert!(matches!(
            outcome(Ok(json!({"bytes": 3})), &id, 3),
            Err(BackendError::Failed(_))
        ));
        assert_eq!(
            outcome(rejected(Some("not_found")), &id, 1),
            Err(BackendError::UnknownTerminal(id.clone()))
        );
        assert!(matches!(
            outcome(rejected(Some("finished")), &id, 1),
            Err(BackendError::InvalidRequest(_))
        ));
        assert_eq!(
            outcome(rejected(Some("machine_unknown")), &id, 1),
            Err(BackendError::RemoteTerminal(id.clone()))
        );
        for kind in [
            Some("unavailable"),
            Some("invalid_params"),
            Some("internal"),
            None,
        ] {
            assert!(
                matches!(
                    outcome(rejected(kind), &id, 1),
                    Err(BackendError::Failed(_))
                ),
                "{kind:?}"
            );
        }
        assert!(matches!(
            outcome(Err(CallError::Failed("timed out".to_string())), &id, 1),
            Err(BackendError::Failed(_))
        ));
    }
}
