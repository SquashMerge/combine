//! `combine plugin helper`: the library's replies over scratch hosts with stand-in programs, and
//! the binary with its starters beside it. Every reply is checked to be one the daemon and the
//! app accept.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{mpsc, PoisonError, RwLock};
use std::thread;
use std::time::Duration;

use combine_cli::approvals::{display_entry, Confirm, ConfirmError};
use combine_cli::plugin_manifest::Release;
use combine_cli::plugins::{self, helper};
use combine_cli::settings::{self, EntryState};
use combine_cli::trust_file::{parse_trust_file, PluginInstall, Scope, TrustFile, TRUST_MAX_BYTES};
use combine_protocol::{PluginHelperReply, PROTOCOL_VERSION};
use combined::testing::ShortTempDir;
use serde_json::{json, Value};

const LOADER: &str = "export default async () => [];\n";

/// Sentences that only make sense on a terminal.
const TERMINAL_WORDS: [&str; 3] = ["run setup again", "run install again", "--config"];

fn shipped() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .canonicalize()
        .unwrap()
}

/// A child holds every open lock until it has exec'd, so no test starts one while another
/// takes a lock.
static SPAWNING: RwLock<()> = RwLock::new(());

struct Yes;

impl Confirm for Yes {
    fn confirm(&mut self, _: &str) -> Result<bool, ConfirmError> {
        Ok(true)
    }
}

fn host(name: &str) -> Value {
    json!({ "name": name, "scope": { "type": "host" } })
}

fn in_project(name: &str, path: &Path) -> Value {
    json!({ "name": name, "scope": { "type": "project", "path": path } })
}

fn starter(target: Value) -> Value {
    json!({ "type": "starter", "target": target })
}

fn sources(target: Value) -> Value {
    json!({ "type": "sources", "target": target })
}

fn uninstall(target: Value) -> Value {
    json!({ "type": "uninstall", "target": target })
}

fn folder(path: &Path) -> Value {
    json!({ "type": "folder", "folder": path })
}

fn unique(items: &Value, key: impl Fn(&Value) -> String) {
    let items = items.as_array().unwrap();
    let keys: BTreeSet<String> = items.iter().map(key).collect();
    assert_eq!(keys.len(), items.len(), "duplicates in {items:?}");
}

/// What the app refuses as malformed in a reply to `of`.
fn accepted(of: Option<&Value>, reply: &Value) {
    let outcome = &reply["outcome"];
    match outcome["type"].as_str().unwrap() {
        "listed" => {
            unique(&outcome["installed"], |row| row["target"].to_string());
            unique(&outcome["starters"], |row| row["name"].to_string());
            assert_eq!(reply["digest"], Value::Null);
        }
        "review" => {
            assert_eq!(outcome["offer"], Value::Null);
            let review = &outcome["review"];
            let of = of.unwrap();
            if of["type"] != "folder" {
                assert_eq!(review["target"], of["target"]);
            }
            if let Some(list) = review.get("sources") {
                unique(list, |source| {
                    format!("{} {}", source["kind"], source["label"])
                });
                for source in list.as_array().unwrap() {
                    unique(&source["tools"], |tool| tool["name"].to_string());
                }
            }
            if let Some(files) = review.get("files") {
                unique(files, |file| file["path"].to_string());
            }
        }
        _ => assert_eq!(reply["digest"], Value::Null),
    }
}

/// The reply to `request`, as the shared types decode it.
fn answer(config: &Path, starters: &Path, programs: &Path, request: &[u8]) -> Option<Value> {
    let dirs = [programs.to_str().unwrap()];
    let paths = helper::Paths {
        trust_dir: config,
        starters,
        program_dirs: &dirs,
    };
    let reply = {
        let _lock = SPAWNING.read().unwrap_or_else(PoisonError::into_inner);
        helper::answer(request, &paths)?
    };
    let decoded: PluginHelperReply = serde_json::from_slice(&reply).unwrap();
    assert_eq!(decoded.version, PROTOCOL_VERSION);
    Some(serde_json::from_slice(&reply).unwrap())
}

fn request(action: Value) -> Vec<u8> {
    json!({ "version": PROTOCOL_VERSION, "action": action })
        .to_string()
        .into_bytes()
}

/// A scratch host: its config folder `cfg/`, stand-in programs `bin/` and plugin folders.
struct Scene {
    dir: ShortTempDir,
    starters: PathBuf,
}

