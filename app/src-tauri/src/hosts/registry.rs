//! The in-memory host model and the display-trim choke point.
//!
//! [`HostRegistry`] is the only way text reaches a snapshot. It trims external text only:
//! `detail` fields, `config.error`, backend IDs and terminal text. `Dropped.reason` and
//! `Failed.message` are Combine text and are stored whole.

use combine_protocol::{HostId, Questions, TrackerItem};

use super::handshake::combine_age;
use super::model::{
    BackendView, ConfigStatus, ConnectionState, DecimalU64, ExpectedSession, HostView,
    HostsSnapshot, QuestionView, SpaceView, TrackerItemView,
};
use super::text::{display_text, is_blank};

pub struct HostRegistry {
    revision: u64,
    config: ConfigStatus,
    hosts: Vec<HostView>,
}

impl HostRegistry {
    pub fn new(config: ConfigStatus, hosts: Vec<HostView>) -> Self {
        HostRegistry {
            revision: 0,
            config: ConfigStatus {
                path: config.path,
                error: config.error.map(|e| display_text(&e)),
            },
            hosts,
        }
    }

    /// Adds a host at the end of the rail.
    pub fn add(&mut self, host: HostView) {
        self.hosts.push(host);
        self.revision += 1;
    }

    fn host_mut(&mut self, name: &str) -> Option<&mut HostView> {
        self.hosts.iter_mut().find(|h| h.name == name)
    }

    pub fn host(&self, name: &str) -> Option<&HostView> {
        self.hosts.iter().find(|h| h.name == name)
    }

    /// The name `hosts.json` gives the host with this ID.
    pub fn name_of(&self, host_id: &HostId) -> Option<&str> {
        let host = self
            .hosts
            .iter()
            .find(|host| host.host_id.as_ref() == Some(host_id));
        host.map(|host| host.name.as_str())
    }

    pub fn set_connection(&mut self, name: &str, state: ConnectionState) {
        let state = state.for_display();
        if let Some(host) = self.host_mut(name) {
            host.combine = match &state {
                ConnectionState::Failed { message, .. } => combine_age(message),
                _ => None,
            };
            if host.connection != state {
                host.spaces_live = false;
                if state == ConnectionState::Connected {
                    host.connection_number = DecimalU64(host.connection_number.0 + 1);
                }
            }
            host.connection = state;
            self.revision += 1;
        }
    }

    /// Comes before a change of the connection, which is what publishes it.
    pub fn set_this_mac(&mut self, name: &str, this_mac: bool) {
        if let Some(host) = self.host_mut(name) {
            host.this_mac = this_mac;
        }
    }

    /// The host was taken out of the list. Nothing of it waits for the user any more. It keeps its ID,
    /// which the store gives no other entry as long as this row is there.
    pub fn set_removed(&mut self, name: &str) {
        if let Some(host) = self.host_mut(name) {
            host.connection = ConnectionState::Removed;
            host.combine = None;
            host.spaces = Vec::new();
            host.spaces_live = false;
            host.backend = None;
            host.tracker = Vec::new();
            host.tracker_unsent = false;
            host.questions = Vec::new();
            host.questions_total = 0;
            self.revision += 1;
        }
    }

    /// Adds this Mac, in the place of what was taken out: those rows were this Mac's too. It counts
    /// their connections on, so that no number of an earlier one comes back.
    pub fn add_this_mac(&mut self, mut host: HostView) {
        for gone in (self.hosts).extract_if(.., |h| h.connection == ConnectionState::Removed) {
            host.connection_number.0 += gone.connection_number.0;
        }
        self.add(host);
    }

    pub fn set_host_id(&mut self, name: &str, host_id: &HostId) {
        debug_assert!(
            !self
                .hosts
                .iter()
                .any(|h| h.name != name && h.host_id.as_ref() == Some(host_id)),
            "host ID {} is already held by another host",
            host_id.0
        );
        if let Some(host) = self.host_mut(name) {
            host.host_id = Some(host_id.clone());
            self.revision += 1;
        }
    }

