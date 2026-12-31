//! Tauri commands and the event sink for a space's layout. Request IDs and layout revisions
//! cross as `DecimalU64`.

use std::sync::Arc;

use combine_protocol::{
    ClientMessage, DroppedNotice, ErrorCode, HostId, LayoutNode, LayoutOp, LayoutSnapshot,
    LayoutTab, MutateLayout, Ratio, RequestId, SpacePlugins, SplitDirection, UnwatchLayout,
    WatchLayout,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime, State, Wry};

use super::{panels, terminal_actions};
use crate::forward::service as ways;
use crate::hosts::app_urls::AppUrlTraffic;
use crate::hosts::model::DecimalU64;
use crate::hosts::outbound::{Outbound, RequestKind};
use crate::hosts::panels::SessionPanels;
use crate::hosts::service::HostsService;
use crate::hosts::session::LayoutSink;
use crate::hosts::terminal_actions::TerminalActionReply;
use crate::hosts::web_pages::PageTraffic;
use crate::pages::drive::PageHosts;
use crate::pages::service::{FromHost, PagesService};

/// The event the webview listens on for every layout reply, push, error and disconnect.
pub const LAYOUT_EVENT: &str = "layout-changed";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcLayoutNode {
    Split {
        dir: SplitDirection,
        ratio: f64,
        a: Box<IpcLayoutNode>,
        b: Box<IpcLayoutNode>,
    },
    Tile {
        id: String,
        panels: Vec<String>,
        active: Option<String>,
    },
}

