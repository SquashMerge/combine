//! The look service: Combine's own settings file, and the herdr report with its watcher.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::herdr::{HerdrHome, HerdrReport, HerdrStatus};
use super::settings::AppSettings;
use super::store::{SettingsStore, SettingsView, StoreError, FILE_NAME};
use super::watch::{HerdrWatcher, Poller, HERDR_POLL_INTERVAL};

/// Where a changed herdr report goes. Called from the watcher thread.
pub trait LookSink: Send + Sync {
    fn herdr_look_changed(&self, report: &HerdrReport);
}

pub struct LookService {
    store: SettingsStore,
    herdr: Arc<Mutex<HerdrReport>>,
    watcher: Mutex<Option<HerdrWatcher>>,
}

fn absent(display: String) -> HerdrReport {
    HerdrReport {
        revision: 1,
        status: HerdrStatus::Absent,
        home: display,
        detail: None,
        look: None,
    }
}

impl LookService {
    /// Reads herdr's folder now (revision 1), then watches it. With no herdr home the report is
    /// absent and no thread starts. `data_dir` holds Combine's own `settings.json`.
    pub fn start(
        data_dir: &Path,
        herdr_home: Option<HerdrHome>,
        sink: Arc<dyn LookSink>,
    ) -> LookService {
        LookService::start_polling(data_dir, herdr_home, sink, HERDR_POLL_INTERVAL)
    }

    fn start_polling(
        data_dir: &Path,
        herdr_home: Option<HerdrHome>,
        sink: Arc<dyn LookSink>,
        interval: Duration,
    ) -> LookService {
        let store = SettingsStore::new(data_dir.join(FILE_NAME));
        let Some(home) = herdr_home else {
            return LookService {
                store,
                herdr: Arc::new(Mutex::new(absent(String::new()))),
                watcher: Mutex::new(None),
            };
        };
        let poller = Poller::new(home);
        let herdr = Arc::new(Mutex::new(poller.report().clone()));
        let latest = herdr.clone();
        let watcher = HerdrWatcher::start(poller, interval, move |report| {
            // Held while the sink runs, so a reader never sees a report older than one sent.
            let mut held = latest.lock().unwrap_or_else(PoisonError::into_inner);
            *held = report;
            sink.herdr_look_changed(&held);
        });
        let watcher = match watcher {
            Ok(watcher) => Some(watcher),
            Err(e) => {
                eprintln!("combine: could not start the herdr look watcher: {e}");
                None
            }
        };
        LookService {
            store,
            herdr,
            watcher: Mutex::new(watcher),
        }
    }

    /// Reads the settings file again, so an edit made outside Combine shows.
    pub fn app_settings(&self) -> SettingsView {
        self.store.load()
    }

    /// Saves settings built on the snapshot `base` names, and returns the new base.
    pub fn set_app_settings(
        &self,
        settings: &AppSettings,
        overwrite_invalid: bool,
        base: u64,
    ) -> Result<u64, StoreError> {
        self.store.save(settings, overwrite_invalid, base)
    }

    pub fn herdr_look(&self) -> HerdrReport {
        self.herdr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops the watcher thread and waits for it. Later calls do nothing.
    pub fn stop(&self) {
        let watcher = self
            .watcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(watcher) = watcher {
            watcher.stop();
        }
    }
}

impl Drop for LookService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::super::testing::{write, TestDir};
    use super::*;

    struct Channel(Mutex<mpsc::Sender<HerdrReport>>);

    impl LookSink for Channel {
        fn herdr_look_changed(&self, report: &HerdrReport) {
            let _ = self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .send(report.clone());
        }
    }

    fn sink() -> (Arc<Channel>, mpsc::Receiver<HerdrReport>) {
        let (sent, received) = mpsc::channel();
        (Arc::new(Channel(Mutex::new(sent))), received)
    }

    #[test]
    fn no_herdr_home_reports_absent_and_starts_no_thread() {
        let dir = TestDir::new();
        let (sink, _received) = sink();
        let service = LookService::start(dir.path(), None, sink);
        let report = service.herdr_look();
        assert_eq!(report.status, HerdrStatus::Absent);
        assert_eq!((report.revision, report.home.as_str()), (1, ""));
        assert!(service.watcher.lock().expect("lock").is_none());
        service.stop();
    }

    #[test]
    fn the_first_read_is_synchronous_and_a_change_is_published() {
        let dir = TestDir::new();
        let herdr = dir.path().join("herdr");
        write(&herdr, "settings.json", r#"{"font_size": 14}"#);
        let home = HerdrHome {
            path: herdr.clone(),
            display: "~/herdr".to_string(),
        };
        let (sink, received) = sink();
        let service =
            LookService::start_polling(dir.path(), Some(home), sink, Duration::from_millis(5));
        let first = service.herdr_look();
        assert_eq!((first.revision, first.status), (1, HerdrStatus::Present));
        assert_eq!(first.home, "~/herdr");

        write(&herdr, "settings.json", r#"{"font_size": 18.5}"#);
        let changed = received
            .recv_timeout(Duration::from_secs(30))
            .expect("a change");
        assert_eq!(changed.revision, 2);
        assert_eq!(service.herdr_look(), changed);
        service.stop();
        service.stop();
    }

    #[test]
    fn settings_are_read_again_on_every_call() {
        let dir = TestDir::new();
        let (sink, _received) = sink();
        let service = LookService::start(dir.path(), None, sink);
        let first = service.app_settings();
        assert_eq!(first.settings, AppSettings::empty());
        let saved = AppSettings {
            font_size: Some(17.0),
            ..AppSettings::empty()
        };
        service
            .set_app_settings(&saved, false, first.base)
            .expect("save");
        write(dir.path(), FILE_NAME, r#"{"version": 1, "font_size": 20}"#);
        assert_eq!(service.app_settings().settings.font_size, Some(20.0));
        write(dir.path(), FILE_NAME, "{");
        let invalid = service.app_settings();
        assert!(invalid.error.is_some());
        assert_eq!(
            service.set_app_settings(&saved, false, invalid.base),
            Err(StoreError::Invalid)
        );
    }
}
