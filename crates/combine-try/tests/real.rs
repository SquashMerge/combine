//! The helper as it ships, with Apple's simulator and a small app (support/try_app). `sh
//! tools/verify-try` builds the app and runs this. Every phone is in a device set of this test.
#![cfg(target_os = "macos")]

use std::collections::BTreeSet;
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    read_try_frame, write_try_frame, TryAnswer, TryAsk, TryFailure, TryFrame, TryRequest, TrySaid,
    TryScheme,
};

const LONG: Duration = Duration::from_secs(700);
/// macOS's longest path of a socket.
const SOCKET_MAX: usize = 103;
/// A home folder with a name as long as an account's gets.
const LONG_HOME: &str = "/Users/a-rather-long-account-name";

fn until(what: impl Fn() -> bool) {
    let end = Instant::now() + LONG;
    while !what() {
        assert!(Instant::now() < end, "it took too long");
        thread::sleep(Duration::from_millis(100));
    }
}

fn output(program: &str, args: &[&str]) -> String {
    let said = Command::new(program).args(args).output().unwrap();
    String::from_utf8_lossy(&said.stdout).into_owned()
}

/// What Xcode shows.
fn others() -> String {
    output("/usr/bin/xcrun", &["simctl", "list", "-j", "devices"])
}

struct Test {
    dir: PathBuf,
    child: Child,
    socket: Option<UnixStream>,
    next: u64,
}

impl Test {
    fn folders(&self) -> PathBuf {
        self.dir.join("try")
    }

    fn new(name: &str) -> Test {
        // As deep as the daemon's folder for tests is, for somebody with a long name.
        let deep = format!("{LONG_HOME}/.local/state/combine/0123456789abcdef");
        // tools/verify-try sweeps this folder, also when this program was stopped.
        let base = std::env::var("COMBINE_TRY_ROOT").expect("run sh tools/verify-try");
        let base = fs::canonicalize(base).unwrap();
        let short = format!("{}-{name}", std::process::id());
        let pad = deep
            .len()
            .saturating_sub(base.as_os_str().len() + short.len() + 2);
        let dir = base.join(format!("{short}-{}", "x".repeat(pad)));
        fs::create_dir_all(&dir).unwrap();
        let (ours, its) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(LONG)).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_combine-try"))
            .args(["run", "--folder"])
            .arg(dir.join("try"))
            .stdin(Stdio::from(OwnedFd::from(its)))
            .spawn()
            .unwrap();
        Test {
            dir,
            child,
            socket: Some(ours),
            next: 0,
        }
    }

    fn send(&mut self, ask: TryAsk) {
        self.next += 1;
        let bytes = serde_json::to_vec(&TryRequest { id: self.next, ask }).unwrap();
        write_try_frame(self.socket.as_mut().unwrap(), &TryFrame::Message(bytes)).unwrap();
    }

    fn ask(&mut self, ask: TryAsk) -> TryAnswer {
        self.send(ask);
        loop {
            let Some(TryFrame::Message(bytes)) =
                read_try_frame(self.socket.as_mut().unwrap()).unwrap()
            else {
                panic!("no answer")
            };
            match serde_json::from_slice(&bytes).unwrap() {
                TrySaid::Answer { id, answer } if id == self.next => return answer,
                other => println!("{other:?}"),
            }
        }
    }

    fn start(&mut self) -> String {
        let began = Instant::now();
        match self.ask(TryAsk::Start {
            model: None,
            scheme: Some(TryScheme::Dark),
        }) {
            TryAnswer::Started {
                phone,
                model,
                system,
            } => {
                println!(
                    "{model} with {system} after {:.0} s",
                    began.elapsed().as_secs_f32()
                );
                phone
            }
            other => panic!("{other:?}"),
        }
    }

    fn open(&mut self, args: &[&str]) -> TryAnswer {
        let app = std::env::var("COMBINE_TRY_APP").expect("run sh tools/verify-try");
        self.ask(TryAsk::Open {
            app,
            args: args.iter().map(ToString::to_string).collect(),
        })
    }

    fn sweep(&self) -> bool {
        let mut command = Command::new(env!("CARGO_BIN_EXE_combine-try"));
        command
            .args(["sweep", "--folder"])
            .arg(self.folders())
            .status()
            .unwrap()
            .success()
    }

    fn folder(&self) -> Option<PathBuf> {
        // The helper makes it, a moment after its start.
        let mut entries = fs::read_dir(self.folders()).ok()?;
        entries.next().map(|entry| entry.unwrap().path())
    }

    fn assert_nothing_left(&self, phone: &str) {
        assert_eq!(self.folder(), None);
        let logs = PathBuf::from(std::env::var_os("HOME").unwrap())
            .join("Library/Logs/CoreSimulator")
            .join(phone);
        assert!(!logs.exists());
        until(|| !output("/bin/ps", &["-Aww", "-o", "command="]).contains(phone));
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        // It takes its phone away when the other end closes.
        self.socket = None;
        let _ = self.child.wait();
        if self.sweep() && self.folder().is_none() {
            let _ = fs::remove_dir_all(&self.dir);
        } else {
            println!("something is left in {}", self.dir.display());
        }
    }
}

