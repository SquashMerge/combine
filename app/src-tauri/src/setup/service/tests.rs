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
pub(crate) const ID: &str = "0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c";
const OWN_MARKER: &str = r#"{"version":"9.9.9","target":"test-target"}"#;
const LIMIT: Duration = Duration::from_secs(30);

/// Notes its arguments and its environment, and then says what `plan`, `plan--update` or
/// `plan--remove` or does what `run` in its home holds.
const COMBINE: &str = r#"#!/bin/sh
echo "$*" >> "$HOME/calls"
env > "$HOME/env"
case "$2" in
plan) cat "$HOME/plan$3" ;;
run) RELEASE="${0%/*}"; . "$HOME/run" ;;
esac
"#;
/// Has a run wait until the test wants it to go on.
const HOLD: &str = "echo > \"$HOME/began\"
while [ ! -e \"$HOME/go\" ]; do sleep 0.05; done
";
/// The end of a run, as the helper leaves it.
const DELETE: &str = "rm -r \"$RELEASE\"; rmdir \"${RELEASE%/*}\"\n";

/// The hosts, as far as the setup sees them. This Mac is there if it has entries.
#[derive(Default)]
struct Hosts {
    entries: Mutex<Entries>,
    /// Is made when this Mac is taken out.
    taken: Option<PathBuf>,
    /// The app hangs right after that.
    hangs: bool,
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

    fn name(&self, _: &Host) -> Option<String> {
        self.0.entries.lock().unwrap().names.first().cloned()
    }

    fn entries(&self, socket: &str, id: Option<&str>) -> Result<Entries, String> {
        assert_eq!((socket, id), ("/nowhere/combined.sock", Some(ID)));
        self.may_add()?;
        Ok(self.0.entries.lock().unwrap().clone())
    }

    fn take_out(&self, socket: &str, id: Option<&str>, listed: &[String]) -> Result<(), String> {
        if self.entries(socket, id)?.names != listed {
            return Err("others".to_owned());
        }
        self.0.entries.lock().unwrap().names.clear();
        if let Some(taken) = &self.0.taken {
            fs::write(taken, "").unwrap();
        }
        if self.0.hangs {
            thread::sleep(LIMIT);
        }
        Ok(())
    }

    fn connect_again(&self, host: &Host) -> Option<Result<Joined, String>> {
        self.name(host).map(|_| {
            Ok(Joined {
                name: "Studio".to_owned(),
                already: true,
            })
        })
    }

    fn add(&self, host: &Host) -> Result<Joined, String> {
        self.may_add()?;
        self.connect_again(host).unwrap_or_else(|| {
            self.0.added.lock().unwrap().push(host.clone());
            Ok(Joined {
                name: "Studio".to_owned(),
                already: false,
            })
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

pub(crate) fn places(dir: &Path) -> Places {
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
pub(crate) fn place(plan: &Value) -> ShortTempDir {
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
        self.look_for(Look::SetUp)
    }

    fn look_for(&self, look: Look) -> Now {
        self.service.look(look).unwrap();
        self.ended()
    }

    fn entries(&self, names: &[&str]) {
        self.hosts.entries.lock().unwrap().names = names.iter().map(|n| n.to_string()).collect();
    }

    fn task(&self) -> Task {
        self.service.state().task
    }

    /// The ID of the plan that is shown.
    fn id(&self) -> String {
        match self.service.state().now {
            Now::Planned { plan, .. } => plan.id,
            now => panic!("no plan: {now:?}"),
        }
    }

    fn run(&self) -> Now {
        self.service.run(&self.id()).unwrap();
        self.ended()
    }

    /// Starts a run that works, and holds it at its beginning.
    fn held_run(&self) {
        self.write("run", &(HOLD.to_owned() + &whole_run() + DELETE));
        self.service.run(&self.id()).unwrap();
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
    let id = f.id();
    assert_eq!(f.run(), added(vec![]));
    assert_eq!(f.calls(), ["setup plan", "setup run p1 --delete-archive"]);
    assert_eq!(f.added(), [host()]);
    assert_eq!(f.unpacked(), Vec::<PathBuf>::new());
    assert!(f.marker(), "this Mac isn't connected yet");
    assert!(f.service.run(&id).is_err(), "a plan is run once");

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
    f.service.run(&f.id()).unwrap();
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
    assert!(f.service.run(&f.id()).is_err(), "a locked Mac has no run");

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
        entries: vec![],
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
        entries: vec![],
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
    assert!(f.service.run(&f.id()).is_err());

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

/// Only an update does without `hosts.json`: a setup asks it also for a Mac that is a host already.
#[test]
fn a_setup_asks_hosts_json_for_a_known_host_too() {
    let connect = plan("connect", &["host"]);
    let f = Fixture::new(&connect);
    f.write("plan--update", &plan("up_to_date", &[]).to_string());
    f.entries(&["Studio"]);
    let refuse = |why: Option<&str>| *f.hosts.refuses.lock().unwrap() = why.map(str::to_owned);
    for look in [Look::SetUp, Look::ThisMac] {
        refuse(Some("it changed"));
        let now = f.look_for(look);
        assert_eq!(planned(&now), (Kind::Stop, false, vec!["hosts_file"]));
        refuse(None);
        f.look_for(look);
        refuse(Some("it changed"));
        assert_eq!(planned(&f.run()), (Kind::Stop, true, vec!["hosts_file"]));
        refuse(None);
        f.look_for(look);
        assert!(matches!(f.run(), Now::Added { already: true, .. }));
    }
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
    assert!(f.service.look(Look::SetUp).is_err());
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
    let late = helper::plan(&unpacked.release, Task::SetUp, &places.env, limit);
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

fn update() -> Value {
    let mut plan = plan("update", &["replace", "restart", "host"]);
    plan["installed"] = json!("9.9.8");
    plan["host"] = json!({"socket": "/nowhere/combined.sock", "id": ID});
    plan
}

pub(crate) fn removal() -> Value {
    let mut plan = plan("remove", &["host", "remove_service", "remove_programs"]);
    plan["installed"] = json!("9.9.8");
    plan["host"] = json!({"socket": "/nowhere/combined.sock", "id": ID});
    plan["removal"] = json!({
        "socket": "/nowhere/combined.sock", "files": {}, "service_loaded": true,
        "service_file": true, "notes": [],
    });
    plan
}

/// A removal as the helper does it: it waits, and without the word nothing is done.
pub(crate) fn removes() -> String {
    let say = |line: Value| format!("echo '{line}'\n");
    let step = |step: &str, state: &str| say(json!({"type": "step", "step": step, "state": state}));
    let failed = json!({
        "type": "failed", "step": null,
        "found": [{"code": "failed", "text": "No word from the app"}],
    });
    [
        say(json!({"type": "waits"})),
        "echo > \"$HOME/began\"\nread word\n[ \"$word\" = go ] || {\n".to_owned(),
        say(failed),
        DELETE.to_owned(),
        "echo > \"$HOME/ended\"\nexit 1\n}\necho > \"$HOME/gone\"\n".to_owned(),
        step("remove_service", "running"),
        step("remove_service", "done"),
        step("remove_programs", "running"),
        step("remove_programs", "done"),
        say(json!({"type": "removed", "found": [{"code": "left", "text": "a folder"}]})),
        DELETE.to_owned(),
        "echo > \"$HOME/ended\"\n".to_owned(),
    ]
    .concat()
}

/// A connected Mac may have an older Combine, also one of the same protocol.
#[test]
fn asks_when_connected() {
    let f = Fixture::new(&set_up());
    f.write("plan--update", &update().to_string());
    f.hosts.local.store(true, Ordering::SeqCst);
    f.entries(&["Studio"]);
    // It is a host already, so `hosts.json` isn't needed.
    *f.hosts.refuses.lock().unwrap() = Some("it changed".to_owned());
    let now = f.look_for(Look::ThisMac);
    assert_eq!(planned(&now), (Kind::Update, false, vec![]));
    assert!(matches!(&now, Now::Planned { plan, .. } if plan.entries == names(&["Studio"])));
    assert_eq!(f.task(), Task::Update);
    assert_eq!(f.calls(), ["setup plan --update"]);
    let expected = Now::Updated {
        name: "Studio".to_owned(),
        version: "9.9.9".to_owned(),
        found: vec![],
    };
    assert_eq!(f.run(), expected);
    assert_eq!(f.calls()[1], "setup run --update p1 --delete-archive");
    assert_eq!(f.added(), [], "it connects again");

    // Up to date, newer, or something that stops it: nothing can be run.
    for kind in ["up_to_date", "newer", "stop", "locked"] {
        f.write("plan--update", &plan(kind, &[]).to_string());
        let Now::Planned { plan, .. } = f.look_for(Look::ThisMac) else {
            panic!("{kind}");
        };
        assert_eq!(json!(plan.plan), json!(kind));
        assert!(f.service.run(&f.id()).is_err(), "{kind}");
    }

    // One that is known only over SSH, by the ID of the daemon here.
    let f = Fixture::new(&plan("connect", &["host"]));
    f.write("plan--update", &update().to_string());
    *f.hosts.connected.lock().unwrap() = Some(ID.to_owned());
    let now = f.look_for(Look::ThisMac);
    assert_eq!(planned(&now), (Kind::Update, false, vec![]));
}

/// Without a connection the setup's plan counts, unless an update knows better.
#[test]
fn a_setup_or_an_update() {
    let stop = |code: &str| {
        let mut plan = plan("stop", &[]);
        plan["found"] = json!([{"code": code, "text": "no"}]);
        plan
    };
    let kind = |kind: &str| plan(kind, &[]);
    let (setup, up) = (Task::SetUp, Task::Update);
    for (first, second, task, shown) in [
        (set_up(), None, setup, Kind::SetUp),
        (plan("connect", &["host"]), None, setup, Kind::Connect),
        (kind("locked"), None, setup, Kind::Locked),
        (kind("other_protocol"), Some(update()), up, Kind::Update),
        (kind("other_protocol"), Some(kind("newer")), up, Kind::Newer),
        // Why it can't be updated says more than that it is older.
        (
            kind("other_protocol"),
            Some(stop("not_ours")),
            up,
            Kind::Stop,
        ),
        (stop("service_loaded"), Some(update()), up, Kind::Update),
        (
            stop("service_loaded"),
            Some(stop("update_unfinished")),
            up,
            Kind::Stop,
        ),
        (
            stop("service_loaded"),
            Some(stop("not_ours")),
            setup,
            Kind::Stop,
        ),
        (
            kind("silent"),
            Some(kind("up_to_date")),
            setup,
            Kind::Silent,
        ),
        // The update can't even be asked.
        (
            kind("other_protocol"),
            Some(json!("?")),
            setup,
            Kind::OtherProtocol,
        ),
    ] {
        let f = Fixture::new(&first);
        let asked = second.is_some();
        if let Some(second) = &second {
            f.write("plan--update", &second.to_string());
        }
        let Now::Planned { plan, .. } = f.look_for(Look::ThisMac) else {
            panic!("{first} {second:?}");
        };
        assert_eq!((f.task(), plan.plan), (task, shown), "{first} {second:?}");
        assert_eq!(f.calls().len(), 1 + usize::from(asked), "{first}");
    }
    // The page as it is asks only for a setup.
    let f = Fixture::new(&kind("other_protocol"));
    assert_eq!(planned(&f.look()), (Kind::OtherProtocol, false, vec![]));
    assert_eq!(f.calls(), ["setup plan"]);
}

#[test]
fn an_update_of_a_mac_that_is_no_host_adds_it() {
    let f = Fixture::new(&plan("other_protocol", &[]));
    f.write("plan--update", &update().to_string());
    *f.hosts.refuses.lock().unwrap() = Some("it changed".to_owned());
    let now = f.look_for(Look::ThisMac);
    assert_eq!(planned(&now), (Kind::Stop, false, vec!["hosts_file"]));
    *f.hosts.refuses.lock().unwrap() = None;
    let Now::Planned { plan, .. } = f.look_for(Look::ThisMac) else {
        panic!("a plan");
    };
    assert_eq!(plan.entries, names(&[]));
    assert!(matches!(f.run(), Now::Updated { .. }));
    assert_eq!(f.added(), [host()]);

    // A run that fails says what each step came to.
    f.look_for(Look::ThisMac);
    let failed = json!({"type": "failed", "step": "restart", "still_runs": true, "found": []});
    f.write("run", &format!("echo '{failed}'\n{DELETE}"));
    let Now::Failed { steps, .. } = f.run() else {
        panic!("it failed");
    };
    let states: Vec<_> = steps.iter().map(|step| step.state).collect();
    assert_eq!(states, [NotStarted, MayStillRun, NotStarted]);
    assert_eq!(f.task(), Task::Update);

    // It is a host since the plan, so the last step is another one: nothing runs before it is shown.
    f.look_for(Look::ThisMac);
    f.entries(&["Studio"]);
    let now = f.run();
    assert_eq!(planned(&now), (Kind::Update, true, vec![]));
    assert!(matches!(&now, Now::Planned { plan, .. } if plan.entries == names(&["Studio"])));

    // And of a host, that it is one, also without a last word.
    for run in [format!("echo '{failed}'\n{DELETE}"), "exit 9\n".to_owned()] {
        f.look_for(Look::ThisMac);
        f.write("run", &run);
        let now = f.run();
        let Now::Failed { entries, .. } = &now else {
            panic!("it failed: {now:?}");
        };
        assert_eq!(entries, &names(&["Studio"]), "{run}");
    }
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn to_remove(entries: &[&str]) -> Fixture {
    let f = Fixture::new(&set_up());
    f.write("plan--remove", &removal().to_string());
    f.write("run", &removes());
    f.entries(entries);
    f
}

#[test]
fn a_removal_takes_this_mac_out_first() {
    let f = to_remove(&["Studio", "Studio over SSH"]);
    f.hosts.entries.lock().unwrap().unsure = names(&["mini"]);
    f.hosts.local.store(true, Ordering::SeqCst);
    let now = f.look_for(Look::Removal);
    assert_eq!(planned(&now), (Kind::Remove, false, vec!["unsure_host"]));
    let Now::Planned { plan, .. } = now else {
        unreachable!()
    };
    assert_eq!(plan.entries, names(&["Studio", "Studio over SSH"]));
    assert_eq!(plan.installed.as_deref(), Some("9.9.8"));
    assert_eq!(f.task(), Task::Remove);
    let expected = Now::Removed {
        entries: names(&["Studio", "Studio over SSH"]),
        found: vec![Finding::new("left", "a folder")],
    };
    assert_eq!(f.run(), expected);
    let calls = [
        "setup plan --remove",
        "setup run --remove p1 --delete-archive",
    ];
    assert_eq!(f.calls(), calls);
    assert!(f.hosts.entries.lock().unwrap().names.is_empty());
    assert_eq!(f.unpacked(), Vec::<PathBuf>::new());
    // The steps of the run that others saw.
    let steps = f
        .published()
        .into_iter()
        .filter_map(|state| match state.now {
            Now::Running { steps, .. } => steps.first().copied(),
            _ => None,
        });
    assert!(steps.into_iter().all(|first| first.step == Step::Host));

    // It isn't in the list any more, or never was: only the rest is there to do.
    let f = to_remove(&[]);
    let Now::Planned { plan, .. } = f.look_for(Look::Removal) else {
        panic!("a plan");
    };
    assert_eq!(plan.steps, [Step::RemoveService, Step::RemovePrograms]);
    assert!(matches!(f.run(), Now::Removed { entries, .. } if entries.is_empty()));
}

/// The helper's plan can be the same while the hosts that go aren't.
#[test]
fn a_click_is_for_the_hosts_that_were_shown() {
    let f = to_remove(&[]);
    f.hosts.entries.lock().unwrap().unsure = names(&["Studio over SSH"]);
    f.look_for(Look::Removal);
    let first = f.id();
    f.look_for(Look::Removal);
    assert_eq!(f.id(), first, "nothing changed");
    // It has said by now who it is.
    f.hosts.entries.lock().unwrap().unsure.clear();
    f.entries(&["Studio over SSH"]);
    f.look_for(Look::Removal);
    assert_ne!(f.id(), first);
    assert!(f.service.run(&first).is_err());
    assert!(matches!(f.service.state().now, Now::Planned { .. }));
    assert_eq!(f.calls(), ["setup plan --remove"; 3]);
    assert_eq!(f.hosts.entries.lock().unwrap().names.len(), 1);
}

#[test]
fn an_entry_that_was_left_is_named() {
    let mut nothing = removal();
    nothing["plan"] = json!("not_installed");
    nothing["steps"] = json!([]);
    let f = to_remove(&["Studio"]);
    f.write("plan--remove", &nothing.to_string());
    let now = f.look_for(Look::Removal);
    assert_eq!(
        planned(&now),
        (Kind::NotInstalled, false, vec!["still_listed"])
    );
    f.entries(&[]);
    let now = f.look_for(Look::Removal);
    assert_eq!(planned(&now), (Kind::NotInstalled, false, vec![]));
    // The list is another one than the app knows.
    *f.hosts.refuses.lock().unwrap() = Some("it changed".to_owned());
    let Now::Planned { plan, .. } = f.look_for(Look::Removal) else {
        panic!("a plan");
    };
    assert_eq!(plan.plan, Kind::NotInstalled);
    let [found] = &plan.found[..] else {
        panic!("{:?}", plan.found);
    };
    assert_eq!(found.code, "hosts_file");
    assert!(found.text.ends_with("in this app's list: it changed"));
}

/// Then nothing at all is done.
#[test]
fn hosts_file_changed() {
    let f = to_remove(&["Studio"]);
    let refuse = |why: Option<&str>| *f.hosts.refuses.lock().unwrap() = why.map(str::to_owned);
    refuse(Some("it is invalid"));
    let now = f.look_for(Look::Removal);
    assert_eq!(planned(&now), (Kind::Stop, false, vec!["hosts_file"]));
    assert!(f.service.run(&f.id()).is_err());

    let nothing = |why: &str| {
        let Now::Failed {
            during: During::Run,
            step: Some(Step::Host),
            steps,
            found,
            ..
        } = f.run()
        else {
            panic!("{why}");
        };
        let states: Vec<_> = steps.iter().map(|step| step.state).collect();
        assert_eq!(
            (found[0].code.as_str(), &*found[0].text),
            ("hosts_file", why)
        );
        assert!(!f.dir.path().join("home/gone").exists());
        states
    };
    refuse(None);
    f.look_for(Look::Removal);
    refuse(Some("it changed"));
    assert_eq!(nothing("it changed"), [Failed, NotStarted, NotStarted]);
    assert!(!f.hosts.entries.lock().unwrap().names.is_empty());
    // Another entry since the plan, also where there was none.
    refuse(None);
    f.look_for(Look::Removal);
    f.entries(&["Studio", "Studio 2"]);
    assert_eq!(nothing("others"), [Failed, NotStarted, NotStarted]);
    f.entries(&[]);
    f.look_for(Look::Removal);
    f.entries(&["Studio"]);
    assert_eq!(nothing("others"), [NotStarted, NotStarted]);
}

/// Out of the list, and still installed.
#[test]
fn a_removal_that_stops_after_the_list() {
    let f = to_remove(&["Studio"]);
    let step = |step: Value, more: &str| {
        let failed =
            json!({"type": "failed", "step": step, "still_runs": !step.is_null(), "found": []});
        format!("echo '{{\"type\":\"waits\"}}'\nread word\n{more}echo '{failed}'\n{DELETE}")
    };
    let running = r#"echo '{"type":"step","step":"remove_service","state":"running"}'
"#;
    for (run, states) in [
        (step(json!(null), ""), [Done, NotStarted, NotStarted]),
        (
            step(json!("remove_service"), running),
            [Done, MayStillRun, NotStarted],
        ),
        // The helper is gone before it could read the word, or after.
        (
            "exec <&-\necho '{\"type\":\"waits\"}'\nexit 9\n".to_owned(),
            [Done, NotStarted, NotStarted],
        ),
        (
            format!("echo '{{\"type\":\"waits\"}}'\nread word\n{running}exit 9\n"),
            [Done, MayStillRun, NotStarted],
        ),
    ] {
        f.entries(&["Studio"]);
        f.look_for(Look::Removal);
        f.write("run", &run);
        let Now::Failed { steps, .. } = f.run() else {
            panic!("{run}");
        };
        let found: Vec<_> = steps.iter().map(|step| step.state).collect();
        assert_eq!(found, states, "{run}");
        assert!(f.hosts.entries.lock().unwrap().names.is_empty());
    }
    // The next look lists the rest.
    let Now::Planned { plan, .. } = f.look_for(Look::Removal) else {
        panic!("a plan");
    };
    assert_eq!(plan.steps, [Step::RemoveService, Step::RemovePrograms]);
}

/// A removal whose archive is gone looks again for a removal.
#[test]
fn a_look_again_is_for_the_same() {
    let f = to_remove(&["Studio"]);
    f.look_for(Look::Removal);
    fs::remove_dir_all(f.unpacked().remove(0)).unwrap();
    assert_eq!(planned(&f.run()), (Kind::Remove, true, vec![]));
    assert_eq!(f.calls(), ["setup plan --remove", "setup plan --remove"]);
    assert!(matches!(f.run(), Now::Removed { .. }));
}

const APP_DIR: &str = "COMBINE_TEST_SETUP_DIR";
const APP_LOOK: &str = "COMBINE_TEST_SETUP_LOOK";

/// The app of the tests that quit during a run, as a process of its own. It looks for what
/// `COMBINE_TEST_SETUP_LOOK` says, and notes in `taken` that it took this Mac out.
#[test]
#[ignore = "started by the tests that quit"]
fn the_app_that_quits() {
    let Some(dir) = std::env::var_os(APP_DIR) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let look = match std::env::var(APP_LOOK) {
        Ok(_) => Look::Removal,
        Err(_) => Look::SetUp,
    };
    let hosts = Hosts {
        taken: Some(dir.join("taken")),
        hangs: std::env::var(APP_LOOK).is_ok_and(|look| look == "hangs"),
        entries: Mutex::new(Entries {
            names: names(&["Studio"]),
            unsure: Vec::new(),
        }),
        ..Hosts::default()
    };
    let hosts = Arc::new(hosts);
    let seen = Arc::new(Seen::default());
    let (_connected, connections) = mpsc::channel();
    let service = SetupService::start(
        places(&dir),
        Box::new(Mac(hosts)),
        Box::new(Sink(seen)),
        connections,
    );
    service.look(look).unwrap();
    let mut id = None;
    wait("the plan", || {
        if let Now::Planned { plan, .. } = service.state().now {
            id = Some(plan.id);
        }
        id.is_some()
    });
    service.run(&id.unwrap()).unwrap();
    thread::sleep(LIMIT);
}

/// Starts that app, waits for `began`, and ends its whole process group, as when its terminal
/// closes.
fn quit_once(dir: &Path, look: Option<&str>, began: &Path) {
    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["setup::service::tests::the_app_that_quits", "--exact"])
        .arg("--ignored")
        .env(APP_DIR, dir)
        .envs(look.map(|look| (APP_LOOK, look)))
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    wait("the run begins", || began.exists());
    let group = format!("-{}", app.id());
    let killed = Command::new("/bin/kill")
        .args(["-KILL", "--", &group])
        .status();
    assert!(killed.unwrap().success());
    app.wait().unwrap();
}

#[test]
fn quits_during_a_run() {
    let dir = place(&set_up());
    let home = dir.path().join("home");
    // Like the helper, the script goes on when nobody reads.
    let begin = format!("trap '' PIPE\n{HOLD}");
    let end = format!("{DELETE}echo > \"$HOME/ended\"\n");
    fs::write(home.join("run"), begin + &whole_run() + &end).unwrap();
    quit_once(dir.path(), None, &home.join("began"));
    fs::write(home.join("go"), "").unwrap();
    wait("the run ends", || home.join("ended").exists());
    assert_eq!(unpacked(dir.path()), Vec::<PathBuf>::new());
    assert!(dir.path().join("data").join(MARKER).exists());
}

/// Before this Mac is out of the list nothing is done, and once the helper has its word everything.
#[test]
fn quit_during_run() {
    let removal = |before: &str| {
        let dir = place(&set_up());
        let home = dir.path().join("home");
        fs::write(home.join("plan--remove"), removal().to_string()).unwrap();
        fs::write(
            home.join("run"),
            format!("trap '' PIPE\n{before}{}", removes()),
        )
        .unwrap();
        dir
    };
    // The app is gone before the helper waits.
    let dir = removal(HOLD);
    let home = dir.path().join("home");
    quit_once(dir.path(), Some("removal"), &home.join("began"));
    fs::write(home.join("go"), "").unwrap();
    wait("the run ends", || home.join("ended").exists());
    assert!(!home.join("gone").exists() && !dir.path().join("taken").exists());
    assert_eq!(unpacked(dir.path()), Vec::<PathBuf>::new());

    // It is gone with this Mac out of the list and the word not said: nothing else is done, and the
    // next look, of another start, lists the rest.
    let dir = removal("");
    let home = dir.path().join("home");
    quit_once(dir.path(), Some("hangs"), &dir.path().join("taken"));
    wait("the run ends", || home.join("ended").exists());
    assert!(!home.join("gone").exists());
    let f = Fixture::at(dir, |_| {});
    let Now::Planned { plan, .. } = f.look_for(Look::Removal) else {
        panic!("a plan");
    };
    assert_eq!(plan.steps, [Step::RemoveService, Step::RemovePrograms]);

    // It is gone once the helper read the word.
    let dir = removal("");
    let home = dir.path().join("home");
    let run = fs::read_to_string(home.join("run")).unwrap();
    let hold = HOLD.replace("began", "told");
    let run = run.replace(
        "echo > \"$HOME/gone\"\n",
        &format!("{hold}echo > \"$HOME/gone\"\n"),
    );
    fs::write(home.join("run"), run).unwrap();
    quit_once(dir.path(), Some("removal"), &home.join("told"));
    fs::write(home.join("go"), "").unwrap();
    wait("the run ends", || home.join("ended").exists());
    assert!(home.join("gone").exists() && dir.path().join("taken").exists());
    assert_eq!(unpacked(dir.path()), Vec::<PathBuf>::new());
}
