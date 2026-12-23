//! Builds the agent inbox from the daemon's environment.

use std::path::PathBuf;
use std::sync::Arc;

use super::config::DaemonEnv;
use crate::adapters::inbox::AgentInboxes;
use crate::ports::{AgentInbox, NoAgentInbox};

/// The folder a test build takes for the agents' home. Without it, a test build reads no
/// agent's files.
#[cfg(feature = "test-support")]
const TEST_AGENT_HOME_VAR: &str = "COMBINE_TEST_AGENT_HOME";

/// The inboxes of the agents `env`'s user runs, or none when their folders can't be told.
#[cfg_attr(feature = "test-support", allow(unused_variables))]
pub(super) fn build(env: &DaemonEnv) -> Arc<dyn AgentInbox> {
    #[cfg(feature = "test-support")]
    let env = &test_env(std::env::var_os(TEST_AGENT_HOME_VAR).map(PathBuf::from));
    match claude_dir(env) {
        Some(dir) => Arc::new(AgentInboxes::new(dir)),
        None => Arc::new(NoAgentInbox),
    }
}

/// Claude Code's folder: an absolute `CLAUDE_CONFIG_DIR`, else `.claude` under an absolute
/// `HOME`.
fn claude_dir(env: &DaemonEnv) -> Option<PathBuf> {
    env.claude_config_dir
        .clone()
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            let home = env.home.as_ref().filter(|home| home.is_absolute())?;
            Some(home.join(".claude"))
        })
}

/// What a test build knows of the agents: `home` as their home, and nothing of the daemon's own
/// environment, whose folders may be the developer's.
#[cfg(feature = "test-support")]
fn test_env(home: Option<PathBuf>) -> DaemonEnv {
    DaemonEnv {
        home,
        ..DaemonEnv::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(home: Option<&str>, claude_config_dir: Option<&str>) -> DaemonEnv {
        DaemonEnv {
            home: home.map(PathBuf::from),
            claude_config_dir: claude_config_dir.map(PathBuf::from),
            ..DaemonEnv::default()
        }
    }

    #[test]
    fn claude_dir_is_the_config_dir_else_under_home() {
        for (home, configured, expected) in [
            (Some("/h"), None, Some("/h/.claude")),
            (Some("/h"), Some("/c"), Some("/c")),
            (Some("/h"), Some("relative"), Some("/h/.claude")),
            (None, Some("/c"), Some("/c")),
            (Some("relative"), None, None),
            (None, None, None),
        ] {
            assert_eq!(
                claude_dir(&env(home, configured)),
                expected.map(PathBuf::from),
                "{home:?} {configured:?}"
            );
        }
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_test_build_reads_only_under_its_agent_home() {
        for (home, expected) in [
            (None, None),
            (Some("relative"), None),
            (Some("/t"), Some("/t/.claude")),
        ] {
            assert_eq!(
                claude_dir(&test_env(home.map(PathBuf::from))),
                expected.map(PathBuf::from),
                "{home:?}"
            );
        }
    }
}
