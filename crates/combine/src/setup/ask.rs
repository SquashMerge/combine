//! Runs one of the system's programs, or a herdr-core's `--version`, for an answer: with a time
//! limit, a cleared environment and a cap on what is read. `install-cli` runs here too, line by
//! line.

use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The most of an answer that is read. `launchctl print-disabled` lists every service.
const MAX_ANSWER: u64 = 1024 * 1024;
/// How long the output may stay open after the program ended. Longer means that something it
/// started holds it, and may not have said everything. The limit counts this time too.
const AFTER_END: Duration = Duration::from_millis(500);
const PAUSE: Duration = Duration::from_millis(10);

/// What a program answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Its exit code, or `None` when a signal ended it.
    pub code: Option<i32>,
    pub out: String,
}

/// The program's own name for messages.
fn name(program: &Path) -> String {
    let name = program.file_name().unwrap_or(program.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Runs `program`. The error says why there is no answer: it didn't start, took longer than
/// `limit`, said too much, or may not have said everything. A program over its limit is ended with
/// everything it started.
pub fn ask(
    program: &Path,
    arg0: Option<&str>,
    args: &[&str],
    env: &[(OsString, OsString)],
    dir: &Path,
    limit: Duration,
) -> Result<Answer, String> {
    answer(program, begin(program, arg0, args, env, dir)?, limit)
}

/// Starts `program` for [`answer`]. After an error nothing of it ran.
pub fn begin(
    program: &Path,
    arg0: Option<&str>,
    args: &[&str],
    env: &[(OsString, OsString)],
    dir: &Path,
) -> Result<Child, String> {
    let mut command = Command::new(program);
    if let Some(arg0) = arg0 {
        command.arg0(arg0);
    }
    command
        .args(args)
        .env_clear()
        .envs(env.iter().cloned())
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| format!("{} can't be run: {error}", name(program)))
}

/// The answer of a program that [`begin`] started.
pub fn answer(program: &Path, mut child: Child, limit: Duration) -> Result<Answer, String> {
    let deadline = Instant::now() + limit;
    let stdout = child.stdout.take().expect("the output is a pipe");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = stdout.take(MAX_ANSWER + 1);
        let mut chunk = [0; 8192];
        // The end of the channel is the end of the output.
        loop {
            let read = match stdout.read(&mut chunk) {
                Ok(0) => return,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                read => read.map(|count| chunk[..count].to_vec()),
            };
            let failed = read.is_err();
            if sender.send(read).is_err() || failed {
                return;
            }
        }
    });
    let mut bytes = Vec::new();
    let mut ended: Option<(ExitStatus, Instant)> = None;
    let mut open = true;
    let why = loop {
        if open {
            match receiver.recv_timeout(PAUSE) {
                Ok(Ok(chunk)) => bytes.extend(chunk),
                Ok(Err(error)) => {
                    break format!("{} can't be read: {error}", name(program));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => open = false,
            }
        } else {
            std::thread::sleep(PAUSE);
        }
        if bytes.len() as u64 > MAX_ANSWER {
            break format!("{} said more than expected", name(program));
        }
        if ended.is_none() {
            let status = child
                .try_wait()
                .map_err(|error| format!("{} can't be waited for: {error}", name(program)))?;
            ended = status.map(|status| (status, Instant::now()));
        }
        match ended {
            Some((_, at)) if open && at.elapsed() >= AFTER_END => {
                break format!(
                    "{} left something running that may still answer",
                    name(program)
                );
            }
            _ if Instant::now() >= deadline => {
                break format!(
                    "{} didn't answer within {} s",
                    name(program),
                    limit.as_secs()
                );
            }
            Some((status, _)) if !open => {
                return Ok(Answer {
                    code: status.code(),
                    out: String::from_utf8_lossy(&bytes).into_owned(),
                });
            }
            _ => {}
        }
    };
    // Once it was waited for, its number may be another program's.
    if ended.is_none() {
        end(&mut child);
    }
    Err(why)
}

/// How `install-cli` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// It and everything it started are gone. `None` is a signal's end.
    With(Option<i32>),
    /// It was ended at its limit, with everything it started.
    AtLimit,
    /// Something of it still runs, or still holds its output, after it was ended.
    StillRuns,
}

