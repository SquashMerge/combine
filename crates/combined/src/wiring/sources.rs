//! Builds the CLI sources the loader engine calls: settings.json watched, the runner that
//! spawns the commands and the broker over them (SPEC.md, Data sources).

use std::path::PathBuf;
use std::sync::Arc;

use super::clock::MonotonicClock;
use crate::adapters::fs::project_dirs::FsProjectDirs;
use crate::adapters::fs::settings::FsSettingsWatch;
use crate::adapters::sources::{CliRunner, StreamCliRunner};
use crate::core::{SourceBroker, SourceParts};
use crate::ports::{CliSources, NoSettings, SettingsWatch, StreamRunner, WallClock};

/// What the daemon runs CLI sources with: the broker, the one settings watch it and the streams
/// read, and the runner of streaming commands.
pub struct SourceWiring {
    pub sources: Arc<dyn CliSources>,
    pub settings: Arc<dyn SettingsWatch>,
    pub streams: Arc<dyn StreamRunner>,
}

/// Starts the settings watch, if `settings` names a file, and builds the broker and the stream
/// runner over it. The commands run with `home` as their HOME. With no settings path there is
/// no allowlist, and that is logged once.
pub fn build(
    settings: Option<PathBuf>,
    home: Option<PathBuf>,
    wall: Arc<dyn WallClock>,
) -> SourceWiring {
    let settings: Arc<dyn SettingsWatch> = match settings {
        Some(path) => Arc::new(FsSettingsWatch::start(path)),
        None => {
            eprintln!(
                "combined: HOME is not set and no --config was given, so there is no settings.json: no CLI source runs"
            );
            Arc::new(NoSettings)
        }
    };
    let streams = Arc::new(StreamCliRunner::new(home.clone(), Arc::new(FsProjectDirs)));
    let sources = Arc::new(SourceBroker::new(SourceParts {
        settings: Arc::clone(&settings),
        runner: Arc::new(CliRunner::new(home)),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall,
    }));
    SourceWiring {
        sources,
        settings,
        streams,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::model::EntryState;
    use crate::ports::SettingsState;
    use crate::wiring::config::{settings_path, DaemonEnv};

    struct Fixed;

    impl WallClock for Fixed {
        fn now_unix_ms(&self) -> u64 {
            1_700_000_000_000
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("combined-sources-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a scratch directory");
        dir
    }

    #[test]
    fn the_settings_path_is_beside_daemon_json() {
        let env = DaemonEnv {
            home: Some(PathBuf::from("/h")),
            ..DaemonEnv::default()
        };
        assert_eq!(
            settings_path(None, &env),
            Some(PathBuf::from("/h/.config/combine/settings.json"))
        );
        assert_eq!(
            settings_path(Some(Path::new("/etc/c/daemon.json")), &env),
            Some(PathBuf::from("/etc/c/settings.json"))
        );
        assert_eq!(
            settings_path(Some(Path::new("daemon.json")), &DaemonEnv::default()),
            Some(PathBuf::from("settings.json"))
        );
        assert_eq!(settings_path(None, &DaemonEnv::default()), None);
    }

    #[test]
    fn no_settings_path_lists_no_sources() {
        let sources = build(None, None, Arc::new(Fixed)).sources;
        let catalog = sources.list_sources();
        assert!(catalog.sources.is_empty());
        assert_eq!(catalog.settings, SettingsState::Missing);
    }

    #[test]
    fn a_settings_file_is_read_at_build() {
        let dir = scratch("read");
        let path = dir.join("settings.json");
        fs::write(
            &path,
            r#"{"version":1,"cli":[{"label":"pwd","program":"/bin/pwd"}]}"#,
        )
        .expect("a settings file");
        let sources = build(Some(path), None, Arc::new(Fixed)).sources;
        let catalog = sources.list_sources();
        assert_eq!(catalog.settings, SettingsState::Loaded);
        assert_eq!(catalog.sources.len(), 1);
        assert_eq!(catalog.sources[0].label, "pwd");
        assert_eq!(catalog.sources[0].state, EntryState::Pending);
        let _ = fs::remove_dir_all(dir);
    }
}
