//! `combine plugin uninstall`: the binary with no terminal, and the library flow with a scripted
//! confirmation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use combine_cli::approvals::{Confirm, ConfirmError};
use combine_cli::plugins;
use combine_cli::trust_file::{parse_trust_file, ManifestApproval, Origin, Scope};
use combined::testing::ShortTempDir;
use serde_json::{json, Value};

/// A scratch folder with plugin folders under `src/` and a trust folder `cfg/`.
struct Scene {
    dir: ShortTempDir,
}

struct Scripted {
    answer: bool,
    during: Option<Box<dyn FnOnce()>>,
    shown: Vec<String>,
}

impl Scripted {
    fn answering(answer: bool) -> Scripted {
        Scripted {
            answer,
            during: None,
            shown: Vec::new(),
        }
    }
}

impl Confirm for Scripted {
    fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError> {
        self.shown.push(shown.to_string());
        if let Some(during) = self.during.take() {
            during();
        }
        Ok(self.answer)
    }
}

struct Outcome {
    code: u8,
    out: String,
    err: String,
}

/// A plugin that declares a CLI source and an MCP tool.
fn jira(release: &str) -> Value {
    json!({
        "version": 1, "name": "jira", "release": release,
        "capabilities": { "cli": ["jira-search"], "mcp": ["linear/list_issues"] },
        "panels": { "issues": { "title": "Issues", "produces": "combine/issue@1", "loader": "l.js" } }
    })
}

/// A plugin whose one panel fills a kind of `jira@1`.
fn consumer(name: &str) -> Value {
    json!({
        "version": 1, "name": name, "release": "1.0.0",
        "panels": { "mine": { "title": "Mine", "kind": "jira@1/list", "loader": "l.js" } }
    })
}

/// The settings that define and approve both of jira's sources.
fn approved_settings() -> String {
    let cli = json!({ "label": "jira-search", "program": "/usr/bin/true", "args": [] });
    let server = json!({
        "label": "linear", "transport": "http", "url": "https://example.invalid/mcp",
        "bearer_env": "LINEAR_API_KEY", "timeout_ms": 1000, "ttl_ms": 1000
    });
    let mut settings = json!({ "version": 1, "cli": [cli], "mcp": { "servers": [server] } });
    let parsed = combine_cli::settings::parse(&settings.to_string()).unwrap();
    settings["approvals"] = json!({ "jira-search": parsed.entries()[0].definition_hash });
    settings["mcp"]["approvals"] = json!({ "linear": {
        "hash": parsed.mcp().servers()[0].definition_hash, "tools": ["list_issues"]
    } });
    settings.to_string()
}