/// The script's output, as far as it was read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Open,
    Closed,
    /// It can't be read any more, so its end is never seen.
    Broken,
}

/// The most of one line that is kept, and how long programs get to end by themselves.
const MAX_LINE: usize = 2000;
/// The most lines that wait to be told. The script waits while there are as many.
const MAX_WAITING: usize = 256;
const GRACE: Duration = Duration::from_secs(5);

/// Runs `/bin/sh <script> <args>` and gives `line` each line of its output and errors. It returns
/// only when nothing of the script's process group runs any more and its output is closed, or says
/// so.
pub fn run_script(
    script: &Path,
    args: &[OsString],
    env: &[(OsString, OsString)],
    dir: &Path,
    limit: Duration,
    line: &mut dyn FnMut(String),
) -> Result<Ended, String> {
    let args: Vec<OsString> = [OsString::from(script)]
        .into_iter()
        .chain(args.iter().cloned())
        .collect();
    spawn_lines(Path::new("/bin/sh"), &args, env, dir, limit, line)
        .map_err(|error| format!("{} can't be run: {error}", name(script)))
}

/// [`run_script`] for any program.
fn spawn_lines(
    program: &Path,
    args: &[OsString],
    env: &[(OsString, OsString)],
    dir: &Path,
    limit: Duration,
    line: &mut dyn FnMut(String),
) -> std::io::Result<Ended> {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exec \"$0\" \"$@\" 2>&1"])
        .arg(program)
        .args(args)
        .env_clear()
        .envs(env.iter().cloned())
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let stdout = child.stdout.take().expect("the output is a pipe");
    let (sender, receiver) = mpsc::sync_channel(MAX_WAITING);
    std::thread::spawn(move || read_lines(stdout, &sender));
    Ok(watch(child, &receiver, limit, line))
}

/// Waits for the end of `child`, of its process group and of the output that [`read_lines`] sends.
fn watch(
    mut child: Child,
    receiver: &mpsc::Receiver<Option<String>>,
    limit: Duration,
    line: &mut dyn FnMut(String),
) -> Ended {
    let deadline = Instant::now() + limit;
    let group = child.id();
    let mut read = |output: &mut Output| match receiver.recv_timeout(PAUSE) {
        Ok(Some(text)) => line(text),
        Ok(None) => *output = Output::Closed,
        Err(RecvTimeoutError::Timeout) => {}
        Err(RecvTimeoutError::Disconnected) => {
            if *output == Output::Open {
                *output = Output::Broken;
            }
            std::thread::sleep(PAUSE);
        }
    };
    let mut ended = None;
    let mut output = Output::Open;
    // The script's own end isn't enough: something it started may still run, and one that left the
    // group shows only in the output, which it holds open. A quiet output isn't a closed one.
    while Instant::now() < deadline
        && (output == Output::Open || ended.is_none() || is_alive(group))
    {
        read(&mut output);
        if ended.is_none() {
            ended = child.try_wait().unwrap_or_default();
        }
    }
    let mut alive = is_alive(group);
    if let Some(status) = ended.filter(|_| output == Output::Closed && !alive) {
        return Ended::With(status.code());
    }
    for signal in ["-TERM", "-KILL"] {
        let end = Instant::now() + GRACE;
        if alive {
            let _ = kill(signal, group);
        }
        while alive && Instant::now() < end {
            std::thread::sleep(PAUSE);
            let _ = child.try_wait();
            alive = is_alive(group);
        }
    }
    // What was still in the output, up to its end.
    let end = Instant::now() + GRACE;
    while output == Output::Open && Instant::now() < end {
        read(&mut output);
    }
    if alive || output != Output::Closed {
        Ended::StillRuns
    } else {
        Ended::AtLimit
    }
}

