#![cfg(feature = "test-support")]
//! The app's plugin requests through the daemon, with a scripted plugin helper.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, HostId, InstallAction, KeptSources, McpCaller, McpOpen,
    PluginHelperAction, PluginHelperReply, PluginHelperRequest, PluginHome, PluginManagement,
    PluginOp, PluginOutcome, PluginPreview, PluginRefusalCode, PluginReview, PluginTarget,
    RequestId, SourceKind, SourceReview, SourceState, ToolReview, WatchLayout, PROTOCOL_VERSION,
};
use combined::ports::{PluginHost, PluginHostError};
use combined::rpc::ServeOptions;
use combined::testing::{PanelServer, PanelServerConfig, WireClient, ANSWER_WAIT};

type Reply = Result<PluginHelperReply, PluginHostError>;

/// A held call: `entered` hears that it started, and it returns after `release`.
struct Hold {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

struct Held {
    entered: mpsc::Receiver<()>,
    release: mpsc::Sender<()>,
}

impl Held {
    fn wait(&self) {
        self.entered
            .recv_timeout(ANSWER_WAIT)
            .expect("the helper was called");
    }

    fn release(&self) {
        self.release.send(()).unwrap();
    }
}

#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<PluginHelperRequest>>,
    lists: Mutex<VecDeque<Reply>>,
    previews: Mutex<VecDeque<Reply>>,
    commits: Mutex<VecDeque<Reply>>,
    hold: Mutex<Option<Hold>>,
    shutdowns: AtomicUsize,
}

impl Scripted {
    fn hold_next(&self) -> Held {
        let (entered_tx, entered) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        *self.hold.lock().unwrap() = Some(Hold {
            entered: entered_tx,
            release: release_rx,
        });
        Held { entered, release }
    }

    fn commits_asked(&self) -> Vec<PluginHelperAction> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.action.clone())
            .filter(|action| matches!(action, PluginHelperAction::Commit { .. }))
            .collect()
    }

    fn asked(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl PluginHost for Scripted {
    fn call(&self, request: PluginHelperRequest) -> Reply {
        self.calls.lock().unwrap().push(request.clone());
        let hold = self.hold.lock().unwrap().take();
        if let Some(hold) = hold {
            hold.entered.send(()).unwrap();
            hold.release
                .recv_timeout(ANSWER_WAIT)
                .expect("the call was released");
        }
        match request.action {
            PluginHelperAction::List {} => {
                self.lists.lock().unwrap().pop_front().unwrap_or_else(|| {
                    reply(
                        PluginOutcome::Listed {
                            installed: Vec::new(),
                            starters: Vec::new(),
                            starters_missing: false,
                            settings_unusable: false,
                        },
                        None,
                    )
                })
            }
            PluginHelperAction::Preview { .. } => self
                .previews
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| review(install(Vec::new()), Some("digest-1"))),
            PluginHelperAction::Commit { .. } => self
                .commits
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(done),
        }
    }

    fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
    }
}

fn reply(outcome: PluginOutcome, digest: Option<&str>) -> Reply {
    Ok(PluginHelperReply {
        version: PROTOCOL_VERSION,
        outcome,
        digest: digest.map(str::to_string),
        copy: None,
    })
}

fn review(review: PluginReview, digest: Option<&str>) -> Reply {
    reply(
        PluginOutcome::Review {
            offer: None,
            review: Box::new(review),
            updated_panels: None,
        },
        digest,
    )
}

fn done() -> Reply {
    reply(
        PluginOutcome::Done {
            release: Some("2.2.1".into()),
            guidance: None,
            needs_approval: false,
        },
        None,
    )
}

fn refusal(code: PluginRefusalCode) -> PluginOutcome {
    PluginOutcome::Refused {
        code,
        message: None,
    }
}

fn target() -> PluginTarget {
    PluginTarget {
        name: "github".into(),
        scope: PluginHome::Host {},
    }
}

fn starter() -> PluginPreview {
    PluginPreview::Starter { target: target() }
}

fn install(sources: Vec<SourceReview>) -> PluginReview {
    PluginReview::Install {
        target: target(),
        release: "2.2.1".into(),
        action: InstallAction::Install {},
        old_copy_unusable: false,
        panels: Vec::new(),
        removed_panels: Vec::new(),
        removed_sources: Vec::new(),
        sources,
        unchecked: Vec::new(),
        files: Vec::new(),
        skipped: Vec::new(),
        plugin_hash: "abc123".into(),
        notes: Vec::new(),
    }
}

