#![cfg(feature = "test-support")]
//! `combine setup run` on scratch Macs (`setup_support`), with the release's own `install-cli`
//! and scripts in place of everything else it runs. The daemon is a listener of the test.

mod setup_support;

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use combine_cli::setup::{self, HerdrCore, Kind, Plan, Step};
use combined::testing::{wait_until, write_executable};
use serde_json::{json, Value};
use setup_support::{daemon, lines, tree, Mac, AGENT, APP_DATA, DATA, HOST, MARKER};

/// The steps in the order they said something, as `name:state`.
fn steps(said: &[Value]) -> Vec<String> {
    let steps = said.iter().filter(|line| line["type"] == "step");
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    steps
        .map(|line| format!("{}:{}", text(&line["step"]), text(&line["state"])))
        .collect()
}

fn installed(mac: &Mac) {
    for name in ["combined", "combine"] {
        let path = mac.home(".local/bin").join(name);
        assert_eq!(
            fs::read(&path).unwrap(),
            fs::read(mac.places.release.join(name)).unwrap()
        );
    }
    assert_eq!(
        fs::read_to_string(mac.home(AGENT)).unwrap(),
        mac.service_text()
    );
    assert!(mac.home(MARKER).exists(), "the app removes the marker");
    assert!(mac.home("Library/Logs").is_dir());
    mac.tidy();
    // Nothing was asked of a core but its version, and the bundle's own installation.
    assert!(!mac.calls().iter().any(|call| call.starts_with("core ")));
}

#[track_caller]
fn failed<'a>(said: &(u8, Vec<Value>), step: impl Into<Option<&'a str>>, code: &str) -> Value {
    let last = said.1.last().unwrap().clone();
    assert_eq!(
        (said.0, &last["type"], &last["step"]),
        (1, &json!("failed"), &json!(step.into())),
        "{said:?}"
    );
    let found = last["found"].as_array().unwrap();
    assert!(
        found.iter().any(|found| found["code"] == code),
        "{code}: {last}"
    );
    last
}

#[test]
fn fresh_mac() {
    let mac = Mac::new().whole();
    let said = mac.run();
    assert_eq!(said.0, 0, "{said:?}");
    assert_eq!(
        steps(&said.1),
        [
            "programs:running",
            "programs:done",
            "herdr_core:running",
            "herdr_core:done",
            "service_file:running",
            "service_file:done",
            "start:running",
            "start:done",
        ]
    );
    let ready = said.1.last().unwrap();
    assert_eq!(ready["type"], "ready");
    let socket = mac.home(DATA).join("combined.sock");
    assert_eq!(ready["host"], json!({"socket": socket, "id": HOST}));
    assert_eq!(ready["combine"], json!(mac.home(".local/bin/combine")));
    assert_eq!(ready["found"], json!([]));
    installed(&mac);
    assert_eq!(mac.bootstraps(), 1);
    let mode = |below: &str| fs::metadata(mac.home(below)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(AGENT), mode(MARKER)), (0o644, 0o600));
    // Its lines are the installer's, as plain text.
    assert!(said.1.iter().any(|line| line["type"] == "output"
        && line["step"] == "herdr_core"
        && line["line"]
            .as_str()
            .unwrap()
            .starts_with("Installed herdr-core 0.1.23")));

    // Then the daemon doesn't answer any more: launchd has it, and nothing is run again.
    let plan = mac.plan();
    assert_eq!(plan.plan, Kind::Silent, "{plan:?}");
}

#[test]
fn uses_the_installed_core() {
    let mac = Mac::new().whole();
    let core = mac.herdr_core("opt/herdr-core", "0.2.0");
    let before = fs::read(&core).unwrap();
    let said = mac.run();
    assert_eq!(said.0, 0, "{said:?}");
    assert!(!steps(&said.1)
        .iter()
        .any(|step| step.starts_with("herdr_core")));
    installed(&mac);
    assert_eq!(fs::read(&core).unwrap(), before);
    assert!(!mac.home(".local/bin/herdr-core").exists());
    assert!(!mac.home(".local/share/herdr-core").exists());
}

/// Takes `left` lines and then ends the run by a panic, as a kill between two steps would.
struct Dies {
    left: usize,
    out: Vec<u8>,
}