    /// Replaces the spaces and the backend of the host with this ID. Spaces keyed to another
    /// host are dropped, and an unknown host ID is ignored.
    pub fn replace_spaces(
        &mut self,
        host_id: &HostId,
        spaces: Vec<SpaceView>,
        backend: BackendView,
    ) {
        let spaces: Vec<SpaceView> = spaces
            .into_iter()
            .filter(|space| space.key.host_id == *host_id)
            .map(|mut space| {
                for terminal in &mut space.terminals {
                    terminal.name = display_text(&terminal.name);
                    terminal.command = display_text(&terminal.command);
                    if let Some(agent) = &mut terminal.agent {
                        for text in [&mut agent.msg, &mut agent.word] {
                            *text = text
                                .take()
                                .filter(|t| !is_blank(t))
                                .map(|t| display_text(&t));
                        }
                    }
                }
                space
            })
            .collect();
        if let Some(host) = self
            .hosts
            .iter_mut()
            .find(|h| h.host_id.as_ref() == Some(host_id))
        {
            host.spaces = spaces;
            host.spaces_live = true;
            host.backend = Some(backend);
            self.revision += 1;
        }
    }

    /// Replaces the Tracker of the host with this ID, and says whether that changed anything. With
    /// `None`, a list too large to be sent, the last one stays and is marked as such.
    pub fn replace_tracker(&mut self, host_id: &HostId, items: Option<Vec<TrackerItem>>) -> bool {
        let host = self
            .hosts
            .iter_mut()
            .find(|host| host.host_id.as_ref() == Some(host_id));
        let Some(host) = host else { return false };
        let unsent = items.is_none();
        let items: Option<Vec<TrackerItemView>> =
            items.map(|items| items.into_iter().map(Into::into).collect());
        let changed = items.as_ref().is_some_and(|items| *items != host.tracker);
        if !changed && host.tracker_unsent == unsent {
            return false;
        }
        host.tracker = items.unwrap_or_else(|| std::mem::take(&mut host.tracker));
        host.tracker_unsent = unsent;
        self.revision += 1;
        true
    }

    /// Replaces the questions of the host with this ID, and says whether that changed anything.
    pub fn replace_questions(&mut self, host_id: &HostId, list: Questions) -> bool {
        let host = self
            .hosts
            .iter_mut()
            .find(|host| host.host_id.as_ref() == Some(host_id));
        let Some(host) = host else { return false };
        let questions: Vec<QuestionView> = list.questions.into_iter().map(Into::into).collect();
        if host.questions == questions && host.questions_total == list.total {
            return false;
        }
        host.questions = questions;
        host.questions_total = list.total;
        self.revision += 1;
        true
    }

    /// Whether the host with this ID is connected, with a live list from the connection and the
    /// backend instance `expected` names.
    pub fn is_current_session(&self, host_id: &HostId, expected: &ExpectedSession) -> bool {
        self.current_backend(host_id, expected).is_some()
    }

    /// The live backend as reported by the daemon, before display normalization.
    pub(super) fn current_backend(
        &self,
        host_id: &HostId,
        expected: &ExpectedSession,
    ) -> Option<&BackendView> {
        self.hosts
            .iter()
            .find(|host| {
                host.host_id.as_ref() == Some(host_id)
                    && host.connection == ConnectionState::Connected
                    && host.spaces_live
                    && host.connection_number == expected.connection_number
            })?
            .backend
            .as_ref()
            .filter(|backend| backend.instance == expected.instance)
    }

