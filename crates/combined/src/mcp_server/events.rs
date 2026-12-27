//! The events extension, `io.modelcontextprotocol/events`: `events/list`, `events/poll`,
//! `events/stream`, and the refusal of the webhook methods. Combine delivers events by poll and push, so
//! `events/subscribe` and `events/unsubscribe` are always unsupported.
//!
//! Event payloads are spliced into the reply as their exact text, never parsed into a tree. A
//! payload is untrusted data from another program.

use std::collections::HashSet;
use std::fmt;

use combine_protocol::{JsonRpcMessage, TermId};
use serde::de::{self, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::api::PanelApi;
use super::era::{Caching, Era};
use super::jsonrpc::{
    clip, error_reply, error_reply_with_data, quoted, result_reply, salvage_id, seal,
    DELIVERY_MODE_ACTIVE, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, LIMIT_EXCEEDED,
    NAME_TEXT_MAX, SERDE_TEXT_MAX, UNKNOWN_NAME, UNSUPPORTED_FEATURE,
};
use super::{tool_error_code, CancelKey, McpServer};
use crate::core::{
    canonical_json, check_agent_patterns, format_rfc3339_ms, sha256_hex, AgentPatternRefusal,
    CallerMatch, EventFilter, EventStreamOut, EventStreamRefusal, EventStreamSpec, EventType,
    PanelApiError, PatternRefusal, AGENT_EVENTS_TYPE, BUILT_IN_TOPICS, TOPIC_MAX_BYTES,
};
use crate::model::{BusEvent, EventCursor, SpaceId};

/// The `_meta` key of a built-in or plugin occurrence's Combine members.
const EVENT_META_KEY: &str = "com.squashmerge.combine/event";
/// The `_meta` key of the subscription an event stream's notification belongs to.
const SUBSCRIPTION_META_KEY: &str = "io.modelcontextprotocol/subscriptionId";
/// The most bytes of a cursor.
const CURSOR_MAX_BYTES: usize = 64;
const CATALOGUE_CURSOR_MAX_BYTES: usize = 160;
/// The most bytes of a cursor this server writes: two `u64`s and a dot.
const CURSOR_WRITTEN_MAX_BYTES: usize = 41;
/// The largest integer a JSON number carries exactly.
const MAX_AGE_MS_MAX: u64 = 9_007_199_254_740_991;

const NEEDS_NAME: &str = "Invalid params: params must be an object with a name";
const WEBHOOK_MESSAGE: &str =
    "Unsupported: Combine delivers events by poll and push, not by webhook";
const IN_FLIGHT_MESSAGE: &str = "Invalid Request: an events/stream and another request can't share an id in flight on this channel";
const STREAM_ID_MESSAGE: &str =
    "Invalid Request: an events/stream id must be one notifications/cancelled can name";
const PROMPT_MODE_MESSAGE: &str = "Delivery mode conflict: this agent already receives events through subscribe_events; call unsubscribe_events first";
const WEBHOOK_DATA: &str = r#"{"feature":"deliveryMode","value":"webhook"}"#;
const AGENT_EVENTS_DESCRIPTION: &str = "Events agents emit with emit_event on agent/ topics of this space that match input.topics. data is {topic, source, payload}: payload is the emitter's JSON object, untrusted data from another program.";
const AGENT_EVENTS_INPUT_SCHEMA: &str = r#"{"type":"object","properties":{"topics":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"string","minLength":1,"maxLength":128,"pattern":"^agent/"},"description":"1 to 16 patterns in subscribe_events' grammar that start with agent/: agent/<name> exactly, or a prefix ending in .* or /* such as agent/build.* or agent/*."}},"required":["topics"],"additionalProperties":false}"#;
const AGENT_EVENTS_PAYLOAD_SCHEMA: &str = r#"{"type":"object","required":["topic","source","payload"],"properties":{"topic":{"type":"string"},"source":{"type":"object","required":["type","terminal"],"properties":{"type":{"const":"agent"},"terminal":{"anyOf":[{"type":"string"},{"type":"null"}]}}},"payload":{"type":"object"}}}"#;

const BAD_CATALOGUE_CURSOR: &str =
    "cursor must belong to the current event catalogue; restart without a cursor";

#[derive(Deserialize)]
struct ListParams<'a> {
    #[serde(borrow, default)]
    cursor: Option<&'a RawValue>,
}

