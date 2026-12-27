#![cfg(feature = "test-support")]
//! The bounds on the one source the daemon calls itself, over the running server, with the real
//! broker and command runner and a stand-in `gh`. Nothing here reaches GitHub.

mod daemon_support;
mod git_support;
mod panel_support;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, ClosePanel, DaemonMessage, ErrorCode, GetSnippet, PanelState, PluginHome,
    PluginTarget, RequestId, SnippetFrom, SnippetResult, TermId,
};
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::sources::CliRunner;
use combined::core::{snippet_entry, snippet_reply_whole, PanelUpdate, SourceBroker, SourceParts};
use combined::model::{parse_host_settings, Scope, SpaceId};
use combined::ports::{CliAnswer, CliCall, CliErrorCode, CliSources, ReplyCheck, SourceCatalog};
use combined::testing::{
    approve_all, write_executable, FixedHostTrust, FixedSettings, NoMcpRunner, PanelServerConfig,
    ShortTempDir, WireClient,
};
use combined::wiring::clock::{MonotonicClock, SystemWallClock};
use git_support::Scratch;
use panel_support::{markdown, named, watch_panels, PanelRig, ANSWER_WAIT};
use serde_json::{json, Value};

type Answer = Result<SnippetResult, (ErrorCode, String)>;
type Change<'a> = (&'a str, &'a dyn Fn(&mut Value));

/// A commit no scratch project has.
const ELSEWHERE: &str = "9c1185a5c5e9fc54612808977ee8f548b2258d31";

fn url(tail: &str) -> String {
    format!("https://github.com/o/r/blob/{ELSEWHERE}/{tail}")
}

/// What GraphQL gives for a blob of `text`.
fn blob(text: &str, truncated: bool) -> String {
    let size = text.len() + usize::from(truncated);
    replied(json!({
        "text": text, "byteSize": size, "isBinary": false, "isTruncated": truncated,
    }))
}

/// The reply that has `object` at the path in the commit.
fn replied(object: Value) -> String {
    commit(json!({"file": {"object": object}}))
}

/// The reply whose object at the commit's ID is `commit`.
fn commit(commit: Value) -> String {
    json!({"data": {"repository": {"object": commit}}}).to_string()
}

fn lines(first: u32, last: u32, lines: &[&str]) -> Answer {
    Ok(SnippetResult::Lines {
        first,
        last,
        from: SnippetFrom::Github,
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
    })
}

fn problem(code: &str, message: &str) -> Answer {
    Ok(SnippetResult::Problem {
        code: code.to_owned(),
        message: message.to_owned(),
        target: None,
    })
}

fn unapproved() -> Answer {
    Ok(SnippetResult::Problem {
        code: "not_approved".to_owned(),
        message: "To show these lines, approve GitHub's file source.".to_owned(),
        target: Some(PluginTarget {
            name: "github".to_owned(),
            scope: PluginHome::Host {},
        }),
    })
}

fn plugin_file(name: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/github");
    fs::read_to_string(dir.join(name)).expect("a shipped plugin file")
}

/// A `gh` that writes its arguments down, waits while `gate` is there, and answers what the
/// test put in `answer` with the status in `status`.
struct Gh {
    dir: ShortTempDir,
}