    pub fn snapshot(&self) -> HostsSnapshot {
        let mut hosts = self.hosts.clone();
        for backend in hosts.iter_mut().filter_map(|host| host.backend.as_mut()) {
            backend.id = display_text(&backend.id);
            for version in [&mut backend.version, &mut backend.daemon_version] {
                *version = version
                    .take()
                    .filter(|v| !is_blank(v))
                    .map(|v| display_text(&v));
            }
        }
        HostsSnapshot {
            revision: DecimalU64(self.revision),
            config: self.config.clone(),
            hosts,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use combine_protocol::{AgentState, ItemStatus, TermId};

    use super::super::config::StoreError;
    use super::super::failure::SshFailure;
    use super::super::identity::{duplicate_message, mismatch_message};
    use super::super::local::{herdr_core_socket_refusal, SocketGuardEnv};
    use super::super::model::{AgentView, CombineAge, SpaceKey, TerminalState, TerminalSummary};
    use super::super::supervisor::store_failure_message;
    use super::super::testing::{host_id, HOST_A, HOST_B};
    use super::*;

    fn config(error: Option<&str>) -> ConfigStatus {
        ConfigStatus {
            path: "/data/hosts.json".to_string(),
            error: error.map(str::to_string),
        }
    }

    fn host(name: &str, id: Option<&str>) -> HostView {
        HostView {
            name: name.to_string(),
            host_id: id.map(host_id),
            connection: ConnectionState::Connecting,
            this_mac: false,
            combine: None,
            spaces: Vec::new(),
            spaces_live: false,
            connection_number: DecimalU64(0),
            backend: None,
            tracker: Vec::new(),
            tracker_unsent: false,
            questions: Vec::new(),
            questions_total: 0,
        }
    }

    fn backend() -> BackendView {
        BackendView {
            id: "backend-a".to_string(),
            instance: Some("core-a".to_string()),
            version: None,
            daemon_version: None,
        }
    }

    fn space(id: &str, path: &str, terminals: Vec<TerminalSummary>) -> SpaceView {
        SpaceView {
            key: SpaceKey {
                host_id: host_id(id),
                path: path.to_string(),
            },
            terminals,
            name: "work".to_string(),
            sessions: Vec::new(),
        }
    }

    fn terminal(id: &str, name: &str, command: &str) -> TerminalSummary {
        TerminalSummary {
            id: TermId(id.to_string()),
            name: name.to_string(),
            command: command.to_string(),
            state: TerminalState::Running,
            agent: None,
            subscribed: None,
            prompt_refusal: None,
            cwd: "/work".to_string(),
            herdr_space: None,
        }
    }

    fn failed_message(registry: &mut HostRegistry, name: &str, message: &str) -> String {
        registry.set_connection(
            name,
            ConnectionState::Failed {
                message: message.to_string(),
                detail: None,
            },
        );
        match registry.host(name).map(|h| h.connection.clone()) {
            Some(ConnectionState::Failed { message, .. }) => message,
            other => panic!("expected failed, got {other:?}"),
        }
    }

    #[test]
    fn combine_messages_are_published_whole() {
        let name = "n".repeat(64);
        let other = "o".repeat(64);
        let dest = format!("u@{}", "h".repeat(253));
        let path = format!("/opt/{}/combined", "x".repeat(1000));
        assert_eq!((dest.len(), path.len()), (255, 1014));
        let (a, b) = (host_id(HOST_A), host_id(HOST_B));

        let mut texts: Vec<String> = [
            SshFailure::UnknownHostKey,
            SshFailure::ChangedHostKey,
            SshFailure::PassphraseNotInAgent,
            SshFailure::AuthenticationFailed,
            SshFailure::MissingRemoteBinary,
        ]
        .iter()
        .map(|f| f.message(&dest, &path))
        .collect();
        texts.push(mismatch_message(&name, &a, &b));
        texts.push(duplicate_message(&name, &other, &a));
        for e in [
            StoreError::Invalid,
            StoreError::ChangedOnDisk,
            StoreError::NoSuchEntry,
            StoreError::AlreadyRecorded(a.clone()),
            StoreError::DuplicateHostId {
                other: other.clone(),
            },
            StoreError::Io("disk full".to_string()),
        ] {
            texts.push(store_failure_message(&e));
        }
        let socket_103 = format!(
            "/tmp/herdr-core/{}",
            "s".repeat(103 - "/tmp/herdr-core/".len())
        );
        assert_eq!(socket_103.len(), 103);
        let refusal =
            herdr_core_socket_refusal(&PathBuf::from(&socket_103), &SocketGuardEnv::default())
                .expect("a herdr-core path is refused");
        texts.push(refusal);
        assert!(texts.iter().any(|t| t.chars().count() > 256));

        let mut registry = HostRegistry::new(config(None), vec![host(&name, None)]);
        for text in &texts {
            assert_eq!(&failed_message(&mut registry, &name, text), text);
        }

        let reason = format!("cannot connect to {socket_103}");
        registry.set_connection(
            &name,
            ConnectionState::Dropped {
                reason: reason.clone(),
                detail: None,
                retry_in_ms: 1000,
            },
        );
        assert_eq!(
            registry.host(&name).map(|h| h.connection.clone()),
            Some(ConnectionState::Dropped {
                reason,
                detail: None,
                retry_in_ms: 1000
            })
        );
    }

    #[test]
    fn a_host_with_another_version_says_which_is_older() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", None)]);
        let mut after = |state| {
            registry.set_connection("mini", state);
            registry.snapshot().hosts[0].combine
        };
        let failed = |versions: &str| ConnectionState::Failed {
            message: format!("protocol version mismatch: {versions}"),
            detail: None,
        };
        assert_eq!(
            after(failed("client 34, daemon 33")),
            Some(CombineAge::Older)
        );
        assert_eq!(after(ConnectionState::Connecting), None);
        assert_eq!(after(failed("client 34, daemon unknown")), None);
        assert_eq!(
            after(failed("client 9, daemon 10")),
            Some(CombineAge::Newer)
        );
        registry.set_removed("mini");
        assert_eq!(registry.snapshot().hosts[0].combine, None);
    }

    #[test]
    fn set_connection_trims_only_detail() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", None)]);
        let long = "m".repeat(300);
        registry.set_connection(
            "mini",
            ConnectionState::Failed {
                message: long.clone(),
                detail: Some(format!("a\u{1b}b\u{7}{}", "x".repeat(1 << 20))),
            },
        );
        let expected_detail = format!("a b {}…", "x".repeat(252));
        assert_eq!(
            registry.snapshot().hosts[0].connection,
            ConnectionState::Failed {
                message: long.clone(),
                detail: Some(expected_detail.clone())
            }
        );
        assert_eq!(expected_detail.chars().count(), 257);
        registry.set_connection(
            "mini",
            ConnectionState::Dropped {
                reason: long.clone(),
                detail: Some("\n".to_string()),
                retry_in_ms: 1,
            },
        );
        assert_eq!(
            registry.snapshot().hosts[0].connection,
            ConnectionState::Dropped {
                reason: long,
                detail: None,
                retry_in_ms: 1
            }
        );
    }

