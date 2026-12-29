#![cfg(feature = "test-support")]
//! Approving the panels an update of their plugin leaves waiting, all at once (#527): what the
//! review of the update and the plugin list offer, and what the user's approval comes to. Over
//! the running server with a scripted plugin helper and a fixed host trust.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::fs;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use combine_protocol::{
    ClientMessage, CopyState, DaemonMessage, GetExecutionManifest, HostId, InstallAction,
    InstalledPlugin, NotApprovedReason, PanelManifest, PanelNotApproved, PanelState, ParamSource,
    PluginHelperAction, PluginHelperReply, PluginHelperRequest, PluginHome, PluginManagement,
    PluginOp, PluginOutcome, PluginPreview, PluginRefusalCode, PluginReview, PluginTarget,
    ProjectState, RequestId, UpdatedPanels, PROTOCOL_VERSION, UPDATED_PANELS_MAX,
};
use combined::model::{parse_trust_file, Origin, Scope, SpaceId};
use combined::ports::{HostTrust, LoadedPlugin, PluginHost, PluginHostError};
use combined::testing::{FixedHostTrust, WireClient, ANSWER_WAIT};
use daemon_support::wait_until;
use panel_support::watch_panels;
use plugin_support::{panel_path, World, LOADER, SETTINGS};
use serde_json::{json, Value};

/// The files of `acme` at `release`: `edit` changes the manifest the tests start from.
fn acme(release: &str, edit: impl FnOnce(&mut Value)) -> Vec<(String, String)> {
    let mut manifest = json!({
        "version": 1, "name": "acme", "release": release, "kinds": ["item"],
        "capabilities": {"cli": ["acme-list"], "mcp": []},
        "panels": {
            "log": {"title": "Log", "produces": "combine/log@1", "loader": "l.js",
                "params": {"type": "object", "additionalProperties": false, "properties": {
                    "limit": {"type": "integer", "default": 10},
                    "project": {"type": "string", "x-combine-setting": "acme.project"}}}},
            "items": {"title": "Items", "kind": "acme@1/item", "loader": "l.js"}
        }
    });
    edit(&mut manifest);
    vec![
        ("plugin.json".into(), manifest.to_string()),
        ("l.js".into(), format!("{LOADER}\n// {release}")),
        ("kinds/item.json".into(), item("combine/issue@1")),
    ]
}

fn item(record: &str) -> String {
    json!({"version": 1, "title": "Items", "record": record, "view": {}}).to_string()
}

fn plain(release: &str) -> Vec<(String, String)> {
    acme(release, |_| {})
}

fn refs(files: &[(String, String)]) -> Vec<(&str, &str)> {
    files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect()
}

fn target() -> PluginTarget {
    PluginTarget {
        name: "acme".into(),
        scope: PluginHome::Host {},
    }
}

/// What confirming the update does to the host.
#[derive(Clone, Copy, PartialEq)]
enum Commit {
    Installs,
    /// The plugin is installed, and the rest of the update fails.
    HalfWay,
    /// Nothing is changed.
    Refuses,
}