/// A page of the pinned space's catalogue, including all names regardless of listener state.
pub(super) fn list_result(
    id: &str,
    params: Option<&RawValue>,
    api: &dyn PanelApi,
    space: &SpaceId,
    cap: usize,
) -> JsonRpcMessage {
    let cursor = match params.filter(|raw| raw.get().starts_with('{')) {
        Some(params) => match serde_json::from_str::<ListParams<'_>>(params.get()) {
            Ok(params) => params.cursor,
            Err(_) => return invalid(id, BAD_CATALOGUE_CURSOR),
        },
        None => None,
    };
    let catalogue = match api.event_catalogue() {
        Ok(catalogue) => catalogue,
        Err(error) => return api_error(id, &error),
    };
    let prefix = format!(
        "e4.{}.{}.",
        sha256_hex(&space.0),
        catalogue
            .digest
            .map_or_else(|| sha256_hex("[]"), |digest| digest.to_hex())
    );
    let count = BUILT_IN_TOPICS.len() + catalogue.declarations.len() + 1;
    let start = if let Some(raw) = cursor {
        let index = serde_json::from_str::<String>(raw.get())
            .ok()
            .filter(|text| text.len() <= CATALOGUE_CURSOR_MAX_BYTES)
            .and_then(|text| decimal(text.strip_prefix(&prefix)?))
            .and_then(|index| usize::try_from(index).ok())
            .filter(|index| (1..count).contains(index));
        match index {
            Some(index) => index,
            None => return invalid(id, BAD_CATALOGUE_CURSOR),
        }
    } else {
        0
    };
    let agent = format!(
        r#"{{"name":{},"description":{},"delivery":["poll","push"],"inputSchema":{AGENT_EVENTS_INPUT_SCHEMA},"payloadSchema":{AGENT_EVENTS_PAYLOAD_SCHEMA}}}"#,
        quoted(AGENT_EVENTS_TYPE),
        quoted(AGENT_EVENTS_DESCRIPTION)
    );
    fn entry(name: &str, description: &str, schema: &str) -> String {
        format!(
            r#"{{"name":{},"description":{},"delivery":["poll","push"],"inputSchema":{{"type":"object","properties":{{}}}},"payloadSchema":{schema}}}"#,
            quoted(name),
            quoted(description),
        )
    }
    let rows = BUILT_IN_TOPICS
        .iter()
        .map(|topic| entry(topic.topic, topic.description, topic.schema))
        .chain(catalogue.declarations.values().map(|decl| {
            entry(
                &decl.topic,
                &decl.description,
                &canonical_json(decl.schema.json()),
            )
        }))
        .chain(std::iter::once(agent));
    let encode = |events: &str, next| {
        let cursor = if next == count {
            String::new()
        } else {
            format!(r#","nextCursor":"{prefix}{next}""#)
        };
        Era::Modern.result(
            &format!(r#"{{"events":[{events}]{cursor}}}"#),
            Caching::Uncached,
        )
    };
    let mut events = String::new();
    let mut next = start;
    for (index, row) in rows.enumerate().skip(start) {
        let comma = usize::from(!events.is_empty());
        if encode("", index + 1).len() + events.len() + comma + row.len() >= cap {
            break;
        }
        if comma != 0 {
            events.push(',');
        }
        events.push_str(&row);
        next = index + 1;
    }
    if next == start {
        return error_reply(
            Some(id),
            INTERNAL_ERROR,
            "Internal error: event type cannot fit in the catalogue page",
        );
    }
    result_reply(Some(id), &encode(&events, next))
}

/// A bare notification, built only when the loop can include it in a writer batch.
pub fn list_changed_notification() -> JsonRpcMessage {
    JsonRpcMessage::new(
        r#"{"jsonrpc":"2.0","method":"notifications/events/list_changed"}"#.to_owned(),
    )
    .expect("fixed JSON-RPC notification")
}

/// The refusal of `events/subscribe` and `events/unsubscribe`.
pub(super) fn webhook_refusal(id: &str) -> JsonRpcMessage {
    error_reply_with_data(Some(id), UNSUPPORTED_FEATURE, WEBHOOK_MESSAGE, WEBHOOK_DATA)
}

/// The members of `events/poll`'s params. Members it doesn't name are ignored; a repeated
/// member, named or not, is refused first by [`DistinctMembers`].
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

/// The members of `events/stream`'s params, read as `PollParams` is.
#[derive(Deserialize)]
struct StreamParams<'a> {
    #[serde(default)]
    name: Option<String>,
    #[serde(borrow, default)]
    input: Option<&'a RawValue>,
    #[serde(borrow, default)]
    cursor: Option<&'a RawValue>,
    #[serde(rename = "maxAgeMs", borrow, default)]
    max_age_ms: Option<&'a RawValue>,
    #[serde(rename = "heartbeatMs", borrow, default)]
    heartbeat_ms: Option<&'a RawValue>,
}

