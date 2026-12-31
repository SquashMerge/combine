#![cfg(feature = "test-support")]
//! `StreamCliRunner` against real processes: fixture scripts written into a scratch folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::sources::StreamCliRunner;
use combined::core::{line_text, sample_lines_json};
use combined::model::{Checkout, SpaceId};
use combined::ports::{
    DirRefusal, LineReading, ProjectDirs, RunningCommand, StreamCommand, StreamEnd, StreamLine,
    StreamRunner, StreamSink, STREAM_LINE_READ_MAX_BYTES,
};
use combined::testing::{wait_until, write_executable, ShortTempDir};
use serde_json::Value;

/// How long a test waits for the runner to report or for a process to be gone. It only matters
/// when something is wrong.
const BOUND: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Line(Vec<u8>, bool),
    End(StreamEnd),
}

struct Channel(std::sync::Mutex<mpsc::Sender<Heard>>);

impl StreamSink for Channel {
    fn line(&self, line: StreamLine) {
        let _ = self
            .0
            .lock()
            .unwrap()
            .send(Heard::Line(line.bytes, line.cut));
    }

    fn ended(&self, end: StreamEnd) {
        let _ = self.0.lock().unwrap().send(Heard::End(end));
    }

    fn admits(&self) -> bool {
        true
    }
}

struct Rig {
    scratch: ShortTempDir,
    cwd: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        let scratch = ShortTempDir::new();
        let cwd = scratch.path().join("space");
        fs::create_dir(&cwd).unwrap();
        Rig { scratch, cwd }
    }

    fn script(&self, name: &str, body: &str) -> String {
        let path = self.scratch.path().join(name);
        write_executable(&path, &format!("#!/bin/sh\n{body}\n"));
        path.to_str().unwrap().to_string()
    }

    fn space(&self) -> SpaceId {
        SpaceId(self.cwd.to_str().unwrap().to_string())
    }

    fn command(&self, program: &str, args: &[&str]) -> StreamCommand {
        StreamCommand {
            program: program.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            env: BTreeMap::new(),
            cwd: self.cwd.to_str().unwrap().to_string(),
            reading: LineReading::Log,
        }
    }

    fn start(&self, command: StreamCommand) -> (Box<dyn RunningCommand>, Heards) {
        let (tx, rx) = mpsc::channel();
        let running = runner().start(
            self.space(),
            command,
            Arc::new(Channel(std::sync::Mutex::new(tx))),
        );
        (running, Heards(rx))
    }

    /// Runs the command to its end and gives everything the sink heard.
    fn run(&self, command: StreamCommand) -> Vec<Heard> {
        let (_running, heards) = self.start(command);
        heards.until_end()
    }
}

struct Heards(mpsc::Receiver<Heard>);

impl Heards {
    fn next(&self) -> Heard {
        self.0.recv_timeout(BOUND).expect("the runner reported")
    }

    fn until_end(&self) -> Vec<Heard> {
        let mut heard = Vec::new();
        loop {
            let next = self.next();
            let ended = matches!(next, Heard::End(_));
            heard.push(next);
            if ended {
                return heard;
            }
        }
    }
}

fn runner() -> StreamCliRunner {
    StreamCliRunner::new(
        Some(PathBuf::from("/home/fixture")),
        Arc::new(FsProjectDirs),
    )
}

fn line(text: &str) -> Heard {
    Heard::Line(text.as_bytes().to_vec(), false)
}

fn alive(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", pid])
        .output()
        .unwrap()
        .status
        .success()
}

fn read_pid(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let pid = text.trim();
    (!pid.is_empty() && text.ends_with('\n')).then(|| pid.to_string())
}

/// Kills a fixture's grandchild when a test ends, so a failing test leaves nothing running.
struct Reaper(PathBuf);

impl Drop for Reaper {
    fn drop(&mut self) {
        if let Some(pid) = read_pid(&self.0) {
            let _ = Command::new("/bin/kill").args(["-KILL", &pid]).output();
        }
    }
}

