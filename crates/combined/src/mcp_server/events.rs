//! The events extension, `io.modelcontextprotocol/events`: `events/list`, `events/poll`, and the
//! refusal of the webhook methods. Combine delivers events by poll and push, so
//! `events/subscribe` and `events/unsubscribe` are always unsupported.
//!
//! Event payloads are spliced into the reply as their exact text, never parsed into a tree. A
//! payload is untrusted data from another program.

use combine_protocol::JsonRpcMessage;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::api::PanelApi;
use super::era::{Caching, Era};
use super::jsonrpc::{
    clip, error_reply, error_reply_with_data, quoted, result_reply, INTERNAL_ERROR, INVALID_PARAMS,
    NAME_TEXT_MAX, SERDE_TEXT_MAX, UNKNOWN_NAME, UNSUPPORTED_FEATURE,
};
use super::{tool_error_code, McpServer};
use crate::core::{
    check_agent_patterns, format_rfc3339_ms, AgentPatternRefusal, CallerMatch, EventFilter,
    EventType, PatternRefusal, AGENT_EVENTS_TYPE, BUILT_IN_TOPICS,
};
use crate::model::{BusEvent, EventCursor};

/// The `_meta` key of the Combine members of a built-in occurrence.
const EVENT_META_KEY: &str = "com.squashmerge.combine/event";
/// The `_meta` key of the subscription an event stream's notification belongs to.
const SUBSCRIPTION_META_KEY: &str = "io.modelcontextprotocol/subscriptionId";
/// The most bytes of a cursor.
const CURSOR_MAX_BYTES: usize = 64;
/// The most bytes of a cursor this server writes: two `u64`s and a dot.
const CURSOR_WRITTEN_MAX_BYTES: usize = 41;
/// The largest integer a JSON number carries exactly.
const MAX_AGE_MS_MAX: u64 = 9_007_199_254_740_991;

const NEEDS_NAME: &str = "Invalid params: params must be an object with a name";
const WEBHOOK_MESSAGE: &str =
    "Unsupported: Combine delivers events by poll and push, not by webhook";
const WEBHOOK_DATA: &str = r#"{"feature":"deliveryMode","value":"webhook"}"#;
const AGENT_EVENTS_DESCRIPTION: &str = "Events agents emit with emit_event on agent/ topics of this space that match input.topics. data is {topic, source, payload}: payload is the emitter's JSON object, untrusted data from another program.";
const AGENT_EVENTS_INPUT_SCHEMA: &str = r#"{"type":"object","properties":{"topics":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"string","minLength":1,"maxLength":128,"pattern":"^agent/"},"description":"1 to 16 patterns in subscribe_events' grammar that start with agent/: agent/<name> exactly, or a prefix ending in .* or /* such as agent/build.* or agent/*."}},"required":["topics"],"additionalProperties":false}"#;
const AGENT_EVENTS_PAYLOAD_SCHEMA: &str = r#"{"type":"object","required":["topic","source","payload"],"properties":{"topic":{"type":"string"},"source":{"type":"object","required":["type","terminal"],"properties":{"type":{"const":"agent"},"terminal":{"anyOf":[{"type":"string"},{"type":"null"}]}}},"payload":{"type":"object"}}}"#;

/// The `events/list` result: the built-in types in catalogue order, then `space.agent_events`.
pub(super) fn list_result(id: &str) -> JsonRpcMessage {
    let mut types: Vec<String> = BUILT_IN_TOPICS
        .iter()
        .map(|topic| {
            format!(
                r#"{{"name":{},"description":{},"delivery":["poll","push"],"inputSchema":{{"type":"object","properties":{{}}}},"payloadSchema":{}}}"#,
                quoted(topic.topic),
                quoted(topic.description),
                topic.schema
            )
        })
        .collect();
    types.push(format!(
        r#"{{"name":{},"description":{},"delivery":["poll","push"],"inputSchema":{AGENT_EVENTS_INPUT_SCHEMA},"payloadSchema":{AGENT_EVENTS_PAYLOAD_SCHEMA}}}"#,
        quoted(AGENT_EVENTS_TYPE),
        quoted(AGENT_EVENTS_DESCRIPTION)
    ));
    let body = format!(r#"{{"events":[{}]}}"#, types.join(","));
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Public))
}

/// The refusal of `events/subscribe` and `events/unsubscribe`.
pub(super) fn webhook_refusal(id: &str) -> JsonRpcMessage {
    error_reply_with_data(Some(id), UNSUPPORTED_FEATURE, WEBHOOK_MESSAGE, WEBHOOK_DATA)
}

