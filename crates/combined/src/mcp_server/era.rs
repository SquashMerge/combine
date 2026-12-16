//! The two protocol eras. A request is modern when its `params._meta` holds the protocol version
//! key, and legacy otherwise. Channel enrollment for list changes doesn't change this choice.
//!
//! Nothing here builds a JSON tree. `_meta` is read through typed probes into borrowed `RawValue`
//! slices, so a client's `clientInfo` or any other member is skipped, never copied or logged.

use serde::Deserialize;
use serde_json::value::RawValue;

use combine_protocol::JsonRpcMessage;

use super::jsonrpc::{
    clip, error_reply, error_reply_with_data, present, quoted, result_reply, DATA_TEXT_MAX,
    INVALID_PARAMS, SERDE_TEXT_MAX, UNSUPPORTED_PROTOCOL_VERSION,
};

/// The protocol versions a modern request may name.
pub const MODERN_VERSIONS: [&str; 1] = ["2026-07-28"];
/// The documented bound on a protocol version's length. No supported version is longer, so a
/// longer string is always unsupported.
pub const PROTOCOL_VERSION_MAX_BYTES: usize = 64;
/// How long a client may cache `server/discover` and `tools/list`.
const CACHE_TTL_MS: u64 = 3_600_000;
/// How long a client may cache the skills and resources, which change only with a release.
const STATIC_TTL_MS: u64 = 300_000;

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";

/// Which encoding a reply uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Era {
    Legacy,
    Modern,
}

/// Whether a modern result carries caching hints.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Caching {
    Uncached,
    /// The discovery and tool lists.
    Public,
    /// The skills and resources: the built-in, static text.
    Static,
}

impl Era {
    /// The result text of `body`, an object, in this era's encoding. Legacy is `body` itself.
    /// Modern adds `resultType` first, the caching hints when asked, and `_meta` with the
    /// server's info last.
    pub(super) fn result(self, body: &str, caching: Caching) -> String {
        if self == Era::Legacy {
            return body.to_owned();
        }
        let inner = body
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .unwrap_or_default();
        let separator = if inner.is_empty() { "" } else { "," };
        let hints = match caching {
            Caching::Uncached => String::new(),
            Caching::Public => {
                format!(r#","ttlMs":{CACHE_TTL_MS},"cacheScope":"public""#)
            }
            Caching::Static => {
                format!(r#","ttlMs":{STATIC_TTL_MS},"cacheScope":"public""#)
            }
        };
        format!(
            r#"{{"resultType":"complete"{separator}{inner}{hints},"_meta":{{"io.modelcontextprotocol/serverInfo":{{"name":"combine","version":"{}"}}}}}}"#,
            env!("CARGO_PKG_VERSION")
        )
    }
}

/// What a request's era is, or why it is refused before its method runs.
pub(super) enum EraRead {
    Legacy,
    Modern,
    Refused(JsonRpcMessage),
}

#[derive(Deserialize)]
struct MetaProbe<'a> {
    #[serde(rename = "_meta", borrow, default)]
    meta: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct VersionProbe<'a> {
    #[serde(
        rename = "io.modelcontextprotocol/protocolVersion",
        borrow,
        default,
        deserialize_with = "present"
    )]
    version: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct CapabilitiesProbe<'a> {
    #[serde(
        rename = "io.modelcontextprotocol/clientCapabilities",
        borrow,
        default,
        deserialize_with = "present"
    )]
    capabilities: Option<&'a RawValue>,
}

fn is_object(raw: &RawValue) -> bool {
    raw.get().trim_start().starts_with('{')
}

fn invalid_meta(id: &str, detail: &str) -> EraRead {
    EraRead::Refused(error_reply(
        Some(id),
        INVALID_PARAMS,
        &format!("Invalid params: _meta: {}", clip(detail, SERDE_TEXT_MAX)),
    ))
}

/// The era of a request, and the refusal when a modern request's `_meta` is not usable.
/// Checked before the method runs, in this order: the version's type, the version's value, then
/// `clientCapabilities`.
pub(super) fn read(id: &str, params: Option<&RawValue>) -> EraRead {
    let Some(params) = params.filter(|params| is_object(params)) else {
        return EraRead::Legacy;
    };
    let Ok(probe) = serde_json::from_str::<MetaProbe<'_>>(params.get()) else {
        return EraRead::Legacy;
    };
    let Some(meta) = probe.meta.filter(|meta| is_object(meta)) else {
        return EraRead::Legacy;
    };
    let version = match serde_json::from_str::<VersionProbe<'_>>(meta.get()) {
        Ok(VersionProbe { version: None }) => return EraRead::Legacy,
        Ok(VersionProbe {
            version: Some(version),
        }) => version,
        Err(error) => return invalid_meta(id, &error.to_string()),
    };
    let Ok(version) = serde_json::from_str::<std::borrow::Cow<'_, str>>(version.get()) else {
        return EraRead::Refused(error_reply(
            Some(id),
            INVALID_PARAMS,
            &format!("Invalid params: {VERSION_KEY} must be a string"),
        ));
    };
    if !MODERN_VERSIONS.contains(&version.as_ref()) {
        let supported: Vec<String> = MODERN_VERSIONS.iter().map(|v| quoted(v)).collect();
        let data = format!(
            r#"{{"supported":[{}],"requested":{}}}"#,
            supported.join(","),
            quoted(clip(&version, DATA_TEXT_MAX))
        );
        return EraRead::Refused(error_reply_with_data(
            Some(id),
            UNSUPPORTED_PROTOCOL_VERSION,
            "Unsupported protocol version",
            &data,
        ));
    }
    match serde_json::from_str::<CapabilitiesProbe<'_>>(meta.get()) {
        Err(error) => invalid_meta(id, &error.to_string()),
        Ok(CapabilitiesProbe { capabilities: None }) => EraRead::Refused(error_reply(
            Some(id),
            INVALID_PARAMS,
            &format!("Invalid params: {CAPABILITIES_KEY} is required"),
        )),
        Ok(CapabilitiesProbe {
            capabilities: Some(capabilities),
        }) if !is_object(capabilities) => EraRead::Refused(error_reply(
            Some(id),
            INVALID_PARAMS,
            &format!("Invalid params: {CAPABILITIES_KEY} must be an object"),
        )),
        Ok(_) => EraRead::Modern,
    }
}

/// The `server/discover` result. The server offers tools, resources and the skills and events
/// extensions unconditionally, and reads no client capability.
pub(super) fn discover_result(id: &str, instructions: &str) -> JsonRpcMessage {
    let supported: Vec<String> = MODERN_VERSIONS.iter().map(|v| quoted(v)).collect();
    let body = format!(
        r#"{{"supportedVersions":[{}],"capabilities":{{"tools":{{}},"resources":{{}},"extensions":{{"io.modelcontextprotocol/skills":{{}},"io.modelcontextprotocol/events":{{"listChanged":true}}}}}},"instructions":{}}}"#,
        supported.join(","),
        quoted(instructions)
    );
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Public))
}
