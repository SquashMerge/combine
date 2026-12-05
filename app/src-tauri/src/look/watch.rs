//! Reading herdr's folder and noticing when it changes. Reads go through `std::fs` only, and
//! never write. The poller is deterministic: `poll_once` does one check, and the watcher thread
//! only calls it on a timer.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Map, Value};

use super::herdr::{
    look_from, shown_layout, theme_file_names, HerdrHome, HerdrReport, HerdrStatus,
};

pub const HERDR_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Each herdr file is read up to this size.
const MAX_FILE_BYTES: u64 = 1 << 20;

/// What `stat` says about one path. A path that can't be inspected counts as missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub exists: bool,
    pub is_dir: bool,
    pub len: u64,
    pub mtime_ns: i128,
    pub ino: u64,
}

impl Fingerprint {
    pub fn of(path: &Path) -> Fingerprint {
        match fs::metadata(path) {
            Ok(meta) => Fingerprint {
                exists: true,
                is_dir: meta.is_dir(),
                len: meta.len(),
                mtime_ns: i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
                ino: meta.ino(),
            },
            Err(_) => Fingerprint {
                exists: false,
                is_dir: false,
                len: 0,
                mtime_ns: 0,
                ino: 0,
            },
        }
    }
}

fn fingerprints(paths: &[PathBuf]) -> Vec<Fingerprint> {
    paths.iter().map(|path| Fingerprint::of(path)).collect()
}

/// Reads one JSON file that must hold an object. `Ok(None)` means there is no file; an `Err` is
/// the reason it can't be used, ready to show after the relative file name.
fn read_object(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !meta.is_file() {
        return Err("not a regular file".to_string());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("over 1 MiB".to_string());
    }
    let text = String::from_utf8(bytes).map_err(|_| "not UTF-8".to_string())?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        Ok(_) => Err("not a JSON object".to_string()),
        Err(e) => Err(format!("not JSON: {e}")),
    }
}

fn report(home: &HerdrHome, status: HerdrStatus) -> HerdrReport {
    HerdrReport {
        revision: 0,
        status,
        home: home.display.clone(),
        detail: None,
        look: None,
    }
}

/// Reads herdr's folder: the report (revision 0, for the poller to number) and the paths to
/// watch for the next change. A missing folder is `absent`; a `settings.json`, `shared.json` or
/// layout file that exists but can't be used is `unreadable`. A theme file that can't be used
/// is left out of the look.
pub fn read_report(home: &HerdrHome) -> (HerdrReport, Vec<PathBuf>) {
    let mut watch = vec![home.path.clone()];
    if !fs::metadata(&home.path).is_ok_and(|meta| meta.is_dir()) {
        return (report(home, HerdrStatus::Absent), watch);
    }
    let settings_rel = "settings.json";
    let shared_rel = "shared.json";
    let settings = read_object(&home.path.join(settings_rel));
    let shared = read_object(&home.path.join(shared_rel));
    watch.push(home.path.join(settings_rel));
    watch.push(home.path.join(shared_rel));
    let layout = shown_layout(shared.as_ref().ok().and_then(Option::as_ref));
    let layout_rel = format!("layouts/{layout}.json");
    let layout_root = read_object(&home.path.join(&layout_rel));
    watch.push(home.path.join(&layout_rel));
    let failure = [
        (settings_rel, settings.as_ref().err()),
        (shared_rel, shared.as_ref().err()),
        (layout_rel.as_str(), layout_root.as_ref().err()),
    ]
    .into_iter()
    .find_map(|(rel, reason)| reason.map(|reason| format!("{rel}: {reason}")));
    if let Some(detail) = failure {
        let mut unreadable = report(home, HerdrStatus::Unreadable);
        unreadable.detail = Some(detail);
        return (unreadable, watch);
    }
    let settings = settings.ok().flatten().unwrap_or_default();
    let layout_root = layout_root.ok().flatten();
    let mut look = look_from(&settings, layout_root.as_ref(), &layout);
    for name in theme_file_names(look.theme.as_ref()) {
        let path = home.path.join("themes").join(format!("{name}.json"));
        if let Ok(Some(theme)) = read_object(&path) {
            look.themes.insert(name, Value::Object(theme));
        }
        watch.push(path);
    }
    let mut present = report(home, HerdrStatus::Present);
    present.look = Some(look);
    (present, watch)
}

/// Reads the folder and names the paths to watch. Tests swap it to act during a read.
pub type Reader = Box<dyn FnMut(&HerdrHome) -> (HerdrReport, Vec<PathBuf>) + Send>;

