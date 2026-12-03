#![cfg(feature = "test-support")]
//! `StreamCliRunner` against real processes: fixture scripts written into a scratch folder.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::sources::StreamCliRunner;
use combined::model::SpaceId;
use combined::ports::{
    RunningCommand, StreamCommand, StreamEnd, StreamLine, StreamRunner, StreamSink,
    STREAM_LINE_READ_MAX_BYTES,
};
use combined::testing::{wait_until, ShortTempDir};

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
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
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
