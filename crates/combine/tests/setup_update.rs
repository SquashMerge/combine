#![cfg(feature = "test-support")]
//! `combine setup plan --update` and `run --update` on scratch Macs (`setup_support`). The old and
//! the new daemon are listeners of the test, and their processes only numbers that the stand-in of
//! launchctl and `serves` name.

mod setup_support;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Duration;

use combine_cli::setup::{self, update, HerdrCore, Kind, Plan, Step};
use combine_protocol::{
    daemon_handshake, read_message, write_message, BackendInfo, ClientMessage, DaemonMessage,
    HostId, Terminals, VersionMismatch, PROTOCOL_VERSION,
};
use combined::testing::{wait_until, write_executable};
use serde_json::{json, Value};
use setup_support::{lines, tree, Mac, AGENT, APP_DATA, DATA, HOST};

const NOTE: &str = "Library/Application Support/com.squashmerge.combine/update-unfinished.json";
const BIN: &str = ".local/bin";
const ALL: [Step; 3] = [Step::Replace, Step::Restart, Step::Host];

/// A program that is older or newer than the archive's.
fn program(path: &Path, version: &str, protocol: u32) {
    let name = path.file_name().unwrap().to_str().unwrap();
    let answer = format!("{name} {version} (protocol {protocol})");
    write_executable(path, &format!("#!/bin/sh\necho '{answer}'\n"));
}

/// What a daemon says of itself: its protocol, and its version if that is this one.
#[derive(Clone)]
struct Says {
    protocol: u32,
    version: &'static str,
    host: &'static str,
}

const NEW: Says = Says {
    protocol: PROTOCOL_VERSION,
    version: "0.0.1",
    host: HOST,
};

fn answer(mut stream: UnixStream, says: &Says) -> Option<()> {
    let mut reader = stream.try_clone().ok()?;
    if says.protocol != PROTOCOL_VERSION {
        let _: Option<ClientMessage> = read_message(&mut reader).ok()?;
        let mismatch = VersionMismatch {
            client: PROTOCOL_VERSION,
            daemon: says.protocol,
        };
        write_message(&mut stream, &DaemonMessage::Error(mismatch.into())).ok()?;
        return Some(());
    }
    daemon_handshake(&mut reader, &mut stream, &HostId(says.host.into())).ok()?;
    let ClientMessage::WatchTerminals(watch) = read_message(&mut reader).ok()?? else {
        return None;
    };
    let list = Terminals {
        request: Some(watch.request),
        terminals: Vec::new(),
        spaces: Vec::new(),
        backend: BackendInfo {
            id: "stand-in".into(),
            instance: None,
            version: None,
        },
        daemon_version: Some(says.version.into()),
    };
    write_message(&mut stream, &DaemonMessage::Terminals(list)).ok()
}

/// A Mac with an older Combine, as a setup or the guide leaves it, whose service is loaded.
struct Old {
    mac: Mac,
    socket: PathBuf,
}

impl Old {
    /// Everything but a daemon that answers.
    fn silent(version: &str, protocol: u32) -> Old {
        let mut mac = Mac::new();
        for name in ["combined", "combine"] {
            fs::create_dir_all(mac.home(BIN)).unwrap();
            program(&mac.home(BIN).join(name), version, protocol);
        }
        let starters = format!("{BIN}/combine-starters");
        mac.write(&format!("{starters}/github/plugin.json"), "old");
        mac.places.starters = vec![update::tree_hash(&mac.home(&starters)).unwrap()];
        mac.write(AGENT, &mac.service_text());
        mac.herdr_core("h/.local/bin/herdr-core", "0.1.23");
        mac.write(&format!("{DATA}/host.json"), &host_file(HOST));
        mac.write(".config/combine/trust.json", "{}");
        mac.write("project/.workspace/layout.json", "{}");
        let data = fs::Permissions::from_mode(0o700);
        fs::set_permissions(mac.home(DATA), data).unwrap();
        let socket = mac.home(DATA).join("combined.sock");
        let old = Old { mac, socket };
        old.job(Some(100));
        old.on("kill", &old.starts(200));
        old
    }

    /// With its daemon, which the new one follows once launchd's stand-in started that.
    fn new(version: &'static str, protocol: u32) -> Old {
        let old = Old::silent(version, protocol);
        let says = Says {
            protocol,
            version,
            host: HOST,
        };
        old.listen(says, NEW);
        old
    }

