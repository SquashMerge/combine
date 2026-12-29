//! One Combine at a time has the web pages: their data, and the lists that say whose it is. It
//! holds a lock on a file beside them for as long as it runs. The system frees the lock when the
//! program ends, however it does.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::super::address::StoreId;
use super::super::engine::{
    AppContent, AppEngine, Engine, EngineEvent, Go, NotSupported, OpenError, PageContent, Place,
    Rested, ViewEvent, ViewId,
};
use super::super::results::News;
use super::super::sdk::{Answer, Theme};
use super::super::service::EngineReports;

/// The right to the pages' folder. It isn't handed to the programs this one starts.
#[derive(Debug)]
pub struct Owned(#[allow(dead_code)] File);

/// Takes the pages' `folder`, or says why not. One that ends just now is waited for, for `patience`.
pub fn own(folder: &Path, patience: Duration) -> Result<Owned, String> {
    let failed = |error: std::io::Error| format!("The web pages' folder can't be used: {error}");
    std::fs::create_dir_all(folder).map_err(failed)?;
    // Never deleted: two programs could then hold a lock on two files of that name.
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join("lock"))
        .map_err(failed)?;
    let end = Instant::now() + patience;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Owned(file)),
            Err(TryLockError::Error(error)) => return Err(failed(error)),
            Err(TryLockError::WouldBlock) if Instant::now() < end => {
                sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => {
                let text = "Another Combine is running and has the web pages. Quit it, then \
                            start this one again.";
                return Err(text.to_owned());
            }
        }
    }
}

/// Opens nothing, and says why.
pub struct Refusing {
    pub why: String,
    pub reports: EngineReports,
}

impl Refusing {
    fn refuse(&self, view: ViewId) {
        let error = OpenError::Engine(self.why.clone());
        self.reports
            .send(EngineEvent::View(view, ViewEvent::NotOpened(error)));
    }
}

impl Engine for Refusing {
    fn supported(&self) -> Result<(), NotSupported> {
        Ok(())
    }
    fn refuses(&self) -> Option<String> {
        Some(self.why.clone())
    }
    fn open(&self, view: ViewId, _: PageContent, _: Place, _: bool) {
        self.refuse(view);
    }
    fn place(&self, _: ViewId, _: Place) {}
    fn show(&self, _: ViewId, _: bool) {}
    fn focus(&self, _: Option<ViewId>) {}
    fn close(&self, view: ViewId) {
        self.reports.send(EngineEvent::Closed(view));
    }
    fn leave(&self, view: ViewId, _: Option<Rested>) {
        self.reports
            .send(EngineEvent::View(view, ViewEvent::Gone(true)));
    }
    fn answer(&self, _: ViewId, _: u64, _: Answer) {}
    fn news(&self, _: ViewId, _: News) {}
    fn theme(&self, _: Theme) {}
    fn delete(&self, store: StoreId) {
        self.reports.send(EngineEvent::Deleted(store, false));
    }
}

impl AppEngine for Refusing {
    fn open_app(&self, view: ViewId, _: AppContent, _: Place, _: bool) {
        self.refuse(view);
    }
    fn go(&self, _: ViewId, _: Go) {}
    fn lead(&self, _: ViewId, _: String, _: u64) {}
}

#[cfg(test)]
mod tests {
    use super::super::super::service::PagesQueue;
    use super::*;

    #[test]
    fn one_at_a_time_has_the_folder() {
        let temp = combined::testing::ShortTempDir::new();
        let folder = temp.path().join("pages");
        let first = own(&folder, Duration::ZERO).expect("the first has it");
        let refused = own(&folder, Duration::from_millis(100)).expect_err("the second hasn't");
        assert!(refused.starts_with("Another Combine is running and has the web pages."));
        let ends = std::thread::spawn(move || {
            sleep(Duration::from_millis(200));
            drop(first);
        });
        // The one before is just about to end.
        own(&folder, Duration::from_secs(10)).expect("it is free again");
        ends.join().expect("the end");
        std::fs::write(temp.path().join("file"), "").expect("a file");
        let refused = own(&temp.path().join("file"), Duration::ZERO).expect_err("no folder");
        assert!(refused.starts_with("The web pages' folder can't be used: "));
    }

    #[test]
    fn without_the_folder_a_page_and_an_app_say_why_and_nothing_is_deleted() {
        let queue = PagesQueue::default();
        let reports = queue.engine();
        let why = "as if".to_owned();
        let engine = Refusing { why, reports };
        engine.refuse(ViewId(1));
        let error = OpenError::Engine("as if".to_owned());
        let said = EngineEvent::View(ViewId(1), ViewEvent::NotOpened(error));
        assert_eq!(queue.reported(), Some(said));
        assert_eq!(engine.refuses().as_deref(), Some("as if"));
        engine.delete(StoreId([1; 16]));
        let said = EngineEvent::Deleted(StoreId([1; 16]), false);
        assert_eq!(queue.reported(), Some(said));
    }
}