/// The input of `space.agent_events`: an object, never serde's positional form of the struct.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentEventsInput {
    topics: Vec<String>,
}

/// A JSON object whose members are each named once. The derived params structs refuse a
/// repeated member they name, but skip unknown members however often they come, so this read
/// comes first. Values are skipped, never kept.
struct DistinctMembers;

impl<'de> Deserialize<'de> for DistinctMembers {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<DistinctMembers, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = DistinctMembers;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<DistinctMembers, A::Error> {
                let mut seen = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if seen.contains(&key) {
                        return Err(de::Error::custom(format_args!(
                            "duplicate field `{}`",
                            clip(&key, NAME_TEXT_MAX)
                        )));
                    }
                    map.next_value::<IgnoredAny>()?;
                    seen.insert(key);
                }
                Ok(DistinctMembers)
            }
        }
        deserializer.deserialize_map(Members)
    }
}

/// Reads a request's params: an object, each member named once, then its members. The
/// refusal is `-32602`.
fn read_params<'a, T: Deserialize<'a>>(
    id: &str,
    params: Option<&'a RawValue>,
) -> Result<T, JsonRpcMessage> {
    let Some(params) = params.filter(|p| p.get().trim_start().starts_with('{')) else {
        return Err(error_reply(Some(id), INVALID_PARAMS, NEEDS_NAME));
    };
    serde_json::from_str::<DistinctMembers>(params.get())
        .and_then(|_| serde_json::from_str(params.get()))
        .map_err(|error| invalid(id, clip(&error.to_string(), SERDE_TEXT_MAX)))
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
        let params: PollParams<'_> = match read_params(id, params) {
            Ok(params) => params,
            Err(reply) => return reply,
        };
        let Some(name) = params.name.as_deref() else {
            return invalid(id, "name is required");
        };
        let limits = self.events;
        let parsed = (|| {
            let event_type = event_type(id, name, params.input)?;
            let cursor = cursor_param(id, params.cursor)?;
            let max_events = match params.max_events {
                None => limits.poll_events_default,
                Some(raw) => match serde_json::from_str::<usize>(raw.get()) {
                    Ok(count) if (1..=limits.poll_events_max).contains(&count) => count,
                    _ => {
                        return Err(invalid(
                            id,
                            &format!(
                                "maxEvents must be an integer from 1 to {}",
                                limits.poll_events_max
                            ),
                        ))
                    }
                },
            };
            Ok((
                event_type,
                cursor,
                max_events,
                max_age_param(id, params.max_age_ms)?,
            ))
        })();
        let (event_type, cursor, max_events, max_age_ms) = match parsed {
            Ok(parsed) => parsed,
            Err(reply) => return read_refusal(api, id, name, reply),
        };
        let poll = match api.poll_events(&event_type, cursor) {
            Ok(Some(poll)) => poll,
            Ok(None) => return unknown_event(id, name),
            Err(error) => return api_error(id, &error),
        };
        let filter = EventFilter {
            event_type,
            own: self.own_terminal(),
        };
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
                if !filter.admits(event, floor, poll.schema_digest) {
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

impl McpServer {
    /// Opens `events/stream`: hands the stream to the server loop, which sends its notifications
    /// from then on. `None` once it is open, and when the request was cancelled before it opened;
    /// otherwise the refusal.
    pub(super) fn events_stream(
        &self,
        id: &str,
        raw_id: &RawValue,
        params: Option<&RawValue>,
        api: &dyn PanelApi,
    ) -> Option<JsonRpcMessage> {
        let params: StreamParams<'_> = match read_params(id, params) {
            Ok(params) => params,
            Err(reply) => return Some(reply),
        };
        let Some(name) = params.name.as_deref() else {
            return Some(invalid(id, "name is required"));
        };
        let limits = self.events;
        let parsed = (|| {
            let event_type = event_type(id, name, params.input)?;
            let after = cursor_param(id, params.cursor)?;
            let max_age_ms = max_age_param(id, params.max_age_ms)?;
            let heartbeat_ms = match params.heartbeat_ms {
                None => limits.heartbeat_default_ms,
                Some(raw) => match serde_json::from_str::<u64>(raw.get()) {
                    Ok(ms) => ms.clamp(limits.heartbeat_min_ms, limits.heartbeat_max_ms),
                    Err(_) => {
                        return Err(invalid(id, "heartbeatMs must be a non-negative integer"))
                    }
                },
            };
            let key = CancelKey::of(raw_id)
                .ok_or_else(|| error_reply(Some(id), INVALID_REQUEST, STREAM_ID_MESSAGE))?;
            Ok((
                key,
                EventStreamSpec {
                    filter: EventFilter {
                        event_type,
                        own: self.own_terminal(),
                    },
                    after,
                    max_age_ms,
                    heartbeat_ms,
                },
            ))
        })();
        let (key, spec) = match parsed {
            Ok(parsed) => parsed,
            Err(reply) => return Some(read_refusal(api, id, name, reply)),
        };
        match api.open_event_stream(key, id, spec) {
            Ok(Ok(_)) | Ok(Err(EventStreamRefusal::Cancelled)) => None,
            Ok(Err(EventStreamRefusal::UnknownTopic)) => Some(unknown_event(id, name)),
            Ok(Err(EventStreamRefusal::Limit { max })) => Some(error_reply_with_data(
                Some(id),
                LIMIT_EXCEEDED,
                &format!("Too many event streams: a channel holds at most {max}"),
                &format!(r#"{{"limit":"subscriptions","max":{max}}}"#),
            )),
            Ok(Err(EventStreamRefusal::PromptActive)) => Some(error_reply_with_data(
                Some(id),
                DELIVERY_MODE_ACTIVE,
                PROMPT_MODE_MESSAGE,
                r#"{"mode":"prompt"}"#,
            )),
            Err(error) => Some(api_error(id, &error)),
        }
    }

    /// The caller's terminal when it was matched by it, whose own events a read skips.
    fn own_terminal(&self) -> Option<TermId> {
        match (&self.caller.terminal, self.caller.by) {
            (Some(terminal), CallerMatch::Terminal) => Some(terminal.clone()),
            _ => None,
        }
    }
}

pub(super) fn api_error(id: &str, error: &PanelApiError) -> JsonRpcMessage {
    error_reply(
        Some(id),
        INTERNAL_ERROR,
        &format!("Internal error: {}", tool_error_code(error)),
    )
}

/// The cursor of a read's params, `None` when absent or `null`.
fn cursor_param(id: &str, raw: Option<&RawValue>) -> Result<Option<EventCursor>, JsonRpcMessage> {
    match raw {
        None => Ok(None),
        Some(raw) => match parse_cursor(raw) {
            Some(cursor) => Ok(Some(cursor)),
            None => Err(invalid(
                id,
                "cursor must be null or a cursor this server returned",
            )),
        },
    }
}

/// The `maxAgeMs` of a read's params, `None` when absent or `null`.
fn max_age_param(id: &str, raw: Option<&RawValue>) -> Result<Option<u64>, JsonRpcMessage> {
    match raw {
        None => Ok(None),
        Some(raw) => match serde_json::from_str::<u64>(raw.get()) {
            Ok(age) if age <= MAX_AGE_MS_MAX => Ok(Some(age)),
            _ => Err(invalid(
                id,
                &format!("maxAgeMs must be an integer from 0 to {MAX_AGE_MS_MAX}"),
            )),
        },
    }
}

/// The notification an event stream owes, tagged with the raw text of the stream's request id.
/// `None` when it wouldn't fit one frame, so it is dropped.
pub fn stream_notification(id_text: &str, out: &EventStreamOut<'_>) -> Option<JsonRpcMessage> {
    let meta = format!(r#""{SUBSCRIPTION_META_KEY}":{id_text}"#);
    let text = match out {
        EventStreamOut::Active {
            cursor,
            truncated,
            heartbeat_ms,
        } => format!(
            r#"{{"jsonrpc":"2.0","method":"notifications/events/active","params":{{"cursor":"{}","truncated":{truncated},"heartbeatMs":{heartbeat_ms},"_meta":{{{meta}}}}}}}"#,
            cursor_text(*cursor)
        ),
        EventStreamOut::Event {
            event_type,
            epoch,
            event,
        } => {
            format!(
                r#"{{"jsonrpc":"2.0","method":"notifications/events/event","params":{}}}"#,
                occurrence(event_type, *epoch, event, Some(id_text))
            )
        }
        EventStreamOut::Heartbeat { cursor } => format!(
            r#"{{"jsonrpc":"2.0","method":"notifications/events/heartbeat","params":{{"cursor":"{}","_meta":{{{meta}}}}}}}"#,
            cursor_text(*cursor)
        ),
    };
    seal(text)
}

/// The reply to a request that shares its id, in flight on the channel, with an `events/stream`.
pub fn id_in_flight_reply(message: &JsonRpcMessage) -> JsonRpcMessage {
    error_reply(
        salvage_id(message.as_str()),
        INVALID_REQUEST,
        IN_FLIGHT_MESSAGE,
    )
}

/// The audit line of an `events/stream` that opened or ended. It holds no payload and no cursor.
pub fn event_stream_audit(
    space: &SpaceId,
    terminal: Option<&TermId>,
    name: &str,
    opened: bool,
) -> String {
    let terminal =
        terminal.map_or_else(|| "null".to_owned(), |terminal| format!("{:?}", terminal.0));
    let result = if opened { "opened" } else { "ended" };
    format!(
        "mcp events/stream space={:?} terminal={terminal} name={name:?} result={result}",
        space.0
    )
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
            .filter(|raw| raw.get().trim_start().starts_with('{'))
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
    let event_type = if plugin_candidate(name) {
        EventType::Plugin(name.to_owned())
    } else {
        EventType::built_in(name).ok_or_else(|| unknown_event(id, name))?
    };
    match input {
        Some(raw) if !raw.get().trim_start().starts_with('{') => {
            Err(invalid(id, "input must be an object or null"))
        }
        _ => Ok(event_type),
    }
}

fn unknown_event(id: &str, name: &str) -> JsonRpcMessage {
    error_reply_with_data(
        Some(id),
        UNKNOWN_NAME,
        &format!("Unknown event: {}", clip(name, NAME_TEXT_MAX)),
        r#"{"kind":"event"}"#,
    )
}

/// An absent plugin name takes precedence over invalid input/cursor without opening a bus.
/// Valid requests instead resolve the name on the same turn as the read or stream open.
fn read_refusal(api: &dyn PanelApi, id: &str, name: &str, reply: JsonRpcMessage) -> JsonRpcMessage {
    if !plugin_candidate(name) {
        return reply;
    }
    match api.plugin_event_known(name) {
        Ok(false) => unknown_event(id, name),
        Ok(true) => reply,
        Err(error) => api_error(id, &error),
    }
}

fn plugin_candidate(name: &str) -> bool {
    name.len() <= TOPIC_MAX_BYTES && name.starts_with("plugin/")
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
        EventType::BuiltIn(_) | EventType::Plugin(_) => {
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
                quoted(event_type.name()),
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

#[cfg(test)]
mod tests {
    use super::{occurrence, poll_body, stream_notification};
    use crate::core::{AppendTime, EventBus, EventLimits, EventStreamOut, EventType, TriggerEvent};
    use crate::model::{Millis, RefreshedEvent, RefreshedTopic, SpaceId};
    use combine_protocol::HostId;

    #[test]
    fn s2_refreshed_poll_and_stream_keep_occurrence_shape() {
        let space = SpaceId("/work/app".to_owned());
        let mut bus = EventBus::new(HostId("host".to_owned()), EventLimits::default());
        let at = AppendTime {
            now: Millis(0),
            time_ms: 1_700_000_000_123,
        };
        let input = || RefreshedEvent {
            topic: RefreshedTopic::Issue,
            panel: "list",
            count: 0,
            as_of: "2023-11-14T22:13:20.123Z",
            refs: &[],
            titles: &[],
        };
        let root = bus
            .prepare_refreshed(&space, input(), at, None, || Some(41))
            .unwrap()
            .commit();
        let parent = TriggerEvent::of(root.epoch, bus.event(&space, root.seq).unwrap());
        let child = bus
            .prepare_refreshed(&space, input(), at, Some(&parent), || None)
            .unwrap()
            .commit();
        let event = bus.event(&space, child.seq).unwrap();
        assert!(event.cause.is_some());

        let kind = EventType::built_in(&event.topic).unwrap();
        let prefix = r#"{"eventId":"41:2","name":"issue.refreshed","timestamp":"2023-11-14T22:13:20.123Z","data":{"panel":"list","count":0,"as_of":"2023-11-14T22:13:20.123Z","refs":[],"truncated":false},"_meta":{"#;
        let combine = r#""com.squashmerge.combine/event":{"source":{"type":"daemon"},"provenance":"automatic"}"#;
        let polled = occurrence(&kind, child.epoch, event, None);
        let poll = poll_body(&[polled], "41.2", false, false, 2_000);
        assert_eq!(
            poll,
            format!(
                r#"{{"events":[{prefix}{combine}}}}}],"cursor":"41.2","truncated":false,"hasMore":false,"nextPollMs":2000}}"#
            )
        );
        let notification = stream_notification(
            r#""stream""#,
            &EventStreamOut::Event {
                event_type: &kind,
                epoch: child.epoch,
                event,
            },
        )
        .unwrap();
        assert_eq!(
            notification.as_str(),
            format!(
                r#"{{"jsonrpc":"2.0","method":"notifications/events/event","params":{prefix}"io.modelcontextprotocol/subscriptionId":"stream",{combine}}}}}}}"#
            )
        );
    }
}
