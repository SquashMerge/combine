//! The DTOs that cross the Tauri boundary, and `DecimalU64`, which keeps 64-bit IDs exact in JS.
//!
//! No DTO field is a raw `u64`: a JS number rounds above 2^53, so every protocol counter that
//! crosses is a decimal string. The one exception is a time in milliseconds since the epoch, which
//! stays far below that.

use std::fmt;

use combine_protocol::{
    AgentKind, AgentState, AttachmentId, BackendGeneration, Cursor, Epoch, HostId, ItemDoneBy,
    ItemLink, ItemOwner, ItemStatus, OwnerPresence, OwnershipGeneration, Question, RequestId, Seq,
    SubscriptionDelivery, TermId, TrackerItem,
};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::text::{display_text, is_blank, lines_text, whole_text};
use super::threads::{program, IpcPanelThread};

/// A `u64` that serializes as its canonical decimal string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DecimalU64(pub u64);

impl Serialize for DecimalU64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

struct DecimalU64Visitor;

impl Visitor<'_> for DecimalU64Visitor {
    type Value = DecimalU64;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a canonical decimal string of a u64")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<DecimalU64, E> {
        let canonical = !v.is_empty()
            && v.len() <= 20
            && v.bytes().all(|b| b.is_ascii_digit())
            && (v == "0" || !v.starts_with('0'));
        if !canonical {
            return Err(E::invalid_value(de::Unexpected::Str(v), &self));
        }
        v.parse::<u64>()
            .map(DecimalU64)
            .map_err(|_| E::invalid_value(de::Unexpected::Str(v), &"a value that fits in a u64"))
    }
}

impl<'de> Deserialize<'de> for DecimalU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(DecimalU64Visitor)
    }
}

macro_rules! decimal_conversions {
    ($($id:ident),+) => {$(
        impl From<$id> for DecimalU64 {
            fn from(id: $id) -> Self {
                DecimalU64(id.0)
            }
        }

        impl From<DecimalU64> for $id {
            fn from(value: DecimalU64) -> Self {
                $id(value.0)
            }
        }
    )+};
}

