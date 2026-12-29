//! Tauri commands and the event sink for host state.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::hosts::dock::{badge_count, run_dock, Wanted};
use crate::hosts::model::HostsSnapshot;
use crate::hosts::service::{HostsService, SnapshotSink};

/// The event the webview listens on for every new hosts snapshot.
pub const HOSTS_EVENT: &str = "hosts-changed";

/// Publishes each snapshot to the webview as a `hosts-changed` event, and hands the dock thread
/// the count of what needs the user: blocked agents and tracker items that wait for them.
/// Each time a host has connected it also tells the setup of this Mac. `publish` runs under the
/// registry lock, so it only sends.
pub struct TauriSink {
    app: AppHandle,
    dock: mpsc::Sender<Wanted>,
    connected: Connected,
}

struct Connected {
    sender: mpsc::Sender<()>,
    /// How many times the hosts have connected, all together.
    times: AtomicU64,
}

impl Connected {
    fn note(&self, snapshot: &HostsSnapshot) {
        let times = snapshot.hosts.iter().map(|h| h.connection_number.0).sum();
        if self.times.swap(times, Ordering::Relaxed) != times {
            let _ = self.sender.send(());
        }
    }
}

impl SnapshotSink for TauriSink {
    fn publish(&self, snapshot: &HostsSnapshot) {
        if let Err(err) = self.app.emit(HOSTS_EVENT, snapshot) {
            eprintln!("could not emit {HOSTS_EVENT}: {err}");
        }
        let _ = self.dock.send(badge_count(snapshot));
        self.connected.note(snapshot);
    }
}

/// Sets the dock badge from the counts `publish` sends, through [`run_dock`]'s limiter, on the
/// app's main thread. Exits when the sink is dropped, or once the main thread is gone.
fn dock_loop(app: AppHandle, counts: mpsc::Receiver<Wanted>) {
    run_dock(&counts, |count| {
        let main = app.clone();
        let sent = app
            .run_on_main_thread(move || set_badge(&main, count))
            .is_ok();
        if !sent {
            eprintln!("combine: the dock badge stopped: the app's main thread is gone");
        }
        sent
    });
}

#[cfg(target_os = "macos")]
fn set_badge(app: &AppHandle, count: Option<i64>) {
    use tauri::Manager;
    static FAILED: AtomicBool = AtomicBool::new(false);
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if let Err(err) = window.set_badge_count(count) {
        if !FAILED.swap(true, Ordering::Relaxed) {
            eprintln!("combine: could not set the dock badge: {err}");
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn set_badge(_app: &AppHandle, _count: Option<i64>) {
    static NOTED: AtomicBool = AtomicBool::new(false);
    if !NOTED.swap(true, Ordering::Relaxed) {
        eprintln!("combine: the dock badge is shown on macOS only");
    }
}

/// Returns the current snapshot; the webview calls it once at startup, before any event.
#[tauri::command]
pub fn hosts_snapshot(service: State<'_, HostsService>) -> HostsSnapshot {
    service.snapshot()
}

/// Asks a host's supervisor to reconnect now.
#[tauri::command]
pub fn retry_host(service: State<'_, HostsService>, name: String) -> Result<(), String> {
    service.retry(&name).map_err(|err| err.to_string())
}

/// The sink the hosts service publishes through: each snapshot becomes a `hosts-changed` event, and
/// each new connection a message on `connected`.
pub fn sink(handle: AppHandle, connected: mpsc::Sender<()>) -> Arc<dyn SnapshotSink> {
    let (dock, counts) = mpsc::channel();
    let app = handle.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("dock-badge".into())
        .spawn(move || dock_loop(app, counts))
    {
        eprintln!("combine: could not start the dock badge thread: {err}");
    }
    Arc::new(TauriSink {
        app: handle,
        dock,
        connected: Connected {
            sender: connected,
            times: AtomicU64::new(0),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_name_matches_fixture() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/ipc-contract.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        let fixture: serde_json::Value = serde_json::from_str(&text).expect("fixture is JSON");
        assert_eq!(fixture["hostsEvent"], HOSTS_EVENT);
    }

    #[test]
    fn each_new_connection_is_told_once() {
        let snapshot = |times: [u64; 2]| -> HostsSnapshot {
            let host = |times: u64| {
                serde_json::json!({
                    "name": "mini", "hostId": null, "connection": {"kind": "connected"},
                    "spaces": [], "spacesLive": false, "connectionNumber": times.to_string(),
                    "backend": null, "tracker": [], "trackerUnsent": false, "questions": [],
                    "questionsTotal": 0,
                })
            };
            let config = serde_json::json!({"path": "", "error": null});
            let hosts = times.map(host);
            serde_json::from_value(
                serde_json::json!({"revision": "1", "config": config, "hosts": hosts}),
            )
            .unwrap()
        };
        let (sender, told) = mpsc::channel();
        let connected = Connected {
            sender,
            times: AtomicU64::new(0),
        };
        for (times, expected) in [
            ([0, 0], 0),
            ([0, 1], 1),
            ([0, 1], 0),
            ([1, 1], 1),
            ([1, 2], 1),
        ] {
            connected.note(&snapshot(times));
            assert_eq!(told.try_iter().count(), expected, "{times:?}");
        }
    }

    #[test]
    fn the_webview_gains_no_permission() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities/default.json");
        let text = std::fs::read_to_string(path).expect("capability file is readable");
        let capability: serde_json::Value = serde_json::from_str(&text).expect("it is JSON");
        assert_eq!(
            capability["permissions"],
            serde_json::json!(["core:event:allow-listen", "core:event:allow-unlisten"])
        );
    }
}
