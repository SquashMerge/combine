//! Starts copies from a bundle in a folder that is deleted, and looks at them from outside.

use std::cell::OnceCell;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use combined::testing::ShortTempDir;
use serde_json::{json, Value};

use super::at_screen::{has_window_session, say_not_run, WHY_NOT};
use super::copy::{ALIVE, DAEMON, EARLY, FOR_TEST, ON_SCREEN, REFUSED, ROOT};
use super::page_files::is_as_tauri_packs_it;
use super::place::picks_one_page_and_knows_a_screen;
use super::program::{asked, print_result, run};

const IDENTIFIER: &str = "com.squashmerge.combine-copy-test";
const PATIENCE: Duration = Duration::from_secs(30);

const CASES: [(&str, fn()); 9] = [
    ("a_page_is_as_tauri_packs_it", is_as_tauri_packs_it),
    (
        "one_page_is_picked_and_a_screen_known",
        picks_one_page_and_knows_a_screen,
    ),
    ("a_copy_is_never_seen", a_copy_is_never_seen),
    ("its_page_is_as_the_apps", its_page_is_as_the_apps),
    (
        "the_quit_question_shows_nothing",
        the_quit_question_shows_nothing,
    ),
    ("a_screen_under_it_ends_it", a_screen_under_it_ends_it),
    ("another_host_ends_it_first", another_host_ends_it_first),
    ("a_host_added_later_ends_it", a_host_added_later_ends_it),
    ("it_ends_with_its_caller", it_ends_with_its_caller),
];

pub fn main() {
    let asked = asked();
    let wanted: Vec<_> = CASES.iter().filter(|(name, _)| asked.takes(name)).collect();
    if asked.list {
        for (name, _) in &wanted {
            println!("{name}: test");
        }
        return;
    }
    let filtered = CASES.len() - wanted.len();
    if !wanted.is_empty() && !has_window_session() {
        for (name, _) in &wanted {
            println!("test {name} ... ignored, {WHY_NOT}");
        }
        let count = wanted.len();
        say_not_run(&format!(
            "{count} tests of a private copy of the app (app_copy)"
        ));
        return print_result(0, 0, count, filtered);
    }
    let names: Vec<&str> = wanted.iter().map(|(name, _)| *name).collect();
    let failed = run(&names, filtered, |name| {
        let (_, case) = wanted.iter().find(|(of, _)| *of == name).expect("a case");
        case();
    });
    if failed > 0 {
        std::process::exit(101);
    }
}

/// What a copy is started with.
struct Start<'a> {
    /// The hosts, by the copy's folder and its daemon's socket.
    hosts: &'a dyn Fn(&Path, &Path) -> Option<Value>,
    asks_early: bool,
}

const USUAL: Start<'static> = Start {
    hosts: &|_, daemon| Some(hosts(&[json!({ "name": "copy", "socket": daemon })])),
    asks_early: false,
};

fn hosts(hosts: &[Value]) -> Value {
    json!({ "version": 1, "hosts": hosts })
}

struct Started {
    app: Child,
    /// Its standard input. It ends when this goes.
    life: Option<ChildStdin>,
    /// Told once nobody holds the file it was given any more.
    gone: Receiver<()>,
    root: PathBuf,
    _folder: ShortTempDir,
}

/// Where the app has its data, in each of the two builds.
fn data_folders(root: &Path) -> [PathBuf; 2] {
    let library = root.join("home/Library/Application Support");
    [library.join(IDENTIFIER), root.join("probe")]
}

fn write_hosts(root: &Path, hosts: &Value) {
    for folder in data_folders(root) {
        fs::create_dir_all(&folder).expect("a folder");
        fs::write(folder.join("hosts.json"), hosts.to_string()).expect("the hosts");
    }
}

