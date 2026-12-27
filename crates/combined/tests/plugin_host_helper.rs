#![cfg(feature = "test-support")]
//! The adapter that runs the plugin helper, against stand-in scripts in scratch directories.
//! No installed `combine` is ever run.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, HostId, KeptSources, PluginHelperAction, PluginHelperReply,
    PluginHelperRequest, PluginHome, PluginManagement, PluginOp, PluginOutcome, PluginPreview,
    PluginRefusalCode, PluginReview, PluginTarget, RequestId, PROTOCOL_VERSION,
};
use combined::adapters::plugin_host::HelperPluginHost;
use combined::ports::{PluginHost, PluginHostError};
use combined::testing::{
    wait_until, write_executable, PanelServer, PanelServerConfig, ShortTempDir, WireClient,
    ANSWER_WAIT,
};

/// Long enough that no stand-in here is killed by it unless it means to hang.
const PATIENT: Duration = ANSWER_WAIT;
/// The limit of a test that waits for it to pass: a shell that answers at once has this long.
const SHORT: Duration = Duration::from_secs(5);

struct Rig {
    dir: ShortTempDir,
    commits: Arc<AtomicUsize>,
}

impl Rig {
    fn new() -> Rig {
        Rig {
            dir: ShortTempDir::new(),
            commits: Arc::default(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// A stand-in helper whose `$here` is the scratch directory.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.path(name);
        write_executable(&path, &format!("#!/bin/sh\nhere=${{0%/*}}\n{body}\n"));
        path
    }

    fn host(&self, program: PathBuf, limit: Duration) -> Arc<HelperPluginHost> {
        let commits = Arc::clone(&self.commits);
        Arc::new(HelperPluginHost::new(
            program,
            self.path("daemon.json"),
            Some(self.path("home")),
            limit,
            Box::new(move || {
                commits.fetch_add(1, Ordering::SeqCst);
            }),
        ))
    }

    fn lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.path(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn request(action: PluginHelperAction) -> PluginHelperRequest {
    PluginHelperRequest {
        version: PROTOCOL_VERSION,
        action,
    }
}

fn list() -> PluginHelperRequest {
    request(PluginHelperAction::List {})
}

fn uninstall() -> PluginPreview {
    PluginPreview::Uninstall {
        target: PluginTarget {
            name: "github".into(),
            scope: PluginHome::Host {},
        },
    }
}

fn commit() -> PluginHelperRequest {
    request(PluginHelperAction::Commit {
        of: uninstall(),
        digest: "digest-1".into(),
    })
}

fn listed() -> PluginOutcome {
    PluginOutcome::Listed {
        installed: Vec::new(),
        starters: Vec::new(),
        starters_missing: false,
        settings_unusable: false,
    }
}

fn helper_reply(outcome: PluginOutcome, digest: Option<&str>) -> String {
    serde_json::to_string(&PluginHelperReply {
        version: PROTOCOL_VERSION,
        outcome,
        digest: digest.map(str::to_string),
        copy: None,
    })
    .unwrap()
}

fn alive(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Both of a hanging stand-in's processes are gone, its own and the one it started.
fn assert_killed(rig: &Rig) {
    let pids = rig.lines("pids");
    assert_eq!(pids.len(), 2, "{pids:?}");
    // The grandchild is reaped by init, a moment after it is killed.
    assert!(
        wait_until(ANSWER_WAIT, || pids.iter().all(|pid| !alive(pid))),
        "a helper process survived: {pids:?}"
    );
}

/// Records its own pid and its child's, then never replies.
const HANG: &str = r#"sleep 600 &
printf '%s\n%s\n' "$$" "$!" > "$here/pids.new"
mv "$here/pids.new" "$here/pids"
wait"#;

#[test]
fn the_helper_gets_one_request_and_a_bare_environment() {
    let rig = Rig::new();
    fs::write(rig.path("reply"), helper_reply(listed(), None)).unwrap();
    let program = rig.script(
        "combine",
        r#"printf '%s\n' "$@" > "$here/args"
/usr/bin/env > "$here/env"
pwd > "$here/cwd"
cat > "$here/request"
echo 'not part of the reply' >&2
cat "$here/reply""#,
    );
    let host = rig.host(program, PATIENT);
    assert_eq!(host.call(list()).unwrap().outcome, listed());

    let config = rig.path("daemon.json");
    assert_eq!(
        rig.lines("args"),
        ["plugin", "helper", "--config", config.to_str().unwrap()]
    );
    assert_eq!(
        serde_json::from_str::<PluginHelperRequest>(&rig.lines("request").join("\n")).unwrap(),
        list()
    );
    assert_eq!(rig.lines("cwd"), ["/"]);
    let mut env: Vec<String> = rig
        .lines("env")
        .into_iter()
        // The shell adds these itself.
        .filter(|line| {
            !["PWD=", "SHLVL=", "_=", "OLDPWD="]
                .iter()
                .any(|own| line.starts_with(own))
        })
        .collect();
    env.sort();
    assert_eq!(
        env,
        [
            format!("HOME={}", rig.path("home").display()),
            "LANG=en_US.UTF-8".to_string(),
            "PATH=/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
        ]
    );
    assert_eq!(rig.commits.load(Ordering::SeqCst), 0);
}

#[test]
fn a_reply_is_taken_only_whole_and_with_status_zero() {
    let rig = Rig::new();
    fs::write(rig.path("reply"), helper_reply(listed(), None)).unwrap();
    for (body, error) in [
        (r#"cat "$here/reply"; exit 1"#, PluginHostError::NoAnswer),
        ("exit 0", PluginHostError::NoAnswer),
        ("exit 1", PluginHostError::NoAnswer),
        ("kill -KILL $$", PluginHostError::NoAnswer),
        ("echo not-json", PluginHostError::NoAnswer),
        (
            r#"cat "$here/reply" "$here/reply""#,
            PluginHostError::NoAnswer,
        ),
        // Whitespace past the reply cap, which would otherwise parse.
        (
            r#"cat "$here/reply"; head -c 524288 /dev/zero | tr '\0' ' '"#,
            PluginHostError::NoAnswer,
        ),
        ("exit 2", PluginHostError::NoReply),
    ] {
        let host = rig.host(rig.script("combine", body), PATIENT);
        assert_eq!(host.call(commit()).unwrap_err(), error, "{body}");
    }
    assert_eq!(
        rig.commits.load(Ordering::SeqCst),
        8,
        "both files are read again after every commit"
    );
}

fn outcome(server: &PanelServer, client: &mut WireClient, op: PluginOp) -> PluginOutcome {
    client.send(&ClientMessage::PluginManagement(PluginManagement {
        request: RequestId(1),
        host_id: HostId("host-a".into()),
        op,
    }));
    match client.recv() {
        DaemonMessage::PluginManagementResult(result) => result.result,
        other => panic!(
            "expected a plugin result from {}, got {other:?}",
            server.socket.display()
        ),
    }
}

fn serving(host: Arc<HelperPluginHost>) -> (PanelServer, WireClient) {
    let server = PanelServer::start(PanelServerConfig {
        plugin_host: Some(host),
        ..PanelServerConfig::default()
    });
    let client = WireClient::open(&server.socket).0;
    (server, client)
}

fn refusal(code: PluginRefusalCode) -> PluginOutcome {
    PluginOutcome::Refused {
        code,
        message: None,
    }
}

#[test]
fn a_mismatched_helper_is_refused() {
    let rig = Rig::new();
    let other_version = format!(
        r#"printf '{{"version":{},"something":"new"}}'"#,
        PROTOCOL_VERSION + 1
    );
    for (program, error) in [
        (rig.path("absent"), PluginHostError::Mismatch),
        (
            rig.script("older", "echo 'usage: combine' >&2; exit 2"),
            PluginHostError::NoReply,
        ),
        (
            rig.script("newer", &other_version),
            PluginHostError::Mismatch,
        ),
    ] {
        let host = rig.host(program.clone(), PATIENT);
        assert_eq!(host.call(list()).unwrap_err(), error, "{program:?}");
        let (server, mut client) = serving(host);
        let update = refusal(PluginRefusalCode::UpdateCombine);
        assert_eq!(outcome(&server, &mut client, PluginOp::List {}), update);
        assert_eq!(
            outcome(&server, &mut client, PluginOp::Preview { of: uninstall() }),
            update
        );
    }
}

#[test]
fn a_silent_commit_is_unknown() {
    let rig = Rig::new();
    let review = PluginOutcome::Review {
        offer: None,
        review: Box::new(PluginReview::Uninstall {
            target: PluginTarget {
                name: "github".into(),
                scope: PluginHome::Host {},
            },
            release: "2.2.1".into(),
            kept_sources: KeptSources::CopyUnusable {},
            falls_back: None,
            dependents: Vec::new(),
            refreshes: Vec::new(),
            unchecked: Vec::new(),
        }),
        updated_panels: None,
    };
    fs::write(rig.path("reply"), helper_reply(review, Some("digest-1"))).unwrap();
    let program = rig.script(
        "combine",
        &format!(
            r#"case "$(cat)" in
*'"commit"'*) echo commit >> "$here/commits"; {HANG} ;;
*) cat "$here/reply" ;;
esac"#
        ),
    );
    let (server, mut client) = serving(rig.host(program, SHORT));
    let offer = match outcome(&server, &mut client, PluginOp::Preview { of: uninstall() }) {
        PluginOutcome::Review {
            offer: Some(offer), ..
        } => offer,
        other => panic!("expected an offer, got {other:?}"),
    };
    assert_eq!(
        outcome(&server, &mut client, PluginOp::Confirm { offer }),
        PluginOutcome::Unknown {}
    );
    assert_killed(&rig);
    assert_eq!(rig.commits.load(Ordering::SeqCst), 1);
    assert_eq!(
        server.audit.lines(),
        ["plugin uninstall name=github release=2.2.1 scope=host outcome=unknown origin=user"]
    );
    assert_eq!(
        outcome(&server, &mut client, PluginOp::Confirm { offer }),
        refusal(PluginRefusalCode::Expired)
    );
    assert_eq!(rig.lines("commits"), ["commit"], "it was not sent again");
}

#[test]
fn shutdown_kills_a_running_helper() {
    let rig = Rig::new();
    let host = rig.host(rig.script("combine", HANG), PATIENT);
    let (answered, answer) = mpsc::channel();
    let calling = Arc::clone(&host);
    thread::spawn(move || answered.send(calling.call(commit()).map(|_| ())));
    assert!(wait_until(ANSWER_WAIT, || Path::exists(&rig.path("pids"))));
    host.shutdown();
    assert_eq!(
        answer.recv_timeout(ANSWER_WAIT).unwrap(),
        Err(PluginHostError::NoAnswer)
    );
    assert_killed(&rig);
    assert_eq!(host.call(list()).unwrap_err(), PluginHostError::Unavailable);
}
