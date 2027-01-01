//! Starts copies from a bundle in a folder that is deleted, and looks at them from outside.

use std::cell::OnceCell;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::symlink;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use combined::testing::ShortTempDir;
use serde_json::{json, Value};

use super::at_screen::{has_window_session, say_not_run, WHY_NOT};
use super::copy::{
    ALIVE, DAEMON, DECOY, EARLY, FOR_TEST, HUNG, ON_SCREEN, REFUSED, ROOT, SCHEME, SIZE,
};
use super::decoy;
use super::page_files::{is_as_tauri_packs_it, SMALL};
use super::picture::looked_at;
use super::place::{picks_one_page_and_knows_a_screen, COLORS};
use super::program::{asked, print_result, run};
use super::wall;

const IDENTIFIER: &str = "com.squashmerge.combine-copy-test";
const PATIENCE: Duration = Duration::from_secs(30);

const CASES: [(&str, fn()); 16] = [
    ("a_page_is_as_tauri_packs_it", is_as_tauri_packs_it),
    (
        "one_page_is_picked_and_a_screen_known",
        picks_one_page_and_knows_a_screen,
    ),
    ("a_copy_is_never_seen", a_copy_is_never_seen),
    ("its_page_is_as_the_apps", its_page_is_as_the_apps),
    (
        "a_point_goes_to_what_is_on_top",
        a_point_goes_to_what_is_on_top,
    ),
    (
        "a_picture_has_every_page_as_it_lies",
        a_picture_has_every_page_as_it_lies,
    ),
    (
        "the_quit_question_shows_nothing",
        the_quit_question_shows_nothing,
    ),
    ("a_screen_under_it_ends_it", a_screen_under_it_ends_it),
    ("another_host_ends_it_first", another_host_ends_it_first),
    (
        "a_way_out_of_its_folder_ends_it_first",
        a_way_out_of_its_folder_ends_it_first,
    ),
    ("a_host_added_later_ends_it", a_host_added_later_ends_it),
    ("it_runs_behind_its_wall", it_runs_behind_its_wall),
    (
        "a_page_reaches_a_port_only_without_a_wall",
        a_page_reaches_a_port_only_without_a_wall,
    ),
    ("it_looks_as_it_was_asked", it_looks_as_it_was_asked),
    ("it_ends_with_its_caller", it_ends_with_its_caller),
    ("it_ends_though_it_hangs", it_ends_though_it_hangs),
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
    /// A shell stands between this test and the copy, and alone holds the copy's input.
    by_a_shell: bool,
    /// Behind the wall that a copy gets, though without a daemon.
    walled: bool,
    /// What is different from a copy that may run, as its last word before the start.
    but: &'a dyn Fn(&mut Command, &Path),
}

const USUAL: Start<'static> = Start {
    hosts: &|_, daemon| Some(hosts(&[json!({ "name": "copy", "socket": daemon })])),
    asks_early: false,
    by_a_shell: false,
    walled: false,
    but: &|_, _| (),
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
    for (name, text) in SMALL {
        fs::write(root.join("page").join(name), text).expect("the page");
    }
    // Nobody listens there.
    let daemon = root.join("daemon.sock");
    fs::create_dir_all(root.join("home")).expect("a folder");
    if let Some(hosts) = (how.hosts)(&root, &daemon) {
        write_hosts(&root, &hosts);
    }

    // The shell gives its output, a pipe, on as file 3, and becomes the program.
    let start = if how.by_a_shell {
        r#"mkfifo "$1.in" && exec 4<>"$1.in" && { "$0" 3>&1 1>"$1" 2>&1 <"$1.in" 4>&- & } && wait"#
    } else if how.walled {
        fs::write(root.join("app.sb"), wall_around(&root)).expect("the wall");
        r#"exec /usr/bin/sandbox-exec -f "$2" "$0" 3>&1 1>"$1" 2>&1"#
    } else {
        r#"exec "$0" 3>&1 1>"$1" 2>&1"#
    };
    let mut app = Command::new("/bin/sh");
    app.args(["-c", start])
        .args([&program, &root.join("log"), &root.join("app.sb")])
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
    (how.but)(&mut app, &root);
    let mut app = app.spawn().expect("the app");
    let mut alive = app.stdout.take().expect("the pipe");
    let (tell, gone) = mpsc::channel();
    thread::spawn(move || {
        if alive.read_to_end(&mut Vec::new()).is_ok() {
            let _ = tell.send(());
        }
    });
    Started {
        life: app.stdin.take(),
        app,
        gone,
        root,
        _folder: folder,
    }
}