fn uninstall(target: PluginTarget) -> PluginReview {
    PluginReview::Uninstall {
        target,
        release: "2.2.1".into(),
        kept_sources: KeptSources::CopyUnusable {},
        falls_back: None,
        dependents: Vec::new(),
        refreshes: Vec::new(),
        unchecked: Vec::new(),
    }
}

fn source(kind: SourceKind, label: &str, state: SourceState) -> SourceReview {
    SourceReview {
        kind,
        label: label.into(),
        state,
        command: Some("/usr/bin/secret-command --token".into()),
        url: None,
        cwd: None,
        details: vec!["output: json".into()],
        env_names: vec!["SECRET_NAME".into()],
        bearer_env: None,
        tools: Vec::new(),
        dropped_tools: Vec::new(),
        used_by: Vec::new(),
        added: false,
    }
}

fn tool(name: &str, approved: bool) -> ToolReview {
    ToolReview {
        name: name.into(),
        approved,
        added: false,
    }
}

fn start(host: &Arc<Scripted>, options: ServeOptions) -> PanelServer {
    PanelServer::start(PanelServerConfig {
        plugin_host: Some(host.clone()),
        options,
        ..PanelServerConfig::default()
    })
}

fn server(host: &Arc<Scripted>) -> PanelServer {
    start(host, ServeOptions::default())
}

fn client(server: &PanelServer) -> WireClient {
    WireClient::open(&server.socket).0
}

fn send(client: &mut WireClient, request: u64, host: &str, op: PluginOp) {
    client.send(&ClientMessage::PluginManagement(PluginManagement {
        request: RequestId(request),
        host_id: HostId(host.into()),
        op,
    }));
}

fn answer(client: &mut WireClient, request: u64) -> PluginOutcome {
    match client.recv() {
        DaemonMessage::PluginManagementResult(result) => {
            assert_eq!(result.request, RequestId(request));
            result.result
        }
        other => panic!("expected a plugin result, got {other:?}"),
    }
}

fn ask(client: &mut WireClient, request: u64, op: PluginOp) -> PluginOutcome {
    send(client, request, "host-a", op);
    answer(client, request)
}

fn preview(client: &mut WireClient) -> u64 {
    preview_of(client, starter())
}

fn preview_of(client: &mut WireClient, of: PluginPreview) -> u64 {
    match ask(client, 1, PluginOp::Preview { of }) {
        PluginOutcome::Review {
            offer: Some(offer), ..
        } => offer,
        other => panic!("expected an offer, got {other:?}"),
    }
}

fn confirm(client: &mut WireClient, offer: u64) -> PluginOutcome {
    ask(client, 2, PluginOp::Confirm { offer })
}

fn is_done(outcome: &PluginOutcome) -> bool {
    matches!(outcome, PluginOutcome::Done { .. })
}

#[test]
fn nothing_is_installed_without_a_confirm() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    assert!(matches!(
        ask(&mut client, 1, PluginOp::List {}),
        PluginOutcome::Listed { .. }
    ));
    let offer = preview(&mut client);
    assert_eq!(
        confirm(&mut client, offer + 1),
        refusal(PluginRefusalCode::Expired)
    );

    // A review with no digest has nothing to confirm, whatever number the helper put there.
    host.previews.lock().unwrap().push_back(reply(
        PluginOutcome::Review {
            offer: Some(99),
            review: Box::new(install(Vec::new())),
            updated_panels: None,
        },
        None,
    ));
    match ask(&mut client, 3, PluginOp::Preview { of: starter() }) {
        PluginOutcome::Review { offer: None, .. } => {}
        other => panic!("expected a review with no offer, got {other:?}"),
    }
    for made_up in [99, offer] {
        assert_eq!(
            confirm(&mut client, made_up),
            refusal(PluginRefusalCode::Expired)
        );
    }
    assert!(host.commits_asked().is_empty());
    assert!(server.audit.lines().is_empty());
}