impl Write for Dies {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.left == 0 {
            panic!("killed");
        }
        self.left -= 1;
        self.out.extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn finishes_its_own_run() {
    // Once per line of a whole run. The run says something before and after each step.
    let mut kinds = Vec::new();
    for left in 0.. {
        let mac = Mac::new().whole();
        let plan = setup::plan(&mac.places);
        let mut out = Dies {
            left,
            out: Vec::new(),
        };
        let ended = {
            let _daemon = mac.daemon_after_bootstrap();
            catch_unwind(AssertUnwindSafe(|| {
                setup::run::run(Ok(mac.places.clone()), &plan.id, false, &mut out)
            }))
        };
        if ended.is_ok() {
            assert!(left > 8, "only {left} lines");
            break;
        }
        // `install-cli` isn't killed with the run. The lock, which a real kill leaves, is gone.
        mac.after_a_kill();
        let last = lines(&out.out).pop();
        let next = mac.plan();
        kinds.push(next.plan);
        match next.plan {
            // Nothing or something is in place: one more run finishes it, and starts it once.
            Kind::SetUp | Kind::Finish => {
                assert_eq!(mac.bootstraps(), 0, "{last:?}");
                let said = mac.run();
                assert_eq!(said.0, 0, "after {last:?}: {said:?}");
                installed(&mac);
            }
            // launchd has it. No second start, and nothing is installed again.
            Kind::Silent => {
                let before = tree(&mac.places.home);
                let (code, said) = mac.run_id(&next.id, false);
                assert_eq!(
                    (code, said.len(), &said[0]["plan"]),
                    (0, 1, &json!("silent"))
                );
                assert_eq!(tree(&mac.places.home), before);
            }
            other => panic!("{other:?} after {last:?}: {next:?}"),
        }
        assert!(mac.bootstraps() <= 1);
    }
    for kind in [Kind::Finish, Kind::Silent] {
        assert!(kinds.contains(&kind), "{kinds:?}");
    }
}

#[test]
fn plan_is_old() {
    let mac = Mac::new().whole();
    let plan = mac.plan();
    // A daemon.json, another herdr-core, and an ID that never was one.
    let mac_changed = |change: &dyn Fn(&Mac), kind: Kind| {
        let mac = Mac::new().whole();
        change(&mac);
        let before = tree(&mac.places.home);
        let (code, said) = mac.run_id(&plan.id, true);
        assert_eq!(
            (code, said.len(), &said[0]["type"]),
            (0, 1, &json!("plan")),
            "{said:?}"
        );
        assert_eq!(said[0]["plan"], serde_json::to_value(kind).unwrap());
        assert_eq!(tree(&mac.places.home), before, "something was written");
        assert!(mac.places.release.exists(), "the archive stays the app's");
        assert_eq!(mac.bootstraps(), 0);
    };
    mac_changed(
        &|mac| mac.write(".config/combine/daemon.json", "{}"),
        Kind::Stop,
    );
    mac_changed(
        &|mac| drop(mac.herdr_core("opt/herdr-core", "0.2.0")),
        Kind::SetUp,
    );
    mac_changed(
        &|mac| daemon(&mac.home(DATA).join("combined.sock")),
        Kind::Connect,
    );
}

#[test]
fn lock_is_held() {
    let mac = Mac::new().whole();
    let plan = mac.plan();
    let lock = mac.home(".local/bin/.combine-install.lock");
    fs::create_dir_all(&lock).unwrap();
    let (code, said) = mac.run_id(&plan.id, true);
    assert_eq!(
        (code, said.len(), &said[0]["plan"]),
        (0, 1, &json!("locked")),
        "{said:?}"
    );
    assert!(lock.is_dir(), "somebody else's lock is gone");
    assert!(!mac.home(MARKER).exists());
    assert!(mac.places.release.exists());

    // While one runs, a plan names the lock, a second run of the same plan does nothing, and an
    // install by hand is refused.
    let mac = Mac::new().whole();
    let plan = mac.plan();
    hold_the_install(&mac);
    let (places, id) = (mac.places.clone(), plan.id.clone());
    let _daemon = mac.daemon_after_bootstrap();
    let run = std::thread::spawn(move || setup::run::run(Ok(places), &id, false, &mut io::sink()));
    wait_for(&mac, "waiting");
    let before = tree(&mac.places.home);
    assert_eq!(setup::plan(&mac.places).plan, Kind::Locked);
    let (code, said) = mac.run_id(&plan.id, true);
    assert_eq!(
        (code, said.len(), &said[0]["plan"]),
        (0, 1, &json!("locked")),
        "{said:?}"
    );
    let by_hand = Command::new("/bin/sh")
        .arg(mac.places.release.join("install-cli"))
        .env_clear()
        .envs(mac.places.env.iter().cloned())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&by_hand.stderr);
    assert_eq!(by_hand.status.code(), Some(1), "{error}");
    assert!(error.contains("another install may be running"), "{error}");
    assert_eq!(tree(&mac.places.home), before, "something was written");
    mac.answer("go", "");
    assert_eq!(run.join().unwrap(), 0);
    installed(&mac);
    assert_eq!(mac.bootstraps(), 1);
}

