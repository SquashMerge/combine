//! Tauri commands and the event for ending and removing a terminal, sending it a prompt, ending its
//! event subscription, acting on a tracker item and answering a question: the six requests, and the `terminal-actions` event that carries their answers, refusals and the end of the session.
//! Request IDs cross as `DecimalU64`.
//!
//! Space and terminal IDs cross unchanged, because the webview names them back to the daemon.
//! A refusal's text is trimmed.

use combine_protocol::{
    ActOnItem, AnswerQuestion, ClientMessage, EndSubscription, EndTerminal, ErrorCode, HostId,
    ItemAction, PromptOutcome, RemoveTerminal, RenameTerminal, RequestId, SendPrompt, TermId,
};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Runtime, State};

use crate::hosts::model::{DecimalU64, ExpectedSession};
use crate::hosts::outbound::RequestKind;
use crate::hosts::service::HostsService;
use crate::hosts::terminal_actions::TerminalActionReply;

/// The event the webview listens on for every answer to an end, remove or rename request, every
/// refusal and the disconnect.
pub const TERMINAL_ACTIONS_EVENT: &str = "terminal-actions";

/// What `terminal-actions` carries, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcTerminalActionEvent {
    Ended {
        host_id: String,
        request: DecimalU64,
        space: String,
        terminal: String,
    },
    Removed {
        host_id: String,
        request: DecimalU64,
        space: String,
        terminal: String,
    },
    Renamed {
        host_id: String,
        request: DecimalU64,
        space: String,
        terminal: String,
    },
    PromptSent {
        host_id: String,
        request: DecimalU64,
        outcome: PromptOutcome,
    },
    ImagePasted {
        host_id: String,
        request: DecimalU64,
        path: String,
    },
    SubscriptionEnded {
        host_id: String,
        request: DecimalU64,
        space: String,
        /// The terminal or the session the request named; the other is `null`.
        terminal: Option<String>,
        session: Option<String>,
        ended: bool,
    },
    ItemSet {
        host_id: String,
        request: DecimalU64,
        item: DecimalU64,
    },
    QuestionAnswered {
        host_id: String,
        request: DecimalU64,
    },
    Error {
        host_id: String,
        request: DecimalU64,
        code: ErrorCode,
        message: String,
    },
    Disconnected {
        host_id: String,
    },
}

pub fn reply_event(host_id: &HostId, reply: TerminalActionReply) -> IpcTerminalActionEvent {
    let host_id = host_id.0.clone();
    match reply {
        TerminalActionReply::Ended(ended) => IpcTerminalActionEvent::Ended {
            host_id,
            request: ended.request.into(),
            space: ended.space,
            terminal: ended.terminal.0,
        },
        TerminalActionReply::Removed(removed) => IpcTerminalActionEvent::Removed {
            host_id,
            request: removed.request.into(),
            space: removed.space,
            terminal: removed.terminal.0,
        },
        TerminalActionReply::Renamed(renamed) => IpcTerminalActionEvent::Renamed {
            host_id,
            request: renamed.request.into(),
            space: renamed.space,
            terminal: renamed.terminal.0,
        },
        TerminalActionReply::PromptSent(sent) => IpcTerminalActionEvent::PromptSent {
            host_id,
            request: sent.request.into(),
            outcome: sent.outcome,
        },
        TerminalActionReply::ImagePasted(pasted) => IpcTerminalActionEvent::ImagePasted {
            host_id,
            request: pasted.request.into(),
            path: pasted.path,
        },
        TerminalActionReply::SubscriptionEnded(ended) => {
            IpcTerminalActionEvent::SubscriptionEnded {
                host_id,
                request: ended.request.into(),
                space: ended.space,
                terminal: ended.terminal.map(|terminal| terminal.0),
                session: ended.session,
                ended: ended.ended,
            }
        }
        TerminalActionReply::ItemSet(set) => IpcTerminalActionEvent::ItemSet {
            host_id,
            request: set.request.into(),
            item: DecimalU64(set.item),
        },
        TerminalActionReply::QuestionAnswered(answered) => {
            IpcTerminalActionEvent::QuestionAnswered {
                host_id,
                request: answered.request.into(),
            }
        }
        TerminalActionReply::Error {
            request,
            code,
            message,
        } => IpcTerminalActionEvent::Error {
            host_id,
            request: request.into(),
            code,
            message,
        },
        TerminalActionReply::Disconnected => IpcTerminalActionEvent::Disconnected { host_id },
    }
}

