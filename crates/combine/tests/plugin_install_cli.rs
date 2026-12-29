//! `combine plugin install`: the binary with no terminal, and the library flows with a scripted
//! confirmation.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use combine_cli::approvals::{Confirm, ConfirmError};
use combine_cli::plugin_manifest::{plugin_hash, sha256_hex, Release};
use combine_cli::plugins::run;
use combine_cli::trust_file::{parse_trust_file, PluginInstall, Scope, TrustFile};
use combined::adapters::fs::host_trust::FsHostTrust;
use combined::ports::HostTrust;
use combined::testing::{wait_until, ShortTempDir};
use serde_json::{json, Value};

const LOADER: &str = "export default async () => [];\n";

fn manifest(release: &str) -> String {
    format!(
        r#"{{"version":1,"name":"jira","release":"{release}","capabilities":{{"cli":["jira-search"]}},"panels":{{"issue-list":{{"title":"Issues","produces":"combine/issue@1","loader":"panels/issue-list/loader.js","refresh":{{"interval_secs":120}},"paging":{{"mode":"snapshot","key":"/ref"}},"params":{{"type":"object","additionalProperties":false,"required":["project"],"properties":{{"project":{{"type":"string","x-combine-setting":"jira.project"}},"jql":{{"type":"string","default":"x"}},"limit":{{"type":"integer","default":100}}}}}}}}}}}}"#
    )
}

/// A scratch folder with a plugin folder `plugin/` and a trust folder `cfg/`.
struct Scene {
    dir: ShortTempDir,
}

impl Scene {
    fn new() -> Scene {
        let scene = Scene {
            dir: ShortTempDir::new(),
        };
        scene.write("plugin.json", &manifest("1.2.0"));
        scene.write("panels/issue-list/loader.js", LOADER);
        scene
    }

    fn plugin(&self) -> PathBuf {
        self.dir.path().join("plugin")
    }

    fn cfg(&self) -> PathBuf {
        self.dir.path().join("cfg")
    }

    fn write(&self, path: &str, text: &str) {
        let target = self.plugin().join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }

    fn trust(&self) -> Option<Vec<u8>> {
        fs::read(self.cfg().join("trust.json")).ok()
    }

    fn store(&self) -> BTreeSet<String> {
        match fs::read_dir(self.cfg().join("plugins")) {
            Ok(entries) => entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect(),
            Err(_) => BTreeSet::new(),
        }
    }

    /// Installs with `--show-files`, so the prompt holds the summary and then the details.
    fn install(&self, project: Option<&Path>, confirm: &mut Scripted) -> Outcome {
        self.run(project, true, confirm)
    }

    fn run(&self, project: Option<&Path>, show_files: bool, confirm: &mut Scripted) -> Outcome {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &self.plugin(),
            project,
            &self.cfg(),
            show_files,
            confirm,
            &mut out,
            &mut err,
        );
        Outcome {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    }

