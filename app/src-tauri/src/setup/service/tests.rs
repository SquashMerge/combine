//! The setup with a made-up archive, whose `combine` is a script that answers from the scratch home.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Instant, SystemTime};

use combined::testing::{wait_until, ShortTempDir};
use serde_json::{json, Value};

use super::StepState::{Done, Failed, MayStillRun, NotStarted};
use super::*;

const NAME: &str = "combined-9.9.9-test-target";
const ID: &str = "0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c";
const OWN_MARKER: &str = r#"{"version":"9.9.9","target":"test-target"}"#;
const LIMIT: Duration = Duration::from_secs(30);

/// Notes its arguments and its environment, and then says what `plan` or does what `run` in its home
/// holds.
const COMBINE: &str = r#"#!/bin/sh
echo "$*" >> "$HOME/calls"
env > "$HOME/env"
case "$2" in
plan) cat "$HOME/plan" ;;
run) RELEASE="${0%/*}"; . "$HOME/run" ;;
esac
"#;
/// Has a run wait until the test wants it to go on.
const HOLD: &str = "echo > \"$HOME/began\"
while [ ! -e \"$HOME/go\" ]; do sleep 0.05; done
";
/// The end of a run, as the helper leaves it.
const DELETE: &str = "rm -r \"$RELEASE\"; rmdir \"${RELEASE%/*}\"\n";

/// The hosts, as far as the setup sees them.
#[derive(Default)]
struct Hosts {
    /// This Mac's own host is connected.
    local: AtomicBool,
    /// A host with this ID is connected.
    connected: Mutex<Option<String>>,
    refuses: Mutex<Option<String>>,
    added: Mutex<Vec<Host>>,
}

struct Mac(Arc<Hosts>);

impl ThisMac for Mac {
    fn is_connected(&self, id: Option<&str>) -> bool {
        self.0.local.load(Ordering::SeqCst)
            || id.is_some() && self.0.connected.lock().unwrap().as_deref() == id
    }

    fn may_add(&self) -> Result<(), String> {
        self.0.refuses.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    fn add(&self, host: &Host) -> Result<Joined, String> {
        self.may_add()?;
        self.0.added.lock().unwrap().push(host.clone());
        Ok(Joined {
            name: "Studio".to_owned(),
            already: false,
        })
    }
}

/// What was published. While `stalled` is held, publishing waits.
#[derive(Default)]
struct Seen {
    states: Mutex<Vec<SetupState>>,
    stalled: Mutex<()>,
}

struct Sink(Arc<Seen>);

impl SetupSink for Sink {
    fn publish(&self, state: &SetupState) {
        drop(self.0.stalled.lock().unwrap());
        self.0.states.lock().unwrap().push(state.clone());
    }
}

struct Fixture {
    dir: ShortTempDir,
    hosts: Arc<Hosts>,
    seen: Arc<Seen>,
    service: SetupService,
    connected: Sender<()>,
}

fn places(dir: &Path) -> Places {
    Places {
        archive: Some(Archive {
            path: dir.join(format!("{NAME}.tar.gz")),
            version: "9.9.9".to_owned(),
            target: "test-target".to_owned(),
        }),
        cache: dir.join("cache/setup"),
        data: dir.join("data"),
        tar: "/usr/bin/tar".into(),
        env: vec![
            ("HOME".into(), dir.join("home").into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ],
    }
}

#[track_caller]
fn wait(what: &str, done: impl FnMut() -> bool) {
    assert!(wait_until(LIMIT, done), "waited in vain: {what}");
}

fn plan(kind: &str, steps: &[&str]) -> Value {
    let mut plan = json!({
        "type": "plan", "id": "p1", "plan": kind, "version": "9.9.9", "target": "test-target",
        "steps": steps, "found": [],
    });
    if kind == "connect" {
        plan["host"] = json!({"socket": "/nowhere/combined.sock", "id": ID});
        plan["combine"] = json!("/nowhere/combine");
    }
    plan
}

fn set_up() -> Value {
    let mut plan = plan(
        "set_up",
        &["programs", "herdr_core", "service_file", "start", "host"],
    );
    plan["herdr_core"] = json!("bundled");
    plan
}

/// The lines of a run that works, as a script.
fn whole_run() -> String {
    let ready = json!({
        "type": "ready", "host": {"socket": "/nowhere/combined.sock", "id": ID},
        "combine": "/nowhere/combine", "found": [],
    });
    [
        json!({"type": "step", "step": "programs", "state": "running"}),
        json!({"type": "output", "step": "programs", "line": "copied"}),
        json!({"type": "step", "step": "programs", "state": "done"}),
        ready,
    ]
    .map(|line| format!("echo '{line}'\n"))
    .concat()
}

/// Makes the archive of the folder [`NAME`] in `dir`.
fn pack(dir: &Path) {
    let packed = Command::new("/usr/bin/tar")
        .arg("-czf")
        .arg(dir.join(format!("{NAME}.tar.gz")))
        .arg("-C")
        .arg(dir)
        .arg(NAME)
        .status()
        .unwrap();
    assert!(packed.success());
}

/// A scratch place with the archive, and what its `combine` finds.
fn place(plan: &Value) -> ShortTempDir {
    let dir = ShortTempDir::new();
    let at = |name: &str| dir.path().join(name);
    for name in ["home", "data", NAME] {
        fs::create_dir(at(name)).unwrap();
    }
    let combine = at(NAME).join("combine");
    fs::write(&combine, COMBINE).unwrap();
    fs::set_permissions(&combine, fs::Permissions::from_mode(0o755)).unwrap();
    pack(dir.path());
    fs::remove_dir_all(at(NAME)).unwrap();
    fs::write(at("home/plan"), plan.to_string()).unwrap();
    fs::write(at("home/run"), whole_run() + DELETE).unwrap();
    fs::write(at("data").join(MARKER), OWN_MARKER).unwrap();
    dir
}

impl Fixture {
    fn new(plan: &Value) -> Fixture {
        Fixture::at(place(plan), |_| {})
    }

    fn at(dir: ShortTempDir, change: impl FnOnce(&mut Places)) -> Fixture {
        let mut places = places(dir.path());
        change(&mut places);
        let hosts = Arc::new(Hosts::default());
        let seen = Arc::new(Seen::default());
        let (connected, connections) = mpsc::channel();
        let service = SetupService::start(
            places,
            Box::new(Mac(Arc::clone(&hosts))),
            Box::new(Sink(Arc::clone(&seen))),
            connections,
        );
        Fixture {
            dir,
            hosts,
            seen,
            service,
            connected,
        }
    }

    /// The state once nothing is going on any more.
    fn ended(&self) -> Now {
        let busy = |now: &Now| matches!(now, Now::Looking | Now::Running { .. });
        wait("the end", || !busy(&self.service.state().now));
        self.service.state().now
    }

    fn look(&self) -> Now {
        self.service.look().unwrap();
        self.ended()
    }

    fn run(&self) -> Now {
        self.service.run("p1").unwrap();
        self.ended()
    }

    /// Starts a run that works, and holds it at its beginning.
    fn held_run(&self) {
        self.write("run", &(HOLD.to_owned() + &whole_run() + DELETE));
        self.service.run("p1").unwrap();
        let began = self.dir.path().join("home/began");
        wait("the run begins", || began.exists());
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.dir.path().join("home").join(name), text).unwrap();
    }

    /// The states that were published, once the newest was.
    fn published(&self) -> Vec<SetupState> {
        let newest = self.service.state();
        let states = || self.seen.states.lock().unwrap();
        wait("the newest state", || states().last() == Some(&newest));
        states().clone()
    }

    /// The steps and the output of the run that goes on, once `line` was said.
    fn progress(&self, line: &str) -> (Vec<Progress>, Vec<String>) {
        let mut said = None;
        wait("the line", || {
            if let Now::Running { steps, output, .. } = self.service.state().now {
                said = (output.last().is_some_and(|l| l == line)).then_some((steps, output));
            }
            said.is_some()
        });
        said.unwrap()
    }

    fn lock(&self) -> PathBuf {
        self.dir.path().join("home").join(LOCK)
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.dir.path().join("home/calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    fn unpacked(&self) -> Vec<PathBuf> {
        unpacked(self.dir.path())
    }

    fn marker(&self) -> bool {
        self.dir.path().join("data").join(MARKER).exists()
    }

    fn added(&self) -> Vec<Host> {
        self.hosts.added.lock().unwrap().clone()
    }
}

fn unpacked(dir: &Path) -> Vec<PathBuf> {
    let cache = fs::read_dir(dir.join("cache/setup"));
    let folders = cache.into_iter().flatten();
    folders.map(|entry| entry.unwrap().path()).collect()
}

fn host() -> Host {
    Host {
        socket: "/nowhere/combined.sock".to_owned(),
        id: ID.to_owned(),
    }
}

fn added(found: Vec<Finding>) -> Now {
    Now::Added {
        name: "Studio".to_owned(),
        already: false,
        combine: Some("/nowhere/combine".into()),
        found,
    }
}

#[track_caller]
fn planned(now: &Now) -> (Kind, bool, Vec<&str>) {
    let Now::Planned { plan, changed } = now else {
        panic!("no plan: {now:?}");
    };
    let codes = plan.found.iter().map(|found| found.code.as_str());
    (plan.plan, *changed, codes.collect())
}

#[test]
fn a_plan_is_run_and_this_mac_added() {
    let f = Fixture::new(&set_up());
    assert_eq!(f.service.state().now, Now::Idle);
    assert_eq!(planned(&f.look()), (Kind::SetUp, false, vec![]));
    let folders = f.unpacked();
    assert_eq!(folders.len(), 1);
    let mode = fs::metadata(&folders[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // The helper gets the given environment and nothing of the app's (the shell adds its own).
    let env = fs::read_to_string(f.dir.path().join("home/env")).unwrap();
    for line in env.lines() {
        let name = line.split('=').next().unwrap();
        assert!(
            ["HOME", "PATH", "PWD", "OLDPWD", "SHLVL", "_"].contains(&name),
            "{line}"
        );
    }

    assert!(f.service.run("another").is_err());
    assert_eq!(f.run(), added(vec![]));
    assert_eq!(f.calls(), ["setup plan", "setup run p1 --delete-archive"]);
    assert_eq!(f.added(), [host()]);
    assert_eq!(f.unpacked(), Vec::<PathBuf>::new());
    assert!(f.marker(), "this Mac isn't connected yet");
    assert!(f.service.run("p1").is_err(), "a plan is run once");

    let revisions: Vec<u32> = f.published().iter().map(|state| state.revision).collect();
    assert!(revisions.is_sorted_by(|a, b| a < b), "{revisions:?}");
}

#[test]
fn a_run_shows_its_steps_and_the_end_of_the_output() {
    let f = Fixture::new(&set_up());
    f.look();
    let long = "x".repeat(OUTPUT_CHARS + 1);
    let line = |line: String| {
        let line = json!({"type": "output", "step": "programs", "line": line});
        format!("echo '{line}'\n")
    };
    let step = |state: &str| {
        let step = json!({"type": "step", "step": "programs", "state": state});
        format!("echo '{step}'\n")
    };
    let lines: String = (0..50).map(|n| line(format!("{n} {long}"))).collect();
    let run = step("running") + &lines + &step("done") + &line("copied".into());
    f.write("run", &(run + HOLD + &whole_run() + DELETE));
    f.service.run("p1").unwrap();
    let (steps, output) = f.progress("copied");
    let done = Progress {
        step: Step::Programs,
        state: StepState::Done,
    };
    assert_eq!(steps, [done]);
    assert_eq!(output.len(), OUTPUT_LINES);
    assert!(output.iter().all(|line| line.len() <= OUTPUT_CHARS));
    assert!(output[0].starts_with("31 "));
    f.write("go", "");
    assert_eq!(f.ended(), added(vec![]));
}

#[test]
fn connects_only() {
    let f = Fixture::new(&plan("connect", &["host"]));
    assert_eq!(planned(&f.look()), (Kind::Connect, false, vec![]));
    assert_eq!(f.run(), added(vec![]));
    // Looked at twice, and nothing was installed or started.
    assert_eq!(f.calls(), ["setup plan", "setup plan"]);
    assert_eq!(f.added(), [host()]);
    assert_eq!(f.unpacked(), Vec::<PathBuf>::new());

    // The daemon went away after the plan: nothing is added.
    let f = Fixture::new(&plan("connect", &["host"]));
    f.look();
    let mut other = set_up();
    other["id"] = json!("p2");
    f.write("plan", &other.to_string());
    assert_eq!(planned(&f.run()), (Kind::SetUp, true, vec![]));
    assert_eq!(f.added(), []);
}

#[test]
fn a_run_can_answer_with_another_plan_or_a_failure() {
    let f = Fixture::new(&set_up());
    f.look();
    let other = plan("locked", &[]);
    f.write("run", &format!("echo '{other}'\n"));
    assert_eq!(planned(&f.run()), (Kind::Locked, true, vec![]));
    assert_eq!(f.unpacked().len(), 1, "still the app's");
    assert!(f.service.run("p1").is_err(), "a locked Mac has no run");

    // Looking again unpacks anew and deletes what the last plan came from.
    f.look();
    assert_eq!(f.unpacked().len(), 1);
    let failed = json!({
        "type": "failed", "step": "start", "log": ["no"],
        "found": [{"code": "switched_off", "text": "It is switched off."}],
    });
    f.write("run", &format!("echo '{failed}'\n{DELETE}"));
    let found = vec![Finding::new("switched_off", "It is switched off.")];
    let expected = Now::Failed {
        during: During::Run,
        step: Some(Step::Start),
        steps: outcomes([NotStarted, NotStarted, NotStarted, Failed, NotStarted]),
        found,
        log: vec!["no".to_owned()],
    };
    assert_eq!(f.run(), expected);
    assert_eq!(f.added(), []);
    assert!(f.marker());

    // A helper that ends without a last line.
    f.look();
    f.write("run", "exit 3\n");
    assert!(matches!(f.run(), Now::Failed { step: None, .. }));
}

/// How the steps of [`set_up`] ended.
fn outcomes(states: [StepState; 5]) -> Vec<Progress> {
    let steps = [
        Step::Programs,
        Step::HerdrCore,
        Step::ServiceFile,
        Step::Start,
        Step::Host,
    ];
    let both = steps.into_iter().zip(states);
    both.map(|(step, state)| Progress { step, state }).collect()
}

#[test]
fn a_failed_run_says_what_every_step_came_to() {
    let step = |step: &str, state: &str| {
        let line = json!({"type": "step", "step": step, "state": state});
        format!("echo '{line}'\n")
    };
    let failed = |step: Option<&str>, still_runs: Option<bool>| {
        let mut line = json!({"type": "failed", "step": step, "found": []});
        if let Some(still_runs) = still_runs {
            line["still_runs"] = json!(still_runs);
        }
        format!("echo '{line}'\n")
    };
    let programs = step("programs", "running") + &step("programs", "done");
    let core = step("herdr_core", "running");
    for (run, step, states) in [
        (
            programs.clone() + &core + &failed(Some("herdr_core"), None),
            Some(Step::HerdrCore),
            [Done, Failed, NotStarted, NotStarted, NotStarted],
        ),
        (
            programs.clone() + &core + &failed(Some("herdr_core"), Some(true)),
            Some(Step::HerdrCore),
            [Done, MayStillRun, NotStarted, NotStarted, NotStarted],
        ),
        // It didn't get to the first one.
        (failed(None, None), None, [NotStarted; 5]),
        // The helper is gone, and nobody knows of what it began.
        (
            programs + &core + "exit 9\n",
            None,
            [Done, MayStillRun, NotStarted, NotStarted, NotStarted],
        ),
    ] {
        let f = Fixture::new(&set_up());
        f.look();
        f.write("run", &run);
        let Now::Failed {
            during: During::Run,
            step: at,
            steps,
            ..
        } = f.run()
        else {
            panic!("{run}");
        };
        assert_eq!((at, steps), (step, outcomes(states)), "{run}");
    }
}

#[test]
fn a_look_that_failed_is_no_run_that_stopped() {
    let error = json!({"type": "error", "code": "unclear", "text": "no"});
    let failed_look = || Now::Failed {
        during: During::Look,
        step: None,
        steps: vec![],
        found: vec![Finding::new("unclear", "no")],
        log: vec![],
    };
    let f = Fixture::new(&set_up());
    f.write("plan", &error.to_string());
    assert_eq!(f.look(), failed_look());

    // Nor is the look that a run begins with: the helper's own, and the app's before it connects.
    f.write("plan", &set_up().to_string());
    f.look();
    f.write("run", &format!("echo '{error}'\n"));
    assert_eq!(f.run(), failed_look());
    f.write("plan", &plan("connect", &["host"]).to_string());
    f.look();
    f.write("plan", &error.to_string());
    assert_eq!(f.run(), failed_look());
}

#[test]
fn the_output_is_read_to_its_end() {
    let f = Fixture::new(&set_up());
    f.look();
    // Far more than a pipe holds, before the last line and after it: one line, and many.
    let much = "head -c 3000000 /dev/zero | tr '\\0' x; echo
        yes 'no line of ours' | head -n 20000\n";
    let run = [much, &whole_run(), much, DELETE, "echo > \"$HOME/ended\"\n"].concat();
    f.write("run", &run);
    assert_eq!(f.run(), added(vec![]));
    assert!(f.dir.path().join("home/ended").exists());
    assert_eq!(f.unpacked(), Vec::<PathBuf>::new());
}

#[test]
fn nobody_who_listens_holds_up_the_helper() {
    let f = Fixture::new(&set_up());
    f.look();
    f.published();
    let stalled = f.seen.stalled.lock().unwrap();
    let line = json!({"type": "output", "step": "programs", "line": "x"});
    // Good and bad lines, far more than a pipe holds.
    let much = format!("yes '{line}\nno line of ours' | head -n 20000\n");
    let run = [&whole_run(), &much, DELETE, "echo > \"$HOME/ended\"\n"].concat();
    f.write("run", &run);
    let start = Instant::now();
    assert_eq!(f.run(), added(vec![]));
    assert!(f.dir.path().join("home/ended").exists());
    drop(stalled);
    // Then only the newest comes, and never more than ten states in a second.
    let published = f.published();
    let most = start.elapsed().as_millis() / PUBLISH_EVERY.as_millis() + 3;
    let since = published
        .iter()
        .filter(|state| matches!(state.now, Now::Running { .. } | Now::Added { .. }));
    assert!((1..=most).contains(&(since.count() as u128)));
}

#[test]
fn hosts_json_is_asked_before_the_plan_and_before_the_run() {
    let f = Fixture::new(&set_up());
    let refuse = |why: Option<&str>| *f.hosts.refuses.lock().unwrap() = why.map(str::to_owned);
    refuse(Some("it is invalid"));
    assert_eq!(planned(&f.look()), (Kind::Stop, false, vec!["hosts_file"]));
    assert!(f.service.run("p1").is_err());

    refuse(None);
    f.look();
    refuse(Some("it changed"));
    assert_eq!(planned(&f.run()), (Kind::Stop, true, vec!["hosts_file"]));
    assert!(!f.calls().iter().any(|call| call.starts_with("setup run")));

    // It changes during the run: what was installed stays, and so does the marker.
    refuse(None);
    f.look();
    f.held_run();
    refuse(Some("it changed"));
    f.write("go", "");
    let expected = Now::NotAdded {
        why: "it changed".to_owned(),
        combine: Some("/nowhere/combine".into()),
        found: vec![],
    };
    assert_eq!(f.ended(), expected);
    assert!(f.marker());
}

#[test]
fn a_connected_mac_is_set_up() {
    let f = Fixture::new(&set_up());
    f.hosts.local.store(true, Ordering::SeqCst);
    assert_eq!(f.look(), Now::IsSetUp);
    assert_eq!(f.calls(), Vec::<String>::new());

    // Through SSH it is known only by the ID of the daemon that answered.
    let f = Fixture::new(&plan("connect", &["host"]));
    *f.hosts.connected.lock().unwrap() = Some(ID.to_owned());
    assert_eq!(f.look(), Now::IsSetUp);
    assert_eq!(f.unpacked(), Vec::<PathBuf>::new());
}

#[test]
fn marker_goes_later() {
    // The app quit right after it wrote the host; this one connects to it.
    let f = Fixture::new(&set_up());
    f.connected.send(()).unwrap();
    f.look();
    assert!(f.marker(), "another host connected");
    f.hosts.local.store(true, Ordering::SeqCst);
    f.connected.send(()).unwrap();
    wait("the marker goes", || !f.marker());

    // During a run it stays, whoever connects, and goes at the end.
    let f = Fixture::new(&set_up());
    f.look();
    f.held_run();
    f.hosts.local.store(true, Ordering::SeqCst);
    f.service.0.remove_marker();
    assert!(f.marker());

    // Nor does it go by another app that shares the folders, while the setup's lock is there.
    let hosts = Arc::new(Hosts::default());
    hosts.local.store(true, Ordering::SeqCst);
    let (_connected, connections) = mpsc::channel();
    let other = SetupService::start(
        places(f.dir.path()),
        Box::new(Mac(hosts)),
        Box::new(Sink(Arc::new(Seen::default()))),
        connections,
    );
    fs::create_dir_all(f.lock()).unwrap();
    other.0.remove_marker();
    assert!(f.marker());
    fs::remove_dir(f.lock()).unwrap();
    f.write("go", "");
    assert_eq!(f.ended(), added(vec![]));
    wait("the marker goes", || !f.marker());
}

#[test]
fn only_its_own_marker_goes() {
    let f = Fixture::new(&set_up());
    f.hosts.local.store(true, Ordering::SeqCst);
    let marker = f.dir.path().join("data").join(MARKER);
    let elsewhere = f.dir.path().join("elsewhere");
    fs::write(&elsewhere, OWN_MARKER).unwrap();
    for text in [
        "",
        "{}",
        r#"{"version":"9.9.8","target":"test-target"}"#,
        r#"{"version":"9.9.9","target":"target"}"#,
        // Joined, these are the archive's name.
        r#"{"version":"9.9.9-test","target":"target"}"#,
    ] {
        fs::write(&marker, text).unwrap();
        f.service.0.remove_marker();
        assert!(f.marker(), "{text}");
    }
    fs::remove_file(&marker).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &marker).unwrap();
    f.service.0.remove_marker();
    assert!(f.marker());
    fs::remove_file(&marker).unwrap();
    fs::write(&marker, OWN_MARKER).unwrap();
    f.service.0.remove_marker();
    assert!(!f.marker());
}

#[test]
fn a_helper_behind_a_link_is_not_run() {
    // Once the program is a link in the archive, and once the archive's folder is.
    for folder in [false, true] {
        let dir = place(&set_up());
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("combine"), COMBINE).unwrap();
        fs::set_permissions(real.join("combine"), fs::Permissions::from_mode(0o755)).unwrap();
        let release = dir.path().join(NAME);
        if folder {
            std::os::unix::fs::symlink(&real, &release).unwrap();
        } else {
            fs::create_dir(&release).unwrap();
            std::os::unix::fs::symlink(real.join("combine"), release.join("combine")).unwrap();
        }
        pack(dir.path());
        let f = Fixture::at(dir, |_| {});
        assert!(matches!(f.look(), Now::Failed { step: None, .. }));
        assert_eq!(f.calls(), Vec::<String>::new());
        assert_eq!(f.unpacked(), Vec::<PathBuf>::new());
    }

    // One that became a link after the plan: the archive is unpacked again, for another click.
    let f = Fixture::new(&set_up());
    f.look();
    let combine = f.unpacked()[0].join(NAME).join("combine");
    let real = f.dir.path().join("real");
    fs::rename(&combine, &real).unwrap();
    std::os::unix::fs::symlink(&real, &combine).unwrap();
    assert_eq!(planned(&f.run()), (Kind::SetUp, true, vec![]));
    assert_eq!(f.calls(), ["setup plan", "setup plan"]);
    assert_eq!(f.run(), added(vec![]));
}

#[test]
fn no_archive() {
    let f = Fixture::at(place(&set_up()), |places| places.archive = None);
    assert_eq!(f.service.state().now, Now::Unavailable);
    assert!(f.service.look().is_err());
    assert!(f.service.run("p1").is_err());
    assert_eq!(f.service.state().now, Now::Unavailable);

    // One that is no archive leaves nothing behind.
    let f = Fixture::new(&set_up());
    fs::write(f.dir.path().join(format!("{NAME}.tar.gz")), "no").unwrap();
    assert!(matches!(f.look(), Now::Failed { step: None, .. }));
    assert_eq!(f.unpacked(), Vec::<PathBuf>::new());
}

#[test]
fn a_plan_that_takes_too_long_is_ended() {
    let dir = place(&set_up());
    let places = places(dir.path());
    let archive = places.archive.as_ref().unwrap();
    let unpacked = unpack(archive, &places.cache, &places.tar, &places.env).unwrap();
    fs::remove_file(dir.path().join("home/plan")).unwrap();
    let made = Command::new("/usr/bin/mkfifo")
        .arg(dir.path().join("home/plan"))
        .status();
    assert!(made.unwrap().success());
    let limit = Duration::from_millis(200);
    let late = helper::plan(&unpacked.release, &places.env, limit);
    assert!(late.unwrap_err().contains("in time"));
    // Lets the script's `cat` go.
    fs::write(dir.path().join("home/plan"), "").unwrap();
}

#[test]
fn old_archives_go_unless_a_setup_may_read_them() {
    let dir = place(&set_up());
    let folder = dir.path().join("cache/setup/old");
    let young = dir.path().join("cache/setup/young");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&young).unwrap();
    let then = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    fs::File::open(&folder).unwrap().set_modified(then).unwrap();
    // Before the start, which looks for old ones too.
    fs::create_dir_all(dir.path().join("home").join(LOCK)).unwrap();
    let f = Fixture::at(dir, |_| {});
    f.look();
    assert!(folder.exists());
    fs::remove_dir(f.lock()).unwrap();
    f.look();
    assert!(!folder.exists() && young.exists());

    // A look that is over at once, on a connected Mac, deletes them too.
    fs::create_dir_all(&folder).unwrap();
    fs::File::open(&folder).unwrap().set_modified(then).unwrap();
    f.hosts.local.store(true, Ordering::SeqCst);
    assert_eq!(f.look(), Now::IsSetUp);
    assert!(!folder.exists());
    f.hosts.local.store(false, Ordering::SeqCst);
    f.look();

    // Another app's start deletes them too, also the archive of a plan on show. Its run looks again.
    let shown = f.unpacked().into_iter().find(|path| *path != young);
    let shown = shown.unwrap();
    fs::File::open(&shown).unwrap().set_modified(then).unwrap();
    let (_connected, connections) = mpsc::channel();
    let _other = SetupService::start(
        places(f.dir.path()),
        Box::new(Mac(Arc::new(Hosts::default()))),
        Box::new(Sink(Arc::new(Seen::default()))),
        connections,
    );
    wait("the old archive goes", || !shown.exists());
    assert_eq!(planned(&f.run()), (Kind::SetUp, true, vec![]));
    assert_eq!(f.run(), added(vec![]));
}

#[test]
fn the_archive_of_a_run_that_begins_is_not_old() {
    let f = Fixture::new(&set_up());
    f.look();
    let shown = f.unpacked().remove(0);
    let then = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    fs::File::open(&shown).unwrap().set_modified(then).unwrap();
    // The helper runs, and hasn't taken its lock yet.
    f.held_run();
    f.service.0.delete_old_archives();
    assert!(shown.exists());
    f.write("go", "");
    assert_eq!(f.ended(), added(vec![]));
}

#[test]
fn the_archive_of_a_failed_run_goes_with_the_next_look() {
    let f = Fixture::new(&set_up());
    f.look();
    let failed = f.unpacked();
    f.write("run", "exit 3\n");
    assert!(matches!(f.run(), Now::Failed { .. }));
    assert_eq!(f.unpacked(), failed);
    let left = failed[0].join("left");
    fs::write(&left, "").unwrap();
    f.look();
    assert_eq!(f.unpacked().len(), 1);
    assert!(!left.exists());

    // The run kept its lock: something may still read the archive.
    let failed = f.unpacked();
    assert!(matches!(f.run(), Now::Failed { .. }));
    fs::create_dir_all(f.lock()).unwrap();
    f.look();
    assert!(failed[0].exists());
    assert_eq!(f.unpacked().len(), 2);
}

/// macOS puts the flag on what a flagged archive is unpacked to, if `tar` knows the file.
#[cfg(target_os = "macos")]
#[test]
fn no_flag_on_files() {
    let xattr = |args: &[&str], path: &Path| {
        let mut command = Command::new("/usr/bin/xattr");
        let said = command.args(args).arg(path).output().unwrap();
        assert!(said.status.success());
        String::from_utf8(said.stdout).unwrap()
    };
    let flag = "com.apple.quarantine";
    let f = Fixture::new(&set_up());
    let archive = f.dir.path().join(format!("{NAME}.tar.gz"));
    let value = "0083;00000000;Browser;";
    xattr(&["-w", flag, value], &archive);
    assert!(xattr(&[], &archive).contains(flag));
    f.look();
    let folder = f.unpacked().remove(0);
    for path in [folder.join(NAME), folder.join(NAME).join("combine")] {
        assert!(!xattr(&[], &path).contains(flag), "{}", path.display());
    }
}

const APP_DIR: &str = "COMBINE_TEST_SETUP_DIR";

/// The app of [`quits_during_a_run`], as a process of its own.
#[test]
#[ignore = "started by quits_during_a_run"]
fn the_app_that_quits() {
    let Some(dir) = std::env::var_os(APP_DIR) else {
        return;
    };
    let hosts = Arc::new(Hosts::default());
    let seen = Arc::new(Seen::default());
    let (_connected, connections) = mpsc::channel();
    let service = SetupService::start(
        places(Path::new(&dir)),
        Box::new(Mac(hosts)),
        Box::new(Sink(seen)),
        connections,
    );
    service.look().unwrap();
    wait("the plan", || {
        matches!(service.state().now, Now::Planned { .. })
    });
    service.run("p1").unwrap();
    thread::sleep(LIMIT);
}

#[test]
fn quits_during_a_run() {
    let dir = place(&set_up());
    let home = dir.path().join("home");
    // Like the helper, the script goes on when nobody reads.
    let begin = format!("trap '' PIPE\n{HOLD}");
    let end = format!("{DELETE}echo > \"$HOME/ended\"\n");
    fs::write(home.join("run"), begin + &whole_run() + &end).unwrap();
    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["setup::service::tests::the_app_that_quits", "--exact"])
        .arg("--ignored")
        .env(APP_DIR, dir.path())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    wait("the run begins", || home.join("began").exists());
    // The app's whole process group goes, as when its terminal closes.
    let group = format!("-{}", app.id());
    let killed = Command::new("/bin/kill")
        .args(["-KILL", "--", &group])
        .status();
    assert!(killed.unwrap().success());
    app.wait().unwrap();
    fs::write(home.join("go"), "").unwrap();
    wait("the run ends", || home.join("ended").exists());
    assert_eq!(unpacked(dir.path()), Vec::<PathBuf>::new());
    assert!(dir.path().join("data").join(MARKER).exists());
}