pub(super) fn emit<R: Runtime>(handle: &AppHandle<R>, event: IpcTerminalActionEvent) {
    if let Err(err) = handle.emit(TERMINAL_ACTIONS_EVENT, event) {
        eprintln!("could not emit {TERMINAL_ACTIONS_EVENT}: {err}");
    }
}

fn end_message(space: String, terminal: String) -> impl FnOnce(RequestId) -> ClientMessage {
    move |request| {
        ClientMessage::EndTerminal(EndTerminal {
            request,
            space,
            terminal: TermId(terminal),
        })
    }
}

fn remove_message(space: String, terminal: String) -> impl FnOnce(RequestId) -> ClientMessage {
    move |request| {
        ClientMessage::RemoveTerminal(RemoveTerminal {
            request,
            space,
            terminal: TermId(terminal),
        })
    }
}

fn rename_message(
    space: String,
    terminal: String,
    name: String,
) -> impl FnOnce(RequestId) -> ClientMessage {
    move |request| {
        ClientMessage::RenameTerminal(RenameTerminal {
            request,
            space,
            terminal: TermId(terminal),
            name,
        })
    }
}

fn prompt_message(terminal: String, text: String) -> impl FnOnce(RequestId) -> ClientMessage {
    move |request| {
        ClientMessage::SendPrompt(SendPrompt {
            request,
            terminal: TermId(terminal),
            text,
        })
    }
}

fn end_subscription_message(
    space: String,
    terminal: Option<String>,
    session: Option<String>,
) -> impl FnOnce(RequestId) -> ClientMessage {
    move |request| {
        ClientMessage::EndSubscription(EndSubscription {
            request,
            space,
            terminal: terminal.map(TermId),
            session,
        })
    }
}

/// An action as the webview gives it: as the daemon takes it, but for the numbers of waits, requests
/// and presses, which are decimal strings there.
pub struct WebItemAction(ItemAction);

impl<'de> Deserialize<'de> for WebItemAction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut action = Value::deserialize(deserializer)?;
        for place in [
            "/wait",
            "/sent/request",
            "/sent/press",
            "/replaces/request",
            "/replaces/press",
        ] {
            if let Some(number) = action.pointer_mut(place) {
                let DecimalU64(id) =
                    serde_json::from_value(number.take()).map_err(D::Error::custom)?;
                *number = id.into();
            }
        }
        let action = serde_json::from_value(action).map_err(D::Error::custom)?;
        Ok(WebItemAction(action))
    }
}

fn item_message(
    item: DecimalU64,
    WebItemAction(action): WebItemAction,
) -> impl FnOnce(RequestId) -> ClientMessage {
    move |request| {
        ClientMessage::ActOnItem(ActOnItem {
            request,
            item: item.0,
            seen: None,
            name: None,
            action,
        })
    }
}

fn question_message(
    space: String,
    panel: String,
    (question, asking): (DecimalU64, u64),
    terminal: String,
    text: String,
) -> impl FnOnce(RequestId) -> ClientMessage {
    move |request| {
        ClientMessage::AnswerQuestion(AnswerQuestion {
            request,
            space,
            panel,
            question: question.0,
            asking,
            terminal: TermId(terminal),
            text,
        })
    }
}

fn act(
    service: &HostsService,
    host_id: String,
    expected: &ExpectedSession,
    build: impl FnOnce(RequestId) -> ClientMessage,
) -> Result<DecimalU64, String> {
    service
        .send_in_session(
            &HostId(host_id),
            expected,
            RequestKind::TerminalAction,
            build,
        )
        .map(Into::into)
        .map_err(|err| err.to_string())
}

/// Asks a host to end a running terminal's program. The answer arrives as a `terminal-actions`
/// event; the result is the request ID it carries. `expected` is the session whose live list
/// showed the terminal: once the host's connection or backend instance has changed, nothing is
/// sent, since the same terminal ID may name another program there.
#[tauri::command]
pub fn end_terminal(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    terminal: String,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    act(&service, host_id, &expected, end_message(space, terminal))
}

/// Asks a host to remove an exited terminal from its list, on the same terms as `end_terminal`.
#[tauri::command]
pub fn remove_terminal(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    terminal: String,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    act(
        &service,
        host_id,
        &expected,
        remove_message(space, terminal),
    )
}

/// Asks a host to give a terminal this name, or with an empty one to take its own away, on the same
/// terms as `end_terminal`.
#[tauri::command]
pub fn rename_terminal(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    terminal: String,
    name: String,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    act(
        &service,
        host_id,
        &expected,
        rename_message(space, terminal, name),
    )
}