/// The app's wall around a folder, as tools/app-copy makes it.
fn wall_around(root: &Path) -> Vec<u8> {
    let walls = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/app-copy/walls.py");
    let mut made = Command::new("/usr/bin/python3");
    made.args(["-I", "-B"]).arg(walls).arg(root).arg(IDENTIFIER);
    let made = made.output().expect("python3");
    let said = String::from_utf8_lossy(&made.stderr);
    assert!(made.status.success(), "{said}");
    made.stdout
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

/// With another page than the test's own, which it takes only there. Its page still works, and what
/// the wall refuses doesn't end it.
fn it_runs_behind_its_wall() {
    let outside = ShortTempDir::new();
    let outside = outside.path().canonicalize().expect("the folder");
    fs::write(outside.join("file"), "the user's").expect("a file");
    let mut copy = start(&Start {
        walled: true,
        but: &|app, root| {
            app.env(wall::OUTSIDE, outside.join("file"));
            app.env(wall::HOME, &outside);
            fs::write(root.join("page/more.js"), "").expect("a file");
        },
        ..USUAL
    });
    copy.is_ready();
    copy.is_out_of_sight();
    copy.act(&[
        json!({ "type": "type", "text": "a name", "at": { "text": "Name" }, "clear": false }),
        click("Reach out"),
        waits_for("It was refused"),
    ]);
    drop(copy.life.take());
    assert_eq!(copy.ended(), Some(0), "{}", copy.log());
}

/// What `decoy.rs` asks for comes in, but for the wall. So a decoy nobody came to means something.
fn a_page_reaches_a_port_only_without_a_wall() {
    let (port, asked) = a_decoy();
    for walled in [false, true] {
        let mut copy = start(&Start {
            walled,
            but: &|app, _| {
                app.env(DECOY, port.to_string());
            },
            ..USUAL
        });
        assert_eq!(copy.ended(), Some(0), "{}", copy.log());
        assert!(!copy.root.join("drive.sock").exists(), "it was a copy");
        // What came last may still be read.
        thread::sleep(Duration::from_millis(500));
        let asked: Vec<_> = asked.try_iter().collect();
        let report = fs::read(copy.root.join(decoy::REPORT)).expect("its report");
        let report: Value = serde_json::from_slice(&report).expect("JSON");
        let became = report.as_object().expect("the tries");
        assert_eq!(became.len(), 4 * 7 + 2, "{report}");
        assert!(became.values().all(|how| how != "not begun"), "{report}");
        for way in ["fetch", "page"] {
            let how = if walled { "failed" } else { "answered" };
            assert_eq!(report[format!("{way} 127.0.0.1")], how, "{way}: {report}");
        }
        if walled {
            // A start takes nothing else for these.
            for (name, how) in became {
                let way = name.split(' ').next().expect("a way");
                let tells = ["fetch", "image", "socket", "events", "page"].contains(&way);
                assert!(!tells || how == "failed", "{name}: {report}");
            }
            assert_eq!(asked, Vec::<String>::new());
            continue;
        }
        let ways = [
            "fetch", "image", "socket", "events", "beacon", "frame", "page",
        ];
        for (host, way) in ["127.0.0.1", "[::1]"]
            .iter()
            .flat_map(|host| ways.map(|way| (host, way)))
        {
            let wanted = format!("{host}:{port} /{way}");
            assert!(asked.contains(&wanted), "no {wanted} in {asked:?}");
        }
    }
}

/// A port on both of this Mac's own addresses, and what is asked for there: the host and the path, or
/// nothing for a connection that asks for nothing.
fn a_decoy() -> (u16, Receiver<String>) {
    let (one, other) = (0..20)
        .find_map(|_| {
            let one = TcpListener::bind(("127.0.0.1", 0)).ok()?;
            let port = one.local_addr().ok()?.port();
            Some((one, TcpListener::bind(("::1", port)).ok()?))
        })
        .expect("a port that is free on both");
    let port = one.local_addr().expect("its address").port();
    let (tell, asked) = mpsc::channel();
    for listener in [one, other] {
        let tell = tell.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let tell = tell.clone();
                thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(PATIENCE));
                    let (mut path, mut host) = (String::new(), String::new());
                    for line in BufReader::new(&stream).lines().map_while(Result::ok) {
                        if path.is_empty() {
                            path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                        } else if let Some(name) = line.strip_prefix("Host: ") {
                            name.clone_into(&mut host);
                        } else if line.is_empty() {
                            break;
                        }
                    }
                    let _ = tell.send(format!("{host} {path}"));
                    let answer =
                        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = (&stream).write_all(answer.as_bytes());
                });
            }
        });
    }
    (port, asked)
}