impl Scene {
    fn new() -> Scene {
        let scene = Scene {
            dir: ShortTempDir::new(),
            starters: shipped(),
        };
        fs::create_dir(scene.bin()).unwrap();
        for program in ["gh", "acli"] {
            scene.program(program);
        }
        scene
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn cfg(&self) -> PathBuf {
        self.root().join("cfg")
    }

    fn bin(&self) -> PathBuf {
        self.dir.path().join("bin")
    }

    /// A file with the execute bits, which the helper only looks for.
    fn program(&self, name: &str) {
        let path = self.bin().join(name);
        fs::write(&path, b"never run").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn reply_to(&self, of: Option<&Value>, action: Value) -> Value {
        let reply = answer(&self.cfg(), &self.starters, &self.bin(), &request(action)).unwrap();
        accepted(of, &reply);
        reply
    }

    fn list(&self) -> Value {
        self.reply_to(None, json!({ "type": "list" }))["outcome"].clone()
    }

    fn row(&self, name: &str) -> Value {
        let list = self.list();
        let rows = list["installed"].as_array().unwrap();
        rows.iter()
            .find(|row| row["target"]["name"] == name)
            .unwrap_or_else(|| panic!("{name} isn't in {list}"))
            .clone()
    }

    fn preview(&self, of: &Value) -> Value {
        self.reply_to(Some(of), json!({ "type": "preview", "of": of }))
    }

    /// The review, which must have something to confirm, and its digest.
    fn reviewed(&self, of: &Value) -> (Value, String) {
        let reply = self.preview(of);
        let digest = reply["digest"]
            .as_str()
            .unwrap_or_else(|| panic!("nothing to confirm: {reply}"))
            .to_owned();
        (reply["outcome"]["review"].clone(), digest)
    }

    /// The review of something with nothing to confirm.
    fn settled(&self, of: &Value) -> Value {
        let reply = self.preview(of);
        assert_eq!(reply["outcome"]["type"], "review", "{reply}");
        assert_eq!(reply["digest"], Value::Null, "{reply}");
        reply["outcome"]["review"].clone()
    }

    fn refusal(&self, of: &Value) -> String {
        sentence(&self.preview(of)["outcome"])
    }

    fn commit(&self, of: &Value, digest: &str) -> Value {
        let action = json!({ "type": "commit", "of": of, "digest": digest });
        self.reply_to(Some(of), action)["outcome"].clone()
    }

    /// Reviews and commits, expecting `done`.
    fn confirm(&self, of: &Value) -> Value {
        let (_, digest) = self.reviewed(of);
        let outcome = self.commit(of, &digest);
        assert_eq!(outcome["type"], "done", "{outcome}");
        outcome
    }

    /// Every file under the config folder but the lock files, with its bytes.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn collect(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(&path, found);
                } else if !path.to_str().unwrap().ends_with(".lock") {
                    found.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        collect(&self.cfg(), &mut found);
        found
    }

    fn write_settings(&self, value: &Value) {
        fs::create_dir_all(self.cfg()).unwrap();
        fs::write(self.cfg().join("settings.json"), value.to_string()).unwrap();
    }

    fn settings_text(&self) -> String {
        fs::read_to_string(self.cfg().join("settings.json")).unwrap()
    }

    fn settings(&self) -> settings::Settings {
        settings::parse(&self.settings_text()).unwrap()
    }

    fn settings_value(&self) -> Value {
        serde_json::from_str(&self.settings_text()).unwrap()
    }

    fn trust(&self) -> TrustFile {
        parse_trust_file(&fs::read(self.cfg().join("trust.json")).unwrap()).unwrap()
    }

    fn record(&self, name: &str) -> PluginInstall {
        let trust = self.trust();
        let found = trust.plugins().iter().find(|install| install.name == name);
        found.unwrap().clone()
    }

    /// A third-party plugin folder declaring `capabilities`.
    fn plugin(&self, name: &str, release: &str, capabilities: Value) -> PathBuf {
        let folder = self.root().join("src").join(name);
        fs::create_dir_all(&folder).unwrap();
        let manifest = json!({
            "version": 1, "name": name, "release": release, "capabilities": capabilities,
            "panels": { "issues": { "title": "Issues", "produces": "combine/issue@1",
                "loader": "l.js" } }
        });
        fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
        fs::write(folder.join("l.js"), LOADER).unwrap();
        folder
    }

    /// A folder holding the shipped `name` as `release`, without its source definitions.
    fn starter_copy(&self, name: &str, release: &str) -> PathBuf {
        let folder = self.root().join("src").join(name);
        fs::create_dir_all(&folder).unwrap();
        for entry in fs::read_dir(shipped().join(name)).unwrap() {
            let entry = entry.unwrap();
            fs::write(
                folder.join(entry.file_name()),
                fs::read(entry.path()).unwrap(),
            )
            .unwrap();
        }
        fs::remove_file(folder.join("sources.json")).unwrap();
        let manifest = folder.join("plugin.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        value["release"] = json!(release);
        fs::write(manifest, value.to_string()).unwrap();
        folder
    }

    /// `combine plugin install`, answered yes.
    fn install(&self, folder: &Path, project: Option<&Path>) {
        let mut err = Vec::new();
        let _lock = SPAWNING.read().unwrap_or_else(PoisonError::into_inner);
        let code = plugins::run(
            folder,
            project,
            &self.cfg(),
            false,
            &mut Yes,
            &mut Vec::new(),
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    }

    /// Damages the stored copy of the only install of `name`.
    fn break_copy(&self, name: &str) -> PathBuf {
        let file = self
            .cfg()
            .join("plugins")
            .join(&self.record(name).hash)
            .join("plugin.json");
        fs::remove_file(&file).unwrap();
        file
    }

    fn project(&self, name: &str) -> PathBuf {
        let path = self.root().join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

fn sentence(outcome: &Value) -> String {
    assert_eq!(outcome["type"], "refused", "{outcome}");
    assert_eq!(outcome["code"], "refused", "{outcome}");
    outcome["message"].as_str().unwrap().to_owned()
}

fn changed() -> Value {
    json!({ "type": "refused", "code": "changed", "message": null })
}

fn linear_server() -> Value {
    let text = fs::read(shipped().join("linear/sources.json")).unwrap();
    let value: Value = serde_json::from_slice(&text).unwrap();
    value["mcp"][0]["server"].clone()
}

const LINEAR_TOOLS: [&str; 3] = ["get_issue", "list_comments", "list_issues"];

fn server_hash(server: &Value) -> String {
    settings::McpServer::parse(&server.to_string())
        .unwrap()
        .definition_hash
}

/// Settings storing `server`, approved as `hash` with `tools`.
fn with_server(server: &Value, approval: Option<(&str, &[&str])>) -> Value {
    let mut value = json!({ "version": 1, "mcp": { "servers": [server] } });
    if let Some((hash, tools)) = approval {
        let label = server["label"].as_str().unwrap();
        value["mcp"]["approvals"] = json!({ label: { "hash": hash, "tools": tools } });
    }
    value
}

/// The `source` of `review` labelled `label`.
fn source<'a>(review: &'a Value, label: &str) -> &'a Value {
    let list = review["sources"].as_array().unwrap();
    list.iter()
        .find(|source| source["label"] == label)
        .unwrap_or_else(|| panic!("{label} isn't in {review}"))
}

fn approved_tools(review: &Value, label: &str) -> Vec<(String, bool)> {
    source(review, label)["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            (
                tool["name"].as_str().unwrap().to_owned(),
                tool["approved"].as_bool().unwrap(),
            )
        })
        .collect()
}

#[test]
fn list_offers_absent_starters() {
    let scene = Scene::new();
    let list = scene.list();
    assert_eq!(list["installed"], json!([]));
    assert_eq!(
        list["starters"],
        json!([
            { "name": "github", "release": "2.5.0" },
            { "name": "jira", "release": "2.2.0" },
            { "name": "linear", "release": "1.1.0" },
        ])
    );
    assert_eq!(list["starters_missing"], false);
    assert_eq!(list["settings_unusable"], false);
    assert!(!scene.cfg().exists(), "a list writes nothing");

    let of = starter(host("linear"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["action"], json!({ "type": "install" }));
    assert!(!scene.cfg().exists(), "a preview writes nothing");
    let outcome = scene.confirm(&of);
    assert_eq!(outcome["release"], "1.1.0");
    assert!(outcome["guidance"]
        .as_str()
        .unwrap()
        .contains("LINEAR_API_KEY"));
    assert_eq!(outcome["needs_approval"], false);
    assert_eq!(scene.record("linear").scope, Scope::Host);

    let list = scene.list();
    assert_eq!(list["starters"].as_array().unwrap().len(), 2);
    assert_eq!(
        scene.row("linear"),
        json!({
            "target": host("linear"), "release": "1.1.0",
            "plugin_hash": scene.record("linear").hash, "project": "not_project",
            "copy": { "type": "good" }, "update": null, "needs_approval": [],
            "needs_approval_count": 0, "not_set_up": 0, "missing_programs": [],
            "updated_panels": null
        })
    );
}

#[test]
fn list_offers_an_update() {
    let scene = Scene::new();
    scene.install(&scene.starter_copy("linear", "1.0.0"), None);
    let row = scene.row("linear");
    assert_eq!(row["update"], "1.1.0");
    // The server is set up by the update, not by an approval of this copy's sources.
    assert_eq!(row["needs_approval"], json!([]));
    assert_eq!(row["not_set_up"], 1);

    let of = starter(host("linear"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(
        review["action"],
        json!({ "type": "update", "from": "1.0.0" })
    );
    assert_eq!(
        review["notes"],
        json!([{ "type": "pins_may_break", "from": "1.0.0" }])
    );
    scene.confirm(&of);
    assert_eq!(scene.record("linear").release.to_string(), "1.1.0");
    assert_eq!(scene.row("linear")["update"], Value::Null);
}

#[test]
fn a_project_starter_updates_in_its_scope() {
    let scene = Scene::new();
    let project = scene.project("proj");
    scene.install(&scene.starter_copy("linear", "1.0.0"), Some(&project));
    let row = scene.row("linear");
    assert_eq!(row["project"], "present");
    assert_eq!(row["update"], "1.1.0");

    let of = starter(in_project("linear", &project));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(
        review["action"],
        json!({ "type": "update", "from": "1.0.0" })
    );
    scene.confirm(&of);
    let trust = scene.trust();
    let [install] = trust.plugins() else {
        panic!("expected the project's install alone")
    };
    assert_eq!(
        install.scope,
        Scope::Project(project.to_str().unwrap().to_owned())
    );
    assert_eq!(install.release.to_string(), "1.1.0");
}

#[test]
fn the_same_starter_gives_no_offer() {
    let scene = Scene::new();
    let of = starter(host("linear"));
    scene.confirm(&of);
    let review = scene.settled(&of);
    assert_eq!(review["action"], json!({ "type": "up_to_date" }));
    assert_eq!(source(&review, "linear")["state"], "approved");
}

#[test]
fn a_changed_copy_is_reported() {
    let scene = Scene::new();
    let copy = scene.starter_copy("linear", "1.1.0");
    scene.install(&copy, None);
    let row = scene.row("linear");
    assert_eq!(row["copy"], json!({ "type": "differs" }));
    assert_eq!(row["update"], Value::Null);
    let before = scene.files();
    assert_eq!(
        scene.refusal(&starter(host("linear"))),
        "The installed linear 1.1.0 isn't the copy that ships with Combine. To use the shipped one, uninstall linear, then install it again."
    );
    assert_eq!(scene.files(), before);
}

#[test]
fn a_newer_install_is_not_downgraded() {
    let scene = Scene::new();
    scene.install(&scene.starter_copy("linear", "1.1.1"), None);
    assert_eq!(scene.row("linear")["update"], Value::Null);
    let before = scene.files();
    assert_eq!(
        scene.refusal(&starter(host("linear"))),
        "linear 1.1.1 is installed, which is newer than the 1.1.0 that ships with Combine on this host."
    );
    assert_eq!(scene.files(), before);
}

#[test]
fn a_missing_starter_tree_keeps_the_list() {
    let mut scene = Scene::new();
    scene.confirm(&starter(host("linear")));
    let stale = scene.root().join("starters");
    fs::create_dir_all(stale.join("jira")).unwrap();
    for entry in fs::read_dir(shipped().join("jira")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), stale.join("jira").join(entry.file_name())).unwrap();
    }
    scene.starters = stale;
    let list = scene.list();
    assert_eq!(list["starters_missing"], true);
    assert_eq!(
        list["starters"],
        json!([{ "name": "jira", "release": "2.2.0" }])
    );
    assert_eq!(list["installed"].as_array().unwrap().len(), 1);
    assert_eq!(
        scene.refusal(&starter(host("linear"))),
        "The plugins that ship with Combine aren't on this host. Install the full release there, then review again."
    );
}

#[test]
fn a_major_update_warns() {
    let scene = Scene::new();
    scene.install(&scene.starter_copy("github", "1.1.0"), None);
    let (review, _) = scene.reviewed(&starter(host("github")));
    assert_eq!(
        review["action"],
        json!({ "type": "update", "from": "1.1.0" })
    );
    let notes = review["notes"].as_array().unwrap();
    assert!(notes.contains(&json!({ "type": "new_major", "from": 1, "to": 2 })));
    assert!(notes.contains(&json!({ "type": "pins_may_break", "from": "1.1.0" })));
}

#[test]
fn a_folder_reviews_each_action() {
    let scene = Scene::new();
    let path = scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] }));
    let of = folder(&path);
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["action"], json!({ "type": "install" }));
    assert_eq!(review["target"], host("acme"));
    assert_eq!(source(&review, "prs")["state"], "missing");
    let outcome = scene.confirm(&of);
    assert_eq!(outcome["needs_approval"], true);
    assert_eq!(outcome["guidance"], Value::Null);
    assert!(
        !scene.cfg().join("settings.json").exists(),
        "a folder approves nothing"
    );

    let review = scene.settled(&of);
    assert_eq!(review["action"], json!({ "type": "up_to_date" }));

    scene.plugin("acme", "1.1.0", json!({ "cli": ["prs"] }));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(
        review["action"],
        json!({ "type": "update", "from": "1.0.0" })
    );
    scene.confirm(&of);

    scene.plugin("acme", "0.9.0", json!({ "cli": ["prs"] }));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(
        review["action"],
        json!({ "type": "replace", "from": "1.1.0" })
    );
    scene.confirm(&of);
    assert_eq!(scene.record("acme").release.to_string(), "0.9.0");
}

#[test]
fn a_folder_repairs_a_broken_copy() {
    let scene = Scene::new();
    let of = folder(&scene.plugin("acme", "1.0.0", json!({})));
    scene.confirm(&of);
    let file = scene.break_copy("acme");
    let trust = scene.trust();
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["action"], json!({ "type": "repair" }));
    scene.confirm(&of);
    assert!(file.is_file());
    assert_eq!(scene.trust(), trust);
}