/// Asks a host to type `text` into an agent's terminal as one prompt and submit it, on the same
/// terms as `end_terminal`. The answer arrives as a `terminal-actions` event: `prompt_sent` with
/// its outcome, or a refusal.
#[tauri::command]
pub fn send_prompt(
    service: State<'_, HostsService>,
    host_id: String,
    terminal: String,
    text: String,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    act(&service, host_id, &expected, prompt_message(terminal, text))
}

/// Asks a host to end the event subscription of a terminal, or of a session with no terminal, on
/// the same terms as `end_terminal`: the webview names one of the two. The answer arrives as a
/// `terminal-actions` event: `subscription_ended`, whose `ended` is false when there was no
/// subscription, or a refusal.
#[tauri::command]
pub fn end_subscription(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    terminal: Option<String>,
    session: Option<String>,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    act(
        &service,
        host_id,
        &expected,
        end_subscription_message(space, terminal, session),
    )
}

/// Asks a host to do one thing to an item of its Tracker, on the same terms as `end_terminal`:
/// item IDs aren't reused, but the terminal a Start names may be. The answer arrives as a
/// `terminal-actions` event: `item_set`, or a refusal.
#[tauri::command]
pub fn act_on_item(
    service: State<'_, HostsService>,
    host_id: String,
    item: DecimalU64,
    action: WebItemAction,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    act(&service, host_id, &expected, item_message(item, action))
}