fn it_looks_as_it_was_asked() {
    for scheme in ["light", "dark"] {
        let mut copy = start(&Start {
            but: &|app, _| {
                app.env(SIZE, "900x700").env(SCHEME, scheme);
            },
            ..USUAL
        });
        copy.is_ready();
        let facts = copy.is_out_of_sight();
        assert_eq!(facts["place"][2], json!(900.0), "{facts}");
        copy.act(&[click("Colours"), waits_for(&format!("It is {scheme}"))]);
    }
    let mut copy = start(&Start {
        but: &|app, _| {
            app.env(SIZE, "wide");
        },
        ..USUAL
    });
    assert_eq!(copy.ended(), Some(REFUSED), "{}", copy.log());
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

    // Only the folder of a row of the rail counts, and neither its name nor another text.
    for (space, is_listed) in [
        ("/a/project", true),
        ("project", false),
        ("/not/a/row", false),
    ] {
        let said = copy.ask(&json!({ "op": "lists", "space": space }));
        assert_eq!(said, json!({ "listed": is_listed }), "{space}");
    }

    let other = copy.ask(&json!({ "op": "act", "steps": [], "page": "none" }));
    assert!(other["problem"].to_string().contains("no page"), "{other}");
    let quit = json!({ "op": "act", "steps": [{ "type": "key", "key": "Meta+q" }] });
    let quit = copy.ask(&quit);
    assert!(
        quit["problem"].to_string().contains("no shortcut"),
        "{quit}"
    );
}

