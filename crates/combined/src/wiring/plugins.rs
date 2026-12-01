//! Builds the host trust the scheduler reads: trust.json and the plugin store beside daemon.json,
//! read and watched (SPEC.md, Plugins).

use std::path::PathBuf;
use std::sync::Arc;

use crate::adapters::fs::host_trust::FsHostTrust;
use crate::ports::{HostTrust, NoHostTrust};

/// Starts the trust watch on `config_dir`, if there is one. With no config folder nothing is
/// installed and no panel is approved, and that is logged once.
pub fn build(config_dir: Option<PathBuf>) -> Arc<dyn HostTrust> {
    match config_dir {
        Some(dir) => FsHostTrust::start(dir),
        None => {
            eprintln!(
                "combined: HOME is not set and no --config was given, so there is no trust.json: no plugin is installed and no panel is approved"
            );
            Arc::new(NoHostTrust)
        }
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
        let trust = build(config_dir(Some(&dir.join("daemon.json")), &env));
        let snapshot = trust.current();
        assert_eq!(snapshot.state, TrustState::Loaded);
        assert!(snapshot.file.approval(&approval.hash).is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn no_config_dir_installs_nothing() {
        let trust = build(None);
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