impl Gh {
    fn new() -> Gh {
        let dir = ShortTempDir::new();
        fs::create_dir(dir.path().join("bin")).unwrap();
        let at = dir.path().display();
        let script = format!(
            "#!/bin/sh\nfor word in \"$@\"; do printf '%s\\n' \"$word\"; done >> '{at}/args'\n\
             echo >> '{at}/runs'\nwhile [ -e '{at}/gate' ]; do sleep 0.02; done\n\
             cat '{at}/answer'\nexit \"$(cat '{at}/status')\"\n"
        );
        write_executable(&dir.path().join("bin/gh"), &script);
        let gh = Gh { dir };
        gh.answers(&blob("one\ntwo\nthree\n", false), 0);
        gh
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn answers(&self, answer: &str, status: i32) {
        fs::write(self.file("answer"), answer).unwrap();
        fs::write(self.file("status"), status.to_string()).unwrap();
    }

    fn runs(&self) -> usize {
        fs::read_to_string(self.file("runs")).map_or(0, |runs| runs.lines().count())
    }

    /// The shipped entry, with this `gh` as setup would write it.
    fn entry(&self) -> Value {
        let sources: Value = serde_json::from_str(&plugin_file("sources.json")).unwrap();
        let mut entry = sources["cli"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["label"] == "github-file")
            .expect("the entry")
            .clone();
        entry["program"] = json!(self.file("bin/gh"));
        entry
    }
}

fn settings_of(entry: &Value) -> String {
    json!({"version": 1, "cli": [entry]}).to_string()
}

fn shipped() -> Option<String> {
    Some(plugin_file("plugin.json"))
}

/// The broker, for a server that may only call it held to one definition.
struct PinnedOnly(SourceBroker);

impl CliSources for PinnedOnly {
    fn run(&self, _: CliCall) -> CliAnswer {
        panic!("the daemon called a source without holding it to a definition")
    }

    fn run_pinned(&self, call: CliCall, definition_hash: &str, check: ReplyCheck) -> CliAnswer {
        self.0.run_pinned(call, definition_hash, check)
    }

    fn list_sources(&self) -> SourceCatalog {
        self.0.list_sources()
    }
}

struct Rig {
    server: PanelRig,
    settings: Arc<FixedSettings>,
    gh: Gh,
    /// The project's git; its folder is no repository unless a test makes one.
    scratch: Scratch,
    _terminal: TermId,
    client: WireClient,
    request: u64,
}

impl Rig {
    /// With `manifest` installed for the host as the plugin, if any, and `settings` in force.
    fn start(gh: Gh, settings: &str, manifest: Option<String>) -> Rig {
        let settings = Arc::new(FixedSettings::loaded(settings));
        let trust = Arc::new(FixedHostTrust::new());
        if let Some(manifest) = manifest {
            trust.install(Scope::Host, &[("plugin.json", &manifest)]);
        }
        let sources = Arc::new(PinnedOnly(SourceBroker::new(SourceParts {
            settings: settings.clone(),
            runner: Arc::new(CliRunner::new(Some(gh.dir.path().to_path_buf()))),
            mcp_runner: Arc::new(NoMcpRunner),
            dirs: Arc::new(FsProjectDirs),
            clock: Arc::new(MonotonicClock::new()),
            wall: Arc::new(SystemWallClock),
        })));
        let scratch = Scratch::empty();
        let server = PanelRig::with_config(PanelServerConfig {
            local_changes: Some(Arc::new(scratch.adapter())),
            sources: Some(sources),
            settings: Some(settings.clone()),
            host_trust: Some(trust),
            ..PanelServerConfig::default()
        });
        let terminal = server.spawn_terminal();
        let client = server.client();
        Rig {
            server,
            settings,
            gh,
            scratch,
            _terminal: terminal,
            client,
            request: 1,
        }
    }

    fn approved() -> Rig {
        let gh = Gh::new();
        let settings = approve_all(&settings_of(&gh.entry()));
        Rig::start(gh, &settings, shipped())
    }

    /// A Markdown panel `id` with `source`, and the client watching the space.
    fn panel(&mut self, id: &str, source: &str) {
        let note = named(id, markdown(source));
        self.server.create_when_loaded(note).unwrap();
        watch_panels(&mut self.client, &self.server.space, 1);
    }

    fn send(&mut self, panel: &str, url: &str) -> u64 {
        self.request += 1;
        self.client.send(&ClientMessage::GetSnippet(GetSnippet {
            request: RequestId(self.request),
            space: self.server.space.0.clone(),
            panel: panel.to_owned(),
            url: url.to_owned(),
        }));
        self.request
    }