/// Two pages over Combine's own, one partly over the other.
fn a_point_goes_to_what_is_on_top() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    let of = |page: Option<&str>, steps: &[Value]| {
        copy.ask(&json!({ "op": "act", "page": page, "steps": steps }))
    };
    let lay = |page: &str, place: [u32; 4]| {
        copy.ask(&json!({ "op": "cover", "title": page, "place": place }));
        let end = Instant::now() + PATIENCE;
        while of(Some(page), &[waits_for(page)])["steps_done"] != 1 {
            assert!(Instant::now() < end, "{page} isn't there");
            thread::sleep(Duration::from_millis(50));
        }
    };
    lay("Lower", [300, 200, 300, 200]);
    lay("Upper", [350, 220, 300, 200]);
    let point = |x: u64, y: u64| json!({ "type": "click", "at": { "x": x, "y": y } });
    // The two pages say themselves where they were pressed.
    let pressed = |page: &str| {
        let read = copy.ask(&json!({ "op": "read", "page": page }));
        let text = read["view"]["text"].as_str().expect("its text").to_owned();
        let at = text.split("pressed at ").skip(1);
        at.map(|at| at.split_whitespace().next().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    // Combine's page begins below the title bar, by as much as it says it is lower than the window.
    let window = copy.facts()["place"][3].as_f64().expect("its height");
    let page = copy.ask(&json!({ "op": "read" }))["view"]["height"].as_f64();
    let bar = (window - page.expect("the page's height")) as u64;
    assert!(bar > 0, "nothing covers the page's top, so this shows less");
    // The upper one's button, the lower one's beside it, and then the lower one's by its own points.
    copy.act(&[point(360, 235 - bar)]);
    assert_eq!(
        (pressed("Lower"), pressed("Upper")),
        (vec![], vec!["10,15".to_owned()])
    );
    copy.act(&[point(310, 205 - bar)]);
    assert_eq!(pressed("Lower"), ["10,5"]);
    assert_eq!(of(Some("Lower"), &[point(12, 14)])["steps_done"], json!(1));
    assert_eq!(pressed("Lower"), ["10,5", "12,14"]);
    // There the upper one lies over it.
    let covered = of(Some("Lower"), &[point(60, 30)]);
    assert!(
        covered["problem"].to_string().contains("lies over"),
        "{covered}"
    );
    assert_eq!(covered["steps_done"], json!(0));
    assert_eq!((pressed("Lower").len(), pressed("Upper").len()), (2, 1));

    // Another page of the same name comes in its place while a call waits. It gets no click.
    copy.ask(&json!({
        "op": "cover", "title": "Lower", "place": [300, 200, 300, 200], "after_ms": 2500,
    }));
    let wait = json!({ "type": "wait", "ms": 5000 });
    let replaced = of(Some("Lower"), &[point(12, 14), wait, point(12, 14)]);
    assert_eq!(replaced["problem"], json!("the page is gone"), "{replaced}");
    assert_eq!(replaced["steps_done"], json!(2));
    assert_eq!(pressed("Lower"), Vec::<String>::new());
    let other = json!({ "op": "cover", "title": "<b>", "place": [0, 0, 9, 9] });
    assert!(copy.ask(&other)["problem"].is_string());
    // That one lies on top now, so the upper one is laid again.
    lay("Upper", [350, 220, 300, 200]);
    assert_eq!(pressed("Upper"), Vec::<String>::new());

    // Text goes where the call clicked last, and nowhere else.
    let write = json!({ "type": "type", "text": "typed", "clear": false });
    copy.act(&[
        click("Name"),
        point(400, 270 - bar),
        write.clone(),
        click("Name"),
        write,
    ]);
    let fields = |page: Option<&str>| {
        let read = copy.ask(&json!({ "op": "read", "page": page }));
        read["view"]["controls"]
            .to_string()
            .matches("typed")
            .count()
    };
    assert_eq!(
        (fields(None), fields(Some("Lower")), fields(Some("Upper"))),
        (1, 0, 1)
    );
    copy.is_out_of_sight();
}

/// Each page of the test has a colour of its own. Combine's page is the small one, without any.
fn a_picture_has_every_page_as_it_lies() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    let (lower, upper) = ([300, 200, 300, 200], [350, 260, 300, 200]);
    for (page, place) in [("Lower", lower), ("Upper", upper)] {
        copy.ask(&json!({ "op": "cover", "title": page, "place": place }));
        let here = json!({ "op": "act", "page": page, "steps": [waits_for(page)] });
        let end = Instant::now() + PATIENCE;
        while copy.ask(&here)["steps_done"] != 1 {
            assert!(Instant::now() < end, "{page} isn't there");
            thread::sleep(Duration::from_millis(50));
        }
    }
    let window = copy.facts()["place"].clone();
    let own = copy.ask(&json!({ "op": "read" }))["view"].clone();
    let bar = (window[3].as_f64().expect("a height") - own["height"].as_f64().expect("a height"))
        as isize;
    assert!(bar > 0, "nothing covers the page's top, so this shows less");

    let said = copy.ask(&json!({ "op": "picture", "name": 7 }));
    assert_eq!(said["missing"], json!([]), "{said}");
    assert_eq!(
        (&said["width"], &said["height"]),
        (&own["width"], &own["height"]),
        "{said}"
    );
    // In points of Combine's page: each page's corners, and where the upper one covers the lower one.
    let points = [
        (290, 250),
        (305, 390),
        (340, 390),
        (360, 390),
        (640, 450),
        (655, 450),
    ];
    let points = points.map(|(x, y)| (x, y - bar));
    let (size, colors) = looked_at(&copy.root.join("pictures/7.jpg"), &points);
    assert_eq!(
        json!([size.0, size.1]),
        json!([said["width"], said["height"]])
    );
    let near = |color: [f64; 3], wanted: [f64; 3]| {
        // Two colour spaces and a JPEG lie between them.
        color.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 60.0)
    };
    let [red, blue] = COLORS;
    let wanted = [None, Some(red), Some(red), Some(blue), Some(blue), None];
    for ((color, wanted), at) in colors.into_iter().zip(wanted).zip(points) {
        let is = [red, blue].into_iter().find(|it| near(color, *it));
        assert_eq!(is, wanted, "{at:?} is {color:?}");
    }
    assert!(copy.ask(&json!({ "op": "picture", "name": "../x" }))["problem"].is_string());

    // A page that shows through what lies right over it is in sight.
    copy.ask(&json!({ "op": "hide", "title": "Lower", "clear": true }));
    let said = copy.ask(&json!({ "op": "read", "page": "Lower" }));
    assert!(said["problem"].is_null(), "{said}");
    copy.ask(&json!({ "op": "picture", "name": 10 }));
    let (_, colors) = looked_at(&copy.root.join("pictures/10.jpg"), &points[1..2]);
    assert!(near(colors[0], red), "{colors:?}");
    // One under a plain cover, as an agent's test copy is, isn't.
    copy.ask(&json!({ "op": "hide", "title": "Lower" }));
    let said = copy.ask(&json!({ "op": "picture", "name": 8 }));
    assert_eq!(said["missing"], json!([]), "{said}");
    let (_, colors) = looked_at(&copy.root.join("pictures/8.jpg"), &points[1..4]);
    assert!(!near(colors[0], red), "{colors:?}");
    assert!(near(colors[2], blue), "{colors:?}");
    let said = copy.ask(&json!({ "op": "read", "page": "Lower" }));
    assert!(said["problem"].to_string().contains("no page"), "{said}");

    // One that hangs is missed by name, and the others are there.
    let hang = json!({ "op": "act", "page": "Upper", "steps": [click("Hang")] });
    assert_eq!(copy.ask(&hang)["steps_done"], 1);
    thread::sleep(Duration::from_secs(1));
    let said = copy.ask(&json!({ "op": "picture", "name": 9 }));
    assert_eq!(said["missing"], json!(["Upper"]), "{said}");
    let (_, colors) = looked_at(&copy.root.join("pictures/9.jpg"), &points[3..4]);
    assert!(!near(colors[0], blue), "{colors:?}");
    copy.is_out_of_sight();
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