#[test]
fn lines_end_at_cr_lf_and_crlf_and_the_exit_status_comes_last() {
    let rig = Rig::new();
    let program = rig.script("lines.sh", "printf 'a\\nb\\r\\nc\\rd\\n\\ne'; exit 3");
    let heard = rig.run(rig.command(&program, &[]));
    assert_eq!(
        heard,
        [
            line("a"),
            line("b"),
            line("c"),
            line("d"),
            line(""),
            line("e"),
            Heard::End(StreamEnd::Exited(3)),
        ]
    );
}

#[test]
fn a_crlf_pair_split_across_reads_is_one_end() {
    let rig = Rig::new();
    let program = rig.script(
        "split.sh",
        "printf 'a\\r'; /bin/sleep 0.3; printf '\\nb\\n'",
    );
    let heard = rig.run(rig.command(&program, &[]));
    assert_eq!(
        heard,
        [line("a"), line("b"), Heard::End(StreamEnd::Exited(0))]
    );
}

#[test]
fn a_long_line_keeps_its_first_4096_bytes_cut_and_drops_the_rest() {
    let rig = Rig::new();
    let program = rig.script(
        "long.sh",
        "head -c 10000 /dev/zero | tr '\\0' x; printf '\\nafter\\n'",
    );
    let heard = rig.run(rig.command(&program, &[]));
    assert_eq!(
        heard,
        [
            Heard::Line(vec![b'x'; STREAM_LINE_READ_MAX_BYTES], true),
            line("after"),
            Heard::End(StreamEnd::Exited(0)),
        ]
    );
}

#[test]
fn a_data_line_is_whole_up_to_65536_bytes_and_a_longer_one_is_given_once() {
    let rig = Rig::new();
    let program = rig.script(
        "data.sh",
        "head -c 65536 /dev/zero | tr '\\0' x; printf '\\r'; /bin/sleep 0.1; printf '\\n'
         head -c 200000 /dev/zero | tr '\\0' y; printf '\\nafter\\n'
         head -c 65537 /dev/zero | tr '\\0' z",
    );
    let heard = rig.run(StreamCommand {
        reading: LineReading::Data,
        ..rig.command(&program, &[])
    });
    let heard: Vec<(usize, u8, bool)> = heard
        .iter()
        .filter_map(|heard| match heard {
            Heard::Line(bytes, cut) => Some((bytes.len(), bytes[0], *cut)),
            _ => None,
        })
        .collect();
    assert_eq!(
        heard,
        [
            (65_536, b'x', false),
            (65_537, b'y', true),
            (5, b'a', false),
            (65_537, b'z', true),
        ]
    );
}

#[test]
fn a_line_is_emitted_at_the_limit_without_waiting_for_its_end() {
    let rig = Rig::new();
    let program = rig.script(
        "unended.sh",
        "head -c 4096 /dev/zero | tr '\\0' y; /bin/sleep 300",
    );
    let (running, heards) = rig.start(rig.command(&program, &[]));
    assert_eq!(
        heards.next(),
        Heard::Line(vec![b'y'; STREAM_LINE_READ_MAX_BYTES], true)
    );
    running.cancel();
    assert_eq!(heards.until_end(), [Heard::End(StreamEnd::Stopped)]);
}

#[test]
fn a_signal_is_reported_after_the_last_line() {
    let rig = Rig::new();
    let program = rig.script("signal.sh", "echo one; kill -KILL $$");
    let heard = rig.run(rig.command(&program, &[]));
    assert_eq!(heard, [line("one"), Heard::End(StreamEnd::Signal)]);
}

#[test]
fn a_missing_program_or_folder_is_a_spawn_failure() {
    let rig = Rig::new();
    let heard = rig.run(rig.command("/nonexistent/program", &[]));
    assert_eq!(heard, [Heard::End(StreamEnd::Spawn)]);

    let program = rig.script("ok.sh", "echo hi");
    let (tx, rx) = mpsc::channel();
    let gone = SpaceId(
        rig.scratch
            .path()
            .join("gone")
            .to_str()
            .unwrap()
            .to_string(),
    );
    let _running = runner().start(
        gone,
        rig.command(&program, &[]),
        Arc::new(Channel(std::sync::Mutex::new(tx))),
    );
    assert_eq!(Heards(rx).until_end(), [Heard::End(StreamEnd::Spawn)]);
}

