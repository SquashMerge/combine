//! Builds the host trust the scheduler reads: trust.json and the plugin store beside daemon.json,
//! read and watched (SPEC.md, Plugins).

use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc};

use crate::adapters::fs::host_trust::{check_event_schema, FsHostTrust};
use crate::adapters::plugin_host::{HelperPluginHost, PLUGIN_HELPER_LIMIT};
use crate::ports::{HostTrust, NoHostTrust, NoPluginHost, PluginHost, ViewCheck};

/// The plugin helper: the `combine` beside `daemon`, this executable, on the `daemon.json` whose
/// directory holds the files it changes. Both files are read again after a commit, so a grant
/// is in force before the client hears of it.
pub(super) fn helper(
    config_dir: Option<PathBuf>,
    daemon: Option<PathBuf>,
    home: Option<PathBuf>,
    trust: Option<Arc<FsHostTrust>>,
    reread_settings: Box<dyn Fn() + Send + Sync>,
) -> Arc<dyn PluginHost> {
    let config = config_dir.and_then(|dir| std::path::absolute(dir.join("daemon.json")).ok());
    let daemon = daemon.and_then(|path| path.canonicalize().ok());
    let (Some(config), Some(daemon)) = (config, daemon) else {
        return Arc::new(NoPluginHost);
    };
    Arc::new(HelperPluginHost::new(
        daemon.with_file_name("combine"),
        config,
        home,
        PLUGIN_HELPER_LIMIT,
        Box::new(move || {
            reread_settings();
            if let Some(trust) = &trust {
                trust.reread();
            }
        }),
    ))
}

/// Reads the initial snapshot without starting a watcher.
pub(super) fn prepare(
    config_dir: Option<PathBuf>,
    checker: Arc<dyn ViewCheck>,
    stop: &Arc<AtomicBool>,
) -> Option<Arc<FsHostTrust>> {
    config_dir.map(|dir| {
        FsHostTrust::prepare(
            dir,
            Arc::new(|line: &str| eprintln!("combined: {line}")),
            checker,
            check_event_schema,
            stop,
        )
    })
}

/// Starts watching only after startup preparation has completed.
pub(super) fn watch(prepared: Option<Arc<FsHostTrust>>) -> Arc<dyn HostTrust> {
    match prepared {
        Some(trust) => {
            trust.watch();
            trust
        }
        None => {
            eprintln!(
                "combined: HOME is not set and no --config was given, so there is no trust.json: no plugin is installed and no panel is approved"
            );
            Arc::new(NoHostTrust)
        }
    }
}

