//! Runs the unpacked archive's `combine setup` and reads its lines.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::model::{Line, Plan};

/// Longer than any plan.
const LINE_MAX: usize = 1024 * 1024;

/// All that the helper gets of the app's environment: it hands it to every program it asks. `SHELL`
/// is the login shell, which macOS sets for apps.
pub fn environment() -> Vec<(OsString, OsString)> {
    let names = ["HOME", "USER", "LOGNAME", "SHELL", "LANG", "TMPDIR"];
    let given = names.into_iter().filter_map(|name| {
        let value = std::env::var_os(name).filter(|value| !value.is_empty())?;
        Some((name.into(), value))
    });
    let path = ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into());
    given.chain([path]).collect()
}

/// `combine setup plan`. Each question it asks has a limit of its own; `limit` is for all of them.
pub fn plan(release: &Path, env: &[(OsString, OsString)], limit: Duration) -> Result<Plan, String> {
    let (mut child, stdout) = start(release, &["plan"], env)?;
    let (sender, receiver) = mpsc::channel();
    let last = std::thread::Builder::new()
        .name("setup-plan".into())
        .spawn(move || drop(sender.send(last_line(stdout, &mut |_| {}))))
        .map_err(|e| format!("the setup's output can't be read: {e}"))
        .and_then(|_| {
            receiver
                .recv_timeout(limit)
                .map_err(|_| "combine setup didn't answer in time".to_owned())
        });
    if last.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    match last?? {
        Line::Plan(plan) => Ok(plan),
        Line::Error(found) => Err(found.text),
        _ => Err("combine setup gave no plan".to_owned()),
    }
}

/// `combine setup run` for the plan `id`, to its end. It has no limit here, since the helper
/// has one for each step. It also gets the unpacked archive, and deletes it at the end of a run that
/// began.
pub fn run(
    release: &Path,
    id: &str,
    env: &[(OsString, OsString)],
    on_line: &mut dyn FnMut(Line),
) -> Result<Line, String> {
    let (mut child, stdout) = start(release, &["run", id, "--delete-archive"], env)?;
    let last = last_line(stdout, on_line);
    let _ = child.wait();
    last
}

/// The helper gets a process group of its own and isn't ended when the app quits: a run then goes on
/// to its end with nobody reading.
fn start(
    release: &Path,
    args: &[&str],
    env: &[(OsString, OsString)],
) -> Result<(Child, ChildStdout), String> {
    let mut child = Command::new(release.join("combine"))
        .arg("setup")
        .args(args)
        .env_clear()
        .envs(env.iter().cloned())
        // Not the archive's folder, which goes away.
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("the archive's combine can't be run: {e}"))?;
    let stdout = child.stdout.take().expect("a pipe");
    Ok((child, stdout))
}

/// Reads to the real end, whatever was said before: a full pipe would hold up the helper, and with it
/// its own time limits. So `on_line` may not wait for anybody either. A line that is too long or not
/// understood is dropped.
fn last_line(stdout: impl Read, on_line: &mut dyn FnMut(Line)) -> Result<Line, String> {
    let mut stdout = BufReader::new(stdout);
    let mut last = None;
    let mut dropped = 0u64;
    let mut bytes = Vec::new();
    let read = loop {
        match next_line(&mut stdout, &mut bytes) {
            Ok(Next::Whole) => match serde_json::from_slice::<Line>(&bytes) {
                Ok(line) if line.is_last() => last = Some(line),
                Ok(line) => on_line(line),
                Err(_) => dropped += 1,
            },
            Ok(Next::TooLong) => dropped += 1,
            Ok(Next::End) => break Ok(()),
            Err(error) => break Err(format!("reading combine setup: {error}")),
        }
    };
    if dropped > 0 {
        eprintln!("combine: {dropped} lines of combine setup can't be read");
    }
    read?;
    last.ok_or_else(|| "combine setup ended without saying how".to_owned())
}

enum Next {
    Whole,
    TooLong,
    End,
}

/// Puts the next line in `bytes`, or passes over one of more than [`LINE_MAX`] bytes.
fn next_line(from: &mut impl BufRead, bytes: &mut Vec<u8>) -> io::Result<Next> {
    bytes.clear();
    let (mut any, mut too_long) = (false, false);
    loop {
        let read = match from.fill_buf() {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let at_end = read.is_empty();
        any |= !at_end;
        let end = read.iter().position(|byte| *byte == b'\n');
        let line = &read[..end.unwrap_or(read.len())];
        too_long |= bytes.len() + line.len() > LINE_MAX;
        if !too_long {
            bytes.extend_from_slice(line);
        }
        let used = line.len() + usize::from(end.is_some());
        from.consume(used);
        if at_end || end.is_some() {
            return Ok(match (any, too_long) {
                (false, _) => Next::End,
                (true, true) => Next::TooLong,
                (true, false) => Next::Whole,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::Finding;
    use super::*;

    #[test]
    fn lines_that_make_no_sense_are_dropped() {
        let mut said = vec![b'"'; 3 * LINE_MAX];
        said.extend(b"\n\xff\xfe\n\n{\"type\":\"new\"}\n");
        said.extend(br#"{"type":"error","code":"unclear","text":"no home"}"#);
        said.extend(b"\n");
        said.extend(br#"{"type":"output","step":"programs","line":"late"}"#);
        let mut lines = Vec::new();
        let last = last_line(&said[..], &mut |line| lines.push(line));
        assert_eq!(last, Ok(Line::Error(Finding::new("unclear", "no home"))));
        let line = "late".to_owned();
        assert_eq!(lines, [Line::Output { line }]);
        assert!(last_line(&b"{}"[..], &mut |_| {}).is_err());
    }

    #[test]
    fn a_line_over_the_limit_is_not_read_as_its_beginning() {
        let line = br#"{"type":"error","code":"unclear","text":"no home"}"#;
        let padded = |size: usize| {
            let mut said = line.to_vec();
            said.resize(size, b' ');
            said
        };
        assert!(last_line(&padded(LINE_MAX)[..], &mut |_| {}).is_ok());
        let mut over = padded(LINE_MAX);
        over.extend(b"more\n");
        assert!(last_line(&over[..], &mut |_| {}).is_err());
        assert!(last_line(&padded(LINE_MAX + 1)[..], &mut |_| {}).is_err());
    }
}