fn start(how: &Start) -> Started {
    let folder = ShortTempDir::new();
    // Tauri finds no resources for a program that is reached through a link, as /tmp is.
    let root = folder.path().canonicalize().expect("the folder");
    let contents = root.join("Copy.app/Contents");
    let program = contents.join("MacOS/app_copy");
    fs::create_dir_all(contents.join("MacOS")).expect("a folder");
    fs::write(contents.join("Info.plist"), include_bytes!("Info.plist")).expect("its facts");
    fs::copy(std::env::current_exe().expect("this program"), &program).expect("a copy");
    fs::create_dir_all(root.join("page")).expect("a folder");
    for (name, text) in [
        ("index.html", include_str!("page/index.html")),
        ("page.css", include_str!("page/page.css")),
        ("page.js", include_str!("page/page.js")),
    ] {
        fs::write(root.join("page").join(name), text).expect("the page");
    }
    // Nobody listens there.
    let daemon = root.join("daemon.sock");
    fs::create_dir_all(root.join("home")).expect("a folder");
    if let Some(hosts) = (how.hosts)(&root, &daemon) {
        write_hosts(&root, &hosts);
    }

    // The shell gives its output, a pipe, on as file 3, and becomes the program.
    let mut app = Command::new("/bin/sh");
    app.args(["-c", r#"exec "$0" 3>&1 1>"$1" 2>&1"#])
        .args([&program, &root.join("log")])
        .env_clear()
        .env("HOME", root.join("home"))
        .env("CFFIXED_USER_HOME", root.join("home"))
        .env("TMPDIR", &root)
        .env("PATH", "/usr/bin:/bin")
        .env(ROOT, &root)
        .env(DAEMON, &daemon)
        .env(ALIVE, "3")
        .env(FOR_TEST, "1")
        // What a build with csp-probe wants to know.
        .env("COMBINE_CSP_PROBE_OUT", root.join("probe.json"))
        .env("COMBINE_CSP_PROBE_DATA", root.join("probe"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if how.asks_early {
        app.env(EARLY, "1");
    }
    let mut app = app.spawn().expect("the app");
    let mut alive = app.stdout.take().expect("the pipe");
    let (tell, gone) = mpsc::channel();
    thread::spawn(move || {
        let _ = alive.read_to_end(&mut Vec::new());
        let _ = tell.send(());
    });
    Started {
        life: app.stdin.take(),
        app,
        gone,
        root,
        _folder: folder,
    }
}

impl Started {
    fn log(&self) -> String {
        fs::read_to_string(self.root.join("log")).unwrap_or_default()
    }

    /// The answer, or none when the copy ended instead.
    fn try_ask(&self, what: &Value) -> Option<Value> {
        let mut stream = UnixStream::connect(self.root.join("drive.sock")).ok()?;
        stream.set_read_timeout(Some(PATIENCE)).expect("a limit");
        writeln!(stream, "{what}").ok()?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    }

    #[track_caller]
    fn ask(&self, what: &Value) -> Value {
        let answer = self.try_ask(what);
        answer.unwrap_or_else(|| panic!("no answer to {what}\n{}", self.log()))
    }

    /// All the steps are done.
    #[track_caller]
    fn act(&self, steps: &[Value]) {
        let said = self.ask(&json!({ "op": "act", "steps": steps }));
        assert_eq!(said["problem"], Value::Null, "{said}\n{}", self.log());
        assert_eq!(said["steps_done"], json!(steps.len()), "{said}");
    }

    #[track_caller]
    fn facts(&self) -> Value {
        self.ask(&json!({ "op": "facts" }))
    }

    /// Waits until its window is there and its page has said that it is ready.
    #[track_caller]
    fn is_ready(&mut self) {
        let end = Instant::now() + PATIENCE;
        while !self.root.join("drive.sock").exists() {
            let status = self.app.try_wait().expect("its status");
            assert!(status.is_none(), "it ended: {status:?}\n{}", self.log());
            assert!(Instant::now() < end, "it isn't there\n{}", self.log());
            thread::sleep(Duration::from_millis(20));
        }
        self.act(&[waits_for("The page is ready")]);
    }

    /// Nothing of it is in front or on a screen, though it is shown to itself.
    #[track_caller]
    fn is_out_of_sight(&self) -> Value {
        let facts = self.facts();
        assert_eq!(facts["active"], json!(false), "{facts}");
        assert_eq!(facts["policy"], json!(2), "{facts}");
        assert_eq!(facts["visible"], json!(true), "{facts}");
        assert_eq!(facts["was_shown_before_its_place"], json!(false), "{facts}");
        let place = &facts["place"];
        assert_eq!(
            (&place[0], &place[1]),
            (&json!(-20_000.0), &json!(-20_000.0))
        );
        facts
    }

    /// The code it ended with. By then the file it held is closed, and it wasn't before.
    #[track_caller]
    fn ended(&mut self) -> Option<i32> {
        let end = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(status) = self.app.try_wait().expect("its status") {
                break status;
            }
            assert!(Instant::now() < end, "it goes on\n{}", self.log());
            thread::sleep(Duration::from_millis(20));
        };
        let closed = self.gone.recv_timeout(Duration::from_secs(5));
        assert!(closed.is_ok(), "something else holds the file it was given");
        status.code()
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // This program's own child, and not yet waited for if it still runs.
        let _ = self.app.kill();
        let _ = self.app.wait();
    }
}

fn click(text: &str) -> Value {
    json!({ "type": "click", "at": { "text": text } })
}

fn waits_for(text: &str) -> Value {
    json!({ "type": "wait", "ms": 10_000, "text": text })
}

/// Also when something asks for the front as soon as there is a window.
fn a_copy_is_never_seen() {
    let mut copy = start(&Start {
        asks_early: true,
        ..USUAL
    });
    copy.is_ready();
    let facts = copy.is_out_of_sight();
    let asked = &facts["asked_for_the_front"];
    assert!(asked[0].as_u64() > Some(0), "nothing asked: {facts}");
}

/// Its address, its policy, and what it says of itself.
fn its_page_is_as_the_apps() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    let facts = copy.facts();
    let address = facts["address"].as_str().expect("an address");
    assert!(address.starts_with("tauri://localhost"), "{address}");
    let config: Value = serde_json::from_str(include_str!("../../tauri.conf.json")).expect("JSON");
    let policy = facts["policy_of_page"].as_str().expect("a policy");
    let asked = config["app"]["security"]["csp"].as_str().expect("a policy");
    for part in asked.split(';').map(str::trim) {
        assert!(policy.contains(part), "{part} isn't in {policy}");
    }
    // What Tauri adds of the page's one script.
    assert!(policy.contains("script-src 'self' 'sha256-"), "{policy}");

    copy.act(&[
        click("Fail"),
        click("Reach out"),
        waits_for("It was refused"),
        json!({ "type": "key", "key": "Meta+k" }),
        waits_for("Command with KeyK"),
        json!({ "type": "type", "text": "a name", "at": { "text": "Name" }, "clear": false }),
    ]);
    let read = copy.ask(&json!({ "op": "read" }));
    let (view, errors) = (read["view"].to_string(), read["errors"].to_string());
    assert!(view.contains("a name"), "{read}");
    assert!(errors.contains("made up"), "{read}");
    assert!(
        errors.contains("may not reach https://example.invalid"),
        "{read}"
    );
    assert!(
        read["console"].to_string().contains("about to fail"),
        "{read}"
    );

    let other = copy.ask(&json!({ "op": "act", "steps": [], "page": "none" }));
    assert!(other["problem"].to_string().contains("no page"), "{other}");
    let quit = json!({ "op": "act", "steps": [{ "type": "key", "key": "Meta+q" }] });
    let quit = copy.ask(&quit);
    assert!(
        quit["problem"].to_string().contains("no shortcut"),
        "{quit}"
    );
}

/// The app's own question before unsent comments are lost brings its window to the front, and here
/// it stays where it is.
fn the_quit_question_shows_nothing() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    copy.act(&[click("Write a comment"), waits_for("One comment is unsent")]);
    let before = copy.facts()["asked_for_the_front"][1].as_u64();
    copy.ask(&json!({ "op": "close" }));
    copy.act(&[waits_for("Leave and lose it?")]);
    let facts = copy.is_out_of_sight();
    let after = facts["asked_for_the_front"][1].as_u64();
    assert!(
        after > before,
        "the question didn't ask for the front: {facts}"
    );
    // It may be gone before it can say that this was done.
    copy.try_ask(&json!({ "op": "act", "steps": [click("Leave now")] }));
    assert_eq!(copy.ended(), Some(0), "{}", copy.log());
}

/// The test tells the copy of made-up screens the way AppKit tells it of real ones.
fn a_screen_under_it_ends_it() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    let elsewhere = [[0.0, 0.0, 1920.0, 1080.0], [-1920.0, 0.0, 1920.0, 1080.0]];
    copy.ask(&json!({ "op": "screens", "screens": elsewhere }));
    copy.is_out_of_sight();
    let under = [
        [0.0, 0.0, 1920.0, 1080.0],
        [-20_100.0, -20_100.0, 1920.0, 1080.0],
    ];
    let answer = copy.try_ask(&json!({ "op": "screens", "screens": under }));
    assert_eq!(answer, None);
    assert_eq!(copy.ended(), Some(ON_SCREEN), "{}", copy.log());
}