/// A helper that offers the update to `next`, as the real one does.
struct Helper {
    trust: OnceLock<Arc<FixedHostTrust>>,
    next: Mutex<Vec<(String, String)>>,
    commit: Mutex<Commit>,
    hold: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    /// Holds a list once it has read what is installed.
    hold_list: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl Helper {
    fn trust(&self) -> &FixedHostTrust {
        self.trust.get().expect("the world is up")
    }
}

fn entry(plugin: &LoadedPlugin) -> InstalledPlugin {
    let (scope, project) = match &plugin.install.scope {
        Scope::Host => (PluginHome::Host {}, ProjectState::NotProject),
        Scope::Project(path) => (
            PluginHome::Project { path: path.clone() },
            ProjectState::Present,
        ),
    };
    InstalledPlugin {
        target: PluginTarget {
            name: plugin.install.name.clone(),
            scope,
        },
        release: plugin.install.release.to_string(),
        plugin_hash: plugin.install.hash.clone(),
        project,
        copy: CopyState::Good {},
        update: None,
        needs_approval: Vec::new(),
        needs_approval_count: 0,
        not_set_up: 0,
        missing_programs: Vec::new(),
        updated_panels: None,
    }
}

impl PluginHost for Helper {
    fn call(&self, request: PluginHelperRequest) -> Result<PluginHelperReply, PluginHostError> {
        let next = self.next.lock().unwrap().clone();
        let manifest: Value = serde_json::from_str(&next[0].1).unwrap();
        let release = manifest["release"].as_str().unwrap().to_owned();
        let mut installed = Vec::new();
        if request.action == (PluginHelperAction::List {}) {
            let plugins = self.trust().current().plugins;
            let acme = plugins.iter().filter(|p| p.install.name == "acme");
            installed.extend(acme.map(entry));
            if let Some((entered, release)) = self.hold_list.lock().unwrap().take() {
                entered.send(()).unwrap();
                release.recv_timeout(ANSWER_WAIT).unwrap();
            }
        }
        let mut copy = None;
        let outcome = match request.action {
            PluginHelperAction::List {} => PluginOutcome::Listed {
                installed,
                starters: Vec::new(),
                starters_missing: false,
                settings_unusable: false,
            },
            PluginHelperAction::Preview { .. } => {
                copy = Some("/staged/acme".to_owned());
                PluginOutcome::Review {
                    offer: None,
                    review: Box::new(PluginReview::Install {
                        target: target(),
                        release,
                        action: InstallAction::Update {
                            from: "1.0.0".into(),
                        },
                        old_copy_unusable: false,
                        panels: Vec::new(),
                        removed_panels: Vec::new(),
                        removed_sources: Vec::new(),
                        sources: Vec::new(),
                        unchecked: Vec::new(),
                        files: Vec::new(),
                        skipped: Vec::new(),
                        plugin_hash: self.trust().stage(Scope::Host, &refs(&next)),
                        notes: Vec::new(),
                    }),
                    updated_panels: None,
                }
            }
            PluginHelperAction::Commit { .. } => {
                if let Some((entered, release)) = self.hold.lock().unwrap().take() {
                    entered.send(()).unwrap();
                    release.recv_timeout(ANSWER_WAIT).unwrap();
                }
                let commit = *self.commit.lock().unwrap();
                if commit != Commit::Refuses {
                    self.trust().install(Scope::Host, &refs(&next));
                }
                match commit {
                    Commit::Installs => PluginOutcome::Done {
                        release: None,
                        guidance: None,
                        needs_approval: false,
                    },
                    Commit::HalfWay => PluginOutcome::Partial {
                        message: "acme was installed, but its sources weren't approved.".into(),
                        plugin_changed: true,
                        sources_changed: false,
                    },
                    Commit::Refuses => refused(PluginRefusalCode::Changed),
                }
            }
        };
        Ok(PluginHelperReply {
            version: PROTOCOL_VERSION,
            outcome,
            digest: Some("digest".into()),
            copy,
        })
    }

    fn shutdown(&self) {}
}

fn refused(code: PluginRefusalCode) -> PluginOutcome {
    PluginOutcome::Refused {
        code,
        message: None,
    }
}

/// A daemon with `acme` 1.0.0 installed and an app window that watches no space.
struct Rig {
    world: World,
    helper: Arc<Helper>,
    app: WireClient,
    requests: u64,
}

fn rig() -> Rig {
    let helper = Arc::new(Helper {
        trust: OnceLock::new(),
        next: Mutex::new(plain("1.1.0")),
        commit: Mutex::new(Commit::Installs),
        hold: Mutex::new(None),
        hold_list: Mutex::new(None),
    });
    let world = World::managed_by(helper.clone());
    let _ = helper.trust.set(world.trust.clone());
    world.trust.install(Scope::Host, &refs(&plain("1.0.0")));
    let app = world.rig.client();
    let mut rig = Rig {
        world,
        helper,
        app,
        requests: 0,
    };
    rig.world.watch();
    rig
}

fn panel_file(plugin: &str, params: Value) -> String {
    json!({"version": 1, "plugin": plugin, "params": params}).to_string()
}

impl Rig {
    /// A panel the user approved, as it is now.
    fn in_use(&mut self, id: &str, plugin: &str, params: Value) {
        self.world
            .write(&panel_path(id), &panel_file(plugin, params));
        self.approve(id);
    }

    fn approve(&mut self, id: &str) {
        let deadline = std::time::Instant::now() + ANSWER_WAIT;
        loop {
            let manifest = self.world.wait_manifest(id);
            if self.world.approve_with(id, &manifest.manifest_hash).is_ok() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{id} was never approved"
            );
        }
    }

    /// Waits until the panel `id` has a manifest other than `hash`.
    fn wait_changed(&mut self, id: &str, hash: &str) {
        assert!(wait_until(ANSWER_WAIT, || self
            .world
            .manifest(id)
            .is_ok_and(|manifest| manifest.manifest_hash != hash)));
    }

    fn send(&mut self, op: PluginOp) -> RequestId {
        self.requests += 1;
        let request = RequestId(self.requests);
        self.app
            .send(&ClientMessage::PluginManagement(PluginManagement {
                request,
                host_id: HostId("host-a".into()),
                op,
            }));
        request
    }

    fn answer(&self, request: RequestId) -> PluginOutcome {
        match self.app.recv() {
            DaemonMessage::PluginManagementResult(result) => {
                assert_eq!(result.request, request);
                result.result
            }
            other => panic!("expected a plugin result, got {other:?}"),
        }
    }

    fn ask(&mut self, op: PluginOp) -> PluginOutcome {
        let request = self.send(op);
        self.answer(request)
    }