/// The members of `events/poll`'s params. Members it doesn't name are ignored; a repeated one
/// is a serde error.
#[derive(Deserialize)]
struct PollParams<'a> {
    #[serde(default)]
    name: Option<String>,
    #[serde(borrow, default)]
    input: Option<&'a RawValue>,
    #[serde(borrow, default)]
    cursor: Option<&'a RawValue>,
    #[serde(rename = "maxEvents", borrow, default)]
    max_events: Option<&'a RawValue>,
    #[serde(rename = "maxAgeMs", borrow, default)]
    max_age_ms: Option<&'a RawValue>,
}

/// The input of `space.agent_events`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentEventsInput {
    topics: Vec<String>,
}

fn invalid(id: &str, text: &str) -> JsonRpcMessage {
    error_reply(Some(id), INVALID_PARAMS, &format!("Invalid params: {text}"))
}

impl McpServer {
    /// Answers `events/poll`: the events of one type after a cursor, one call to the server loop.
    pub(super) fn events_poll(
        &self,
        id: &str,
        params: Option<&RawValue>,
        api: &dyn PanelApi,
    ) -> JsonRpcMessage {
        let Some(params) = params.filter(|p| p.get().trim_start().starts_with('{')) else {
            return error_reply(Some(id), INVALID_PARAMS, NEEDS_NAME);
        };
        let params: PollParams<'_> = match serde_json::from_str(params.get()) {
            Ok(params) => params,
            Err(error) => {
                return invalid(id, clip(&error.to_string(), SERDE_TEXT_MAX));
            }
        };
        let Some(name) = params.name else {
            return invalid(id, "name is required");
        };
        let event_type = match event_type(id, &name, params.input) {
            Ok(event_type) => event_type,
            Err(reply) => return reply,
        };
        let cursor = match params.cursor {
            None => None,
            Some(raw) => match parse_cursor(raw) {
                Some(cursor) => Some(cursor),
                None => {
                    return invalid(id, "cursor must be null or a cursor this server returned");
                }
            },
        };
        let limits = self.events;
        let max_events = match params.max_events {
            None => limits.poll_events_default,
            Some(raw) => match serde_json::from_str::<usize>(raw.get()) {
                Ok(count) if (1..=limits.poll_events_max).contains(&count) => count,
                _ => {
                    return invalid(
                        id,
                        &format!(
                            "maxEvents must be an integer from 1 to {}",
                            limits.poll_events_max
                        ),
                    );
                }
            },
        };
        let max_age_ms = match params.max_age_ms {
            None => None,
            Some(raw) => match serde_json::from_str::<u64>(raw.get()) {
                Ok(age) if age <= MAX_AGE_MS_MAX => Some(age),
                _ => {
                    return invalid(
                        id,
                        &format!("maxAgeMs must be an integer from 0 to {MAX_AGE_MS_MAX}"),
                    );
                }
            },
        };
        let poll = match api.poll_events(cursor) {
            Ok(poll) => poll,
            Err(error) => {
                return error_reply(
                    Some(id),
                    INTERNAL_ERROR,
                    &format!("Internal error: {}", tool_error_code(&error)),
                );
            }
        };
        let own = match (&self.caller.terminal, self.caller.by) {
            (Some(terminal), CallerMatch::Terminal) => Some(terminal.clone()),
            _ => None,
        };
        let filter = EventFilter { event_type, own };
        let floor = max_age_ms.map(|age| poll.now_ms.saturating_sub(age));
        let head = poll.head;
        let overhead = Era::Modern
            .result(
                &poll_body(
                    &[],
                    &"0".repeat(CURSOR_WRITTEN_MAX_BYTES),
                    false,
                    false,
                    limits.next_poll_ms,
                ),
                Caching::Uncached,
            )
            .len();
        let mut truncated = false;
        let mut has_more = false;
        let mut position = head.seq;
        let mut occurrences: Vec<String> = Vec::new();
        let mut total = 0usize;
        if cursor.is_some() {
            if poll.missed {
                truncated = true;
                position = poll.events.first().map_or(head.seq, |e| e.seq - 1);
            } else if let Some(cursor) = cursor {
                position = cursor.seq;
            }
            for event in &poll.events {
                if !filter.admits(event, floor) {
                    position = event.seq;
                    continue;
                }
                let text = occurrence(&filter.event_type, head.epoch, event, None);
                if occurrences.len() == max_events
                    || overhead + total + text.len() + 1 >= limits.poll_result_max
                {
                    has_more = true;
                    break;
                }
                total += text.len() + 1;
                occurrences.push(text);
                position = event.seq;
            }
        }
        let next = cursor_text(EventCursor {
            epoch: head.epoch,
            seq: position,
        });
        let body = poll_body(
            &occurrences,
            &next,
            truncated,
            has_more,
            limits.next_poll_ms,
        );
        result_reply(Some(id), &Era::Modern.result(&body, Caching::Uncached))
    }
}