    #[test]
    fn new_trims_config_error() {
        let registry = HostRegistry::new(config(Some("bad\n\u{1b}[0m   json")), Vec::new());
        assert_eq!(
            registry.snapshot().config.error.as_deref(),
            Some("bad [0m json")
        );
        let registry = HostRegistry::new(config(None), Vec::new());
        assert_eq!(registry.snapshot().config.error, None);
    }

    #[test]
    fn replace_spaces_trims_terminal_text() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", Some(HOST_A))]);
        registry.replace_spaces(
            &host_id(HOST_A),
            vec![space(
                HOST_A,
                "/work/app",
                vec![terminal("t1", "  a\u{1b}[0m\nb ", &"c".repeat(400))],
            )],
            backend(),
        );
        let terminals = &registry.snapshot().hosts[0].spaces[0].terminals;
        assert_eq!(terminals[0].name, "a [0m b");
        assert_eq!(terminals[0].command, format!("{}…", "c".repeat(256)));
    }

    #[test]
    fn replace_spaces_trims_agent_text() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", Some(HOST_A))]);
        let mut noisy = terminal("t1", "a", "a");
        noisy.agent = Some(AgentView {
            state: AgentState::Unknown,
            word: Some("  think\u{1b}[0m\ning ".to_string()),
            kind: None,
            progress: None,
            msg: Some("m".repeat(400)),
            app: None,
            turn: DecimalU64(1),
        });
        let mut blank = terminal("t2", "b", "b");
        blank.agent = Some(AgentView {
            state: AgentState::Working,
            word: Some(" \n ".to_string()),
            kind: None,
            progress: None,
            msg: Some("\u{1b}".to_string()),
            app: None,
            turn: DecimalU64(2),
        });
        registry.replace_spaces(
            &host_id(HOST_A),
            vec![space(HOST_A, "/work", vec![noisy, blank])],
            backend(),
        );
        let terminals = &registry.snapshot().hosts[0].spaces[0].terminals;
        let first = terminals[0].agent.as_ref().expect("agent");
        assert_eq!(first.word.as_deref(), Some("think [0m ing"));
        assert_eq!(first.msg, Some(format!("{}…", "m".repeat(256))));
        let second = terminals[1].agent.as_ref().expect("agent");
        assert_eq!(
            (second.word.as_deref(), second.msg.as_deref()),
            (None, None)
        );
    }

    #[test]
    fn a_connection_change_clears_spaces_live_and_connected_counts_up() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", Some(HOST_A))]);
        let view = |r: &HostRegistry| {
            let host = &r.snapshot().hosts[0];
            (host.spaces_live, host.connection_number)
        };
        assert_eq!(view(&registry), (false, DecimalU64(0)));
        registry.set_connection("mini", ConnectionState::Connected);
        assert_eq!(view(&registry), (false, DecimalU64(1)));
        registry.replace_spaces(&host_id(HOST_A), Vec::new(), backend());
        assert_eq!(view(&registry), (true, DecimalU64(1)));
        registry.set_connection("mini", ConnectionState::Connected);
        assert_eq!(view(&registry), (true, DecimalU64(1)));
        registry.set_connection(
            "mini",
            ConnectionState::Dropped {
                reason: "connection closed".to_string(),
                detail: None,
                retry_in_ms: 1000,
            },
        );
        assert_eq!(view(&registry), (false, DecimalU64(1)));
        registry.set_connection("mini", ConnectionState::Reconnecting { attempt: 1 });
        registry.set_connection("mini", ConnectionState::Connected);
        assert_eq!(view(&registry), (false, DecimalU64(2)));
    }

    #[test]
    fn replace_spaces_records_the_backend_and_trims_its_id_and_the_versions() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", Some(HOST_A))]);
        assert_eq!(registry.snapshot().hosts[0].backend, None);
        registry.replace_spaces(
            &host_id(HOST_A),
            Vec::new(),
            BackendView {
                id: " core\u{1b}[0m\nx ".to_string(),
                instance: Some("  4bcf\n/ ".to_string()),
                version: Some(" 0.9.4\n".to_string()),
                daemon_version: Some(" \n".to_string()),
            },
        );
        assert_eq!(
            registry.snapshot().hosts[0].backend,
            Some(BackendView {
                id: "core [0m x".to_string(),
                instance: Some("  4bcf\n/ ".to_string()),
                version: Some("0.9.4".to_string()),
                daemon_version: None,
            })
        );
    }

    #[test]
    fn spaces_survive_a_drop() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", Some(HOST_A))]);
        registry.replace_spaces(
            &host_id(HOST_A),
            vec![space(HOST_A, "/work/app", Vec::new())],
            backend(),
        );
        let before = registry.snapshot().revision;
        registry.set_connection(
            "mini",
            ConnectionState::Dropped {
                reason: "connection closed".to_string(),
                detail: None,
                retry_in_ms: 1000,
            },
        );
        let snapshot = registry.snapshot();
        assert_eq!(snapshot.hosts[0].spaces.len(), 1);
        assert!(snapshot.revision > before);
    }

    #[test]
    fn spaces_are_keyed_by_host_id_and_path() {
        let mut registry = HostRegistry::new(
            config(None),
            vec![host("mini", Some(HOST_A)), host("work", Some(HOST_B))],
        );
        registry.replace_spaces(
            &host_id(HOST_A),
            vec![space(HOST_A, "/work/app", Vec::new())],
            backend(),
        );
        registry.replace_spaces(
            &host_id(HOST_B),
            vec![space(HOST_B, "/work/app", Vec::new())],
            backend(),
        );
        let snapshot = registry.snapshot();
        assert_eq!(snapshot.hosts[0].spaces[0].key.host_id, host_id(HOST_A));
        assert_eq!(snapshot.hosts[1].spaces[0].key.host_id, host_id(HOST_B));
        assert_eq!(snapshot.hosts[0].spaces[0].key.path, "/work/app");
        assert_eq!(snapshot.hosts[1].spaces[0].key.path, "/work/app");
    }

    #[test]
    fn replace_spaces_ignores_foreign_host_keys() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", Some(HOST_A))]);
        registry.replace_spaces(
            &host_id(HOST_A),
            vec![
                space(HOST_A, "/mine", Vec::new()),
                space(HOST_B, "/foreign", Vec::new()),
            ],
            backend(),
        );
        let spaces = registry.snapshot().hosts[0].spaces.clone();
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].key.path, "/mine");

        let before = registry.snapshot();
        registry.replace_spaces(
            &host_id(HOST_B),
            vec![space(HOST_B, "/x", Vec::new())],
            backend(),
        );
        assert_eq!(registry.snapshot(), before);
    }

    #[test]
    fn set_host_id_records_the_id_and_every_mutation_bumps_the_revision() {
        let mut registry = HostRegistry::new(config(None), vec![host("mini", None)]);
        assert_eq!(registry.snapshot().revision, DecimalU64(0));
        registry.set_host_id("mini", &host_id(HOST_A));
        assert_eq!(registry.snapshot().revision, DecimalU64(1));
        assert_eq!(registry.snapshot().hosts[0].host_id, Some(host_id(HOST_A)));
        registry.set_connection("mini", ConnectionState::Connected);
        assert_eq!(registry.snapshot().revision, DecimalU64(2));
    }

    #[test]
    fn a_tracker_goes_to_the_host_it_names() {
        let item = TrackerItem {
            id: 7,
            space: "/work".to_string(),
            title: "Review it".to_string(),
            status: ItemStatus::WaitingOnOperator,
            detail: None,
            links: Vec::new(),
            owner: None,
            written_ms: 1,
            checked_ms: 1,
            status_ms: 1,
            wait: None,
            done_by: None,
            postponed_until_ms: None,
            start: None,
            answer: None,
            answer_to: None,
            start_press: None,
            answer_press: None,
        };
        let hosts = vec![host("a", Some(HOST_A)), host("b", Some(HOST_B))];
        let mut registry = HostRegistry::new(config(None), hosts);
        let ids = |registry: &HostRegistry| -> Vec<Vec<u64>> {
            let hosts = registry.snapshot().hosts;
            let ids = |host: &HostView| host.tracker.iter().map(|item| item.id.0).collect();
            hosts.iter().map(ids).collect()
        };
        let list = || Some(vec![item.clone()]);
        assert!(registry.replace_tracker(&host_id(HOST_B), list()));
        assert_eq!(ids(&registry), [vec![], vec![7]]);
        assert!(!registry.replace_tracker(&host_id(HOST_B), list()));
        // One that couldn't be sent leaves the last one, and says so until one comes.
        let unsent = |registry: &HostRegistry| registry.snapshot().hosts[1].tracker_unsent;
        assert!(registry.replace_tracker(&host_id(HOST_B), None));
        assert!(!registry.replace_tracker(&host_id(HOST_B), None));
        assert_eq!(
            (ids(&registry), unsent(&registry)),
            (vec![vec![], vec![7]], true)
        );
        assert!(registry.replace_tracker(&host_id(HOST_B), list()));
        assert!(!unsent(&registry));
        assert!(registry.replace_tracker(&host_id(HOST_B), Some(Vec::new())));
        assert_eq!(ids(&registry), [Vec::<u64>::new(), vec![]]);
    }

    #[test]
    fn questions_go_to_the_host_they_name() {
        let hosts = vec![host("a", Some(HOST_A)), host("b", Some(HOST_B))];
        let mut registry = HostRegistry::new(config(None), hosts);
        let list = |total| Questions {
            total,
            questions: Vec::new(),
        };
        assert!(registry.replace_questions(&host_id(HOST_B), list(3)));
        let totals = |registry: &HostRegistry| {
            let hosts = registry.snapshot().hosts;
            [hosts[0].questions_total, hosts[1].questions_total]
        };
        assert_eq!(totals(&registry), [0, 3]);
        assert!(!registry.replace_questions(&host_id(HOST_B), list(3)));
        assert!(registry.replace_questions(&host_id(HOST_B), list(0)));
        assert_eq!(totals(&registry), [0, 0]);
    }
}
