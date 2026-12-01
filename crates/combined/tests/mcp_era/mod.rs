#![allow(dead_code)]
//! The two MCP protocol eras for the test suites: the `_meta` a modern request carries, a way to
//! put it into a request's params, a check of what a reply of each era holds, and `both_eras!`,
//! which runs one test function once per era. A suite declares `#[macro_use] mod mcp_era;` first.

use serde_json::Value;

/// Which protocol era a test speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Era {
    Legacy,
    Modern,
}

/// A modern request's `_meta`: the protocol version, empty client capabilities and a client info.
pub const MODERN_META: &str = r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"combine-tests","version":"0"}}"#;

/// `params`, a JSON object's text, as the era sends it: unchanged for legacy, with `_meta` as its
/// first member for modern. It panics on params that are not an object.
pub fn params_in(era: Era, params: &str) -> String {
    match era {
        Era::Legacy => params.to_owned(),
        Era::Modern => {
            let rest = params
                .trim()
                .strip_prefix('{')
                .unwrap_or_else(|| panic!("params must be an object: {params}"));
            let separator = if rest.trim_start().starts_with('}') {
                ""
            } else {
                ","
            };
            format!(r#"{{"_meta":{MODERN_META}{separator}{rest}"#)
        }
    }
}

/// The modern `_meta` as a parsed tree.
pub fn modern_meta() -> Value {
    serde_json::from_str(MODERN_META).unwrap()
}

/// Checks a reply for its era. `reply` is a whole JSON-RPC reply or just its `result`. A modern
/// result has `resultType` `complete` and the server's name in `_meta`; a legacy one has neither
/// of them and no caching hints.
pub fn assert_era(era: Era, reply: &Value) {
    let result = reply.get("result").unwrap_or(reply);
    let server = &result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"];
    match era {
        Era::Modern => {
            assert_eq!(result["resultType"], "complete", "{reply}");
            assert_eq!(server, "combine", "{reply}");
        }
        Era::Legacy => {
            assert!(result.get("resultType").is_none(), "{reply}");
            assert!(result.get("_meta").is_none(), "{reply}");
            assert!(result.get("ttlMs").is_none(), "{reply}");
        }
    }
}

/// Runs `fn $name(era: Era)` as the tests `$name::legacy` and `$name::modern`.
#[allow(unused_macros)]
macro_rules! both_eras {
    ($name:ident) => {
        mod $name {
            #[test]
            fn legacy() {
                super::$name($crate::mcp_era::Era::Legacy)
            }

            #[test]
            fn modern() {
                super::$name($crate::mcp_era::Era::Modern)
            }
        }
    };
}