#[test]
fn a_starter_adds_its_missing_source() {
    let scene = Scene::new();
    let of = starter(host("linear"));
    let (review, _) = scene.reviewed(&of);
    let added = source(&review, "linear");
    assert_eq!(added["state"], "add");
    assert_eq!(added["url"], "https://mcp.linear.app/mcp");
    assert_eq!(added["bearer_env"], "LINEAR_API_KEY");
    assert_eq!(
        approved_tools(&review, "linear"),
        LINEAR_TOOLS.map(|tool| (tool.to_owned(), false))
    );
    scene.confirm(&of);
    let settings = scene.settings();
    let server = settings.mcp().server("linear").unwrap();
    assert_eq!(settings.mcp().effective_tools(server), LINEAR_TOOLS);

    // The same from a source review, once the definition is gone from settings.json.
    scene.write_settings(&json!({ "version": 1 }));
    let of = sources(host("linear"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(source(&review, "linear")["state"], "add");
    assert_eq!(scene.confirm(&of)["needs_approval"], false);
    let settings = scene.settings();
    let server = settings.mcp().server("linear").unwrap();
    assert_eq!(settings.mcp().effective_tools(server), LINEAR_TOOLS);

    // A CLI source is added with the program found on this host.
    let of = starter(host("jira"));
    let (review, _) = scene.reviewed(&of);
    let added = source(&review, "jira-issues");
    assert_eq!(added["state"], "add");
    let acli = scene.bin().join("acli");
    assert!(added["command"]
        .as_str()
        .unwrap()
        .starts_with(acli.to_str().unwrap()));
    scene.confirm(&of);
    let settings = scene.settings();
    let entry = settings.entry("jira-issues").unwrap();
    assert_eq!(settings.state(entry), EntryState::Approved);
}

#[test]
fn a_missing_third_party_source_is_counted() {
    let scene = Scene::new();
    let capabilities = json!({ "cli": ["jira-search"], "mcp": ["other/do"] });
    scene.install(&scene.plugin("acme", "1.0.0", capabilities), None);
    let row = scene.row("acme");
    assert_eq!(row["needs_approval"], json!([]));
    assert_eq!(row["needs_approval_count"], 0);
    assert_eq!(row["not_set_up"], 2);
    assert_eq!(row["missing_programs"], json!([]));
    let review = scene.settled(&sources(host("acme")));
    for label in ["jira-search", "other"] {
        assert_eq!(source(&review, label)["state"], "missing");
    }
}

/// The labels, and `label/tool` names, that `review` marks as new in this copy.
fn marked_added(review: &Value) -> Vec<String> {
    let mut added = Vec::new();
    for source in review["sources"].as_array().unwrap() {
        let name = format!(
            "{} {}",
            source["kind"].as_str().unwrap(),
            source["label"].as_str().unwrap()
        );
        if source["added"].as_bool().unwrap() {
            added.push(name.clone());
        }
        for tool in source["tools"].as_array().unwrap() {
            if tool["added"].as_bool().unwrap() {
                added.push(format!("{name}/{}", tool["name"].as_str().unwrap()));
            }
        }
    }
    added
}

#[test]
fn an_update_marks_what_is_new_and_lists_what_is_gone() {
    let scene = Scene::new();
    let before = json!({
        "cli": ["kept", "gone"],
        "mcp": ["linear/get_issue", "linear/old_tool", "dropped/one", "dropped/two"]
    });
    let path = scene.plugin("acme", "1.0.0", before);
    let of = folder(&path);
    let (review, _) = scene.reviewed(&of);
    assert_eq!(marked_added(&review), Vec::<String>::new(), "{review}");
    assert_eq!(review["removed_sources"], json!([]));
    scene.confirm(&of);
    let review = scene.settled(&of);
    assert_eq!(marked_added(&review), Vec::<String>::new(), "{review}");
    assert_eq!(review["removed_sources"], json!([]));

    let after = json!({
        "cli": ["kept", "jq"],
        "mcp": ["linear/get_issue", "linear/save_issue", "fresh/run"]
    });
    scene.plugin("acme", "1.1.0", after);
    let (review, _) = scene.reviewed(&of);
    assert_eq!(
        marked_added(&review),
        [
            "cli jq",
            "mcp fresh",
            "mcp fresh/run",
            "mcp linear/save_issue"
        ],
        "{review}"
    );
    assert_eq!(
        review["removed_sources"],
        json!([
            { "kind": "cli", "label": "gone", "tools": [] },
            { "kind": "mcp", "label": "dropped", "tools": ["one", "two"] },
            { "kind": "mcp", "label": "linear", "tools": ["old_tool"] },
        ])
    );

    // A source review compares nothing.
    let installed = scene.settled(&sources(host("acme")));
    assert_eq!(
        marked_added(&installed),
        Vec::<String>::new(),
        "{installed}"
    );

    // Nor does an update over a copy that can't be read.
    scene.break_copy("acme");
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["old_copy_unusable"], true);
    assert_eq!(marked_added(&review), Vec::<String>::new(), "{review}");
    assert_eq!(review["removed_sources"], json!([]));
}

#[test]
fn a_starter_update_marks_its_sources_too() {
    let scene = Scene::new();
    let old = scene.starter_copy("linear", "1.0.0");
    let manifest = old.join("plugin.json");
    let mut value: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["capabilities"] = json!({ "cli": ["extra"], "mcp": ["linear/get_issue"] });
    fs::write(&manifest, value.to_string()).unwrap();
    scene.install(&old, None);
    let (review, _) = scene.reviewed(&starter(host("linear")));
    assert_eq!(
        marked_added(&review),
        ["mcp linear/list_comments", "mcp linear/list_issues"],
        "{review}"
    );
    assert_eq!(
        review["removed_sources"],
        json!([{ "kind": "cli", "label": "extra", "tools": [] }])
    );
}

#[test]
fn an_uninstall_names_who_refreshes_on_its_events() {
    let scene = Scene::new();
    let emits = scene.plugin("acme", "1.0.0", json!({}));
    let listens = scene.plugin("listens", "1.0.0", json!({}));
    for (folder, key, value) in [
        (
            &emits,
            "events",
            json!({ "created": { "description": "Made", "emitters": ["loader"],
                "schema": { "type": "object" } } }),
        ),
        (
            &listens,
            "panels",
            json!({ "issues": { "title": "Issues", "produces": "combine/issue@1", "loader": "l.js",
                "refresh": { "on_event": [{ "topic": "plugin/acme/created" }] } } }),
        ),
    ] {
        let manifest = folder.join("plugin.json");
        let mut plugin: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        plugin[key] = value;
        fs::write(manifest, plugin.to_string()).unwrap();
        scene.install(folder, None);
    }
    let (review, _) = scene.reviewed(&uninstall(host("acme")));
    assert_eq!(review["refreshes"], json!(["listens"]));
    assert_eq!(review["dependents"], json!([]));
}

#[test]
fn one_label_of_both_kinds_is_counted_once() {
    let scene = Scene::new();
    let capabilities = json!({ "cli": ["linear"], "mcp": ["linear/list_issues"] });
    scene.install(&scene.plugin("acme", "1.0.0", capabilities), None);
    scene.write_settings(&json!({
        "version": 1, "cli": [cli_entry("linear")],
        "mcp": { "servers": [{ "label": "linear", "transport": "http",
            "url": "https://mcp.linear.app/mcp" }] }
    }));
    let row = scene.row("acme");
    assert_eq!(row["needs_approval"], json!(["linear"]));
    assert_eq!(row["needs_approval_count"], 1);
}

#[test]
fn an_unreadable_store_folder_is_not_called_damaged() {
    let scene = Scene::new();
    let of = starter(host("linear"));
    let (review, _) = scene.reviewed(&of);
    let target = scene
        .cfg()
        .join("plugins")
        .join(review["plugin_hash"].as_str().unwrap());
    fs::create_dir_all(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
    let message = scene.refusal(&of);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        message.starts_with("Combine couldn't prepare this install on this host: ")
            && message.ends_with(". Nothing was changed."),
        "{message}"
    );
    assert!(!message.contains("doesn't hold"), "{message}");
}

#[test]
fn a_missing_program_is_named_in_place_of_its_sources() {
    let acli = json!([{ "name": "acli", "sign_in": "acli jira auth login", "found": null }]);
    // An older release the starter can update, and the shipped files themselves.
    for older in [true, false] {
        let scene = Scene::new();
        if older {
            scene.install(&scene.starter_copy("jira", "0.1.0"), None);
        } else {
            scene.confirm(&starter(host("jira")));
            scene.write_settings(&json!({ "version": 1 }));
        }
        fs::remove_file(scene.bin().join("acli")).unwrap();
        let row = scene.row("jira");
        assert_eq!(row["missing_programs"], acli, "{row}");
        assert_eq!(row["needs_approval"], json!([]));
        assert_eq!(row["not_set_up"], 0);
        // Found again, its sources wait for the update or for an approval.
        scene.program("acli");
        let row = scene.row("jira");
        assert_eq!(row["missing_programs"], json!([]));
        let waiting = row["needs_approval_count"].as_u64().unwrap() > 0;
        let not_set_up = row["not_set_up"].as_u64().unwrap() > 0;
        assert_eq!((waiting, not_set_up), (!older, older), "{row}");
    }
}

/// With one source of the shipped copy stored and pending, and the others not stored.
#[test]
fn a_row_names_a_source_only_while_its_review_can_approve_it() {
    for older in [false, true] {
        let scene = Scene::new();
        if older {
            // It also declares a source that the shipped release doesn't.
            let folder = scene.starter_copy("jira", "0.1.0");
            let path = folder.join("plugin.json");
            let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let labels = manifest["capabilities"]["cli"].as_array_mut().unwrap();
            labels.push(json!("own"));
            fs::write(&path, manifest.to_string()).unwrap();
            scene.install(&folder, None);
        } else {
            scene.confirm(&starter(host("jira")));
        }
        let mut stored = cli_entry("jira-issues");
        stored["program"] = json!(scene.bin().join("acli"));
        scene.write_settings(&json!({ "version": 1, "cli": [stored] }));
        fs::remove_file(scene.bin().join("acli")).unwrap();

        let acli = json!([{ "name": "acli", "sign_in": "acli jira auth login", "found": null }]);
        let row = scene.row("jira");
        assert_eq!(row["missing_programs"], acli, "named once");
        let review = scene.preview(&sources(host("jira")));
        if older {
            // Its own copy adds nothing, so the stored one can be approved.
            assert_eq!(review["outcome"]["type"], "review");
            assert_eq!(row["needs_approval"], json!(["jira-issues"]));
            // Installing `acli` sets up the others, but not its own.
            assert_eq!(row["not_set_up"], 1);
        } else {
            assert_eq!(review["outcome"]["type"], "refused");
            assert_eq!(row["needs_approval"], json!([]));
            assert_eq!(row["needs_approval_count"], 0);
            assert_eq!(row["not_set_up"], 0);
            scene.program("acli");
            let waiting = &scene.row("jira")["needs_approval"];
            assert!(waiting.as_array().unwrap().contains(&json!("jira-issues")));
            scene.reviewed(&sources(host("jira")));
        }
    }
}

/// settings.json holds as many CLI entries as it can, one of them the starter's and pending.
#[test]
fn a_row_names_no_source_while_the_settings_have_no_room_for_them() {
    let scene = Scene::new();
    scene.confirm(&starter(host("jira")));
    let mut stored = cli_entry("jira-issues");
    stored["program"] = json!(scene.bin().join("acli"));
    let filled = |others: usize| {
        let others = (0..others).map(|n| cli_entry(&format!("other-{n}")));
        let cli: Vec<Value> = std::iter::once(stored.clone()).chain(others).collect();
        json!({ "version": 1, "cli": cli })
    };
    scene.write_settings(&filled(63));
    let refusal = scene.refusal(&sources(host("jira")));
    assert!(refusal.contains("at most 64 CLI entries"), "{refusal}");
    let row = scene.row("jira");
    assert_eq!(row["needs_approval"], json!([]), "{row}");
    assert_eq!(row["needs_approval_count"], 0);
    // The review, which the row still leads to, says why.
    assert!(row["not_set_up"].as_u64().unwrap() > 0, "{row}");

    scene.write_settings(&filled(0));
    scene.reviewed(&sources(host("jira")));
    let row = scene.row("jira");
    assert!(row["needs_approval_count"].as_u64().unwrap() > 1, "{row}");
    assert_eq!(row["not_set_up"], 0);
}

/// All sources of the plugin are stored, and one server can take no more tools.
#[test]
fn a_row_leads_to_the_review_when_only_stored_sources_have_no_room() {
    let scene = Scene::new();
    let capabilities = json!({ "cli": ["prs"], "mcp": ["local/one", "local/two"] });
    scene.install(&scene.plugin("acme", "1.0.0", capabilities), None);
    let server = json!({ "label": "local", "transport": "http", "url": "https://example.test" });
    let stored = |approvals: Value| {
        json!({ "version": 1, "cli": [cli_entry("prs")],
            "mcp": { "servers": [server], "approvals": approvals } })
    };
    scene.write_settings(&stored(json!({})));
    scene.confirm(&sources(host("acme")));
    let settings = scene.settings_value();
    let hash = &settings["mcp"]["approvals"]["local"]["hash"];
    let tools: Vec<String> = (0..64).map(|n| format!("tool-{n:02}")).collect();
    scene.write_settings(&stored(
        json!({ "local": { "hash": hash, "tools": tools } }),
    ));
    let refusal = scene.refusal(&sources(host("acme")));
    assert!(refusal.contains("at most 64 tools"), "{refusal}");
    let row = scene.row("acme");
    assert_eq!(row["needs_approval"], json!(["prs", "local"]), "{row}");
    assert_eq!(row["needs_approval_count"], 2);
    assert_eq!(row["not_set_up"], 0);
}

/// The starter's sources are stored with a path where its program isn't any more.
#[test]
fn a_starters_program_that_moved_is_found_by_its_review() {
    let scene = Scene::new();
    let of = starter(host("jira"));
    scene.confirm(&of);
    let mut settings = scene.settings_value();
    for entry in settings["cli"].as_array_mut().unwrap() {
        let program = entry["program"].as_str().unwrap();
        if program.ends_with("/acli") {
            entry["program"] = json!("/no/such/bin/acli");
        }
    }
    scene.write_settings(&settings);
    let row = scene.row("jira");
    let now = scene.bin().join("acli");
    assert_eq!(
        row["missing_programs"],
        json!([{ "name": "/no/such/bin/acli", "sign_in": null, "found": now }])
    );
    // Approving the stored path would help nothing.
    assert_eq!(row["needs_approval"], json!([]));
    assert_eq!(row["not_set_up"], 0);

    // The review needs every program of the starter, so a missing one is named first.
    fs::remove_file(scene.bin().join("gh")).unwrap();
    assert_eq!(
        scene.row("jira")["missing_programs"],
        json!([{ "name": "gh", "sign_in": "gh auth login", "found": null }])
    );
    assert_eq!(scene.preview(&of)["outcome"]["type"], "refused");
    scene.program("gh");

    let (review, _) = scene.reviewed(&of);
    assert_eq!(source(&review, "jira-issues")["state"], "replace");
    scene.confirm(&of);
    let row = scene.row("jira");
    assert_eq!(row["missing_programs"], json!([]));
    assert_eq!(row["needs_approval"], json!([]));
}

#[test]
fn a_stored_source_names_the_program_file_that_is_gone() {
    let scene = Scene::new();
    let capabilities = json!({ "cli": ["a", "b", "c"], "mcp": ["local/do"] });
    scene.install(&scene.plugin("acme", "1.0.0", capabilities), None);
    let gone = "/no/such/tool";
    let entry = |label: &str| json!({ "label": label, "program": gone, "args": [] });
    scene.write_settings(&json!({
        "version": 1, "cli": [entry("a"), entry("b"), cli_entry("c")],
        "mcp": { "servers": [{ "label": "local", "transport": "stdio",
            "program": "/no/such/server", "args": [], "cwd": "/" }] }
    }));
    let row = scene.row("acme");
    assert_eq!(
        row["missing_programs"],
        json!([{ "name": gone, "sign_in": null, "found": null }, { "name": "/no/such/server", "sign_in": null, "found": null }])
    );
    assert_eq!(row["needs_approval"], json!(["a", "b", "c", "local"]));
    // An approved source still says it.
    scene.confirm(&sources(host("acme")));
    let row = scene.row("acme");
    assert_eq!(row["needs_approval_count"], 0);
    assert_eq!(row["missing_programs"].as_array().unwrap().len(), 2);
}

/// A folder that only has a starter's name says nothing about which program its labels run.
#[test]
fn another_copy_of_a_starters_release_names_no_program() {
    let scene = Scene::new();
    let release = scene.list()["starters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "jira")
        .unwrap()["release"]
        .as_str()
        .unwrap()
        .to_owned();
    let capabilities = json!({ "cli": ["jira-issues"] });
    scene.install(&scene.plugin("jira", &release, capabilities), None);
    fs::remove_file(scene.bin().join("acli")).unwrap();
    let row = scene.row("jira");
    assert_eq!(row["copy"], json!({ "type": "differs" }));
    assert_eq!(row["missing_programs"], json!([]));
    assert_eq!(row["not_set_up"], 1);
}

fn cli_entry(label: &str) -> Value {
    json!({ "label": label, "program": "/usr/bin/true", "args": [] })
}

#[test]
fn sources_approve_a_pending_cli_entry() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] })),
        None,
    );
    scene.write_settings(&json!({ "version": 1, "cli": [cli_entry("prs")] }));
    let of = sources(host("acme"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["type"], "sources");
    assert_eq!(source(&review, "prs")["state"], "approve");
    assert_eq!(source(&review, "prs")["command"], "/usr/bin/true");
    let outcome = scene.confirm(&of);
    assert_eq!(outcome["release"], "1.0.0");
    assert_eq!(outcome["needs_approval"], false);
    let settings = scene.settings();
    assert_eq!(
        settings.state(settings.entry("prs").unwrap()),
        EntryState::Approved
    );
    assert_eq!(scene.row("acme")["needs_approval"], json!([]));
}