/// Notices changes to herdr's folder one check at a time. A change is read only once the
/// fingerprints of the watched paths have held still for one more check, so a file caught
/// half-written isn't read. A read that names paths not watched before (a switched layout, a
/// new theme file) isn't published: those paths haven't had a quiet check yet, so the poller
/// fingerprints them and reads again once they have.
pub struct Poller {
    home: HerdrHome,
    reader: Reader,
    report: HerdrReport,
    watch: Vec<PathBuf>,
    baseline: Vec<Fingerprint>,
    pending: bool,
}

impl Poller {
    /// Reads the folder now: the report is revision 1.
    pub fn new(home: HerdrHome) -> Poller {
        Poller::with_reader(home, Box::new(read_report))
    }

    pub fn with_reader(home: HerdrHome, mut reader: Reader) -> Poller {
        let (mut report, watch) = reader(&home);
        report.revision = 1;
        // The set to watch is only known after this read, so its fingerprints come after it. The
        // first quiet check reads again, which catches an edit made in between.
        let baseline = fingerprints(&watch);
        Poller {
            home,
            reader,
            report,
            watch,
            baseline,
            pending: true,
        }
    }

    pub fn report(&self) -> &HerdrReport {
        &self.report
    }

    /// One check. A fingerprint that differs from the baseline makes a change pending and waits.
    /// A quiet check with a change pending reads, with the fingerprints taken just before the
    /// read as the new baseline, so an edit during the read is seen by the next check. A read
    /// that names a path not watched before is dropped, and the change stays pending until the
    /// new set has been quiet for a check too. Returns the new report, revision up by 1, only
    /// when it differs from the last.
    pub fn poll_once(&mut self) -> Option<HerdrReport> {
        let now = fingerprints(&self.watch);
        if now != self.baseline {
            self.baseline = now;
            self.pending = true;
            return None;
        }
        if !self.pending {
            return None;
        }
        let (mut next, watch) = (self.reader)(&self.home);
        if watch == self.watch {
            self.pending = false;
        } else {
            // The new paths weren't fingerprinted before the read, so the next quiet check reads
            // again. A path not watched before may be half written: what this read saw of it is
            // not published until it has held still for a check.
            let discovered = watch.iter().any(|path| !self.watch.contains(path));
            self.baseline = fingerprints(&watch);
            self.watch = watch;
            if discovered {
                return None;
            }
        }
        next.revision = self.report.revision;
        if next == self.report {
            return None;
        }
        next.revision += 1;
        self.report = next.clone();
        Some(next)
    }
}