/// Gives the hosts by the copy's folder and its daemon's socket.
type Hosts = fn(&Path, &Path) -> Option<Value>;

/// No host is contacted by then, not even the right one beside it.
fn another_host_ends_it_first() {
    let wrong: [(&str, Hosts); 5] = [
        ("no file", |_, _| None),
        ("no host", |_, _| Some(hosts(&[]))),
        ("another socket", |root, _| {
            let socket = root.join("decoy.sock");
            Some(hosts(&[json!({ "name": "copy", "socket": socket })]))
        }),
        ("one more", |root, daemon| {
            let socket = root.join("decoy.sock");
            let more = json!({ "name": "more", "socket": socket });
            Some(hosts(&[json!({ "name": "copy", "socket": daemon }), more]))
        }),
        ("over ssh", |_, _| {
            Some(hosts(&[
                json!({ "name": "copy", "ssh": "example.invalid" }),
            ]))
        }),
    ];
    for (what, hosts) in wrong {
        // It is there before the copy.
        let decoy = OnceCell::new();
        let mut copy = start(&Start {
            hosts: &|root, daemon| {
                let other = UnixListener::bind(root.join("decoy.sock")).expect("a decoy");
                other.set_nonblocking(true).expect("it doesn't wait");
                decoy.set(other).expect("one decoy");
                hosts(root, daemon)
            },
            ..USUAL
        });
        assert_eq!(copy.ended(), Some(REFUSED), "{what}: {}", copy.log());
        assert!(!copy.root.join("drive.sock").exists(), "{what}");
        let decoy = decoy.get().expect("the decoy");
        let asked = decoy.accept().map(|_| ());
        let nobody = asked.expect_err("somebody asked the other host");
        assert_eq!(nobody.kind(), ErrorKind::WouldBlock, "{what}");
    }
}

