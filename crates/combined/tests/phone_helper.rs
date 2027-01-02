#![cfg(feature = "test-support")]
//! The adapter that runs `combine-try`, against a stand-in script that speaks its frames. No simulator
//! and no Xcode is asked for anything.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use combine_protocol::{TryAnswer, TryAsk, TrySaid};
use combined::adapters::phone_helper::{phone_folder, TryHelper};
use combined::ports::{FromHelper, NoPhoneHelper, PhoneHelper, RunningHelper, Swept};
use combined::testing::{wait_until, write_executable, ShortTempDir, ANSWER_WAIT};

/// `here` is its folder. What it does is in `here/how`; what it was given is written to `here/given`.
const STAND_IN: &str = r#"#!/usr/bin/python3 -I
import json, os, signal, socket, struct, subprocess, sys, time
here = os.path.dirname(os.path.abspath(__file__))
with open(here + "/how") as file:
    how = file.read()
with open(here + "/given", "w") as file:
    json.dump({"args": sys.argv[1:], "env": dict(os.environ), "leads": os.getpgid(0) == os.getpid(), "pid": os.getpid()}, file)
print("a line for the log", file=sys.stderr, flush=True)
if sys.argv[1] == "sweep":
    while how == "hangs":
        time.sleep(0.05)
    sys.exit(int(how))
line = socket.socket(fileno=0)
def say(said, kind=1):
    said = said if kind == 2 else json.dumps(said).encode()
    line.sendall(struct.pack(">IB", len(said) + 1, kind) + said)
def whole(length):
    got = b""
    while len(got) < length:
        part = line.recv(length - len(got))
        if not part:
            return None
        got += part
    return got
if how == "deaf, its line held":
    subprocess.Popen(["/bin/sleep", "100"], stdin=line)
say({"type": "hello", "version": "1.0"})
if how.startswith("nonsense"):
    say({"type": "sings"})
while "deaf" in how:
    time.sleep(0.05)
while True:
    head = whole(4)
    if head is None:
        open(here + "/left", "w").close()
        sys.exit(0)
    asked = json.loads(whole(struct.unpack(">I", head)[0])[1:])
    if asked["ask"]["type"] == "picture":
        say({"type": "answer", "id": asked["id"], "answer": {"type": "picture", "width": 2, "height": 3, "app_running": True}})
        say(struct.pack(">Q", asked["id"]) + b"jpeg", 2)
    elif asked["ask"]["type"] == "stop":
        say({"type": "answer", "id": asked["id"], "answer": {"type": "ended"}})
        sys.exit(7)
"#;

struct Rig {
    dir: ShortTempDir,
}

impl Rig {
    fn new(how: &str) -> Rig {
        let rig = Rig {
            dir: ShortTempDir::new(),
        };
        write_executable(&rig.path("combine-try"), STAND_IN);
        fs::write(rig.path("how"), how).unwrap();
        rig
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn helper(&self, sweep_limit: Duration) -> TryHelper {
        TryHelper::new(
            self.path("combine-try"),
            self.path("try"),
            self.path("home"),
            sweep_limit,
        )
    }

    fn start(&self) -> (Box<dyn RunningHelper>, Receiver<FromHelper>) {
        let (tell, heard) = mpsc::channel();
        let tell = Box::new(move |it| {
            let _ = tell.send(it);
        });
        let running = self.helper(ANSWER_WAIT).start(tell);
        let running = running.unwrap_or_else(|_| panic!("it didn't start"));
        let hello = TrySaid::Hello {
            version: "1.0".into(),
        };
        assert_eq!(next(&heard), FromHelper::Said(hello));
        (running, heard)
    }

    fn given(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.path("given")).unwrap()).unwrap()
    }

    /// As a test that was killed leaves one.
    fn leave_a_folder(&self) {
        fs::create_dir_all(self.path("try/0123456789abcdef")).unwrap();
    }
}