#[cfg(feature = "test-support")]
impl FsHostTrust {
    /// Builds a checked store without a watcher for the CLI integration tests.
    pub fn unwatched(
        config_dir: impl Into<PathBuf>,
        log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Arc<Self> {
        Self::unwatched_checked(config_dir, log, super::loader::build_view_check())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::model::{ManifestApproval, Origin, TrustFile};
    use crate::ports::TrustState;
    use crate::wiring::config::{config_dir, DaemonEnv};
    use crate::wiring::loader::build_view_check;
    use std::collections::BTreeMap;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("combined-plugins-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a scratch directory");
        dir
    }

    #[test]
    fn trust_json_is_beside_daemon_json() {
        let env = DaemonEnv {
            home: Some(PathBuf::from("/h")),
            ..DaemonEnv::default()
        };
        assert_eq!(
            config_dir(None, &env),
            Some(PathBuf::from("/h/.config/combine"))
        );
        assert_eq!(
            config_dir(Some(Path::new("/etc/c/daemon.json")), &env),
            Some(PathBuf::from("/etc/c"))
        );

        let dir = scratch("beside");
        let approval = ManifestApproval {
            hash: "a".repeat(64),
            space: "/work".to_string(),
            panel: "p".to_string(),
            origin: Origin::User,
            at_ms: 1,
            settings: BTreeMap::new(),
        };
        let file = TrustFile::empty().with_approval(approval.clone());
        fs::write(dir.join("trust.json"), file.encode()).expect("a trust file");
        let trust = prepare(
            config_dir(Some(&dir.join("daemon.json")), &env),
            build_view_check(),
            &Arc::default(),
        )
        .unwrap();
        let snapshot = trust.current();
        assert_eq!(snapshot.state, TrustState::Loaded);
        assert!(snapshot.file.approval(&approval.hash).is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn no_config_dir_installs_nothing() {
        let trust = watch(None);
        let snapshot = trust.current();
        assert_eq!(snapshot.state, TrustState::Missing);
        assert!(snapshot.plugins.is_empty());
        let approval = ManifestApproval {
            hash: "b".repeat(64),
            space: "/work".to_string(),
            panel: "p".to_string(),
            origin: Origin::Agent,
            at_ms: 1,
            settings: BTreeMap::new(),
        };
        assert!(trust.record(approval).is_err());
    }
}

#[cfg(all(test, feature = "test-support"))]
mod helper_tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use combine_protocol::{
        PluginHelperAction, PluginHelperRequest, PluginPreview, PROTOCOL_VERSION,
    };

    use super::*;
    use crate::adapters::fs::settings::FsSettingsWatch;
    use crate::model::{ManifestApproval, Origin, TrustFile};
    use crate::ports::{PluginHostError, SettingsState, SettingsWatch};
    use crate::testing::{write_executable, ShortTempDir};
    use crate::wiring::loader::build_view_check;
    use crate::wiring::sources::rereader;

    /// A commit through the helper this wiring builds, so both files are read again only by it:
    /// neither store here has a watcher.
    #[test]
    fn the_helper_is_beside_the_daemons_real_file_and_a_commit_rereads_both_files() {
        let dir = ShortTempDir::new();
        let root = dir.path().canonicalize().unwrap();
        let (real, linked, config) = (root.join("real"), root.join("linked"), root.join("config"));
        for made in [&real, &linked, &config] {
            fs::create_dir(made).unwrap();
        }
        fs::write(real.join("combined"), "").unwrap();
        symlink(real.join("combined"), linked.join("combined")).unwrap();

        let approval = ManifestApproval {
            hash: "c".repeat(64),
            space: "/work".to_string(),
            panel: "p".to_string(),
            origin: Origin::User,
            at_ms: 1,
            settings: Default::default(),
        };
        fs::write(
            root.join("trust"),
            TrustFile::empty().with_approval(approval.clone()).encode(),
        )
        .unwrap();
        fs::write(root.join("settings"), r#"{"version":1,"cli":[]}"#).unwrap();
        write_executable(
            &real.join("combine"),
            "#!/bin/sh\nhere=${0%/*/*}\nprintf '%s\\n' \"$@\" > \"$here/args\"\n\
             cp \"$here/trust\" \"$here/config/trust.json\"\n\
             cp \"$here/settings\" \"$here/config/settings.json\"\n",
        );

        let trust = prepare(Some(config.clone()), build_view_check(), &Arc::default()).unwrap();
        let settings = Arc::new(FsSettingsWatch::unwatched(
            config.join("settings.json"),
            Arc::new(|_: &str| {}),
        ));
        let host = helper(
            Some(config.clone()),
            Some(linked.join("combined")),
            None,
            Some(Arc::clone(&trust)),
            rereader(Arc::clone(&settings)),
        );
        assert_eq!(settings.current().state, SettingsState::Missing);

        let commit = PluginHelperRequest {
            version: PROTOCOL_VERSION,
            action: PluginHelperAction::Commit {
                of: PluginPreview::Folder {
                    folder: "/work".into(),
                },
                digest: "d".into(),
            },
        };
        // The stand-in writes the files and replies nothing.
        assert_eq!(host.call(commit).unwrap_err(), PluginHostError::NoAnswer);

        let daemon_json = config.join("daemon.json");
        assert_eq!(
            fs::read_to_string(root.join("args")).unwrap(),
            format!("plugin\nhelper\n--config\n{}\n", daemon_json.display())
        );
        assert_eq!(settings.current().state, SettingsState::Loaded);
        assert!(trust.current().file.approval(&approval.hash).is_some());
    }
}