#[test]
fn sources_approve_a_server_and_its_named_tools() {
    let scene = Scene::new();
    let capabilities = json!({ "mcp": ["local/read", "local/write"] });
    scene.install(&scene.plugin("acme", "1.0.0", capabilities), None);
    let server = json!({
        "label": "local", "transport": "stdio", "program": "/usr/bin/true",
        "args": ["a b"], "cwd": "/var/empty", "env": { "LOCAL_KEY": "hidden" }
    });
    scene.write_settings(&with_server(&server, None));
    let of = sources(host("acme"));
    let (review, _) = scene.reviewed(&of);
    let shown = source(&review, "local");
    assert_eq!(shown["state"], "approve");
    assert_eq!(shown["command"], "/usr/bin/true \"a b\"");
    assert_eq!(shown["cwd"], "/var/empty");
    assert_eq!(shown["env_names"], json!(["LOCAL_KEY"]));
    scene.confirm(&of);
    let settings = scene.settings();
    let stored = settings.mcp().server("local").unwrap();
    assert_eq!(settings.mcp().effective_tools(stored), ["read", "write"]);
    assert_eq!(stored.definition_hash, server_hash(&server));
}

#[test]
fn a_changed_server_keeps_only_named_tools() {
    let scene = Scene::new();
    scene.confirm(&starter(host("linear")));
    let mut server = linear_server();
    server["timeout_ms"] = json!(2250);
    let stale = "0".repeat(64);
    scene.write_settings(&with_server(
        &server,
        Some((&stale, &["get_issue", "old_tool"])),
    ));
    let of = sources(host("linear"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(source(&review, "linear")["state"], "approve_changed");
    assert_eq!(
        source(&review, "linear")["dropped_tools"],
        json!(["old_tool"])
    );
    scene.confirm(&of);
    let settings = scene.settings();
    let stored = settings.mcp().server("linear").unwrap();
    assert_eq!(stored.timeout_ms, 2250, "the stored definition wins");
    assert_eq!(settings.mcp().effective_tools(stored), LINEAR_TOOLS);
}

#[test]
fn approved_sources_give_no_offer() {
    let scene = Scene::new();
    scene.confirm(&starter(host("linear")));
    let review = scene.settled(&sources(host("linear")));
    assert_eq!(source(&review, "linear")["state"], "approved");
}

#[test]
fn no_reply_holds_an_env_value() {
    const SECRETS: [&str; 2] = ["s3cret-cli-value", "s3cret-mcp-value"];
    let scene = Scene::new();
    let mut entry = cli_entry("prs");
    entry["env"] = json!({ "GH_TOKEN": SECRETS[0] });
    let server = json!({
        "label": "local", "transport": "stdio", "program": "/usr/bin/true", "cwd": "/var/empty",
        "env": { "LOCAL_KEY": SECRETS[1] }
    });
    let mut settings = with_server(&server, None);
    settings["cli"] = json!([entry]);
    scene.write_settings(&settings);
    let path = scene.plugin(
        "acme",
        "1.0.0",
        json!({ "cli": ["prs"], "mcp": ["local/read"] }),
    );

    let mut replies = Vec::new();
    let mut ask = |of: Option<&Value>, action: Value| {
        let reply = scene.reply_to(of, action);
        replies.push(reply.to_string());
        reply
    };
    for of in [
        folder(&path),
        sources(host("acme")),
        starter(host("linear")),
        uninstall(host("acme")),
    ] {
        let reply = ask(Some(&of), json!({ "type": "preview", "of": of }));
        let digest = reply["digest"].clone();
        let commit = json!({ "type": "commit", "of": of, "digest": digest });
        let outcome = ask(Some(&of), commit);
        assert_eq!(outcome["outcome"]["type"], "done", "{outcome}");
        ask(None, json!({ "type": "list" }));
    }
    let all = replies.join("\n");
    for secret in SECRETS {
        assert!(!all.contains(secret), "{all}");
    }
    assert!(
        all.contains("GH_TOKEN") && all.contains("LOCAL_KEY"),
        "{all}"
    );
    assert!(scene.settings_text().contains(SECRETS[0]));
}

#[test]
fn a_changed_record_refuses_the_commit() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] })),
        None,
    );
    scene.write_settings(&json!({ "version": 1, "cli": [cli_entry("prs")] }));
    let path = scene.plugin("newer", "1.0.0", json!({}));
    let other = scene.plugin("other", "1.0.0", json!({}));
    let reviews: Vec<(Value, String)> = [
        sources(host("acme")),
        uninstall(host("acme")),
        starter(host("linear")),
        folder(&path),
    ]
    .into_iter()
    .map(|of| {
        let (_, digest) = scene.reviewed(&of);
        (of, digest)
    })
    .collect();

    scene.install(&other, None);
    let before = scene.files();
    for (of, digest) in &reviews {
        assert_eq!(scene.commit(of, digest), changed(), "{of}");
        assert_eq!(scene.files(), before, "{of}");
    }

    // A changed approval is a change too, and so is a target that went away.
    let of = uninstall(host("acme"));
    let (_, digest) = scene.reviewed(&of);
    let entry = scene
        .settings()
        .entry("prs")
        .unwrap()
        .definition_hash
        .clone();
    scene.write_settings(
        &json!({ "version": 1, "cli": [cli_entry("prs")], "approvals": { "prs": entry } }),
    );
    let before = scene.files();
    assert_eq!(scene.commit(&of, &digest), changed());
    assert_eq!(scene.files(), before);

    let (_, digest) = scene.reviewed(&of);
    scene.confirm(&of);
    let before = scene.files();
    assert_eq!(scene.commit(&of, &digest), changed());
    assert_eq!(scene.files(), before);
}

