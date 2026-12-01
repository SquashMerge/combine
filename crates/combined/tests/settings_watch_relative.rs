#![cfg(feature = "test-support")]
//! `FsSettingsWatch` on a bare `settings.json`, as `combined --config daemon.json` gives it
//! (#168). A bare file name is relative to the working directory, so this test changes it, and
//! it is the only test in this binary for that reason.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use combined::adapters::fs::settings::FsSettingsWatch;
use combined::ports::{SettingsState, SettingsWatch};
use combined::testing::{wait_until, ShortTempDir};

/// Well under the 30 s re-read, so only the watch can see the edit in time.
const BOUND: Duration = Duration::from_secs(10);

const ONE: &str = r#"{"version":1,"cli":[{"label":"one","program":"/bin/date"}]}"#;
const TWO: &str = r#"{"version":1,"cli":[{"label":"one","program":"/bin/date"},{"label":"two","program":"/bin/ls"}]}"#;

#[test]
fn a_bare_settings_path_is_watched_in_the_working_directory() {
    let scratch = ShortTempDir::new();
    std::env::set_current_dir(scratch.path()).expect("the scratch folder as the working directory");
    fs::write("settings.json", ONE).unwrap();
    let watch = FsSettingsWatch::start_with_log(PathBuf::from("settings.json"), Arc::new(|_| {}));
    assert_eq!(watch.current().settings.entries().len(), 1);
    // An edit made before the watch arms is read when it arms; one made after, by the watch.
    let next = scratch.path().join("settings.json.next");
    fs::write(&next, TWO).unwrap();
    fs::rename(&next, scratch.path().join("settings.json")).unwrap();
    assert!(
        wait_until(BOUND, || watch.current().settings.entries().len() == 2),
        "the watch read the edit before the 30 s re-read"
    );
    assert_eq!(watch.current().state, SettingsState::Loaded);
}