    /// The review of the update to `files`: its offer to confirm, and the panels it names.
    fn review(&mut self, files: Vec<(String, String)>) -> (u64, Option<UpdatedPanels>) {
        *self.helper.next.lock().unwrap() = files;
        let of = PluginPreview::Starter { target: target() };
        match self.ask(PluginOp::Preview { of }) {
            PluginOutcome::Review {
                offer: Some(offer),
                updated_panels,
                ..
            } => (offer, updated_panels),
            other => panic!("expected a review, got {other:?}"),
        }
    }

    fn update(&mut self, files: Vec<(String, String)>) -> Option<UpdatedPanels> {
        let (offer, updated) = self.review(files);
        let done = self.ask(PluginOp::Confirm { offer });
        assert!(matches!(done, PluginOutcome::Done { .. }), "{done:?}");
        updated
    }

    /// What the plugin list offers for the host's `acme`.
    fn listed(&mut self) -> Option<UpdatedPanels> {
        self.listed_for(&PluginHome::Host {})
    }

    fn listed_for(&mut self, scope: &PluginHome) -> Option<UpdatedPanels> {
        match self.ask(PluginOp::List {}) {
            PluginOutcome::Listed { installed, .. } => {
                let mut rows = installed.into_iter();
                rows.find(|row| row.target.scope == *scope)
                    .unwrap()
                    .updated_panels
            }
            other => panic!("expected a list, got {other:?}"),
        }
    }

    fn approve_all(&mut self, offered: &UpdatedPanels) -> Vec<PanelNotApproved> {
        match self.ask(approval_of(offered)) {
            PluginOutcome::PanelsApproved { not_approved } => not_approved,
            other => panic!("expected panels_approved, got {other:?}"),
        }
    }

    fn state(&mut self, id: &str) -> PanelState {
        let (_, panels) = self.world.rewatch();
        plugin_support::entry(&panels, id).state
    }
}

fn approval_of(offered: &UpdatedPanels) -> PluginOp {
    PluginOp::ApprovePanels {
        panels: offered
            .panels
            .iter()
            .map(|panel| PanelManifest {
                space: panel.space.clone(),
                panel: panel.panel.clone(),
                manifest_hash: panel.manifest_hash.clone(),
                approved_hash: panel.approved_hash.clone(),
            })
            .collect(),
    }
}

fn names(offered: &Option<UpdatedPanels>) -> Vec<&str> {
    let panels = offered.iter().flat_map(|offered| &offered.panels);
    panels.map(|panel| panel.panel.as_str()).collect()
}

/// A second space with the approved panel `there`, which no window watches.
fn other_space(rig: &mut Rig) -> SpaceId {
    let folder: PathBuf = PathBuf::from(&rig.world.space.0).with_file_name("other");
    fs::create_dir_all(folder.join(".git")).unwrap();
    let space = SpaceId(folder.to_str().unwrap().to_owned());
    rig.world.rig.store.write_outside(
        &space,
        &panel_path("there"),
        panel_file("acme@1/log", json!({})).into_bytes(),
    );
    rig.world.rig.spawn_terminal_in(&folder);
    let mut window = rig.world.rig.client();
    watch_panels(&mut window, &space, 1);
    let mut request = 1;
    let deadline = std::time::Instant::now() + ANSWER_WAIT;
    let hash = loop {
        request += 1;
        window.send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
            request: RequestId(request),
            space: space.0.clone(),
            panel: "there".into(),
        }));
        let answer = rig
            .world
            .next(&window, ANSWER_WAIT, |message| match message {
                DaemonMessage::ExecutionManifest(manifest) => {
                    Some(Some(manifest.manifest_hash.clone()))
                }
                DaemonMessage::Error(_) => Some(None),
                _ => None,
            });
        if let Some(Some(hash)) = answer {
            break hash;
        }
        assert!(std::time::Instant::now() < deadline, "no manifest there");
    };
    rig.world
        .trust
        .approve(&hash, &space.0, "there", Default::default());
    space
}

#[test]
fn an_update_offers_the_panels_in_use_of_every_space_and_one_click_approves_them() {
    let mut rig = rig();
    rig.in_use("mine", "acme@1/log", json!({"limit": 5}));
    rig.in_use("items", "acme@1/items", json!({}));
    // Another plugin's panel is no part of it.
    rig.in_use("jira", "jira@1/log", json!({}));
    let there = other_space(&mut rig);
    assert_eq!(rig.listed(), None, "nothing waits before the update");

    let offered = rig.update(plain("1.1.0"));
    let mut found = names(&offered);
    found.sort_unstable();
    assert_eq!(found, ["items", "mine", "there"]);
    let offered = offered.unwrap();
    let there_too = |panel: &combine_protocol::UpdatedPanel| panel.space == there.0;
    assert_eq!(offered.panels.iter().filter(|p| there_too(p)).count(), 1);
    assert!(offered.panels.iter().any(|panel| panel.title == "Items"));
    assert_eq!(offered.more, 0);
    assert!(!offered.pages);
    let nothing_new = [&offered.commands, &offered.tools, &offered.kinds];
    assert!(nothing_new.iter().all(|names| names.is_empty()));

    // The update alone approves none of them, and the list then offers the same.
    let (writes, recorded) = (rig.world.trust.writes(), rig.world.trust.recorded().len());
    assert_eq!(rig.state("mine"), PanelState::Untrusted);
    assert_eq!(rig.listed().as_ref(), Some(&offered));
    assert_eq!(rig.world.trust.writes(), writes);

    assert_eq!(rig.approve_all(&offered), []);
    assert_eq!(rig.world.trust.writes(), writes + 1, "one write");
    let approvals = rig.world.trust.recorded().split_off(recorded);
    assert_eq!(approvals.len(), 3);
    assert!(approvals.iter().all(|record| record.origin == Origin::User));
    assert_ne!(rig.state("mine"), PanelState::Untrusted);
    assert_ne!(rig.state("items"), PanelState::Untrusted);
    assert_eq!(rig.listed(), None);
}