#[test]
fn a_confirm_sends_only_the_offer() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let offer = preview(&mut client);
    assert!(is_done(&confirm(&mut client, offer)));
    assert_eq!(
        host.commits_asked(),
        [PluginHelperAction::Commit {
            of: starter(),
            digest: "digest-1".into(),
        }]
    );
    assert!(host
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|call| call.version == PROTOCOL_VERSION));
}

#[test]
fn an_expired_offer_is_refused() {
    let host = Arc::new(Scripted::default());
    let server = start(
        &host,
        ServeOptions {
            plugin_offer_ttl: Duration::ZERO,
            ..ServeOptions::default()
        },
    );
    let mut client = client(&server);
    let offer = preview(&mut client);
    assert_eq!(
        confirm(&mut client, offer),
        refusal(PluginRefusalCode::Expired)
    );
    assert_eq!(host.asked(), 1, "the helper was not called for the confirm");
}

#[test]
fn an_offer_works_once_on_its_connection() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut first = client(&server);
    let mut second = client(&server);
    let replaced = preview(&mut first);
    let offer = preview(&mut first);
    assert_ne!(replaced, offer);
    let expired = refusal(PluginRefusalCode::Expired);
    assert_eq!(confirm(&mut first, replaced), expired);
    assert_eq!(confirm(&mut second, offer), expired);

    send(&mut first, 3, "host-b", PluginOp::Confirm { offer });
    assert_eq!(
        answer(&mut first, 3),
        refusal(PluginRefusalCode::Unavailable)
    );
    assert!(host.commits_asked().is_empty());

    assert!(is_done(&confirm(&mut first, offer)));
    assert_eq!(confirm(&mut first, offer), expired);
    assert_eq!(host.commits_asked().len(), 1);
}

#[test]
fn commits_run_one_at_a_time() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut first = client(&server);
    let mut second = client(&server);
    let one = preview(&mut first);
    let two = preview(&mut second);

    let held = host.hold_next();
    send(&mut first, 2, "host-a", PluginOp::Confirm { offer: one });
    held.wait();
    assert_eq!(confirm(&mut second, two), refusal(PluginRefusalCode::Busy));
    // Reads from another connection are not held up by the commit.
    assert!(matches!(
        ask(&mut second, 3, PluginOp::List {}),
        PluginOutcome::Listed { .. }
    ));
    assert_eq!(host.commits_asked().len(), 1);
    held.release();
    assert!(is_done(&answer(&mut first, 2)));

    assert!(is_done(&confirm(&mut second, two)));
    assert_eq!(host.commits_asked().len(), 2);
}

#[test]
fn busy_keeps_the_offer() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let offer = preview(&mut client);
    let busy = refusal(PluginRefusalCode::Busy);

    // The daemon's own answer: this connection still has a request in flight.
    let held = host.hold_next();
    send(&mut client, 3, "host-a", PluginOp::List {});
    held.wait();
    assert_eq!(confirm(&mut client, offer), busy);
    assert_eq!(
        ask(&mut client, 4, PluginOp::Preview { of: starter() }),
        busy
    );
    held.release();
    assert!(matches!(
        answer(&mut client, 3),
        PluginOutcome::Listed { .. }
    ));

    // The helper's answer: another command holds a lock.
    host.commits
        .lock()
        .unwrap()
        .push_back(reply(busy.clone(), None));
    assert_eq!(confirm(&mut client, offer), busy);
    assert!(is_done(&confirm(&mut client, offer)));
    assert_eq!(
        confirm(&mut client, offer),
        refusal(PluginRefusalCode::Expired)
    );
    assert_eq!(host.commits_asked().len(), 2);
    let lines = server.audit.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains(" outcome=refused "), "{lines:?}");
    assert!(lines[1].contains(" outcome=done "), "{lines:?}");
}

#[test]
fn a_commit_outlives_its_client() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    let mut watcher = client(&server);
    watcher.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(9),
        space: server.space.0.clone(),
    }));
    let mut leaving = client(&server);
    let offer = preview(&mut leaving);
    let held = host.hold_next();
    send(&mut leaving, 2, "host-a", PluginOp::Confirm { offer });
    held.wait();
    let before = server.server.stats().connections();
    drop(leaving);
    assert!(combined::testing::wait_until(ANSWER_WAIT, || server
        .server
        .stats()
        .connections()
        < before));
    // What the watch itself brings has arrived once the stream is quiet.
    while watcher.recv_within(Duration::from_millis(500)).is_some() {}
    assert!(server.audit.lines().is_empty());
    held.release();

    let line = server.wait_audit(|line| line.starts_with("plugin install "));
    assert!(line.ends_with(" outcome=done origin=user"), "{line}");
    loop {
        if let DaemonMessage::Panels(panels) = watcher.recv() {
            assert_eq!(panels.space, server.space.0);
            break;
        }
    }
    let mut next = client(&server);
    let offer = preview(&mut next);
    assert!(is_done(&confirm(&mut next, offer)));
}