/// Somebody who listens at a socket, and whom nobody may have asked.
struct Decoy(UnixListener);

impl Decoy {
    fn at(path: &Path) -> Decoy {
        let listener = UnixListener::bind(path).expect("a decoy");
        listener.set_nonblocking(true).expect("it doesn't wait");
        Decoy(listener)
    }

    #[track_caller]
    fn heard_nothing(&self, what: &str) {
        let asked = self.0.accept().map(|_| ());
        let nobody = asked.expect_err("somebody asked it");
        assert_eq!(nobody.kind(), ErrorKind::WouldBlock, "{what}");
    }
}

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
        let decoys = OnceCell::new();
        let mut copy = start(&Start {
            hosts: &|root, daemon| {
                let both = [Decoy::at(&root.join("decoy.sock")), Decoy::at(daemon)];
                assert!(decoys.set(both).is_ok());
                hosts(root, daemon)
            },
            ..USUAL
        });
        assert_eq!(copy.ended(), Some(REFUSED), "{what}: {}", copy.log());
        assert!(!copy.root.join("drive.sock").exists(), "{what}");
        for decoy in decoys.get().expect("the decoys") {
            decoy.heard_nothing(what);
        }
    }
}

/// Everything in a folder, with what the files hold.
fn all_in(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut left = vec![folder.to_owned()];
    while let Some(folder) = left.pop() {
        for entry in fs::read_dir(&folder).expect("a folder") {
            let path = entry.expect("an entry").path();
            if path.symlink_metadata().expect("its facts").is_dir() {
                left.push(path.clone());
            }
            let bytes = fs::read(&path).unwrap_or_default();
            found.push((path, bytes));
        }
    }
    found.sort();
    found
}