#[test]
fn a_changed_env_value_refuses_the_commit() {
    let scene = Scene::new();
    let settings = |value: &str| {
        let mut entry = cli_entry("prs");
        entry["env"] = json!({ "GH_HOST": value });
        json!({ "version": 1, "cli": [entry] })
    };
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] })),
        None,
    );
    let path = scene.plugin("newer", "1.0.0", json!({}));
    for of in [
        sources(host("acme")),
        starter(host("linear")),
        folder(&path),
        uninstall(host("acme")),
    ] {
        scene.write_settings(&settings("first"));
        let (review, digest) = scene.reviewed(&of);
        scene.write_settings(&settings("second"));
        let before = scene.files();
        assert_eq!(scene.commit(&of, &digest), changed(), "{review}");
        assert_eq!(scene.files(), before);
    }
}

#[test]
fn changed_files_refuse_the_commit() {
    let scene = Scene::new();
    let path = scene.plugin("acme", "1.0.0", json!({}));
    let of = folder(&path);
    let (_, digest) = scene.reviewed(&of);
    fs::write(path.join("l.js"), "export default async () => [1];\n").unwrap();
    assert_eq!(scene.commit(&of, &digest), changed());
    assert!(!scene.cfg().exists());

    let of = starter(host("github"));
    let (_, digest) = scene.reviewed(&of);
    fs::remove_file(scene.bin().join("gh")).unwrap();
    assert_eq!(scene.commit(&of, &digest), changed());
    assert!(!scene.cfg().exists());
}

#[test]
fn an_unreadable_project_is_unknown() {
    let scene = Scene::new();
    let parent = scene.project("locked");
    let project = scene.project("locked/proj");
    scene.install(&scene.starter_copy("linear", "1.0.0"), Some(&project));
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o000)).unwrap();
    let row = scene.row("linear");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(row["project"], "unknown");
    assert_eq!(row["update"], "1.1.0");
}

#[test]
fn an_orphan_is_listed() {
    let scene = Scene::new();
    let project = scene.project("proj");
    scene.install(&scene.starter_copy("linear", "1.0.0"), Some(&project));
    fs::remove_dir(&project).unwrap();
    let row = scene.row("linear");
    assert_eq!(row["project"], "missing");
    assert_eq!(row["update"], Value::Null);
    assert_eq!(row["target"], in_project("linear", &project));

    let of = uninstall(in_project("linear", &project));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["release"], "1.0.0");
    assert_eq!(scene.confirm(&of)["release"], "1.0.0");
    assert!(scene.trust().plugins().is_empty());
}