/// Stops the installation before the archive's herdr-core, until the answer `go` is there.
fn hold_the_install(mac: &Mac) {
    write_executable(
        &mac.scratch.path().join("t/codesign"),
        "#!/bin/sh\ncd \"$HOME/../a\" && : >waiting && while [ ! -e go ]; do /bin/sleep 0.05; done\n",
    );
}

#[track_caller]
fn wait_for(mac: &Mac, answer: &str) {
    let path = mac.scratch.path().join("a").join(answer);
    assert!(wait_until(Duration::from_secs(60), || path.exists()));
}

const HELPER_ROOT: &str = "SETUP_RUN_TEST_ROOT";
const HELPER_ID: &str = "SETUP_RUN_TEST_ID";

/// No test of its own: `a_killed_helper_keeps_the_lock` starts this program again with only this
/// one, to have a process it can kill.
#[test]
fn helper() {
    let Some(root) = std::env::var_os(HELPER_ROOT) else {
        return;
    };
    let id = std::env::var(HELPER_ID).unwrap();
    let places = setup_support::whole_places(Path::new(&root));
    let code = setup::run::run(Ok(places), &id, false, &mut io::stdout());
    std::process::exit(code.into());
}

#[test]
fn a_killed_helper_keeps_the_lock() {
    // In the middle of the installation, which goes on; and while it waits for the daemon.
    for (at, next) in [("waiting", Kind::Finish), ("bootstrapped", Kind::Silent)] {
        let mac = Mac::new().whole();
        let plan = mac.plan();
        if at == "waiting" {
            hold_the_install(&mac);
        }
        let mut helper = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "helper", "--nocapture"])
            .env(HELPER_ROOT, mac.scratch.path())
            .env(HELPER_ID, &plan.id)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        wait_for(&mac, at);
        helper.kill().unwrap();
        let status = helper.wait().unwrap();
        assert_eq!(status.signal(), Some(9), "{at}: it ended by itself");

        let lock = mac.home(".local/bin/.combine-install.lock");
        assert!(lock.is_dir(), "{at}: the lock is gone");
        let locked = mac.plan();
        assert_eq!(locked.plan, Kind::Locked, "{at}");
        mac.answer("go", "");
        mac.after_a_kill();
        assert!(lock.is_dir(), "{at}: the installation released it");
        // As the plan says.
        let command = locked.found[0].command.as_ref().unwrap();
        let removed = Command::new("/bin/sh").args(["-c", command]).status();
        assert!(removed.unwrap().success(), "{command}");

        let plan = mac.plan();
        assert_eq!(plan.plan, next, "{at}: {plan:?}");
        if next == Kind::Finish {
            assert_eq!(plan.steps, [Step::ServiceFile, Step::Start, Step::Host]);
            let said = mac.run();
            assert_eq!(said.0, 0, "{said:?}");
        }
        installed(&mac);
        assert_eq!(mac.bootstraps(), 1);
    }
}

