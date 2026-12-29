//! Runs one of the system's programs, or a herdr-core's `--version`, for an answer: with a time
//! limit, a cleared environment and a cap on what is read.

use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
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
    let mut command = Command::new(program);
    if let Some(arg0) = arg0 {
        command.arg0(arg0);
    }
    let mut child = command
        .args(args)
        .env_clear()
        .envs(env.iter().cloned())
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| format!("{} can't be run: {error}", name(program)))?;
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

/// Ends the program's whole group. The program isn't reaped yet, so the number is still its own.
fn end(child: &mut std::process::Child) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let error = ask(Path::new("/no/such"), None, &[], &[], Path::new("/"), long);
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
