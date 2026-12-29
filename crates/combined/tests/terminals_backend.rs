#![cfg(feature = "test-support")]
//! `terminals` snapshots name the backend and its instance.

mod common;
mod daemon_support;

use std::sync::Arc;

use combine_protocol::{
    Attach, BackendInfo, ClientMessage, DaemonMessage, ErrorCode, RequestId, WatchTerminals,
};
use combined::core::{ListChange, TerminalList};
use combined::ports::TerminalBackend;
use combined::rpc::ServeOptions;
use combined::testing::{FakeBackend, FakeConfig};
use common::{request_options, spawn_spec, FakeGitProbe};
use daemon_support::{fake_server, work_dir, DaemonPaths, ShortTempDir, WireClient};

#[test]
fn watch_terminals_names_the_backend_and_its_instance() {
    let scratch = ShortTempDir::new();
    let (backend, _control) = FakeBackend::new(FakeConfig::default());
    let _server = fake_server(
        &scratch,
        "d",
        Arc::clone(&backend),
        "5b0c1f3e-6a3d-4c52-9d0e-2f7a1b8c4d90",
        ServeOptions::default(),
    );
    let (mut client, _) = WireClient::open(&DaemonPaths::in_scratch(&scratch, "d").socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    let DaemonMessage::Terminals(snapshot) = client.recv() else {
        panic!("the first message answers the watch");
    };
    assert_eq!(snapshot.request, Some(RequestId(1)));
    assert_eq!(
        snapshot.backend,
        BackendInfo {
            id: "fake".to_string(),
            instance: Some("fake-core".to_string()),
            version: Some("0.0.1".to_string()),
        }
    );
    // About Combine shows both.
    let own = Some(env!("CARGO_PKG_VERSION"));
    assert_eq!(snapshot.daemon_version.as_deref(), own);
}

#[test]
fn every_snapshot_names_the_backend_the_list_was_made_for() {
    let backend = BackendInfo {
        id: "fake".to_string(),
        instance: None,
        version: None,
    };
    let mut list = TerminalList::new(Box::new(FakeGitProbe::default()), backend.clone());
    assert_eq!(list.snapshot(None).backend, backend);
    list.apply_list(&[]);
    assert_eq!(list.snapshot(Some(RequestId(3))).backend, backend);
}

#[test]
fn a_backend_that_came_back_as_another_release_is_told_of() {
    let backend = common::fake_backend_info();
    let mut list = TerminalList::new(Box::new(FakeGitProbe::default()), backend.clone());
    list.set_backend_version(backend.version);
    assert_eq!(list.take_change(), ListChange::None);
    let newer = Some("0.0.2".to_string());
    list.set_backend_version(newer.clone());
    assert_eq!(list.take_change(), ListChange::Terminals);
    assert_eq!(list.snapshot(None).backend.version, newer);
}

/// Nothing changed but the release, and there is no terminal: a watching app still hears of it.
#[test]
fn a_new_release_reaches_a_watching_app() {
    let scratch = ShortTempDir::new();
    let (backend, control) = FakeBackend::new(FakeConfig::default());
    let _server = fake_server(&scratch, "d", backend, "host-a", ServeOptions::default());
    let (mut client, _) = WireClient::open(&DaemonPaths::in_scratch(&scratch, "d").socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    assert!(matches!(client.recv(), DaemonMessage::Terminals(_)));
    control.become_release("0.0.2");
    let DaemonMessage::Terminals(told) = client.recv() else {
        panic!("a snapshot says so");
    };
    assert_eq!(told.request, None);
    assert_eq!(told.backend.version.as_deref(), Some("0.0.2"));
    assert!(told.terminals.is_empty());
}

/// The server tells core its backend's instance, so a pinned panel's attach is checked against
/// the backend that would open it.
#[test]
fn an_attach_is_checked_against_the_served_backend_instance() {
    let scratch = ShortTempDir::new();
    let (backend, _control) = FakeBackend::new(FakeConfig::default());
    let _server = fake_server(
        &scratch,
        "d",
        Arc::clone(&backend),
        "5b0c1f3e-6a3d-4c52-9d0e-2f7a1b8c4d90",
        ServeOptions::default(),
    );
    let work = work_dir(&scratch);
    let term =
        futures::executor::block_on(backend.spawn(spawn_spec(work.to_str().unwrap(), 80, 24)))
            .unwrap();
    let (mut client, _) = WireClient::open(&DaemonPaths::in_scratch(&scratch, "d").socket);
    let attach = |request: u64, instance: &str| {
        ClientMessage::Attach(Attach {
            request: RequestId(request),
            terminal: term.clone(),
            options: request_options(80, 24, false),
            instance: Some(instance.to_string()),
        })
    };

    client.send(&attach(1, "another-core"));
    let DaemonMessage::Error(error) = client.recv() else {
        panic!("an attach naming another instance is refused");
    };
    assert_eq!(error.code, ErrorCode::BackendMismatch);
    assert_eq!(error.request, Some(RequestId(1)));

    client.send(&attach(2, "fake-core"));
    let DaemonMessage::Attached(attached) = client.recv() else {
        panic!("an attach naming the backend's own instance is answered");
    };
    assert_eq!(attached.request, RequestId(2));
}