#[test]
fn an_uninstall_says_what_stays_and_removes_the_record() {
    let scene = Scene::new();
    scene.confirm(&starter(host("linear")));
    let settings = scene.settings_text();
    let of = uninstall(host("linear"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(
        review["kept_sources"],
        json!({ "type": "known", "labels": ["mcp linear"] })
    );
    assert_eq!(
        scene.confirm(&of),
        json!({ "type": "done", "release": "1.1.0", "guidance": null, "needs_approval": false })
    );
    assert!(scene.trust().plugins().is_empty());
    assert_eq!(scene.settings_text(), settings);
    assert_eq!(
        scene.refusal(&of),
        "linear isn't installed there any more. Check the list."
    );
}

#[test]
fn an_uninstall_that_leaves_files_is_partial() {
    let scene = Scene::new();
    scene.confirm(&starter(host("linear")));
    let stored = scene
        .cfg()
        .join("plugins")
        .join(scene.record("linear").hash);
    let of = uninstall(host("linear"));
    let (_, digest) = scene.reviewed(&of);
    fs::set_permissions(&stored, fs::Permissions::from_mode(0o500)).unwrap();
    let outcome = scene.commit(&of, &digest);
    fs::set_permissions(&stored, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        outcome,
        json!({
            "type": "partial",
            "message": format!(
                "The record was removed, but its files couldn't be deleted: {}",
                stored.display()
            ),
            "plugin_changed": true,
            "sources_changed": false,
        })
    );
    assert!(scene.trust().plugins().is_empty());
}

#[test]
fn a_missing_program_refuses_the_starter() {
    let scene = Scene::new();
    for program in ["gh", "acli"] {
        fs::remove_file(scene.bin().join(program)).unwrap();
    }
    let at = |program: &str| scene.bin().join(program).to_str().unwrap().to_owned();
    let missing = |program: &str, sign_in: &str| {
        format!(
            "{program} isn't installed where Combine looks for it ({}). Install it, sign in with {sign_in}, then review again.",
            at(program)
        )
    };
    let gh = missing("gh", "gh auth login");
    let acli = missing("acli", "acli jira auth login");
    assert_eq!(scene.refusal(&starter(host("github"))), gh);
    assert_eq!(
        scene.refusal(&starter(host("jira"))),
        format!("{gh} {acli}")
    );
    assert!(!scene.cfg().exists());
    scene.confirm(&starter(host("linear")));
}

#[test]
fn a_starter_repairs_a_broken_copy() {
    let scene = Scene::new();
    let project = scene.project("proj");
    scene.confirm(&starter(host("github")));
    let host_settings = scene.settings_text();
    for program in ["gh", "acli"] {
        fs::remove_file(scene.bin().join(program)).unwrap();
    }
    let file = scene.break_copy("github");
    assert_eq!(
        scene.row("github")["copy"],
        json!({ "type": "unusable", "fix": "repair" })
    );
    let of = starter(host("github"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["action"], json!({ "type": "repair" }));
    assert_eq!(review["sources"], json!([]));
    assert!(review["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|file| file["change"] == "same"));
    let outcome = scene.confirm(&of);
    assert_eq!(outcome["guidance"], Value::Null);
    assert!(file.is_file());
    assert_eq!(scene.settings_text(), host_settings);

    // A project's copy of the shipped bytes is repaired in its scope.
    scene.confirm(&uninstall(host("github")));
    scene.install(&shipped().join("github"), Some(&project));
    let file = scene.break_copy("github");
    scene.confirm(&starter(in_project("github", &project)));
    assert!(file.is_file());
    assert_eq!(scene.trust().plugins().len(), 1);
    assert_eq!(scene.settings_text(), host_settings);
}

#[test]
fn an_update_replaces_a_broken_copy() {
    let scene = Scene::new();
    scene.install(&scene.starter_copy("linear", "1.0.0"), None);
    scene.break_copy("linear");
    let row = scene.row("linear");
    assert_eq!(row["copy"], json!({ "type": "unusable", "fix": "update" }));
    assert_eq!(row["update"], "1.1.0");
    assert_eq!(row["needs_approval"], json!([]));
    assert_eq!(row["needs_approval_count"], 0);

    let of = starter(host("linear"));
    let (review, _) = scene.reviewed(&of);
    assert_eq!(review["old_copy_unusable"], true);
    assert!(review["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|file| file["change"] == "added"));
    scene.confirm(&of);
    assert_eq!(scene.row("linear")["copy"], json!({ "type": "good" }));
}

#[test]
fn a_foreign_broken_copy_can_be_reinstalled() {
    let scene = Scene::new();
    scene.install(&scene.starter_copy("linear", "1.1.0"), None);
    scene.break_copy("linear");
    assert_eq!(
        scene.row("linear")["copy"],
        json!({ "type": "unusable", "fix": "reinstall" })
    );
    assert!(scene
        .refusal(&starter(host("linear")))
        .contains("isn't the copy that ships with Combine"));
    scene.confirm(&uninstall(host("linear")));
    scene.confirm(&starter(host("linear")));
    assert_eq!(scene.row("linear")["copy"], json!({ "type": "good" }));
}

#[test]
fn a_damaged_store_refuses_before_writing() {
    let scene = Scene::new();
    let of = starter(host("linear"));
    let (review, digest) = scene.reviewed(&of);
    let target = scene
        .cfg()
        .join("plugins")
        .join(review["plugin_hash"].as_str().unwrap());
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("sentinel"), b"not a store").unwrap();
    let before = scene.files();
    assert_eq!(
        scene.refusal(&of),
        format!(
            "Combine's plugin folder on this host can't be used: {} doesn't hold the files of linear that it should. Fix it there, then review again.",
            scene.cfg().join("plugins").display()
        )
    );
    assert_eq!(scene.commit(&of, &digest), changed());
    assert_eq!(scene.files(), before);
}

#[test]
fn a_damaged_copy_another_install_uses_names_that_install() {
    let scene = Scene::new();
    scene.confirm(&starter(host("linear")));
    let shared = scene.record("linear");
    let project = scene.project("proj");
    let in_proj = Scope::Project(project.to_str().unwrap().to_owned());
    let record = |scope: &Scope, release: &str, hash: &str| PluginInstall {
        scope: scope.clone(),
        release: Release::parse(release).unwrap(),
        hash: hash.to_owned(),
        ..shared.clone()
    };
    let write =
        |trust: TrustFile| fs::write(scene.cfg().join("trust.json"), trust.encode()).unwrap();
    let store = scene.cfg().join("plugins");
    fs::remove_file(store.join(&shared.hash).join("plugin.json")).unwrap();
    let said = |named: &str| {
        format!(
            "Combine's plugin folder on this host can't be used: {} doesn't hold the files of linear that it should, and linear 1.1.0 ({named}) uses the same folder. Repair or uninstall that install first, then review again.",
            store.display()
        )
    };

    // The host has nothing, and a project uses the folder an install would write.
    let other = record(&in_proj, "1.1.0", &shared.hash);
    write(TrustFile::empty().with_install(other.clone()).unwrap());
    let before = scene.files();
    assert_eq!(
        scene.refusal(&starter(host("linear"))),
        said(&format!("Only {}", project.display()))
    );
    assert_eq!(scene.files(), before);

    // A project has an older release, and the host uses that folder.
    let older = record(&in_proj, "1.0.0", &"a".repeat(64));
    let trust = TrustFile::empty()
        .with_install(shared.clone())
        .unwrap()
        .with_install(older)
        .unwrap();
    write(trust);
    assert_eq!(
        scene.refusal(&starter(in_project("linear", &project))),
        said("Whole host")
    );
}

/// A trust.json with `room` bytes left under its 8 MiB limit, filled with value approvals.
fn nearly_full_trust(room: usize) -> Vec<u8> {
    const LEN: usize = 1_950;
    let value = |n: usize, len: usize| format!("{n:08}{}", "x".repeat(len - 8));
    let encode = |values: &mut dyn Iterator<Item = String>| {
        let records: Vec<Value> = values
            .map(|value| json!({ "space": "/work", "key": "jira.project", "value": value, "at_ms": 1 }))
            .collect();
        let file = json!({ "version": 1, "plugins": [], "manifests": [], "values": records });
        let text = file.to_string();
        parse_trust_file(text.as_bytes()).unwrap().encode()
    };
    let one = encode(&mut [value(0, LEN)].into_iter()).len();
    let each = encode(&mut [value(0, LEN), value(1, LEN)].into_iter()).len() - one;
    let target = TRUST_MAX_BYTES - room;
    // `count` whole records, then one whose length makes up the rest.
    let count = (target - one) / each;
    let last = target - one - count * each + LEN;
    let mut values = (0..count)
        .map(|n| value(n, LEN))
        .chain([value(count, last)]);
    let text = encode(&mut values);
    assert_eq!(text.len(), target);
    text.into_bytes()
}

/// An install whose record would take trust.json over its limit is refused with the reason, and
/// isn't blamed on the store folder.
#[test]
fn a_trust_file_with_no_room_refuses_an_install() {
    let scene = Scene::new();
    fs::create_dir_all(scene.cfg()).unwrap();
    fs::write(scene.cfg().join("trust.json"), nearly_full_trust(40)).unwrap();
    let before = scene.files();

    let reply = scene.preview(&starter(host("linear")));
    let said = sentence(&reply["outcome"]);
    assert!(
        said.starts_with(
            "Combine couldn't prepare this install on this host: proposed trust.json cannot be used ("
        ),
        "{said}"
    );
    assert!(said.ends_with("Nothing was changed."), "{said}");
    assert_eq!(reply["digest"], Value::Null);

    let of = folder(&scene.plugin("acme", "1.0.0", json!({})));
    let (_, digest) = scene.reviewed(&of);
    assert_eq!(
        sentence(&scene.commit(&of, &digest)),
        format!(
            "Combine couldn't write its files on this host: the new trust.json would be over {TRUST_MAX_BYTES} bytes. Nothing was changed."
        )
    );
    // The staged store folder is taken back with the refused record.
    assert_eq!(scene.files(), before);
}

#[test]
fn unusable_settings_keep_the_list_and_refuse_reviews() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] })),
        None,
    );
    let path = scene.plugin("newer", "1.0.0", json!({}));
    let invalid = "settings.json on this host isn't valid. Run combine approvals list there to see why, then review again.";
    let unreadable =
        "Combine can't read settings.json on this host. Fix it there, then review again.";
    let file = scene.cfg().join("settings.json");
    for (expected, text) in [
        (invalid, Some("{\"version\":1,\"s3cret-value\"")),
        (unreadable, None),
    ] {
        match text {
            Some(text) => fs::write(&file, text).unwrap(),
            None => {
                fs::remove_file(&file).unwrap();
                fs::create_dir(&file).unwrap();
            }
        }
        let list = scene.list();
        assert_eq!(list["settings_unusable"], true);
        assert_eq!(list["installed"][0]["needs_approval"], json!([]));
        assert_eq!(list["installed"][0]["needs_approval_count"], 0);
        for of in [
            starter(host("linear")),
            folder(&path),
            sources(host("acme")),
        ] {
            let reply = scene.preview(&of);
            assert_eq!(sentence(&reply["outcome"]), expected, "{of}");
            assert!(!reply.to_string().contains("s3cret"));
        }
        let (review, _) = scene.reviewed(&uninstall(host("acme")));
        assert_eq!(
            review["kept_sources"],
            json!({ "type": "settings_unusable" })
        );
    }
}

#[test]
fn unusable_trust_refuses_everything() {
    let scene = Scene::new();
    scene.install(&scene.plugin("acme", "1.0.0", json!({})), None);
    let path = scene.plugin("newer", "1.0.0", json!({}));
    let of = uninstall(host("acme"));
    let (_, digest) = scene.reviewed(&of);
    let file = scene.cfg().join("trust.json");
    let invalid = "trust.json on this host isn't valid. The daemon's log there says why. Fix it, then try again.";
    let unreadable = "Combine can't read trust.json on this host. Fix it there, then try again.";
    for (expected, text) in [(invalid, Some("{ s3cret-value")), (unreadable, None)] {
        match text {
            Some(text) => fs::write(&file, text).unwrap(),
            None => {
                fs::remove_file(&file).unwrap();
                fs::create_dir(&file).unwrap();
            }
        }
        let before = scene.files();
        assert_eq!(sentence(&scene.list()), expected);
        for of in [
            starter(host("linear")),
            folder(&path),
            sources(host("acme")),
            of.clone(),
        ] {
            let reply = scene.preview(&of);
            assert_eq!(sentence(&reply["outcome"]), expected, "{of}");
            assert!(!reply.to_string().contains("s3cret"));
        }
        assert_eq!(scene.commit(&of, &digest), changed());
        assert_eq!(scene.files(), before);
    }
}