#[test]
fn what_the_update_newly_allows_is_named() {
    let mut rig = rig();
    rig.in_use("mine", "acme@1/log", json!({}));
    rig.in_use("items", "acme@1/items", json!({}));
    let mut files = acme("1.1.0", |manifest| {
        manifest["capabilities"] = json!({"cli": ["acme-list", "acme-save"], "mcp": ["acme/edit"]});
    });
    files[2].1 = item("combine/pull_request@1");
    let offered = rig.review(files).1.unwrap();
    assert_eq!(offered.panels.len(), 2);
    assert_eq!(offered.commands, ["acme-save"]);
    assert_eq!(offered.tools, ["acme/edit"]);
    assert_eq!(offered.kinds, ["acme/item"]);
}

#[test]
fn a_command_two_updates_added_is_named_after_the_second() {
    let mut rig = rig();
    rig.in_use("mine", "acme@1/log", json!({}));
    let with = |release: &str, labels: &[&str]| {
        let cli = json!(labels);
        acme(release, move |manifest| {
            manifest["capabilities"]["cli"] = cli
        })
    };
    rig.update(with("1.1.0", &["acme-list", "one"]));
    let offered = rig.update(with("1.2.0", &["acme-list", "one", "two"]));
    assert_eq!(offered.unwrap().commands, ["one", "two"]);
}

#[test]
fn anything_but_the_plugin_that_changed_asks_by_itself() {
    // A panel never approved.
    let mut never = rig();
    never
        .world
        .write(&panel_path("p"), &panel_file("acme@1/log", json!({})));
    never.world.wait_manifest("p");
    assert_eq!(never.review(plain("1.1.0")).1, None, "never approved");

    // A parameter of the panel changed since.
    let mut param = rig();
    param.in_use("p", "acme@1/log", json!({"limit": 5}));
    let before = param.world.wait_manifest("p").manifest_hash;
    let changed = panel_file("acme@1/log", json!({"limit": 6}));
    param.world.write(&panel_path("p"), &changed);
    param.wait_changed("p", &before);
    assert_eq!(param.review(plain("1.1.0")).1, None, "a parameter");

    // The same value, now from the panel instead of the plugin's default. The hash stays.
    let mut moved = rig();
    moved.in_use("p", "acme@1/log", json!({}));
    let approved = moved.world.wait_manifest("p").manifest_hash;
    let explicit = panel_file("acme@1/log", json!({"limit": 10}));
    moved.world.write(&panel_path("p"), &explicit);
    assert!(wait_until(ANSWER_WAIT, || {
        let manifest = moved.world.wait_manifest("p");
        assert_eq!(manifest.manifest_hash, approved);
        let limit = manifest.params.iter().find(|param| param.name == "limit");
        limit.is_some_and(|limit| limit.from == ParamSource::Panel)
    }));
    assert_eq!(moved.review(plain("1.1.0")).1, None, "a parameter's source");

    // The update itself changes a value, or where it comes from.
    let mut defaults = rig();
    defaults.in_use("p", "acme@1/log", json!({}));
    let limit = |value: Value| {
        acme("1.1.0", |manifest| {
            manifest["panels"]["log"]["params"]["properties"]["limit"] = value;
        })
    };
    let other = limit(json!({"type": "integer", "default": 11}));
    assert_eq!(defaults.review(other).1, None, "a default");
    let new = acme("1.1.0", |manifest| {
        manifest["panels"]["log"]["params"]["properties"]["more"] =
            json!({"type": "boolean", "default": true});
    });
    assert_eq!(defaults.review(new).1, None, "a new parameter");

    // The approval was withdrawn.
    let mut withdrawn = rig();
    withdrawn.in_use("p", "acme@1/log", json!({}));
    withdrawn.update(plain("1.1.0"));
    assert_eq!(names(&withdrawn.listed()), ["p"]);
    let snapshot = withdrawn.world.trust.current();
    let mut file: Value = serde_json::from_str(&snapshot.file.encode()).unwrap();
    file["manifests"] = json!([]);
    let file = parse_trust_file(file.to_string().as_bytes()).unwrap();
    withdrawn.world.trust.set(file, (*snapshot.plugins).clone());
    assert!(wait_until(ANSWER_WAIT, || withdrawn.listed().is_none()));
}