/// Every socket in a folder, with its path's length.
fn sockets(folder: &Path, found: &mut Vec<(usize, PathBuf)>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            sockets(&entry.path(), found);
        } else if kind.is_socket() {
            found.push((entry.path().as_os_str().len(), entry.path()));
        }
    }
}

/// The processes that have a file open.
fn holders(file: &Path) -> BTreeSet<u32> {
    output("/usr/sbin/lsof", &["-t", "--", file.to_str().unwrap()])
        .lines()
        .map(|pid| pid.parse().unwrap())
        .collect()
}

#[test]
#[ignore = "needs Apple's simulator: sh tools/verify-try"]
fn it_shows_the_app_and_leaves_nothing() {
    let mut test = Test::new("whole");
    let phone = test.start();
    let opened = test.open(&["hello"]);
    assert!(matches!(opened, TryAnswer::Opened { .. }), "{opened:?}");
    let TryAnswer::Picture {
        width,
        height,
        app_running,
    } = test.ask(TryAsk::Picture {})
    else {
        panic!()
    };
    let Some(TryFrame::Picture { jpeg, .. }) =
        read_try_frame(test.socket.as_mut().unwrap()).unwrap()
    else {
        panic!()
    };
    println!("a picture of {width} x {height}, {} bytes", jpeg.len());
    assert!(app_running && jpeg.starts_with(&[0xff, 0xd8]) && width > 300 && height > 600);
    let TryAnswer::Log { text, .. } = test.ask(TryAsk::Log { from: 0 }) else {
        panic!()
    };
    assert!(text.contains("started with hello"), "{text}");

    // Apple's own services outlive the calls. None of them has the lock, or nobody could ever take it.
    let folder = test.folder().unwrap();
    assert_eq!(
        holders(&folder.join("lock")),
        BTreeSet::from([test.child.id()])
    );

    let mut found = Vec::new();
    sockets(&folder, &mut found);
    found.sort();
    println!(
        "{} sockets in {} ({} bytes): {:?}",
        found.len(),
        folder.display(),
        folder.as_os_str().len(),
        found.last()
    );
    assert!(
        found.iter().all(|(length, _)| *length <= SOCKET_MAX),
        "{found:?}"
    );

    assert!(!others().contains(&phone), "Xcode doesn't show it");
    // Nothing of the phone writes beside its folder: `found` has what is next to it with its name.
    let own = test.dir.file_name().unwrap().to_str().unwrap();
    let beside = fs::read_dir(test.dir.parent().unwrap()).unwrap();
    let found: Vec<_> = beside
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with(&own[..own.len() - 1]))
        .collect();
    assert_eq!(found, [own]);

    // An app that ends at once keeps the phone.
    let quits = test.open(&["--quit"]);
    assert!(
        matches!(&quits, TryAnswer::Failed { code: TryFailure::AppEnded, printed: Some(text), .. } if text.contains("--quit")),
        "{quits:?}"
    );
    assert!(matches!(test.open(&[]), TryAnswer::Opened { .. }));

    assert_eq!(test.ask(TryAsk::Stop {}), TryAnswer::Ended {});
    test.assert_nothing_left(&phone);
}

#[test]
#[ignore = "needs Apple's simulator: sh tools/verify-try"]
fn a_killed_helper_leaves_it_to_sweep() {
    let mut test = Test::new("killed");
    let phone = test.start();
    test.child.kill().unwrap();
    test.child.wait().unwrap();
    until(|| test.sweep() && test.folder().is_none());
    test.assert_nothing_left(&phone);
}

#[test]
#[ignore = "needs Apple's simulator: sh tools/verify-try"]
fn a_helper_killed_as_the_phone_starts_is_swept_after_the_call() {
    let mut test = Test::new("starts");
    test.send(TryAsk::Start {
        model: None,
        scheme: None,
    });
    let is_id = |text: &str| text.trim().len() == 36;
    until(|| {
        test.folder().is_some_and(|folder| {
            fs::read_to_string(folder.join("made")).is_ok_and(|text| is_id(&text))
        })
    });
    let phone = fs::read_to_string(test.folder().unwrap().join("made"))
        .unwrap()
        .trim()
        .to_owned();
    // `boot` or `bootstatus` is under way.
    thread::sleep(Duration::from_secs(1));
    test.child.kill().unwrap();
    test.child.wait().unwrap();
    until(|| test.sweep() && test.folder().is_none());
    test.assert_nothing_left(&phone);
}
