#![cfg(feature = "test-support")]
//! `combine setup plan --remove` and `run --remove` on scratch Macs (`setup_support`), with the
//! daemon and launchd of `old.rs`.

#[cfg(target_os = "macos")]
#[allow(dead_code)]
#[path = "../src/peer_pid.rs"]
mod peer_pid;
mod setup_support;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Duration;

use combine_cli::setup::run::{run_remove, GO};
use combine_cli::setup::{remove, Kind, Plan, Step};
use combine_protocol::PROTOCOL_VERSION;
use combined::testing::write_executable;
use serde_json::{json, Value};
use setup_support::old::{
    failed, host_file, pipe, program, target, Dies, Old, Says, BIN, NEW, NOTE,
};
use setup_support::{lines, tree, Mac, AGENT, APP_DATA, DATA, HOST, MARKER};

const CLIENT_NOTE: &str = ".config/combine/client.json";

const ALL: [Step; 3] = [Step::Host, Step::RemoveService, Step::RemovePrograms];
const STARTERS: &str = ".local/bin/combine-starters";

/// Says to go on, once it did something.
struct After<F: FnMut()>(F);

impl<F: FnMut()> Read for After<F> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        (self.0)();
        into[..GO.len()].copy_from_slice(GO);
        Ok(GO.len())
    }
}

/// Listens, and does something once when a line has `at` in it.
struct Meanwhile<'a, F: FnMut()> {
    at: &'a str,
    then: Option<F>,
    said: Vec<u8>,
}