#[test]
fn a_review_over_the_cap_gives_no_offer() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["big"] })),
        None,
    );
    let mut entry = cli_entry("big");
    entry["args"] = json!(vec!["\u{e9}".repeat(2_048); 64]);
    scene.write_settings(&json!({ "version": 1, "cli": [entry] }));
    let reply = scene.preview(&sources(host("acme")));
    assert_eq!(
        reply["outcome"],
        json!({ "type": "refused", "code": "too_large", "message": null })
    );
    assert_eq!(reply["digest"], Value::Null);
}

#[test]
fn a_review_over_a_count_limit_says_which() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "mcp": ["local/read"] })),
        None,
    );
    let env: BTreeMap<String, &str> = (0..257).map(|n| (format!("KEY_{n}"), "v")).collect();
    let server = json!({
        "label": "local", "transport": "stdio", "program": "/usr/bin/true", "cwd": "/var/empty",
        "env": env
    });
    scene.write_settings(&with_server(&server, None));
    let reply = scene.preview(&sources(host("acme")));
    assert_eq!(
        sentence(&reply["outcome"]),
        "local sets more than 256 environment variables, the most the app can show. Nothing was changed. Use combine approvals on this host instead."
    );
    assert_eq!(reply["digest"], Value::Null);

    let path = scene.plugin("dots", "1.0.0", json!({}));
    for n in 0..1_025 {
        fs::write(path.join(format!(".{n}")), "").unwrap();
    }
    let reply = scene.preview(&folder(&path));
    assert_eq!(
        sentence(&reply["outcome"]),
        "This folder has more than 1024 skipped files, the most the app can show. Nothing was changed. Use combine plugin install on this host instead."
    );
    assert_eq!(reply["digest"], Value::Null);
}

#[test]
fn a_replaced_source_names_its_other_users() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["github-issues"] })),
        None,
    );
    scene.install(&scene.plugin("broken", "1.0.0", json!({})), None);
    scene.break_copy("broken");
    scene.write_settings(&json!({ "version": 1, "cli": [cli_entry("github-issues")] }));
    let (review, _) = scene.reviewed(&starter(host("github")));
    let replaced = source(&review, "github-issues");
    assert_eq!(replaced["state"], "replace");
    assert_eq!(replaced["used_by"], json!(["acme 1.0.0"]));
    assert_eq!(review["unchecked"], json!(["broken"]));
    assert_eq!(source(&review, "github-prs")["used_by"], json!([]));
    scene.confirm(&starter(host("github")));
    let settings = scene.settings();
    let entry = settings.entry("github-issues").unwrap();
    assert_eq!(entry.program, scene.bin().join("gh").to_str().unwrap());
    assert_eq!(settings.state(entry), EntryState::Approved);
}

#[test]
fn a_replacement_names_the_tools_it_drops() {
    let scene = Scene::new();
    let mut old = linear_server();
    old["timeout_ms"] = json!(2250);
    let hash = server_hash(&old);
    scene.write_settings(&with_server(
        &old,
        Some((&hash, &["get_issue", "save_issue"])),
    ));
    let of = starter(host("linear"));
    let (review, _) = scene.reviewed(&of);
    let replaced = source(&review, "linear");
    assert_eq!(replaced["state"], "replace");
    assert_eq!(replaced["dropped_tools"], json!(["save_issue"]));
    scene.confirm(&of);
    let settings = scene.settings();
    let server = settings.mcp().server("linear").unwrap();
    assert_eq!(server.timeout_ms, 8_000);
    assert_eq!(settings.mcp().effective_tools(server), LINEAR_TOOLS);
}

#[test]
fn sources_add_one_missing_tool() {
    let scene = Scene::new();
    scene.confirm(&starter(host("linear")));
    let server = linear_server();
    let hash = server_hash(&server);
    let granted = ["extra", "get_issue", "list_comments"];
    for of in [sources(host("linear")), starter(host("linear"))] {
        scene.write_settings(&with_server(&server, Some((&hash, &granted))));
        let (review, _) = scene.reviewed(&of);
        assert_eq!(source(&review, "linear")["state"], "add_tools");
        assert_eq!(source(&review, "linear")["dropped_tools"], json!([]));
        assert_eq!(
            approved_tools(&review, "linear"),
            [
                ("get_issue".to_owned(), true),
                ("list_comments".to_owned(), true),
                ("list_issues".to_owned(), false),
            ]
        );
        scene.confirm(&of);
        assert_eq!(
            scene.settings_value()["mcp"]["approvals"]["linear"],
            json!({
                "hash": hash,
                "tools": ["extra", "get_issue", "list_comments", "list_issues"]
            })
        );
    }
}

#[test]
fn a_source_reads_as_the_terminal_shows_it() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] })),
        None,
    );
    let entry = json!({
        "label": "prs", "program": "/usr/bin/true",
        "args": ["a b", "bell\u{7}", "{limit}", "{state}"],
        "slots": {
            "limit": { "type": "integer", "min": 1, "max": 50 },
            "state": { "type": "one_of", "values": ["open", "all of them"] }
        },
        "timeout_ms": 1000,
        "not_found": { "status": 4, "check": "auth" }
    });
    scene.write_settings(&json!({ "version": 1, "cli": [entry, cli_entry("auth")] }));
    let (review, _) = scene.reviewed(&sources(host("acme")));
    let shown = source(&review, "prs");
    let stored = scene.settings();
    let terminal = display_entry(stored.entry("prs").unwrap(), EntryState::Pending);
    let command = shown["command"].as_str().unwrap();
    assert!(command.contains("\"a b\" \"bell\\u{0007}\" {limit: integer from 1 to 50}"));
    assert!(terminal.contains(&format!("  {command}\n")), "{terminal}");
    let details = shown["details"].as_array().unwrap();
    assert_eq!(details.len(), 2);
    for line in details {
        let line = line.as_str().unwrap();
        assert!(terminal.contains(&format!("  {line}\n")), "{terminal}");
    }
}

#[test]
fn a_commit_needs_its_reviews_digest() {
    let scene = Scene::new();
    scene.install(
        &scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] })),
        None,
    );
    scene.write_settings(&json!({ "version": 1, "cli": [cli_entry("prs")] }));
    let path = scene.plugin("newer", "1.0.0", json!({}));
    let before = scene.files();
    for of in [
        starter(host("linear")),
        folder(&path),
        sources(host("acme")),
        uninstall(host("acme")),
    ] {
        let (_, digest) = scene.reviewed(&of);
        let wrong = "0".repeat(digest.len());
        assert_eq!(scene.commit(&of, &wrong), changed(), "{of}");
        let none = request(json!({ "type": "commit", "of": of }));
        assert!(answer(&scene.cfg(), &scene.starters, &scene.bin(), &none).is_none());
        assert_eq!(scene.files(), before, "{of}");
    }
    // Another review's digest doesn't do either.
    let (_, digest) = scene.reviewed(&sources(host("acme")));
    assert_eq!(scene.commit(&uninstall(host("acme")), &digest), changed());
    assert_eq!(scene.files(), before);
}

/// Commits on another thread, so that a helper that waits for a lock fails here.
fn commit_without_waiting(scene: &Scene, of: &Value, digest: &str) -> Value {
    let (config, starters, programs) = (scene.cfg(), scene.starters.clone(), scene.bin());
    let request = request(json!({ "type": "commit", "of": of, "digest": digest }));
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let reply = answer(&config, &starters, &programs, &request).unwrap();
        let _ = send.send(reply["outcome"].clone());
    });
    receive
        .recv_timeout(Duration::from_secs(10))
        .expect("the helper waited for a held lock")
}

#[test]
fn a_held_lock_is_busy() {
    let busy = json!({ "type": "refused", "code": "busy", "message": null });
    type Arrange = fn(&Scene) -> Value;
    let kinds: [(&str, Arrange); 5] = [
        ("starter", |_| starter(host("linear"))),
        ("folder", |scene| {
            folder(&scene.plugin("acme", "1.0.0", json!({})))
        }),
        ("repair", |scene| {
            let of = folder(&scene.plugin("acme", "1.0.0", json!({})));
            scene.confirm(&of);
            scene.break_copy("acme");
            of
        }),
        ("sources", |scene| {
            scene.install(
                &scene.plugin("acme", "1.0.0", json!({ "cli": ["prs"] })),
                None,
            );
            scene.write_settings(&json!({ "version": 1, "cli": [cli_entry("prs")] }));
            sources(host("acme"))
        }),
        ("uninstall", |scene| {
            scene.install(&scene.plugin("acme", "1.0.0", json!({})), None);
            uninstall(host("acme"))
        }),
    ];
    for (kind, arrange) in kinds {
        for name in [".trust.json.lock", ".settings.json.lock"] {
            let scene = Scene::new();
            let of = arrange(&scene);
            let (_, digest) = scene.reviewed(&of);
            fs::create_dir_all(scene.cfg()).unwrap();
            let lock = fs::File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(scene.cfg().join(name))
                .unwrap();
            lock.lock().unwrap();
            let before = scene.files();
            let outcome = commit_without_waiting(&scene, &of, &digest);
            assert_eq!(outcome, busy, "{kind} with {name} held");
            assert_eq!(scene.files(), before, "{kind} with {name} held");
            drop(lock);
            // The same confirmation then works.
            let after = scene.commit(&of, &digest);
            assert_eq!(
                after["type"], "done",
                "{kind} with {name} released: {after}"
            );
        }
    }
}