decimal_conversions!(
    AttachmentId,
    Epoch,
    Seq,
    OwnershipGeneration,
    BackendGeneration,
    RequestId
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcCursor {
    pub attachment: DecimalU64,
    pub epoch: DecimalU64,
    pub seq: DecimalU64,
}

impl From<Cursor> for IpcCursor {
    fn from(c: Cursor) -> Self {
        IpcCursor {
            attachment: c.attachment.into(),
            epoch: c.epoch.into(),
            seq: c.seq.into(),
        }
    }
}

impl From<IpcCursor> for Cursor {
    fn from(c: IpcCursor) -> Self {
        Cursor {
            attachment: c.attachment.into(),
            epoch: c.epoch.into(),
            seq: c.seq.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsSnapshot {
    pub revision: DecimalU64,
    pub config: ConfigStatus,
    pub hosts: Vec<HostView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigStatus {
    pub path: String,
    pub error: Option<String>,
}

/// How a host's Combine is to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombineAge {
    Older,
    Newer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostView {
    pub name: String,
    pub host_id: Option<HostId>,
    pub connection: ConnectionState,
    /// It is the Mac that the app runs on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub this_mac: bool,
    /// Set where the connection failed because the versions don't fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combine: Option<CombineAge>,
    pub spaces: Vec<SpaceView>,
    /// The spaces came from a `terminals` snapshot of the current connection.
    pub spaces_live: bool,
    /// How many times the connection has become `Connected` since the app started.
    pub connection_number: DecimalU64,
    /// The backend that owns the host's terminals, once the daemon has said. Always serialized,
    /// `null` until then.
    pub backend: Option<BackendView>,
    /// The host's Tracker, in the daemon's order. A dropped host keeps its last one.
    pub tracker: Vec<TrackerItemView>,
    /// The newest Tracker was too large to be sent: `tracker` is the last one that was.
    pub tracker_unsent: bool,
    /// The questions agents on the host wait for the user with, the oldest first. A dropped host
    /// keeps its last ones.
    pub questions: Vec<QuestionView>,
    /// All that wait, also those `questions` leaves out.
    pub questions_total: u64,
}

/// A request of a panel's thread that an agent answered with a question. `space` and `panel` cross
/// unchanged; the title is made safe to show on one line, and the text with its lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionView {
    pub space: String,
    pub panel: String,
    pub request: DecimalU64,
    /// Which of the request's questions it is: an answer names both.
    pub asking: u64,
    pub title: Option<String>,
    pub text: String,
    /// The host had no room for all of `text`.
    pub cut: bool,
    pub asked_ms: u64,
    pub agent: Option<ItemOwnerView>,
    pub closed: bool,
}

impl From<Question> for QuestionView {
    fn from(question: Question) -> Self {
        QuestionView {
            space: question.space,
            panel: question.panel,
            request: DecimalU64(question.request),
            asking: question.asking,
            title: panel_title(question.title),
            text: lines_text(&question.text),
            cut: question.cut,
            asked_ms: question.asked_ms,
            agent: question.agent.map(Into::into),
            closed: question.closed,
        }
    }
}

/// One thing an agent registered for the user. `space` and where a link leads cross unchanged; the
/// titles are made safe to show on one line and are never cut. The detail is Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerItemView {
    pub id: DecimalU64,
    pub space: String,
    pub title: String,
    pub status: ItemStatus,
    pub detail: Option<String>,
    pub links: Vec<ItemLink>,
    pub owner: Option<ItemOwnerView>,
    pub written_ms: u64,
    pub checked_ms: u64,
    pub status_ms: u64,
    /// Which time it waited for the user last: an answer names it.
    pub wait: Option<DecimalU64>,
    pub done_by: Option<ItemDoneBy>,
    /// Until when the user has put it off, also once that time has passed.
    pub postponed_until_ms: Option<u64>,
    /// The user's Start of the item, while it has one.
    pub start: Option<IpcPanelThread>,
    /// The user's answer to it, while it has one.
    pub answer: Option<IpcPanelThread>,
    /// The `wait` that `answer` is for.
    pub answer_to: Option<DecimalU64>,
    /// Which press `start` is of, and `answer`.
    pub start_press: Option<DecimalU64>,
    pub answer_press: Option<DecimalU64>,
}

/// The agent that registered an item. `app` is trimmed, and empty when it named none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemOwnerView {
    pub terminal: TermId,
    pub app: String,
    pub presence: OwnerPresence,
}

impl From<ItemOwner> for ItemOwnerView {
    fn from(owner: ItemOwner) -> Self {
        ItemOwnerView {
            terminal: owner.terminal,
            app: program(&owner.app),
            presence: owner.presence,
        }
    }
}

/// A panel's title as one safe line, or `None` when it shows as nothing.
fn panel_title(title: Option<String>) -> Option<String> {
    title
        .filter(|title| !is_blank(title))
        .map(|title| whole_text(&title))
}

fn safe_link(link: ItemLink) -> ItemLink {
    match link {
        ItemLink::Panel { id, title } => ItemLink::Panel {
            id,
            title: panel_title(title),
        },
        link => link,
    }
}

impl From<TrackerItem> for TrackerItemView {
    fn from(item: TrackerItem) -> Self {
        TrackerItemView {
            id: DecimalU64(item.id),
            space: item.space,
            title: whole_text(&item.title),
            status: item.status,
            detail: item.detail,
            links: item.links.into_iter().map(safe_link).collect(),
            owner: item.owner.map(Into::into),
            written_ms: item.written_ms,
            checked_ms: item.checked_ms,
            status_ms: item.status_ms,
            wait: item.wait.map(DecimalU64),
            done_by: item.done_by,
            postponed_until_ms: item.postponed_until_ms,
            start: item.start.map(Into::into),
            answer: item.answer.map(Into::into),
            answer_to: item.answer_to.map(DecimalU64),
            start_press: item.start_press.map(DecimalU64),
            answer_press: item.answer_press.map(DecimalU64),
        }
    }
}

/// The session a webview action was offered from: the connection number and backend instance of
/// the live list that showed its terminal. A host acts on it only while both are still current.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpectedSession {
    pub connection_number: DecimalU64,
    pub instance: Option<String>,
}

/// The backend behind a host's terminals. `id` is trimmed external text; `instance` is passed
/// whole because a layout tab ID is built from it. The versions are trimmed external text, for the user
/// to read in About Combine; `None` when the daemon doesn't say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendView {
    pub id: String,
    pub instance: Option<String>,
    pub version: Option<String>,
    /// The version of the daemon that named this backend.
    pub daemon_version: Option<String>,
}