/// `acme`'s panel fills a kind of `base`, which its own plugin updates on its own.
#[test]
fn a_change_of_another_plugins_kind_asks_by_itself() {
    let base = |release: &str, record: &str| {
        let manifest = json!({"version": 1, "name": "base", "release": release, "kinds": ["item"],
            "panels": {"items": {"title": "Items", "kind": "base@1/item", "loader": "l.js"}}});
        vec![
            ("plugin.json".to_owned(), manifest.to_string()),
            ("l.js".to_owned(), LOADER.to_owned()),
            ("kinds/item.json".to_owned(), item(record)),
        ]
    };
    let filling = |release: &str| {
        acme(release, |manifest| {
            manifest["panels"]["items"]["kind"] = json!("base@1/item");
        })
    };
    let mut rig = rig();
    let trust = rig.world.trust.clone();
    trust.install(Scope::Host, &refs(&base("1.0.0", "combine/issue@1")));
    trust.install(Scope::Host, &refs(&filling("1.0.0")));
    rig.in_use("p", "acme@1/items", json!({}));
    let before = rig.world.wait_manifest("p").manifest_hash;
    assert_eq!(names(&rig.review(filling("1.1.0")).1), ["p"]);

    trust.install(Scope::Host, &refs(&base("1.1.0", "combine/pull_request@1")));
    rig.wait_changed("p", &before);
    assert_eq!(rig.listed(), None, "acme is the same");
    let approved = before.clone();
    let shown = |manifest_hash: String, space: &SpaceId| UpdatedPanels {
        panels: vec![combine_protocol::UpdatedPanel {
            space: space.0.clone(),
            panel: "p".into(),
            title: "Items".into(),
            manifest_hash,
            approved_hash: approved.clone(),
        }],
        more: 0,
        commands: Vec::new(),
        tools: Vec::new(),
        kinds: Vec::new(),
        pages: false,
    };
    let space = rig.world.space.clone();
    let waiting = rig.world.wait_manifest("p").manifest_hash;
    let left = rig.approve_all(&shown(waiting.clone(), &space));
    assert_eq!(left[0].reason, NotApprovedReason::Changed);

    // Nor does an update of acme sweep in what base changed.
    assert_eq!(rig.update(filling("1.1.0")), None);
    rig.wait_changed("p", &waiting);
    let updated = rig.world.wait_manifest("p").manifest_hash;
    let left = rig.approve_all(&shown(updated, &space));
    assert_eq!(left[0].reason, NotApprovedReason::Changed);
}

/// The approval of `p` as it waits now, told against `approved`, which no list offers.
fn unoffered(rig: &mut Rig, approved: &str) -> UpdatedPanels {
    UpdatedPanels {
        panels: vec![combine_protocol::UpdatedPanel {
            space: rig.world.space.0.clone(),
            panel: "p".into(),
            title: "P".into(),
            manifest_hash: rig.world.wait_manifest("p").manifest_hash,
            approved_hash: approved.to_owned(),
        }],
        more: 0,
        commands: Vec::new(),
        tools: Vec::new(),
        kinds: Vec::new(),
        pages: false,
    }
}

/// The host's major 1 fills a kind of the project's own major 2.
#[test]
fn a_change_of_another_majors_kind_asks_by_itself() {
    let filling = |release: &str, record: &str| {
        let mut files = acme(release, |manifest| {
            manifest["panels"]["items"]["kind"] = json!("acme@2/item");
        });
        files[2].1 = item(record);
        files
    };
    let mut rig = rig();
    let trust = rig.world.trust.clone();
    let project = Scope::Project(rig.world.space.0.clone());
    trust.install(project.clone(), &refs(&filling("2.0.0", "combine/issue@1")));
    trust.install(Scope::Host, &refs(&filling("1.0.0", "combine/issue@1")));
    rig.in_use("p", "acme@1/items", json!({}));
    let before = rig.world.wait_manifest("p").manifest_hash;
    let update = filling("1.1.0", "combine/issue@1");
    assert_eq!(names(&rig.review(update.clone()).1), ["p"]);

    trust.install(project, &refs(&filling("2.1.0", "combine/pull_request@1")));
    rig.wait_changed("p", &before);
    let waiting = rig.world.wait_manifest("p").manifest_hash;
    assert_eq!(rig.update(update), None);
    rig.wait_changed("p", &waiting);
    assert_eq!(rig.listed(), None);
    let offer = unoffered(&mut rig, &before);
    let left = rig.approve_all(&offer);
    assert_eq!(left[0].reason, NotApprovedReason::Changed);
}