    /// Answers as `before` until the job started again, and then as `after`.
    fn listen(&self, before: Says, after: Says) {
        let listener = UnixListener::bind(&self.socket).unwrap();
        self.mac.answer("serves", "100");
        let started = self.mac.scratch.path().join("a/started");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let says = if started.exists() { &after } else { &before };
                answer(stream.unwrap(), says);
            }
        });
    }

    fn job_text(&self, pid: Option<u32>) -> String {
        let text = include_str!("fixtures/launchctl/macos-26-print-loaded.txt")
            .replace("/Users/runner", self.mac.places.home.to_str().unwrap());
        let line = pid.map_or(String::new(), |pid| format!("\tpid = {pid}\n"));
        assert!(text.contains("\tpid = 1445\n"));
        // As launchctl says it of a job without a process.
        let state = pid.map_or("\tstate = spawn scheduled\n", |_| "\tstate = running\n");
        text.replace("\tpid = 1445\n", &line)
            .replace("\tstate = running\n", state)
    }

    fn job(&self, pid: Option<u32>) {
        self.mac.answer("job", &self.job_text(pid));
    }

    /// What `launchctl` does when it is told to `kill` or `kickstart`.
    fn on(&self, verb: &str, script: &str) {
        self.mac.answer(&format!("on-{verb}"), script);
    }

    /// The script in which the job starts as `pid`.
    fn starts(&self, pid: u32) -> String {
        self.mac
            .answer(&format!("job-{pid}"), &self.job_text(Some(pid)));
        self.mac.answer(&format!("serves-{pid}"), &pid.to_string());
        format!("cat job-{pid} >job; cat serves-{pid} >serves; : >started\n")
    }

    /// The plan. It wrote nothing and only asked.
    fn plan(&self) -> Plan {
        let before = tree(&self.mac.places.home);
        let plan = update::plan(&self.mac.places);
        assert_eq!(tree(&self.mac.places.home), before, "it wrote something");
        assert_eq!(self.told(), Vec::<String>::new());
        plan
    }

    /// What launchd was told to do.
    fn told(&self) -> Vec<String> {
        let verbs = ["kill", "kickstart", "bootstrap", "bootout"];
        let calls = self.mac.calls().into_iter().filter(|call| {
            verbs
                .iter()
                .any(|verb| call.starts_with(&format!("launchctl {verb} ")))
        });
        calls.collect()
    }

    #[track_caller]
    fn stops(&self, code: &str) -> Plan {
        let plan = self.plan();
        assert_eq!(plan.plan, Kind::Stop, "{code}: {plan:?}");
        assert!(plan.steps.is_empty(), "{plan:?}");
        let found = plan.found.iter().any(|found| found.code == code);
        assert!(found, "{code}: {plan:?}");
        plan
    }

    fn run_id(&self, id: &str) -> (u8, Vec<Value>) {
        let mut out = Vec::new();
        let code = setup::run::run_update(Ok(self.mac.places.clone()), id, false, &mut out);
        (code, lines(&out))
    }

    fn run(&self) -> (u8, Vec<Value>) {
        self.run_id(&update::plan(&self.mac.places).id)
    }

    fn note(&self, version: &str) {
        let text = json!({"version": version, "target": "aarch64-apple-darwin"});
        self.mac.write(NOTE, &text.to_string());
    }

    /// Puts one of the archive's files in place.
    fn put(&self, name: &str) {
        let (from, to) = (
            self.mac.places.release.join(name),
            self.mac.home(BIN).join(name),
        );
        if from.is_dir() {
            let _ = fs::remove_dir_all(&to);
        }
        let copied = std::process::Command::new("/bin/cp")
            .arg("-R")
            .args([&from, &to])
            .status();
        assert!(copied.unwrap().success());
    }

    #[track_caller]
    fn updated(&self) {
        for name in ["combined", "combine"] {
            let path = self.mac.home(BIN).join(name);
            let release = self.mac.places.release.join(name);
            assert_eq!(fs::read(&path).unwrap(), fs::read(release).unwrap());
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        let hash = |dir: &Path| update::tree_hash(&dir.join("combine-starters")).unwrap();
        assert_eq!(hash(&self.mac.home(BIN)), hash(&self.mac.places.release));
        assert!(!self.mac.home(NOTE).exists());
        self.mac.tidy();
    }

    /// Everything but Combine's programs, starters and note.
    fn rest(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        let ours = ["combined", "combine", "combine-starters"];
        let ours = ours.map(|name| self.mac.home(BIN).join(name));
        let all = tree(&self.mac.places.home).into_iter();
        all.filter(|(path, _)| !ours.iter().any(|ours| path.starts_with(ours)))
            .filter(|(path, _)| *path != self.mac.home(APP_DATA) && *path != self.mac.home(NOTE))
            .map(|(path, (mode, _, _, bytes))| (path, (mode, bytes)))
            .collect()
    }
}

