//! What an agent's harness stamps on a `tools/call`, in the request's `_meta`: OpenCode its
//! session, Codex its turn. Both are read through typed probes, as the era is, and never from a
//! tool argument.

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::model::AgentSession;

/// The most bytes of a session ID.
const SESSION_MAX_BYTES: usize = 128;

#[derive(Deserialize)]
struct MetaProbe<'a> {
    #[serde(rename = "_meta", borrow, default)]
    meta: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct OpenCodeProbe<'a> {
    #[serde(rename = "ai.opencode/sessionID", borrow, default)]
    session: Option<&'a str>,
}

#[derive(Deserialize)]
struct CodexProbe<'a> {
    #[serde(rename = "x-codex-turn-metadata", borrow, default)]
    turn: Option<&'a RawValue>,
}

/// The call's `_meta`, when it is an object.
fn meta(params: &RawValue) -> Option<&RawValue> {
    let meta = serde_json::from_str::<MetaProbe<'_>>(params.get())
        .ok()?
        .meta?;
    meta.get().starts_with('{').then_some(meta)
}

/// Whether Codex made the call. Its thread isn't read: Combine delivers nothing to Codex.
pub(super) fn codex(params: &RawValue) -> bool {
    meta(params).is_some_and(|meta| {
        serde_json::from_str::<CodexProbe<'_>>(meta.get()).is_ok_and(|probe| probe.turn.is_some())
    })
}

/// The session stamped on a call with these `params`. A stamp that is missing, repeated, not a
/// plain string of 1 to 128 ID characters, or in a `_meta` that isn't an object counts as none,
/// and never fails the call.
pub(super) fn read(params: &RawValue) -> Option<AgentSession> {
    let session = serde_json::from_str::<OpenCodeProbe<'_>>(meta(params)?.get())
        .ok()?
        .session?;
    let id_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    ((1..=SESSION_MAX_BYTES).contains(&session.len()) && session.bytes().all(id_byte)).then(|| {
        AgentSession::OpenCode {
            session: session.to_owned(),
        }
    })
}