impl Scene {
    fn new() -> Scene {
        Scene {
            dir: ShortTempDir::new(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn cfg(&self) -> PathBuf {
        self.root().join("cfg")
    }

    fn project(&self, name: &str) -> PathBuf {
        let path = self.root().join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn install(&self, manifest: &Value, project: Option<&Path>) -> String {
        let name = manifest["name"].as_str().unwrap();
        let folder = self.root().join("src").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
        fs::write(folder.join("l.js"), "export default async () => [];\n").unwrap();
        let mut err = Vec::new();
        let code = plugins::run(
            &folder,
            project,
            &self.cfg(),
            false,
            &mut Scripted::answering(true),
            &mut Vec::new(),
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let file = parse_trust_file(&self.trust()).unwrap();
        let scope = scope_of(project);
        file.plugins()
            .iter()
            .find(|install| install.name == name && install.scope == scope)
            .unwrap()
            .hash
            .clone()
    }

    fn uninstall(&self, name: &str, project: Option<&Path>, confirm: &mut Scripted) -> Outcome {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = plugins::uninstall::run(name, project, &self.cfg(), confirm, &mut out, &mut err);
        Outcome {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    }

    /// Uninstalls with a yes and returns what was shown.
    fn removed(&self, name: &str, project: Option<&Path>) -> String {
        let mut confirm = Scripted::answering(true);
        let outcome = self.uninstall(name, project, &mut confirm);
        assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
        confirm.shown.remove(0)
    }

    fn trust(&self) -> Vec<u8> {
        fs::read(self.cfg().join("trust.json")).unwrap()
    }

    fn installs(&self) -> Vec<(String, Scope)> {
        parse_trust_file(&self.trust())
            .unwrap()
            .plugins()
            .iter()
            .map(|install| (install.name.clone(), install.scope.clone()))
            .collect()
    }

    fn store(&self) -> BTreeSet<String> {
        fs::read_dir(self.cfg().join("plugins"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// Every file under the trust folder with its bytes.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn collect(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(&path, found);
                } else {
                    found.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        collect(&self.cfg(), &mut found);
        found
    }
}

fn scope_of(project: Option<&Path>) -> Scope {
    match project {
        None => Scope::Host,
        Some(path) => Scope::Project(path.to_str().unwrap().to_owned()),
    }
}

#[test]
fn an_uninstall_removes_the_record_and_its_copy_and_keeps_approvals_and_sources() {
    let scene = Scene::new();
    let project = scene.project("proj");
    scene.install(&jira("1.2.0"), None);
    let other = scene.install(&consumer("acme"), Some(&project));

    // A panel approval and a value approval, as the daemon records them.
    let approved = parse_trust_file(&scene.trust())
        .unwrap()
        .with_approval(ManifestApproval {
            hash: "d".repeat(64),
            space: project.to_str().unwrap().to_owned(),
            panel: "issues".to_string(),
            origin: Origin::User,
            at_ms: 5,
            settings: Default::default(),
        })
        .with_value(combine_cli::trust_file::ValueApproval {
            space: project.to_str().unwrap().to_owned(),
            key: "jira.project".to_string(),
            value: json!("ENG"),
            at_ms: 6,
        });
    fs::write(scene.cfg().join("trust.json"), approved.encode()).unwrap();
    fs::write(scene.cfg().join("settings.json"), approved_settings()).unwrap();

    let shown = scene.removed("jira", None);
    assert_eq!(
        shown,
        "uninstall jira 1.2.0 for this host
  removes the install record, and the installed copy unless another install uses it
  panels already placed stay where they are and show \"Plugin missing\"
  used by, and may stop working: acme
  still set up and approved: cli jira-search, mcp linear
  if you install the same files again, panels you approved before run without asking
"
    );
    let after = parse_trust_file(&scene.trust()).unwrap();
    assert_eq!(after.manifests(), approved.manifests());
    assert_eq!(after.values(), approved.values());
    assert_eq!(
        scene.installs(),
        [("acme".to_string(), scope_of(Some(&project)))]
    );
    assert_eq!(
        fs::read_to_string(scene.cfg().join("settings.json")).unwrap(),
        approved_settings()
    );
    assert_eq!(scene.store(), BTreeSet::from([other]));
}

#[test]
fn nothing_is_removed_without_a_yes() {
    let scene = Scene::new();
    scene.install(&jira("1.2.0"), None);
    let before = scene.files();

    let outcome = scene.uninstall("jira", None, &mut Scripted::answering(false));
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.err, "combine: not uninstalled; nothing changed\n");
    assert_eq!(outcome.out, "");
    assert_eq!(scene.files(), before);

    // No terminal at all, and a `y` that only arrives on a pipe.
    for stdin in [Stdio::null(), Stdio::piped()] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_combine"))
            .env_clear()
            .env("HOME", scene.root())
            .args(["plugin", "uninstall", "jira", "--config"])
            .arg(scene.cfg().join("daemon.json"))
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(mut pipe) = child.stdin.take() {
            // The command may have exited before the write.
            let _ = pipe.write_all(b"y\n");
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "combine: uninstall asks on a terminal, and none is attached: run it in your own shell\n"
        );
        assert!(output.stdout.is_empty());
        assert_eq!(scene.files(), before);
    }
}

#[test]
fn a_record_changed_while_asking_is_not_removed() {
    let scene = Scene::new();
    scene.install(&jira("1.2.0"), None);
    let mut confirm = Scripted::answering(true);
    let cfg = scene.cfg();
    let changed = String::from_utf8(scene.trust())
        .unwrap()
        .replace("1.2.0", "9.0.0");
    let written = changed.clone();
    confirm.during = Some(Box::new(move || {
        fs::write(cfg.join("trust.json"), written).unwrap();
    }));
    let store = scene.store();
    let outcome = scene.uninstall("jira", None, &mut confirm);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        "combine: the installed jira changed while you were asked; run uninstall again\n"
    );
    assert_eq!(scene.trust(), changed.into_bytes());
    assert_eq!(scene.store(), store);
}

#[test]
fn a_name_that_is_not_installed_there_says_where_it_is() {
    let scene = Scene::new();
    let project = scene.project("proj");
    scene.install(&jira("1.2.0"), None);
    let before = scene.files();
    let mut never = Scripted::answering(true);
    let outcome = scene.uninstall("jira", Some(&project), &mut never);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        format!(
            "combine: jira isn't installed for the project {}. It is installed for: this host.\n",
            project.display()
        )
    );
    let outcome = scene.uninstall("acme", None, &mut never);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        "combine: acme isn't installed for this host.\n"
    );
    assert!(never.shown.is_empty());
    assert_eq!(scene.files(), before);
}

#[test]
fn an_orphan_is_removed_by_its_recorded_path() {
    let scene = Scene::new();
    let parent = scene.project("disk");
    let project = scene.project("disk/proj");
    scene.install(&jira("1.2.0"), Some(&project));
    let link = scene.root().join("mount");
    symlink(&parent, &link).unwrap();
    fs::remove_dir_all(&project).unwrap();

    // Named through a link to the folder that held it, which resolves to the recorded path.
    let shown = scene.removed("jira", Some(&link.join("proj")));
    assert!(
        shown.starts_with(&format!(
            "uninstall jira 1.2.0 for the project {}\n",
            project.display()
        )),
        "{shown}"
    );
    assert!(scene.installs().is_empty());
    assert!(scene.store().is_empty());

    // The whole disk gone, and a project whose folder is now a link elsewhere.
    let project = scene.project("disk/proj");
    scene.install(&jira("1.2.0"), Some(&project));
    fs::remove_dir_all(&parent).unwrap();
    scene.removed("jira", Some(&project));
    assert!(scene.installs().is_empty());

    let moved = scene.project("moved");
    scene.install(&jira("1.2.0"), Some(&moved));
    fs::remove_dir(&moved).unwrap();
    symlink(scene.project("elsewhere"), &moved).unwrap();
    scene.removed("jira", Some(&moved));
    assert!(scene.installs().is_empty());
}

#[test]
fn a_project_uninstall_names_the_host_copy() {
    let scene = Scene::new();
    let project = scene.project("proj");
    scene.install(&jira("1.1.0"), None);
    scene.install(&jira("1.2.0"), Some(&project));
    let shown = scene.removed("jira", Some(&project));
    assert!(
        shown.contains(
            "  this project will use jira 1.1.0 from the whole host instead; its panels ask for approval first\n"
        ),
        "{shown}"
    );
    assert!(!shown.contains("Plugin missing"), "{shown}");
    assert_eq!(scene.installs(), [("jira".to_string(), Scope::Host)]);

    // Another major doesn't take its place.
    scene.install(&jira("2.0.0"), Some(&project));
    let shown = scene.removed("jira", Some(&project));
    assert!(!shown.contains("instead"), "{shown}");
    assert!(shown.contains("Plugin missing"), "{shown}");
}

/// jira with its own `list` kind, which [`consumer`] fills.
fn jira_with_a_kind(scene: &Scene, project: Option<&Path>) {
    let mut manifest = jira("1.0.0");
    manifest["kinds"] = json!(["list"]);
    let folder = scene.root().join("src/jira/kinds");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("list.json"),
        r#"{"version":1,"title":"List","record":"combine/issue@1","view":{}}"#,
    )
    .unwrap();
    scene.install(&manifest, project);
}

#[test]
fn dependents_are_named() {
    let scene = Scene::new();
    let project = scene.project("proj");
    let other = scene.project("other");
    jira_with_a_kind(&scene, None);
    scene.install(&consumer("acme"), None);
    scene.install(&consumer("beta"), Some(&project));
    let mut follows = consumer("follower");
    follows["panels"]["mine"] = json!({
        "title": "Follows", "kind": "combine@1/issue-detail", "reads": ["jira@1/list"],
        "loader": "l.js"
    });
    scene.install(&follows, None);
    let mut next_major = consumer("later");
    next_major["panels"]["mine"]["kind"] = json!("jira@2/list");
    scene.install(&next_major, None);

    let mut confirm = Scripted::answering(false);
    scene.uninstall("jira", None, &mut confirm);
    assert!(
        confirm.shown[0].contains("  used by, and may stop working: acme, beta, follower\n"),
        "{}",
        confirm.shown[0]
    );

    // A project's own copy is used only by that project's and the host's plugins.
    jira_with_a_kind(&scene, Some(&other));
    let mut confirm = Scripted::answering(false);
    scene.uninstall("jira", Some(&other), &mut confirm);
    assert!(
        !confirm.shown[0].contains("may stop working"),
        "the host copy keeps the kind: {}",
        confirm.shown[0]
    );
    scene.removed("jira", None);
    let mut confirm = Scripted::answering(false);
    scene.uninstall("jira", Some(&other), &mut confirm);
    assert!(
        confirm.shown[0].contains("  used by, and may stop working: acme, follower\n"),
        "{}",
        confirm.shown[0]
    );
}

#[test]
fn a_shared_copy_stays() {
    let scene = Scene::new();
    let project = scene.project("proj");
    let hash = scene.install(&jira("1.2.0"), None);
    assert_eq!(scene.install(&jira("1.2.0"), Some(&project)), hash);
    scene.removed("jira", None);
    assert_eq!(scene.store(), BTreeSet::from([hash]));
    assert_eq!(
        scene.installs(),
        [("jira".to_string(), scope_of(Some(&project)))]
    );
    scene.removed("jira", Some(&project));
    assert!(scene.store().is_empty());
}

#[test]
fn uninstall_works_with_unusable_settings() {
    let scene = Scene::new();
    scene.install(&jira("1.2.0"), None);
    fs::write(scene.cfg().join("settings.json"), "{ not json").unwrap();
    let shown = scene.removed("jira", None);
    assert!(
        shown.contains(
            "  settings.json can't be used, so the sources that stay approved can't be listed; it isn't changed\n"
        ),
        "{shown}"
    );
    assert!(scene.installs().is_empty());
    assert_eq!(
        fs::read(scene.cfg().join("settings.json")).unwrap(),
        b"{ not json"
    );
}

#[test]
fn unusable_trust_is_refused() {
    let scene = Scene::new();
    scene.install(&jira("1.2.0"), None);
    fs::write(scene.cfg().join("trust.json"), "{ not json").unwrap();
    let before = scene.files();
    let mut never = Scripted::answering(true);
    let project = scene.project("proj");
    for project in [None, Some(project.as_path())] {
        let outcome = scene.uninstall("jira", project, &mut never);
        assert_eq!(outcome.code, 2);
        assert!(
            outcome.err.contains("trust.json can't be used (json)"),
            "{}",
            outcome.err
        );
    }
    assert!(never.shown.is_empty());
    assert_eq!(scene.files(), before);
}

#[test]
fn an_unreadable_copy_is_still_uninstalled() {
    let scene = Scene::new();
    jira_with_a_kind(&scene, None);
    scene.install(&consumer("acme"), None);
    let hash = parse_trust_file(&scene.trust())
        .unwrap()
        .plugins()
        .iter()
        .find(|install| install.name == "jira")
        .unwrap()
        .hash
        .clone();
    fs::write(
        scene.cfg().join("plugins").join(&hash).join("l.js"),
        "changed",
    )
    .unwrap();
    let shown = scene.removed("jira", None);
    assert!(
        shown.contains("  used by, and may stop working: acme\n"),
        "{shown}"
    );
    assert!(
        shown.contains(
            "  the installed copy can't be read, so its sources can't be listed; they stay as they are\n"
        ),
        "{shown}"
    );
    assert_eq!(scene.installs(), [("acme".to_string(), Scope::Host)]);
    assert!(!scene.store().contains(&hash));
}

#[test]
fn an_unreadable_neighbour_is_named() {
    let scene = Scene::new();
    scene.install(&jira("1.2.0"), None);
    let hash = scene.install(&consumer("acme"), None);
    fs::remove_dir_all(scene.cfg().join("plugins").join(&hash)).unwrap();
    let shown = scene.removed("jira", None);
    assert!(
        shown.contains("  couldn't check, because the installed copy can't be read: acme\n"),
        "{shown}"
    );
    assert!(!shown.contains("may stop working"), "{shown}");
}

#[test]
fn a_copy_that_cannot_be_deleted_is_reported() {
    let scene = Scene::new();
    let hash = scene.install(&jira("1.2.0"), None);
    let folder = scene.cfg().join("plugins").join(&hash);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    let outcome = scene.uninstall("jira", None, &mut Scripted::answering(true));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(outcome.code, 2);
    assert_eq!(
        outcome.err,
        format!(
            "combine: The record was removed, but its files couldn't be deleted: {}\n",
            folder.display()
        )
    );
    assert!(scene.installs().is_empty());
}

#[test]
fn plugins_that_refresh_on_its_events_are_named() {
    let scene = Scene::new();
    let mut emits = jira("1.0.0");
    emits["events"] = json!({ "created": {
        "description": "An issue was made", "emitters": ["loader"], "schema": { "type": "object" }
    } });
    scene.install(&emits, None);
    let mut listens = consumer("listens");
    listens["panels"]["mine"] = json!({
        "title": "Listens", "produces": "combine/issue@1", "loader": "l.js",
        "refresh": { "on_event": [{ "topic": "plugin/jira/created" }] }
    });
    scene.install(&listens, None);

    let mut confirm = Scripted::answering(false);
    scene.uninstall("jira", None, &mut confirm);
    assert!(
        confirm.shown[0].contains("  refreshes on its events: listens\n"),
        "{}",
        confirm.shown[0]
    );
    assert!(
        !confirm.shown[0].contains("may stop working"),
        "{}",
        confirm.shown[0]
    );
}

#[test]
fn a_project_with_its_own_copy_is_not_a_dependent_of_the_host_copy() {
    let scene = Scene::new();
    let own = scene.project("own");
    let uses = scene.project("uses");
    jira_with_a_kind(&scene, None);
    jira_with_a_kind(&scene, Some(&own));
    scene.install(&consumer("acme"), Some(&own));
    scene.install(&consumer("beta"), Some(&uses));
    let mut confirm = Scripted::answering(false);
    scene.uninstall("jira", None, &mut confirm);
    assert!(
        confirm.shown[0].contains("  used by, and may stop working: beta\n"),
        "{}",
        confirm.shown[0]
    );
}

#[test]
fn an_unreadable_host_copy_is_not_promised_as_the_fallback() {
    let scene = Scene::new();
    let project = scene.project("proj");
    let host = scene.install(&jira("1.1.0"), None);
    scene.install(&jira("1.2.0"), Some(&project));
    fs::remove_dir_all(scene.cfg().join("plugins").join(host)).unwrap();
    let shown = scene.removed("jira", Some(&project));
    assert!(!shown.contains("instead"), "{shown}");
    assert!(shown.contains("Plugin missing"), "{shown}");
}

#[test]
fn one_label_used_by_both_kinds_is_kept_twice() {
    let scene = Scene::new();
    let mut both = jira("1.0.0");
    both["capabilities"] = json!({ "cli": ["linear"], "mcp": ["linear/list_issues"] });
    scene.install(&both, None);
    let settings = approved_settings().replace("jira-search", "linear");
    let mut value: Value = serde_json::from_str(&settings).unwrap();
    let parsed = combine_cli::settings::parse(&settings).unwrap();
    value["approvals"]["linear"] = json!(parsed.entries()[0].definition_hash);
    fs::write(scene.cfg().join("settings.json"), value.to_string()).unwrap();
    let shown = scene.removed("jira", None);
    assert!(
        shown.contains("  still set up and approved: cli linear, mcp linear\n"),
        "{shown}"
    );
}

#[test]
fn uninstall_waits_while_another_command_holds_the_trust_lock() {
    let scene = Scene::new();
    scene.install(&jira("1.2.0"), None);
    let before = scene.trust();
    let lock = fs::File::options()
        .write(true)
        .open(scene.cfg().join(".trust.json.lock"))
        .unwrap();
    lock.lock().unwrap();
    let cfg = scene.cfg();
    let waiting = thread::spawn(move || {
        plugins::uninstall::run(
            "jira",
            None,
            &cfg,
            &mut Scripted::answering(true),
            &mut Vec::new(),
            &mut Vec::new(),
        )
    });
    thread::sleep(Duration::from_millis(500));
    assert!(!waiting.is_finished(), "it didn't wait for the lock");
    assert_eq!(scene.trust(), before);
    drop(lock);
    assert_eq!(waiting.join().unwrap(), 0);
    assert!(scene.installs().is_empty());
}