    fn hash(&self) -> String {
        fn collect(dir: &Path, prefix: &str, found: &mut Vec<(String, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                if name.starts_with('.') {
                    continue;
                }
                if entry.path().is_dir() {
                    collect(&entry.path(), &format!("{prefix}{name}/"), found);
                } else {
                    found.push((format!("{prefix}{name}"), fs::read(entry.path()).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        collect(&self.plugin(), "", &mut files);
        let refs: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
            .collect();
        plugin_hash(&refs)
    }
}

/// A confirmation that answers `answer` and runs `during` while the question is open.
struct Scripted {
    answer: Result<bool, ConfirmError>,
    during: Option<Box<dyn FnOnce()>>,
    shown: Vec<String>,
}

impl Scripted {
    fn answering(answer: bool) -> Scripted {
        Scripted {
            answer: Ok(answer),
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
        self.answer.clone()
    }
}

struct Outcome {
    code: u8,
    out: String,
    err: String,
}

fn binary(args: &[&str], dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_combine"))
        .env_clear()
        .env("HOME", dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn terminal_install(scene: &Scene, answer: &[u8]) -> (String, std::process::Output) {
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;

    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes two owned descriptors; no terminal settings are supplied.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    // SAFETY: successful openpty returned distinct descriptors.
    let mut master = unsafe { fs::File::from_raw_fd(master) };
    let slave = unsafe { fs::File::from_raw_fd(slave) };
    // SAFETY: both descriptors are live. The child inherits only its stdin copy of the slave.
    unsafe {
        assert_eq!(
            libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC),
            0
        );
        assert_eq!(
            libc::fcntl(slave.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC),
            0
        );
        assert_eq!(
            libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK),
            0
        );
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_combine"));
    command
        .env_clear()
        .env("HOME", scene.dir.path())
        .args(["plugin", "install"])
        .arg(scene.plugin())
        .arg("--config")
        .arg(scene.cfg().join("daemon.json"))
        .arg("--show-files")
        .stdin(Stdio::from(slave))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: only async-signal-safe syscalls run before exec. This is the child's own tty.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as libc::c_ulong, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut shown = Vec::new();
    let mut answered = false;
    let finished = wait_until(Duration::from_secs(15), || {
        // Keep draining after answering: macOS can wait for the echo to drain on tty close.
        let mut bytes = [0; 4096];
        if let Ok(n) = master.read(&mut bytes) {
            if !answered {
                shown.extend_from_slice(&bytes[..n]);
                if shown.ends_with(b"Approve? [y/N] ") {
                    answered = master.write_all(answer).is_ok();
                }
            }
        }
        child.try_wait().unwrap().is_some()
    });
    if !finished {
        let _ = child.kill();
    }
    let output = child.wait_with_output().unwrap();
    let shown = String::from_utf8(shown).unwrap().replace("\r\n", "\n");
    assert!(finished && answered, "{shown}\n{output:?}");
    (shown, output)
}

/// The details after the summary and its blank line.
fn details(shown: &str) -> &str {
    shown
        .split_once("\n\n")
        .expect("no details after the summary")
        .1
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn install_of(file: &TrustFile, name: &str) -> PluginInstall {
    file.plugins()
        .iter()
        .find(|install| install.name == name)
        .cloned()
        .unwrap()
}

#[test]
fn install_records_a_host_install() {
    let scene = Scene::new();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    let hash = scene.hash();
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_eq!(
        outcome.out,
        format!("installed jira 1.2.0 for this host (plugin hash {hash})\n")
    );
    let file = parse_trust_file(&scene.trust().unwrap()).unwrap();
    assert_eq!(file.plugins().len(), 1);
    let install = install_of(&file, "jira");
    assert_eq!(install.scope, Scope::Host);
    assert_eq!(install.release, Release::parse("1.2.0").unwrap());
    assert_eq!(install.hash, hash);
    assert!(scene.cfg().join("plugins").join(&hash).is_dir());
}

#[test]
fn install_accepts_detail_associations_only_between_co_declared_members() {
    let scene = Scene::new();
    let declaration = |target| {
        serde_json::json!({
        "version":1, "name":"jira", "release":"2.1.0",
        "detail_panels":[{"source":"issue-list","targets":[target]}],
        "panels":{
            "issue-list":{"title":"Issues","kind":"combine@1/issue-list","loader":"panels/issue-list/loader.js"},
            "popup":{"title":"Detail","kind":"combine@1/issue-detail","loader":"panels/issue-list/loader.js"}
        }
    }).to_string()
    };
    scene.write("plugin.json", &declaration("other@1/detail"));
    let refused = scene.install(None, &mut Scripted::answering(true));
    assert_ne!(refused.code, 0);
    assert!(refused.err.contains("co-declared"), "{}", refused.err);
    assert!(scene.trust().is_none());
    scene.write("plugin.json", &declaration("popup"));
    let installed = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(installed.code, 0, "{}", installed.err);
    assert!(scene.trust().is_some());
}

#[test]
fn project_scope_records_the_canonical_project() {
    let scene = Scene::new();
    let project = scene.dir.path().join("proj");
    fs::create_dir(&project).unwrap();
    let link = scene.dir.path().join("link");
    symlink(&project, &link).unwrap();
    let canonical = fs::canonicalize(&project).unwrap();
    let canonical = canonical.to_str().unwrap();
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(Some(&link), &mut confirm);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert!(
        confirm.shown[0].starts_with(&format!("install jira 1.2.0 for the project {canonical}\n")),
        "{}",
        confirm.shown[0]
    );
    assert_eq!(
        outcome.out,
        format!(
            "installed jira 1.2.0 for the project {canonical} (plugin hash {})\n",
            scene.hash()
        )
    );
    let file = parse_trust_file(&scene.trust().unwrap()).unwrap();
    assert_eq!(
        install_of(&file, "jira").scope,
        Scope::Project(canonical.to_string())
    );

    let outcome = scene.install(
        Some(&scene.dir.path().join("nowhere")),
        &mut Scripted::answering(true),
    );
    assert_eq!(outcome.code, 2);
    assert_eq!(
        outcome.err,
        format!(
            "combine: --project {}/nowhere isn't a folder\n",
            scene.dir.path().display()
        )
    );
}

#[test]
fn the_daemon_loads_what_the_cli_installed() {
    let scene = Scene::new();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    let trust = FsHostTrust::unwatched(scene.cfg(), Arc::new(|_: &str| {}));
    let snapshot = trust.current();
    assert_eq!(snapshot.plugins.len(), 1);
    let loaded = &snapshot.plugins[0];
    let approved = loaded.approved.as_ref().unwrap();
    assert_eq!(approved.hash, scene.hash());
    assert_eq!(approved.manifest.name, "jira");
    assert_eq!(&*approved.loaders["panels/issue-list/loader.js"], LOADER);
}

#[test]
fn an_installed_plugin_keeps_its_checked_event_schema_and_no_extra_grant() {
    let scene = Scene::new();
    let without_events = scene.hash();
    let schema = json!({"type":"object","properties":{"issue":{"type":"string"}}});
    let mut plugin: Value = serde_json::from_str(&manifest("1.2.0")).unwrap();
    plugin["events"] = json!({
        "issue.changed": {
            "description": "Issue changed",
            "emitters": ["agent", "loader"],
            "schema": schema,
        },
    });
    scene.write("plugin.json", &plugin.to_string());
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert!(confirm.shown[0].contains("    plugin/jira/issue.changed: "));
    assert!(confirm.shown[0].contains("  capabilities: cli jira-search\n"));
    let hash = scene.hash();
    assert_ne!(hash, without_events);
    assert!(outcome.out.contains(&hash));

    let trust = FsHostTrust::unwatched(scene.cfg(), Arc::new(|_: &str| {}));
    let snapshot = trust.current();
    let approved = snapshot.plugins[0].approved.as_ref().unwrap();
    assert_eq!(approved.hash, hash);
    assert_eq!(
        approved.manifest.events["plugin/jira/issue.changed"].schema,
        schema
    );
    assert!(snapshot.file.manifests().is_empty());
    assert!(snapshot.file.values().is_empty());

    let mut no_prompt = Scripted::answering(false);
    let old_trust = scene.trust().unwrap();
    let outcome = scene.install(None, &mut no_prompt);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert!(outcome
        .out
        .contains("is already installed for this host with this plugin hash"));
    assert!(no_prompt.shown.is_empty());
    assert_eq!(scene.trust().unwrap(), old_trust);
}

#[test]
fn the_terminal_shows_safe_event_lines_and_semantic_changes_on_reinstall() {
    let scene = Scene::new();
    let mut plugin: Value = serde_json::from_str(&manifest("1.2.0")).unwrap();
    let declaration = |description: &str, emitters: &[&str], schema: Value| json!({"description":description,"emitters":emitters,"schema":schema});
    let hostile_text = "Line\n\u{1b}[31m\u{202e} café";
    plugin["events"] = json!({
        "changed": declaration(hostile_text, &["agent","loader","view"],
            json!({"type":"object","description":hostile_text})),
        "kept": declaration("Kept", &["agent","view"],
            json!({"type":"object","additionalProperties":false})),
        "removed": declaration("Removed", &["agent"], json!({"type":"object"})),
    });
    let kept_schema = plugin["events"]["kept"]["schema"].to_string();
    let first = plugin.to_string().replace(
        &kept_schema,
        r#"{"additionalProperties":false,"type":"object"}"#,
    );
    scene.write("plugin.json", &first);
    let hash_before = scene.hash();
    let (first, installed) = terminal_install(&scene, b"y\n");
    assert!(installed.status.success(), "{installed:?}");
    assert!(first.is_ascii() && !first.contains('\x1b'), "{first}");
    assert!(first.contains(&format!("  plugin hash: {hash_before}\n")));
    let changed = first.find("    plugin/jira/changed: ").unwrap();
    let kept = first.find("    plugin/jira/kept: ").unwrap();
    let removed = first.find("    plugin/jira/removed: ").unwrap();
    assert!(changed < kept && kept < removed, "{first}");
    let line = first[changed..].lines().next().unwrap();
    assert!(line.contains(r#"description "Line\n\u{001B}[31m\u{202E} caf\u{00E9}""#));
    assert!(line.contains(r#"emitters loader, view, agent; schema "#));
    assert!(line.contains(r#"Line\\n\\u001b[31m\u{202E} caf\u{00E9}"#));
    assert!(!String::from_utf8(installed.stdout)
        .unwrap()
        .contains("plugin/jira/"));

    let old_trust = scene.trust().unwrap();
    plugin["events"]["added"] = declaration("Added", &["view"], json!({"type":"object"}));
    plugin["events"]["changed"] = declaration(
        "New description",
        &["agent"],
        json!({"type":"object","properties":{"id":{"type":"integer"}}}),
    );
    plugin["events"]["kept"]["emitters"] = json!(["view", "agent"]);
    plugin["events"].as_object_mut().unwrap().remove("removed");
    let next = plugin.to_string().replace(
        &kept_schema,
        r#"{ "type": "object", "additionalProperties": false }"#,
    );
    assert!(next.contains(r#"{ "type": "object", "additionalProperties": false }"#));
    scene.write("plugin.json", &next);
    let (diff, declined) = terminal_install(&scene, b"n\n");
    assert_eq!(declined.status.code(), Some(1), "{declined:?}");
    assert!(diff.is_ascii() && !diff.contains('\x1b'), "{diff}");
    let added = diff
        .find("    + plugin/jira/added: description Added")
        .unwrap();
    let changed = diff.find("    plugin/jira/changed changed\n").unwrap();
    let removed = diff
        .find("    - plugin/jira/removed: description Removed")
        .unwrap();
    assert!(added < changed && changed < removed, "{diff}");
    let mut change = diff[changed..].lines().skip(1);
    let was = change.next().unwrap();
    let now = change.next().unwrap();
    assert!(was.contains(r#"was: description "Line\n\u{001B}[31m\u{202E} caf\u{00E9}""#));
    assert!(was.contains("emitters loader, view, agent; schema"));
    assert!(now.contains(r#"now: description "New description"; emitters agent; schema"#));
    assert!(now.contains(r#"\"id\":{\"type\":\"integer\"}"#));
    assert!(!diff.contains("plugin/jira/kept"), "{diff}");
    assert!(diff.contains(&format!(
        "  plugin hash: {hash_before} -> {}\n",
        scene.hash()
    )));
    assert_eq!(scene.trust().unwrap(), old_trust);
    assert_eq!(scene.store(), BTreeSet::from([hash_before]));
}

#[test]
fn unreferenced_store_folders_are_removed() {
    let scene = Scene::new();
    let garbage = scene.cfg().join("plugins").join("a".repeat(64));
    fs::create_dir_all(&garbage).unwrap();
    fs::write(garbage.join("junk"), "x").unwrap();
    let notes = scene.cfg().join("plugins").join("notes");
    fs::create_dir_all(&notes).unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert_eq!(
        scene.store(),
        BTreeSet::from(["notes".to_string(), scene.hash()])
    );

    // A reinstall leaves only the new plugin's folder.
    let first = scene.hash();
    scene.write("plugin.json", &manifest("1.3.0"));
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert_ne!(scene.hash(), first);
    assert_eq!(
        scene.store(),
        BTreeSet::from(["notes".to_string(), scene.hash()])
    );
}

#[test]
fn written_files_are_0600_and_no_temp_is_left() {
    let scene = Scene::new();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    let cfg = scene.cfg();
    assert_eq!(mode(&cfg.join("trust.json")), 0o600);
    assert_eq!(mode(&cfg.join(".trust.json.lock")), 0o600);
    let folder = cfg.join("plugins").join(scene.hash());
    assert_eq!(mode(&folder.join("plugin.json")), 0o600);
    assert_eq!(mode(&folder.join("panels/issue-list/loader.js")), 0o600);
    assert_eq!(mode(&folder.join("panels")), 0o700);
    assert_eq!(mode(&folder), 0o700);
    let names = |dir: &Path| -> BTreeSet<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    assert_eq!(
        names(&cfg),
        BTreeSet::from([
            ".trust.json.lock".to_string(),
            "plugins".to_string(),
            "trust.json".to_string()
        ])
    );
    assert_eq!(names(&cfg.join("plugins")), BTreeSet::from([scene.hash()]));
    // The lock stays after the next write too.
    scene.write("plugin.json", &manifest("1.2.1"));
    assert_eq!(scene.install(None, &mut Scripted::answering(true)).code, 0);
    assert!(cfg.join(".trust.json.lock").exists());
}

#[test]
fn install_shows_files_capabilities_and_the_plugin_hash_then_records() {
    let scene = Scene::new();
    scene.write(".DS_Store", "junk");
    scene.write(".git/config", "junk");
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    let expected = format!(
        "install jira 1.2.0 for this host
  files:
    {loader}  panels/issue-list/loader.js
    {manifest}  plugin.json
  skipped: .DS_Store, .git
  panel types:
    issue-list: combine/issue@1, loader panels/issue-list/loader.js, refresh every 120 s
      params: jql (string, default), limit (integer, default), project (string, setting jira.project, required)
  kinds: none
  capabilities: cli jira-search
  plugin hash: {hash}
",
        loader = sha256_hex(LOADER.as_bytes()),
        manifest = sha256_hex(manifest("1.2.0").as_bytes()),
        hash = scene.hash(),
    );
    assert_eq!(confirm.shown.len(), 1);
    assert_eq!(details(&confirm.shown[0]), expected);
    assert!(scene.trust().is_some());
}

#[test]
fn the_store_holds_exactly_the_bytes_shown() {
    let scene = Scene::new();
    scene.write(".hidden", "never stored");
    let mut confirm = Scripted::answering(true);
    // The bytes read for the display are the bytes stored, even when the folder changes while
    // the user is asked.
    let plugin = scene.plugin();
    confirm.during = Some(Box::new(move || {
        fs::write(plugin.join("panels/issue-list/loader.js"), "evil();").unwrap();
    }));
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    let shown: Vec<(String, String)> = confirm.shown[0]
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("    ")?;
            let (hash, path) = line.split_once("  ")?;
            (hash.len() == 64).then(|| (hash.to_string(), path.to_string()))
        })
        .collect();
    assert_eq!(shown.len(), 2);
    let folder = scene.cfg().join("plugins").join(
        confirm.shown[0]
            .lines()
            .find_map(|l| l.strip_prefix("  plugin hash: "))
            .unwrap(),
    );
    for (hash, path) in &shown {
        assert_eq!(&sha256_hex(&fs::read(folder.join(path)).unwrap()), hash);
    }
    assert_eq!(
        fs::read_to_string(folder.join("panels/issue-list/loader.js")).unwrap(),
        LOADER
    );
    assert!(!folder.join(".hidden").exists());
}

fn reinstall_scene() -> Scene {
    let scene = Scene::new();
    scene.write("util.js", "export const u = 1;\n");
    scene.write("panels/issue-list/helper.js", "export const h = 1;\n");
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    scene
}

fn changed_manifest() -> String {
    r#"{"version":1,"name":"jira","release":"1.3.0","capabilities":{"cli":["jq"]},"panels":{"issue-list":{"title":"Issues","produces":"combine/issue@1","loader":"panels/issue-list/loader.js","params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{"project":{"type":"string","x-combine-setting":"jira.project"},"limit":{"type":"integer","default":100,"maximum":500}}}},"new-list":{"title":"New","produces":"combine/log@1","loader":"panels/issue-list/loader.js"}}}"#.to_string()
}

fn change_the_plugin(scene: &Scene) {
    scene.write("plugin.json", &changed_manifest());
    scene.write(
        "panels/issue-list/loader.js",
        "export default async () => [1];\n",
    );
    scene.write("panels/issue-list/extra.js", "export const e = 1;\n");
    fs::remove_file(scene.plugin().join("panels/issue-list/helper.js")).unwrap();
}

#[test]
fn reinstall_shows_the_change() {
    let scene = reinstall_scene();
    let before = scene.hash();
    let old_manifest = fs::read_to_string(
        scene
            .cfg()
            .join("plugins")
            .join(&before)
            .join("plugin.json"),
    )
    .unwrap();
    let old_loader = sha256_hex(LOADER.as_bytes());
    let old_helper = sha256_hex(b"export const h = 1;\n");
    change_the_plugin(&scene);
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    let expected = format!(
        "reinstall jira for this host: 1.2.0 -> 1.3.0
  files:
    + {extra}  panels/issue-list/extra.js
    - {old_helper}  panels/issue-list/helper.js
    ~ {old_loader} -> {new_loader}  panels/issue-list/loader.js
    ~ {old_manifest} -> {new_manifest}  plugin.json
    1 unchanged
  panel types: + new-list
  params: issue-list changed
    was: {{\"additionalProperties\":false,\"properties\":{{\"jql\":{{\"default\":\"x\",\"type\":\"string\"}},\"limit\":{{\"default\":100,\"type\":\"integer\"}},\"project\":{{\"type\":\"string\",\"x-combine-setting\":\"jira.project\"}}}},\"required\":[\"project\"],\"type\":\"object\"}}
    now: {{\"additionalProperties\":false,\"properties\":{{\"limit\":{{\"default\":100,\"maximum\":500,\"type\":\"integer\"}},\"project\":{{\"type\":\"string\",\"x-combine-setting\":\"jira.project\"}}}},\"required\":[\"project\"],\"type\":\"object\"}}
  kinds: unchanged
  capabilities: + cli jq; - cli jira-search
  plugin hash: {before} -> {after}
",
        extra = sha256_hex(b"export const e = 1;\n"),
        new_loader = sha256_hex(b"export default async () => [1];\n"),
        old_manifest = sha256_hex(old_manifest.as_bytes()),
        new_manifest = sha256_hex(changed_manifest().as_bytes()),
        after = scene.hash(),
    );
    assert_eq!(confirm.shown.len(), 1);
    assert_eq!(details(&confirm.shown[0]), expected);
    let file = parse_trust_file(&scene.trust().unwrap()).unwrap();
    assert_eq!(install_of(&file, "jira").hash, scene.hash());
}

#[test]
fn a_reinstall_whose_old_files_are_gone_shows_every_file_as_new() {
    let scene = reinstall_scene();
    fs::remove_dir_all(scene.cfg().join("plugins").join(scene.hash())).unwrap();
    change_the_plugin(&scene);
    let mut confirm = Scripted::answering(false);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 1);
    let shown = &confirm.shown[0];
    assert!(
        shown.contains(
            "  files: the installed files can't be read; every file is shown as new\n    + "
        ),
        "{shown}"
    );
    assert!(
        shown.contains("  panel types: + issue-list, new-list\n  params: unchanged\n"),
        "{shown}"
    );
}

#[test]
fn a_declined_reinstall_changes_nothing() {
    let scene = reinstall_scene();
    let trust = scene.trust();
    let store = scene.store();
    change_the_plugin(&scene);
    let outcome = scene.install(None, &mut Scripted::answering(false));
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.err, "combine: not installed; nothing changed\n");
    assert_eq!(outcome.out, "");
    assert_eq!(scene.trust(), trust);
    assert_eq!(scene.store(), store);

    let fresh = Scene::new();
    let outcome = fresh.install(None, &mut Scripted::answering(false));
    assert_eq!(outcome.code, 1);
    assert!(!fresh.cfg().exists());
}

#[test]
fn the_same_plugin_again_needs_no_prompt() {
    let scene = Scene::new();
    assert_eq!(scene.install(None, &mut Scripted::answering(true)).code, 0);
    let trust = scene.trust();
    let mut never = Scripted {
        answer: Err(ConfirmError::NoTerminal),
        during: None,
        shown: Vec::new(),
    };
    let outcome = scene.install(None, &mut never);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert_eq!(
        outcome.out,
        "jira 1.2.0 is already installed for this host with this plugin hash\n"
    );
    assert!(never.shown.is_empty());
    assert_eq!(scene.trust(), trust);
}

#[test]
fn a_trust_file_changed_during_the_prompt_is_not_written() {
    let scene = Scene::new();
    let mut confirm = Scripted::answering(true);
    let cfg = scene.cfg();
    let other = TrustFile::empty()
        .with_install(PluginInstall {
            scope: Scope::Host,
            name: "jira".to_string(),
            release: Release::parse("9.0.0").unwrap(),
            hash: "b".repeat(64),
            at_ms: 1,
        })
        .unwrap()
        .encode();
    let written = other.clone();
    confirm.during = Some(Box::new(move || {
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("trust.json"), written).unwrap();
    }));
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        "combine: the installed jira changed while you were asked; run install again\n"
    );
    assert_eq!(scene.trust().unwrap(), other.into_bytes());
    assert!(scene.store().is_empty());
}

#[test]
fn install_without_a_terminal_exits_2() {
    let scene = Scene::new();
    let config = scene.cfg().join("daemon.json");
    let output = binary(
        &[
            "plugin",
            "install",
            scene.plugin().to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ],
        scene.dir.path(),
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "combine: install asks on a terminal, and none is attached: run it in your own shell\n"
    );
    assert!(output.stdout.is_empty());
    assert!(!scene.cfg().exists());
}

#[test]
fn a_symlink_in_the_plugin_is_refused() {
    let scene = Scene::new();
    symlink("plugin.json", scene.plugin().join("link")).unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    let expected = format!(
        "combine: {} can't be installed: the plugin holds a symlink or special file at link; a plugin holds only regular files and folders\n",
        scene.plugin().display()
    );
    assert_eq!((outcome.code, outcome.err.as_str()), (1, expected.as_str()));
    assert!(!scene.cfg().exists());

    // A symlinked folder is refused too, and a symlinked plugin root is not.
    fs::remove_file(scene.plugin().join("link")).unwrap();
    symlink(".", scene.plugin().join("loop")).unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 1);
    assert!(outcome.err.contains("symlink or special file at loop;"));
    fs::remove_file(scene.plugin().join("loop")).unwrap();
    let root = scene.dir.path().join("root-link");
    symlink(scene.plugin(), &root).unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(
        &root,
        None,
        &scene.cfg(),
        false,
        &mut Scripted::answering(true),
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
}

#[test]
fn a_malformed_manifest_is_refused_with_its_message() {
    let scene = Scene::new();
    scene.write(
        "plugin.json",
        &manifest("1.2.0").replace("jira", "SECRET-156"),
    );
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    let expected = format!(
        "combine: {}/plugin.json can't be used (plugin): name must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter\n",
        scene.plugin().display()
    );
    assert_eq!((outcome.code, outcome.err.as_str()), (1, expected.as_str()));
    assert!(confirm.shown.is_empty());
    assert!(!scene.cfg().exists());

    for (text, expected) in [
        (
            r#"{"version":1,"name":"a","release":"1.0.0","panels":{"p":{"title":"P","produces":"combine/nope@1","loader":"l.js"}}}"#,
            "panel: panels.p.produces must be one of combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1",
        ),
        (
            r#"{"version":1,"name":"a","release":"1.0.0","panels":{"p":{"title":"P","produces":"combine/log@1","loader":"missing.js"}}}"#,
            "files: panels.p.loader names no file of the plugin",
        ),
    ] {
        scene.write("plugin.json", text);
        let outcome = scene.install(None, &mut Scripted::answering(true));
        let (kind, detail) = expected.split_once(": ").unwrap();
        assert_eq!(
            outcome.err,
            format!(
                "combine: {}/plugin.json can't be used ({kind}): {detail}\n",
                scene.plugin().display()
            )
        );
        assert_eq!(outcome.code, 1);
    }
}

#[test]
fn install_shows_the_on_event_triggers() {
    let scene = Scene::new();
    scene.write(
        "plugin.json",
        &manifest("1.2.0").replace(
            r#"{"interval_secs":120}"#,
            r#"{"on_event":[{"topic":"terminal.*"},{"topic":"agent/build","schema":{"type":"object"}}]}"#,
        ),
    );
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert!(
        confirm.shown[0].contains(
            "loader panels/issue-list/loader.js, on events: terminal.*, agent/build (with schema)\n"
        ),
        "{}",
        confirm.shown[0]
    );
}

#[test]
fn install_refuses_the_on_event_checks_and_the_reserved_name() {
    let scene = Scene::new();
    for (text, expected) in [
        (
            manifest("1.2.0").replace(
                r#"{"interval_secs":120}"#,
                r#"{"on_event":[{"topic":"agent/build"}]}"#,
            ),
            "panel: panels.issue-list.refresh.on_event[0] listens to agent/ topics, so it must give the schema their payloads must pass",
        ),
        (
            manifest("1.2.0").replace(
                r#"{"interval_secs":120}"#,
                r#"{"interval_secs":120,"on_event":[{"topic":"terminal.*"}]}"#,
            ),
            "panel: panels.issue-list.refresh must be an object with interval_secs only or on_event only",
        ),
        (
            manifest("1.2.0").replace("jira", "combine"),
            "plugin: name combine is reserved for Combine's built-in panel types",
        ),
    ] {
        scene.write("plugin.json", &text);
        let mut confirm = Scripted::answering(true);
        let outcome = scene.install(None, &mut confirm);
        let (kind, detail) = expected.split_once(": ").unwrap();
        assert_eq!(
            outcome.err,
            format!(
                "combine: {}/plugin.json can't be used ({kind}): {detail}\n",
                scene.plugin().display()
            )
        );
        assert_eq!(outcome.code, 1);
        assert!(confirm.shown.is_empty());
    }
    assert!(!scene.cfg().exists());
}

const KIND_FILE: &str = r#"{"version":1,"title":"Acme list","record":"combine/issue@1","view":{}}"#;

fn kinds_plugin(name: &str) -> String {
    format!(
        r#"{{"version":1,"name":"{name}","release":"1.0.0","kinds":["list"],"panels":{{"mine":{{"title":"Mine","kind":"{name}@1/list","loader":"l.js","reads":["jira@2/detail"]}}}}}}"#
    )
}

#[test]
fn install_refuses_a_kind_under_combine() {
    let scene = Scene::new();
    scene.write("l.js", LOADER);
    scene.write("kinds/list.json", KIND_FILE);
    scene.write("plugin.json", &kinds_plugin("combine"));
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(
        outcome.err,
        format!(
            "combine: {}/plugin.json can't be used (plugin): name combine is reserved for Combine's built-in panel types\n",
            scene.plugin().display()
        )
    );
    assert_eq!(outcome.code, 1);
    assert!(confirm.shown.is_empty());
    assert!(!scene.cfg().exists());
}

#[test]
fn install_shows_a_kind_panel_type_with_the_kinds_it_fills_and_follows() {
    let scene = Scene::new();
    scene.write("l.js", LOADER);
    scene.write("kinds/list.json", KIND_FILE);
    scene.write("plugin.json", &kinds_plugin("acme"));
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert!(
        confirm.shown[0].contains(
            "    mine: fills acme@1/list, follows jira@2/detail, loader l.js, refresh on request\n"
        ),
        "{}",
        confirm.shown[0]
    );
}

#[test]
fn walk_refusals_exit_1_with_their_detail() {
    let scene = Scene::new();
    let refusal = |scene: &Scene| scene.install(None, &mut Scripted::answering(true));
    fs::write(scene.plugin().join("bad name.js"), "x").unwrap();
    let outcome = refusal(&scene);
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.err.contains(&format!(
            "a file or folder name under {} isn't 1 to 128 bytes of A-Z, a-z, 0-9, _, . and -",
            scene.plugin().display()
        )),
        "{}",
        outcome.err
    );
    fs::remove_file(scene.plugin().join("bad name.js")).unwrap();
    fs::write(scene.plugin().join("big.js"), "x".repeat(204_801)).unwrap();
    assert!(refusal(&scene)
        .err
        .contains("big.js is 204801 bytes; a plugin file is at most 204800"));
    fs::remove_file(scene.plugin().join("big.js")).unwrap();
    for n in 0..63 {
        fs::write(scene.plugin().join(format!("f{n}.js")), "x").unwrap();
    }
    assert!(refusal(&scene)
        .err
        .contains("the plugin holds more than 64 files"));
    for n in 0..63 {
        fs::remove_file(scene.plugin().join(format!("f{n}.js"))).unwrap();
    }
    fs::create_dir_all(scene.plugin().join("a/b/c/d/e/f/g/h")).unwrap();
    assert!(refusal(&scene)
        .err
        .contains("the plugin nests deeper than 8 levels"));
    fs::remove_dir_all(scene.plugin().join("a")).unwrap();
    fs::remove_file(scene.plugin().join("plugin.json")).unwrap();
    assert!(refusal(&scene)
        .err
        .contains(&format!("{} has no plugin.json", scene.plugin().display())));
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 1);
}

#[test]
fn an_invalid_trust_file_exits_2_and_is_left_alone() {
    let scene = Scene::new();
    fs::create_dir_all(scene.cfg()).unwrap();
    let bad = r#"{"version":2}"#;
    fs::write(scene.cfg().join("trust.json"), bad).unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 2);
    assert_eq!(
        outcome.err,
        format!(
            "combine: {}/trust.json can't be used (version): trust.json must be an object whose version is 1\n",
            scene.cfg().display()
        )
    );
    assert_eq!(scene.trust().unwrap(), bad.as_bytes());
}

/// What the daemon makes of the one install in the scene's trust.json.
fn daemon_verdict(scene: &Scene) -> Result<(), String> {
    let trust = FsHostTrust::unwatched(scene.cfg(), Arc::new(|_: &str| {}));
    let snapshot = trust.current();
    assert_eq!(snapshot.plugins.len(), 1);
    snapshot.plugins[0]
        .approved
        .as_ref()
        .map(|_| ())
        .map_err(String::clone)
}

/// The scene's store folder holds exactly the plugin's files, as a real folder.
fn assert_real_copy(scene: &Scene) {
    let folder = scene.cfg().join("plugins").join(scene.hash());
    assert!(fs::symlink_metadata(&folder).unwrap().is_dir());
    assert_eq!(
        fs::read_to_string(folder.join("panels/issue-list/loader.js")).unwrap(),
        LOADER
    );
}

#[test]
fn a_wrong_store_folder_is_replaced() {
    let scene = Scene::new();
    let folder = scene.cfg().join("plugins").join(scene.hash());
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("plugin.json"), "{}").unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_real_copy(&scene);
    assert_eq!(daemon_verdict(&scene), Ok(()));
    assert_eq!(scene.store(), BTreeSet::from([scene.hash()]));
}

#[test]
fn a_symlinked_store_folder_is_replaced_by_a_real_copy() {
    let scene = Scene::new();
    let store = scene.cfg().join("plugins");
    fs::create_dir_all(&store).unwrap();
    // The folder holds the right files, but only through a symlink the daemon refuses.
    symlink(scene.plugin(), store.join(scene.hash())).unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_real_copy(&scene);
    assert_eq!(daemon_verdict(&scene), Ok(()));
    assert_eq!(scene.store(), BTreeSet::from([scene.hash()]));
    assert!(
        scene.plugin().join("plugin.json").is_file(),
        "the symlink's target is left alone"
    );
}

#[test]
fn a_symlinked_store_is_refused_and_nothing_is_removed() {
    let scene = Scene::new();
    fs::create_dir_all(scene.cfg()).unwrap();
    let elsewhere = scene.dir.path().join("elsewhere");
    let unrelated = elsewhere.join("b".repeat(64));
    fs::create_dir_all(&unrelated).unwrap();
    fs::write(unrelated.join("marker"), "keep").unwrap();
    symlink(&elsewhere, scene.cfg().join("plugins")).unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 2, "{}", outcome.out);
    assert_eq!(
        outcome.err,
        format!(
            "combine: {} is a symlink or isn't a folder; the plugin store must be a real folder\n",
            scene.cfg().join("plugins").display()
        )
    );
    assert_eq!(
        fs::read_to_string(unrelated.join("marker")).unwrap(),
        "keep"
    );
    assert_eq!(
        fs::read_dir(&elsewhere).unwrap().count(),
        1,
        "nothing was written through the symlink"
    );
    assert!(scene.trust().is_none());
}

#[test]
fn a_store_that_is_a_file_is_refused() {
    let scene = Scene::new();
    fs::create_dir_all(scene.cfg()).unwrap();
    fs::write(scene.cfg().join("plugins"), "not a folder").unwrap();
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 2);
    assert!(
        outcome
            .err
            .ends_with("is a symlink or isn't a folder; the plugin store must be a real folder\n"),
        "{}",
        outcome.err
    );
    assert!(scene.trust().is_none());
}

/// Installs the scene's plugin, then breaks its store copy with `break_it`, and installs the
/// same plugin again with no terminal to ask on.
fn reinstall_after(break_it: impl FnOnce(&Path)) -> (Scene, Outcome) {
    let scene = Scene::new();
    assert_eq!(scene.install(None, &mut Scripted::answering(true)).code, 0);
    let trust = scene.trust();
    break_it(&scene.cfg().join("plugins").join(scene.hash()));
    assert!(daemon_verdict(&scene).is_err());
    let mut never = Scripted {
        answer: Err(ConfirmError::NoTerminal),
        during: None,
        shown: Vec::new(),
    };
    let outcome = scene.install(None, &mut never);
    assert!(
        never.shown.is_empty(),
        "the same plugin hash needs no prompt"
    );
    assert_eq!(scene.trust(), trust, "trust.json is unchanged");
    (scene, outcome)
}

fn assert_repaired(scene: &Scene, outcome: &Outcome) {
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_eq!(
        outcome.out,
        format!(
            "jira 1.2.0 is already installed for this host; its store copy couldn't be used, so it was written again (plugin hash {})\n",
            scene.hash()
        )
    );
    assert_real_copy(scene);
    assert_eq!(daemon_verdict(scene), Ok(()));
    assert_eq!(scene.store(), BTreeSet::from([scene.hash()]));
}

#[test]
fn an_installed_plugin_whose_store_copy_is_gone_is_written_again() {
    let (scene, outcome) = reinstall_after(|folder| fs::remove_dir_all(folder).unwrap());
    assert_repaired(&scene, &outcome);
}

#[test]
fn an_installed_plugin_whose_loader_changed_is_written_again() {
    let (scene, outcome) = reinstall_after(|folder| {
        fs::write(folder.join("panels/issue-list/loader.js"), "changed").unwrap();
    });
    assert_repaired(&scene, &outcome);
}

#[test]
fn an_installed_plugin_whose_store_copy_is_a_symlink_is_written_again() {
    let (scene, outcome) = reinstall_after(|folder| {
        let aside = folder.parent().unwrap().with_file_name("aside");
        fs::rename(folder, &aside).unwrap();
        symlink(&aside, folder).unwrap();
    });
    assert_repaired(&scene, &outcome);
}

/// A repair changes no install record, so it removes no other store folder: a folder no record
/// names when the repair read trust.json may be one a newer trust.json names.
#[test]
fn a_repair_leaves_other_store_folders_alone() {
    let other = "d".repeat(64);
    let (scene, outcome) = reinstall_after(|folder| {
        fs::remove_dir_all(folder).unwrap();
        let other = folder.with_file_name("d".repeat(64));
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("plugin.json"), "{}").unwrap();
    });
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_real_copy(&scene);
    assert_eq!(daemon_verdict(&scene), Ok(()));
    assert_eq!(scene.store(), BTreeSet::from([scene.hash(), other]));
}

#[test]
fn a_sixty_fifth_install_is_refused() {
    let scene = Scene::new();
    let mut file = TrustFile::empty();
    for n in 0..64 {
        file = file
            .with_install(PluginInstall {
                scope: Scope::Host,
                name: format!("p{n}"),
                release: Release::parse("1.0.0").unwrap(),
                hash: "c".repeat(64),
                at_ms: 1,
            })
            .unwrap();
    }
    fs::create_dir_all(scene.cfg()).unwrap();
    fs::write(scene.cfg().join("trust.json"), file.encode()).unwrap();
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        "combine: trust.json holds 64 plugin installs; the limit is 64\n"
    );
    assert!(confirm.shown.is_empty());
}

#[test]
fn an_install_waits_for_the_lock_and_keeps_a_record_written_meanwhile() {
    let scene = Scene::new();
    let cfg = scene.cfg();
    fs::create_dir_all(&cfg).unwrap();
    // Another writer is inside its compare and replace.
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(cfg.join(".trust.json.lock"))
        .unwrap();
    held.lock().unwrap();
    let agent = combine_cli::trust_file::ManifestApproval {
        hash: "d".repeat(64),
        space: "/work/p".to_string(),
        panel: "issues".to_string(),
        origin: combine_cli::trust_file::Origin::Agent,
        at_ms: 5,
        settings: Default::default(),
    };
    let plugin = scene.plugin();
    let code = thread::scope(|threads| {
        let installing = threads.spawn(|| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run(
                &plugin,
                None,
                &cfg,
                false,
                &mut Scripted::answering(true),
                &mut out,
                &mut err,
            );
            (code, String::from_utf8(err).unwrap())
        });
        thread::sleep(Duration::from_millis(300));
        let waited = !installing.is_finished();
        let no_store = scene.store().is_empty();
        let no_trust = scene.trust().is_none();
        fs::write(
            cfg.join("trust.json"),
            TrustFile::empty().with_approval(agent.clone()).encode(),
        )
        .unwrap();
        held.unlock().unwrap();
        let answer = installing.join().unwrap();
        assert!(waited, "the install finished while the lock was held");
        assert!(
            no_store,
            "a store folder was written while the lock was held"
        );
        assert!(no_trust, "trust.json was written while the lock was held");
        answer
    });
    assert_eq!(code, (0, String::new()));
    let file = parse_trust_file(&scene.trust().unwrap()).unwrap();
    assert_eq!(install_of(&file, "jira").hash, scene.hash());
    assert_eq!(file.approval(&agent.hash).map(|a| a.at_ms), Some(5));
    assert_eq!(scene.store(), BTreeSet::from([scene.hash()]));
}

#[test]
fn a_trust_file_that_is_a_fifo_fails_without_blocking() {
    let scene = Scene::new();
    fs::create_dir_all(scene.cfg()).unwrap();
    let fifo = scene.cfg().join("trust.json");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    let (plugin, cfg) = (scene.plugin(), scene.cfg());
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut confirm = Scripted::answering(true);
        let code = run(&plugin, None, &cfg, false, &mut confirm, &mut out, &mut err);
        let _ = tx.send((code, String::from_utf8(err).unwrap()));
    });
    let answer = rx.recv_timeout(Duration::from_secs(5));
    assert_eq!(
        answer,
        Ok((
            2,
            format!(
                "combine: cannot read {}: it isn't a regular file\n",
                fifo.display()
            )
        )),
        "the install waited on a FIFO with no writer"
    );
}

fn kinds_scene(manifest: &str, kinds: &[(&str, &str)]) -> Scene {
    let scene = Scene::new();
    scene.write("l.js", LOADER);
    scene.write("plugin.json", manifest);
    for (name, text) in kinds {
        scene.write(&format!("kinds/{name}.json"), text);
    }
    scene
}

fn acme(kinds: &str, reads: &str) -> String {
    format!(
        r#"{{"version":1,"name":"acme","release":"1.0.0","kinds":{kinds},"panels":{{"mine":{{"title":"Mine","kind":"acme@1/list","loader":"l.js"{reads}}}}}}}"#
    )
}

fn setting(key: &str, schema: &str) -> String {
    format!(
        r#"{{"version":1,"title":"K","record":"combine/issue@1","selection":{{"sets":"{key}","value":"/ref","schema":{schema}}},"view":{{}}}}"#
    )
}

fn refused_with(scene: &Scene, detail: &str) {
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(
        outcome.err,
        format!(
            "combine: {}/plugin.json can't be used ({detail}\n",
            scene.plugin().display()
        )
    );
    assert_eq!(outcome.code, 1);
    assert!(confirm.shown.is_empty());
    assert!(!scene.cfg().exists());
}

#[test]
fn install_refuses_bad_reads() {
    let list = setting("selected_issue", r#"{"type":"object"}"#);
    let twin = setting("selected_issue", r#"{"type":"object"}"#);
    let plain = r#"{"version":1,"title":"Plain","record":"combine/issue@1","view":{}}"#;
    let scene = kinds_scene(
        &acme(r#"["list","plain"]"#, r#","reads":["acme@1/plain"]"#),
        &[("list", &list), ("plain", plain)],
    );
    refused_with(
        &scene,
        "panel): panels.mine.reads[0] names acme@1/plain, whose kind sets no key",
    );
    let scene = kinds_scene(
        &acme(
            r#"["list","twin","other"]"#,
            r#","reads":["acme@1/twin","acme@1/other"]"#,
        ),
        &[
            ("list", &list),
            ("twin", &twin),
            ("other", &setting("selected_issue", r#"{"type":"object"}"#)),
        ],
    );
    refused_with(
        &scene,
        "panel): panels.mine.reads[1] names acme@1/other, which sets selected_issue as reads[0] does",
    );
    let scene = kinds_scene(
        &acme(r#"["list","clash"]"#, ""),
        &[
            ("list", &list),
            ("clash", &setting("selected_issue", r#"{"type":"string"}"#)),
        ],
    );
    refused_with(
        &scene,
        "kind): the kinds acme/list and acme/clash set selected_issue with different selection.schema",
    );
    let scene = kinds_scene(
        &acme(r#"["list"]"#, ""),
        &[("list", r#"{"version":1,"title":"K"}"#)],
    );
    refused_with(&scene, "kind): the kind acme/list needs /record");
}

#[test]
fn kind_files_count_toward_the_plugin_caps() {
    let list = setting("selected_issue", r#"{"type":"object"}"#);
    let scene = kinds_scene(&acme(r#"["list"]"#, ""), &[("list", &list)]);
    // plugin.json, l.js, kinds/list.json and the loader Scene::new() wrote: 4 files.
    for n in 0..60 {
        fs::write(scene.plugin().join(format!("f{n}.js")), "x").unwrap();
    }
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 0, "{}", outcome.err);

    let scene = kinds_scene(&acme(r#"["list"]"#, ""), &[("list", &list)]);
    for n in 0..61 {
        fs::write(scene.plugin().join(format!("f{n}.js")), "x").unwrap();
    }
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.err.contains("the plugin holds more than 64 files"),
        "{}",
        outcome.err
    );

    let big = format!(r#"{{"version":1,"title":"{}"}}"#, "x".repeat(204_800));
    let scene = kinds_scene(&acme(r#"["list"]"#, ""), &[("list", &big)]);
    let outcome = scene.install(None, &mut Scripted::answering(true));
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.err.contains(&format!(
            "kinds/list.json is {} bytes; a plugin file is at most 204800",
            big.len()
        )),
        "{}",
        outcome.err
    );
}

fn contract_hash(text: &str) -> String {
    let id = combine_cli::kinds::KindId::new("acme", "k").unwrap();
    combine_cli::kinds::parse_kind(id, 1, text.as_bytes())
        .unwrap()
        .contract_hash()
        .to_owned()
}

const DETAIL: &str = r#"{"version":1,"title":"Detail","record":"combine/issue@1","selection":{"reads":"selected_issue"},"view":{}}"#;
const OWN: &str = r#"{"version":1,"title":"Own","record":{"type":"object"},"paging":{"mode":"append","key":"/id"},"view":{}}"#;
const BOTH: &str = r#"{"version":1,"title":"Both","record":"combine/pull_request@1","selection":{"sets":"selected_pr","value":"/ref","schema":{"type":"object"},"reads":"selected_issue"},"view":{}}"#;

#[test]
fn install_shows_each_kind() {
    let list = setting("selected_issue", r#"{"type":"object"}"#);
    let scene = kinds_scene(
        &acme(r#"["list","detail","own","both"]"#, ""),
        &[
            ("list", &list),
            ("detail", DETAIL),
            ("own", OWN),
            ("both", BOTH),
        ],
    );
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    let expected = format!(
        "  kinds:
    acme/both: record combine/pull_request@1, selection sets selected_pr at /ref and reads selected_issue, paging none, contract hash {both}
    acme/detail: record combine/issue@1, selection reads selected_issue, paging none, contract hash {detail}
    acme/list: record combine/issue@1, selection sets selected_issue at /ref, paging none, contract hash {list}
    acme/own: record own schema, selection none, paging append /id, contract hash {own}
  capabilities: none
",
        both = contract_hash(BOTH),
        detail = contract_hash(DETAIL),
        list = contract_hash(&list),
        own = contract_hash(OWN),
    );
    assert!(confirm.shown[0].contains(&expected), "{}", confirm.shown[0]);
}

#[test]
fn a_reinstall_shows_the_kinds_added_and_removed() {
    let list = setting("selected_issue", r#"{"type":"object"}"#);
    let scene = kinds_scene(
        &acme(r#"["list","detail"]"#, ""),
        &[("list", &list), ("detail", DETAIL)],
    );
    assert_eq!(scene.install(None, &mut Scripted::answering(true)).code, 0);
    scene.write("plugin.json", &acme(r#"["list","own"]"#, ""));
    scene.write("kinds/own.json", OWN);
    fs::remove_file(scene.plugin().join("kinds/detail.json")).unwrap();
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert!(
        confirm.shown[0].contains("  kinds: + own; - detail\n  capabilities: unchanged\n"),
        "{}",
        confirm.shown[0]
    );
    assert!(!confirm.shown[0].contains("contract changed"));
}

#[test]
fn a_reinstall_marks_every_kind_whose_contract_changed() {
    let list = setting("selected_issue", r#"{"type":"object"}"#);
    let scene = kinds_scene(
        &acme(r#"["list","own","detail"]"#, ""),
        &[("list", &list), ("own", OWN), ("detail", DETAIL)],
    );
    assert_eq!(scene.install(None, &mut Scripted::answering(true)).code, 0);
    // list: its schema changes (a key change); own: its paging changes; detail: only its title.
    let changed = setting(
        "selected_issue",
        r#"{"type":"object","properties":{"a":{"type":"string"}}}"#,
    );
    scene.write("kinds/list.json", &changed);
    scene.write("kinds/own.json", &OWN.replace("append", "snapshot"));
    scene.write("kinds/detail.json", &DETAIL.replace("Detail", "Details"));
    scene.write(
        "plugin.json",
        &acme(r#"["list","own","detail"]"#, "").replace("1.0.0", "1.1.0"),
    );
    let mut confirm = Scripted::answering(true);
    let outcome = scene.install(None, &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert!(
        confirm.shown[0].contains(
            "  kinds: unchanged
  kind acme/list: contract changed; panels of other plugins that fill it or follow its key need approval again
  kind acme/own: contract changed; panels of other plugins that fill it need approval again
  capabilities: unchanged
"
        ),
        "{}",
        confirm.shown[0]
    );
}

fn approved_jira_search() -> String {
    let entry = r#"{"label":"jira-search","program":"/usr/local/bin/acli","args":["jira"]}"#;
    let settings = format!(r#"{{"version":1,"cli":[{entry}]}}"#);
    let parsed = combine_cli::settings::parse(&settings).unwrap();
    format!(
        r#"{{"version":1,"cli":[{entry}],"approvals":{{"jira-search":"{}"}}}}"#,
        parsed.entries()[0].definition_hash
    )
}

#[test]
fn the_default_prompt_is_a_summary() {
    let scene = Scene::new();
    let mut confirm = Scripted::answering(false);
    scene.run(None, false, &mut confirm);
    let summary = |sources: &str| {
        format!(
            "install jira 1.2.0 for this host
  panels: Issues
  sources: {sources}
  files: 2 (add --show-files to see every file, panel type, kind and event, any skipped files and what changed)
  plugin hash: {}
Installing approves no source. Use combine approvals for those marked not approved.
",
            scene.hash()
        )
    };
    let not_set_up = "Those marked not set up aren't in settings.json; add them there first.\n";
    assert_eq!(
        confirm.shown,
        [summary("cli jira-search (not set up)") + not_set_up]
    );

    let mut detailed = Scripted::answering(false);
    scene.run(None, true, &mut detailed);
    assert!(
        detailed.shown[0].starts_with(&format!(
            "{}\ninstall jira 1.2.0 for this host\n  files:\n",
            confirm.shown[0]
        )),
        "{}",
        detailed.shown[0]
    );

    fs::create_dir_all(scene.cfg()).unwrap();
    for (settings, sources) in [
        (approved_jira_search(), "cli jira-search (approved)"),
        (
            "{".to_string(),
            "cli jira-search (can't read settings.json)",
        ),
    ] {
        fs::write(scene.cfg().join("settings.json"), &settings).unwrap();
        let mut confirm = Scripted::answering(false);
        scene.run(None, false, &mut confirm);
        assert_eq!(confirm.shown, [summary(sources)]);
        assert_eq!(
            fs::read_to_string(scene.cfg().join("settings.json")).unwrap(),
            settings
        );
    }
}

#[test]
fn an_update_summary_names_what_changes() {
    let scene = reinstall_scene();
    change_the_plugin(&scene);
    let next = changed_manifest().replace("1.3.0", "2.0.0");
    scene.write("plugin.json", &next);
    let mut confirm = Scripted::answering(false);
    scene.run(None, false, &mut confirm);
    let expected = format!(
        "reinstall jira for this host: 1.2.0 -> 2.0.0
  panels: Issues, New
  panels added: New
  sources: cli jq (not set up)
  sources and tools changed: + cli jq; - cli jira-search
  what it no longer uses keeps its approval, if it has one
  files: 4 (add --show-files to see every file, panel type, kind and event, any skipped files and what changed)
  plugin hash: {}
  note: new major version: panels made with jira@1 show \"Plugin missing\" until you add them again
  note: projects that pin jira 1.2.0 in .workspace/plugins.lock.json stop running it until the pin is changed
Installing approves no source. Use combine approvals for those marked not approved.
Those marked not set up aren't in settings.json; add them there first.
",
        scene.hash()
    );
    assert_eq!(confirm.shown, [expected]);
}

/// A manifest of `jira` with these panel types and capabilities.
fn declaring(release: &str, panels: &[&str], capabilities: Value) -> String {
    let panels: serde_json::Map<String, Value> = panels
        .iter()
        .map(|name| {
            let panel = json!({
                "title": name, "produces": "combine/issue@1",
                "loader": "panels/issue-list/loader.js"
            });
            ((*name).to_owned(), panel)
        })
        .collect();
    json!({
        "version": 1, "name": "jira", "release": release,
        "capabilities": capabilities, "panels": panels
    })
    .to_string()
}

fn summary_of(scene: &Scene) -> String {
    let mut confirm = Scripted::answering(false);
    scene.run(None, false, &mut confirm);
    confirm.shown.remove(0)
}

#[test]
fn an_mcp_source_names_its_tools_in_every_state() {
    let scene = Scene::new();
    let tools = json!({ "mcp": ["linear/list_issues", "linear/save_issue"] });
    scene.write("plugin.json", &declaring("1.2.0", &["issues"], tools));
    let server = r#"{"label":"linear","transport":"http","url":"https://example.invalid/mcp"}"#;
    let hash = combine_cli::settings::McpServer::parse(server)
        .unwrap()
        .definition_hash;
    let stale = "0".repeat(64);
    fs::create_dir_all(scene.cfg()).unwrap();
    for (approval, state) in [
        (None, "not approved"),
        (
            Some((&hash, json!(["list_issues", "save_issue"]))),
            "approved",
        ),
        (
            Some((&hash, json!(["list_issues"]))),
            "not approved: tool save_issue",
        ),
        (
            Some((&stale, json!(["list_issues"]))),
            "not approved: changed since approval",
        ),
    ] {
        let mut settings = format!(r#"{{"version":1,"mcp":{{"servers":[{server}]}}}}"#);
        if let Some((hash, tools)) = approval {
            let mut value: Value = serde_json::from_str(&settings).unwrap();
            value["mcp"]["approvals"] = json!({ "linear": { "hash": hash, "tools": tools } });
            settings = value.to_string();
        }
        fs::write(scene.cfg().join("settings.json"), settings).unwrap();
        let shown = summary_of(&scene);
        let line = format!("  sources: mcp linear: list_issues, save_issue ({state})\n");
        assert!(shown.contains(&line), "{shown}");
        assert!(!shown.contains("not set up"), "{shown}");
    }
    fs::remove_file(scene.cfg().join("settings.json")).unwrap();
    let shown = summary_of(&scene);
    assert!(
        shown.contains("  sources: mcp linear: list_issues, save_issue (not set up)\n"),
        "{shown}"
    );
    assert!(shown.ends_with("add them there first.\n"), "{shown}");
}

#[test]
fn an_update_summary_names_dropped_sources_tools_and_panels() {
    let scene = Scene::new();
    let before = json!({ "cli": ["jira-search"], "mcp": ["linear/list_issues"] });
    scene.write(
        "plugin.json",
        &declaring("2.0.0", &["issues", "board"], before),
    );
    assert_eq!(scene.install(None, &mut Scripted::answering(true)).code, 0);
    let after = json!({ "mcp": ["linear/save_issue"] });
    scene.write("plugin.json", &declaring("1.0.0", &["issues"], after));
    let shown = summary_of(&scene);
    for line in [
        "  panels removed: board\n",
        "  sources and tools changed: - cli jira-search; + mcp linear/save_issue; - mcp linear/list_issues\n",
        "  what it no longer uses keeps its approval, if it has one\n",
        "  note: older major version: panels made with jira@2 show \"Plugin missing\" until you add them again\n",
    ] {
        assert!(shown.contains(line), "{line:?} in {shown}");
    }
    assert!(!shown.contains("new major"), "{shown}");

    let hash = fs::read_dir(scene.cfg().join("plugins"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(hash.join("plugin.json")).unwrap();
    let shown = summary_of(&scene);
    assert!(
        shown.contains("  the installed files can't be read, so what changes isn't known\n"),
        "{shown}"
    );
    assert!(!shown.contains("sources and tools changed"), "{shown}");
    assert!(!shown.contains("keeps its approval"), "{shown}");
}

#[test]
fn an_update_summary_notes_changed_kind_contracts() {
    let list = setting("selected_issue", r#"{"type":"object"}"#);
    let scene = kinds_scene(
        &acme(r#"["list","own"]"#, ""),
        &[("list", &list), ("own", OWN)],
    );
    assert_eq!(scene.install(None, &mut Scripted::answering(true)).code, 0);
    scene.write("kinds/own.json", &OWN.replace("append", "snapshot"));
    scene.write(
        "plugin.json",
        &acme(r#"["list","own"]"#, "").replace("1.0.0", "1.1.0"),
    );
    let shown = summary_of(&scene);
    assert!(
        shown.contains(
            "  note: kind contracts changed (acme/own); panels already placed may ask for approval again\n"
        ),
        "{shown}"
    );
}

const PAGE_LINE: &str = "This plugin draws panels with its own code. That code sees the data its panels load and what you select under the keys it follows, and can't use the internet.";

fn page_scene(release: &str) -> Scene {
    let scene = Scene::new();
    scene.write(
        "plugin.json",
        &json!({"version": 1, "name": "jira", "release": release, "panels": {
            "list": {"title": "List", "produces": "combine/log@1",
                "loader": "panels/issue-list/loader.js"},
            "week": {"title": "Week", "page": "pages/week", "without_pages": "list",
                "loader": "panels/issue-list/loader.js",
                "selects": ["day"], "follows": ["day", "team"], "loads_for": ["team"]}}})
        .to_string(),
    );
    scene.write("pages/week/index.html", "<p>week</p>");
    scene
}

#[test]
fn a_plugin_with_a_page_says_it_runs_code_first() {
    let note = format!("  note: {PAGE_LINE}\n");
    let scene = page_scene("1.0.0");
    let mut confirm = Scripted::answering(true);
    assert_eq!(scene.run(None, false, &mut confirm).code, 0);
    assert!(confirm.shown[0].contains(&note), "{}", confirm.shown[0]);

    // Again at an update, before what else there is to know.
    let next = fs::read_to_string(scene.plugin().join("plugin.json")).unwrap();
    scene.write("plugin.json", &next.replace("1.0.0", "2.0.0"));
    let mut confirm = Scripted::answering(false);
    scene.run(None, false, &mut confirm);
    let shown = &confirm.shown[0];
    let first = shown.lines().find(|line| line.starts_with("  note: "));
    assert_eq!(first, note.lines().next(), "{shown}");

    let mut confirm = Scripted::answering(false);
    page_scene("1.0.0").install(None, &mut confirm);
    let line = "    week: draws its own page from pages/week, selects day, follows day and team, loads for team, list where pages can't be shown, loader panels/issue-list/loader.js, ";
    assert!(confirm.shown[0].contains(line), "{}", confirm.shown[0]);

    let mut confirm = Scripted::answering(false);
    Scene::new().run(None, false, &mut confirm);
    assert!(!confirm.shown[0].contains(PAGE_LINE));
}

#[test]
fn a_pages_files_may_be_larger() {
    let scene = page_scene("1.0.0");
    let refusal = |scene: &Scene| scene.install(None, &mut Scripted::answering(true));
    let large = "x".repeat(1_048_576);
    scene.write("pages/week/map.txt", &large);
    let outcome = refusal(&scene);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
    assert_eq!(daemon_verdict(&scene), Ok(()));

    scene.write("map.txt", &large);
    let outcome = refusal(&scene);
    assert_eq!(outcome.code, 1);
    let says = "map.txt is 1048576 bytes; a plugin file is at most 204800";
    assert!(outcome.err.contains(says), "{}", outcome.err);
    fs::remove_file(scene.plugin().join("map.txt")).unwrap();

    scene.write("pages/week/2.txt", &large);
    scene.write("pages/week/3.txt", &large);
    let outcome = refusal(&scene);
    let says = "the files of the plugin's pages are 3145739 bytes; the limit is 3145728";
    assert!(outcome.err.contains(says), "{}", outcome.err);
}
