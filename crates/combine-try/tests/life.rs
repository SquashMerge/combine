//! A phone's life with stand-ins for Apple's programs (support/standin.py). The test is the daemon: it
//! starts the helper as that will, and holds the other end of its sockets.

use std::fs;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    read_try_frame, write_try_frame, TryAnswer, TryAsk, TryFailure, TryFrame, TryMissing,
    TryRequest, TrySaid, TryScheme, TryStep,
};
use serde_json::Value;

const HELPER: &str = env!("CARGO_BIN_EXE_combine-try");
const LONG: Duration = Duration::from_secs(60);

fn until(what: impl Fn() -> bool) {
    let end = Instant::now() + LONG;
    while !what() {
        assert!(Instant::now() < end, "it took too long");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The Python itself. macOS's `/usr/bin/python3` only looks for one, by `DEVELOPER_DIR`, and the
/// helper sets that to the stand-in's.
fn python() -> String {
    let args = ["-I", "-c", "import sys; print(sys.executable)"];
    let said = Command::new("/usr/bin/python3")
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(said.stdout).unwrap().trim().to_owned()
}

/// A host of its own, with its home, its helper's folder and the stand-ins.
struct Scene {
    dir: PathBuf,
}

impl Scene {
    fn new() -> Scene {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "combine-try-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = fs::canonicalize(std::env::temp_dir()).unwrap().join(name);
        for part in ["home", "sim/developer/usr/bin", "tools", "Try.app"] {
            fs::create_dir_all(dir.join(part)).unwrap();
        }
        fs::write(dir.join("sim/developer/usr/bin/simctl"), "").unwrap();
        let python = python();
        let standin = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/standin.py");
        for tool in ["xcode-select", "xcodebuild", "xcrun", "sips", "df"] {
            let path = dir.join("tools").join(tool);
            let (script, folder) = (standin.display(), dir.join("sim"));
            let text = format!(
                "#!/bin/sh\nexec '{python}' -I -B '{script}' '{}' {tool} \"$@\"\n",
                folder.display()
            );
            fs::write(&path, text).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let scene = Scene { dir };
        scene.write_info("iPhoneSimulator");
        fs::write(scene.app().join("Try"), "program").unwrap();
        scene
    }

    fn app(&self) -> PathBuf {
        self.dir.join("Try.app")
    }

    fn write_info(&self, platform: &str) {
        let text = format!(
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Try</string>\
             <key>CFBundleIdentifier</key><string>test.try</string><key>CFBundleSupportedPlatforms</key>\
             <array><string>{platform}</string></array></dict></plist>"
        );
        fs::write(self.app().join("Info.plist"), text).unwrap();
    }

    fn folders(&self) -> PathBuf {
        self.dir.join("data/try")
    }

    fn put(&self, what: &str) {
        fs::write(self.dir.join("sim").join(what), "").unwrap();
    }

    fn take(&self, what: &str) {
        fs::remove_file(self.dir.join("sim").join(what)).unwrap();
    }

    fn command(&self, what: &str, limits: &str) -> Command {
        let mut command = Command::new(HELPER);
        command
            .args([what, "--folder"])
            .arg(self.folders())
            .env_clear();
        command
            .env("HOME", self.dir.join("home"))
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("SIMCTL_CHILD_SECRET", "x")
            .env("COMBINE_TRY_TOOLS", self.dir.join("tools"))
            .env(
                "COMBINE_TRY_LIMITS",
                format!("settle=100,look=200,{limits}"),
            );
        command
    }

    fn helper(&self, limits: &str) -> Helper {
        let (ours, its) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(LONG)).unwrap();
        let child = self
            .command("run", limits)
            .stdin(Stdio::from(OwnedFd::from(its)))
            .spawn()
            .unwrap();
        let mut helper = Helper {
            child,
            socket: Some(ours),
            next: 0,
            heard: Vec::new(),
        };
        let hello = helper.hear().unwrap();
        assert_eq!(
            hello,
            TrySaid::Hello {
                version: env!("CARGO_PKG_VERSION").into()
            }
        );
        helper
    }

    fn sweep(&self) -> bool {
        self.command("sweep", "").status().unwrap().success()
    }

    /// What the stand-ins were called with.
    fn calls(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.dir.join("sim/calls")).unwrap_or_default();
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// Each call of `simctl` in a set: the set and the words after it.
    fn simctl(&self) -> Vec<(String, Vec<String>)> {
        let of_one = |call: Value| {
            let args: Vec<String> = serde_json::from_value(call["args"].clone()).ok()?;
            match args.as_slice() {
                [first, flag, set, rest @ ..] if first == "simctl" && flag == "--set" => {
                    Some((set.clone(), rest.to_vec()))
                }
                _ => None,
            }
        };
        self.calls().into_iter().filter_map(of_one).collect()
    }

    fn called(&self, command: &str) -> usize {
        self.simctl()
            .iter()
            .filter(|(_, args)| args[0] == command)
            .count()
    }

    fn left(&self) -> Vec<PathBuf> {
        match fs::read_dir(self.folders()) {
            Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("{error}"),
        }
    }

    /// The phone, its folders and its app are gone, and no call went anywhere else.
    fn assert_nothing_left(&self) {
        assert_eq!(self.left(), Vec::<PathBuf>::new());
        let logs = self.dir.join("home/Library/Logs/CoreSimulator");
        assert_eq!(fs::read_dir(logs).map_or(0, Iterator::count), 0);
        let mine = self.folders();
        for (set, args) in self.simctl() {
            assert!(Path::new(&set).starts_with(&mine), "{set}");
            assert!(
                !args.iter().any(|arg| arg == "booted" || arg == "all"),
                "{args:?}"
            );
        }
        until(|| !self.runs("phones.json"));
    }

    /// Whether a program of this scene runs with these words in its command.
    fn runs(&self, words: &str) -> bool {
        let text = self.dir.display().to_string();
        let said = Command::new("/bin/ps")
            .args(["-A", "-ww", "-o", "command="])
            .output()
            .unwrap();
        String::from_utf8_lossy(&said.stdout)
            .lines()
            .any(|line| line.contains(&text) && line.contains(words))
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        // The stand-ins end by themselves.
        self.put("all-end");
        thread::sleep(Duration::from_millis(100));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Helper {
    child: Child,
    socket: Option<UnixStream>,
    next: u64,
    /// What it said besides the answers.
    heard: Vec<TrySaid>,
}

impl Helper {
    fn hear(&mut self) -> Option<TrySaid> {
        match read_try_frame(self.socket.as_mut().unwrap()).unwrap()? {
            TryFrame::Message(bytes) => Some(serde_json::from_slice(&bytes).unwrap()),
            TryFrame::Picture(_) => panic!("a picture nobody asked for"),
        }
    }

    fn send(&mut self, ask: TryAsk) -> u64 {
        self.next += 1;
        let request = TryRequest { id: self.next, ask };
        let frame = TryFrame::Message(serde_json::to_vec(&request).unwrap());
        write_try_frame(self.socket.as_mut().unwrap(), &frame).unwrap();
        self.next
    }

    fn answer(&mut self, number: u64) -> TryAnswer {
        loop {
            match self.hear().expect("it closed before it answered") {
                TrySaid::Answer { id, answer } if id == number => return answer,
                other => self.heard.push(other),
            }
        }
    }

    fn ask(&mut self, ask: TryAsk) -> TryAnswer {
        let number = self.send(ask);
        self.answer(number)
    }

    fn start(&mut self) -> String {
        match self.ask(TryAsk::Start {
            model: None,
            scheme: None,
        }) {
            TryAnswer::Started { phone, .. } => phone,
            other => panic!("{other:?}"),
        }
    }

    fn open(&mut self, app: &Path) -> TryAnswer {
        self.ask(TryAsk::Open {
            app: app.display().to_string(),
            args: Vec::new(),
        })
    }

    fn opened(&mut self, app: &Path) -> String {
        match self.open(app) {
            TryAnswer::Opened { bundle, sha256, .. } if bundle == "test.try" => sha256,
            other => panic!("{other:?}"),
        }
    }

    fn picture(&mut self) -> (u32, u32, bool) {
        let TryAnswer::Picture {
            width,
            height,
            app_running,
        } = self.ask(TryAsk::Picture {})
        else {
            panic!("no picture")
        };
        let frame = read_try_frame(self.socket.as_mut().unwrap()).unwrap();
        assert_eq!(
            frame,
            Some(TryFrame::Picture(format!("{width}x{height}").into_bytes()))
        );
        (width, height, app_running)
    }

    /// Waits until it is gone. All it said by then is in `heard`.
    fn ended(&mut self) -> bool {
        if self.socket.is_some() {
            while let Some(said) = self.hear() {
                self.heard.push(said);
            }
        }
        self.child.wait().unwrap().success()
    }

    fn why(&self) -> &str {
        let ending = self.heard.iter().find_map(|said| match said {
            TrySaid::Ending { why } => Some(why.as_str()),
            _ => None,
        });
        ending.expect("it didn't say why it ends")
    }

    fn stop(&mut self) {
        assert_eq!(self.ask(TryAsk::Stop {}), TryAnswer::Ended {});
        assert!(self.ended());
    }

    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.socket = None;
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.socket = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn code(answer: &TryAnswer) -> TryFailure {
    match answer {
        TryAnswer::Failed { code, .. } => *code,
        other => panic!("{other:?}"),
    }
}

// What it does.

#[test]
fn a_phone_from_its_start_to_its_stop() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    let TryAnswer::Looked { xcode, systems, .. } = helper.ask(TryAsk::Look {}) else {
        panic!()
    };
    assert_eq!((xcode.version.as_str(), systems.len()), ("27.3", 2));
    assert_eq!(systems[1].models, ["iPhone 17", "iPhone 18 Pro"]);

    let started = helper.ask(TryAsk::Start {
        model: None,
        scheme: Some(TryScheme::Dark),
    });
    let TryAnswer::Started {
        phone,
        model,
        system,
    } = started
    else {
        panic!("{started:?}")
    };
    assert_eq!((model.as_str(), system.as_str()), ("iPhone 17", "iOS 27.3"));
    let steps: Vec<_> = helper
        .heard
        .iter()
        .filter_map(|said| {
            if let TrySaid::Step { what, .. } = said {
                Some(*what)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(steps, [TryStep::Making, TryStep::Starting]);

    let args = vec!["--one".to_owned(), "two words".to_owned()];
    let opened = helper.ask(TryAsk::Open {
        app: scene.app().display().to_string(),
        args,
    });
    assert!(matches!(opened, TryAnswer::Opened { .. }), "{opened:?}");
    assert_eq!(helper.picture(), (402, 874, true));
    let mut printed = String::new();
    until(|| {
        let whole = scene.left()[0].join(format!("phones/{phone}/data/tmp/combine-test-1.log"));
        fs::read_to_string(whole).is_ok_and(|text| text.ends_with('\n'))
    });
    let TryAnswer::Log { text, next, more } = helper.ask(TryAsk::Log { from: 0 }) else {
        panic!()
    };
    printed.push_str(&text);
    assert_eq!(
        (printed.as_str(), next, more),
        ("started with --one two words\n", text.len() as u64, false)
    );

    let mode = fs::metadata(&scene.left()[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    helper.stop();
    scene.assert_nothing_left();
    assert!(scene
        .simctl()
        .iter()
        .any(|(_, args)| args[..] == ["ui", &phone, "appearance", "dark"]));
}

#[test]
fn a_newer_build_opens_in_the_same_phone() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    helper.start();
    let first = helper.opened(&scene.app());
    assert_eq!(
        helper.opened(&scene.app()),
        first,
        "the same build has the same hash"
    );
    fs::write(scene.app().join("Try"), "another program").unwrap();
    assert_ne!(helper.opened(&scene.app()), first);
    assert_eq!((scene.called("create"), scene.called("terminate")), (1, 2));
    assert!(helper.picture().2);
    helper.stop();
    scene.assert_nothing_left();
}

#[test]
fn an_app_that_ends_as_it_opens_keeps_the_phone() {
    let scene = Scene::new();
    let mut helper = scene.helper("settle=5000");
    helper.start();
    for (how, words) in [
        ("app-quits-as-it-opens", "its last words"),
        ("app-quits", "started with"),
    ] {
        scene.put(how);
        let answer = helper.open(&scene.app());
        assert_eq!(code(&answer), TryFailure::AppEnded);
        let TryAnswer::Failed {
            printed: Some(printed),
            ..
        } = answer
        else {
            panic!("{answer:?}")
        };
        assert!(printed.contains(words), "{printed}");
        scene.take(how);
    }
    helper.opened(&scene.app());
    assert_eq!(scene.called("create"), 1);
    helper.stop();
    scene.assert_nothing_left();
}

#[test]
fn an_app_that_ends_later_is_told() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    let phone = helper.start();
    helper.opened(&scene.app());
    let state = scene.left()[0].join("phones/phones.json");
    fs::write(state, format!("{{\"{phone}\": [\"Booted\", 0]}}")).unwrap();
    while !helper.heard.contains(&TrySaid::AppEnded {}) {
        let said = helper.hear().unwrap();
        helper.heard.push(said);
    }
    assert!(!helper.picture().2);
    helper.stop();
    scene.assert_nothing_left();
}

#[test]
fn what_is_no_app_for_the_simulator_is_refused() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    assert_eq!(
        code(&helper.open(&scene.app())),
        TryFailure::NotNow,
        "there is no phone yet"
    );
    helper.start();
    assert_eq!(
        code(&helper.open(Path::new("/none.app"))),
        TryFailure::NoApp
    );
    assert_eq!(code(&helper.open(Path::new("Try.app"))), TryFailure::NoApp);
    assert_eq!(
        code(&helper.open(&scene.dir.join("home"))),
        TryFailure::NoApp
    );
    scene.write_info("iPhoneOS");
    assert_eq!(
        code(&helper.open(&scene.app())),
        TryFailure::NotForSimulator
    );
    fs::write(scene.app().join("Info.plist"), "<plist><dict>").unwrap();
    assert_eq!(code(&helper.open(&scene.app())), TryFailure::NoApp);
    scene.write_info("iPhoneSimulator");
    let pipe = scene.app().join("pipe");
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    assert_eq!(code(&helper.open(&scene.app())), TryFailure::NoApp);
    fs::remove_file(pipe).unwrap();
    assert_eq!(scene.called("install"), 0);
    // A link to an app is that app.
    let link = scene.dir.join("link");
    std::os::unix::fs::symlink(scene.app(), &link).unwrap();
    helper.opened(&link);
    assert!(!scene.left()[0].join("app/Test.app").is_symlink());
    helper.stop();
    scene.assert_nothing_left();
}

#[test]
fn what_the_host_lacks_is_told() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    let lacks = |helper: &mut Helper, model: Option<&str>| match helper.ask(TryAsk::Start {
        model: model.map(Into::into),
        scheme: None,
    }) {
        TryAnswer::Missing { what, say } => (what, say),
        other => panic!("{other:?}"),
    };
    let (what, say) = lacks(&mut helper, Some("iPhone 3"));
    assert_eq!(what, TryMissing::Model);
    assert!(say.contains("iPhone 12, iPhone 17, iPhone 18 Pro"), "{say}");
    fs::write(scene.dir.join("sim/free"), "9765625").unwrap();
    let (what, say) = lacks(&mut helper, None);
    assert_eq!(
        (what, say.as_str()),
        (
            TryMissing::Space,
            "A simulated iPhone needs 15 GB free, and this Mac has 10."
        )
    );
    scene.put("no-system");
    assert_eq!(lacks(&mut helper, None).0, TryMissing::System);
    scene.put("no-first-start");
    assert_eq!(lacks(&mut helper, None).0, TryMissing::XcodeFirstStart);
    if !Path::new("/Applications/Xcode.app").exists() {
        fs::remove_file(scene.dir.join("sim/developer/usr/bin/simctl")).unwrap();
        assert_eq!(lacks(&mut helper, None).0, TryMissing::Xcode);
    }
    helper.stop();
    assert_eq!(scene.called("create"), 0);
    scene.assert_nothing_left();
}

#[test]
fn a_call_gets_nothing_that_goes_on_to_the_app() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    helper.start();
    helper.stop();
    let calls = scene.calls();
    assert!(!calls.is_empty());
    for call in calls {
        assert!(call["env"].get("SIMCTL_CHILD_SECRET").is_none());
        if call["program"] == "xcrun" {
            assert_eq!(
                call["env"]["DEVELOPER_DIR"],
                scene.dir.join("sim/developer").display().to_string()
            );
        }
    }
}

// How it ends.

#[test]
fn a_step_that_fails_leaves_nothing() {
    for step in ["create", "boot", "bootstatus"] {
        let scene = Scene::new();
        scene.put(&format!("{step}-fails"));
        let mut helper = scene.helper("");
        let answer = helper.ask(TryAsk::Start {
            model: None,
            scheme: None,
        });
        assert_eq!(code(&answer), TryFailure::XcodeFailed, "{step}");
        assert!(!format!("{answer:?}").contains("words of simctl"));
        assert!(helper.ended(), "{step}");
        scene.assert_nothing_left();
    }
}

#[test]
fn a_stop_breaks_off_what_is_under_way() {
    let scene = Scene::new();
    scene.put("bootstatus-hangs");
    let mut helper = scene.helper("");
    let start = helper.send(TryAsk::Start {
        model: None,
        scheme: None,
    });
    until(|| scene.called("bootstatus") == 1);
    let stop = helper.send(TryAsk::Stop {});
    assert_eq!(code(&helper.answer(start)), TryFailure::NoAnswer);
    assert_eq!(helper.answer(stop), TryAnswer::Ended {});
    assert!(helper.ended());
    scene.assert_nothing_left();
}

#[test]
fn a_daemon_that_is_gone_leaves_nothing() {
    for command in ["bootstatus", "install"] {
        let scene = Scene::new();
        scene.put(&format!("{command}-hangs"));
        let mut helper = scene.helper("");
        if command == "install" {
            helper.start();
            helper.send(TryAsk::Open {
                app: scene.app().display().to_string(),
                args: Vec::new(),
            });
        } else {
            helper.send(TryAsk::Start {
                model: None,
                scheme: None,
            });
        }
        until(|| scene.called(command) == 1);
        helper.socket = None;
        assert!(helper.ended(), "{command}");
        scene.assert_nothing_left();
    }
}

#[test]
fn a_wrong_message_ends_it() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    helper.start();
    let wrong = TryFrame::Message(br#"{"id":9,"ask":{"type":"erase"}}"#.to_vec());
    write_try_frame(helper.socket.as_mut().unwrap(), &wrong).unwrap();
    assert!(helper.ended());
    assert!(helper.why().contains("can't be read"), "{}", helper.why());
    scene.assert_nothing_left();
}

#[test]
fn limits() {
    for (limit, why) in [
        ("idle=1500", "nobody asked"),
        ("total=1500", "its time is over"),
    ] {
        let scene = Scene::new();
        let mut helper = scene.helper(limit);
        assert!(helper.ended());
        assert!(helper.why().contains(why), "{}", helper.why());
        scene.assert_nothing_left();
    }
    let scene = Scene::new();
    let mut helper = scene.helper("log=5");
    helper.start();
    helper.opened(&scene.app());
    assert!(helper.ended());
    assert!(
        helper.why().contains("printed too much"),
        "{}",
        helper.why()
    );
    scene.assert_nothing_left();
}

#[test]
fn a_phone_that_ends_by_itself_ends_the_test() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    let phone = helper.start();
    let state = scene.left()[0].join("phones/phones.json");
    fs::write(state, format!("{{\"{phone}\": [\"Shutdown\", 0]}}")).unwrap();
    assert!(helper.ended());
    assert!(
        helper.why().contains("doesn't run any more"),
        "{}",
        helper.why()
    );
    scene.assert_nothing_left();
}

#[test]
fn a_killed_helper_leaves_it_to_sweep() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    helper.start();
    helper.opened(&scene.app());
    assert!(scene.sweep(), "one that runs is no failure");
    assert!(helper.picture().2, "and is left alone");
    helper.kill();
    assert_eq!(scene.left().len(), 1);
    // A look at the phone may have been under way.
    until(|| scene.sweep() && scene.left().is_empty());
    scene.assert_nothing_left();
}

/// The lock is the call's as well: as long as one is under way, nobody takes anything away.
#[test]
fn a_helper_killed_while_a_call_runs_is_swept_after_the_call() {
    for command in ["create", "boot", "bootstatus"] {
        let scene = Scene::new();
        scene.put(&format!("{command}-hangs"));
        let mut helper = scene.helper("");
        helper.send(TryAsk::Start {
            model: None,
            scheme: None,
        });
        until(|| scene.called(command) == 1);
        helper.kill();
        assert!(scene.sweep());
        assert_eq!(scene.left().len(), 1, "{command} is still under way");
        assert_eq!(scene.called("delete"), 0);
        scene.take(&format!("{command}-hangs"));
        until(|| scene.sweep() && scene.left().is_empty());
        assert_eq!(scene.called("delete"), 1, "{command}");
        scene.assert_nothing_left();
    }
}

/// A call that only asks holds the lock too.
#[test]
fn a_helper_killed_while_it_looks_is_swept_after_the_call() {
    let scene = Scene::new();
    let mut helper = scene.helper("");
    helper.start();
    scene.put("list-hangs");
    let looks = || scene.runs("list -j devices");
    until(|| {
        let first = looks();
        thread::sleep(Duration::from_millis(500));
        first && looks()
    });
    helper.kill();
    assert!(scene.sweep());
    assert_eq!((scene.left().len(), scene.called("delete")), (1, 0));
    scene.take("list-hangs");
    until(|| scene.sweep() && scene.left().is_empty());
    scene.assert_nothing_left();
}

/// The processes decide, not a set that has nothing in it.
#[test]
fn a_phone_whose_folder_was_deleted_is_not_called_gone() {
    for part in ["", "phones"] {
        let scene = Scene::new();
        scene.put("app-stays");
        let mut helper = scene.helper("");
        let phone = helper.start();
        helper.opened(&scene.app());
        fs::rename(scene.left()[0].join(part), scene.dir.join("aside")).unwrap();
        assert!(!helper.ended());
        assert!(
            helper.why().contains("its folder was deleted"),
            "{}",
            helper.why()
        );
        let left = scene.left();
        assert_eq!(left.len(), 1, "it is kept, so that it is found again");
        assert_eq!(
            fs::read_to_string(left[0].join("made")).unwrap().trim(),
            phone
        );
        assert!(fs::read_to_string(left[0].join("why"))
            .unwrap()
            .contains("still run"));
        assert!(!scene.sweep());
        assert_eq!(scene.left().len(), 1);
        scene.put("all-end");
        until(|| scene.sweep());
        fs::remove_dir_all(scene.dir.join("aside")).unwrap();
        scene.assert_nothing_left();
    }
}

#[test]
fn a_phone_that_cant_be_deleted_is_kept_and_told() {
    let scene = Scene::new();
    scene.put("delete-fails");
    let mut helper = scene.helper("");
    helper.start();
    assert_eq!(code(&helper.ask(TryAsk::Stop {})), TryFailure::XcodeFailed);
    assert!(!helper.ended());
    let why = fs::read_to_string(scene.left()[0].join("why")).unwrap();
    assert!(why.contains("simctl delete"), "{why}");
    assert!(!scene.sweep());
    assert_eq!(scene.left().len(), 1);
    scene.take("delete-fails");
    assert!(scene.sweep());
    scene.assert_nothing_left();
}
