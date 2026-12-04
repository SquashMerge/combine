#![cfg(feature = "test-support")]
//! Which spaces the daemon counts as in use, so a space nothing uses holds its interval and
//! event-triggered loader runs: listed, watched by a client, the space of an open MCP channel
//! or of a subscription. The scheduler's own tests cover what holding means.

mod common;
mod daemon_support;
mod panel_support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, RequestId, TermId, UnwatchLayout, WatchLayout, WatchTerminals,
};
use combined::model::{SpaceId, TermGroup};
use daemon_support::WireClient;
use panel_support::{PanelServer, PanelServerConfig};

/// A server with a terminal in its project folder, in a group, and a second folder.
fn grouped() -> (PanelServer, TermId, PathBuf) {
    let server = PanelServer::start(PanelServerConfig::default());
    let other = server.dir.path().join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let term = server.spawn_terminal();
    server.control.set_group(
        &term,
        Some(TermGroup {
            key: "sp1".to_string(),
            space_name: Some("app".to_string()),
            tab_name: Some("shell".to_string()),
        }),
    );
    wait_placed(&server, &term, &server.space.0);
    (server, term, other)
}

/// Waits until the server lists `term` in `space`, through a client's terminal list only, so no
/// MCP channel keeps a space in use.
fn wait_placed(server: &PanelServer, term: &TermId, space: &str) {
    let (mut client, _) = WireClient::open(&server.socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(9),
    }));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let DaemonMessage::Terminals(list) = client.recv() {
            if list
                .spaces
                .iter()
                .any(|listed| listed.id == space && listed.terminals.contains(term))
            {
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{} never listed in {space}",
            term.0
        );
    }
}

/// Waits until the daemon's inactive spaces hold `space` exactly when `inactive` says so.
fn wait_inactive(server: &PanelServer, space: &SpaceId, inactive: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = server.panels.inactive_spaces().unwrap();
        if now.contains(space) == inactive {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{} never became {}: {now:?}",
            space.0,
            if inactive { "inactive" } else { "active" }
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A `cd` away moves the single-tab group: the old folder is no longer used and holds its
/// scheduled runs; coming back makes it used again.
#[test]
fn a_cd_away_makes_the_old_space_inactive_and_coming_back_makes_it_active() {
    let (server, term, other) = grouped();
    let home = server.space.clone();
    let away = SpaceId(other.to_str().unwrap().to_string());
    wait_inactive(&server, &home, false);

    server
        .control
        .set_foreground_cwd(&term, Some(other.to_str().unwrap()));
    wait_inactive(&server, &home, true);
    wait_inactive(&server, &away, false);

    server.control.set_foreground_cwd(&term, Some(&home.0));
    wait_inactive(&server, &home, false);
    wait_inactive(&server, &away, true);
}

/// A space a client watches stays in use with no terminal listed in it, until it unwatches.
#[test]
fn a_space_a_client_watches_stays_active_with_no_terminals() {
    let (server, term, other) = grouped();
    let home = server.space.clone();
    let (mut client, _) = WireClient::open(&server.socket);
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(1),
        space: home.0.clone(),
    }));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(client.recv(), DaemonMessage::Layout(_)) {
        assert!(Instant::now() < deadline, "no layout");
    }

    server
        .control
        .set_foreground_cwd(&term, Some(other.to_str().unwrap()));
    wait_inactive(
        &server,
        &SpaceId(other.to_str().unwrap().to_string()),
        false,
    );
    std::thread::sleep(Duration::from_millis(100));
    wait_inactive(&server, &home, false);

    client.send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    wait_inactive(&server, &home, true);
}