/// Runs a [`Poller`] on its own thread, `combine-herdr-look`, once per interval.
pub struct HerdrWatcher {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl HerdrWatcher {
    pub fn start(
        mut poller: Poller,
        interval: Duration,
        mut publish: impl FnMut(HerdrReport) + Send + 'static,
    ) -> io::Result<HerdrWatcher> {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("combine-herdr-look".into())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(interval) {
                    if let Some(next) = poller.poll_once() {
                        publish(next);
                    }
                }
            })?;
        Ok(HerdrWatcher {
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// Stops the thread and waits for it.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for HerdrWatcher {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::super::herdr::HerdrTheme;
    use super::super::testing::{write, TestDir};
    use super::*;

    fn home_in(dir: &TestDir) -> HerdrHome {
        let path = dir.path().join("herdr-home");
        fs::create_dir_all(&path).expect("home");
        HerdrHome {
            display: "~/herdr-home".to_string(),
            path,
        }
    }

    fn look_of(report: &HerdrReport) -> &super::super::herdr::HerdrLook {
        report.look.as_ref().expect("a look")
    }

    /// Polls until a check publishes, or three checks pass: a change, then its read, then the
    /// read again when the first named new paths to watch.
    fn settle(poller: &mut Poller) -> Option<HerdrReport> {
        (0..3).find_map(|_| poller.poll_once())
    }

    #[test]
    fn editing_settings_updates_after_a_quiet_poll() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", r#"{"font_size": 14}"#);
        let mut poller = Poller::new(home.clone());
        assert_eq!(poller.report().revision, 1);
        assert_eq!(look_of(poller.report()).font_size, Some(14.0));
        assert_eq!(settle(&mut poller), None, "nothing changed");
        assert_eq!(poller.poll_once(), None);

        write(&home.path, "settings.json", r#"{"font_size": 16.5}"#);
        assert_eq!(
            poller.poll_once(),
            None,
            "the change waits for a quiet check"
        );
        let next = poller.poll_once().expect("the quiet check publishes");
        assert_eq!(next.revision, 2);
        assert_eq!(look_of(&next).font_size, Some(16.5));
        assert_eq!(poller.poll_once(), None);
        assert_eq!(poller.report(), &next);
    }

    #[test]
    fn an_edit_that_leaves_the_report_unchanged_is_not_published() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", r#"{"font_size": 14}"#);
        let mut poller = Poller::new(home.clone());
        write(
            &home.path,
            "settings.json",
            r#"{"font_size":  14, "ignored": 1}"#,
        );
        assert_eq!(settle(&mut poller), None);
        assert_eq!(poller.report().revision, 1);
    }

    #[test]
    fn switching_layout_in_shared_json_reads_the_new_layout() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "shared.json", r#"{"layout": "main"}"#);
        write(&home.path, "layouts/main.json", r#"{"font_size": 14}"#);
        write(&home.path, "layouts/work.json", r#"{"font_size": 18}"#);
        let mut poller = Poller::new(home.clone());
        assert_eq!(look_of(poller.report()).layout, "main");
        assert_eq!(look_of(poller.report()).font_size, Some(14.0));

        write(&home.path, "shared.json", r#"{"layout": "work"}"#);
        let next = settle(&mut poller).expect("the layout changed");
        assert_eq!(look_of(&next).layout, "work");
        assert_eq!(look_of(&next).font_size, Some(18.0));

        write(&home.path, "layouts/work.json", r#"{"font_size": 19.5}"#);
        let edited = settle(&mut poller).expect("the shown layout is watched");
        assert_eq!(look_of(&edited).font_size, Some(19.5));
        assert_eq!(edited.revision, 3);
        write(&home.path, "layouts/main.json", r#"{"font_size": 20}"#);
        assert_eq!(
            settle(&mut poller),
            None,
            "a layout not shown is not watched"
        );
    }

    #[test]
    fn a_change_during_a_read_is_seen_next_poll() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", r#"{"font_size": 14}"#);
        let root = home.path.clone();
        let armed = Arc::new(AtomicBool::new(false));
        let edit_during_read = armed.clone();
        let mut poller = Poller::with_reader(
            home.clone(),
            Box::new(move |home| {
                let read = read_report(home);
                if edit_during_read.swap(false, Ordering::SeqCst) {
                    write(&root, "settings.json", r#"{"font_size": 22.5}"#);
                }
                read
            }),
        );
        armed.store(true, Ordering::SeqCst);

        write(&home.path, "settings.json", r#"{"font_size": 15.5}"#);
        assert_eq!(poller.poll_once(), None, "a change is pending");
        let during = poller.poll_once().expect("the quiet check reads");
        assert_eq!(
            look_of(&during).font_size,
            Some(15.5),
            "the read saw the first edit"
        );
        assert_eq!(
            poller.poll_once(),
            None,
            "the edit during the read makes a change pending"
        );
        let after = poller.poll_once().expect("the next quiet check reads it");
        assert_eq!(look_of(&after).font_size, Some(22.5));
        assert_eq!(after.revision, 3);
    }

    #[test]
    fn a_switched_watch_set_reads_again_on_the_next_quiet_poll() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "shared.json", r#"{"layout": "main"}"#);
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let mut poller = Poller::with_reader(
            home.clone(),
            Box::new(move |home| {
                counted.fetch_add(1, Ordering::SeqCst);
                read_report(home)
            }),
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(
            poller.poll_once(),
            None,
            "the initial read is confirmed once"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(poller.poll_once(), None);
        assert_eq!(reads.load(Ordering::SeqCst), 2, "then quiet");

        write(&home.path, "shared.json", r#"{"layout": "work"}"#);
        write(&home.path, "layouts/work.json", r#"{"font_size": 18}"#);
        assert_eq!(poller.poll_once(), None);
        assert_eq!(
            poller.poll_once(),
            None,
            "the read that finds the new layout file is not published"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        let switched = poller
            .poll_once()
            .expect("the quiet check after a switch reads again and publishes");
        assert_eq!(look_of(&switched).layout, "work");
        assert_eq!(switched.revision, 2);
        assert_eq!(reads.load(Ordering::SeqCst), 4);
        assert_eq!(poller.poll_once(), None);
        assert_eq!(reads.load(Ordering::SeqCst), 4, "and then stays quiet");
    }

    #[test]
    fn a_switched_layout_file_is_not_published_until_it_has_held_still() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "shared.json", r#"{"layout": "main"}"#);
        write(&home.path, "layouts/main.json", r#"{"font_size": 14}"#);
        let mut poller = Poller::new(home.clone());
        assert_eq!(settle(&mut poller), None, "the start is confirmed");
        let mut published = Vec::new();

        write(&home.path, "shared.json", r#"{"layout": "work"}"#);
        published.extend(poller.poll_once());
        // herdr is still writing the new layout file when the next check reads.
        write(&home.path, "layouts/work.json", r#"{"font_size": 1"#);
        published.extend(poller.poll_once());
        write(&home.path, "layouts/work.json", r#"{"font_size": 18}"#);
        published.extend(poller.poll_once());
        assert!(
            published.is_empty(),
            "nothing is published before the new file is stable: {published:?}"
        );
        let next = poller.poll_once().expect("the stable file is published");
        assert_eq!(next.status, HerdrStatus::Present);
        assert_eq!(next.revision, 2);
        assert_eq!(look_of(&next).layout, "work");
        assert_eq!(look_of(&next).font_size, Some(18.0));
        assert_eq!(settle(&mut poller), None);
    }

    #[test]
    fn a_new_layout_file_left_half_written_is_reported_once_it_holds_still() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "shared.json", r#"{"layout": "main"}"#);
        write(&home.path, "layouts/main.json", r#"{"font_size": 14}"#);
        let mut poller = Poller::new(home.clone());
        assert_eq!(settle(&mut poller), None);
        write(&home.path, "shared.json", r#"{"layout": "work"}"#);
        assert_eq!(poller.poll_once(), None, "the change is pending");
        write(&home.path, "layouts/work.json", r#"{"font_size": 1"#);
        assert_eq!(
            poller.poll_once(),
            None,
            "the new path has had no quiet check"
        );
        let next = poller
            .poll_once()
            .expect("a file that held still is read as it is");
        assert_eq!(next.status, HerdrStatus::Unreadable);
        assert_eq!(next.revision, 2);
    }

    #[test]
    fn absent_home_reports_absent() {
        let dir = TestDir::new();
        let home = HerdrHome {
            path: dir.path().join("nowhere"),
            display: "~/nowhere".to_string(),
        };
        let mut poller = Poller::new(home.clone());
        let first = poller.report().clone();
        assert_eq!(first.status, HerdrStatus::Absent);
        assert_eq!(first.home, "~/nowhere");
        assert_eq!(first.revision, 1);
        assert_eq!((first.detail, first.look), (None, None));

        let file = HerdrHome {
            path: dir.path().join("a-file"),
            ..home.clone()
        };
        fs::write(&file.path, "x").expect("file");
        assert_eq!(Poller::new(file).report().status, HerdrStatus::Absent);

        fs::create_dir_all(&home.path).expect("home appears");
        let present = settle(&mut poller).expect("the folder appeared");
        assert_eq!(present.status, HerdrStatus::Present);
        assert_eq!(present.revision, 2);
    }

    #[test]
    fn malformed_settings_reports_unreadable() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", "{ not json");
        let report = Poller::new(home.clone()).report().clone();
        assert_eq!(report.status, HerdrStatus::Unreadable);
        assert!(report
            .detail
            .expect("detail")
            .starts_with("settings.json: "));
        assert!(report.look.is_none());
        for text in ["[1]", "\"x\"", "null"] {
            write(&home.path, "settings.json", text);
            let report = Poller::new(home.clone()).report().clone();
            assert_eq!(report.status, HerdrStatus::Unreadable, "{text}");
        }
    }

    #[test]
    fn unreadable_settings_reports_unreadable() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", r#"{"font_size": 14}"#);
        let path = home.path.join("settings.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod");
        let report = Poller::new(home.clone()).report().clone();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod back");
        assert_eq!(report.status, HerdrStatus::Unreadable);
        assert!(report
            .detail
            .expect("detail")
            .starts_with("settings.json: "));
    }

    #[test]
    fn oversized_and_non_utf8_files_are_unreadable() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(
            &home.path,
            "settings.json",
            &format!("{{\"font\": \"{}\"}}", "a".repeat(1 << 20)),
        );
        let report = Poller::new(home.clone()).report().clone();
        assert_eq!(report.detail.as_deref(), Some("settings.json: over 1 MiB"));
        fs::write(home.path.join("settings.json"), [0xff, 0xfe, b'{']).expect("bytes");
        let report = Poller::new(home.clone()).report().clone();
        assert_eq!(report.detail.as_deref(), Some("settings.json: not UTF-8"));
    }

    #[test]
    fn malformed_layout_reports_unreadable() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "shared.json", r#"{"layout": "work"}"#);
        write(&home.path, "layouts/work.json", "oops");
        let report = Poller::new(home.clone()).report().clone();
        assert_eq!(report.status, HerdrStatus::Unreadable);
        assert!(report
            .detail
            .expect("detail")
            .starts_with("layouts/work.json: "));
    }

    #[test]
    fn bad_theme_file_drops_the_theme() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(
            &home.path,
            "settings.json",
            r#"{"theme": {"light": "good", "dark": "bad"}}"#,
        );
        write(
            &home.path,
            "themes/good.json",
            r##"{"background": "#101010", "future": 1}"##,
        );
        write(&home.path, "themes/bad.json", "not json");
        let report = Poller::new(home.clone()).report().clone();
        assert_eq!(report.status, HerdrStatus::Present);
        let look = look_of(&report);
        let names: Vec<&String> = look.themes.keys().collect();
        assert_eq!(names, ["good"]);
        assert_eq!(look.themes["good"]["future"], 1);
        write(&home.path, "themes/bad.json", "[1]");
        assert_eq!(look_of(Poller::new(home).report()).themes.len(), 1);
    }

    #[test]
    fn preset_names_read_no_theme_file_custom_names_do() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", r#"{"theme": "graphite"}"#);
        write(
            &home.path,
            "themes/graphite.json",
            r##"{"background": "#000000"}"##,
        );
        let (report, watch) = read_report(&home);
        assert!(
            look_of(&report).themes.is_empty(),
            "a preset's file is not read"
        );
        assert!(!watch.iter().any(|p| p.ends_with("themes/graphite.json")));

        write(&home.path, "settings.json", r#"{"theme": "dusk"}"#);
        write(
            &home.path,
            "themes/dusk.json",
            r##"{"background": "#202020"}"##,
        );
        let (report, watch) = read_report(&home);
        assert_eq!(look_of(&report).themes.keys().collect::<Vec<_>>(), ["dusk"]);
        assert!(watch.iter().any(|p| p.ends_with("themes/dusk.json")));
    }

    #[test]
    fn pair_reads_both_theme_files() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(
            &home.path,
            "settings.json",
            r#"{"theme": {"light": "dawn", "dark": "dusk"}}"#,
        );
        write(
            &home.path,
            "themes/dawn.json",
            r##"{"background": "#f0f0f0"}"##,
        );
        write(
            &home.path,
            "themes/dusk.json",
            r##"{"background": "#202020"}"##,
        );
        let (report, _) = read_report(&home);
        let look = look_of(&report);
        assert_eq!(look.themes.keys().collect::<Vec<_>>(), ["dawn", "dusk"]);
        assert_eq!(
            look.theme,
            Some(HerdrTheme::Pair {
                light: Some("dawn".to_string()),
                dark: Some("dusk".to_string())
            })
        );
    }

    #[test]
    fn reading_never_writes_to_the_folder() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", r#"{"theme": "dusk"}"#);
        write(
            &home.path,
            "themes/dusk.json",
            r##"{"background": "#202020"}"##,
        );
        let listing = |path: &Path| {
            let mut names: Vec<String> = fs::read_dir(path)
                .expect("list")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let before = listing(&home.path);
        let mut poller = Poller::new(home.clone());
        settle(&mut poller);
        assert_eq!(listing(&home.path), before);
    }

    #[test]
    fn the_watcher_thread_publishes_a_change_and_stops() {
        let dir = TestDir::new();
        let home = home_in(&dir);
        write(&home.path, "settings.json", r#"{"font_size": 14}"#);
        let (sent, received) = mpsc::channel();
        let watcher = HerdrWatcher::start(
            Poller::new(home.clone()),
            Duration::from_millis(5),
            move |report| {
                let _ = sent.send(report);
            },
        )
        .expect("thread");
        write(&home.path, "settings.json", r#"{"font_size": 17.5}"#);
        let report = received
            .recv_timeout(Duration::from_secs(30))
            .expect("a published report");
        assert_eq!(look_of(&report).font_size, Some(17.5));
        watcher.stop();
        assert!(
            received.recv_timeout(Duration::from_secs(30)).is_err(),
            "the sender is gone"
        );
    }
}