/// The app writes the host's ID into the file, which is fine. Another host isn't.
fn a_host_added_later_ends_it() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    let own = |id: Option<&str>| {
        let mut own = json!({ "name": "copy", "socket": copy.root.join("daemon.sock") });
        if let Some(id) = id {
            own["host_id"] = json!(id);
        }
        own
    };
    let known = own(Some("00000000-0000-4000-8000-000000000563"));
    write_hosts(&copy.root, &hosts(std::slice::from_ref(&known)));
    copy.is_out_of_sight();
    let more = json!({ "name": "more", "ssh": "example.invalid" });
    write_hosts(&copy.root, &hosts(&[known, more]));
    assert_eq!(copy.try_ask(&json!({ "op": "facts" })), None);
    assert_eq!(copy.ended(), Some(REFUSED), "{}", copy.log());
}

/// By itself once its caller lets go, and in any case the file it holds tells when it is over.
fn it_ends_with_its_caller() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    assert_eq!(copy.gone.try_recv(), Err(TryRecvError::Empty));
    drop(copy.life.take());
    assert_eq!(copy.ended(), Some(0), "{}", copy.log());

    // Before it has a window, too.
    let mut copy = start(&USUAL);
    drop(copy.life.take());
    let code = copy.ended();
    assert!(
        matches!(code, Some(0 | REFUSED)),
        "{code:?}: {}",
        copy.log()
    );

    let mut copy = start(&USUAL);
    copy.is_ready();
    copy.app.kill().expect("it is killed");
    assert_eq!(copy.ended(), None);
}