/// `reason` and `message` are Combine text; `detail` is external text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Dropped {
        reason: String,
        detail: Option<String>,
        retry_in_ms: u32,
    },
    Reconnecting {
        attempt: u32,
    },
    Failed {
        message: String,
        detail: Option<String>,
    },
    /// It was taken out of `hosts.json`. Its row goes when this Mac is added again, or at the next start.
    Removed,
}

impl ConnectionState {
    /// Trims the external `detail` of `Dropped` and `Failed` and nothing else: Combine's own
    /// `reason` and `message` pass through whole.
    pub fn for_display(self) -> Self {
        fn trim(detail: Option<String>) -> Option<String> {
            detail.filter(|d| !is_blank(d)).map(|d| display_text(&d))
        }
        match self {
            ConnectionState::Dropped {
                reason,
                detail,
                retry_in_ms,
            } => ConnectionState::Dropped {
                reason,
                detail: trim(detail),
                retry_in_ms,
            },
            ConnectionState::Failed { message, detail } => ConnectionState::Failed {
                message,
                detail: trim(detail),
            },
            other => other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceView {
    pub key: SpaceKey,
    /// What the rail calls the space: the daemon's `name` for it.
    pub name: String,
    pub terminals: Vec<TerminalSummary>,
    /// The space's subscribed sessions that are matched to no terminal.
    pub sessions: Vec<SessionView>,
}

/// A subscribed agent session with no terminal, as the daemon names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: String,
    pub agent: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceKey {
    pub host_id: HostId,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub id: TermId,
    pub name: String,
    pub command: String,
    pub state: TerminalState,
    /// The program's own status report, `null` when it has made none. Always serialized.
    pub agent: Option<AgentView>,
    /// The delivery of the event subscription of the terminal's agent, `null` when it has none.
    /// Always serialized.
    pub subscribed: Option<SubscriptionDelivery>,
    /// The daemon's reason Describe can't reach the terminal's agent, `null` when it can or
    /// there is no agent. Always serialized.
    pub prompt_refusal: Option<String>,
    /// The folder it runs in, as the daemon names it.
    pub cwd: String,
    /// The herdr space it says it is in, by that space's own ID, `null` when it names none.
    /// Always serialized.
    pub herdr_space: Option<String>,
}

/// A terminal program's self-reported status. The titles and `changed_ms` of the wire's `AgentInfo`
/// are not carried. `msg` and `word` are program text, trimmed for display; `app` is never shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentView {
    pub state: AgentState,
    pub word: Option<String>,
    pub kind: Option<AgentKind>,
    pub progress: Option<u8>,
    pub msg: Option<String>,
    pub app: Option<String>,
    pub turn: DecimalU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalState {
    Running,
    Waiting,
    Idle,
    Exited,
    Unknown,
}

#[cfg(test)]
mod tests {
    use combine_protocol::{
        PanelThread, ThreadAgent, ThreadDelivery, ThreadHold, ThreadMessage, ThreadOrigin,
        ThreadPhase, ThreadRequest,
    };
    use serde_json::{json, Value};

    use super::*;

    const MIDDLE: u64 = 9_007_199_254_740_993;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).expect("read fixture");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    fn decimal(s: &str) -> Result<DecimalU64, serde_json::Error> {
        serde_json::from_value(Value::String(s.to_string()))
    }

    #[derive(Debug, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct U64Fixture {
        above2pow53: DecimalU64,
        max: DecimalU64,
        zero: DecimalU64,
        cursor: IpcCursor,
        request: DecimalU64,
        backend_generation: DecimalU64,
        ownership_generation: DecimalU64,
    }

    #[test]
    fn decimal_u64_fixture_round_trips() {
        let file = fixture("u64-roundtrip.json");
        let parsed: U64Fixture = serde_json::from_value(file.clone()).expect("deserialize");
        assert_eq!(parsed.above2pow53.0, MIDDLE);
        assert_eq!(parsed.max.0, u64::MAX);
        assert_eq!(parsed.zero.0, 0);

        let attachment = AttachmentId::from(parsed.above2pow53);
        let epoch = Epoch::from(parsed.max);
        let seq = Seq::from(parsed.above2pow53);
        let request = RequestId::from(parsed.request);
        let backend = BackendGeneration::from(parsed.backend_generation);
        let ownership = OwnershipGeneration::from(parsed.ownership_generation);
        let cursor = Cursor::from(parsed.cursor.clone());
        assert_eq!(
            (
                attachment.0,
                epoch.0,
                seq.0,
                request.0,
                backend.0,
                ownership.0
            ),
            (MIDDLE, u64::MAX, MIDDLE, u64::MAX, MIDDLE, u64::MAX)
        );
        assert_eq!(
            (cursor.attachment, cursor.epoch, cursor.seq),
            (attachment, epoch, seq)
        );

        let rebuilt = U64Fixture {
            above2pow53: attachment.into(),
            max: epoch.into(),
            zero: DecimalU64(0),
            cursor: cursor.into(),
            request: request.into(),
            backend_generation: backend.into(),
            ownership_generation: ownership.into(),
        };
        assert_eq!(serde_json::to_value(&rebuilt).expect("serialize"), file);
    }

    #[test]
    fn decimal_u64_rejects_numbers_and_non_canonical_text() {
        assert_eq!(decimal("0").expect("zero").0, 0);
        assert_eq!(decimal("18446744073709551615").expect("max").0, u64::MAX);
        for bad in [
            "",
            "01",
            "00",
            "-1",
            "+1",
            " 1",
            "1 ",
            "1e3",
            "0x10",
            "1.0",
            "18446744073709551616",
            "99999999999999999999",
            "\u{ff11}",
        ] {
            assert!(decimal(bad).is_err(), "{bad:?} should be rejected");
        }
        for number in [
            json!(1),
            json!(9_007_199_254_740_993_u64),
            json!(1.5),
            json!(-1),
        ] {
            assert!(serde_json::from_value::<DecimalU64>(number).is_err());
        }
        assert!(serde_json::from_value::<DecimalU64>(Value::Null).is_err());
        assert_eq!(
            serde_json::to_value(DecimalU64(u64::MAX)).expect("serialize"),
            json!("18446744073709551615")
        );
    }

    #[test]
    fn protocol_ids_convert_losslessly() {
        for n in [0, 1, MIDDLE, u64::MAX] {
            let d = DecimalU64(n);
            assert_eq!(DecimalU64::from(AttachmentId::from(d)), d);
            assert_eq!(DecimalU64::from(Epoch::from(d)), d);
            assert_eq!(DecimalU64::from(Seq::from(d)), d);
            assert_eq!(DecimalU64::from(OwnershipGeneration::from(d)), d);
            assert_eq!(DecimalU64::from(BackendGeneration::from(d)), d);
            assert_eq!(DecimalU64::from(RequestId::from(d)), d);
        }
        let cursor = Cursor {
            attachment: AttachmentId(MIDDLE),
            epoch: Epoch(u64::MAX),
            seq: Seq(7),
        };
        assert_eq!(Cursor::from(IpcCursor::from(cursor)), cursor);
    }

    #[test]
    fn connection_state_for_display_trims_only_detail() {
        let long = "m".repeat(300);
        let dropped = ConnectionState::Dropped {
            reason: format!("{long}\n"),
            detail: Some("a\n\u{1b}b".to_string()),
            retry_in_ms: 1000,
        }
        .for_display();
        assert_eq!(
            dropped,
            ConnectionState::Dropped {
                reason: format!("{long}\n"),
                detail: Some("a b".to_string()),
                retry_in_ms: 1000
            }
        );
        let failed = ConnectionState::Failed {
            message: long.clone(),
            detail: Some(" \n".to_string()),
        }
        .for_display();
        assert_eq!(
            failed,
            ConnectionState::Failed {
                message: long,
                detail: None
            }
        );
        assert_eq!(
            ConnectionState::Connected.for_display(),
            ConnectionState::Connected
        );
    }

    fn id(s: &str) -> HostId {
        HostId(s.to_string())
    }

    fn view(
        name: &str,
        host_id: Option<&str>,
        connection: ConnectionState,
        spaces: Vec<SpaceView>,
        spaces_live: bool,
        connection_number: u64,
        backend: Option<BackendView>,
    ) -> HostView {
        HostView {
            name: name.to_string(),
            host_id: host_id.map(id),
            connection,
            this_mac: false,
            combine: None,
            spaces,
            spaces_live,
            connection_number: DecimalU64(connection_number),
            backend,
            tracker: Vec::new(),
            tracker_unsent: false,
            questions: Vec::new(),
            questions_total: 0,
        }
    }

    fn terminal(
        id: &str,
        name: &str,
        command: &str,
        state: TerminalState,
        agent: Option<AgentView>,
        subscribed: Option<SubscriptionDelivery>,
    ) -> TerminalSummary {
        TerminalSummary {
            id: TermId(id.to_string()),
            name: name.to_string(),
            command: command.to_string(),
            state,
            agent,
            subscribed,
            prompt_refusal: None,
            cwd: "/Users/example/src/trellis".to_string(),
            herdr_space: Some("sp1".to_string()),
        }
    }

    fn sample_tracker() -> Vec<TrackerItemView> {
        let terminal = || TermId("hc:t8".to_string());
        let app = || "claude-code".to_string();
        let item = |id, title: &str, status| TrackerItem {
            id,
            space: "/Users/example/src/trellis".to_string(),
            title: title.to_string(),
            status,
            detail: None,
            links: Vec::new(),
            owner: Some(ItemOwner {
                terminal: terminal(),
                app: app(),
                presence: OwnerPresence::Here,
            }),
            written_ms: 1_700_000_000_000,
            checked_ms: 1_700_000_000_000,
            status_ms: 1_700_000_000_000,
            wait: (status == ItemStatus::WaitingOnOperator).then_some(MIDDLE + 2),
            done_by: None,
            postponed_until_ms: None,
            start: None,
            answer: None,
            answer_to: None,
            start_press: None,
            answer_press: None,
        };
        let start = PanelThread {
            agent: Some(ThreadAgent {
                terminal: terminal(),
                app: app(),
            }),
            hold: Some(ThreadHold::Blocked),
            other_app: None,
            drafts: Vec::new(),
            requests: vec![ThreadRequest {
                id: 42,
                origin: ThreadOrigin::User,
                reached: false,
                phase: ThreadPhase::Open,
                progress: None,
                messages: vec![ThreadMessage::User {
                    text: "start item 41".to_string(),
                    at_ms: 1_700_000_001_000,
                    queued_ms: 1_700_000_001_000,
                    delivery: ThreadDelivery::Queued,
                }],
                created_ms: 1_700_000_001_000,
                updated_ms: 1_700_000_001_000,
                anchor: None,
            }],
        };
        [
            TrackerItem {
                detail: Some("It now stops after **3** tries.".to_string()),
                links: vec![
                    ItemLink::Url("https://github.com/acme/widgets/pull/12".to_string()),
                    ItemLink::Panel {
                        id: "plan".to_string(),
                        title: Some("Retry plan".to_string()),
                    },
                    ItemLink::File("docs/retry.md".to_string()),
                ],
                checked_ms: 1_700_000_060_000,
                ..item(
                    MIDDLE,
                    "Review the retry change before I merge",
                    ItemStatus::WaitingOnOperator,
                )
            },
            TrackerItem {
                start: Some(start),
                start_press: Some(44),
                ..item(41, "Split the loader tests", ItemStatus::Todo)
            },
            TrackerItem {
                owner: None,
                done_by: Some(ItemDoneBy::User),
                ..item(7, "Pick a name", ItemStatus::Done)
            },
            TrackerItem {
                postponed_until_ms: Some(1_700_086_400_000),
                ..item(9, "Renew the certificate", ItemStatus::WaitingOnOperator)
            },
        ]
        .map(TrackerItemView::from)
        .into()
    }

    fn sample_questions() -> Vec<QuestionView> {
        let asked = |request, title: Option<&str>| Question {
            space: "/Users/example/src/trellis".to_string(),
            panel: "plan".to_string(),
            request,
            asking: 1,
            title: title.map(str::to_string),
            text: "Retry three or five times?".to_string(),
            cut: false,
            asked_ms: 1_700_000_000_000,
            agent: Some(ItemOwner {
                terminal: TermId("hc:t8".to_string()),
                app: "claude-code".to_string(),
                presence: OwnerPresence::Here,
            }),
            closed: title.is_none(),
        };
        [asked(MIDDLE, Some("Plan")), asked(43, None)]
            .map(QuestionView::from)
            .into()
    }

    #[test]
    fn a_questions_blank_title_is_none() {
        for blank in ["", " \n", "\u{202E}\u{2066}"] {
            let shown = QuestionView::from(Question {
                space: "/a".to_string(),
                panel: "plan".to_string(),
                request: 1,
                asking: 1,
                title: Some(blank.to_string()),
                text: "Which?\n\n- one\n- \u{202E}two".to_string(),
                cut: true,
                asked_ms: 1,
                agent: None,
                closed: false,
            });
            assert_eq!(shown.title, None, "{blank:?}");
            assert_eq!(shown.text, "Which?\n\n- one\n-  two");
            assert!(shown.cut);
            let link = |title: Option<&str>| ItemLink::Panel {
                id: "plan".to_string(),
                title: title.map(str::to_string),
            };
            assert_eq!(safe_link(link(Some(blank))), link(None), "{blank:?}");
            let turned = format!("a{blank}\u{202E}b");
            assert_eq!(safe_link(link(Some(&turned))), link(Some("a b")));
        }
    }

    /// The daemon refuses these; a title that got here anyway still draws as one safe line.
    #[test]
    fn an_items_title_and_app_are_cleaned_and_not_cut() {
        let long = "t".repeat(500);
        let shown = TrackerItemView::from(TrackerItem {
            id: 1,
            space: "/a\u{202E}b".to_string(),
            title: format!("{long}\n\u{202E}end"),
            status: ItemStatus::Todo,
            detail: Some("one\ntwo".to_string()),
            links: Vec::new(),
            owner: Some(ItemOwner {
                terminal: TermId("hc:t8".to_string()),
                app: " codex\u{200F}".to_string(),
                presence: OwnerPresence::Gone,
            }),
            written_ms: 1,
            checked_ms: 1,
            status_ms: 1,
            wait: None,
            done_by: None,
            postponed_until_ms: None,
            start: None,
            answer: None,
            answer_to: None,
            start_press: None,
            answer_press: None,
        });
        assert_eq!(shown.title, format!("{long} end"));
        assert_eq!(shown.owner.expect("an owner").app, "codex");
        assert_eq!(shown.detail.as_deref(), Some("one\ntwo"));
        assert_eq!(shown.space, "/a\u{202E}b", "a key crosses as it is");
    }

    #[test]
    fn snapshot_matches_shared_fixture() {
        let this_mac = "0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c";
        let mini = "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c";
        let mut snapshot = HostsSnapshot {
            revision: DecimalU64(u64::MAX),
            config: ConfigStatus {
                path: "/Users/example/Library/Application Support/com.squashmerge.combine/hosts.json".to_string(),
                error: None,
            },
            hosts: vec![
                view(
                    "this-mac",
                    Some(this_mac),
                    ConnectionState::Connected,
                    vec![SpaceView {
                        key: SpaceKey { host_id: id(this_mac), path: "/Users/example/src/trellis".to_string() },
                        name: "trellis app".to_string(),
                        terminals: vec![
                            terminal("hc:t8", "claude", "claude", TerminalState::Waiting, Some(AgentView {
                                state: AgentState::Blocked,
                                word: None,
                                kind: Some(AgentKind::Permission),
                                progress: Some(40),
                                msg: Some("Allow Bash?".to_string()),
                                app: Some("claude-code".to_string()),
                                turn: DecimalU64(3),
                            }), Some(SubscriptionDelivery::Prompt)),
                            terminal("hc:t9", "prime-1", "prime-agent run", TerminalState::Running, None, None),
                        ],
                        sessions: Vec::new(),
                    }],
                    true,
                    1,
                    Some(BackendView {
                        id: "herdr-core".to_string(),
                        instance: Some("4bcff4a58f4d97d505396e5a43a807e6".to_string()),
                        version: Some("0.9.4".to_string()),
                        daemon_version: Some("0.3.0".to_string()),
                    }),
                ),
                view(
                    "mini",
                    Some(mini),
                    ConnectionState::Dropped {
                        reason: "connection closed".to_string(),
                        detail: None,
                        retry_in_ms: 4000,
                    },
                    vec![SpaceView {
                        key: SpaceKey { host_id: id(mini), path: "/Users/example/src/mimir".to_string() },
                        name: "mimir".to_string(),
                        terminals: Vec::new(),
                        sessions: vec![
                            SessionView { id: "s12".to_string(), agent: "OpenCode".to_string(), title: Some("Fix the build".to_string()) },
                            SessionView { id: "s13".to_string(), agent: "OpenCode".to_string(), title: None },
                        ],
                    }],
                    false,
                    0,
                    None,
                ),
                view(
                    "work-mbp",
                    None,
                    ConnectionState::Failed {
                        message: "SSH authentication to work-mbp.local failed. Run `ssh work-mbp.local` once in a terminal to check your login; if your key has a passphrase, run `ssh-add` first. Then retry.".to_string(),
                        detail: Some("example@work-mbp.local: Permission denied (publickey).".to_string()),
                    },
                    Vec::new(),
                    false,
                    0,
                    None,
                ),
                view("spare", None, ConnectionState::Reconnecting { attempt: 2 }, Vec::new(), false, 0, None),
                view("new", None, ConnectionState::Connecting, Vec::new(), false, 0, None),
            ],
        };
        snapshot.hosts[0].tracker = sample_tracker();
        snapshot.hosts[0].tracker_unsent = true;
        snapshot.hosts[0].this_mac = true;
        snapshot.hosts[0].questions = sample_questions();
        snapshot.hosts[0].questions_total = 101;
        let file = fixture("hosts-snapshot.json");
        assert_eq!(serde_json::to_value(&snapshot).expect("serialize"), file);
        let parsed: HostsSnapshot = serde_json::from_value(file).expect("deserialize");
        assert_eq!(parsed, snapshot);
    }
}
