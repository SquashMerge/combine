//! Composes the watched settings, CLI broker and stream runner, and managed MCP transport.

use std::path::PathBuf;
use std::sync::Arc;

use super::clock::MonotonicClock;
use crate::adapters::fs::project_dirs::FsProjectDirs;
use crate::adapters::fs::settings::FsSettingsWatch;
use crate::adapters::sources::{CliRunner, ManagedMcpRunner, McpBroker, StreamCliRunner};
use crate::core::{SourceBroker, SourceParts};
use crate::ports::{
    ApprovedMcp, CliSources, McpExecution, McpFailure, McpProcessSpawner, McpResult, McpRunner,
    McpSources, NoSettings, SettingsWatch, StreamRunner, WallClock,
};

pub struct SourceWiring {
    pub sources: Arc<dyn CliSources>,
    pub settings: Arc<dyn SettingsWatch>,
    pub streams: Arc<dyn StreamRunner>,
}

pub(super) struct ManagedSourceWiring {
    pub sources: Arc<dyn CliSources>,
    pub settings: Arc<dyn SettingsWatch>,
    pub streams: Arc<dyn StreamRunner>,
    pub mcp: Arc<dyn McpRunner>,
    pub mcp_sources: Arc<dyn McpSources>,
    /// Reads settings.json again now, without waiting for the watch.
    pub reread_settings: Box<dyn Fn() + Send + Sync>,
}

/// Starts the settings watch, if configured, and builds the CLI broker and stream runner.
/// Child processes use `home` as their default HOME. This entry point stays CLI-only so
/// callers such as the CLI shim harness can use CLI sources without acquiring authority
/// to launch MCP servers or make MCP network requests.
pub fn build(
    settings: Option<PathBuf>,
    home: Option<PathBuf>,
    wall: Arc<dyn WallClock>,
) -> SourceWiring {
    let (settings, _) = watch_settings(settings);
    let streams = Arc::new(StreamCliRunner::new(home.clone(), Arc::new(FsProjectDirs)));
    let sources = build_broker(&settings, home, wall, Arc::new(DisabledMcpRunner));
    SourceWiring {
        sources,
        settings,
        streams,
    }
}

pub(super) fn build_with_mcp(
    settings: Option<PathBuf>,
    home: Option<PathBuf>,
    wall: Arc<dyn WallClock>,
    mcp_spawner: Arc<dyn McpProcessSpawner>,
    #[cfg(feature = "test-support")] https_fixture: Option<crate::adapters::sources::HttpsFixture>,
) -> ManagedSourceWiring {
    let (settings, reread_settings) = watch_settings(settings);
    let streams = Arc::new(StreamCliRunner::new(home.clone(), Arc::new(FsProjectDirs)));
    let mcp = ManagedMcpRunner::new(home.clone(), mcp_spawner);
    #[cfg(feature = "test-support")]
    let mcp = match https_fixture {
        Some(fixture) => mcp.with_https_fixture(fixture),
        None => mcp,
    };
    let mcp: Arc<dyn McpRunner> = Arc::new(mcp);
    let sources = build_broker(&settings, home, wall, Arc::clone(&mcp));
    ManagedSourceWiring {
        mcp_sources: Arc::new(McpBroker::new(&sources)),
        sources,
        settings,
        streams,
        mcp,
        reread_settings,
    }
}

type Reread = Box<dyn Fn() + Send + Sync>;

pub(super) fn rereader(watch: Arc<FsSettingsWatch>) -> Reread {
    Box::new(move || watch.reread())
}

fn watch_settings(path: Option<PathBuf>) -> (Arc<dyn SettingsWatch>, Reread) {
    match path {
        Some(path) => {
            let watch = Arc::new(FsSettingsWatch::start(path));
            let reread = rereader(Arc::clone(&watch));
            (watch, reread)
        }
        None => {
            eprintln!(
                "combined: HOME is not set and no --config was given, so there is no settings.json: no CLI source runs"
            );
            (Arc::new(NoSettings), Box::new(|| {}))
        }
    }
}

fn build_broker(
    settings: &Arc<dyn SettingsWatch>,
    home: Option<PathBuf>,
    wall: Arc<dyn WallClock>,
    mcp_runner: Arc<dyn McpRunner>,
) -> Arc<SourceBroker> {
    Arc::new(SourceBroker::new(SourceParts {
        settings: Arc::clone(settings),
        runner: Arc::new(CliRunner::new(home)),
        mcp_runner,
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall,
    }))
}

struct DisabledMcpRunner;

#[async_trait::async_trait]
impl McpRunner for DisabledMcpRunner {
    fn eligible(&self, _: &ApprovedMcp) -> Result<(), McpFailure> {
        Err(McpFailure::NotApproved)
    }

    async fn execute(&self, _: McpExecution) -> Result<McpResult, McpFailure> {
        Err(McpFailure::NotApproved)
    }

    async fn retire(&self, _: &str, _: &str) {}

    async fn shutdown(&self) {}
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::model::{parse_host_settings, EntryState, SpaceId};
    use crate::ports::{McpArguments, McpCall, McpTool, SettingsState};
    use crate::wiring::config::{settings_path, DaemonEnv};

    struct Fixed;
    struct NeverSpawn;

    impl McpProcessSpawner for NeverSpawn {
        fn spawn(
            &self,
            _: crate::ports::McpProcessLaunch<'_>,
        ) -> Result<crate::ports::McpProcess, crate::ports::McpSpawnFailure> {
            panic!("building sources must not start MCP")
        }
    }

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

    #[tokio::test]
    async fn idle_mcp_transport_has_no_startup_work_to_join() {
        let wiring = build_with_mcp(
            None,
            None,
            Arc::new(Fixed),
            Arc::new(NeverSpawn),
            #[cfg(feature = "test-support")]
            None,
        );
        wiring.mcp.shutdown().await;
        wiring.mcp.shutdown().await;
    }

    #[tokio::test]
    async fn mcp_broker_reads_the_same_watched_approvals_as_the_catalog() {
        let dir = scratch("mcp");
        let path = dir.join("settings.json");
        let mut settings = serde_json::json!({"version":1,"mcp":{"servers":[
            {"label":"remote","transport":"http","url":"https://127.0.0.1:1/mcp"}
        ]}});
        let definition = parse_host_settings(&settings.to_string()).unwrap();
        settings["mcp"]["approvals"]["remote"] = serde_json::json!({
            "hash":definition.mcp().servers()[0].definition_hash, "tools":["Read"]
        });
        fs::write(&path, settings.to_string()).unwrap();
        let wiring = build_with_mcp(
            Some(path),
            None,
            Arc::new(Fixed),
            Arc::new(NeverSpawn),
            #[cfg(feature = "test-support")]
            None,
        );
        assert_eq!(wiring.sources.list_sources().mcp_sources[0].tools, ["Read"]);
        let approved = wiring
            .mcp_sources
            .approve(&McpTool::new("remote", "Read").unwrap())
            .expect("the same tool is approved");
        let result = wiring
            .mcp_sources
            .call(McpCall {
                space: SpaceId(dir.to_string_lossy().into_owned()),
                approved,
                arguments: McpArguments::new(serde_json::json!({})).unwrap(),
                spent_ms: 0,
                loader_left_ms: 0,
            })
            .await;
        assert_eq!(result.unwrap_err(), McpFailure::AuthRequired);
        let _ = fs::remove_dir_all(dir);
    }
}