fn next(heard: &Receiver<FromHelper>) -> FromHelper {
    heard.recv_timeout(ANSWER_WAIT).expect("it said nothing")
}

fn assert_silent(heard: &Receiver<FromHelper>) {
    let soon = Duration::from_secs(1);
    assert!(heard.recv_timeout(soon).is_err(), "after its end");
}

#[test]
fn it_is_asked_and_heard_until_its_end() {
    let rig = Rig::new("");
    let (running, heard) = rig.start();
    running.ask(4, TryAsk::Picture {});
    let answer = TryAnswer::Picture {
        width: 2,
        height: 3,
        app_running: true,
    };
    assert_eq!(
        next(&heard),
        FromHelper::Said(TrySaid::Answer { id: 4, answer })
    );
    let jpeg = b"jpeg".to_vec();
    assert_eq!(next(&heard), FromHelper::Picture { number: 4, jpeg });
    running.ask(5, TryAsk::Stop {});
    let answer = TryAnswer::Ended {};
    assert_eq!(
        next(&heard),
        FromHelper::Said(TrySaid::Answer { id: 5, answer })
    );
    assert_eq!(next(&heard), FromHelper::Closed);
    assert_eq!(next(&heard), FromHelper::Gone { code: Some(7) });
    running.ask(6, TryAsk::Stop {});
    running.kill();
    assert_silent(&heard);
}

#[test]
fn it_gets_little_and_leads_its_own_group() {
    let rig = Rig::new("");
    let (_running, _heard) = rig.start();
    let given = rig.given();
    let folder = rig.path("try").display().to_string();
    assert_eq!(
        given["args"],
        serde_json::json!(["run", "--folder", folder])
    );
    assert_eq!(given["leads"], true);
    let env = given["env"].as_object().unwrap();
    let may = ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "PATH"];
    // macOS and its Python add some of their own to a program's: what counts is that none is from here.
    for (name, value) in env {
        let of_macos = name == "LC_CTYPE" || name == "__CF_USER_TEXT_ENCODING";
        let from_here = std::env::var(name).is_ok_and(|here| value == here.as_str());
        assert!(
            may.contains(&name.as_str()) || of_macos || !from_here,
            "{name}"
        );
    }
    assert!(std::env::var("CARGO_PKG_NAME").is_ok());
    assert!(!env.contains_key("CARGO_PKG_NAME"));
    assert_eq!(env["HOME"], rig.path("home").display().to_string());
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&rig.path("try")), 0o700);
    assert_eq!(mode(&rig.path("try/log")), 0o600);
    let log = || fs::read_to_string(rig.path("try/log")).unwrap();
    assert!(log().contains("a line for the log"));
}

#[test]
fn the_log_begins_anew_when_it_is_long() {
    let rig = Rig::new("");
    fs::create_dir(rig.path("try")).unwrap();
    fs::write(rig.path("try/log"), vec![b'x'; (1 << 20) + 1]).unwrap();
    let _running = rig.start();
    assert!(fs::metadata(rig.path("try/log")).unwrap().len() < 1_000);
}

/// As when the daemon ends: the helper cleans up by itself, and nobody waits for it.
#[test]
fn who_lets_go_of_it_ends_it() {
    let rig = Rig::new("");
    let (running, heard) = rig.start();
    drop(running);
    assert_eq!(next(&heard), FromHelper::Closed);
    assert_eq!(next(&heard), FromHelper::Gone { code: Some(0) });
    assert!(rig.path("left").exists());
    assert_silent(&heard);
}

#[test]
fn one_that_says_nonsense_is_let_go() {
    let rig = Rig::new("nonsense");
    let (running, heard) = rig.start();
    assert_eq!(next(&heard), FromHelper::Closed);
    assert_eq!(next(&heard), FromHelper::Gone { code: Some(0) });
    drop(running);
}

