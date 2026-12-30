//! The daemon's terminal list as the views the rest of the app shows.

use std::collections::HashMap;

use combine_protocol::{HostId, TermId, TerminalInfo, TerminalState as WireState, Terminals};

use super::model::{
    AgentView, BackendView, DecimalU64, SessionView, SpaceKey, SpaceView, TerminalState,
    TerminalSummary,
};
use super::text::is_blank;

/// One view per space, in the daemon's order, including a space with no terminals.
pub fn space_views(host_id: &HostId, terminals: &Terminals) -> Vec<SpaceView> {
    let by_id: HashMap<&TermId, &TerminalInfo> =
        terminals.terminals.iter().map(|t| (&t.id, t)).collect();
    terminals
        .spaces
        .iter()
        .map(|space| SpaceView {
            key: SpaceKey {
                host_id: host_id.clone(),
                path: space.id.clone(),
            },
            name: space.name.clone(),
            terminals: space
                .terminals
                .iter()
                .filter_map(|id| by_id.get(id).map(|info| summary(info)))
                .collect(),
            sessions: space
                .sessions
                .iter()
                .map(|session| SessionView {
                    id: session.id.clone(),
                    agent: session.agent.clone(),
                    title: session.title.clone(),
                })
                .collect(),
        })
        .collect()
}

/// The backend the daemon named, and both versions.
pub fn backend_view(terminals: &Terminals) -> BackendView {
    BackendView {
        id: terminals.backend.id.clone(),
        instance: terminals.backend.instance.clone(),
        version: terminals.backend.version.clone(),
        daemon_version: terminals.daemon_version.clone(),
    }
}

fn summary(info: &TerminalInfo) -> TerminalSummary {
    TerminalSummary {
        id: info.id.clone(),
        name: name_of(info),
        command: info.argv.join(" "),
        state: match info.state {
            WireState::Running => TerminalState::Running,
            WireState::Exited => TerminalState::Exited,
        },
        agent: info.agent.as_ref().map(|a| AgentView {
            state: a.state,
            word: a.word.clone(),
            kind: a.kind,
            progress: a.progress,
            msg: a.msg.clone(),
            app: a.app.clone(),
            turn: DecimalU64(a.turn),
        }),
        subscribed: info.subscribed,
        prompt_refusal: info.prompt_refusal.clone(),
        cwd: info.cwd.clone(),
        herdr_space: herdr_space(info),
    }
}

/// The usable `herdr.space` label, by the daemon's own rule: not blank, at most 1 KiB.
fn herdr_space(info: &TerminalInfo) -> Option<String> {
    info.labels
        .get("herdr.space")
        .filter(|id| id.len() <= 1024 && !is_blank(id))
        .cloned()
}