/// Moves something of the copy's out of its folder, and leaves a link in its place.
fn link(from: &Path, to: &Path) {
    fs::rename(from, to).expect("it moves");
    symlink(to, from).expect("a link");
}

/// Leaves a link where a folder may come.
fn link_new(from: &Path, to: &Path) {
    fs::create_dir_all(from.parent().expect("its folder")).expect("a folder");
    symlink(to, from).expect("a link");
}

/// A path that leads elsewhere, by its name or by a link, and what isn't the test's own. The other
/// folder stands for the user's. It is as it was, and at none of the sockets somebody was asked.
fn a_way_out_of_its_folder_ends_it_first() {
    type But = fn(&mut Command, &Path, &Path);
    let wrong: [(&str, &str, But); 21] = [
        (
            "another home",
            "HOME isn't the copy's own",
            |app, _, other| {
                app.env("HOME", other);
            },
        ),
        (
            "another home for AppKit",
            "CFFIXED_USER_HOME isn't the copy's own",
            |app, _, other| {
                app.env("CFFIXED_USER_HOME", other);
            },
        ),
        (
            "a linked home",
            "/home is behind a link",
            |_, root, other| {
                link(&root.join("home"), &other.join("home"));
            },
        ),
        (
            "a linked page",
            "/page is behind a link",
            |_, root, other| {
                link(&root.join("page"), &other.join("page"));
            },
        ),
        (
            "a linked folder for its data",
            "Application Support/com.squashmerge.combine-copy-test is a link",
            |_, root, other| link(&data_folders(root)[0], &other.join("data")),
        ),
        (
            "a linked folder for the probe's data",
            "/probe is behind a link",
            |_, root, other| link(&data_folders(root)[1], &other.join("data")),
        ),
        (
            "a linked folder for its cache",
            "Library/Caches is a link",
            |_, root, other| link_new(&root.join("home/Library/Caches"), other),
        ),
        (
            "a linked folder for the probe's cache",
            "/probe/cache is a link",
            |_, root, other| link_new(&root.join("probe/cache"), other),
        ),
        (
            "linked hosts",
            "combine-copy-test/hosts.json is a link",
            |_, root, other| {
                link(
                    &data_folders(root)[0].join("hosts.json"),
                    &other.join("hosts"),
                )
            },
        ),
        (
            "the probe's hosts linked",
            "/probe/hosts.json is a link",
            |_, root, other| {
                link(
                    &data_folders(root)[1].join("hosts.json"),
                    &other.join("hosts"),
                )
            },
        ),
        (
            "a linked folder for herdr's look",
            ".config/herdr-app is a link",
            |_, root, other| link_new(&root.join("home/.config/herdr-app"), other),
        ),
        (
            "a linked file of herdr's look",
            "herdr-app/settings.json is a link",
            |_, root, other| {
                let look = root.join("home/.config/herdr-app");
                fs::create_dir_all(&look).expect("a folder");
                symlink(other.join("canary"), look.join("settings.json")).expect("a link");
            },
        ),
        (
            "another daemon",
            "daemon.sock isn't in the copy's folder",
            |app, root, other| {
                let daemon = other.join("daemon.sock");
                app.env(DAEMON, &daemon);
                write_hosts(root, &hosts(&[json!({ "name": "copy", "socket": daemon })]));
            },
        ),
        (
            "a daemon behind a link",
            "daemon.sock is behind a link",
            |app, root, other| {
                symlink(other, root.join("run")).expect("a link");
                let daemon = root.join("run/daemon.sock");
                app.env(DAEMON, &daemon);
                write_hosts(root, &hosts(&[json!({ "name": "copy", "socket": daemon })]));
            },
        ),
        (
            "the user's look",
            "HERDR_APP_HOME is set",
            |app, _, other| {
                app.env("HERDR_APP_HOME", other);
            },
        ),
        (
            "a probe's data elsewhere",
            "isn't in the copy's folder",
            |app, _, other| {
                app.env("COMBINE_CSP_PROBE_DATA", other);
            },
        ),
        (
            "a probe's result elsewhere",
            "probe.json isn't in the copy's folder",
            |app, _, other| {
                app.env("COMBINE_CSP_PROBE_OUT", other.join("probe.json"));
            },
        ),
        ("another identifier", "it runs as", |_, root, _| {
            let facts = root.join("Copy.app/Contents/Info.plist");
            let text = fs::read_to_string(&facts).expect("its facts");
            let text = text.replace(IDENTIFIER, "com.squashmerge.other-test");
            fs::write(facts, text).expect("its facts");
        }),
        (
            "another page than the test's",
            "without a wall",
            |_, root, _| {
                fs::write(root.join("page/more.js"), "").expect("a file");
            },
        ),
        (
            "a page that asks for a wall which isn't there",
            "nothing refused to reach 127.0.0.1",
            |app, root, other| {
                app.env(wall::OUTSIDE, other.join("canary"));
                app.env(wall::HOME, other);
                fs::write(root.join("page/more.js"), "").expect("a file");
            },
        ),
        (
            "a bundle with a daemon in it",
            "without a wall",
            |_, root, _| {
                fs::create_dir(root.join("Copy.app/Contents/Resources")).expect("a folder");
            },
        ),
    ];
    for (what, says, but) in wrong {
        let other = ShortTempDir::new();
        let other = other.path().canonicalize().expect("the other folder");
        fs::write(other.join("canary"), "the user's").expect("a canary");
        let (decoys, before) = (OnceCell::new(), OnceCell::new());
        let mut copy = start(&Start {
            but: &|app, root| {
                let both = [&other, root].map(|at| Decoy::at(&at.join("daemon.sock")));
                assert!(decoys.set(both).is_ok());
                but(app, root, &other);
                assert!(before.set(all_in(&other)).is_ok());
            },
            ..USUAL
        });
        assert_eq!(copy.ended(), Some(REFUSED), "{what}: {}", copy.log());
        assert!(copy.log().contains(says), "{what}: {}", copy.log());
        assert!(!copy.root.join("drive.sock").exists(), "{what}");
        for decoy in decoys.get().expect("the decoys") {
            decoy.heard_nothing(what);
        }
        assert_eq!(Some(&all_in(&other)), before.get(), "{what}");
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

    // The caller is killed, and has no time to let go.
    let mut copy = start(&Start {
        by_a_shell: true,
        ..USUAL
    });
    copy.is_ready();
    assert_eq!(copy.gone.try_recv(), Err(TryRecvError::Empty));
    copy.app.kill().expect("the shell is killed");
    assert_eq!(copy.ended(), None);
    assert!(copy.log().contains("its caller is done"), "{}", copy.log());
}

/// The main thread is stuck, so the app can't end as it does otherwise.
fn it_ends_though_it_hangs() {
    let mut copy = start(&USUAL);
    copy.is_ready();
    copy.ask(&json!({ "op": "hang" }));
    let since = Instant::now();
    drop(copy.life.take());
    assert_eq!(copy.ended(), Some(HUNG), "{}", copy.log());
    assert!(since.elapsed() > Duration::from_secs(4));
}