/// Its file names another major, or another panel of the plugin, once the update is in.
#[test]
fn a_panel_pointed_at_something_else_asks_by_itself() {
    for (release, reference) in [("2.0.0", "acme@2/log"), ("1.1.0", "acme@1/other")] {
        let files = |release: &str| {
            acme(release, |manifest| {
                manifest["panels"]["other"] = manifest["panels"]["log"].clone();
            })
        };
        let mut rig = rig();
        rig.world.trust.install(Scope::Host, &refs(&files("1.0.0")));
        rig.in_use("p", "acme@1/log", json!({}));
        let before = rig.world.wait_manifest("p").manifest_hash;
        rig.update(files(release));
        rig.world
            .write(&panel_path("p"), &panel_file(reference, json!({})));
        let named = format!("\"panel_type\":\"{}\"", &reference[7..]);
        assert!(wait_until(ANSWER_WAIT, || rig
            .world
            .manifest("p")
            .is_ok_and(
                |now| now.manifest_hash != before && now.manifest.as_str().contains(&named)
            )));
        assert_eq!(rig.listed(), None, "{reference}");
        let offer = unoffered(&mut rig, &before);
        let left = rig.approve_all(&offer);
        assert_eq!(left[0].reason, NotApprovedReason::Changed, "{reference}");
    }
}

#[test]
fn a_setting_counts_only_with_the_value_approved() {
    let mut rig = rig();
    let project = |name: &str| json!({"version": 1, "settings": {"acme.project": name}});
    rig.world.write(SETTINGS, &project("ONE").to_string());
    rig.world
        .write(&panel_path("p"), &panel_file("acme@1/log", json!({})));
    assert!(wait_until(ANSWER_WAIT, || rig
        .world
        .manifest("p")
        .is_ok_and(|manifest| manifest
            .manifest
            .as_str()
            .contains("ONE"))));
    rig.approve("p");
    let offered = rig.update(plain("1.1.0")).expect("the same value");

    let before = rig.world.wait_manifest("p").manifest_hash;
    rig.world.write(SETTINGS, &project("TWO").to_string());
    rig.wait_changed("p", &before);
    assert_eq!(rig.listed(), None);
    let left = rig.approve_all(&offered);
    assert_eq!(left[0].reason, NotApprovedReason::Changed);

    rig.world.write(SETTINGS, &project("ONE").to_string());
    assert!(wait_until(ANSWER_WAIT, || rig.listed().is_some()));
    assert_eq!(rig.approve_all(&offered), []);
    let record = rig.world.trust.recorded().pop().unwrap();
    assert_eq!(record.settings["acme.project"], json!("ONE"));
}

#[test]
fn only_the_manifests_shown_are_approved_and_the_others_are_named() {
    let mut rig = rig();
    for id in ["kept", "changed", "closed"] {
        rig.in_use(id, "acme@1/log", json!({"limit": id.len()}));
    }
    rig.update(plain("1.1.0"));
    let mut offered = rig.listed().unwrap();
    assert_eq!(offered.panels.len(), 3);
    let elsewhere = combine_protocol::UpdatedPanel {
        space: "/no/such/space".into(),
        ..offered.panels[0].clone()
    };
    offered.panels.push(elsewhere);

    let before = rig.world.wait_manifest("changed").manifest_hash;
    let other = panel_file("acme@1/log", json!({"limit": 99}));
    rig.world.write(&panel_path("changed"), &other);
    rig.wait_changed("changed", &before);
    let store = rig.world.rig.store.clone();
    store.remove_outside(&rig.world.space, &panel_path("closed"));
    assert!(wait_until(ANSWER_WAIT, || names(&rig.listed()) == ["kept"]));

    let left = rig.approve_all(&offered);
    let reasons: Vec<(&str, NotApprovedReason)> =
        left.iter().map(|p| (p.panel.as_str(), p.reason)).collect();
    assert_eq!(
        reasons,
        [
            ("changed", NotApprovedReason::Changed),
            ("closed", NotApprovedReason::Gone),
            (&*offered.panels[3].panel, NotApprovedReason::Gone),
        ]
    );
    assert_ne!(rig.state("kept"), PanelState::Untrusted);
    assert_eq!(rig.state("changed"), PanelState::Untrusted);
}

#[test]
fn a_second_update_meanwhile_leaves_the_panels_waiting() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    let first = rig.update(plain("1.1.0")).unwrap();
    rig.update(plain("1.2.0"));
    let left = rig.approve_all(&first);
    assert_eq!(left[0].reason, NotApprovedReason::Changed);
    // It is offered again, as it is now.
    let second = rig.listed().unwrap();
    assert_ne!(
        second.panels[0].manifest_hash,
        first.panels[0].manifest_hash
    );
    assert_eq!(rig.approve_all(&second), []);
}