/// Sends each line of `from`, cut to [`MAX_LINE`] and without control characters, and `None` at its
/// end. When it can't be read on, the channel ends without that.
fn read_lines(mut from: impl Read, to: &mpsc::SyncSender<Option<String>>) {
    let mut line = Vec::new();
    let mut chunk = [0; 4096];
    let send = |line: &mut Vec<u8>| {
        let text = String::from_utf8_lossy(line);
        let text = text.chars().filter(|c| !c.is_control()).collect();
        line.clear();
        to.send(Some(text)).is_ok()
    };
    let whole = loop {
        let count = match from.read(&mut chunk) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Ok(0) => break true,
            Err(_) => break false,
            Ok(count) => count,
        };
        for byte in &chunk[..count] {
            if *byte == b'\n' {
                if !send(&mut line) {
                    return;
                }
            } else if line.len() < MAX_LINE {
                line.push(*byte);
            }
        }
    };
    if !line.is_empty() {
        send(&mut line);
    }
    if whole {
        let _ = to.send(None);
    }
}

/// Signals the process group. An error means that `kill` itself couldn't run.
fn kill(signal: &str, group: u32) -> std::io::Result<bool> {
    Command::new("/bin/kill")
        .args([signal, "--", &format!("-{group}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
}

/// Whether anything of the process group still runs. Without an answer it does.
fn is_alive(group: u32) -> bool {
    kill("-0", group).unwrap_or(true)
}

/// Ends the program's whole group. The program isn't reaped yet, so the number is still its own.
fn end(child: &mut Child) {
    let _ = kill("-KILL", child.id());
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    /// Runs a script of these lines; gives how it ended and what it said.
    fn script(text: &str, limit: Duration) -> (Ended, Vec<String>) {
        let mut said = Vec::new();
        let args = ["-c".into(), text.into()];
        let sh = Path::new("/bin/sh");
        let ended = spawn_lines(sh, &args, &[], Path::new("/"), limit, &mut |line| {
            said.push(line)
        });
        (ended.unwrap(), said)
    }

    #[test]
    fn a_script_is_read_to_its_end_and_ended_with_its_children() {
        let long = Duration::from_secs(60);
        let (ended, said) = script("echo one; echo two >&2; printf 'th\\033ree'; exit 3", long);
        assert_eq!(
            (ended, said),
            (
                Ended::With(Some(3)),
                vec!["one".into(), "two".into(), "three".into()]
            )
        );
        // A child that outlives its shell is waited for, with and without the output.
        let (ended, said) = script("(sleep 1; echo late) & echo early", long);
        assert_eq!(
            (ended, said),
            (Ended::With(Some(0)), vec!["early".into(), "late".into()])
        );
        let start = Instant::now();
        let (ended, _) = script("sleep 1 >/dev/null 2>&1 &", long);
        assert_eq!(ended, Ended::With(Some(0)));
        assert!(start.elapsed() >= Duration::from_secs(1));
        // And ended at the limit, also when it doesn't want to.
        for text in [
            "sleep 90 & sleep 90",
            "sleep 90 >/dev/null 2>&1 &",
            "trap '' TERM; (trap '' TERM; while :; do sleep 1; done) & wait; wait",
        ] {
            let start = Instant::now();
            let (ended, _) = script(text, Duration::from_millis(500));
            assert_eq!(ended, Ended::AtLimit, "{text}");
            assert!(start.elapsed() < Duration::from_secs(40), "{text}");
        }
    }

    #[test]
    fn lines_wait_only_up_to_a_number() {
        let (sender, receiver) = mpsc::sync_channel(MAX_WAITING);
        let written = Arc::new(AtomicUsize::new(0));
        /// Lines without an end.
        struct Lines(Arc<AtomicUsize>);
        impl Read for Lines {
            fn read(&mut self, chunk: &mut [u8]) -> std::io::Result<usize> {
                chunk[..2].copy_from_slice(b"x\n");
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(2)
            }
        }
        let lines = Lines(written.clone());
        let reader = std::thread::spawn(move || read_lines(lines, &sender));
        std::thread::sleep(Duration::from_millis(300));
        let count = written.load(Ordering::SeqCst);
        assert!(count <= MAX_WAITING + 1, "{count}");
        drop(receiver);
        reader.join().unwrap();

        // More than that arrives whole when the listener is slow at first.
        let mut said = 0;
        let args = ["-c".into(), "yes | head -n 20000".into()];
        let sh = Path::new("/bin/sh");
        let env = [("PATH".into(), "/usr/bin:/bin".into())];
        let limit = Duration::from_secs(60);
        let ended = spawn_lines(sh, &args, &env, Path::new("/"), limit, &mut |_| {
            if said == 0 {
                std::thread::sleep(Duration::from_millis(300));
            }
            said += 1;
        });
        assert_eq!((ended.unwrap(), said), (Ended::With(Some(0)), 20000));
    }

    /// Starts the shell script that follows in a process group of its own.
    const APART: &str = "/usr/bin/perl -e 'setpgrp; exec @ARGV' /bin/sh -c";

    /// A child in a process group of its own that holds the output, quiet or not.
    #[test]
    fn an_output_that_stays_open_is_not_the_end() {
        for (child, late) in [("sleep 2; echo late", true), ("sleep 60", false)] {
            let text = format!("{APART} '{child}' & echo $!");
            let limit = Duration::from_secs(if late { 60 } else { 3 });
            let start = Instant::now();
            let (ended, said) = script(&text, limit);
            let _ = kill("-KILL", said[0].parse().unwrap());
            if late {
                assert_eq!((ended, said[1].as_str()), (Ended::With(Some(0)), "late"));
            } else {
                assert_eq!((ended, said.len()), (Ended::StillRuns, 1));
                assert!(start.elapsed() >= limit);
            }
        }
        // One that never stops writing doesn't move the limit.
        let start = Instant::now();
        let text = format!("{APART} 'while :; do echo x; sleep 0.1; done' & echo $!");
        let (ended, said) = script(&text, Duration::from_secs(2));
        let group = said.iter().find_map(|line| line.parse().ok()).unwrap();
        let _ = kill("-KILL", group);
        assert_eq!(ended, Ended::StillRuns);
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    /// Says one line, and then can't be read any more.
    struct Breaks(bool);

    impl Read for Breaks {
        fn read(&mut self, chunk: &mut [u8]) -> std::io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                return Err(ErrorKind::Other.into());
            }
            chunk[..4].copy_from_slice(b"one\n");
            Ok(4)
        }
    }

    #[test]
    fn an_output_that_cannot_be_read_is_not_the_end() {
        let mut child = Command::new("/bin/sh");
        let child = child.args(["-c", "exit 0"]).process_group(0).spawn();
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || read_lines(Breaks(false), &sender));
        let mut said = Vec::new();
        let limit = Duration::from_secs(60);
        let ended = watch(child.unwrap(), &receiver, limit, &mut |line| {
            said.push(line)
        });
        assert_eq!((ended, said), (Ended::StillRuns, vec!["one".to_owned()]));
    }

    fn sh(script: &str, limit: Duration) -> Result<Answer, String> {
        let sh = Path::new("/bin/sh");
        ask(sh, None, &["-c", script], &[], Path::new("/"), limit)
    }

    #[test]
    fn it_answers_with_the_code_and_the_output() {
        let long = Duration::from_secs(20);
        assert_eq!(
            sh("echo one; echo two >&2; exit 3", long),
            Ok(Answer {
                code: Some(3),
                out: "one\n".into()
            })
        );
        // Told apart from one that ran and gave no answer.
        let error = begin(Path::new("/no/such"), None, &[], &[], Path::new("/"));
        assert!(error.unwrap_err().starts_with("such can't be run"));
        assert!(sh("yes", long).unwrap_err().contains("more than expected"));
    }

    #[test]
    fn an_answer_that_may_not_be_whole_is_none() {
        let start = Instant::now();
        let error = sh("sleep 60 & sleep 60", Duration::from_millis(300)).unwrap_err();
        assert!(error.starts_with("sh didn't answer"), "{error}");
        // The child holds the output and isn't waited for.
        let error = sh("echo here; sleep 20 &", Duration::from_secs(20)).unwrap_err();
        assert!(error.contains("left something running"), "{error}");
        // It ends within the grace, but after the limit.
        let error = sh(
            "echo here; sleep 0.6 & sleep 0.2",
            Duration::from_millis(400),
        );
        assert!(error.unwrap_err().starts_with("sh didn't answer"));
        // One that doesn't hold it is no obstacle.
        let answer = sh("echo here; sleep 20 >/dev/null &", Duration::from_secs(20));
        assert_eq!(answer.unwrap().out, "here\n");
        assert!(start.elapsed() < Duration::from_secs(15));
    }
}