impl From<LayoutNode> for IpcLayoutNode {
    fn from(node: LayoutNode) -> Self {
        match node {
            LayoutNode::Split { dir, ratio, a, b } => IpcLayoutNode::Split {
                dir,
                ratio: ratio.get(),
                a: Box::new((*a).into()),
                b: Box::new((*b).into()),
            },
            LayoutNode::Tile { id, panels, active } => IpcLayoutNode::Tile { id, panels, active },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IpcLayoutTab {
    pub id: String,
    pub name: Option<String>,
    pub root: IpcLayoutNode,
}

impl From<LayoutTab> for IpcLayoutTab {
    fn from(tab: LayoutTab) -> Self {
        IpcLayoutTab {
            id: tab.id,
            name: tab.name,
            root: tab.root.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcDroppedNotice {
    pub op_count: u32,
    pub message: String,
}

impl From<DroppedNotice> for IpcDroppedNotice {
    fn from(notice: DroppedNotice) -> Self {
        IpcDroppedNotice {
            op_count: notice.op_count,
            message: notice.message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcLayoutSnapshot {
    pub space: String,
    pub layout_revision: DecimalU64,
    pub tabs: Vec<IpcLayoutTab>,
    pub read_only: bool,
    pub error: Option<String>,
    pub dropped: Option<IpcDroppedNotice>,
}

impl From<LayoutSnapshot> for IpcLayoutSnapshot {
    fn from(snapshot: LayoutSnapshot) -> Self {
        IpcLayoutSnapshot {
            space: snapshot.space,
            layout_revision: DecimalU64(snapshot.layout_revision),
            tabs: snapshot.tabs.into_iter().map(Into::into).collect(),
            read_only: snapshot.read_only,
            error: snapshot.error,
            dropped: snapshot.dropped.map(Into::into),
        }
    }
}

/// One layout change the webview asks for, tagged by `op`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum IpcLayoutOp {
    SetActive {
        tile: String,
        panel: String,
    },
    SetRatio {
        leaves: Vec<String>,
        ratio: f64,
    },
    MovePanel {
        panel: String,
        from_tile: String,
        to_tile: String,
        index: u32,
    },
    SplitTile {
        tile: String,
        dir: SplitDirection,
        new_tile: String,
        ratio: f64,
        panel: Option<String>,
        #[serde(default)]
        new_first: bool,
    },
    CloseTile {
        tile: String,
    },
    AddPanel {
        panel: String,
        tile: Option<String>,
    },
    RemovePanel {
        panel: String,
        tile: String,
    },
    AddTab {
        new_tab: String,
        new_tile: String,
    },
    RenameTab {
        tab: String,
        name: Option<String>,
    },
    CloseTab {
        tab: String,
    },
    MoveTab {
        tab: String,
        index: u32,
    },
}

fn ratio(value: f64) -> Result<Ratio, String> {
    Ratio::new(value).ok_or_else(|| "a ratio must be finite".to_string())
}

impl TryFrom<IpcLayoutOp> for LayoutOp {
    type Error = String;

    fn try_from(op: IpcLayoutOp) -> Result<LayoutOp, String> {
        Ok(match op {
            IpcLayoutOp::SetActive { tile, panel } => LayoutOp::SetActive { tile, panel },
            IpcLayoutOp::SetRatio {
                leaves,
                ratio: value,
            } => LayoutOp::SetRatio {
                leaves,
                ratio: ratio(value)?,
            },
            IpcLayoutOp::MovePanel {
                panel,
                from_tile,
                to_tile,
                index,
            } => LayoutOp::MovePanel {
                panel,
                from_tile,
                to_tile,
                index,
            },
            IpcLayoutOp::SplitTile {
                tile,
                dir,
                new_tile,
                ratio: value,
                panel,
                new_first,
            } => LayoutOp::SplitTile {
                tile,
                dir,
                new_tile,
                ratio: ratio(value)?,
                panel,
                new_first,
            },
            IpcLayoutOp::CloseTile { tile } => LayoutOp::CloseTile { tile },
            IpcLayoutOp::AddPanel { panel, tile } => LayoutOp::AddPanel { panel, tile },
            IpcLayoutOp::RemovePanel { panel, tile } => LayoutOp::RemovePanel { panel, tile },
            IpcLayoutOp::AddTab { new_tab, new_tile } => LayoutOp::AddTab { new_tab, new_tile },
            IpcLayoutOp::RenameTab { tab, name } => LayoutOp::RenameTab { tab, name },
            IpcLayoutOp::CloseTab { tab } => LayoutOp::CloseTab { tab },
            IpcLayoutOp::MoveTab { tab, index } => LayoutOp::MoveTab { tab, index },
        })
    }
}

/// What `layout-changed` carries, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcLayoutEvent {
    Snapshot {
        host_id: String,
        request: Option<DecimalU64>,
        snapshot: IpcLayoutSnapshot,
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

/// Publishes layout traffic to the webview as `layout-changed` events. Generic over the runtime
/// only so tests can run it on Tauri's mock runtime; the app uses the default.
pub struct TauriLayoutSink<R: Runtime = Wry> {
    pub app: AppHandle<R>,
    /// The web pages, which need the panel lists too.
    pub pages: Option<PageHosts>,
    /// The ways of the app URLs.
    pub ways: Option<ways::HostReports>,
}

fn snapshot_event(
    host_id: &HostId,
    request: Option<RequestId>,
    snapshot: LayoutSnapshot,
) -> IpcLayoutEvent {
    IpcLayoutEvent::Snapshot {
        host_id: host_id.0.clone(),
        request: request.map(Into::into),
        snapshot: snapshot.into(),
    }
}

fn error_event(
    host_id: &HostId,
    request: RequestId,
    code: ErrorCode,
    message: String,
) -> IpcLayoutEvent {
    IpcLayoutEvent::Error {
        host_id: host_id.0.clone(),
        request: request.into(),
        code,
        message,
    }
}

fn disconnected_event(host_id: &HostId) -> IpcLayoutEvent {
    IpcLayoutEvent::Disconnected {
        host_id: host_id.0.clone(),
    }
}

impl<R: Runtime> TauriLayoutSink<R> {
    fn emit(&self, event: IpcLayoutEvent) {
        if let Err(err) = self.app.emit(LAYOUT_EVENT, event) {
            eprintln!("could not emit {LAYOUT_EVENT}: {err}");
        }
    }
}

impl<R: Runtime> LayoutSink for TauriLayoutSink<R> {
    fn layout(&self, host_id: &HostId, request: Option<RequestId>, snapshot: LayoutSnapshot) {
        self.emit(snapshot_event(host_id, request, snapshot));
    }

    fn layout_error(&self, host_id: &HostId, request: RequestId, code: ErrorCode, message: String) {
        self.emit(error_event(host_id, request, code, message));
    }

    fn layout_disconnected(&self, host_id: &HostId) {
        self.emit(disconnected_event(host_id));
    }

    fn session_panels(&self, host_id: &HostId, native_session: u64, event: SessionPanels) {
        if let (Some(pages), SessionPanels::List(list)) = (&self.pages, &event) {
            pages.send(host_id, native_session, FromHost::Panels(list.clone()));
        }
        forward_panels(host_id, native_session, event, |event| {
            panels::try_emit(&self.app, event)
        });
    }

    fn space_plugins(&self, host_id: &HostId, plugins: SpacePlugins) {
        panels::emit(&self.app, panels::space_plugins_event(host_id, plugins));
    }

    fn page_traffic(&self, host_id: &HostId, native_session: u64, traffic: PageTraffic) {
        if let Some(pages) = &self.pages {
            super::pages::report(pages, host_id, native_session, traffic);
        }
    }

    fn app_urls(&self, host_id: &HostId, native_session: u64, traffic: AppUrlTraffic) {
        super::app_urls::report(
            &self.app,
            self.ways.as_ref(),
            host_id,
            native_session,
            traffic,
        );
    }

    fn terminal_action_reply(&self, host_id: &HostId, reply: TerminalActionReply) {
        terminal_actions::emit(&self.app, terminal_actions::reply_event(host_id, reply));
    }
}

fn forward_panels(
    host: &HostId,
    native_session: u64,
    event: SessionPanels,
    mut emit: impl FnMut(panels::IpcPanelsEvent) -> bool,
) {
    use crate::hosts::panels::DetailEvent;
    match event {
        SessionPanels::DetailSelection {
            pending,
            outcome,
            admission,
        } => {
            if !pending.receipt_is_current(host, native_session) {
                return;
            }
            let ordinary = SessionPanels::SelectionReply { pending, outcome };
            let sent = emit(panels::session_event(host, native_session, ordinary));
            if let Some(admission) = admission {
                let opened = matches!(
                    &admission.event,
                    DetailEvent::Admission {
                        detail_outcome: Some(combine_protocol::DetailOutcome::Opened),
                        ..
                    }
                );
                if !sent
                    || (admission.receipt_sent()
                        && (!emit(panels::detail_event(&admission)) || !opened))
                {
                    admission.retire();
                }
            }
        }
        SessionPanels::Detail(delivery) => {
            // A terminal snapshot already took the owner. It belongs to the captured
            // activation, never to a modal installed while this delivery was in flight.
            let retired = matches!(&delivery.event, DetailEvent::State(views) if views.is_empty());
            if ((retired && delivery.is_registered()) || delivery.is_current())
                && !emit(panels::detail_event(&delivery))
            {
                delivery.retire();
            }
        }
        ordinary => {
            emit(panels::session_event(host, native_session, ordinary));
        }
    }
}

pub fn layout_sink(
    app: AppHandle,
    pages: PageHosts,
    ways: ways::HostReports,
) -> Arc<dyn LayoutSink> {
    Arc::new(TauriLayoutSink {
        app,
        pages: Some(pages),
        ways: Some(ways),
    })
}

fn watch(outbound: &Outbound, host_id: String, space: String) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout { request, space })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn unwatch(outbound: &Outbound, host_id: String) -> Result<(), String> {
    outbound
        .send_untracked(
            &HostId(host_id),
            ClientMessage::UnwatchLayout(UnwatchLayout {}),
        )
        .map_err(|err| err.to_string())
}

fn mutate(
    outbound: &Outbound,
    host_id: String,
    space: String,
    base_layout_revision: u64,
    ops: Vec<IpcLayoutOp>,
) -> Result<DecimalU64, String> {
    let ops = ops
        .into_iter()
        .map(LayoutOp::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    outbound
        .send(&HostId(host_id), RequestKind::Layout, |request| {
            ClientMessage::MutateLayout(MutateLayout {
                request,
                space,
                base_layout_revision,
                ops,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

/// Watches a space's layout on a host. The reply and later pushes arrive as `layout-changed`;
/// the result is the request ID the reply carries.
#[tauri::command]
pub fn watch_layout(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
) -> Result<DecimalU64, String> {
    watch(&service.outbound(), host_id, space)
}

/// Stops the host's layout watch.
#[tauri::command]
pub fn unwatch_layout(
    service: State<'_, HostsService>,
    pages: State<'_, PagesService>,
    host_id: String,
) -> Result<(), String> {
    let outbound = service.outbound();
    let sent = unwatch(&outbound, host_id.clone());
    let host = HostId(host_id);
    let next = outbound.next_request(&host);
    pages.unwatched(host, next);
    sent
}

/// Sends a batch of ops made against `base_layout_revision`; the result is the request ID of
/// the reply.
#[tauri::command]
pub fn mutate_layout(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    base_layout_revision: DecimalU64,
    ops: Vec<IpcLayoutOp>,
) -> Result<DecimalU64, String> {
    mutate(
        &service.outbound(),
        host_id,
        space,
        base_layout_revision.0,
        ops,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use serde_json::{json, Value};

    use super::*;
    use crate::hosts::outbound::Outgoing;

    const DETAIL_TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn detail_forwarding_delivers_ordinary_receipt_before_owned_admission() {
        use crate::hosts::panels::SelectionOutcome;
        use combine_protocol::{
            DetailOutcome, SelectDetailRow, SelectionJson, SelectionSetOutcome,
        };

        let outbound = Arc::new(Outbound::default());
        let (tx, rx) = mpsc::channel();
        let host = HostId("host-1".into());
        let registration = outbound.register(&host, tx);
        let native_session = registration.generation();
        let watch_request = watch(&outbound, host.0.clone(), "/work".into()).unwrap();
        assert!(matches!(
            rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::WatchLayout(_))
        ));
        registration.watch_answer(watch_request.into(), "/work");
        let value = SelectionJson::new(r#"{"id":1}"#.into()).unwrap();
        let request = outbound
            .send_detail_selection(
                &host,
                native_session,
                "gesture-1".into(),
                DETAIL_TOKEN.into(),
                |request| {
                    SelectDetailRow::new(
                        request,
                        "/work".into(),
                        "selected_issue".into(),
                        value.clone(),
                        "issues".into(),
                        1,
                        1,
                        0,
                        None,
                    )
                },
            )
            .unwrap();
        assert!(matches!(
            rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::SelectDetailRow(_))
        ));
        let (pending, admission) = registration
            .take_selection_reply(
                request,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened),
            )
            .unwrap();
        let mut emitted = Vec::new();
        forward_panels(
            &host,
            native_session,
            SessionPanels::DetailSelection {
                pending,
                outcome: SelectionOutcome::Semantic(SelectionSetOutcome::Applied { value }),
                admission,
            },
            |event| {
                // Reenter the outbound lock from the real forwarding boundary.
                assert_eq!(
                    outbound.kind_of(&host, watch_request.into()),
                    Some(RequestKind::Layout)
                );
                let event = serde_json::to_value(event).unwrap();
                emitted.push((event["kind"].clone(), event));
                true
            },
        );
        assert_eq!(
            emitted
                .iter()
                .map(|(kind, _)| kind.as_str().unwrap())
                .collect::<Vec<_>>(),
            ["selection_reply", "detail_modal"]
        );
        assert_eq!(emitted[0].1["mutation"], "gesture-1");
        assert_eq!(emitted[0].1["key"], "selected_issue");
        assert_eq!(emitted[1].1["event"]["detailOutcome"], "opened");
    }

    #[test]
    fn related_ref_forwarding_follows_the_accepted_watch_not_the_pending_request() {
        use crate::hosts::outbound::DetailCall;
        use crate::hosts::panels::SelectionOutcome;
        use combine_protocol::{
            DetailModalState, DetailModalView, DetailOutcome, PanelState, PluginPanel,
            RelatedDetailList, RelatedDetailLocator, SelectRelatedDetail, SelectionJson,
            SelectionSetOutcome,
        };

        for case in [
            "refused watch",
            "renewed watch",
            "new registration",
            "superseded popup",
        ] {
            let outbound = Arc::new(Outbound::default());
            let (tx, rx) = mpsc::channel();
            let host = HostId("host-1".into());
            let registration = outbound.register(&host, tx);
            let native_session = registration.generation();
            let start = watch(&outbound, host.0.clone(), "/work".into()).unwrap();
            rx.try_recv().unwrap();
            registration.watch_answer(start.into(), "/work");
            let request = outbound
                .send_related_selection(
                    &host,
                    native_session,
                    "link".into(),
                    DETAIL_TOKEN.into(),
                    |request| {
                        SelectRelatedDetail::new(
                            request,
                            "/work".into(),
                            "detail".into(),
                            1,
                            Some(2),
                            RelatedDetailLocator {
                                list: RelatedDetailList::Record,
                                index: 0,
                                source_activation: None,
                            },
                        )
                    },
                )
                .unwrap();
            assert!(matches!(
                rx.try_recv().unwrap(),
                Outgoing::Message(ClientMessage::SelectRelatedDetail(_))
            ));
            let pending_space = if case == "refused watch" {
                "/missing"
            } else {
                "/work"
            };
            let next_watch = watch(&outbound, host.0.clone(), pending_space.into()).unwrap();
            rx.try_recv().unwrap();
            let local = |call| {
                outbound.detail_call(
                    &host,
                    native_session,
                    "/work".into(),
                    DETAIL_TOKEN.into(),
                    call,
                )
            };
            if case == "superseded popup" {
                local(DetailCall::Retire {}).unwrap();
                assert!(
                    matches!(rx.try_recv().unwrap(), Outgoing::Message(ClientMessage::RetireDetailModal(retire)) if retire.activation == request)
                );
            }
            let (pending, admission) = registration
                .take_selection_reply(
                    request,
                    Some(("/work", "selected_pr", true)),
                    Some(DetailOutcome::Opened),
                )
                .expect("an unanswered watch cannot consume an accepted receipt");
            let receipt = SessionPanels::DetailSelection {
                pending,
                admission,
                outcome: SelectionOutcome::Semantic(SelectionSetOutcome::Applied {
                    value: SelectionJson::new(r#"{"id":"9"}"#.into()).unwrap(),
                }),
            };
            let replacement = match case {
                "renewed watch" => {
                    registration.watch_answer(next_watch.into(), pending_space);
                    None
                }
                "new registration" => Some(outbound.register(&host, mpsc::channel().0)),
                _ => None,
            };
            let snapshot = DetailModalState {
                space: "/work".into(),
                activation: request,
                views: vec![DetailModalView {
                    panel: "@detail/1/0".into(),
                    title: "Pull request".into(),
                    state: PanelState::Untrusted,
                    error: None,
                    plugin: PluginPanel {
                        reference: "github@2/pr-detail".into(),
                        kind: None,
                        manifest_hash: None,
                        refresh: None,
                        announcement: None,
                        selection_empty: false,
                        failed_generation: None,
                        source_approval: None,
                        worktree: None,
                        topics: None,
                    },
                }],
            };
            let mut delivered = Vec::new();
            let mut emit = |event| {
                delivered.push(serde_json::to_value(event).unwrap());
                true
            };
            forward_panels(&host, native_session, receipt, &mut emit);
            if let Some(delivery) = registration.detail_state(snapshot) {
                forward_panels(
                    &host,
                    native_session,
                    SessionPanels::Detail(delivery),
                    &mut emit,
                );
            }
            match case {
                "refused watch" => {
                    assert!(registration.watch_refused(next_watch.into()));
                    assert_eq!(local(DetailCall::Adopt {}).unwrap(), None);
                    assert_eq!(delivered.len(), 3);
                    assert_eq!(delivered[0]["kind"], "selection_reply");
                    assert_eq!(delivered[0]["key"], "selected_pr");
                    assert_eq!(delivered[1]["event"]["detailOutcome"], "opened");
                    assert_eq!(delivered[2]["event"]["views"][0]["panel"], "@detail/1/0");
                }
                "superseded popup" => {
                    assert_eq!(delivered.len(), 1);
                    assert_eq!(delivered[0]["kind"], "selection_reply");
                    assert_eq!(delivered[0]["key"], "selected_pr");
                    assert!(local(DetailCall::Adopt {}).is_err());
                }
                _ => {
                    assert!(
                        delivered.is_empty(),
                        "{case} fenced the old receipt and snapshot"
                    );
                    assert!(local(DetailCall::Adopt {}).is_err());
                }
            }
            drop(replacement);
        }
    }

    #[test]
    fn detail_forwarding_reports_emit_failure_outside_the_lock_to_only_its_owner() {
        use crate::hosts::outbound::DetailCall;
        use crate::hosts::panels::SelectionOutcome;
        use combine_protocol::{
            DetailOutcome, SelectDetailRow, SelectionJson, SelectionSetOutcome,
        };

        let outbound = Arc::new(Outbound::default());
        let (tx, rx) = mpsc::channel();
        let host = HostId("host-1".into());
        let registration = outbound.register(&host, tx);
        let native_session = registration.generation();
        let watch_request = watch(&outbound, host.0.clone(), "/work".into()).unwrap();
        rx.try_recv().unwrap();
        registration.watch_answer(watch_request.into(), "/work");
        let value = SelectionJson::new(r#"{"id":1}"#.into()).unwrap();
        let queue = |token: &str| {
            outbound
                .send_detail_selection(
                    &host,
                    native_session,
                    "gesture-1".into(),
                    token.into(),
                    |request| {
                        SelectDetailRow::new(
                            request,
                            "/work".into(),
                            "selected_issue".into(),
                            value.clone(),
                            "issues".into(),
                            1,
                            1,
                            0,
                            None,
                        )
                    },
                )
                .unwrap()
        };
        let receipt = |request| {
            let (pending, admission) = registration
                .take_selection_reply(
                    request,
                    Some(("/work", "selected_issue", true)),
                    Some(DetailOutcome::Opened),
                )
                .unwrap();
            SessionPanels::DetailSelection {
                pending,
                admission,
                outcome: SelectionOutcome::Semantic(SelectionSetOutcome::Applied {
                    value: value.clone(),
                }),
            }
        };
        let first = queue(DETAIL_TOKEN);
        rx.try_recv().unwrap();
        forward_panels(&host, native_session, receipt(first), |event| {
            assert!(matches!(
                event,
                panels::IpcPanelsEvent::SelectionReply { .. }
            ));
            assert_eq!(
                outbound.kind_of(&host, watch_request.into()),
                Some(RequestKind::Layout)
            );
            false
        });
        let retire = |request| {
            matches!(rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::RetireDetailModal(retire)) if retire.activation == request)
        };
        assert!(
            retire(first),
            "paired receipt emission failure retires immediately"
        );

        let second = queue(DETAIL_TOKEN);
        rx.try_recv().unwrap();
        let replacement_token = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut replacement = None;
        forward_panels(&host, native_session, receipt(second), |event| {
            if matches!(event, panels::IpcPanelsEvent::SelectionReply { .. }) {
                true
            } else {
                // Install a new owner while the old snapshot/admission is being emitted.
                replacement = Some(queue(replacement_token));
                false
            }
        });
        let replacement = replacement.unwrap();
        assert!(
            matches!(rx.try_recv().unwrap(), Outgoing::Message(ClientMessage::SelectDetailRow(m)) if m.request == replacement)
        );
        assert!(retire(second));
        let barrier = watch(&outbound, host.0.clone(), "/work".into()).unwrap();
        assert!(
            matches!(rx.try_recv().unwrap(), Outgoing::Message(ClientMessage::WatchLayout(m)) if m.request == barrier.into())
        );
        assert!(
            rx.try_recv().is_err(),
            "stale emit failure didn't enqueue another retire"
        );
        assert_eq!(
            outbound
                .detail_call(
                    &host,
                    native_session,
                    "/work".into(),
                    replacement_token.into(),
                    DetailCall::Retire {}
                )
                .unwrap(),
            None
        );
        assert!(retire(replacement), "the replacement remained owned");
    }

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn ipc_contract_names_match_fixture() {
        let contract = fixture("ipc-contract.json");
        assert_eq!(contract["layoutEvent"], LAYOUT_EVENT);
        assert_eq!(
            contract["commands"]["watchLayout"],
            stringify!(watch_layout)
        );
        assert_eq!(
            contract["commands"]["unwatchLayout"],
            stringify!(unwatch_layout)
        );
        assert_eq!(
            contract["commands"]["mutateLayout"],
            stringify!(mutate_layout)
        );
    }

    fn sample_snapshot() -> LayoutSnapshot {
        let tile = |id: &str, panels: &[&str], active: Option<&str>| LayoutNode::Tile {
            id: id.to_string(),
            panels: panels.iter().map(|p| p.to_string()).collect(),
            active: active.map(str::to_string),
        };
        LayoutSnapshot {
            space: "/work".to_string(),
            layout_revision: 9_007_199_254_740_993,
            tabs: vec![
                LayoutTab {
                    id: "main".to_string(),
                    name: None,
                    root: LayoutNode::Split {
                        dir: SplitDirection::H,
                        ratio: Ratio::new(0.25).expect("finite"),
                        a: Box::new(tile("t1", &["p1", "p2"], Some("p2"))),
                        b: Box::new(tile("t2", &[], None)),
                    },
                },
                LayoutTab {
                    id: "lt-1".to_string(),
                    name: Some("Review".to_string()),
                    root: tile("t4", &[], None),
                },
            ],
            read_only: true,
            error: Some("layout.json is invalid".to_string()),
            dropped: Some(DroppedNotice {
                op_count: 2,
                message: "dropped".to_string(),
            }),
        }
    }

    #[test]
    fn layout_event_shapes_match_fixture() {
        let fixture = fixture("layout-event.json");
        let host = HostId("host-1".to_string());
        let events = [
            (
                "snapshot",
                snapshot_event(&host, Some(RequestId(7)), sample_snapshot()),
            ),
            ("push", snapshot_event(&host, None, sample_snapshot())),
            (
                "error",
                error_event(
                    &host,
                    RequestId(8),
                    ErrorCode::StaleLayout,
                    "stale".to_string(),
                ),
            ),
            ("disconnected", disconnected_event(&host)),
        ];
        for (name, event) in events {
            assert_eq!(
                serde_json::to_value(event).expect("json"),
                fixture[name],
                "{name}"
            );
        }
    }

    #[test]
    fn op_shapes_match_fixture() {
        let fixture = fixture("layout-event.json");
        let ops = fixture["ops"].as_array().expect("ops array");
        assert_eq!(ops.len(), 11);
        let wire: Vec<LayoutOp> = ops
            .iter()
            .map(|op| {
                let op: IpcLayoutOp = serde_json::from_value(op.clone()).expect("op decodes");
                LayoutOp::try_from(op).expect("converts")
            })
            .collect();
        assert_eq!(
            wire,
            vec![
                LayoutOp::SetActive {
                    tile: "t1".to_string(),
                    panel: "p2".to_string()
                },
                LayoutOp::SetRatio {
                    leaves: vec!["t1".to_string(), "t2".to_string()],
                    ratio: Ratio::new(0.4).expect("finite")
                },
                LayoutOp::MovePanel {
                    panel: "p1".to_string(),
                    from_tile: "t1".to_string(),
                    to_tile: "t2".to_string(),
                    index: 1
                },
                LayoutOp::SplitTile {
                    tile: "t1".to_string(),
                    dir: SplitDirection::V,
                    new_tile: "t3".to_string(),
                    ratio: Ratio::new(0.5).expect("finite"),
                    panel: Some("p1".to_string()),
                    new_first: false
                },
                LayoutOp::CloseTile {
                    tile: "t3".to_string()
                },
                LayoutOp::AddPanel {
                    panel: "p3".to_string(),
                    tile: None
                },
                LayoutOp::RemovePanel {
                    panel: "p3".to_string(),
                    tile: "t2".to_string()
                },
                LayoutOp::AddTab {
                    new_tab: "lt-2".to_string(),
                    new_tile: "t5".to_string()
                },
                LayoutOp::RenameTab {
                    tab: "lt-2".to_string(),
                    name: Some("Logs".to_string())
                },
                LayoutOp::CloseTab {
                    tab: "lt-2".to_string()
                },
                LayoutOp::MoveTab {
                    tab: "lt-1".to_string(),
                    index: 0
                },
            ]
        );
    }

    #[test]
    fn malformed_ops_and_revisions_are_refused() {
        assert!(
            serde_json::from_value::<IpcLayoutOp>(json!({"op": "explode", "tile": "t1"})).is_err()
        );
        assert!(serde_json::from_value::<IpcLayoutOp>(
            json!({"op": "move_panel", "panel": "p1", "fromTile": "t1", "to_tile": "t2", "index": 1})
        )
        .is_err());
        for sourceless in [
            json!({"op": "move_panel", "panel": "p1", "toTile": "t2", "index": 1}),
            json!({"op": "remove_panel", "panel": "p1"}),
        ] {
            assert!(serde_json::from_value::<IpcLayoutOp>(sourceless).is_err());
        }
        assert!(serde_json::from_value::<DecimalU64>(json!(5)).is_err());
    }

    #[test]
    fn ops_decode_from_camel_case_and_convert() {
        let ops: Vec<IpcLayoutOp> = serde_json::from_value(json!([
            {"op": "move_panel", "panel": "p1", "fromTile": "t1", "toTile": "t2", "index": 1},
            {"op": "split_tile", "tile": "t1", "dir": "v", "newTile": "t3", "ratio": 0.5, "panel": null},
            {"op": "close_tile", "tile": "t3"},
            {"op": "split_tile", "tile": "t1", "dir": "h", "newTile": "t4", "ratio": 0.5, "panel": null, "newFirst": true}
        ]))
        .expect("ops decode");
        let wire: Vec<LayoutOp> = ops
            .into_iter()
            .map(|op| LayoutOp::try_from(op).expect("converts"))
            .collect();
        assert_eq!(
            wire[0],
            LayoutOp::MovePanel {
                panel: "p1".to_string(),
                from_tile: "t1".to_string(),
                to_tile: "t2".to_string(),
                index: 1
            }
        );
        assert!(matches!(
            wire[1],
            LayoutOp::SplitTile {
                new_first: false,
                ..
            }
        ));
        assert!(matches!(
            wire[3],
            LayoutOp::SplitTile {
                new_first: true,
                ..
            }
        ));
    }

    #[test]
    fn commands_without_a_session_are_not_connected() {
        let outbound = Outbound::default();
        let not_connected = Err("not connected".to_string());
        assert_eq!(
            watch(&outbound, "h".to_string(), "/work".to_string()),
            not_connected
        );
        assert_eq!(
            unwatch(&outbound, "h".to_string()),
            not_connected.map(|_: DecimalU64| ())
        );
        assert_eq!(
            mutate(
                &outbound,
                "h".to_string(),
                "/work".to_string(),
                1,
                Vec::new()
            ),
            Err("not connected".to_string())
        );
    }

    #[test]
    fn mutate_sends_the_base_revision_and_returns_the_request() {
        let outbound = Arc::new(Outbound::default());
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&HostId("h".to_string()), tx);
        let request = mutate(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            5,
            vec![IpcLayoutOp::CloseTile {
                tile: "t1".to_string(),
            }],
        )
        .expect("sent");
        assert_eq!(request, DecimalU64(1));
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::MutateLayout(
                MutateLayout {
                    request: RequestId(1),
                    space: "/work".to_string(),
                    base_layout_revision: 5,
                    ops: vec![LayoutOp::CloseTile {
                        tile: "t1".to_string()
                    }],
                }
            )))
        );
    }

    /// The sink on Tauri's mock runtime: what it emits is what a webview listener gets.
    mod emitted {
        use std::sync::mpsc;
        use std::time::Duration;

        use combine_protocol::{PanelResultAppend, RecordsJson};
        use serde_json::Value;
        use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
        use tauri::{App, Listener};

        use super::super::{panels, TauriLayoutSink, LAYOUT_EVENT};
        use crate::hosts::session::LayoutSink;
        use combine_protocol::HostId;

        fn app() -> App<MockRuntime> {
            mock_builder()
                .build(mock_context(noop_assets()))
                .expect("a mock app")
        }

        /// The payloads of `event` the app emits from now on.
        fn heard(app: &App<MockRuntime>, event: &str) -> mpsc::Receiver<Value> {
            let (tx, rx) = mpsc::channel();
            app.listen_any(event, move |event| {
                let payload = serde_json::from_str(event.payload()).expect("a JSON payload");
                let _ = tx.send(payload);
            });
            rx
        }

        #[test]
        fn an_append_is_emitted_as_a_panels_event() {
            let app = app();
            let events = heard(&app, panels::PANELS_EVENT);
            let host = HostId("host-1".to_string());
            let append = PanelResultAppend {
                space: "/work".to_string(),
                panel: "log".to_string(),
                result_id: 9_007_199_254_740_993,
                from_seq: 4,
                records: RecordsJson::new(r#"[{"text":"tail"}]"#.to_string()).expect("records"),
                lines_dropped: 2,
                kept: None,
                updated_ms: None,
            };
            TauriLayoutSink {
                app: app.handle().clone(),
                pages: None,
                ways: None,
            }
            .session_panels(
                &host,
                1,
                crate::hosts::panels::SessionPanels::Append(append.clone()),
            );
            let payload = events
                .recv_timeout(Duration::from_secs(5))
                .expect("the append was emitted");
            let expected =
                serde_json::to_value(panels::append_event(&host, 1, append)).expect("json");
            assert_eq!(payload, expected);
            assert_eq!(payload["kind"], "append");
            assert_eq!(payload["resultId"], "9007199254740993");
        }

        #[test]
        fn a_disconnect_is_emitted_as_a_layout_event() {
            let app = app();
            let events = heard(&app, LAYOUT_EVENT);
            let host = HostId("host-1".to_string());
            TauriLayoutSink {
                app: app.handle().clone(),
                pages: None,
                ways: None,
            }
            .layout_disconnected(&host);
            let payload = events
                .recv_timeout(Duration::from_secs(5))
                .expect("the disconnect was emitted");
            assert_eq!(
                payload,
                serde_json::json!({ "kind": "disconnected", "hostId": "host-1" })
            );
        }
    }
}