#[test]
fn refusals_fit_a_dialog() {
    let scene = Scene::new();
    let project = scene.project("proj");
    let mut said = Vec::new();
    let mut refused = |scene: &Scene, of: Value, expected: &str| {
        let message = scene.refusal(&of);
        assert!(message.contains(expected), "{message:?} for {of}");
        said.push(message);
    };

    refused(
        &scene,
        starter(in_project("linear", &project)),
        "To install a plugin for one project, use combine plugin install on this host.",
    );
    refused(
        &scene,
        starter(host("acme")),
        "acme isn't a plugin that ships with Combine on this host.",
    );
    refused(
        &scene,
        folder(Path::new("relative/folder")),
        "Enter the full path of a folder on this host, starting with /.",
    );
    refused(
        &scene,
        sources(host("acme")),
        "acme isn't installed there any more. Check the list.",
    );
    let nowhere = scene.root().join("nowhere");
    refused(
        &scene,
        folder(&nowhere),
        &format!(
            "{} can't be installed: it isn't a folder",
            nowhere.display()
        ),
    );
    let bad = scene.plugin("bad", "1.0.0", json!({}));
    fs::write(bad.join("plugin.json"), "{").unwrap();
    refused(&scene, folder(&bad), "This folder can't be installed: ");

    scene.install(&scene.plugin("acme", "1.0.0", json!({})), None);
    scene.break_copy("acme");
    refused(
        &scene,
        sources(host("acme")),
        "The installed copy of acme can't be read, so its sources aren't known.",
    );

    // Sixteen servers leave no room for the starter's.
    let servers: Vec<Value> = (0..16)
        .map(|n| {
            json!({ "label": format!("s{n}"), "transport": "http", "url": "https://example.test" })
        })
        .collect();
    scene.write_settings(&json!({ "version": 1, "mcp": { "servers": servers } }));
    refused(
        &scene,
        starter(host("linear")),
        "at most 64 CLI entries and 16 MCP servers",
    );
    fs::remove_file(scene.cfg().join("settings.json")).unwrap();

    let mut full = scene.trust();
    for n in full.plugins().len()..64 {
        let mut install = scene.record("acme");
        install.name = format!("p{n}");
        full = full.with_install(install).unwrap();
    }
    fs::write(scene.cfg().join("trust.json"), full.encode()).unwrap();
    let extra = scene.plugin("extra", "1.0.0", json!({}));
    for of in [starter(host("linear")), folder(&extra)] {
        refused(&scene, of, "This host already has 64 plugin installs");
    }

    let store = scene.cfg().join("plugins");
    fs::remove_dir_all(&store).unwrap();
    symlink(scene.project("elsewhere"), &store).unwrap();
    refused(
        &scene,
        folder(&extra),
        "Combine's plugin folder on this host can't be used: ",
    );

    // A config folder that can't be written.
    let readonly = Scene::new();
    let of = folder(&readonly.plugin("acme", "1.0.0", json!({})));
    let (_, digest) = readonly.reviewed(&of);
    fs::create_dir(readonly.cfg()).unwrap();
    fs::set_permissions(readonly.cfg(), fs::Permissions::from_mode(0o500)).unwrap();
    let message = sentence(&readonly.commit(&of, &digest));
    fs::set_permissions(readonly.cfg(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        message.starts_with("Combine couldn't write its files on this host: ")
            && message.ends_with(". Nothing was changed."),
        "{message}"
    );
    said.push(message);

    for message in said {
        for words in TERMINAL_WORDS {
            assert!(!message.contains(words), "{message}");
        }
    }
}

/// `accepted` compares each review's target with the one asked for.
#[test]
fn a_review_names_the_target_as_asked() {
    let scene = Scene::new();
    let project = scene.project("proj");
    scene.install(&scene.starter_copy("linear", "1.0.0"), Some(&project));
    fs::rename(&project, scene.root().join("moved")).unwrap();
    symlink(scene.root().join("moved"), &project).unwrap();
    for of in [
        starter(in_project("linear", &project)),
        sources(in_project("linear", &project)),
        uninstall(in_project("linear", &project)),
    ] {
        let reply = scene.preview(&of);
        assert_eq!(reply["outcome"]["type"], "review", "{reply}");
    }
}

/// The binary, copied beside a copy of the shipped starters as a release installs them.
struct Installed {
    scene: Scene,
    combine: PathBuf,
}

impl Installed {
    fn new() -> Installed {
        let scene = Scene::new();
        let release = scene.project("release");
        let combine = release.join("combine");
        fs::copy(env!("CARGO_BIN_EXE_combine"), &combine).unwrap();
        for name in ["github", "jira", "linear"] {
            let target = release.join("combine-starters").join(name);
            fs::create_dir_all(&target).unwrap();
            for entry in fs::read_dir(shipped().join(name)).unwrap() {
                let entry = entry.unwrap();
                fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
            }
        }
        Installed { scene, combine }
    }

    /// The helper as the daemon starts it, with its environment and nothing else.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.combine);
        command
            .args(["plugin", "helper", "--config"])
            .arg(self.scene.cfg().join("daemon.json"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LANG", "en_US.UTF-8")
            .env("HOME", self.scene.root())
            .current_dir("/")
            .process_group(0);
        command
    }

    fn run(&self, input: &[u8]) -> Output {
        Self::send(self.command(), input)
    }

    fn send(mut command: Command, input: &[u8]) -> Output {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let spawning = SPAWNING.write().unwrap_or_else(PoisonError::into_inner);
        let mut child = command.spawn().unwrap();
        drop(spawning);
        // The helper stops reading at its limit.
        let _ = child.stdin.take().unwrap().write_all(input);
        child.wait_with_output().unwrap()
    }

    fn reply(&self, action: Value) -> Value {
        let output = self.run(&request(action));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[test]
fn the_binary_answers_with_the_starters_beside_it() {
    let installed = Installed::new();
    let list = installed.reply(json!({ "type": "list" }));
    assert_eq!(list["outcome"]["starters_missing"], false);
    assert_eq!(list["outcome"]["starters"].as_array().unwrap().len(), 3);
    let of = starter(host("linear"));
    let preview = installed.reply(json!({ "type": "preview", "of": of }));
    let digest = preview["digest"].clone();
    let done = installed.reply(json!({ "type": "commit", "of": of, "digest": digest }));
    assert_eq!(done["outcome"]["type"], "done");
    assert_eq!(installed.scene.record("linear").scope, Scope::Host);
}

#[test]
fn the_binary_answers_only_requests() {
    let installed = Installed::new();
    let list = json!({ "type": "list" });
    let mut long = request(list.clone());
    long.resize(65_537, b' ');
    for input in [
        Vec::new(),
        b"not json".to_vec(),
        b"{}".to_vec(),
        request(json!({ "type": "erase" })),
        request(json!({ "type": "commit", "of": starter(host("linear")) })),
        long,
    ] {
        let output = installed.run(&input);
        assert_eq!(output.status.code(), Some(2));
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    }
    // Another version is told so, whatever else its request holds.
    for version in [PROTOCOL_VERSION - 1, PROTOCOL_VERSION + 1] {
        let input = json!({ "version": version, "later": true }).to_string();
        let output = installed.run(input.as_bytes());
        assert_eq!(output.status.code(), Some(0));
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            reply,
            json!({
                "version": PROTOCOL_VERSION,
                "outcome": { "type": "refused", "code": "update_combine", "message": null },
                "digest": null, "copy": null
            })
        );
    }
    assert!(!installed.scene.cfg().exists());
}

/// Where the helper looks for `gh` and `acli`, as `combine plugin setup` does.
fn program_folders() -> &'static [&'static str] {
    if cfg!(target_os = "linux") {
        &["/usr/bin", "/usr/local/bin"]
    } else if cfg!(target_arch = "aarch64") || Path::new("/opt/homebrew/bin").is_dir() {
        &["/opt/homebrew/bin"]
    } else {
        &["/usr/local/bin"]
    }
}

/// Holds with or without the programs on this machine: a preview runs neither of them.
#[test]
fn the_binary_finds_programs_outside_the_daemons_path() {
    let installed = Installed::new();
    for (starter_name, label, program) in [
        ("github", "github-prs", "gh"),
        ("jira", "jira-issues", "acli"),
    ] {
        let paths: Vec<String> = program_folders()
            .iter()
            .map(|folder| format!("{folder}/{program}"))
            .collect();
        let found = paths.iter().find(|path| {
            fs::metadata(path)
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        });
        let of = starter(host(starter_name));
        let reply = installed.reply(json!({ "type": "preview", "of": of }));
        let outcome = &reply["outcome"];
        match found {
            Some(path) if outcome["type"] == "review" => {
                let command = source(&outcome["review"], label)["command"]
                    .as_str()
                    .unwrap();
                assert!(command.starts_with(path.as_str()), "{command}");
            }
            // Jira also needs `gh`, which may be the one that's missing.
            _ => {
                let message = sentence(outcome);
                let looked = format!("({})", paths.join(", "));
                assert_eq!(message.contains(&looked), found.is_none(), "{message}");
            }
        }
    }
}

#[test]
fn the_binary_needs_no_home() {
    let installed = Installed::new();
    let mut command = installed.command();
    command.env_remove("HOME");
    let output = Installed::send(command, &request(json!({ "type": "list" })));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["outcome"]["type"], "listed");
}