/// An offer says what is new since one approval. Another approval since can make more of it new.
#[test]
fn an_offer_counts_only_against_the_approval_it_was_compared_with() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    let with = |release: &str, labels: &[&str]| {
        let cli = json!(labels);
        acme(release, move |manifest| {
            manifest["capabilities"]["cli"] = cli
        })
    };
    let waiting = with("1.1.0", &["acme-list", "acme-new"]);
    let stale = rig.update(waiting.clone()).unwrap();
    assert_eq!(stale.commands, ["acme-new"]);

    // Another window approves a release without `acme-list`, and the first one comes back.
    let before = rig.world.wait_manifest("p").manifest_hash;
    rig.update(with("1.2.0", &["acme-other"]));
    rig.wait_changed("p", &before);
    rig.approve("p");
    let fresh = rig.update(waiting).unwrap();
    assert_eq!(fresh.commands, ["acme-list", "acme-new"]);
    assert_eq!(
        fresh.panels[0].manifest_hash, stale.panels[0].manifest_hash,
        "the same manifest again"
    );
    let writes = rig.world.trust.writes();
    let left = rig.approve_all(&stale);
    assert_eq!(left[0].reason, NotApprovedReason::ApprovalChanged);
    assert_eq!(rig.world.trust.writes(), writes);
    assert_eq!(rig.approve_all(&fresh), []);
}

#[test]
fn a_panel_another_window_approved_is_approved() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    let offered = rig.update(plain("1.1.0")).unwrap();
    rig.approve("p");
    let writes = rig.world.trust.writes();
    assert_eq!(rig.approve_all(&offered), []);
    assert_eq!(rig.world.trust.writes(), writes, "nothing to write");
}

#[test]
fn an_update_that_ends_half_way_or_not_at_all() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    for (commit, waits) in [(Commit::Refuses, false), (Commit::HalfWay, true)] {
        *rig.helper.commit.lock().unwrap() = commit;
        let (offer, shown) = rig.review(plain("1.1.0"));
        let ended = rig.ask(PluginOp::Confirm { offer });
        assert!(!matches!(ended, PluginOutcome::Done { .. }));
        assert_eq!(rig.listed(), shown.clone().filter(|_| waits));
        if !waits {
            // The panel still runs the old version, so the hash shown isn't its own.
            let left = rig.approve_all(&shown.unwrap());
            assert_eq!(left[0].reason, NotApprovedReason::Changed);
        }
    }
}

#[test]
fn a_plugin_that_cannot_be_used_is_not_ready() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    let offered = rig.update(plain("1.1.0")).unwrap();
    let plugins = rig.world.trust.current().plugins;
    let hash = &plugins.last().unwrap().install.hash;
    rig.world.trust.break_plugin(hash, "its files are gone");
    assert!(wait_until(ANSWER_WAIT, || rig.listed().is_none()));
    let left = rig.approve_all(&offered);
    assert_eq!(left[0].reason, NotApprovedReason::NotReady);
}

#[test]
fn a_failed_write_approves_nothing_and_says_so() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    rig.in_use("q", "acme@1/items", json!({}));
    let offered = rig.update(plain("1.1.0")).unwrap();
    rig.world.trust.fail_records(true);
    match rig.ask(approval_of(&offered)) {
        PluginOutcome::Refused {
            code: PluginRefusalCode::Refused,
            message: Some(message),
        } => assert!(message.ends_with("No panel was approved."), "{message}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(rig.listed(), Some(offered));
}

/// A list read before another window's update shows the old copy, so it offers nothing of the
/// new one, whether or not the release is another.
#[test]
fn a_list_offers_no_panels_of_a_copy_it_does_not_show() {
    let same_release = acme("1.1.0", |manifest| {
        manifest["panels"]["log"]["title"] = json!("X")
    });
    for replacement in [plain("1.2.0"), same_release] {
        let mut rig = rig();
        rig.in_use("p", "acme@1/log", json!({}));
        rig.update(plain("1.1.0"));
        let (entered_tx, entered) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        *rig.helper.hold_list.lock().unwrap() = Some((entered_tx, release_rx));
        let list = rig.send(PluginOp::List {});
        entered.recv_timeout(ANSWER_WAIT).unwrap();
        let first = std::mem::replace(&mut rig.app, rig.world.rig.client());
        rig.update(replacement);
        release.send(()).unwrap();
        rig.app = first;
        match rig.answer(list) {
            PluginOutcome::Listed { installed, .. } => {
                assert_eq!(installed[0].release, "1.1.0");
                assert_eq!(installed[0].updated_panels, None);
            }
            other => panic!("expected a list, got {other:?}"),
        }
        assert_eq!(names(&rig.listed()), ["p"], "read again");
    }
}

#[test]
fn an_approval_waits_for_no_commit() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    let offered = rig.update(plain("1.1.0")).unwrap();
    let (offer, _) = rig.review(plain("1.2.0"));
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    *rig.helper.hold.lock().unwrap() = Some((entered_tx, release_rx));
    let confirm = rig.send(PluginOp::Confirm { offer });
    entered.recv_timeout(ANSWER_WAIT).unwrap();
    // The same window, and another one.
    let busy = refused(PluginRefusalCode::Busy);
    assert_eq!(rig.ask(approval_of(&offered)), busy);
    let first = std::mem::replace(&mut rig.app, rig.world.rig.client());
    assert_eq!(rig.ask(approval_of(&offered)), busy);
    release.send(()).unwrap();
    rig.app = first;
    assert!(matches!(rig.answer(confirm), PluginOutcome::Done { .. }));
}