    fn answer(&self, request: u64) -> Answer {
        let request = Some(RequestId(request));
        loop {
            match self
                .client
                .recv_within(ANSWER_WAIT)
                .expect("no answer to the request")
            {
                DaemonMessage::Snippet(found) if Some(found.request) == request => {
                    return Ok(found.result)
                }
                DaemonMessage::Error(error) if error.request == request => {
                    return Err((error.code, error.message))
                }
                _ => {}
            }
        }
    }

    fn ask(&mut self, panel: &str, url: &str) -> Answer {
        let request = self.send(panel, url);
        self.answer(request)
    }

    /// Saves `source` into the panel `id`.
    fn save(&mut self, id: &str, source: &str) {
        let update = PanelUpdate {
            content: Some(source.to_owned()),
            title: None,
        };
        let server = &self.server;
        server.panels.update(&server.space, id, update).unwrap();
    }

    /// Asks while `gh` waits, does `then` once it runs, and lets it answer.
    fn ask_across(&mut self, link: &str, then: impl FnOnce(&mut Rig)) -> Answer {
        fs::write(self.gh.file("gate"), "").unwrap();
        let runs = self.gh.runs();
        let request = self.send("links", link);
        let deadline = Instant::now() + ANSWER_WAIT;
        while self.gh.runs() == runs {
            assert!(Instant::now() < deadline, "gh never ran");
            thread::sleep(Duration::from_millis(10));
        }
        then(self);
        fs::remove_file(self.gh.file("gate")).unwrap();
        self.answer(request)
    }
}

#[test]
fn an_approved_entry_is_called_once_with_exactly_its_words() {
    let mut rig = Rig::approved();
    let (two, three) = (url("src/a%20b.rs#L2"), url("src/a%20b.rs#L2-L3"));
    rig.panel("one", &format!("{two}\n\n{three}\n"));
    rig.panel("other", &two);

    assert_eq!(rig.ask("one", &two), lines(2, 2, &["two"]));
    assert_eq!(rig.ask("one", &three), lines(2, 3, &["two", "three"]));
    assert_eq!(rig.ask("other", &two), lines(2, 2, &["two"]));
    assert_eq!(rig.gh.runs(), 1);

    let args = fs::read_to_string(rig.gh.file("args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    // A renamed repository's files aren't another one's, and only a commit has files.
    assert!(args[5].contains("followRenames: false) { object(oid: $oid) { ... on Commit {"));
    assert_eq!(args[..4], ["api", "graphql", "--hostname", "github.com"]);
    assert!(args[5].starts_with("query=query("), "{}", args[5]);
    assert_eq!(args[4], "-f");
    assert_eq!(
        args[6..],
        [
            "-f",
            "owner=o",
            "-f",
            "name=r",
            "-f",
            &format!("oid={ELSEWHERE}"),
            "-f",
            "path=src/a b.rs",
        ]
    );
}

#[test]
fn a_commit_the_project_has_is_never_asked_of_github() {
    let mut rig = Rig::approved();
    let folder = PathBuf::from(&rig.server.space.0);
    rig.scratch.git_in(&folder, &["init", "-q", "-b", "main"]);
    fs::write(folder.join("a.txt"), "local\n").unwrap();
    rig.scratch.git_in(&folder, &["add", "a.txt"]);
    rig.scratch.git_in(&folder, &["commit", "-q", "-m", "one"]);
    let commit = rig.scratch.git_in(&folder, &["rev-parse", "HEAD"]);
    let link = format!("https://github.com/o/r/blob/{commit}/a.txt#L1");
    rig.panel("links", &link);

    let found = rig.ask("links", &link);
    assert!(
        matches!(
            &found,
            Ok(SnippetResult::Lines {
                from: SnippetFrom::Project,
                ..
            })
        ),
        "{found:?}"
    );
    assert_eq!(rig.gh.runs(), 0);
}

#[test]
fn an_entry_that_isnt_approved_is_never_run() {
    let gh = Gh::new();
    let settings = settings_of(&gh.entry());
    let mut rig = Rig::start(gh, &settings, shipped());
    let link = url("a#L1");
    rig.panel("links", &link);
    assert_eq!(rig.ask("links", &link), unapproved());
    assert_eq!(rig.gh.runs(), 0);

    // It loads once approved, with nothing else changed.
    rig.settings.set_text(&approve_all(&settings)).unwrap();
    assert_eq!(rig.ask("links", &link), lines(1, 1, &["one"]));
}

#[test]
fn an_approved_entry_other_than_the_one_built_in_is_never_run() {
    let extra = |entry: &mut Value| {
        let args = entry["args"].as_array_mut().unwrap();
        args.extend([json!("-F"), json!("body=@/etc/hosts")]);
    };
    let query = |entry: &mut Value| entry["args"][5] = json!("query=query { viewer { login } }");
    let slot = |entry: &mut Value| entry["slots"]["path"]["pattern"] = json!(".*");
    let program = |entry: &mut Value| entry["program"] = json!("/bin/echo");
    let env = |entry: &mut Value| entry["env"] = json!({"GH_CONFIG_DIR": "/elsewhere"});
    let time = |entry: &mut Value| entry["timeout_ms"] = json!(5000);
    let fresh = |entry: &mut Value| entry["ttl_ms"] = json!(0);
    let text = |entry: &mut Value| entry["output"] = json!("text");
    let changes: [Change; 8] = [
        ("an extra argument", &extra),
        ("another query", &query),
        ("a looser slot", &slot),
        ("another program", &program),
        ("another output", &text),
        ("an environment", &env),
        ("another time limit", &time),
        ("another time to live", &fresh),
    ];
    for (what, change) in changes {
        let gh = Gh::new();
        let mut entry = gh.entry();
        change(&mut entry);
        let mut rig = Rig::start(gh, &approve_all(&settings_of(&entry)), shipped());
        let link = url("a#L1");
        rig.panel("links", &link);
        assert_eq!(rig.ask("links", &link), unapproved(), "{what}");
        assert_eq!(rig.gh.runs(), 0, "{what}");
    }
}

#[test]
fn an_entry_edited_since_its_approval_is_never_run() {
    let gh = Gh::new();
    let mut entry = gh.entry();
    let approved: Value = serde_json::from_str(&approve_all(&settings_of(&entry))).unwrap();
    entry["timeout_ms"] = json!(7000);
    let edited = json!({"version": 1, "cli": [entry], "approvals": approved["approvals"]});
    let mut rig = Rig::start(gh, &edited.to_string(), shipped());
    let link = url("a#L1");
    rig.panel("links", &link);
    assert_eq!(rig.ask("links", &link), unapproved());
    assert_eq!(rig.gh.runs(), 0);
}

#[test]
fn a_link_no_panel_holds_runs_nothing() {
    let mut rig = Rig::approved();
    let held = url("a#L1");
    rig.panel("links", &format!("{held}\n\n`{}`\n", url("coded#L1")));
    for other in [url("secret#L1"), url("coded#L1"), url("a#L1-L2")] {
        assert_eq!(
            rig.ask("links", &other),
            Err((
                ErrorCode::InvalidRequest,
                "the panel links doesn't hold that link".to_owned()
            )),
            "{other}"
        );
    }
    assert_eq!(rig.gh.runs(), 0);
}

#[test]
fn an_approval_withdrawn_stops_the_calls_and_their_answers() {
    let mut rig = Rig::approved();
    let (one, two) = (url("a#L1"), url("b#L1"));
    rig.panel("links", &format!("{one}\n\n{two}\n"));
    let entry = rig.gh.entry();

    fs::write(rig.gh.file("gate"), "").unwrap();
    let request = rig.send("links", &one);
    let deadline = Instant::now() + ANSWER_WAIT;
    while rig.gh.runs() == 0 {
        assert!(Instant::now() < deadline, "gh never ran");
        thread::sleep(Duration::from_millis(10));
    }
    rig.settings.set_text(&settings_of(&entry)).unwrap();
    fs::remove_file(rig.gh.file("gate")).unwrap();
    assert_eq!(rig.answer(request), unapproved());

    assert_eq!(rig.ask("links", &two), unapproved());
    assert_eq!(rig.gh.runs(), 1);
}

#[test]
fn a_plugin_that_doesnt_declare_the_source_leaves_a_link() {
    let gh = Gh::new();
    let settings = approve_all(&settings_of(&gh.entry()));
    let mut manifest: Value = serde_json::from_str(&plugin_file("plugin.json")).unwrap();
    let declared = manifest["capabilities"]["cli"].as_array_mut().unwrap();
    declared.retain(|label| label != "github-file");
    let mut rig = Rig::start(gh, &settings, Some(manifest.to_string()));
    let link = url("a#L1");
    rig.panel("links", &link);
    assert_eq!(
        rig.ask("links", &link),
        problem("no_source", "This commit isn't in this project.")
    );
    assert_eq!(rig.gh.runs(), 0);
}

#[test]
fn a_panel_saved_or_closed_while_gh_runs_is_answered_for_what_it_holds_then() {
    let mut rig = Rig::approved();
    let (kept, lost, closed) = (url("kept#L1"), url("lost#L1"), url("closed#L1"));
    rig.panel("links", &format!("{kept}\n\n{lost}\n\n{closed}\n"));
    let not_held = Err((
        ErrorCode::InvalidRequest,
        "the panel links doesn't hold that link".to_owned(),
    ));

    let across = rig.ask_across(&kept, |rig| {
        rig.save(
            "links",
            &format!("Saved.\n\n{kept}\n\n{lost}\n\n{closed}\n"),
        );
    });
    assert_eq!(across, lines(1, 1, &["one"]));
    let across = rig.ask_across(&lost, |rig| {
        rig.save("links", &format!("{kept}\n\n{closed}\n"));
    });
    assert_eq!(across, not_held);
    let across = rig.ask_across(&closed, |rig| {
        let (view, _) = rig.server.get("links").unwrap();
        rig.request += 1;
        rig.client.send(&ClientMessage::ClosePanel(ClosePanel {
            request: RequestId(rig.request),
            space: rig.server.space.0.clone(),
            panel: "links".to_owned(),
            revision: view.revision,
        }));
        rig.server.wait_state("links", PanelState::Removed);
    });
    assert!(across.is_err(), "{across:?}");
}

#[test]
fn without_the_plugin_a_link_stays_a_link() {
    let gh = Gh::new();
    let settings = approve_all(&settings_of(&gh.entry()));
    let mut rig = Rig::start(gh, &settings, None);
    let link = url("a#L1");
    rig.panel("links", &link);
    assert_eq!(
        rig.ask("links", &link),
        problem("no_source", "This commit isn't in this project.")
    );
    assert_eq!(rig.gh.runs(), 0);
}

#[test]
fn what_github_answers_is_said() {
    let mut rig = Rig::approved();
    let failed = "GitHub didn't give this file. It may not exist, this login may not see it, or GitHub is out of reach.";
    let tree = replied(json!({}));
    let binary = replied(json!(
        {"text": null, "byteSize": 3, "isBinary": true, "isTruncated": false}
    ));
    let cut = blob("one\ntwo\nhalf a li", true);
    let cases = [
        (
            "none#L1",
            commit(Value::Null),
            0,
            problem("no_object", "GitHub has no such commit or file there."),
        ),
        (
            "dir#L1",
            tree,
            0,
            problem("not_text", "This isn't a text file."),
        ),
        (
            "bin#L1",
            binary,
            0,
            problem("not_text", "This isn't a text file."),
        ),
        ("cut#L1-L2", cut.clone(), 0, lines(1, 2, &["one", "two"])),
        (
            "past-cut#L2-L3",
            cut,
            0,
            problem("truncated", "GitHub gives only the start of this file."),
        ),
        (
            "short#L9",
            blob("one\n", false),
            0,
            problem("past_end", "The file has only 1 line."),
        ),
        (
            "out#L1",
            String::new(),
            4,
            problem("signed_out", "gh isn't signed in on this host."),
        ),
        (
            "broken#L1",
            String::new(),
            1,
            problem("github_failed", failed),
        ),
    ];
    let source: String = cases
        .iter()
        .map(|(tail, ..)| format!("{}\n\n", url(tail)))
        .collect();
    rig.panel("links", &source);
    for (tail, answer, status, said) in cases {
        rig.gh.answers(&answer, status);
        assert_eq!(rig.ask("links", &url(tail)), said, "{tail}");
    }

    // The failure is backing off.
    assert_eq!(
        rig.ask("links", &url("broken#L1")),
        problem("rate_limited", "Asking again later.")
    );
}

#[test]
fn a_broken_reply_is_never_cached() {
    let failed = "GitHub didn't give this file. It may not exist, this login may not see it, or GitHub is out of reach.";
    let whole = json!({"text": "one\n", "byteSize": 4, "isBinary": false, "isTruncated": false});
    let mut short = whole.clone();
    short["byteSize"] = json!(80);
    let mut unsaid = whole.clone();
    unsaid.as_object_mut().unwrap().remove("isTruncated");
    let mut textless = whole.clone();
    textless["text"] = Value::Null;
    let mut longer = whole.clone();
    longer["isTruncated"] = json!(true);
    longer["byteSize"] = json!(3);
    let mut over = longer.clone();
    over["text"] = json!("a".repeat(512_001));
    over["byteSize"] = json!(600_000);
    let replies = [
        "{}".to_owned(),
        replied(longer),
        replied(over),
        json!({"data": {"repository": null}}).to_string(),
        replied(short),
        replied(unsaid),
        replied(textless),
    ];
    let mut rig = Rig::approved();
    let source: String = (0..replies.len())
        .map(|at| format!("{}\n\n", url(&format!("{at}#L1"))))
        .collect();
    rig.panel("links", &source);
    for (at, reply) in replies.iter().enumerate() {
        let link = url(&format!("{at}#L1"));
        rig.gh.answers(reply, 0);
        assert_eq!(
            rig.ask("links", &link),
            problem("github_failed", failed),
            "{reply}"
        );
        // A cached reply would be answered again; a failure backs off.
        assert_eq!(
            rig.ask("links", &link),
            problem("rate_limited", "Asking again later."),
            "{reply}"
        );
    }
    assert_eq!(rig.gh.runs(), replies.len());
}

#[test]
fn a_call_held_to_one_definition_runs_no_other() {
    let gh = Gh::new();
    let settings = FixedSettings::loaded(&approve_all(&settings_of(&gh.entry())));
    let broker = SourceBroker::new(SourceParts {
        settings: Arc::new(settings),
        runner: Arc::new(CliRunner::new(None)),
        mcp_runner: Arc::new(NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(SystemWallClock),
    });
    let call = CliCall {
        checkout: None,
        space: Some(SpaceId(gh.dir.path().display().to_string())),
        label: "github-file".to_owned(),
        args: Some(
            json!({
                "owner": "owner=o",
                "name": "name=r",
                "oid": format!("oid={ELSEWHERE}"),
                "path": "path=a",
            })
            .to_string(),
        ),
        budget_ms: 10_000,
    };
    let refused = broker.run_pinned(call.clone(), &"0".repeat(64), snippet_reply_whole);
    assert_eq!(refused.result.unwrap_err().code, CliErrorCode::NotApproved);
    assert_eq!(gh.runs(), 0);
    gh.answers("{}", 0);
    assert!(broker.run(call.clone()).result.is_ok());
    assert_eq!(gh.runs(), 1);

    // A loader's cached reply, which nothing checked, is not the daemon's.
    let approved = approve_all(&settings_of(&gh.entry()));
    let hash = snippet_entry(&parse_host_settings(&approved).unwrap()).unwrap();
    let checked = broker.run_pinned(call, &hash, snippet_reply_whole);
    assert_eq!(checked.result.unwrap_err().code, CliErrorCode::SourceFailed);
    assert_eq!(gh.runs(), 2);
}