fn poll_body(
    occurrences: &[String],
    cursor: &str,
    truncated: bool,
    has_more: bool,
    next_poll_ms: u64,
) -> String {
    format!(
        r#"{{"events":[{}],"cursor":"{cursor}","truncated":{truncated},"hasMore":{has_more},"nextPollMs":{next_poll_ms}}}"#,
        occurrences.join(",")
    )
}

/// The event type a poll names, or the refusal: an unknown name, then a bad input.
fn event_type(id: &str, name: &str, input: Option<&RawValue>) -> Result<EventType, JsonRpcMessage> {
    if name == AGENT_EVENTS_TYPE {
        const BAD_INPUT: &str = "space.agent_events takes input {topics}: 1 to 16 agent/ patterns";
        let input: AgentEventsInput = input
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
            .ok_or_else(|| invalid(id, BAD_INPUT))?;
        return match check_agent_patterns(&input.topics) {
            Ok(()) => Ok(EventType::AgentEvents {
                patterns: input.topics,
            }),
            Err(AgentPatternRefusal::Pattern(PatternRefusal::Count)) => {
                Err(invalid(id, "input.topics holds 1 to 16 patterns"))
            }
            Err(AgentPatternRefusal::Pattern(PatternRefusal::Length)) => {
                Err(invalid(id, "each pattern is 1 to 128 bytes"))
            }
            Err(AgentPatternRefusal::Pattern(PatternRefusal::Grammar)) => Err(invalid(
                id,
                "a pattern is an exact topic, or a prefix ending in .* or /*, of a-z, 0-9, _, ., - and /, starting with a letter or digit",
            )),
            Err(AgentPatternRefusal::NotAgent) => {
                Err(invalid(id, "space.agent_events patterns start with agent/"))
            }
        };
    }
    let Some(event_type) = EventType::built_in(name) else {
        return Err(error_reply_with_data(
            Some(id),
            UNKNOWN_NAME,
            &format!("Unknown event: {}", clip(name, NAME_TEXT_MAX)),
            r#"{"kind":"event"}"#,
        ));
    };
    match input {
        Some(raw) if !raw.get().trim_start().starts_with('{') => {
            Err(invalid(id, "input must be an object or null"))
        }
        _ => Ok(event_type),
    }
}

/// A cursor as this server writes it: `<epoch>.<seq>`.
fn cursor_text(cursor: EventCursor) -> String {
    format!("{}.{}", cursor.epoch, cursor.seq)
}

/// A cursor this server wrote: a string of at most 64 bytes, two `u64`s in decimal without
/// leading zeros, with a dot between.
fn parse_cursor(raw: &RawValue) -> Option<EventCursor> {
    let text: String = serde_json::from_str(raw.get()).ok()?;
    if text.len() > CURSOR_MAX_BYTES {
        return None;
    }
    let (epoch, seq) = text.split_once('.')?;
    Some(EventCursor {
        epoch: decimal(epoch)?,
        seq: decimal(seq)?,
    })
}

fn decimal(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if canonical {
        text.parse().ok()
    } else {
        None
    }
}

/// One event as an occurrence. `subscription` is the raw id text of the event stream a
/// notification belongs to, `None` for a poll. The payload is the event's exact text.
fn occurrence(
    event_type: &EventType,
    epoch: u64,
    event: &BusEvent,
    subscription: Option<&str>,
) -> String {
    let event_id = format!("{epoch}:{}", event.seq);
    let timestamp = format_rfc3339_ms(event.time_ms);
    let subscription = subscription.map(|raw| format!(r#""{SUBSCRIPTION_META_KEY}":{raw}"#));
    match event_type {
        EventType::BuiltIn(topic) => {
            let combine = format!(
                r#""{EVENT_META_KEY}":{{"source":{},"provenance":"{}"}}"#,
                event.source_json(),
                event.provenance.word()
            );
            let meta = match subscription {
                Some(subscription) => format!("{subscription},{combine}"),
                None => combine,
            };
            format!(
                r#"{{"eventId":"{event_id}","name":{},"timestamp":"{timestamp}","data":{},"_meta":{{{meta}}}}}"#,
                quoted(topic),
                event.payload
            )
        }
        EventType::AgentEvents { .. } => {
            let meta = subscription
                .map(|subscription| format!(r#","_meta":{{{subscription}}}"#))
                .unwrap_or_default();
            format!(
                r#"{{"eventId":"{event_id}","name":"{AGENT_EVENTS_TYPE}","timestamp":"{timestamp}","data":{{"topic":{},"source":{},"payload":{}}}{meta}}}"#,
                quoted(&event.topic),
                event.source_json(),
                event.payload
            )
        }
    }
}