/// What changes while `install-cli` runs or right after it, before the start: its codesign
/// stand-in does it.
#[test]
fn changed_before_the_start() {
    let with = |change: &str, code: &str| {
        let mac = Mac::new().whole();
        write_executable(
            &mac.scratch.path().join("t/codesign"),
            &format!("#!/bin/sh\ncd \"$HOME\" && {{ {change}\n}}\n"),
        );
        let said = mac.run();
        failed(&said, "start", code);
        assert_eq!(mac.bootstraps(), 0, "{change}");
        // The files stay, and the lock is free.
        assert!(mac.home(".local/bin/combined").exists() && mac.home(AGENT).exists());
        mac.tidy();
    };
    // Our own service, loaded by somebody else, is never loaded again.
    with("cp ../a/job-to-be ../a/job", "changed");
    with(
        "mkdir -p .config/combine; echo '{}' >.config/combine/daemon.json",
        "daemon_config",
    );
    with("echo 'status 2' >../a/switch", "switched_off");
    with("echo 'status 9' >../a/switch", "unclear");
    with("rm ../a/disabled", "unclear");
    with("echo \"export HC_SESSION=x\" >>../a/shell", "other_core");
    with("echo foreign >>.local/bin/combine", "combine_is_there");
    with(
        "echo foreign >.local/bin/combine-starters/jira/plugin.json",
        "combine_is_there",
    );

    // Another herdr-core, though a good one: `install-cli` refuses it before it installs the
    // archive's, and right after that the last look does.
    let release = "../unpacked/combined-0.0.1-aarch64-apple-darwin/herdr-core";
    let theirs = format!("cp '{release}/herdr-core' ../path/");
    let mac = Mac::new().whole();
    write_executable(
        &mac.scratch.path().join("t/codesign"),
        &format!("#!/bin/sh\ncd \"$HOME\" && {theirs}\n"),
    );
    let last = failed(&mac.run(), "herdr_core", "failed");
    assert!(last["log"].to_string().contains("appeared meanwhile"));
    assert_eq!(mac.bootstraps(), 0);

    let mac = Mac::new().whole();
    let core = mac.places.release.join("herdr-core");
    let bundled = core.join("Herdr Core.app/Contents/MacOS/herdr-core");
    let text = fs::read_to_string(&bundled).unwrap();
    let after = "  mkdir -p \"$HOME/.local/state/herdr-core\"";
    assert!(text.contains(after));
    let text = text.replace(after, &format!("  (cd \"$HOME\" && {theirs})\n{after}"));
    write_executable(&bundled, &text);
    write_executable(&core.join("herdr-core"), &text);
    let last = failed(&mac.run(), "start", "changed");
    assert!(last["found"].to_string().contains("Another herdr-core"));
    assert_eq!(mac.bootstraps(), 0);
}

/// The herdr-core of the plan is updated in place while the run goes on.
#[test]
fn another_version_of_the_core_is_not_the_plans() {
    for installed in [true, false] {
        let mac = Mac::new().whole();
        let core = if installed {
            mac.herdr_core("opt/herdr-core", "0.2.0")
        } else {
            mac.home(".local/bin/herdr-core")
        };
        let newer = mac.herdr_core("newer", "0.2.1");
        mac.after_the_install(&format!(
            "rm -f '{0}'; cp '{1}' '{0}'",
            core.display(),
            newer.display()
        ));
        let last = failed(&mac.run(), "start", "changed");
        assert!(last["found"].to_string().contains("another version"));
        assert_eq!(mac.bootstraps(), 0);
        // The next plan is made for that one.
        let plan = mac.plan();
        assert_eq!(plan.plan, Kind::Finish, "{plan:?}");
        let version = "0.2.1".to_owned();
        assert_eq!(
            plan.herdr_core,
            Some(HerdrCore::Installed {
                path: core,
                version
            })
        );
        assert_eq!(mac.run().0, 0);
    }
}