#[test]
fn a_commit_with_no_valid_reply_is_unknown_and_sent_once() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let cases = [
        (
            Err(PluginHostError::NoAnswer),
            PluginOutcome::Unknown {},
            "unknown",
        ),
        (
            Err(PluginHostError::NoReply),
            PluginOutcome::Unknown {},
            "unknown",
        ),
        // A review is no answer to a commit.
        (
            review(install(Vec::new()), None),
            PluginOutcome::Unknown {},
            "unknown",
        ),
        (
            Err(PluginHostError::Mismatch),
            refusal(PluginRefusalCode::UpdateCombine),
            "refused",
        ),
        (
            Err(PluginHostError::Unavailable),
            refusal(PluginRefusalCode::Unavailable),
            "refused",
        ),
    ];
    for (sent, (helper, expected, audited)) in cases.into_iter().enumerate() {
        host.commits.lock().unwrap().push_back(helper);
        let offer = preview(&mut client);
        assert_eq!(confirm(&mut client, offer), expected);
        assert_eq!(host.commits_asked().len(), sent + 1);
        let line = server.audit.lines().pop().unwrap();
        assert!(line.contains(&format!(" outcome={audited} ")), "{line}");
        assert_eq!(
            confirm(&mut client, offer),
            refusal(PluginRefusalCode::Expired)
        );
    }
}

#[test]
fn a_read_with_no_valid_reply_is_unavailable() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    for (helper, code) in [
        (PluginHostError::NoAnswer, PluginRefusalCode::Unavailable),
        (PluginHostError::Unavailable, PluginRefusalCode::Unavailable),
        (PluginHostError::NoReply, PluginRefusalCode::UpdateCombine),
        (PluginHostError::Mismatch, PluginRefusalCode::UpdateCombine),
    ] {
        host.previews.lock().unwrap().push_back(Err(helper));
        assert_eq!(
            ask(&mut client, 1, PluginOp::Preview { of: starter() }),
            refusal(code),
            "{helper:?}"
        );
    }
}

#[test]
fn a_confirm_is_audited_from_its_review_without_values() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let mut server_source = source(SourceKind::Mcp, "linear", SourceState::Approve);
    server_source.tools = vec![tool("list_issues", false), tool("get_issue", false)];
    let mut added = source(SourceKind::Mcp, "tracker", SourceState::AddTools);
    added.tools = vec![tool("old", true), tool("new one", false)];
    host.previews.lock().unwrap().push_back(review(
        install(vec![
            source(SourceKind::Cli, "gh", SourceState::Replace),
            source(SourceKind::Cli, "kept", SourceState::Approved),
            source(SourceKind::Cli, "absent", SourceState::Missing),
            server_source,
            added,
        ]),
        Some("digest-1"),
    ));
    let offer = preview(&mut client);
    assert!(is_done(&confirm(&mut client, offer)));

    let project = PluginTarget {
        name: "github".into(),
        scope: PluginHome::Project {
            path: "/work/a b".into(),
        },
    };
    host.previews
        .lock()
        .unwrap()
        .push_back(review(uninstall(project.clone()), Some("digest-2")));
    host.commits.lock().unwrap().push_back(reply(
        PluginOutcome::Partial {
            message: "The record was removed, but its files couldn't be deleted.".into(),
            plugin_changed: true,
            sources_changed: false,
        },
        None,
    ));
    let offer = preview_of(&mut client, PluginPreview::Uninstall { target: project });
    confirm(&mut client, offer);

    assert_eq!(
        server.audit.lines(),
        [
            "plugin install name=github release=2.2.1 scope=host hash=abc123 outcome=done origin=user",
            "source approve kind=cli label=gh plugin=github outcome=done origin=user",
            "source approve kind=mcp label=linear tools=list_issues,get_issue plugin=github outcome=done origin=user",
            "source approve kind=mcp label=tracker tools=\"new one\" plugin=github outcome=done origin=user",
            "plugin uninstall name=github release=2.2.1 scope=project:\"/work/a b\" outcome=partial origin=user",
        ]
    );
}

