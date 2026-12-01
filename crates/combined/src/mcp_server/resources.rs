//! The static resource set: read-only text the server answers with, held in the binary. There is
//! no file I/O. The production set is empty, so the server advertises no `resources` capability
//! and answers `resources/*` as unknown methods; a test injects a set with
//! `McpServer::with_resources`.

use std::borrow::Cow;

use combine_protocol::JsonRpcMessage;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::era::{Caching, Era};
use super::jsonrpc::{
    clip, error_reply, error_reply_with_data, quoted, result_reply, DATA_TEXT_MAX, INVALID_PARAMS,
    SERDE_TEXT_MAX,
};

/// One resource: its URI, name, MIME type and the text a read returns.
#[derive(Debug, Clone, Copy)]
pub struct StaticResource {
    pub uri: &'static str,
    pub name: &'static str,
    pub mime_type: &'static str,
    pub text: &'static str,
}

/// The resources the server offers. A later change fills it.
pub(super) const RESOURCES: &[StaticResource] = &[];

#[derive(Deserialize)]
struct ReadParams<'a> {
    #[serde(borrow, default)]
    uri: Option<Cow<'a, str>>,
}

/// The `resources/list` result.
pub(super) fn list_result(id: &str, set: &[StaticResource]) -> JsonRpcMessage {
    let entries: Vec<String> = set
        .iter()
        .map(|resource| {
            format!(
                r#"{{"uri":{},"name":{},"mimeType":{}}}"#,
                quoted(resource.uri),
                quoted(resource.name),
                quoted(resource.mime_type)
            )
        })
        .collect();
    let body = format!(r#"{{"resources":[{}]}}"#, entries.join(","));
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Public))
}

/// The `resources/templates/list` result: the set has no templates.
pub(super) fn templates_result(id: &str) -> JsonRpcMessage {
    let body = r#"{"resourceTemplates":[]}"#;
    result_reply(Some(id), &Era::Modern.result(body, Caching::Public))
}

/// The `resources/read` result, or `-32602` for a missing or unknown URI.
pub(super) fn read(id: &str, params: Option<&RawValue>, set: &[StaticResource]) -> JsonRpcMessage {
    let Some(params) = params.filter(|p| p.get().trim_start().starts_with('{')) else {
        return error_reply(
            Some(id),
            INVALID_PARAMS,
            "Invalid params: params must be an object with a uri",
        );
    };
    let read: ReadParams<'_> = match serde_json::from_str(params.get()) {
        Ok(read) => read,
        Err(error) => {
            return error_reply(
                Some(id),
                INVALID_PARAMS,
                &format!(
                    "Invalid params: {}",
                    clip(&error.to_string(), SERDE_TEXT_MAX)
                ),
            );
        }
    };
    let Some(uri) = read.uri else {
        return error_reply(Some(id), INVALID_PARAMS, "Invalid params: uri is required");
    };
    let Some(resource) = set.iter().find(|resource| resource.uri == uri) else {
        let data = format!(r#"{{"uri":{}}}"#, quoted(clip(&uri, DATA_TEXT_MAX)));
        return error_reply_with_data(Some(id), INVALID_PARAMS, "Resource not found", &data);
    };
    let body = format!(
        r#"{{"contents":[{{"uri":{},"mimeType":{},"text":{}}}]}}"#,
        quoted(resource.uri),
        quoted(resource.mime_type),
        quoted(resource.text)
    );
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Public))
}
