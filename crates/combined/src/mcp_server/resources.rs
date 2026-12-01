//! The resource set: every file of the built-in skills, read-only text the server answers with,
//! held in the binary. There is no file I/O.

use std::borrow::Cow;

use combine_protocol::JsonRpcMessage;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::era::{Caching, Era};
use super::jsonrpc::{
    clip, error_reply, error_reply_with_data, quoted, result_reply, DATA_TEXT_MAX, INVALID_PARAMS,
    SERDE_TEXT_MAX, URI_MAX_BYTES,
};

/// One resource: its URI, name, optional description, MIME type and the text a read returns.
#[derive(Debug, Clone)]
pub(super) struct StaticResource {
    pub uri: String,
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub mime_type: &'static str,
    pub text: &'static str,
}

#[derive(Deserialize)]
struct ReadParams<'a> {
    #[serde(borrow, default)]
    uri: Option<Cow<'a, str>>,
}

/// The `uri` of a `skills/get` or `resources/read` request, or the `-32602` reply for params
/// without a usable one.
pub(super) fn uri_param<'a>(
    id: &str,
    params: Option<&'a RawValue>,
) -> Result<Cow<'a, str>, JsonRpcMessage> {
    let Some(params) = params.filter(|p| p.get().trim_start().starts_with('{')) else {
        return Err(error_reply(
            Some(id),
            INVALID_PARAMS,
            "Invalid params: params must be an object with a uri",
        ));
    };
    let read: ReadParams<'_> = match serde_json::from_str(params.get()) {
        Ok(read) => read,
        Err(error) => {
            return Err(error_reply(
                Some(id),
                INVALID_PARAMS,
                &format!(
                    "Invalid params: {}",
                    clip(&error.to_string(), SERDE_TEXT_MAX)
                ),
            ));
        }
    };
    let Some(uri) = read.uri else {
        return Err(error_reply(
            Some(id),
            INVALID_PARAMS,
            "Invalid params: uri is required",
        ));
    };
    if uri.len() > URI_MAX_BYTES {
        return Err(error_reply(
            Some(id),
            INVALID_PARAMS,
            &format!("Invalid params: uri is longer than {URI_MAX_BYTES} bytes"),
        ));
    }
    Ok(uri)
}

/// The `resources/list` result.
pub(super) fn list_result(id: &str, set: &[StaticResource]) -> JsonRpcMessage {
    let entries: Vec<String> = set
        .iter()
        .map(|resource| {
            let description = resource.description.map_or_else(String::new, |text| {
                format!(r#","description":{}"#, quoted(text))
            });
            format!(
                r#"{{"uri":{},"name":{}{description},"mimeType":{}}}"#,
                quoted(&resource.uri),
                quoted(resource.name),
                quoted(resource.mime_type)
            )
        })
        .collect();
    let body = format!(r#"{{"resources":[{}]}}"#, entries.join(","));
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Static))
}

/// The `resources/templates/list` result: the set has no templates.
pub(super) fn templates_result(id: &str) -> JsonRpcMessage {
    let body = r#"{"resourceTemplates":[]}"#;
    result_reply(Some(id), &Era::Modern.result(body, Caching::Static))
}

/// The `resources/read` result, or `-32602` for a missing or unknown URI.
pub(super) fn read(id: &str, params: Option<&RawValue>, set: &[StaticResource]) -> JsonRpcMessage {
    let uri = match uri_param(id, params) {
        Ok(uri) => uri,
        Err(reply) => return reply,
    };
    let Some(resource) = set.iter().find(|resource| resource.uri == uri) else {
        let data = format!(r#"{{"uri":{}}}"#, quoted(clip(&uri, DATA_TEXT_MAX)));
        return error_reply_with_data(Some(id), INVALID_PARAMS, "Resource not found", &data);
    };
    let body = format!(
        r#"{{"contents":[{{"uri":{},"mimeType":{},"text":{}}}]}}"#,
        quoted(&resource.uri),
        quoted(resource.mime_type),
        quoted(resource.text)
    );
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Static))
}