#[test]
fn a_target_reaches_the_helper_and_the_client_as_it_was_sent() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let target = PluginTarget {
        name: "github".into(),
        scope: PluginHome::Project {
            path: "/work//a b/./c/../".into(),
        },
    };
    let mut installed = install(Vec::new());
    if let PluginReview::Install { target: shown, .. } = &mut installed {
        shown.clone_from(&target);
    }
    let sources = PluginReview::Sources {
        target: target.clone(),
        release: "2.2.1".into(),
        sources: Vec::new(),
    };
    for (of, shown) in [
        (
            PluginPreview::Starter {
                target: target.clone(),
            },
            installed,
        ),
        (
            PluginPreview::Sources {
                target: target.clone(),
            },
            sources,
        ),
        (
            PluginPreview::Uninstall {
                target: target.clone(),
            },
            uninstall(target.clone()),
        ),
    ] {
        host.previews
            .lock()
            .unwrap()
            .push_back(review(shown.clone(), Some("digest-1")));
        let offer = match ask(&mut client, 1, PluginOp::Preview { of: of.clone() }) {
            PluginOutcome::Review {
                offer: Some(offer),
                review,
                ..
            } => {
                assert_eq!(*review, shown);
                offer
            }
            other => panic!("expected an offer, got {other:?}"),
        };
        assert!(is_done(&confirm(&mut client, offer)));
        let calls = host.calls.lock().unwrap();
        let [.., previewed, committed] = &calls[..] else {
            panic!("expected a preview and a commit");
        };
        assert_eq!(
            previewed.action,
            PluginHelperAction::Preview { of: of.clone() }
        );
        assert_eq!(
            committed.action,
            PluginHelperAction::Commit {
                of,
                digest: "digest-1".into(),
            }
        );
    }
}

#[test]
fn a_read_is_never_answered_as_a_commit() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let partial = PluginOutcome::Partial {
        message: "half".into(),
        plugin_changed: true,
        sources_changed: false,
    };
    for outcome in [PluginOutcome::Unknown {}, partial] {
        for helper in [reply(outcome.clone(), Some("digest-1")), done()] {
            host.previews.lock().unwrap().push_back(helper);
            assert_eq!(
                ask(&mut client, 1, PluginOp::Preview { of: starter() }),
                refusal(PluginRefusalCode::Unavailable)
            );
            host.lists
                .lock()
                .unwrap()
                .push_back(reply(outcome.clone(), None));
            assert_eq!(
                ask(&mut client, 2, PluginOp::List {}),
                refusal(PluginRefusalCode::Unavailable)
            );
        }
    }
    assert!(host.commits_asked().is_empty());
}

/// A folder install approves nothing, whatever its review says about the plugin's sources.
#[test]
fn a_folder_install_audits_no_source_approval() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let mut changed = source(SourceKind::Mcp, "linear", SourceState::ApproveChanged);
    changed.tools = vec![tool("list_issues", false)];
    let mut lacking = source(SourceKind::Mcp, "tracker", SourceState::AddTools);
    lacking.tools = vec![tool("get_issue", false)];
    host.previews.lock().unwrap().push_back(review(
        install(vec![
            source(SourceKind::Cli, "gh", SourceState::Approve),
            changed,
            lacking,
        ]),
        Some("digest-1"),
    ));
    let offer = preview_of(
        &mut client,
        PluginPreview::Folder {
            folder: "/work/plugin".into(),
        },
    );
    assert!(is_done(&confirm(&mut client, offer)));
    assert_eq!(
        server.audit.lines(),
        ["plugin install name=github release=2.2.1 scope=host hash=abc123 outcome=done origin=user"]
    );
}