fn host_file(id: &str) -> String {
    json!({"version": 1, "host_id": id}).to_string()
}

#[track_caller]
fn failed(said: &(u8, Vec<Value>), step: &str) -> String {
    let last = said.1.last().unwrap();
    assert_eq!(
        (said.0, &last["type"], &last["step"]),
        (1, &json!("failed"), &json!(step)),
        "{said:?}"
    );
    last["found"].to_string()
}

fn target(mac: &Mac) -> String {
    format!("gui/{}/com.squashmerge.combined", mac.places.uid)
}

#[test]
fn updates_an_older_one() {
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    let before = old.rest();
    let plan = old.plan();
    assert_eq!(
        (plan.plan, &plan.steps[..]),
        (Kind::Update, &ALL[..]),
        "{plan:?}"
    );
    assert_eq!(plan.installed.as_deref(), Some("0.0.0"));
    let host = plan.host.as_ref().unwrap();
    assert_eq!((&host.socket, host.id.as_str()), (&old.socket, HOST));
    assert!(matches!(plan.herdr_core, Some(HerdrCore::Installed { .. })));
    assert_eq!(old.plan().id, plan.id);

    let (code, said) = old.run_id(&plan.id);
    assert_eq!(code, 0, "{said:?}");
    let steps: Vec<_> = said
        .iter()
        .filter(|line| line["type"] == "step")
        .map(|line| {
            (
                line["step"].as_str().unwrap(),
                line["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        steps,
        [
            ("replace", "running"),
            ("replace", "done"),
            ("restart", "running"),
            ("restart", "done")
        ]
    );
    let ready = said.last().unwrap();
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["host"], json!({"socket": old.socket, "id": HOST}));
    assert_eq!(ready["combine"], json!(old.mac.home(".local/bin/combine")));
    old.updated();
    // One signal, and nothing else of the Mac is another: no core was asked but its version.
    let kill = format!("launchctl kill SIGTERM {}", target(&old.mac));
    assert_eq!(old.told(), [kill]);
    assert_eq!(old.rest(), before);
    assert!(!old.mac.calls().iter().any(|call| call.starts_with("core ")));
    let plan = update::plan(&old.mac.places);
    assert_eq!(plan.plan, Kind::UpToDate, "{plan:?}");
}

#[test]
fn older_same_protocol() {
    let old = Old::new("0.0.0", PROTOCOL_VERSION);
    assert_eq!(old.plan().steps, ALL);
    let said = old.run();
    assert_eq!(said.0, 0, "{said:?}");
    old.updated();

    // A new process that still says the old version isn't the update's.
    let mut old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.mac.places.answer_limit = Duration::from_millis(500);
    let says = Says {
        version: "0.0.0",
        ..NEW
    };
    old.listen(says.clone(), says);
    let said = failed(&old.run(), "restart");
    assert!(said.contains("it is version 0.0.0"), "{said}");
    // It runs, so launchd does nothing more.
    assert!(!said.contains("launchd"), "{said}");

    // Nor is one of another host, or a daemon that isn't the job's process.
    let mut old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.mac.places.answer_limit = Duration::from_millis(500);
    let before = Says {
        version: "0.0.0",
        ..NEW
    };
    let after = Says {
        host: "3f2b8c1e-7a54-4d0b-9c3f-000000000000",
        ..NEW
    };
    old.listen(before.clone(), after);
    assert!(failed(&old.run(), "restart").contains("another host ID"));
    let mut old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.mac.places.answer_limit = Duration::from_millis(500);
    old.listen(before, NEW);
    old.on("kill", &format!("{}echo 201 >serves\n", old.starts(200)));
    assert!(failed(&old.run(), "restart").contains("another program answers"));
}

#[test]
fn up_to_date_and_newer() {
    let same = |version, protocol| {
        let old = Old::new(version, protocol);
        let plan = old.plan();
        assert!(plan.steps.is_empty() && plan.found.is_empty(), "{plan:?}");
        let (code, said) = old.run_id(&plan.id);
        assert_eq!((code, said.len(), &said[0]["type"]), (0, 1, &json!("plan")));
        assert_eq!(old.told(), Vec::<String>::new());
        plan.plan
    };
    // Other bytes of the same version are no update, nor are other starters.
    assert_eq!(same("0.0.1", PROTOCOL_VERSION), Kind::UpToDate);
    assert_eq!(same("0.0.2", PROTOCOL_VERSION), Kind::Newer);
    // From source: the version of the last release, and a higher protocol.
    assert_eq!(same("0.0.1", PROTOCOL_VERSION + 1), Kind::Newer);
    assert_eq!(same("0.0.0", PROTOCOL_VERSION + 1), Kind::Newer);

    let old = Old::new("0.0.1", PROTOCOL_VERSION);
    old.mac.write(".local/bin/combine-starters/mine", "x");
    assert_eq!(old.plan().plan, Kind::UpToDate);

    // One of the two programs, or only the daemon that runs.
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    program(
        &old.mac.home(".local/bin/combine"),
        "0.0.2",
        PROTOCOL_VERSION,
    );
    assert_eq!(old.plan().plan, Kind::Newer);
    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    let says = Says {
        version: "0.0.2",
        ..NEW
    };
    old.listen(says, NEW);
    assert_eq!(old.plan().plan, Kind::Newer);
}

/// A daemon that doesn't say how old it is may be the old one, whatever the files are.
#[test]
fn a_daemon_of_no_known_version_is_never_up_to_date() {
    for version in ["0.0.0", "0.0.1"] {
        for says_welcome in [false, true] {
            let mut old = Old::silent(version, PROTOCOL_VERSION);
            old.mac.places.limit = Duration::from_secs(2);
            let listener = UnixListener::bind(&old.socket).unwrap();
            old.mac.answer("serves", "100");
            std::thread::spawn(move || {
                let mut open = Vec::new();
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    if says_welcome {
                        let mut reader = stream.try_clone().unwrap();
                        let host = HostId(HOST.into());
                        let _ = daemon_handshake(&mut reader, &mut stream, &host);
                    }
                    open.push(stream);
                }
            });
            old.stops("unclear");
        }
        // One whose list has no version, or one that can't be read.
        let old = Old::silent(version, PROTOCOL_VERSION);
        let says = Says {
            version: "new",
            ..NEW
        };
        old.listen(says, NEW);
        old.stops("unclear");
    }
    // Which process it is isn't known.
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    fs::remove_file(old.mac.scratch.path().join("a/serves")).unwrap();
    old.stops("unclear");
}

#[test]
fn a_config_that_the_new_daemon_refuses_stops_the_plan() {
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    old.mac
        .answer("refused-config", "daemon.json has version 2, not 1\n");
    let plan = old.stops("daemon_config");
    let found = plan
        .found
        .iter()
        .find(|found| found.code == "daemon_config");
    assert!(found.unwrap().text.ends_with("has version 2, not 1"));
}

#[test]
fn only_restarts() {
    // The new files were put in by hand, and the old daemon still runs: of either protocol.
    for protocol in [PROTOCOL_VERSION - 1, PROTOCOL_VERSION] {
        let old = Old::new("0.0.0", protocol);
        for name in ["combined", "combine", "combine-starters"] {
            old.put(name);
        }
        let plan = old.plan();
        assert_eq!(
            (plan.plan, &plan.steps[..]),
            (Kind::Update, &[Step::Restart, Step::Host][..]),
            "{plan:?}"
        );
        let said = old.run();
        assert_eq!(said.0, 0, "{said:?}");
        old.updated();
    }
}

/// Takes `left` lines and then ends the run by a panic, as a kill at that point would.
struct Dies(usize);

impl Write for Dies {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0 == 0 {
            panic!("killed");
        }
        self.0 -= 1;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn finishes_an_update() {
    let finish = |old: &Old, at: &str| {
        let plan = update::plan(&old.mac.places);
        assert_eq!(plan.plan, Kind::FinishUpdate, "{at}: {plan:?}");
        assert!(plan.steps.contains(&Step::Restart), "{at}: {plan:?}");
        // The daemon may have started again meanwhile, so a second restart is told apart too.
        old.on("kill", &old.starts(300));
        let said = old.run_id(&plan.id);
        assert_eq!(said.0, 0, "{at}: {said:?}");
        old.updated();
    };
    // Before and after each step. The last lines come when the note is gone.
    for left in 0..3 {
        let old = Old::new("0.0.0", PROTOCOL_VERSION);
        let id = old.plan().id;
        let ended = catch_unwind(AssertUnwindSafe(|| {
            setup::run::run_update(Ok(old.mac.places.clone()), &id, false, &mut Dies(left))
        }));
        assert!(ended.is_err());
        finish(&old, &format!("after {left} lines"));
    }
    // Between two of the files, in their order.
    let stages: [&[&str]; 4] = [
        &[],
        &["combine-starters"],
        &["combine-starters", "combined"],
        &["combine-starters", "combined", "combine"],
    ];
    for there in stages {
        let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
        old.note("0.0.1");
        fs::remove_dir_all(old.mac.home(".local/bin/combine-starters")).unwrap();
        for name in there {
            old.put(name);
        }
        finish(&old, &format!("with {there:?}"));
    }
    // Another version's update began. Without a note a missing tree is no update's.
    let old = Old::new("0.0.0", PROTOCOL_VERSION);
    old.note("0.0.0");
    fs::remove_dir_all(old.mac.home(".local/bin/combine-starters")).unwrap();
    finish(&old, "another note");
    let old = Old::new("0.0.0", PROTOCOL_VERSION);
    fs::remove_dir_all(old.mac.home(".local/bin/combine-starters")).unwrap();
    old.stops("not_ours");
    // A program is never missing. What stops the plan doesn't hide that an update began.
    old.note("0.0.1");
    fs::remove_file(old.mac.home(".local/bin/combine")).unwrap();
    old.stops("not_ours");
    let plan = old.stops("update_unfinished");
    let text = &plan.found.last().unwrap().text;
    assert!(
        text.starts_with("an update to Combine 0.0.1 began"),
        "{text}"
    );
}

#[test]
fn the_old_stays_or_the_new_is_silent() {
    let mut old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    old.mac.places.stop_limit = Duration::from_millis(500);
    old.on("kill", "");
    let said = old.run();
    assert!(failed(&said, "restart").contains("old daemon didn't end"));
    assert_eq!(said.1.last().unwrap()["still_runs"], json!(true));
    assert_eq!(old.told().len(), 1, "a harder signal: {:?}", old.told());
    let plan = update::plan(&old.mac.places);
    assert_eq!(plan.plan, Kind::FinishUpdate, "{plan:?}");
    assert_eq!(plan.steps, [Step::Restart, Step::Host]);
    old.on("kill", &old.starts(200));
    assert_eq!(old.run().0, 0);
    old.updated();

    let mut old = Old::silent("0.0.0", PROTOCOL_VERSION - 1);
    old.mac.places.answer_limit = Duration::from_millis(500);
    old.mac
        .write("Library/Logs/combined.log", "exit 3: no core\n");
    let said = old.run();
    assert!(failed(&said, "restart").contains("nothing is at its socket"));
    assert_eq!(said.1.last().unwrap()["log"], json!(["exit 3: no core"]));
    assert!(old.mac.home(NOTE).exists());
    old.mac.tidy();
}

#[test]
fn the_restart_is_told_by_the_process_of_after_the_exchange() {
    // The old program was started again while the plan was looked at: that one isn't the new.
    let mut old = Old::new("0.0.0", PROTOCOL_VERSION);
    let id = old.plan().id;
    old.job(Some(150));
    old.mac.answer("serves", "150");
    old.mac.places.stop_limit = Duration::from_millis(500);
    old.on("kill", "");
    assert!(failed(&old.run_id(&id), "restart").contains("old daemon didn't end"));

    // A loaded job without KeepAlive ends and stays: it is asked for once.
    let old = Old::new("0.0.0", PROTOCOL_VERSION);
    old.mac.answer("job-none", &old.job_text(None));
    old.on("kill", "cat job-none >job; rm serves\n");
    old.on("kickstart", &old.starts(200));
    let said = old.run();
    assert_eq!(said.0, 0, "{said:?}");
    let target = target(&old.mac);
    let kick = format!("launchctl kickstart {target}");
    assert_eq!(
        old.told(),
        [format!("launchctl kill SIGTERM {target}"), kick]
    );
    old.updated();

    // One that launchd starts over and over has no process to end, and no daemon that answers.
    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.job(None);
    old.on("kickstart", &old.starts(200));
    let (socket, started) = (old.socket.clone(), old.mac.scratch.path().join("a/started"));
    std::thread::spawn(move || {
        assert!(wait_until(Duration::from_secs(60), || started.exists()));
        for stream in UnixListener::bind(socket).unwrap().incoming() {
            answer(stream.unwrap(), &NEW);
        }
    });
    let said = old.run();
    assert_eq!(said.0, 0, "{said:?}");
    assert_eq!(old.told(), [format!("launchctl kickstart {target}")]);
    old.updated();
}

/// The job as launchd gives it while the new daemon starts.
#[test]
fn only_an_idle_job_of_ours_is_started_once() {
    let old = |on_kill: &str| {
        let mut old = Old::silent("0.0.0", PROTOCOL_VERSION);
        // Room for several looks on a busy computer.
        old.mac.places.answer_limit = Duration::from_secs(8);
        old.mac.places.stop_limit = Duration::from_secs(2);
        old.mac.answer("job-none", &old.job_text(None));
        old.on("kill", on_kill);
        old
    };
    let kicks = |old: &Old| {
        let told = old.told().into_iter();
        told.filter(|call| call.contains("kickstart")).count()
    };
    // A process that can't be read, or isn't named, isn't none.
    for change in ["s/pid = .*/pid = ?/", "/pid = /d"] {
        let one = old(&format!("sed '{change}' job >j; mv j job\n"));
        let said = failed(&one.run(), "restart");
        assert!(
            said.contains("description of the service can't be read"),
            "{said}"
        );
        assert_eq!(kicks(&one), 0);
    }
    // Another job under our label is left alone.
    let one = old("sed 's/^\t\tserve$/\t\tother/' job-none >job\n");
    assert!(failed(&one.run(), "restart").contains("service changed"));
    assert_eq!(kicks(&one), 0);
    // launchd refuses.
    let one = old("cat job-none >job\n");
    one.on("kickstart", "exit 3\n");
    assert!(failed(&one.run(), "restart").contains("launchctl refused to start it"));
    assert_eq!(kicks(&one), 1);
    // It starts, and ends again.
    let one = old("cat job-none >job\n");
    let ends = "echo >>n; [ $(wc -l <n) -lt 2 ] || cat job-none >job";
    let starts = one.starts(200);
    one.on("kickstart", &format!("{starts}echo '{ends}' >last-print\n"));
    assert!(failed(&one.run(), "restart").contains("it ended again"));
    assert_eq!(kicks(&one), 1);
}

#[test]
fn unloaded_meanwhile() {
    let old = Old::silent("0.0.0", PROTOCOL_VERSION);
    old.note("0.0.1");
    old.put("combined");
    fs::remove_file(old.mac.scratch.path().join("a/job")).unwrap();
    let plan = old.stops("service_not_loaded");
    let found = plan
        .found
        .iter()
        .find(|found| found.code == "service_not_loaded");
    let command = found.unwrap().command.as_ref().unwrap();
    let file = old.mac.home(AGENT);
    assert!(command.starts_with("launchctl bootstrap gui/"), "{command}");
    assert!(command.contains(file.to_str().unwrap()), "{command}");
    old.job(Some(100));
    assert_eq!(old.plan().plan, Kind::FinishUpdate);
    // While it is told to end.
    old.on("kill", "rm job\n");
    assert!(failed(&old.run(), "restart").contains("isn't loaded"));
    assert!(old.mac.home(NOTE).exists());
}

#[test]
fn core_unfit_for_update() {
    let core = |old: &Old, version| {
        old.mac.herdr_core("h/.local/bin/herdr-core", version);
    };
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    core(&old, "0.1.22");
    let plan = old.stops("core_too_old");
    assert!(plan.found[0].command.is_some(), "{plan:?}");
    fs::remove_file(old.mac.home(".local/bin/herdr-core")).unwrap();
    old.stops("core_not_found");
    core(&old, "0.1.23");
    let config = |socket: &Path| {
        let config = json!({"version": 1, "herdr_core_socket": socket});
        old.mac
            .write(".config/combine/daemon.json", &config.to_string());
    };
    config(&old.mac.home(".local/state/herdr-core/other/other.sock"));
    old.stops("other_core");
    config(&old.mac.home(".local/state/herdr-core/default/default.sock"));
    assert_eq!(old.plan().plan, Kind::Update);
    old.mac.shell_env("export HC_SESSION=x");
    old.stops("other_core");
}

#[test]
fn switched_off_update() {
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    old.mac.answer("switch", "status 2\n");
    old.stops("switched_off");
    old.mac.answer("switch", "status 9\n");
    old.stops("unclear");
    old.mac.answer("switch", "status 1\n");
    let off = include_str!("fixtures/launchctl/macos-26-print-disabled-off.txt");
    old.mac.answer("disabled", off);
    old.stops("service_disabled");
}

#[test]
fn not_ours() {
    let with = |change: &dyn Fn(&Mac), code: &str| {
        let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
        change(&old.mac);
        old.stops(code);
    };
    let starters = ".local/bin/combine-starters";
    with(
        &|mac| mac.write(&format!("{starters}/github/mine.txt"), "x"),
        "not_ours",
    );
    with(
        &|mac| mac.write(&format!("{starters}/github/plugin.json"), "x"),
        "not_ours",
    );
    with(
        &|mac| fs::create_dir(mac.home(starters).join("jira")).unwrap(),
        "not_ours",
    );
    with(
        &|mac| {
            let link = mac.home(starters).join("github/link");
            std::os::unix::fs::symlink("plugin.json", link).unwrap();
        },
        "not_ours",
    );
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
        with(
            &|mac| {
                let old = mac.home(&at);
                let mode = fs::Permissions::from_mode(0o644);
                fs::set_permissions(old, mode).unwrap();
            },
            "not_ours",
        );
        with(
            &|mac| program(&mac.scratch.path().join("opt").join(name), "0.0.0", 1),
            "not_ours",
        );
    }
    for text in ["mine", r#"{"version":"0.0.1","target":"x","more":1}"#] {
        with(&|mac| mac.write(NOTE, text), "update_note");
    }

    // A script that would pass the question on is not even asked.
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    let asked = old.mac.scratch.path().join("asked");
    let text = format!(
        "#! /bin/sh\n: >'{}'\necho 'combine 0.0.0 (protocol 1)'\n",
        asked.display()
    );
    write_executable(&old.mac.home(".local/bin/combine"), &text);
    old.stops("not_ours");
    assert!(!asked.exists());

    // Nothing is there at all.
    let mac = Mac::new();
    let plan = update::plan(&mac.places);
    assert_eq!(
        (plan.plan, plan.found[0].code),
        (Kind::Stop, "not_installed")
    );
}

#[test]
fn edited_service() {
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    let stock = old.mac.service_text();
    let edited = stock.replace("<key>KeepAlive</key>", "<!-- mine --><key>KeepAlive</key>");
    old.mac.write(AGENT, &edited);
    old.stops("service_file");
    old.mac.write(AGENT, &stock);
    assert_eq!(old.plan().plan, Kind::Update);
    // The file is the stock one again, but the loaded job is of an edit.
    let job = old.job_text(Some(100));
    for (from, to) in [
        ("\t\tserve\n", "\t\tserve\n\t\t--config\n\t\t/other.json\n"),
        ("\t\tOSLogRateLimit => 64\n", "\t\tHC_SESSION => other\n"),
        ("\t\tOSLogRateLimit => 64\n", "\t\tPATH => /other\n"),
    ] {
        assert!(job.contains(from));
        old.mac.answer("job", &job.replace(from, to));
        old.stops("service_loaded");
    }
}

#[test]
fn another_daemon() {
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    old.mac.answer("serves", "101");
    old.stops("another_daemon");
    // The job has no process, and somebody answers.
    old.mac.answer("serves", "100");
    old.job(None);
    old.stops("another_daemon");

    let old = Old::new("0.0.0", PROTOCOL_VERSION);
    let host = format!("{DATA}/host.json");
    old.mac
        .write(&host, &host_file("3f2b8c1e-7a54-4d0b-9c3f-000000000000"));
    old.stops("another_daemon");
    fs::remove_file(old.mac.home(&host)).unwrap();
    old.stops("another_daemon");
    old.mac.write(&host, "{}");
    old.stops("unclear");
}

#[test]
fn own_socket() {
    let mut old = Old::silent("0.0.0", PROTOCOL_VERSION - 1);
    let data = old.mac.scratch.path().join("d");
    fs::create_dir(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(data.join("host.json"), host_file(HOST)).unwrap();
    fs::remove_file(old.mac.home(DATA).join("host.json")).unwrap();
    let config = json!({"version": 1, "data_dir": data});
    old.mac
        .write(".config/combine/daemon.json", &config.to_string());
    old.socket = data.join("combined.sock");
    old.on("kill", &old.starts(200));
    let says = Says {
        protocol: PROTOCOL_VERSION - 1,
        ..NEW
    };
    old.listen(says, NEW);
    assert_eq!(old.plan().host.unwrap().socket, old.socket);
    let said = old.run();
    assert_eq!(said.0, 0, "{said:?}");
    old.updated();
}

#[test]
fn from_source() {
    // The archive's own starters count as well as a release's.
    let old = Old::new("0.0.1", PROTOCOL_VERSION - 1);
    old.put("combine-starters");
    let said = old.run();
    assert_eq!(said.0, 0, "{said:?}");
    old.updated();
}

#[test]
fn locked_or_changed_since() {
    let old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
    let id = old.plan().id;
    let lock = old.mac.home(".local/bin/.combine-install.lock");
    let nothing = |id: &str, kind: &str| {
        let before = tree(&old.mac.places.home);
        let (code, said) = old.run_id(id);
        assert_eq!((code, said.len(), &said[0]["plan"]), (0, 1, &json!(kind)));
        assert_eq!(tree(&old.mac.places.home), before, "something was written");
        assert_eq!(old.told(), Vec::<String>::new());
    };
    fs::create_dir(&lock).unwrap();
    assert_eq!(old.plan().plan, Kind::Locked);
    nothing(&id, "locked");
    fs::remove_dir(&lock).unwrap();
    // Another program of the same version.
    let path = old.mac.home(".local/bin/combine");
    let text = fs::read_to_string(&path).unwrap() + "# another\n";
    write_executable(&path, &text);
    nothing(&id, "update");
    assert_ne!(old.plan().id, id);
}

/// Each file is compared with the plan once more right before it is replaced.
#[test]
fn changed_right_before_it_is_replaced() {
    let starters = "combine-starters/github/plugin.json";
    for (name, replaced) in [(starters, vec![]), ("combine", vec!["combined"])] {
        let mut old = Old::new("0.0.0", PROTOCOL_VERSION - 1);
        // An Intel archive has a last question, after the files were read: the second is the run's
        // under the lock, once this plan and the run's first look asked theirs.
        old.mac.places.target = "x86_64-apple-darwin".into();
        old.mac.answer("arm64", "0\n");
        let id = old.plan().id;
        old.mac.answer(
            "when-asked",
            &format!("if [ -f once ]; then echo '# mine' >>../h/{BIN}/{name}; fi; : >once\n"),
        );
        let mine = old.mac.home(BIN).join(name);
        let text = fs::read_to_string(&mine).unwrap() + "# mine\n";
        assert!(failed(&old.run_id(&id), "replace").contains("changed meanwhile"));
        assert_eq!(fs::read_to_string(&mine).unwrap(), text, "it was replaced");
        for name in ["combined", "combine"] {
            let same = fs::read(old.mac.home(BIN).join(name)).unwrap()
                == fs::read(old.mac.places.release.join(name)).unwrap();
            assert_eq!(same, replaced.contains(&name), "{name}");
        }
        // They were moved aside and back.
        let text = fs::read_to_string(old.mac.home(BIN).join(starters)).unwrap();
        assert_eq!(text.starts_with("old"), name == starters, "{text}");
        assert_eq!(old.told(), Vec::<String>::new());
        old.mac.tidy();
    }
}
