//! Tauri commands and the event sink for host state.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, State};

use crate::hosts::dock::{blocked_count, DockBadge, DockStep};
use crate::hosts::model::HostsSnapshot;
use crate::hosts::service::{HostsService, SnapshotSink};

/// The event the webview listens on for every new hosts snapshot.
pub const HOSTS_EVENT: &str = "hosts-changed";

/// Publishes each snapshot to the webview as a `hosts-changed` event, and hands the blocked
/// count to the dock thread. `publish` runs under the registry lock, so it only sends.
pub struct TauriSink {
    app: AppHandle,
    dock: mpsc::Sender<u32>,
}

impl SnapshotSink for TauriSink {
    fn publish(&self, snapshot: &HostsSnapshot) {
        if let Err(err) = self.app.emit(HOSTS_EVENT, snapshot) {
            eprintln!("could not emit {HOSTS_EVENT}: {err}");
        }
        let _ = self.dock.send(blocked_count(snapshot));
    }
}

/// Sets the dock badge from the counts `publish` sends, at most once per
/// [`crate::hosts::dock::DOCK_INTERVAL_MS`] and always ending on the latest count. Exits when
/// the sink is dropped.
fn dock_loop(app: AppHandle, counts: mpsc::Receiver<u32>) {
    let start = Instant::now();
    let now_ms = || u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut badge = DockBadge::default();
    let mut wait_until: Option<u64> = None;
    loop {
        let received = match wait_until {
            None => counts.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => counts.recv_timeout(Duration::from_millis(at.saturating_sub(now_ms()))),
        };
        match received {
            Ok(count) => badge.want(count),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while let Ok(count) = counts.try_recv() {
            badge.want(count);
        }
        wait_until = match badge.step(now_ms()) {
            DockStep::Set(count) => {
                let main = app.clone();
                if app
                    .run_on_main_thread(move || set_badge(&main, count))
                    .is_err()
                {
                    return;
                }
                None
            }
            DockStep::WaitUntil(at) => Some(at),
            DockStep::Idle => None,
        };
    }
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

/// The sink the hosts service publishes through: each snapshot becomes a `hosts-changed` event.
pub fn sink(handle: AppHandle) -> Arc<dyn SnapshotSink> {
    let (dock, counts) = mpsc::channel();
    let app = handle.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("dock-badge".into())
        .spawn(move || dock_loop(app, counts))
    {
        eprintln!("combine: could not start the dock badge thread: {err}");
    }
    Arc::new(TauriSink { app: handle, dock })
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