/// The daemon's name for the terminal (it reads the labels and makes the name one plain line),
/// or the terminal ID when that name shows as nothing.
fn name_of(info: &TerminalInfo) -> String {
    if is_blank(&info.name) {
        info.id.0.clone()
    } else {
        info.name.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use combine_protocol::{
        AgentInfo, AgentKind, AgentState, BackendInfo, SpaceInfo, SpaceKind, SubscriptionDelivery,
    };

    use super::super::testing::{host_id, HOST_A};
    use super::*;

    fn info(id: &str, argv: &[&str], labels: &[(&str, &str)], state: WireState) -> TerminalInfo {
        let name = argv
            .first()
            .map(|program| program.rsplit('/').next().unwrap_or(program).to_string())
            .unwrap_or_default();
        TerminalInfo {
            id: TermId(id.to_string()),
            cwd: "/work".to_string(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
            state,
            exit_code: None,
            labels: labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>(),
            cols: 80,
            rows: 24,
            title: None,
            agent: None,
            subscribed: None,
            prompt_refusal: None,
            name,
        }
    }

    fn backend_a() -> BackendInfo {
        BackendInfo {
            id: "backend-a".to_string(),
            instance: Some("0123abcd".to_string()),
            version: None,
        }
    }

    fn space(id: &str, terminals: &[&str]) -> SpaceInfo {
        SpaceInfo {
            id: id.to_string(),
            kind: SpaceKind::Folder,
            terminals: terminals.iter().map(|t| TermId(t.to_string())).collect(),
            name: format!("name of {id}"),
            sessions: Vec::new(),
        }
    }

    fn one(terminal: TerminalInfo) -> TerminalSummary {
        let id = terminal.id.0.clone();
        let list = Terminals {
            request: None,
            terminals: vec![terminal],
            spaces: vec![space("/work", &[&id])],
            backend: backend_a(),
            daemon_version: None,
        };
        let mut views = space_views(&host_id(HOST_A), &list);
        views.remove(0).terminals.remove(0)
    }

    #[test]
    fn backend_view_names_the_backend_the_daemon_gave() {
        let mut list = Terminals {
            request: None,
            terminals: Vec::new(),
            spaces: Vec::new(),
            backend: backend_a(),
            daemon_version: None,
        };
        assert_eq!(
            backend_view(&list),
            BackendView {
                id: "backend-a".to_string(),
                instance: Some("0123abcd".to_string()),
                version: None,
                daemon_version: None,
            }
        );
        list.backend.instance = None;
        list.backend.version = Some("0.9.4".to_string());
        list.daemon_version = Some("0.3.0".to_string());
        assert_eq!(
            backend_view(&list),
            BackendView {
                id: "backend-a".to_string(),
                instance: None,
                version: Some("0.9.4".to_string()),
                daemon_version: Some("0.3.0".to_string()),
            }
        );
    }

    #[test]
    fn a_terminal_names_its_herdr_space_when_the_label_is_usable() {
        let named = |labels: &[(&str, &str)]| {
            one(info("t1", &["zsh"], labels, WireState::Exited)).herdr_space
        };
        assert_eq!(named(&[("herdr.space", "sp1")]).as_deref(), Some("sp1"));
        assert_eq!(named(&[]), None);
        assert_eq!(named(&[("herdr.space", " \t")]), None);
        assert_eq!(named(&[("herdr.space", &"x".repeat(1025))]), None);
    }

    #[test]
    fn maps_spaces_and_terminals() {
        let list = Terminals {
            request: None,
            terminals: vec![
                info(
                    "t1",
                    &["/usr/bin/claude", "--resume"],
                    &[],
                    WireState::Running,
                ),
                info("t2", &["zsh"], &[], WireState::Exited),
            ],
            spaces: vec![space("/work/a", &["t1", "t2"])],
            backend: backend_a(),
            daemon_version: None,
        };
        let views = space_views(&host_id(HOST_A), &list);
        assert_eq!(
            views,
            vec![SpaceView {
                key: SpaceKey {
                    host_id: host_id(HOST_A),
                    path: "/work/a".to_string()
                },
                name: "name of /work/a".to_string(),
                terminals: vec![
                    TerminalSummary {
                        id: TermId("t1".to_string()),
                        name: "claude".to_string(),
                        command: "/usr/bin/claude --resume".to_string(),
                        state: TerminalState::Running,
                        agent: None,
                        subscribed: None,
                        prompt_refusal: None,
                        cwd: "/work".to_string(),
                        herdr_space: None,
                    },
                    TerminalSummary {
                        id: TermId("t2".to_string()),
                        name: "zsh".to_string(),
                        command: "zsh".to_string(),
                        state: TerminalState::Exited,
                        agent: None,
                        subscribed: None,
                        prompt_refusal: None,
                        cwd: "/work".to_string(),
                        herdr_space: None,
                    },
                ],
                sessions: Vec::new(),
            }]
        );
    }

    #[test]
    fn keeps_space_without_terminals() {
        let list = Terminals {
            request: None,
            terminals: Vec::new(),
            spaces: vec![space("/empty", &[])],
            backend: backend_a(),
            daemon_version: None,
        };
        let views = space_views(&host_id(HOST_A), &list);
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].key.path, "/empty");
        assert!(views[0].terminals.is_empty());
    }

    /// The daemon names the terminal from its labels; the app shows that name, whatever the
    /// labels say, and the ID only when the name shows as nothing.
    #[test]
    fn name_is_the_daemons_else_the_id() {
        let mut labeled = info(
            "t1",
            &["/bin/sh", "-c", "exec opencode"],
            &[("name", "build"), ("where", "combine / OpenCode")],
            WireState::Running,
        );
        labeled.name = "OpenCode".to_string();
        assert_eq!(one(labeled).name, "OpenCode");
        let mut blank = info("t9", &["/bin/zsh"], &[], WireState::Running);
        blank.name = " \u{202E} ".to_string();
        assert_eq!(one(blank).name, "t9");
    }

    #[test]
    fn space_view_carries_the_daemons_space_name() {
        let list = Terminals {
            request: None,
            terminals: Vec::new(),
            spaces: vec![SpaceInfo {
                name: "combine".to_string(),
                ..space("/work/trellis", &[])
            }],
            backend: backend_a(),
            daemon_version: None,
        };
        assert_eq!(space_views(&host_id(HOST_A), &list)[0].name, "combine");
    }

    fn reported(state: AgentState) -> AgentInfo {
        AgentInfo {
            state,
            word: Some("thinking".to_string()),
            kind: Some(AgentKind::Permission),
            progress: Some(40),
            msg: Some("Allow Bash?".to_string()),
            title: Some("a title".to_string()),
            app: Some("claude".to_string()),
            turn: 4,
            changed_ms: Some(1_795_705_183_200),
        }
    }

    #[test]
    fn summary_carries_agent_status() {
        let mut terminal = info("t1", &["claude"], &[], WireState::Running);
        terminal.agent = Some(reported(AgentState::Blocked));
        assert_eq!(
            one(terminal).agent,
            Some(AgentView {
                state: AgentState::Blocked,
                word: Some("thinking".to_string()),
                kind: Some(AgentKind::Permission),
                progress: Some(40),
                msg: Some("Allow Bash?".to_string()),
                app: Some("claude".to_string()),
                turn: DecimalU64(4),
            })
        );
    }

    #[test]
    fn summary_without_status_has_no_agent() {
        assert_eq!(
            one(info("t1", &["zsh"], &[], WireState::Running)).agent,
            None
        );
    }

    #[test]
    fn summary_carries_the_subscription_delivery() {
        let delivered = |subscribed| {
            let mut terminal = info("t1", &["claude"], &[], WireState::Running);
            terminal.subscribed = subscribed;
            serde_json::to_value(one(terminal).subscribed).expect("json")
        };
        assert_eq!(delivered(None), serde_json::Value::Null);
        assert_eq!(
            delivered(Some(SubscriptionDelivery::Prompt)),
            serde_json::json!("prompt")
        );
        assert_eq!(
            delivered(Some(SubscriptionDelivery::Stream)),
            serde_json::json!("stream")
        );
    }

    #[test]
    fn empty_argv_gives_empty_command() {
        assert_eq!(one(info("t1", &[], &[], WireState::Running)).command, "");
    }
}