#[test]
fn an_audit_line_claims_only_what_its_commit_did() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let partial = |plugin_changed, sources_changed| {
        reply(
            PluginOutcome::Partial {
                message: "half".into(),
                plugin_changed,
                sources_changed,
            },
            None,
        )
    };
    let approving = || vec![source(SourceKind::Cli, "gh", SourceState::Approve)];
    // Every tool it declares is approved already, so there is nothing to add.
    let mut nothing_to_add = source(SourceKind::Mcp, "linear", SourceState::AddTools);
    nothing_to_add.tools = vec![tool("list_issues", true)];
    let acting = |action, sources| {
        let mut shown = install(sources);
        if let PluginReview::Install { action: set, .. } = &mut shown {
            *set = action;
        }
        shown
    };
    let sources_of = PluginPreview::Sources { target: target() };
    let sources = PluginReview::Sources {
        target: target(),
        release: "2.2.1".into(),
        sources: approving(),
    };
    const INSTALL: &str = "plugin install name=github release=2.2.1 scope=host hash=abc123";
    const GRANT: &str = "source approve kind=cli label=gh plugin=github";
    let line = |text: &str, outcome: &str| format!("{text} outcome={outcome} origin=user");
    for (of, shown, commit, expected) in [
        (
            starter(),
            install(approving()),
            partial(true, false),
            vec![line(INSTALL, "partial"), line(GRANT, "refused")],
        ),
        (
            starter(),
            install(approving()),
            partial(false, true),
            vec![line(INSTALL, "refused"), line(GRANT, "partial")],
        ),
        (
            sources_of,
            sources,
            partial(false, false),
            vec![line(GRANT, "refused")],
        ),
        (
            starter(),
            acting(InstallAction::Repair {}, approving()),
            done(),
            vec![line(INSTALL, "done")],
        ),
        (
            starter(),
            acting(InstallAction::UpToDate {}, approving()),
            done(),
            vec![line(GRANT, "done")],
        ),
        (
            starter(),
            install(vec![nothing_to_add]),
            done(),
            vec![line(INSTALL, "done")],
        ),
    ] {
        let before = server.audit.lines().len();
        host.previews
            .lock()
            .unwrap()
            .push_back(review(shown, Some("digest-1")));
        host.commits.lock().unwrap().push_back(commit);
        let offer = preview_of(&mut client, of);
        confirm(&mut client, offer);
        assert_eq!(server.audit.lines()[before..], expected);
    }
}

#[test]
fn a_review_of_another_kind_gets_no_offer() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let of = PluginPreview::Uninstall { target: target() };
    host.previews
        .lock()
        .unwrap()
        .push_back(review(install(Vec::new()), Some("digest-1")));
    assert!(matches!(
        ask(&mut client, 1, PluginOp::Preview { of }),
        PluginOutcome::Review { offer: None, .. }
    ));
}

#[test]
fn answered_requests_do_not_count_against_the_unread_limit() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    let mut client = client(&server);
    let limit = ServeOptions::default().watch_answer_limit as u64;
    for request in 0..limit * 3 {
        // Answers from the helper and from the daemon alone are both counted.
        assert!(matches!(
            ask(&mut client, request, PluginOp::List {}),
            PluginOutcome::Listed { .. }
        ));
        assert_eq!(
            ask(&mut client, request, PluginOp::Confirm { offer: 0 }),
            refusal(PluginRefusalCode::Expired)
        );
    }
}

#[test]
fn a_connection_that_became_an_mcp_channel_gets_no_reply() {
    let host = Arc::new(Scripted::default());
    let server = server(&host);
    server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    let mut client = client(&server);
    let offer = preview(&mut client);
    let held = host.hold_next();
    send(&mut client, 2, "host-a", PluginOp::Confirm { offer });
    held.wait();
    client.send(&ClientMessage::McpOpen(McpOpen {
        request: RequestId(3),
        caller: McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(server.space.0.clone()),
            agent_socket: None,
            agent_program: None,
        },
    }));
    assert!(matches!(client.recv(), DaemonMessage::McpOpened(_)));
    held.release();
    server.wait_audit(|line| line.starts_with("plugin install "));
    assert_eq!(client.recv_within(Duration::from_millis(500)), None);
}

#[test]
fn a_stopping_daemon_stops_its_helpers() {
    let host = Arc::new(Scripted::default());
    let mut server = server(&host);
    // A stop before the daemon serves builds nothing to stop.
    preview(&mut client(&server));
    assert_eq!(host.shutdowns.load(Ordering::SeqCst), 0);
    assert!(server.server.shutdown().is_none());
    assert_eq!(host.shutdowns.load(Ordering::SeqCst), 1);
}