/// Answers the question an agent asked about a panel, on the same terms as `end_terminal`.
/// `question` is the request that asks it, `asking` which of its questions, and `terminal`
/// its agent's as the user saw it. The answer arrives as a `terminal-actions` event:
/// `question_answered`, or a refusal.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn answer_question(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    question: DecimalU64,
    asking: u64,
    terminal: String,
    text: String,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    act(
        &service,
        host_id,
        &expected,
        question_message(space, panel, (question, asking), terminal, text),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::sync::Arc;

    use combine_protocol::{
        ImagePasted, ItemSet, PromptSent, QuestionAnswered, RequestId, SentPress,
        SubscriptionEnded, TerminalEnded, TerminalRemoved, TerminalRenamed, ThreadDelivery,
    };
    use serde_json::json;

    use super::*;
    use crate::hosts::outbound::{Outbound, Outgoing};
    use crate::hosts::service::SessionSendError;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn ipc_contract_names_match_fixture() {
        let contract = fixture("ipc-contract.json");
        assert_eq!(contract["terminalActionsEvent"], TERMINAL_ACTIONS_EVENT);
        assert_eq!(
            contract["commands"]["endTerminal"],
            stringify!(end_terminal)
        );
        assert_eq!(
            contract["commands"]["removeTerminal"],
            stringify!(remove_terminal)
        );
        assert_eq!(
            contract["commands"]["renameTerminal"],
            stringify!(rename_terminal)
        );
        assert_eq!(contract["commands"]["sendPrompt"], stringify!(send_prompt));
        assert_eq!(
            contract["commands"]["endSubscription"],
            stringify!(end_subscription)
        );
        assert_eq!(contract["commands"]["actOnItem"], stringify!(act_on_item));
        assert_eq!(
            contract["commands"]["answerQuestion"],
            stringify!(answer_question)
        );
    }

    #[test]
    fn terminal_actions_event_shapes_match_fixture() {
        let fixture = fixture("terminal-actions-event.json");
        let host = HostId("host-1".to_string());
        let events = [
            (
                "ended",
                reply_event(
                    &host,
                    TerminalActionReply::Ended(TerminalEnded {
                        request: RequestId(9_007_199_254_740_993),
                        space: "/work".to_string(),
                        terminal: TermId("hc:t12".to_string()),
                    }),
                ),
            ),
            (
                "removed",
                reply_event(
                    &host,
                    TerminalActionReply::Removed(TerminalRemoved {
                        request: RequestId(9_007_199_254_740_995),
                        space: "/work".to_string(),
                        terminal: TermId("hc:t12".to_string()),
                    }),
                ),
            ),
            (
                "renamed",
                reply_event(
                    &host,
                    TerminalActionReply::Renamed(TerminalRenamed {
                        request: RequestId(9_007_199_254_740_996),
                        space: "/work".to_string(),
                        terminal: TermId("hc:t12".to_string()),
                    }),
                ),
            ),
            (
                "prompt_sent",
                reply_event(
                    &host,
                    TerminalActionReply::PromptSent(PromptSent {
                        request: RequestId(9_007_199_254_740_997),
                        outcome: PromptOutcome::Sent,
                    }),
                ),
            ),
            (
                "image_pasted",
                reply_event(
                    &host,
                    TerminalActionReply::ImagePasted(ImagePasted {
                        request: RequestId(9_007_199_254_741_001),
                        path:
                            "/Users/me/.local/state/herdr-core/default/files/t7/combine-paste-1.png"
                                .to_string(),
                    }),
                ),
            ),
            (
                "subscription_ended",
                reply_event(
                    &host,
                    TerminalActionReply::SubscriptionEnded(SubscriptionEnded {
                        request: RequestId(9_007_199_254_740_999),
                        space: "/work".to_string(),
                        terminal: Some(TermId("hc:t12".to_string())),
                        session: None,
                        ended: true,
                    }),
                ),
            ),
            (
                "item_set",
                reply_event(
                    &host,
                    TerminalActionReply::ItemSet(ItemSet {
                        request: RequestId(9_007_199_254_741_003),
                        item: 9_007_199_254_740_993,
                    }),
                ),
            ),
            (
                "question_answered",
                reply_event(
                    &host,
                    TerminalActionReply::QuestionAnswered(QuestionAnswered {
                        request: RequestId(9_007_199_254_741_005),
                    }),
                ),
            ),
            (
                "error",
                reply_event(
                    &host,
                    TerminalActionReply::Error {
                        request: RequestId(u64::MAX),
                        code: ErrorCode::StillRunning,
                        message: "the terminal is still running; end it first".to_string(),
                    },
                ),
            ),
            (
                "disconnected",
                reply_event(&host, TerminalActionReply::Disconnected),
            ),
        ];
        for (name, event) in events {
            assert_eq!(
                serde_json::to_value(event).expect("json"),
                fixture[name],
                "{name}"
            );
        }
        let mut names: Vec<&String> = fixture.as_object().expect("object").keys().collect();
        names.sort();
        assert_eq!(
            names,
            [
                "disconnected",
                "ended",
                "error",
                "image_pasted",
                "item_set",
                "prompt_sent",
                "question_answered",
                "removed",
                "renamed",
                "subscription_ended"
            ]
        );
    }

    #[test]
    fn end_and_remove_build_their_requests() {
        let outbound = Arc::new(Outbound::default());
        let (tx, rx) = mpsc::channel();
        let host = HostId("h".to_string());
        let _registration = outbound.register(&host, tx);
        let ended = outbound
            .send(
                &host,
                RequestKind::TerminalAction,
                end_message("/work".to_string(), "hc:t1".to_string()),
            )
            .expect("sent");
        let removed = outbound
            .send(
                &host,
                RequestKind::TerminalAction,
                remove_message("/work".to_string(), "hc:t2".to_string()),
            )
            .expect("sent");
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::EndTerminal(EndTerminal {
                request: ended,
                space: "/work".to_string(),
                terminal: TermId("hc:t1".to_string()),
            })))
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::RemoveTerminal(
                RemoveTerminal {
                    request: removed,
                    space: "/work".to_string(),
                    terminal: TermId("hc:t2".to_string()),
                }
            )))
        );
    }

    #[test]
    fn rename_builds_its_request() {
        let named = rename_message(
            "/work".to_string(),
            "hc:t1".to_string(),
            "Build".to_string(),
        );
        assert_eq!(
            named(RequestId(7)),
            ClientMessage::RenameTerminal(RenameTerminal {
                request: RequestId(7),
                space: "/work".to_string(),
                terminal: TermId("hc:t1".to_string()),
                name: "Build".to_string(),
            })
        );
    }

    #[test]
    fn send_prompt_builds_its_request() {
        let outbound = Arc::new(Outbound::default());
        let (tx, rx) = mpsc::channel();
        let host = HostId("h".to_string());
        let _registration = outbound.register(&host, tx);
        let sent = outbound
            .send(
                &host,
                RequestKind::TerminalAction,
                prompt_message("hc:t1".to_string(), "line one\nline two".to_string()),
            )
            .expect("sent");
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::SendPrompt(SendPrompt {
                request: sent,
                terminal: TermId("hc:t1".to_string()),
                text: "line one\nline two".to_string(),
            })))
        );
    }

    #[test]
    fn end_subscription_builds_its_request() {
        let outbound = Arc::new(Outbound::default());
        let (tx, rx) = mpsc::channel();
        let host = HostId("h".to_string());
        let _registration = outbound.register(&host, tx);
        let sent = outbound
            .send(
                &host,
                RequestKind::TerminalAction,
                end_subscription_message("/work".to_string(), Some("hc:t1".to_string()), None),
            )
            .expect("sent");
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::EndSubscription(
                EndSubscription {
                    request: sent,
                    space: "/work".to_string(),
                    terminal: Some(TermId("hc:t1".to_string())),
                    session: None,
                }
            )))
        );
    }

    #[test]
    fn act_on_item_builds_its_request() {
        let build = |action: Value| {
            let action = serde_json::from_value(action).expect("an action");
            item_message(DecimalU64(41), action)(RequestId(7))
        };
        let expected = |action| {
            ClientMessage::ActOnItem(ActOnItem {
                request: RequestId(7),
                item: 41,
                seen: None,
                name: None,
                action,
            })
        };
        let shown = json!({ "request": "9007199254740993", "press": "9007199254740995", "delivery": "unsure" });
        let sent = SentPress {
            request: 9_007_199_254_740_993,
            press: 9_007_199_254_740_995,
            delivery: ThreadDelivery::Unsure,
        };
        assert_eq!(
            build(json!({ "type": "start", "terminal": "hc:t8", "app": "codex" })),
            expected(ItemAction::Start {
                terminal: TermId("hc:t8".to_string()),
                app: Some("codex".to_string()),
                postponed_until_ms: None,
            })
        );
        assert_eq!(
            build(json!({ "type": "start", "terminal": "hc:t8", "postponed_until_ms": 7 })),
            expected(ItemAction::Start {
                terminal: TermId("hc:t8".to_string()),
                app: None,
                postponed_until_ms: Some(7),
            })
        );
        assert_eq!(
            build(json!({ "type": "drop_start", "sent": shown })),
            expected(ItemAction::DropStart { sent: sent.clone() })
        );
        assert_eq!(
            build(json!({ "type": "start_again", "terminal": "hc:t8", "sent": shown })),
            expected(ItemAction::StartAgain {
                terminal: TermId("hc:t8".to_string()),
                sent: sent.clone(),
                postponed_until_ms: None,
            })
        );
        assert_eq!(build(json!({ "type": "done" })), expected(ItemAction::Done));
        assert_eq!(
            build(json!({ "type": "reopen" })),
            expected(ItemAction::Reopen)
        );
        assert_eq!(
            build(json!({ "type": "postpone", "until_ms": 7 })),
            expected(ItemAction::Postpone { until_ms: 7 })
        );
        assert_eq!(
            build(json!({ "type": "bring_back" })),
            expected(ItemAction::BringBack)
        );
        let answer = json!({ "type": "answer", "terminal": "hc:t8", "wait": "9007199254740993", "text": "Five.\nThen stop.", "replaces": shown, "postponed_until_ms": 7 });
        assert_eq!(
            build(answer),
            expected(ItemAction::Answer {
                terminal: TermId("hc:t8".to_string()),
                wait: 9_007_199_254_740_993,
                text: "Five.\nThen stop.".to_string(),
                replaces: Some(sent.clone()),
                postponed_until_ms: Some(7),
            })
        );
        assert_eq!(
            build(
                json!({ "type": "send_answer_again", "terminal": "hc:t8", "sent": shown, "postponed_until_ms": 7 })
            ),
            expected(ItemAction::SendAnswerAgain {
                terminal: TermId("hc:t8".to_string()),
                sent: sent.clone(),
                postponed_until_ms: Some(7),
            })
        );
        assert_eq!(
            build(json!({ "type": "drop_answer", "sent": shown })),
            expected(ItemAction::DropAnswer { sent })
        );
        for number in [
            json!({ "type": "answer", "terminal": "hc:t8", "wait": 43, "text": "Five" }),
            json!({ "type": "drop_answer", "sent": { "request": 43, "press": 43, "delivery": "sent" } }),
        ] {
            assert!(serde_json::from_value::<WebItemAction>(number).is_err());
        }
    }

    #[test]
    fn answer_question_builds_its_request() {
        let build = question_message(
            "/work".into(),
            "plan".into(),
            (DecimalU64(42), 3),
            "hc:t8".into(),
            "Five".into(),
        );
        assert_eq!(
            build(RequestId(7)),
            ClientMessage::AnswerQuestion(AnswerQuestion {
                request: RequestId(7),
                space: "/work".to_string(),
                panel: "plan".to_string(),
                question: 42,
                asking: 3,
                terminal: TermId("hc:t8".to_string()),
                text: "Five".to_string(),
            })
        );
    }

    /// The commands invoked through Tauri's mock runtime with the arguments the webview sends
    /// (`terminal-action-args.json`, which the web's own test holds the webview to). With no host
    /// connected, each gets Combine's own refusal; a renamed or mis-cased argument would get
    /// Tauri's "missing required key" or "invalid args" instead.
    mod arguments {
        use std::path::PathBuf;

        use combine_protocol::{LayoutSnapshot, RequestId};
        use tauri::ipc::{CallbackFn, InvokeBody};
        use tauri::test::{
            get_ipc_response, mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY,
        };
        use tauri::webview::InvokeRequest;
        use tauri::{Manager, WebviewWindow, WebviewWindowBuilder};

        use super::*;
        use crate::commands::terminals::TauriTerminalSink;
        use crate::hosts::model::HostsSnapshot;
        use crate::hosts::service::{ServiceDeps, SnapshotSink};
        use crate::hosts::session::LayoutSink;
        use crate::hosts::spawn::{SpawnReply, SpawnSink};

        struct Ignore;

        impl LayoutSink for Ignore {
            fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
            fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
            fn layout_disconnected(&self, _: &HostId) {}
        }

        impl SpawnSink for Ignore {
            fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
        }

        impl SnapshotSink for Ignore {
            fn publish(&self, _: &HostsSnapshot) {}
        }

        /// A data directory with no `hosts.json`, so no host is ever connected.
        struct EmptyDataDir(PathBuf);

        impl EmptyDataDir {
            fn new() -> EmptyDataDir {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("time")
                    .as_nanos();
                let dir = std::env::temp_dir().join(format!(
                    "combine-terminal-action-args-{}-{nanos}",
                    std::process::id()
                ));
                std::fs::create_dir_all(&dir).expect("a scratch data directory");
                EmptyDataDir(dir)
            }
        }

        impl Drop for EmptyDataDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn window(data: &EmptyDataDir) -> WebviewWindow<MockRuntime> {
            let service = HostsService::start(
                &data.0,
                ServiceDeps::system(
                    Arc::new(Ignore),
                    Arc::new(Ignore),
                    Arc::new(TauriTerminalSink::default()),
                ),
                Arc::new(Ignore),
            );
            let app = mock_builder()
                .invoke_handler(tauri::generate_handler![
                    act_on_item,
                    answer_question,
                    end_subscription,
                    end_terminal,
                    remove_terminal,
                    rename_terminal,
                    send_prompt
                ])
                .build(mock_context(noop_assets()))
                .expect("a mock app");
            app.manage(service);
            WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .expect("a mock window")
        }

        fn invoke(
            window: &WebviewWindow<MockRuntime>,
            command: &str,
            args: &Value,
        ) -> Result<Value, Value> {
            let request = InvokeRequest {
                cmd: command.to_string(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: "tauri://localhost".parse().expect("a URL"),
                body: InvokeBody::Json(args.clone()),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            };
            get_ipc_response(window, request).map(|body| body.deserialize::<Value>().expect("json"))
        }

        #[test]
        fn each_command_takes_the_arguments_the_webview_sends() {
            let data = EmptyDataDir::new();
            let window = window(&data);
            let fixture = fixture("terminal-action-args.json");
            let commands = fixture["commands"].as_object().expect("commands");
            let mut names: Vec<&String> = commands.keys().collect();
            names.sort();
            assert_eq!(
                names,
                [
                    "act_on_item",
                    "answer_question",
                    "end_subscription",
                    "end_terminal",
                    "remove_terminal",
                    "rename_terminal",
                    "send_prompt"
                ]
            );
            let refused = json!(SessionSendError::SessionChanged.to_string());
            for (command, spec) in commands {
                assert_eq!(
                    invoke(&window, command, &spec["args"]),
                    Err(refused.clone()),
                    "{command}"
                );
                let mut wrong = spec["args"].clone();
                wrong["expected"] = json!({ "connectionNumber": 5, "instance": null });
                let error = invoke(&window, command, &wrong).expect_err(command);
                assert!(
                    error
                        .as_str()
                        .unwrap_or_default()
                        .starts_with(&format!("invalid args `expected` for command `{command}`")),
                    "{command}: {error}"
                );
            }
        }
    }
}