impl<F: FnMut()> Write for Meanwhile<'_, F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.said.extend(bytes);
        if String::from_utf8_lossy(bytes).contains(self.at) {
            if let Some(mut then) = self.then.take() {
                then();
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Old {
    /// One whose job ends when launchd is told so.
    fn to_remove(version: &'static str, protocol: u32) -> Old {
        let old = Old::new(version, protocol);
        old.ends();
        old
    }

    fn ends(&self) {
        self.mac.answer("runs", "100");
        let socket = self.socket.display();
        self.on("bootout", &format!("rm -f job runs serves '{socket}'\n"));
    }

    /// The plan. It wrote nothing and only asked.
    fn plan(&self) -> Plan {
        let before = tree(&self.mac.places.home);
        let told = self.told();
        let plan = remove::plan(&self.mac.places);
        assert_eq!(tree(&self.mac.places.home), before, "it wrote something");
        assert_eq!(self.told(), told);
        plan
    }

    #[track_caller]
    fn stops(&self, code: &str) -> Plan {
        let plan = self.plan();
        assert_eq!(plan.plan, Kind::Stop, "{code}: {plan:?}");
        assert!(plan.steps.is_empty() && plan.removal.is_none(), "{plan:?}");
        let found = plan.found.iter().any(|found| found.code == code);
        assert!(found, "{code}: {plan:?}");
        plan
    }

    #[track_caller]
    fn goes(&self, steps: &[Step]) -> Plan {
        let plan = self.plan();
        assert_eq!(
            (plan.plan, &plan.steps[..]),
            (Kind::Remove, steps),
            "{plan:?}"
        );
        assert!(plan.found.is_empty(), "{plan:?}");
        plan
    }

    fn run_with(&self, id: &str, input: &mut dyn Read) -> (u8, Vec<Value>) {
        let mut out = Vec::new();
        let code = run_remove(Ok(self.mac.places.clone()), id, false, input, &mut out);
        (code, lines(&out))
    }

    /// Runs the plan, with `then` right after `step` began.
    fn run_while(&self, step: &str, then: impl FnMut()) -> (u8, Vec<Value>) {
        let mut out = Meanwhile {
            at: &format!("\"{step}\""),
            then: Some(then),
            said: Vec::new(),
        };
        let (mac, id) = (Ok(self.mac.places.clone()), self.plan().id);
        let code = run_remove(mac, &id, false, &mut &GO[..], &mut out);
        assert!(out.then.is_none(), "it never came to {step}");
        (code, lines(&out.said))
    }

    /// Runs the plan, with `then` while the run waits for the app. It fails before its first step, and
    /// nothing was deleted or told to launchd.
    #[track_caller]
    fn refuses_after(&self, then: impl FnMut()) -> String {
        let id = self.plan().id;
        let told = self.told();
        let mut then = then;
        let mut after = None;
        let mut app = After(|| {
            then();
            let entries = |at: &str| tree(&self.mac.home(at));
            after = Some((entries(BIN), entries("Library/LaunchAgents")));
        });
        let said = self.run_with(&id, &mut app);
        let last = said.1.last().unwrap();
        assert_eq!(
            (said.0, &last["type"], &last["step"]),
            (1, &json!("failed"), &Value::Null),
            "{said:?}"
        );
        let paths = |of: &BTreeMap<PathBuf, _>| of.keys().cloned().collect::<Vec<_>>();
        let (bin, agents) = after.unwrap();
        let lock = self.mac.home(".local/bin/.combine-install.lock");
        let but_the_lock = |of: &BTreeMap<PathBuf, _>| {
            let paths = paths(of).into_iter();
            paths.filter(|at| *at != lock).collect::<Vec<_>>()
        };
        assert_eq!(but_the_lock(&bin), but_the_lock(&tree(&self.mac.home(BIN))));
        assert_eq!(
            paths(&agents),
            paths(&tree(&self.mac.home("Library/LaunchAgents")))
        );
        assert_eq!(self.told(), told);
        last["found"].to_string()
    }

    /// The plan is `locked`; the command it gives.
    fn stops_locked(&self) -> String {
        let plan = self.plan();
        assert_eq!(plan.plan, Kind::Locked);
        json!(plan)["found"][0]["command"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn unload(&self) {
        fs::remove_file(self.mac.scratch.path().join("a/job")).unwrap();
    }

    fn run(&self) -> (u8, Vec<Value>) {
        self.run_with(&remove::plan(&self.mac.places).id, &mut &GO[..])
    }

    fn client_note(&self) {
        let note = r#"{"version":1,"program":"/made/up/combined"}"#;
        self.mac.write(CLIENT_NOTE, note);
    }

    /// The paths of what is Combine's, and of the socket that ends with its daemon.
    fn ours(&self) -> Vec<PathBuf> {
        let names = [
            ".local/bin/combined",
            ".local/bin/combine",
            STARTERS,
            AGENT,
            NOTE,
            MARKER,
            CLIENT_NOTE,
        ];
        let paths = names.iter().map(|name| self.mac.home(name));
        paths.chain([self.socket.clone()]).collect()
    }

    /// Everything else. Of the folders that something was taken from only the mode.
    fn rest(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        let ours = self.ours();
        let all = tree(&self.mac.places.home).into_iter();
        all.filter(|(path, _)| !ours.iter().any(|ours| path.starts_with(ours)))
            .map(|(path, (mode, _, _, bytes))| (path, (mode, bytes)))
            .collect()
    }

    #[track_caller]
    fn removed(&self, said: &(u8, Vec<Value>)) {
        assert_eq!(said.0, 0, "{said:?}");
        assert_eq!(said.1.last().unwrap()["type"], "removed", "{said:?}");
        for path in self.ours() {
            assert!(fs::symlink_metadata(&path).is_err(), "{}", path.display());
        }
        let plan = self.plan();
        assert_eq!(plan.plan, Kind::NotInstalled);
        // The app looks for an entry that was left by it.
        assert!(plan.removal.is_some_and(|there| there.socket.is_absolute()));
    }
}

/// The note for outside clients, also behind a link to where the user keeps the settings.
#[test]
fn takes_the_note_for_outside_clients_alone() {
    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.unload();
    for part in [AGENT, ".local/bin/combined", ".local/bin/combine"] {
        fs::remove_file(old.mac.home(part)).unwrap();
    }
    fs::remove_dir_all(old.mac.home(STARTERS)).unwrap();
    old.client_note();
    let (config, real) = (old.mac.home(".config/combine"), old.mac.home("dotfiles"));
    fs::rename(&config, &real).unwrap();
    std::os::unix::fs::symlink(&real, &config).unwrap();
    old.goes(&[Step::Host, Step::RemovePrograms]);
    old.removed(&old.run());
    assert!(real.is_dir());
}

/// Also of its own data, herdr-core and a project.
#[test]
fn takes_nothing_else() {
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION - 1);
    old.note("0.0.0");
    old.mac.marker();
    old.client_note();
    old.mac.write(".config/combine/settings.json", "{}");
    let hosts = format!("{APP_DATA}/hosts.json");
    old.mac.write(&hosts, "{}");
    let before = old.rest();
    let plan = old.goes(&ALL);
    assert_eq!(plan.installed.as_deref(), Some("0.0.0"));
    let host = plan.host.as_ref().unwrap();
    assert_eq!((&host.socket, host.id.as_str()), (&old.socket, HOST));
    let removal = serde_json::to_value(plan.removal.as_ref().unwrap()).unwrap();
    assert_eq!(removal["socket"], json!(old.socket));
    assert_eq!(removal["service_loaded"], json!(true));
    assert_eq!(removal["service_file"], json!(true));
    let notes = removal["notes"].as_array().unwrap();
    let names: Vec<_> = notes.iter().map(|note| &note["name"]).collect();
    assert_eq!(
        names,
        [
            "setup-unfinished.json",
            "update-unfinished.json",
            "client.json"
        ]
    );
    assert_eq!(old.plan().id, plan.id);

    let said = old.run_with(&plan.id, &mut &GO[..]);
    let lines: Vec<_> = said
        .1
        .iter()
        .map(|line| {
            let word = |name: &str| line[name].as_str().unwrap_or_default();
            [word("type"), word("step"), word("state")]
        })
        .collect();
    assert_eq!(
        lines,
        [
            ["waits", "", ""],
            ["step", "remove_service", "running"],
            ["step", "remove_service", "done"],
            ["step", "remove_programs", "running"],
            ["step", "remove_programs", "done"],
            ["removed", "", ""],
        ]
    );
    assert_eq!(said.1.last().unwrap()["found"], json!([]));
    old.removed(&said);
    assert_eq!(old.rest(), before);
    let bootout = format!("launchctl bootout {}", target(&old.mac));
    assert_eq!(old.told(), [bootout]);
    assert!(!old.mac.calls().iter().any(|call| call.starts_with("core ")));
    old.mac.tidy();
}

#[test]
fn of_any_version() {
    for (version, protocol) in [
        ("0.0.0", PROTOCOL_VERSION),
        ("0.0.1", PROTOCOL_VERSION),
        ("0.0.2", PROTOCOL_VERSION),
        ("0.0.2", PROTOCOL_VERSION + 1),
    ] {
        let old = Old::to_remove(version, protocol);
        old.goes(&ALL);
        old.removed(&old.run());
    }
    // One program is newer, and the other of this version.
    let old = Old::to_remove("0.0.1", PROTOCOL_VERSION);
    program(
        &old.mac.home(".local/bin/combine"),
        "0.0.2",
        PROTOCOL_VERSION,
    );
    old.goes(&ALL);
    // A later release's starters aren't known.
    old.mac.write(&format!("{STARTERS}/new"), "x");
    old.stops("newer");
    // From source, with the archive's starters or with others.
    let old = Old::to_remove("0.0.1", PROTOCOL_VERSION);
    old.put("combine-starters");
    old.goes(&ALL);
    old.mac.write(&format!("{STARTERS}/new"), "x");
    old.stops("not_ours");
}

/// What stops an update is nothing to a removal.
#[test]
fn removes_a_stopped_one() {
    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.ends();
    old.job(None);
    fs::remove_file(old.mac.home(".local/bin/herdr-core")).unwrap();
    old.mac.answer("switch", "status 2\n");
    let off = include_str!("fixtures/launchctl/macos-26-print-disabled-off.txt");
    old.mac.answer("disabled", off);
    old.mac.answer("refused-config", "no\n");
    old.goes(&ALL);
    old.removed(&old.run());

    // Its job isn't loaded, so launchd is told nothing.
    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    fs::remove_file(old.mac.scratch.path().join("a/job")).unwrap();
    old.goes(&ALL);
    old.removed(&old.run());
    assert_eq!(old.told(), Vec::<String>::new());
}

#[test]
fn removes_half_a_setup() {
    let mac = || {
        let mac = Mac::new();
        let socket = mac.home(DATA).join("combined.sock");
        Old { mac, socket }
    };
    let programs = [Step::Host, Step::RemovePrograms];
    let old = mac();
    assert_eq!(old.plan().plan, Kind::NotInstalled);
    let (code, said) = old.run();
    assert_eq!((code, said.len(), &said[0]["type"]), (0, 1, &json!("plan")));

    old.mac.marker();
    old.goes(&programs);
    old.removed(&old.run());
    // Another version's setup, with some of its files. It never had a daemon, so there is no host.
    old.mac.write(
        MARKER,
        r#"{"version":"0.0.9","target":"x86_64-apple-darwin"}"#,
    );
    old.put("combine-starters");
    old.put("combined");
    let plan = old.goes(&programs);
    assert_eq!(plan.host, None);
    assert_eq!(plan.removal.unwrap().socket, old.socket);
    old.removed(&old.run());
    old.mac.write(AGENT, &old.mac.service_text());
    old.goes(&[Step::Host, Step::RemoveService]);
    old.removed(&old.run());
}

#[test]
fn finishes_a_removal() {
    let finish = |old: &Old, at: &str| {
        let plan = old.plan();
        if plan.plan == Kind::Remove {
            let said = old.run_with(&plan.id, &mut &GO[..]);
            assert_eq!(said.0, 0, "{at}: {said:?}");
            old.removed(&said);
        } else {
            assert_eq!(plan.plan, Kind::NotInstalled, "{at}: {plan:?}");
        }
    };
    // Before and after each step.
    for left in 0..6 {
        let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
        old.note("0.0.1");
        let before = old.rest();
        let id = old.plan().id;
        let ended = catch_unwind(AssertUnwindSafe(|| {
            let mac = Ok(old.mac.places.clone());
            run_remove(mac, &id, false, &mut &GO[..], &mut Dies(left))
        }));
        assert!(ended.is_err());
        let is_whole = old.mac.home(AGENT).exists();
        assert_eq!(is_whole, left < 2, "after {left} lines");
        finish(&old, &format!("after {left} lines"));
        assert_eq!(old.rest(), before);
    }
    // Between two of the parts, in their order.
    let parts = [
        AGENT,
        ".local/bin/combined",
        ".local/bin/combine",
        STARTERS,
        MARKER,
        NOTE,
    ];
    for gone in 0..=parts.len() {
        let old = Old::silent("0.0.0", PROTOCOL_VERSION);
        fs::remove_file(old.mac.scratch.path().join("a/job")).unwrap();
        old.mac.marker();
        old.note("0.0.1");
        old.client_note();
        for part in &parts[..gone] {
            let path = old.mac.home(part);
            if path.is_dir() {
                // It was deleted halfway, under its other name.
                let aside = old.mac.home(".local/bin/.combine-install.1-0");
                fs::rename(path, aside).unwrap();
            } else {
                fs::remove_file(path).unwrap();
            }
        }
        let plan = old.plan();
        assert_eq!(plan.plan, Kind::Remove, "{gone}: {plan:?}");
        assert_eq!(plan.steps.contains(&Step::RemoveService), gone == 0);
        finish(&old, &format!("without {gone}"));
        // What is left of the starters is named and not deleted.
        let found = old.plan().found;
        let left: Vec<_> = found.iter().filter(|found| found.code == "left").collect();
        assert_eq!(left.len(), usize::from(gone > 3), "{found:?}");
        assert!(left.iter().all(|found| found.command.is_none()));
    }
}

/// Nothing at all was done until the app says to go on.
#[test]
fn waits_for_the_app() {
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let id = old.plan().id;
    let whole = old.rest();
    for input in [&b""[..], b"g", b"no\n"] {
        let said = old.run_with(&id, &mut &*input);
        assert_eq!(said.0, 1);
        assert_eq!(said.1[0]["type"], "waits");
        assert_eq!(said.1[1]["type"], "failed");
        assert_eq!(said.1[1]["step"], Value::Null);
        assert_eq!(said.1.len(), 2);
        assert_eq!(old.plan().id, id);
    }
    // It holds the lock by then.
    let lock = old.mac.home(".local/bin/.combine-install.lock");
    let mut held = false;
    let mut app = After(|| {
        held = lock.exists() && old.mac.home(AGENT).exists() && old.told().is_empty();
    });
    let said = old.run_with(&id, &mut app);
    assert!(held);
    old.removed(&said);
    assert_eq!(old.rest(), whole);

    // Once it was told to go on, nobody has to listen.
    struct Gone;
    impl Write for Gone {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let (mac, id) = (Ok(old.mac.places.clone()), old.plan().id);
    run_remove(mac, &id, false, &mut &GO[..], &mut Gone);
    assert_eq!(old.plan().plan, Kind::NotInstalled);
}

#[test]
fn job_stays() {
    let stays = |script: &str, why: &str| {
        let mut old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
        old.mac.places.stop_limit = Duration::from_secs(1);
        old.on("bootout", script);
        let before = tree(&old.mac.home(BIN));
        let said = old.run();
        let text = failed(&said, "remove_service");
        assert!(
            text.contains("No program was deleted") && text.contains(why),
            "{text}"
        );
        assert_eq!(said.1.last().unwrap()["still_runs"], json!(true));
        let now = tree(&old.mac.home(BIN));
        assert!(before.keys().eq(now.keys()));
        assert!(old.mac.home(AGENT).exists());
        assert_eq!(old.told().len(), 1, "{:?}", old.told());
        old.mac.tidy();
    };
    stays("exit 36\n", "launchd still has the background service");
    stays("rm job\n", "A daemon of Combine still runs (process 100)");
    stays("echo what >job\n", "can't be read");
    // Another process of the job counts, not only the first.
    stays("sed 's/pid = 100/pid = 101/' job >j; mv j job; echo 101 >runs\necho 'rm -f job' >last-print\n", "A daemon of Combine still runs (process 101)");
}

/// launchd and the socket know nothing of it any more: the run before ended while it waited for it.
#[test]
fn still_ending() {
    let ending = || {
        let mut old = Old::silent("0.0.0", PROTOCOL_VERSION);
        old.mac.places.stop_limit = Duration::from_secs(1);
        old.unload();
        old.mac.answer("runs", "100");
        old
    };
    let old = ending();
    let plan = old.goes(&ALL);
    assert_eq!(plan.removal.unwrap().still_runs, Some(100));
    let text = failed(&old.run(), "remove_service");
    assert!(text.contains("still runs (process 100)"), "{text}");
    assert!(old.mac.home(AGENT).exists());
    // Without its service file too.
    fs::remove_file(old.mac.home(AGENT)).unwrap();
    old.goes(&[Step::Host, Step::RemovePrograms]);
    let text = failed(&old.run(), "remove_programs");
    assert!(text.contains("still runs (process 100)"), "{text}");
    assert!(old.mac.home(".local/bin/combined").exists());
    assert!(old.told().is_empty());
    old.mac.tidy();
    // It ends while the run waits for it.
    let runs = old.mac.scratch.path().join("a/runs");
    let said = old.run_while("remove_programs", || fs::remove_file(&runs).unwrap());
    old.removed(&said);

    // It ended since the plan, which is the same.
    let old = ending();
    let id = old.plan().id;
    fs::remove_file(old.mac.scratch.path().join("a/runs")).unwrap();
    assert_eq!(old.plan().id, id);
    old.removed(&old.run());
    // Nothing is left but the process.
    old.mac.answer("runs", "100");
    old.stops("still_ending");
    old.mac.answer("runs", "100 101");
    old.stops("still_ending");
}

/// Of a process whose file nobody can say only its arguments are known.
#[test]
fn no_word_on_its_file() {
    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.unload();
    for (args, counts) in [
        ("combined serve", true),
        ("/old place/combined serve --config x.json", true),
        ("combined connect", false),
        ("combined servers", false),
        ("other serve", false),
    ] {
        old.mac.answer("others", &format!("  100 {args}\n"));
        let still_runs = old.goes(&ALL).removal.unwrap().still_runs;
        assert_eq!(still_runs, counts.then_some(100), "{args}");
    }
}

/// The program of the test below: it stays until its input ends. Alone it does nothing.
#[test]
fn stays() {
    if std::env::var_os("COMBINE_TEST_STAYS").is_some() {
        let _ = io::stdin().read(&mut [0]);
    }
}

/// Real processes: the file counts, and not how it was started.
#[cfg(target_os = "macos")]
#[test]
fn started_in_another_way() {
    use std::os::unix::fs::symlink;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    let scratch = old.mac.scratch.path();
    let this = std::env::current_exe().unwrap();
    let installed = old.mac.home(".local/bin/combined");
    fs::remove_file(&installed).unwrap();
    fs::copy(&this, &installed).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    fs::copy(&this, scratch.join("other/combined")).unwrap();
    symlink(&installed, scratch.join("link")).unwrap();
    symlink(old.mac.home(""), scratch.join("my home")).unwrap();

    let absolute = |path: &str| scratch.join(path).display().to_string();
    let start = |path: &str, name: &str, word: &str| {
        let started = Command::new(scratch.join(path))
            .arg0(name)
            .args(["--exact", "stays", "--nocapture", word])
            .env("COMBINE_TEST_STAYS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn();
        started.unwrap()
    };
    let bin = "h/.local/bin/combined";
    let spaces = "my home/.local/bin/combined";
    let around = "h/.local/bin/../bin/combined";
    let ours = [
        start(bin, &absolute(bin), "serve"),
        start(bin, "combined", "serve"),
        start(spaces, &format!("./{spaces}"), "serve"),
        start(around, &absolute(around), "serve"),
        start("link", "./link", "serve"),
    ];
    let others = [
        start("other/combined", &absolute("other/combined"), "serve"),
        start("other/combined", "combined", "serve"),
        start(bin, &absolute(bin), "connect"),
    ];
    let pids = |of: &[Child]| of.iter().map(Child::id).collect::<Vec<_>>();
    let all: Vec<_> = [pids(&ours), pids(&others)].concat();
    let all: Vec<_> = all.iter().map(u32::to_string).collect();
    // Only these, and none of this machine's.
    let ps = format!(
        "#!/bin/sh\nexec /bin/ps -ww -o pid=,args= -p {}\n",
        all.join(",")
    );
    write_executable(&scratch.join("t/ps"), &ps);
    let mut places = old.mac.places.clone();
    places.program_of = peer_pid::program_of;
    let mut running = remove::running(&places).unwrap();
    running.sort_unstable();
    let mut expected = pids(&ours);
    expected.sort_unstable();
    assert_eq!(running, expected);
    for mut child in ours.into_iter().chain(others) {
        drop(child.stdin.take());
        child.wait().unwrap();
    }
}

/// A daemon that is started after the service's step.
#[test]
fn started_between_the_steps() {
    for by_hand in [true, false] {
        let mut old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
        old.mac.places.stop_limit = Duration::from_secs(1);
        let said = old.run_while("remove_programs", || match by_hand {
            true => old.mac.answer("runs", "102"),
            false => old.job(Some(102)),
        });
        let text = failed(&said, "remove_programs");
        let expected = ["service changed", "still runs (process 102)"][usize::from(by_hand)];
        assert!(text.contains(expected), "{text}");
        assert!(!old.mac.home(AGENT).exists());
        for name in ["combined", "combine", "combine-starters"] {
            assert!(old.mac.home(BIN).join(name).exists(), "{name}");
        }
        old.mac.tidy();
    }
}

/// A lock that is in the place of ours is somebody else's, and without ours nothing is deleted.
#[test]
fn only_with_its_own_lock() {
    let lock = ".combine-install.lock";
    let ours = "This run's lock isn't at";
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let found = old.refuses_after(|| replace_by_link(&old.mac, BIN));
    let (bin, scratch) = (old.mac.home(BIN), old.mac.scratch.path());
    assert!(bin.join(lock).exists() && scratch.join("real").join(lock).exists());
    assert!(found.contains(ours), "{found}");
    // With the folder back, the next look says how to remove it.
    fs::remove_file(&bin).unwrap();
    fs::rename(scratch.join("real"), &bin).unwrap();
    let command = old.stops_locked();
    assert!(command.starts_with("rmdir "), "{command}");
    fs::remove_dir(bin.join(lock)).unwrap();
    old.removed(&old.run());

    // The same files in a real folder, also with somebody's lock; and only the lock.
    let copy = |mac: &Mac| {
        replace_by_link(mac, BIN);
        fs::remove_file(mac.home(BIN)).unwrap();
        fs::rename(mac.scratch.path().join("copy"), mac.home(BIN)).unwrap();
    };
    let no_lock = |mac: &Mac| fs::remove_dir(mac.home(BIN).join(lock)).unwrap();
    let another = |mac: &Mac| {
        fs::rename(mac.home(BIN).join(lock), mac.scratch.path().join("moved")).unwrap();
        fs::create_dir(mac.home(BIN).join(lock)).unwrap();
    };
    for (change, stays) in [
        (&copy as &dyn Fn(&Mac), true),
        (
            &|mac| {
                copy(mac);
                no_lock(mac);
            },
            false,
        ),
        (&another, true),
        (&no_lock, false),
    ] {
        let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
        let found = old.refuses_after(|| change(&old.mac));
        assert!(found.contains("took this run's lock away"), "{found}");
        assert!(found.contains(ours), "{found}");
        assert_eq!(old.mac.home(BIN).join(lock).exists(), stays);
    }

    // At the end of a run too.
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let said = old.run_while("remove_programs", || another(&old.mac));
    assert_eq!(said.0, 0, "{said:?}");
    assert!(said.1.last().unwrap()["found"].to_string().contains(ours));
    assert!(old.mac.home(BIN).join(lock).exists());

    // One that was moved and is back is ours.
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let (bin, real) = (old.mac.home(BIN), old.mac.scratch.path().join("real"));
    let id = old.plan().id;
    let mut app = After(|| {
        fs::rename(&bin, &real).unwrap();
        fs::rename(&real, &bin).unwrap();
    });
    old.removed(&old.run_with(&id, &mut app));
    assert!(!bin.join(lock).exists());
}

#[test]
fn not_ours() {
    let with = |change: &dyn Fn(&Mac), code: &str| {
        let old = Old::to_remove("0.0.0", PROTOCOL_VERSION - 1);
        change(&old.mac);
        let plan = old.stops(code);
        let (code, said) = old.run_with(&plan.id, &mut &GO[..]);
        assert_eq!((code, said.len(), &said[0]["type"]), (0, 1, &json!("plan")));
    };
    let mine = format!("{STARTERS}/github/mine.txt");
    with(&|mac| mac.write(&mine, "x"), "not_ours");
    for name in ["combined", "combine"] {
        let at = format!("{BIN}/{name}");
        with(
            &|mac| write_executable(&mac.home(&at), "#!/bin/sh\necho other 1.0.0\n"),
            "not_ours",
        );
        with(
            &|mac| {
                let real = mac.scratch.path().join("real");
                fs::rename(mac.home(&at), &real).unwrap();
                std::os::unix::fs::symlink(real, mac.home(&at)).unwrap();
            },
            "not_ours",
        );
        for dir in ["opt", "path"] {
            with(
                &|mac| program(&mac.scratch.path().join(dir).join(name), "0.0.0", 1),
                "not_ours",
            );
        }
    }
    for at in [NOTE, MARKER, CLIENT_NOTE] {
        with(&|mac| mac.write(at, "mine"), "note");
        with(&|mac| fs::create_dir_all(mac.home(at)).unwrap(), "note");
        // Opened, it would hold up the look for good.
        with(&|mac| pipe(&mac.home(at)), "note");
    }
    let long = format!(r#"{{"version":1,"program":"/{}"}}"#, "x".repeat(4096));
    for other in [
        r#"{"version":1,"program":"/a/combined","theme":"dark"}"#,
        r#"{"version":1,"program":"other"}"#,
        r#"{"version":1,"program":"/a\u000ab"}"#,
        r#"{"version":7,"program":"/a/combined"}"#,
        r#"{"program":"/a/combined"}"#,
        r#"[1,"/a/combined"]"#,
        &long,
    ] {
        with(&|mac| mac.write(CLIENT_NOTE, other), "note");
    }
    with(&|mac| mac.answer("shell", "exit 1\n"), "unclear");
    with(
        &|mac| {
            let agents = mac.home("Library/LaunchAgents");
            let real = mac.scratch.path().join("real");
            fs::rename(&agents, &real).unwrap();
            std::os::unix::fs::symlink(real, agents).unwrap();
        },
        "folder",
    );
    // Nothing behind a link is run.
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let asked = old.mac.scratch.path().join("asked");
    let text = format!("#!/bin/sh\n: >'{}'\n", asked.display());
    write_executable(&old.mac.home(".local/bin/combined"), &text);
    replace_by_link(&old.mac, BIN);
    old.stops("folder");
    assert!(!asked.exists());
}

/// Puts a link in the place of a folder, to a whole copy of it. The folder itself is `real`.
fn replace_by_link(mac: &Mac, below: &str) {
    let (dir, scratch) = (mac.home(below), mac.scratch.path());
    let copied = std::process::Command::new("/bin/cp")
        .arg("-Rp")
        .args([&dir, &scratch.join("copy")])
        .status();
    assert!(copied.unwrap().success());
    fs::rename(&dir, scratch.join("real")).unwrap();
    std::os::unix::fs::symlink(scratch.join("copy"), dir).unwrap();
}

#[test]
fn edited_service() {
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION - 1);
    let stock = old.mac.service_text();
    old.mac.write(AGENT, &format!("{stock}<!-- mine -->\n"));
    old.stops("service_file");
    old.mac.write(AGENT, &stock);
    let job = old.job_text(Some(100));
    let other = job.replace("\t\tserve\n", "\t\tserve\n\t\t--config\n\t\t/other.json\n");
    old.mac.answer("job", &other);
    old.stops("service_loaded");
    old.mac.answer("job", "something else\n");
    old.stops("unclear");
}

#[test]
fn another_daemon() {
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION - 1);
    old.mac.answer("serves", "101");
    old.stops("another_daemon");
    // It answers, and no job is loaded.
    old.mac.answer("serves", "100");
    old.unload();
    old.stops("another_daemon");
    old.job(Some(100));
    fs::remove_file(old.mac.scratch.path().join("a/serves")).unwrap();
    old.stops("unclear");

    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let host = format!("{DATA}/host.json");
    old.mac
        .write(&host, &host_file("3f2b8c1e-7a54-4d0b-9c3f-000000000000"));
    old.stops("another_daemon");
    fs::remove_file(old.mac.home(&host)).unwrap();
    old.stops("another_daemon");
}

#[test]
fn own_socket() {
    let mut old = Old::silent("0.0.0", PROTOCOL_VERSION - 1);
    let data = old.mac.scratch.path().join("d");
    fs::create_dir(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(data.join("host.json"), host_file("of d")).unwrap();
    let config = json!({"version": 1, "data_dir": data});
    old.mac
        .write(".config/combine/daemon.json", &config.to_string());
    old.socket = data.join("combined.sock");
    old.ends();
    let says = Says {
        protocol: PROTOCOL_VERSION - 1,
        ..NEW
    };
    old.listen(says, NEW);
    old.mac.write(".local/share/doc/combined/LICENSE", "x");
    let plan = old.goes(&ALL);
    let host = plan.host.unwrap();
    assert_eq!((&host.socket, host.id.as_str()), (&old.socket, "of d"));
    let said = old.run_with(&plan.id, &mut &GO[..]);
    // What stays, and that a setup from the app won't do with it.
    let found = said.1.last().unwrap()["found"].as_array().unwrap();
    let codes: Vec<_> = found.iter().map(|found| &found["code"]).collect();
    assert_eq!(codes, ["left", "daemon_config"]);
    let doc = old.mac.home(".local/share/doc/combined");
    assert_eq!(found[0]["command"], Value::Null);
    assert!(doc.exists() && data.join("host.json").exists());
    old.removed(&said);
}

#[test]
fn locked_or_changed_since() {
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION - 1);
    let id = old.plan().id;
    let nothing = |id: &str, kind: &str| {
        let before = tree(&old.mac.places.home);
        let (code, said) = old.run_with(id, &mut &GO[..]);
        assert_eq!((code, said.len(), &said[0]["plan"]), (0, 1, &json!(kind)));
        assert_eq!(tree(&old.mac.places.home), before, "something was written");
        assert_eq!(old.told(), Vec::<String>::new());
    };
    let lock = old.mac.home(".local/bin/.combine-install.lock");
    fs::create_dir(&lock).unwrap();
    assert_eq!(old.plan().plan, Kind::Locked);
    nothing(&id, "locked");
    fs::remove_dir(&lock).unwrap();
    // Another program of the same version.
    let path = old.mac.home(".local/bin/combine");
    let text = fs::read_to_string(&path).unwrap() + "# another\n";
    write_executable(&path, &text);
    nothing(&id, "remove");
    assert_ne!(old.plan().id, id);
}

/// Each file is looked at once more right before it is deleted.
#[test]
fn changed_right_before_it_is_deleted() {
    let plugin = format!("{STARTERS}/github/plugin.json");
    for (name, step) in [
        (AGENT, "remove_service"),
        (".local/bin/combined", "remove_programs"),
        (".local/bin/combine", "remove_programs"),
        (&plugin, "remove_programs"),
        (NOTE, "remove_programs"),
        (CLIENT_NOTE, "remove_programs"),
    ] {
        let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
        old.client_note();
        let path = old.mac.home(name);
        let said = old.run_while(step, || old.mac.write(name, "mine"));
        assert!(
            failed(&said, step).contains("changed meanwhile"),
            "{said:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
        old.mac.tidy();
    }
    // The job, which then isn't told to end. Files that are gone are no error.
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let job = old
        .job_text(Some(100))
        .replace("\t\tserve\n", "\t\tother\n");
    let said = old.run_while("remove_service", || old.mac.answer("job", &job));
    assert!(failed(&said, "remove_service").contains("service changed"));
    assert_eq!(old.told(), Vec::<String>::new());
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    let gone = |path: &Path| fs::remove_file(path).unwrap();
    let said = old.run_while("remove_service", || {
        gone(&old.mac.home(".local/bin/combine"));
        gone(&old.mac.home(AGENT));
    });
    old.removed(&said);
    // A folder: what the link leads to stays too.
    for (dir, step) in [
        ("Library/LaunchAgents", "remove_service"),
        (BIN, "remove_programs"),
        (APP_DATA, "remove_programs"),
    ] {
        let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
        old.mac.marker();
        let said = old.run_while(step, || replace_by_link(&old.mac, dir));
        assert!(failed(&said, step).contains("is a link"), "{said:?}");
        let scratch = old.mac.scratch.path();
        let names = |dir: &str| -> Vec<_> {
            let all = tree(&scratch.join(dir)).into_keys();
            all.map(|path| path.strip_prefix(scratch.join(dir)).unwrap().to_owned())
                .filter(|path| !path.ends_with(".combine-install.lock"))
                .collect()
        };
        assert_eq!(names("copy"), names("real"), "{dir}");
        assert!(names("copy").len() > 1);
    }
}

/// The app may take its time to say to go on, and only the lock is held.
#[test]
fn changed_while_it_waits() {
    for dir in ["Library/LaunchAgents", BIN, APP_DATA] {
        let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
        old.mac.marker();
        let found = old.refuses_after(|| replace_by_link(&old.mac, dir));
        assert!(found.contains("is a link"), "{found}");
    }
    // The note of another version, in the same form.
    let old = Old::to_remove("0.0.0", PROTOCOL_VERSION);
    old.note("0.0.0");
    old.refuses_after(|| old.note("0.0.1"));
    assert!(fs::read_to_string(old.mac.home(NOTE))
        .unwrap()
        .contains("0.0.1"));

    // There was only the programs, and then somebody loads the service, or starts the daemon.
    let programs = || {
        let old = Old::silent("0.0.0", PROTOCOL_VERSION);
        old.unload();
        fs::remove_file(old.mac.home(AGENT)).unwrap();
        old.goes(&[Step::Host, Step::RemovePrograms]);
        old
    };
    let old = programs();
    old.refuses_after(|| old.job(Some(100)));
    let old = programs();
    let says = Says {
        version: "0.0.0",
        ..NEW
    };
    let found = old.refuses_after(|| old.listen(says.clone(), NEW));
    assert!(found.contains("another_daemon"), "{found}");
    // Or right after that last look.
    let old = programs();
    let said = old.run_while("remove_programs", || old.job(Some(100)));
    assert!(failed(&said, "remove_programs").contains("service changed"));
    assert!(old.told().is_empty() && old.mac.home(".local/bin/combined").exists());
}