#[test]
fn the_environment_is_the_base_set_and_the_entrys_env_only() {
    std::env::set_var("COMBINE_TEST_LEAK_195", "leaked");
    let rig = Rig::new();
    let mut command = rig.command("/usr/bin/env", &[]);
    command.env.insert("GH_HOST".into(), "example.test".into());
    let heard = rig.run(command);
    let Some((Heard::End(end), lines)) = heard.split_last() else {
        panic!("no end")
    };
    assert_eq!(*end, StreamEnd::Exited(0));
    let mut texts: Vec<String> = lines
        .iter()
        .map(|heard| match heard {
            Heard::Line(bytes, _) => String::from_utf8(bytes.clone()).unwrap(),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    texts.sort_unstable();
    assert_eq!(
        texts,
        [
            "GH_HOST=example.test",
            "HOME=/home/fixture",
            "LANG=en_US.UTF-8",
            "PATH=/usr/bin:/bin:/usr/sbin:/sbin",
        ]
    );
}

#[test]
fn the_command_runs_in_its_folder_with_no_stdin_and_stderr_is_not_read() {
    let rig = Rig::new();
    let program = rig.script("where.sh", "pwd -P; cat; echo noise >&2; echo done");
    let heard = rig.run(rig.command(&program, &[]));
    let cwd = fs::canonicalize(&rig.cwd).unwrap();
    assert_eq!(
        heard,
        [
            line(cwd.to_str().unwrap()),
            line("done"),
            Heard::End(StreamEnd::Exited(0)),
        ]
    );
}

#[test]
fn cancel_kills_the_whole_group_and_reports_stopped() {
    let rig = Rig::new();
    let pids = rig.scratch.path().join("pids");
    fs::create_dir(&pids).unwrap();
    let child = pids.join("child");
    let grandchild = pids.join("grandchild");
    let program = rig.script(
        "tree.sh",
        &format!(
            "echo $$ > {c}.tmp; mv {c}.tmp {c}\n/bin/sleep 300 &\necho $! > {g}.tmp; mv {g}.tmp {g}\necho ready\nwait",
            c = child.display(),
            g = grandchild.display()
        ),
    );
    let _reap_child = Reaper(child.clone());
    let _reap_grandchild = Reaper(grandchild.clone());
    let (running, heards) = rig.start(rig.command(&program, &[]));
    assert_eq!(heards.next(), line("ready"));
    assert!(wait_until(BOUND, || read_pid(&child).is_some()
        && read_pid(&grandchild).is_some()));
    let (child_pid, grandchild_pid) = (read_pid(&child).unwrap(), read_pid(&grandchild).unwrap());
    assert!(alive(&child_pid) && alive(&grandchild_pid));

    let cancelled = Instant::now();
    running.cancel();
    assert_eq!(heards.until_end(), [Heard::End(StreamEnd::Stopped)]);
    assert!(cancelled.elapsed() < Duration::from_secs(5));
    assert!(wait_until(BOUND, || !alive(&child_pid) && !alive(&grandchild_pid)));
}

#[test]
fn a_normal_exit_kills_what_the_command_left_in_its_group() {
    let rig = Rig::new();
    let pids = rig.scratch.path().join("pids");
    fs::create_dir(&pids).unwrap();
    let grandchild = pids.join("grandchild");
    let program = rig.script(
        "leaver.sh",
        &format!(
            "/bin/sleep 300 </dev/null >/dev/null 2>&1 &\necho $! > {g}.tmp; mv {g}.tmp {g}\necho bye",
            g = grandchild.display()
        ),
    );
    let _reap_grandchild = Reaper(grandchild.clone());
    let heard = rig.run(rig.command(&program, &[]));
    assert_eq!(heard, [line("bye"), Heard::End(StreamEnd::Exited(0))]);
    let grandchild_pid = read_pid(&grandchild).expect("the script wrote its child's pid");
    assert!(
        wait_until(BOUND, || !alive(&grandchild_pid)),
        "the command's background child outlived its end"
    );
}

#[test]
fn the_leaders_exit_ends_the_stream_while_a_child_holds_stdout() {
    let rig = Rig::new();
    let pids = rig.scratch.path().join("pids");
    fs::create_dir(&pids).unwrap();
    let grandchild = pids.join("grandchild");
    let program = rig.script(
        "holder.sh",
        &format!(
            "/bin/sleep 300 &\necho $! > {g}.tmp; mv {g}.tmp {g}\necho ready",
            g = grandchild.display()
        ),
    );
    let _reap_grandchild = Reaper(grandchild.clone());
    let (_running, heards) = rig.start(rig.command(&program, &[]));
    let started = Instant::now();
    let next = |heards: &Heards| {
        heards
            .0
            .recv_timeout(Duration::from_secs(5))
            .expect("the leader's exit was reported while its child held stdout")
    };
    assert_eq!(next(&heards), line("ready"));
    assert_eq!(next(&heards), Heard::End(StreamEnd::Exited(0)));
    assert!(started.elapsed() < Duration::from_secs(5));
    let grandchild_pid = read_pid(&grandchild).expect("the script wrote its child's pid");
    assert!(
        wait_until(BOUND, || !alive(&grandchild_pid)),
        "the child holding stdout outlived the leader's exit"
    );
}

#[test]
fn the_end_is_reported_once() {
    let rig = Rig::new();
    let program = rig.script("quick.sh", "echo x");
    let (running, heards) = rig.start(rig.command(&program, &[]));
    assert_eq!(
        heards.until_end(),
        [line("x"), Heard::End(StreamEnd::Exited(0))]
    );
    running.cancel();
    assert!(heards.0.recv_timeout(Duration::from_millis(300)).is_err());
}

/// A folder check that says when it is entered and waits until the test lets it go.
struct GateDirs {
    entered: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl ProjectDirs for GateDirs {
    fn check_dir(&self, _root: &SpaceId, _relative: &str) -> Result<(), DirRefusal> {
        let _ = self.entered.lock().unwrap().send(());
        let _ = self.release.lock().unwrap().recv_timeout(BOUND);
        Ok(())
    }

    fn is_checked_out(&self, _checkout: &Checkout) -> bool {
        true
    }
}

/// A sink whose answer to `admits` the test sets, as the server's answers from the newest
/// settings.
struct Fenced {
    heard: Mutex<mpsc::Sender<Heard>>,
    admits: AtomicBool,
}

impl StreamSink for Fenced {
    fn line(&self, line: StreamLine) {
        let _ = self
            .heard
            .lock()
            .unwrap()
            .send(Heard::Line(line.bytes, line.cut));
    }

    fn ended(&self, end: StreamEnd) {
        let _ = self.heard.lock().unwrap().send(Heard::End(end));
    }

    fn admits(&self) -> bool {
        self.admits.load(Ordering::SeqCst)
    }
}

enum WhileHeld {
    Nothing,
    Cancel,
    Revoke,
}

/// Starts a command through a runner whose folder check is held, does `act` while it is held,
/// releases it, and gives what the sink heard and whether the command ran. The command leaves
/// a marker file, or with `missing` is a program that doesn't exist, so a spawn attempted at all
/// ends `Spawn` rather than `Stopped`, whatever a cancel then kills.
fn held_check(act: WhileHeld, missing: bool) -> (Vec<Heard>, bool) {
    let rig = Rig::new();
    let marker = rig.scratch.path().join("spawned");
    let program = if missing {
        rig.scratch
            .path()
            .join("missing")
            .to_str()
            .unwrap()
            .to_string()
    } else {
        rig.script(
            "marker.sh",
            &format!("touch {}; echo started", marker.display()),
        )
    };
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let runner = StreamCliRunner::new(
        None,
        Arc::new(GateDirs {
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
        }),
    );
    let (tx, rx) = mpsc::channel();
    let sink = Arc::new(Fenced {
        heard: Mutex::new(tx),
        admits: AtomicBool::new(true),
    });
    let running = runner.start(
        rig.space(),
        rig.command(&program, &[]),
        Arc::clone(&sink) as Arc<dyn StreamSink>,
    );
    entered.recv_timeout(BOUND).expect("the folder check began");
    match act {
        WhileHeld::Nothing => {}
        WhileHeld::Cancel => running.cancel(),
        WhileHeld::Revoke => sink.admits.store(false, Ordering::SeqCst),
    }
    release.send(()).unwrap();
    let heard = Heards(rx).until_end();
    (heard, marker.exists())
}

#[test]
fn a_command_whose_folder_check_is_released_untouched_runs() {
    let (heard, ran) = held_check(WhileHeld::Nothing, false);
    assert_eq!(heard, [line("started"), Heard::End(StreamEnd::Exited(0))]);
    assert!(ran);
    let (heard, _) = held_check(WhileHeld::Nothing, true);
    assert_eq!(heard, [Heard::End(StreamEnd::Spawn)]);
}

#[test]
fn a_cancel_during_the_folder_check_starts_nothing() {
    for missing in [false, true] {
        let (heard, ran) = held_check(WhileHeld::Cancel, missing);
        assert_eq!(
            heard,
            [Heard::End(StreamEnd::Stopped)],
            "a command cancelled during its folder check was spawned (missing: {missing})"
        );
        assert!(!ran, "a command cancelled during its folder check ran");
    }
}

#[test]
fn a_revocation_during_the_folder_check_starts_nothing() {
    for missing in [false, true] {
        let (heard, ran) = held_check(WhileHeld::Revoke, missing);
        assert_eq!(
            heard,
            [Heard::End(StreamEnd::Stopped)],
            "a command revoked during its folder check was spawned (missing: {missing})"
        );
        assert!(!ran, "a command revoked during its folder check ran");
    }
}

/// The `/bin/cat` children of this test process: the runners' group keepers.
fn keepers() -> Vec<String> {
    let listing = Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,ppid=,command="])
        .output()
        .unwrap();
    let me = std::process::id().to_string();
    String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|row| {
            let mut fields = row.split_whitespace();
            let (pid, ppid) = (fields.next()?, fields.next()?);
            let command: Vec<&str> = fields.collect();
            (ppid == me && command == ["/bin/cat"]).then(|| pid.to_string())
        })
        .collect()
}

/// A sink whose `admits` says when it is entered, waits until the test lets it go, and admits.
struct HeldAdmission {
    heard: Mutex<mpsc::Sender<Heard>>,
    entered: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl StreamSink for HeldAdmission {
    fn line(&self, line: StreamLine) {
        let _ = self
            .heard
            .lock()
            .unwrap()
            .send(Heard::Line(line.bytes, line.cut));
    }

    fn ended(&self, end: StreamEnd) {
        let _ = self.heard.lock().unwrap().send(Heard::End(end));
    }

    fn admits(&self) -> bool {
        let _ = self.entered.lock().unwrap().send(());
        let _ = self.release.lock().unwrap().recv_timeout(BOUND);
        true
    }
}

#[test]
fn a_cancel_while_admission_waits_starts_nothing_and_reaps_the_keeper() {
    let rig = Rig::new();
    // A program that doesn't exist: a spawn attempted at all ends `Spawn`.
    let missing = rig.scratch.path().join("missing");
    let (tx, rx) = mpsc::channel();
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let running = runner().start(
        rig.space(),
        rig.command(missing.to_str().unwrap(), &[]),
        Arc::new(HeldAdmission {
            heard: Mutex::new(tx),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
        }),
    );
    entered.recv_timeout(BOUND).expect("admission was asked");
    let waiting = keepers();
    assert!(!waiting.is_empty(), "the keeper starts before admission");
    running.cancel();
    release.send(()).unwrap();
    assert_eq!(
        Heards(rx).until_end(),
        [Heard::End(StreamEnd::Stopped)],
        "a command cancelled while admission waited was spawned"
    );
    assert!(
        wait_until(BOUND, || waiting.iter().all(|pid| !alive(pid))),
        "a keeper was left unreaped"
    );
}

#[test]
fn the_reader_lets_go_when_a_process_outside_the_group_holds_stdout() {
    let rig = Rig::new();
    let pids = rig.scratch.path().join("pids");
    fs::create_dir(&pids).unwrap();
    let outsider = pids.join("outsider");
    // The child leaves the stream's process group, records its pid, then sleeps holding stdout.
    let program = rig.script(
        "outsider.sh",
        &format!(
            "/usr/bin/perl -e 'setpgrp(0, 0); open(my $f, \">\", \"$ARGV[0].tmp\") or die; print $f \"$$\\n\"; close($f); rename(\"$ARGV[0].tmp\", $ARGV[0]); exec(\"/bin/sleep\", \"300\")' {o} &\nwhile [ ! -f {o} ]; do /bin/sleep 0.05; done\necho ready",
            o = outsider.display()
        ),
    );
    let _reap_outsider = Reaper(outsider.clone());
    let (tx, rx) = mpsc::channel();
    let sink = Arc::new(Channel(std::sync::Mutex::new(tx)));
    let running = runner().start(
        rig.space(),
        rig.command(&program, &[]),
        Arc::clone(&sink) as Arc<dyn StreamSink>,
    );
    let heards = Heards(rx);
    assert_eq!(
        heards.until_end(),
        [line("ready"), Heard::End(StreamEnd::Exited(0))]
    );
    drop(running);
    assert!(
        wait_until(Duration::from_secs(5), || Arc::strong_count(&sink) == 1),
        "the reader kept the sink (and stdout) after the end"
    );
    // A process outside the stream's group is not the daemon's to kill.
    let outsider_pid = read_pid(&outsider).expect("the child wrote its pid");
    assert!(alive(&outsider_pid));
}

#[test]
fn a_last_line_without_an_end_counts_when_the_drain_gives_up() {
    let rig = Rig::new();
    let pids = rig.scratch.path().join("pids");
    fs::create_dir(&pids).unwrap();
    let outsider = pids.join("outsider");
    // A child outside the group holds stdout, so the drain ends at its deadline, not at the end
    // of stdout; the leader's last line has no end.
    let program = rig.script(
        "unterminated.sh",
        &format!(
            "/usr/bin/perl -e 'setpgrp(0, 0); open(my $f, \">\", \"$ARGV[0].tmp\") or die; print $f \"$$\\n\"; close($f); rename(\"$ARGV[0].tmp\", $ARGV[0]); exec(\"/bin/sleep\", \"300\")' {o} &\nwhile [ ! -f {o} ]; do /bin/sleep 0.05; done\nprintf 'ready\\nlast line'",
            o = outsider.display()
        ),
    );
    let _reap_outsider = Reaper(outsider.clone());
    let heard = rig.run(rig.command(&program, &[]));
    assert_eq!(
        heard,
        [
            line("ready"),
            line("last line"),
            Heard::End(StreamEnd::Exited(0))
        ],
        "the last line was lost at the drain's deadline"
    );
}

/// A supervisor hold: the runner's cancel hook says when a supervisor has received a cancel,
/// and keeps it there, before it acts, until the test lets it go.
struct CancelHold {
    entered: mpsc::Receiver<()>,
    release: mpsc::Sender<()>,
}

fn held_runner() -> (StreamCliRunner, CancelHold) {
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(entered_tx);
    let release_rx = Mutex::new(release_rx);
    let hook = Arc::new(move || {
        let _ = entered_tx.lock().unwrap().send(());
        let _ = release_rx.lock().unwrap().recv_timeout(BOUND);
    });
    (
        runner().with_cancel_hook(hook),
        CancelHold { entered, release },
    )
}

/// Starts a command that prints `ready`, then `partial` with no end, then sleeps, under a held
/// runner; gives the handle, what the sink hears, the hold and the command's pid.
fn partial_line(rig: &Rig) -> (Box<dyn RunningCommand>, Heards, CancelHold, String, Reaper) {
    let pid = rig.scratch.path().join("pid");
    let program = rig.script(
        "partial.sh",
        &format!(
            "echo $$ > {p}.tmp; mv {p}.tmp {p}\nprintf 'ready\\npartial'\nexec /bin/sleep 300",
            p = pid.display()
        ),
    );
    let reaper = Reaper(pid.clone());
    let (runner, hold) = held_runner();
    let (tx, rx) = mpsc::channel();
    let running = runner.start(
        rig.space(),
        rig.command(&program, &[]),
        Arc::new(Channel(std::sync::Mutex::new(tx))),
    );
    let heards = Heards(rx);
    assert_eq!(heards.next(), line("ready"));
    assert!(wait_until(BOUND, || read_pid(&pid).is_some()));
    // The reader has the partial line by now.
    std::thread::sleep(Duration::from_millis(200));
    (running, heards, hold, read_pid(&pid).unwrap(), reaper)
}

/// With the supervisor held before it acts on the cancel, the command dies and stdout ends:
/// the reader reaches the end of stdout with the partial line, and must drop it.
fn assert_partial_dropped(heards: &Heards, hold: &CancelHold, pid: &str) {
    assert!(
        wait_until(BOUND, || !alive(pid)),
        "the command outlived its kill"
    );
    if let Ok(heard) = heards.0.recv_timeout(Duration::from_millis(500)) {
        panic!("the reader gave {heard:?} at the end of stdout after a cancel");
    }
    hold.release.send(()).unwrap();
    assert_eq!(heards.until_end(), [Heard::End(StreamEnd::Stopped)]);
}

#[test]
fn a_cancel_drops_a_last_line_without_an_end() {
    let rig = Rig::new();
    let (running, heards, hold, pid, _reaper) = partial_line(&rig);
    running.cancel();
    hold.entered
        .recv_timeout(BOUND)
        .expect("the supervisor got the cancel");
    // The kill the supervisor would make, made while it is held: stdout ends at once.
    let _ = Command::new("/bin/kill").args(["-KILL", &pid]).output();
    assert_partial_dropped(&heards, &hold, &pid);
}

#[test]
fn kill_now_drops_a_last_line_without_an_end_before_the_supervisor_acts() {
    let rig = Rig::new();
    let (running, heards, hold, pid, _reaper) = partial_line(&rig);
    running.kill_now();
    hold.entered
        .recv_timeout(BOUND)
        .expect("the supervisor got the cancel");
    assert_partial_dropped(&heards, &hold, &pid);
}

/// The environment variable that makes [`kill_now_then_exit`] a helper process's body: the
/// folder it works in.
const KILL_NOW_HELPER: &str = "COMBINE_STREAM_KILL_NOW_HELPER";

/// In a helper process only: starts a quiet command, kills it with `kill_now` and exits the
/// process at once, as a stopping daemon does. Elsewhere it does nothing.
#[test]
fn kill_now_then_exit() {
    let Some(dir) = std::env::var_os(KILL_NOW_HELPER) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let cwd = dir.join("space");
    fs::create_dir_all(&cwd).unwrap();
    let pid = dir.join("pid");
    let program = dir.join("quiet.sh");
    write_executable(
        &program,
        &format!(
            "#!/bin/sh\necho $$ > {p}.tmp; mv {p}.tmp {p}\necho ready\nexec /bin/sleep 300\n",
            p = pid.display()
        ),
    );
    let (tx, rx) = mpsc::channel();
    let running = runner().start(
        SpaceId(cwd.to_str().unwrap().to_string()),
        StreamCommand {
            program: program.to_str().unwrap().to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: cwd.to_str().unwrap().to_string(),
            reading: LineReading::Log,
        },
        Arc::new(Channel(std::sync::Mutex::new(tx))),
    );
    assert_eq!(Heards(rx).next(), line("ready"));
    running.kill_now();
    std::process::exit(0);
}

#[test]
fn kill_now_kills_the_group_before_a_daemon_that_exits_next_is_gone() {
    let scratch = ShortTempDir::new();
    let pid = scratch.path().join("pid");
    let _reap = Reaper(pid.clone());
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "kill_now_then_exit",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(KILL_NOW_HELPER, scratch.path())
        .status()
        .unwrap();
    assert!(status.success(), "the helper process failed: {status}");
    let pid = read_pid(&pid).expect("the command wrote its pid");
    assert!(
        wait_until(Duration::from_secs(3), || !alive(&pid)),
        "the command outlived the process that killed it with kill_now"
    );
}

/// What a sink that also hears the runner's acknowledgements heard, in order.
#[derive(Debug, PartialEq, Eq)]
enum Acked {
    Spawned,
    Line,
    Exited,
    End(StreamEnd),
}

struct Acks(Mutex<mpsc::Sender<Acked>>);

impl StreamSink for Acks {
    fn line(&self, _line: StreamLine) {
        let _ = self.0.lock().unwrap().send(Acked::Line);
    }

    fn ended(&self, end: StreamEnd) {
        let _ = self.0.lock().unwrap().send(Acked::End(end));
    }

    fn admits(&self) -> bool {
        true
    }

    fn spawned(&self) {
        let _ = self.0.lock().unwrap().send(Acked::Spawned);
    }

    fn exited(&self) {
        let _ = self.0.lock().unwrap().send(Acked::Exited);
    }
}

fn acked(space: SpaceId, command: StreamCommand) -> Vec<Acked> {
    let (tx, rx) = mpsc::channel();
    let _running = runner().start(space, command, Arc::new(Acks(Mutex::new(tx))));
    let mut heard = Vec::new();
    loop {
        let next = rx.recv_timeout(BOUND).expect("the runner reported");
        let ended = matches!(next, Acked::End(_));
        heard.push(next);
        if ended {
            return heard;
        }
    }
}

#[test]
fn the_spawn_is_acknowledged_before_any_line_and_the_exit_before_the_end() {
    let rig = Rig::new();
    let program = rig.script("acks.sh", "echo one; echo two");
    let heard = acked(rig.space(), rig.command(&program, &[]));
    assert_eq!(heard.first(), Some(&Acked::Spawned), "{heard:?}");
    assert_eq!(heard.last(), Some(&Acked::End(StreamEnd::Exited(0))));
    assert_eq!(heard.iter().filter(|a| **a == Acked::Line).count(), 2);
    assert_eq!(heard.iter().filter(|a| **a == Acked::Spawned).count(), 1);
    assert_eq!(heard.iter().filter(|a| **a == Acked::Exited).count(), 1);
}

#[test]
fn a_command_that_never_spawns_is_never_acknowledged() {
    let rig = Rig::new();
    let heard = acked(rig.space(), rig.command("/nonexistent/program", &[]));
    assert_eq!(heard, [Acked::End(StreamEnd::Spawn)]);
    let program = rig.script("ok.sh", "echo hi");
    let gone = SpaceId(
        rig.scratch
            .path()
            .join("gone")
            .to_str()
            .unwrap()
            .to_string(),
    );
    let heard = acked(gone, rig.command(&program, &[]));
    assert_eq!(heard, [Acked::End(StreamEnd::Spawn)]);
}

#[test]
fn run_loader_sample_lines_match_the_lines_a_stream_reads() {
    let rig = Rig::new();
    let lines = [
        "x".repeat(4_095),
        "x".repeat(4_096),
        "x".repeat(4_097),
        format!("{}\u{e9}", "x".repeat(4_093)),
        "\u{e9}".repeat(2_048),
        format!("{}\u{e9}", "x".repeat(4_095)),
        "a\u{1b}[0mb".to_owned(),
    ];
    let file = rig.scratch.path().join("lines.txt");
    fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();
    let program = rig.script("cat.sh", &format!("cat {}", file.display()));
    let live: Vec<String> = rig
        .run(rig.command(&program, &[]))
        .into_iter()
        .filter_map(|heard| match heard {
            Heard::Line(bytes, cut) => Some(line_text(&bytes, cut)),
            Heard::End(_) => None,
        })
        .collect();
    let sample: Value = serde_json::from_str(&sample_lines_json(&lines, 0)).unwrap();
    let sample: Vec<&str> = sample
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert_eq!(live.len(), lines.len());
    for (n, (live, sample)) in live.iter().zip(&sample).enumerate() {
        assert_eq!(live, sample, "line {n} of {} bytes", lines[n].len());
    }
}