/// What changes while launchd is asked for the last time, after the last look at everything.
#[test]
fn changed_at_the_last_moment() {
    for (change, code) in [
        ("echo 'status 2' >switch", "switched_off"),
        ("echo 'status 9' >switch", "unclear"),
        (
            "printf '\\tdisabled services = {\\n\\t\\t\"com.squashmerge.combined\" => disabled\\n\\t}\\n' >disabled",
            "service_disabled",
        ),
        ("rm disabled", "unclear"),
        ("echo theirs >\"$plist\"", "changed"),
        ("rm \"$plist\"", "changed"),
        ("rm \"$marker\"", "changed"),
        ("mkdir -p \"$config\"; echo '{}' >\"$config/daemon.json\"", "changed"),
        // While the last switch is asked for.
        ("echo \"mkdir -p '$config'; echo '{}' >'$config/daemon.json'\" >last-switch", "changed"),
    ] {
        let mac = Mac::new().whole();
        let places = [("plist", AGENT), ("marker", MARKER), ("config", ".config/combine")];
        let places = places.map(|(name, below)| format!("{name}='{}'\n", mac.home(below).display()));
        mac.answer("last-print", &format!("{}{change}\n", places.concat()));
        failed(&mac.run(), "start", code);
        assert_eq!(mac.bootstraps(), 0, "{change}");
        // It wasn't the last look that saw it.
        let calls = mac.calls();
        let last = calls.iter().rposition(|call| call.starts_with("launchctl print gui/"));
        let after = &calls[last.unwrap() + 1..];
        assert!(after[0].starts_with("osascript "), "{after:?}");
        assert!(!after.iter().any(|call| call.starts_with("zsh ")), "{after:?}");
    }
}

#[test]
fn a_service_file_that_appears_is_never_replaced() {
    let mac = Mac::new().whole();
    let codesign = "#!/bin/sh\nmkdir -p \"$HOME/Library/LaunchAgents\"\necho theirs >\"$HOME/Library/LaunchAgents/com.squashmerge.combined.plist\"\n";
    write_executable(&mac.scratch.path().join("t/codesign"), codesign);
    failed(&mac.run(), "service_file", "failed");
    assert_eq!(fs::read_to_string(mac.home(AGENT)).unwrap(), "theirs\n");
    assert_eq!(mac.bootstraps(), 0);
    mac.tidy();
}

#[test]
fn a_daemon_that_appears_is_used_and_none_is_started() {
    let mac = Mac::new().whole();
    let plan = mac.plan();
    let done = mac.home(".local/bin/herdr-core");
    let socket = mac.home(DATA).join("combined.sock");
    let other = std::thread::spawn(move || {
        assert!(wait_until(Duration::from_secs(60), || done.exists()));
        daemon(&socket);
    });
    // It answers one `hello`, in whichever of the two looks right before the start sees it first.
    let said = mac.run_id(&plan.id, false);
    failed(&said, "start", "daemon_appeared");
    other.join().unwrap();
    assert_eq!(mac.bootstraps(), 0);
}

#[test]
fn a_start_that_fails_says_why() {
    // launchd refuses.
    let mac = Mac::new().whole();
    mac.answer("refuses", "Bootstrap failed: 5: Input/output error\n");
    let said = mac.run();
    let last = failed(&said, "start", "failed");
    assert!(
        last["found"][0]["text"]
            .as_str()
            .unwrap()
            .contains("failed: 5"),
        "{last}"
    );
    assert_eq!(mac.bootstraps(), 1, "it is tried once");
    assert_eq!(mac.plan().plan, Kind::Finish);

    // The daemon never answers: its log is shown, and launchd goes on.
    let mut mac = Mac::new().whole();
    mac.places.answer_limit = Duration::from_secs(1);
    mac.write("Library/Logs/combined.log", "one\ncannot start\n");
    let plan = mac.plan();
    let said = mac.run_id(&plan.id, false);
    let last = failed(&said, "start", "failed");
    assert_eq!(last["log"], json!(["one", "cannot start"]));
    assert_eq!(last["still_runs"], true);
    assert_eq!(mac.plan().plan, Kind::Silent);
}