#[test]
fn a_space_with_its_own_install_is_no_part_of_the_hosts_update() {
    let mut rig = rig();
    let project = Scope::Project(rig.world.space.0.clone());
    rig.world.trust.install(project, &refs(&plain("1.0.0")));
    rig.in_use("p", "acme@1/log", json!({}));
    assert_eq!(rig.review(plain("1.1.0")).1, None);

    // With both updated to the same files, the panel belongs to the install it runs.
    let before = rig.world.wait_manifest("p").manifest_hash;
    for scope in [Scope::Host, Scope::Project(rig.world.space.0.clone())] {
        rig.world.trust.install(scope, &refs(&plain("1.1.0")));
    }
    rig.wait_changed("p", &before);
    let path = rig.world.space.0.clone();
    assert_eq!(names(&rig.listed_for(&PluginHome::Project { path })), ["p"]);
    assert_eq!(rig.listed(), None);
}

#[test]
fn a_long_list_is_cut_and_counted() {
    let mut rig = rig();
    // They run the same, so one approval covers them all.
    let count = UPDATED_PANELS_MAX + 2;
    for n in 0..count {
        let file = panel_file("acme@1/log", json!({}));
        rig.world.write(&panel_path(&format!("p{n:03}")), &file);
    }
    rig.approve("p000");
    assert!(wait_until(ANSWER_WAIT, || rig
        .world
        .rewatch()
        .1
        .panels
        .iter()
        .filter(|panel| panel.state != PanelState::Untrusted)
        .count()
        == count));
    let offered = rig.review(plain("1.1.0")).1.unwrap();
    assert_eq!(offered.panels.len(), UPDATED_PANELS_MAX);
    assert_eq!(offered.more, 2);
}

/// What a panel was approved to run is known only while the daemon that ran it does, so after a
/// restart each one asks by itself.
#[test]
fn a_restart_after_the_update_asks_one_by_one() {
    let mut rig = rig();
    rig.in_use("p", "acme@1/log", json!({}));
    let offered = rig.update(plain("1.1.0")).unwrap();
    rig.world.rig.restart();
    rig.world.client = rig.world.rig.client();
    rig.app = rig.world.rig.client();
    rig.world.watch();
    rig.world.wait_manifest("p");
    assert_eq!(rig.listed(), None);
    let left = rig.approve_all(&offered);
    assert_eq!(left[0].reason, NotApprovedReason::Changed);
    assert_eq!(rig.state("p"), PanelState::Untrusted);
}

/// `acme` with the panel type `items` drawing the page `text`, changed by `edit`.
fn paged(release: &str, text: &str, edit: impl FnOnce(&mut Value)) -> Vec<(String, String)> {
    let mut files = acme(release, |manifest| {
        manifest["panels"]["items"] = json!({
            "title": "Items", "page": "pages/items", "loader": "l.js",
            "follows": ["day", "week"], "loads_for": ["day"] });
        edit(&mut manifest["panels"]["items"]);
    });
    files.push(("pages/items/index.html".into(), text.into()));
    files
}

#[test]
fn a_type_that_becomes_a_page_asks_alone() {
    combined::core::allow_page_types();
    let mut rig = rig();
    rig.in_use("items", "acme@1/items", json!({}));
    rig.in_use("log", "acme@1/log", json!({}));

    // The type becomes a page: only the other panel is among those approved together.
    let offered = rig.update(paged("1.1.0", "one", |_| {}));
    assert_eq!(names(&offered), ["log"]);
    assert!(!offered.unwrap().pages);
    assert_eq!(names(&rig.listed()), ["log"]);
    assert_eq!(rig.state("items"), PanelState::Untrusted);
    rig.approve("items");

    // Other code of a page the user approved already, and other keys it is only told of.
    let changed = paged("1.2.0", "two", |page| page["selects"] = json!(["day"]));
    let offered = rig.update(changed);
    let mut found = names(&offered);
    found.sort_unstable();
    assert_eq!(found, ["items", "log"]);
    let offered = offered.unwrap();
    assert!(offered.pages, "the app says what a page may do");
    assert_eq!(rig.approve_all(&offered), []);
    assert_ne!(rig.state("items"), PanelState::Untrusted);

    // Its loader runs again for another key.
    let more = paged("1.3.0", "two", |page| {
        page["loads_for"] = json!(["day", "week"])
    });
    assert_eq!(names(&rig.review(more).1), ["log"]);

    // A page that becomes a kind's panel again.
    let offered = rig.review(plain("1.4.0")).1;
    assert_eq!(names(&offered), ["log"]);
    assert!(!offered.unwrap().pages);
}
