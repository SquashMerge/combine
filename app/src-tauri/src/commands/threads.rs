//! Tauri commands for a panel's request thread (#378), and the thread as it crosses in a
//! `panels-changed` event. Request IDs cross as `DecimalU64`; times are milliseconds since the
//! epoch and cross as numbers.
//!
//! What the user and the agent wrote crosses unchanged, line breaks included, because the
//! webview draws it as plain text. The agent's program name is trimmed.

use combine_protocol::{
    Anchor, DraftPlace, DraftSend, HostId, PanelThread, PanelThreadDone, PanelThreadPush, TermId,
    ThreadAction, ThreadAgent, ThreadDelivery, ThreadDraft, ThreadHold, ThreadMessage,
    ThreadOrigin, ThreadPhase, ThreadReplyKind, ThreadRequest,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use super::panels::IpcPanelsEvent;
use crate::hosts::model::{DecimalU64, ExpectedSession};
use crate::hosts::service::HostsService;
use crate::hosts::text::{display_text, is_blank};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelThread {
    pub agent: Option<IpcThreadAgent>,
    pub hold: Option<ThreadHold>,
    pub other_app: Option<String>,
    pub requests: Vec<IpcThreadRequest>,
    pub drafts: Vec<IpcThreadDraft>,
}

/// An anchor crosses as the protocol has it, whatever it is on: every field is one word, and its line
/// numbers are far below 2^53.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcThreadDraft {
    pub id: DecimalU64,
    pub text: String,
    pub anchor: Anchor,
    pub created_ms: u64,
    pub updated_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcThreadAgent {
    pub terminal: TermId,
    pub app: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcThreadRequest {
    pub id: DecimalU64,
    pub origin: ThreadOrigin,
    pub reached: bool,
    pub phase: ThreadPhase,
    pub progress: Option<String>,
    pub messages: Vec<IpcThreadMessage>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub anchor: Option<Anchor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "from",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcThreadMessage {
    User {
        text: String,
        at_ms: u64,
        queued_ms: u64,
        delivery: ThreadDelivery,
    },
    Agent {
        text: String,
        at_ms: u64,
        kind: ThreadReplyKind,
        by: Option<IpcThreadAgent>,
    },
}

/// A terminal that reports no program leaves the name empty: the webview has words of its own.
fn program(app: &str) -> String {
    if is_blank(app) {
        String::new()
    } else {
        display_text(app)
    }
}

impl From<ThreadAgent> for IpcThreadAgent {
    fn from(agent: ThreadAgent) -> Self {
        IpcThreadAgent {
            terminal: agent.terminal,
            app: program(&agent.app),
        }
    }
}

impl From<ThreadMessage> for IpcThreadMessage {
    fn from(message: ThreadMessage) -> Self {
        match message {
            ThreadMessage::User {
                text,
                at_ms,
                queued_ms,
                delivery,
            } => IpcThreadMessage::User {
                text,
                at_ms,
                queued_ms,
                delivery,
            },
            ThreadMessage::Agent {
                text,
                at_ms,
                kind,
                by,
            } => IpcThreadMessage::Agent {
                text,
                at_ms,
                kind,
                by: by.map(Into::into),
            },
        }
    }
}

impl From<ThreadRequest> for IpcThreadRequest {
    fn from(request: ThreadRequest) -> Self {
        IpcThreadRequest {
            id: DecimalU64(request.id),
            origin: request.origin,
            reached: request.reached,
            phase: request.phase,
            progress: request.progress,
            messages: request.messages.into_iter().map(Into::into).collect(),
            created_ms: request.created_ms,
            updated_ms: request.updated_ms,
            anchor: request.anchor,
        }
    }
}

impl From<ThreadDraft> for IpcThreadDraft {
    fn from(draft: ThreadDraft) -> Self {
        IpcThreadDraft {
            id: DecimalU64(draft.id),
            text: draft.text,
            anchor: draft.anchor,
            created_ms: draft.created_ms,
            updated_ms: draft.updated_ms,
        }
    }
}

impl From<PanelThread> for IpcPanelThread {
    fn from(thread: PanelThread) -> Self {
        IpcPanelThread {
            agent: thread.agent.map(Into::into),
            hold: thread.hold,
            other_app: thread.other_app.as_deref().map(program),
            requests: thread.requests.into_iter().map(Into::into).collect(),
            drafts: thread.drafts.into_iter().map(Into::into).collect(),
        }
    }
}

pub(super) fn thread_event(
    host_id: &HostId,
    native_session: u64,
    push: PanelThreadPush,
) -> IpcPanelsEvent {
    IpcPanelsEvent::Thread {
        host_id: host_id.0.clone(),
        native_session: DecimalU64(native_session),
        space: push.space,
        panel: push.panel,
        thread: push.thread.map(Into::into),
    }
}

pub(super) fn thread_done_event(host_id: String, done: PanelThreadDone) -> IpcPanelsEvent {
    IpcPanelsEvent::ThreadDone {
        host_id,
        request: done.request.into(),
        space: done.space,
        panel: done.panel,
        id: done.id.map(DecimalU64),
        differs: done.differs,
    }
}

/// What the user does to a thread, as the webview names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcThreadAction {
    Send {
        requests: Vec<DecimalU64>,
        terminal: String,
    },
    Close {
        id: DecimalU64,
    },
    SendDrafts {
        drafts: Vec<IpcDraftSend>,
        terminal: Option<String>,
    },
    Remove {
        id: DecimalU64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IpcDraftSend {
    pub id: DecimalU64,
    pub place: DraftPlace,
}

impl From<IpcThreadAction> for ThreadAction {
    fn from(action: IpcThreadAction) -> Self {
        match action {
            IpcThreadAction::Send { requests, terminal } => ThreadAction::Send {
                requests: requests.into_iter().map(|id| id.0).collect(),
                terminal: TermId(terminal),
            },
            IpcThreadAction::Close { id } => ThreadAction::Close { id: id.0 },
            IpcThreadAction::SendDrafts { drafts, terminal } => ThreadAction::SendDrafts {
                drafts: drafts
                    .into_iter()
                    .map(|draft| DraftSend {
                        id: draft.id.0,
                        place: draft.place,
                    })
                    .collect(),
                terminal: terminal.map(TermId),
            },
            IpcThreadAction::Remove { id } => ThreadAction::Remove { id: id.0 },
        }
    }
}

/// Asks a host to store a request on a panel, or with `reply_to` the answer to its question.
/// The answer arrives as a `panels-changed` event: `thread_done`, or a refusal. `expected` is
/// the session the box was drawn from: once the host's connection or backend instance has
/// changed, nothing is sent.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn send_panel_request(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    text: String,
    terminal: Option<String>,
    reply_to: Option<DecimalU64>,
    key: Option<String>,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    service
        .send_panel_request(
            &HostId(host_id),
            &expected,
            space,
            panel,
            text,
            terminal.map(TermId),
            reply_to.map(|id| id.0),
            key,
        )
        .map(Into::into)
        .map_err(|err| err.to_string())
}

/// Keeps a comment on lines of a diff as a draft on a panel, or with `id` new text for one, on
/// the same terms as `send_panel_request`.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn save_panel_draft(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    id: Option<DecimalU64>,
    anchor: Option<Anchor>,
    text: String,
    key: Option<String>,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    service
        .save_panel_draft(
            &HostId(host_id),
            &expected,
            space,
            panel,
            id.map(|id| id.0),
            anchor,
            text,
            key,
        )
        .map(Into::into)
        .map_err(|err| err.to_string())
}

/// Does one thing to a panel's thread, on the same terms as `send_panel_request`.
#[tauri::command]
pub fn act_on_panel_thread(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    action: IpcThreadAction,
    expected: ExpectedSession,
) -> Result<DecimalU64, String> {
    service
        .act_on_panel_thread(&HostId(host_id), &expected, space, panel, action.into())
        .map(Into::into)
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use combine_protocol::{
        AboutThread, DiffAnchor, DiffSide, QuotedLine, RequestId, Said, Subject,
    };
    use serde_json::{json, Value};

    use super::*;

    fn contract() -> Value {
        let path = format!(
            "{}/../web/test/fixtures/ipc-contract.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    fn sent(event: IpcPanelsEvent) -> Value {
        serde_json::to_value(event).expect("event serializes")
    }

    fn agent() -> ThreadAgent {
        ThreadAgent {
            terminal: TermId("hc:t8".into()),
            app: " codex ".into(),
        }
    }

    #[test]
    fn a_blank_app_name_stays_empty() {
        for app in ["", " \n\u{200E}"] {
            let shown = IpcThreadAgent::from(ThreadAgent {
                terminal: TermId("hc:t8".into()),
                app: app.into(),
            });
            assert_eq!(shown.app, "", "{app:?}");
            // Another program without a name is still another: `""`, not `null`.
            let thread = PanelThread {
                other_app: Some(app.into()),
                ..sample_thread()
            };
            assert_eq!(IpcPanelThread::from(thread).other_app.as_deref(), Some(""));
        }
    }

    fn push(thread: Option<PanelThread>) -> PanelThreadPush {
        PanelThreadPush {
            space: "/work".into(),
            panel: "issues".into(),
            thread,
        }
    }

    fn sample_thread() -> PanelThread {
        PanelThread {
            agent: Some(agent()),
            hold: Some(ThreadHold::Blocked),
            other_app: None,
            drafts: Vec::new(),
            requests: vec![ThreadRequest {
                id: 9_007_199_254_740_993,
                origin: ThreadOrigin::User,
                reached: true,
                phase: ThreadPhase::Waiting,
                progress: Some("Reading the log".into()),
                messages: vec![
                    ThreadMessage::User {
                        text: "Rerun\nthe tests".into(),
                        at_ms: 1,
                        queued_ms: 2,
                        delivery: ThreadDelivery::Sent,
                    },
                    ThreadMessage::Agent {
                        text: "Which ones?".into(),
                        at_ms: 3,
                        kind: ThreadReplyKind::Question,
                        by: Some(agent()),
                    },
                ],
                created_ms: 1,
                updated_ms: 3,
                anchor: None,
            }],
        }
    }

    fn on_lines(side: DiffSide, lines: Vec<QuotedLine>) -> DiffAnchor {
        DiffAnchor {
            path: "src/retry.ts".into(),
            side,
            section: 0,
            start: 12,
            end: 13,
            blob: Some("5d6e7f8".into()),
            lines,
            subject: Some(Subject {
                id: "0123456789abcdef".into(),
                label: "acme/widgets#12".into(),
            }),
            lost: false,
            about: None,
        }
    }

    fn line(text: &str, changed: bool, cut: bool) -> QuotedLine {
        QuotedLine {
            text: text.into(),
            changed,
            cut,
        }
    }

    fn drafted() -> Anchor {
        let diff = on_lines(
            DiffSide::New,
            vec![
                line("  if (wait > max) return max;", true, false),
                line("  return wait;", false, false),
            ],
        );
        Anchor::Diff(DiffAnchor {
            about: Some(AboutThread {
                url: Some("https://git.example/r1".into()),
                said: vec![Said {
                    author: "ann".into(),
                    text: "Clamp it to the cap?".into(),
                    cut: true,
                }],
                left: 3,
            }),
            ..diff
        })
    }

    fn commented() -> PanelThread {
        let removed = Anchor::Diff(DiffAnchor {
            path: "src/retry.ts".into(),
            side: DiffSide::Old,
            section: 1,
            start: 9,
            end: 9,
            blob: None,
            lines: vec![line("const max = 30_000;", true, true)],
            subject: None,
            lost: true,
            about: None,
        });
        PanelThread {
            other_app: None,
            agent: None,
            hold: Some(ThreadHold::NoAgent),
            requests: vec![ThreadRequest {
                id: 9_007_199_254_740_993,
                origin: ThreadOrigin::User,
                reached: false,
                phase: ThreadPhase::Open,
                progress: None,
                messages: vec![ThreadMessage::User {
                    text: "Why did this go?".into(),
                    at_ms: 1,
                    queued_ms: 2,
                    delivery: ThreadDelivery::Queued,
                }],
                created_ms: 1,
                updated_ms: 2,
                anchor: Some(removed),
            }],
            drafts: vec![ThreadDraft {
                id: 9_007_199_254_740_995,
                text: "Return early\nonly when max is set.".into(),
                anchor: drafted(),
                created_ms: 3,
                updated_ms: 4,
            }],
        }
    }

    #[test]
    fn thread_events_match_the_shared_fixture() {
        let contract = contract();
        let host = HostId("host-1".into());
        assert_eq!(
            sent(thread_event(&host, 1, push(Some(sample_thread())))),
            contract["panelThread"]
        );
        assert_eq!(
            sent(thread_event(&host, 1, push(Some(commented())))),
            contract["panelThreadComments"]
        );
        assert_eq!(
            sent(thread_event(&host, 1, push(None))),
            contract["panelThreadRemoved"]
        );
        let done = PanelThreadDone {
            request: RequestId(9_007_199_254_740_999),
            space: "/work".into(),
            panel: "issues".into(),
            id: Some(9_007_199_254_740_993),
            differs: false,
        };
        assert_eq!(
            sent(thread_done_event("host-1".into(), done)),
            contract["panelThreadDone"]
        );
    }

    /// Every variant from `first`, by the `match` that names the one after each.
    fn every<T: Copy>(first: T, next: impl Fn(T) -> Option<T>) -> Vec<T> {
        std::iter::successors(Some(first), |&word| next(word)).collect()
    }

    /// The web parses each of these words; a new one has to be added on both sides.
    #[test]
    fn a_passage_and_a_part_cross_as_the_protocol_has_them() {
        for anchor in [
            json!({
                "type": "passage", "file": null, "start": 41, "end": 43, "text": "We wait.",
                "cut": false, "before": "again. ", "after": " The cap", "only": true, "lost": false,
            }),
            json!({"type": "part", "kind": "node", "id": "B", "text": "", "cut": false, "lost": true}),
        ] {
            let draft = ThreadDraft {
                id: 41,
                text: "Why?".into(),
                anchor: serde_json::from_value(anchor.clone()).expect("an anchor"),
                created_ms: 3,
                updated_ms: 4,
            };
            let thread = PanelThread {
                drafts: vec![draft],
                ..commented()
            };
            let event = sent(thread_event(
                &HostId("host-1".into()),
                1,
                push(Some(thread)),
            ));
            let crossed = event.pointer("/thread/drafts/0/anchor");
            assert_eq!(crossed, Some(&anchor), "{event}");
        }
    }

    #[test]
    fn thread_words_match_the_shared_fixture() {
        use ThreadDelivery as D;
        use ThreadHold as H;
        use ThreadOrigin as O;
        use ThreadPhase as P;
        use ThreadReplyKind as K;
        let words = json!({
            "holds": every(H::PanelUnavailable, |hold| match hold {
                H::PanelUnavailable => Some(H::NoAgent),
                H::NoAgent => Some(H::Gone),
                H::Gone => Some(H::OtherProgram),
                H::OtherProgram => Some(H::Old),
                H::Old => Some(H::Blocked),
                H::Blocked => Some(H::Busy),
                H::Busy => Some(H::NotSaved),
                H::NotSaved => None,
            }),
            "phases": every(P::Open, |phase| match phase {
                P::Open => Some(P::Working),
                P::Working => Some(P::Waiting),
                P::Waiting => Some(P::Done),
                P::Done => Some(P::Error),
                P::Error => Some(P::Closed),
                P::Closed => None,
            }),
            "origins": every(O::User, |origin| match origin {
                O::User => Some(O::Panel),
                O::Panel => None,
            }),
            "deliveries": every(D::Queued, |delivery| match delivery {
                D::Queued => Some(D::Sending),
                D::Sending => Some(D::Sent),
                D::Sent => Some(D::Unsure),
                D::Unsure => None,
            }),
            "replyKinds": every(K::Reply, |kind| match kind {
                K::Reply => Some(K::Question),
                K::Question => Some(K::Done),
                K::Done => Some(K::Error),
                K::Error => None,
            }),
        });
        assert_eq!(words, contract()["panelThreadWords"]);
    }

    #[test]
    fn thread_actions_read_the_shared_fixture() {
        let contract = contract();
        let action = |name: &str| -> ThreadAction {
            let value = contract[name]["args"]["action"].clone();
            serde_json::from_value::<IpcThreadAction>(value)
                .expect("an action")
                .into()
        };
        assert_eq!(
            action("sendPanelThreadInvoke"),
            ThreadAction::Send {
                requests: vec![9_007_199_254_740_993],
                terminal: TermId("hc:t8".into()),
            }
        );
        assert_eq!(
            action("closePanelRequestInvoke"),
            ThreadAction::Close {
                id: 9_007_199_254_740_993
            }
        );
        let draft = |id| DraftSend {
            id,
            place: DraftPlace::Unchecked,
        };
        assert_eq!(
            action("sendDraftsInvoke"),
            ThreadAction::SendDrafts {
                drafts: vec![
                    DraftSend {
                        place: DraftPlace::At {
                            start: 14,
                            end: 15,
                            section: 0,
                            blob: Some("5d6e7f8".into()),
                        },
                        ..draft(9_007_199_254_740_995)
                    },
                    DraftSend {
                        place: DraftPlace::Lost,
                        ..draft(9_007_199_254_740_997)
                    },
                    draft(9_007_199_254_740_999),
                ],
                terminal: Some(TermId("hc:t8".into())),
            }
        );
        assert_eq!(
            action("removePanelEntryInvoke"),
            ThreadAction::Remove {
                id: 9_007_199_254_740_995
            }
        );
        let anchor: Anchor =
            serde_json::from_value(contract["savePanelDraftInvoke"]["args"]["anchor"].clone())
                .expect("an anchor");
        assert_eq!(anchor, drafted());
        assert_eq!(
            contract["commands"]["savePanelDraft"],
            stringify!(save_panel_draft)
        );
        assert_eq!(
            contract["commands"]["sendPanelRequest"],
            stringify!(send_panel_request)
        );
        assert_eq!(
            contract["commands"]["actOnPanelThread"],
            stringify!(act_on_panel_thread)
        );
    }
}