/// The switch is off when macOS is asked again after the start: the user is told.
/// Without its lock nothing of the plan is tried, so no step failed.
#[test]
fn a_run_that_cannot_lock_names_no_step() {
    let mut mac = Mac::new().whole();
    mac.places.target = "x86_64-apple-darwin".into();
    mac.answer("arm64", "0\n");
    let bin = mac.home(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    let plan = mac.plan();
    // The last thing the run's first look asks.
    let close = format!("chmod 500 '{}'\n", bin.display());
    mac.answer("when-asked", &close);
    let said = mac.run_id(&plan.id, false);
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let last = failed(&said, None, "failed");
    assert_eq!(said.1.len(), 1, "{said:?}");
    let text = last["found"][0]["text"].as_str().unwrap();
    assert!(text.contains("can't be locked"), "{last}");
    assert!(fs::read_dir(&bin).unwrap().next().is_none());
    assert_eq!(mac.bootstraps(), 0);
}

/// Nothing was asked of launchd, so nothing may go on.
#[test]
fn a_launchctl_that_cannot_be_run_leaves_nothing_running() {
    let mac = Mac::new().whole();
    // Gone with the last answer the run needs of it.
    let launchctl = mac.places.launchctl.display().to_string();
    mac.answer(
        "last-print",
        &format!("echo \"rm '{launchctl}'\" >last-switch\n"),
    );
    let last = failed(&mac.run(), "start", "failed");
    assert_eq!(last["still_runs"], Value::Null, "{last}");
    let text = last["found"][0]["text"].as_str().unwrap();
    assert!(text.contains("launchctl"), "{last}");
    assert_eq!(mac.bootstraps(), 0);
}

#[test]
fn switched_off_after_the_start() {
    let mac = Mac::new().whole();
    let tool = mac.places.launchctl.clone();
    let text = fs::read_to_string(&tool).unwrap();
    write_executable(
        &tool,
        &text.replace(
            "cat job-to-be >job",
            "cat job-to-be >job; echo 'status 2' >switch",
        ),
    );
    let said = mac.run();
    assert_eq!(said.0, 0, "{said:?}");
    assert_eq!(
        said.1.last().unwrap()["found"][0]["code"],
        "may_not_come_back"
    );
}

/// A pipe whose reader is gone.
struct Closed;

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn output_closes() {
    let mac = Mac::new().whole();
    let plan = mac.plan();
    let release = mac.places.release.clone();
    let _daemon = mac.daemon_after_bootstrap();
    let code = setup::run::run(Ok(mac.places.clone()), &plan.id, true, &mut Closed);
    assert_eq!(code, 0);
    assert!(mac.home(AGENT).exists());
    assert_eq!(mac.bootstraps(), 1);
    // The archive was the run's, with the folder it was unpacked in.
    assert!(!release.exists() && !release.parent().unwrap().exists());
}

#[test]
fn install_hangs() {
    let mut mac = Mac::new().whole();
    // It leaves a child that ignores the polite end and writes on until it is gone.
    write_executable(
        &mac.scratch.path().join("t/codesign"),
        "#!/bin/sh\ntrap '' TERM\nwhile :; do echo x >>\"$HOME/../writes\"; /bin/sleep 0.1; done &\nwait\n",
    );
    mac.places.install_limit = Duration::from_secs(8);
    let plan = mac.plan();
    let start = Instant::now();
    let said = mac.run_id(&plan.id, true);
    let last = failed(&said, "herdr_core", "failed");
    assert_eq!(last["still_runs"], Value::Null, "it was ended");
    assert!(
        last["found"][0]["text"]
            .as_str()
            .unwrap()
            .contains("longer than 8 s"),
        "{last}"
    );
    assert!(start.elapsed() < Duration::from_secs(50));
    // It was gone before that was said.
    let writes = || {
        fs::metadata(mac.scratch.path().join("writes"))
            .unwrap()
            .len()
    };
    let before = writes();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(writes(), before, "something of it still runs");
    assert!(!mac.home(".local/bin/.combine-install.lock").exists());
    assert_eq!(mac.bootstraps(), 0);
    assert!(!mac.home(AGENT).exists());
}

/// A child of the installation that left its process group and only holds the output.
#[test]
fn an_install_whose_output_stays_open_is_not_finished() {
    let mut mac = Mac::new().whole();
    write_executable(
        &mac.scratch.path().join("t/codesign"),
        "#!/bin/sh\n[ ! -f \"$HOME/../left\" ] || exit 0\n/usr/bin/perl -e 'setpgrp; exec @ARGV' /bin/sleep 300 &\necho $! >\"$HOME/../left\"\n",
    );
    mac.places.install_limit = Duration::from_secs(8);
    let plan = mac.plan();
    let start = Instant::now();
    let said = mac.run_id(&plan.id, true);
    let left = fs::read_to_string(mac.scratch.path().join("left")).unwrap();
    let ended = std::process::Command::new("/bin/kill")
        .arg(left.trim())
        .status();
    assert!(ended.unwrap().success(), "it had ended before");
    let last = failed(&said, "herdr_core", "failed");
    let text = last["found"][0]["text"].as_str().unwrap();
    assert!(text.contains("may still run"), "{last}");
    assert_eq!(last["still_runs"], true);
    assert!(start.elapsed() >= Duration::from_secs(8));
    assert!(start.elapsed() < Duration::from_secs(50));
    // Another run must not begin under it, and it may still read the archive.
    assert!(mac.home(".local/bin/.combine-install.lock").exists());
    assert!(mac.places.release.exists());
    assert!(!mac.home(AGENT).exists());
    assert_eq!(mac.bootstraps(), 0);
}

#[test]
fn no_half_files() {
    // A folder that can't be written once the plan was made, for each file the run writes itself.
    // The processor is asked last of all, and only by an Intel archive.
    let locked = "[ -d ../h/.local/bin/.combine-install.lock ] || return 0";
    for (below, step) in [
        // Nothing of the plan was tried then, so no step failed.
        (APP_DATA, None),
        ("Library/LaunchAgents", Some("service_file")),
    ] {
        let mut mac = Mac::new().whole();
        fs::create_dir_all(mac.home(below)).unwrap();
        let close = format!("chmod 500 '{}'", mac.home(below).display());
        if step.is_none() {
            mac.places.target = "x86_64-apple-darwin".into();
            mac.answer("arm64", "0\n");
            mac.answer("when-asked", &format!("{locked}\n{close}\n"));
        } else {
            mac.after_the_install(&close);
        }
        let said = mac.run();
        fs::set_permissions(mac.home(below), fs::Permissions::from_mode(0o700)).unwrap();
        failed(&said, step, "failed");
        assert_eq!(mac.bootstraps(), 0);
        assert!(!mac.home(AGENT).exists());
        assert_eq!(mac.home(MARKER).exists(), step.is_some());
        assert!(!mac.home(".local/bin/.combine-install.lock").exists());
        mac.tidy();
    }
    // A marker that comes after the last look at it is as little ours as one before.
    let mut mac = Mac::new().whole();
    mac.places.target = "x86_64-apple-darwin".into();
    mac.answer("arm64", "0\n");
    mac.write(&format!("{APP_DATA}/other"), "");
    let theirs = format!("echo theirs >'{}'", mac.home(MARKER).display());
    mac.answer("when-asked", &format!("{locked}\n{theirs}\n"));
    failed(&mac.run(), None, "failed");
    assert_eq!(fs::read_to_string(mac.home(MARKER)).unwrap(), "theirs\n");
    assert!(!mac.home(".local/bin/combine").exists());
    mac.tidy();
}

#[test]
fn what_is_there_stays() {
    // Our own marker, and files under the names of a run's unfinished ones.
    let mac = Mac::new().whole();
    mac.marker();
    let marker = fs::metadata(mac.home(MARKER)).unwrap().ino();
    let others = [APP_DATA, "Library/LaunchAgents"].map(|dir| {
        let name = format!(".combine-setup.{}-0.tmp", std::process::id());
        format!("{dir}/{name}")
    });
    for other in &others {
        mac.write(other, "theirs");
    }
    assert_eq!(mac.run().0, 0);
    assert_eq!(fs::metadata(mac.home(MARKER)).unwrap().ino(), marker);
    for other in &others {
        assert_eq!(fs::read_to_string(mac.home(other)).unwrap(), "theirs");
        fs::remove_file(mac.home(other)).unwrap();
    }
    installed(&mac);
}

#[test]
fn only_an_unpacked_archive_is_deleted() {
    let mut mac = Mac::new().whole();
    let other = mac.scratch.path().join("unpacked/another-name");
    fs::rename(&mac.places.release, &other).unwrap();
    mac.places.release = other.clone();
    let plan: Plan = mac.plan();
    assert!(plan.steps.contains(&Step::Programs));
    let _daemon = mac.daemon_after_bootstrap();
    assert_eq!(mac.run_id(&plan.id, true).0, 0);
    assert!(other.exists());
}