#[test]
fn one_that_hears_nothing_is_ended_by_force_alone() {
    let rig = Rig::new("deaf");
    let (running, heard) = rig.start();
    running.ask(1, TryAsk::Stop {});
    running.close();
    assert_eq!(next(&heard), FromHelper::Closed);
    assert_silent(&heard);
    running.kill();
    assert_eq!(next(&heard), FromHelper::Gone { code: None });
}

/// The daemon is told of the broken line while the program still runs, and can end it then.
#[test]
fn one_that_says_nonsense_and_stays_is_told_of() {
    let rig = Rig::new("nonsense, deaf");
    let (running, heard) = rig.start();
    assert_eq!(next(&heard), FromHelper::Closed);
    assert_silent(&heard);
    running.kill();
    assert_eq!(next(&heard), FromHelper::Gone { code: None });
}

#[test]
fn a_killed_ones_end_is_told_though_another_program_has_its_line() {
    let rig = Rig::new("deaf, its line held");
    let (running, heard) = rig.start();
    running.kill();
    assert_eq!(next(&heard), FromHelper::Closed);
    assert_eq!(next(&heard), FromHelper::Gone { code: None });
    // The other one is of its group.
    let group = format!("-{}", rig.given()["pid"]);
    let ended = std::process::Command::new("/bin/kill")
        .args(["-9", "--", &group])
        .output();
    assert!(ended.unwrap().status.success(), "it still had the line");
}

#[test]
fn without_a_program_there_is_no_helper() {
    let rig = Rig::new("");
    fs::remove_file(rig.path("combine-try")).unwrap();
    let helper = rig.helper(ANSWER_WAIT);
    assert!(matches!(helper.start(Box::new(|_| {})), Err(NoPhoneHelper)));
    assert_eq!(helper.sweep(), Swept::Clean, "nothing was ever there");
    rig.leave_a_folder();
    assert_eq!(helper.sweep(), Swept::Left);
}

#[test]
fn a_sweep_says_whether_anything_is_left() {
    for (how, left) in [
        ("0", Swept::Clean),
        ("1", Swept::Left),
        ("2", Swept::Left),
        ("3", Swept::Left),
    ] {
        let rig = Rig::new(how);
        rig.leave_a_folder();
        assert_eq!(rig.helper(ANSWER_WAIT).sweep(), left, "{how}");
        assert_eq!(rig.given()["args"][0], "sweep");
    }
    // Where there is no test's folder no program is started.
    let rig = Rig::new("1");
    fs::create_dir(rig.path("try")).unwrap();
    fs::write(rig.path("try/log"), "").unwrap();
    assert_eq!(rig.helper(ANSWER_WAIT).sweep(), Swept::Clean);
    assert!(!rig.path("given").exists());
}

#[test]
fn a_sweep_that_hangs_is_given_up() {
    let rig = Rig::new("hangs");
    rig.leave_a_folder();
    let begun = Instant::now();
    // Long enough for it to begin on a busy host.
    let limit = Duration::from_secs(10);
    assert_eq!(rig.helper(limit).sweep(), Swept::Left);
    assert!(begun.elapsed() >= limit);
    let pid = rig.given()["pid"].to_string();
    let is_gone = wait_until(ANSWER_WAIT, || {
        let found = std::process::Command::new("/bin/kill")
            .args(["-0", &pid])
            .output();
        !found.unwrap().status.success()
    });
    assert!(is_gone);
}

#[test]
fn each_daemon_has_a_folder_of_its_own_without_a_space() {
    let home = Path::new("/Users/me");
    let folder = |data: &str| phone_folder(home, Path::new(data));
    let one = folder("/Users/me/Library/Application Support/combined");
    let name = one.file_name().unwrap().to_str().unwrap();
    assert_eq!(one.parent(), Some(&*home.join(".local/state/combine/try")));
    assert_eq!(name.len(), 16);
    assert!(name.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_ne!(one, folder("/tmp/other"));
    assert_eq!(
        one,
        folder("/Users/me/Library/Application Support/combined")
    );
}
