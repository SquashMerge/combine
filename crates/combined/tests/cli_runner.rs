#![cfg(feature = "test-support")]
//! `CliRunner` against real processes: fixture scripts written into a scratch folder.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use combined::adapters::sources::CliRunner;
use combined::ports::{
    CliCommand, CommandEnd, CommandFailure, RunningCommand, SourceRunner, CLI_OUTPUT_MAX_BYTES,
};
use combined::testing::{wait_until, write_executable, ShortTempDir};

/// How long a test waits for the runner to report or for a process to be gone. It only matters
/// when something is wrong.
const BOUND: Duration = Duration::from_secs(30);

struct Rig {
    scratch: ShortTempDir,
    /// The folder commands run in.
    cwd: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        let scratch = ShortTempDir::new();
        let cwd = scratch.path().join("space");
        fs::create_dir(&cwd).unwrap();
        Rig { scratch, cwd }
    }

    /// Writes an executable script outside the folder commands run in.
    fn script(&self, name: &str, body: &str) -> String {
        let path = self.scratch.path().join(name);
        write_executable(&path, &format!("#!/bin/sh\n{body}\n"));
        path.to_str().unwrap().to_string()
    }

    fn command(&self, program: &str, args: &[&str], timeout_ms: u64) -> CliCommand {
        CliCommand {
            program: program.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            env: BTreeMap::new(),
            cwd: self.cwd.to_str().unwrap().to_string(),
            timeout_ms,
        }
    }
}

fn start(
    runner: &CliRunner,
    command: CliCommand,
) -> (Box<dyn RunningCommand>, mpsc::Receiver<CommandEnd>) {
    let (tx, rx) = mpsc::channel();
    let running = runner.start(
        command,
        Box::new(move |end| {
            let _ = tx.send(end);
        }),
    );
    (running, rx)
}

fn run(runner: &CliRunner, command: CliCommand) -> CommandEnd {
    let (_running, rx) = start(runner, command);
    rx.recv_timeout(BOUND).expect("the runner reported")
}

fn stdout_of(end: CommandEnd) -> String {
    match end {
        CommandEnd::Exited { stdout } => String::from_utf8(stdout).unwrap(),
        other => panic!("expected an exit, got {other:?}"),
    }
}

fn runner() -> CliRunner {
    CliRunner::new(Some(PathBuf::from("/home/fixture")))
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

/// A script that records its own pid and its backgrounded grandchild's, then waits.
fn tree_script(rig: &Rig) -> (String, PathBuf, PathBuf) {
    let pids = rig.scratch.path().join("pids");
    fs::create_dir(&pids).unwrap();
    let child = pids.join("child");
    let grandchild = pids.join("grandchild");
    let program = rig.script(
        "tree.sh",
        &format!(
            "echo $$ > {c}.tmp; mv {c}.tmp {c}\n/bin/sleep 300 &\necho $! > {g}.tmp; mv {g}.tmp {g}\nwait",
            c = child.display(),
            g = grandchild.display()
        ),
    );
    (program, child, grandchild)
}

fn wait_for_pids(child: &Path, grandchild: &Path) -> (String, String) {
    assert!(wait_until(BOUND, || read_pid(child).is_some()
        && read_pid(grandchild).is_some()));
    (read_pid(child).unwrap(), read_pid(grandchild).unwrap())
}

#[test]
fn shell_metacharacters_reach_the_program_as_literal_words() {
    let rig = Rig::new();
    let program = rig.script(
        "words.sh",
        "for word in \"$@\"; do printf '%s\\n' \"$word\"; done",
    );
    let words = [
        "; touch pwned",
        "$(touch pwned)",
        "`touch pwned`",
        "a b",
        "x > out",
        "| touch pwned",
        "*",
    ];
    let end = run(&runner(), rig.command(&program, &words, 10_000));
    let lines: Vec<String> = stdout_of(end).lines().map(str::to_string).collect();
    assert_eq!(lines, words);
    assert!(!rig.cwd.join("pwned").exists());
    assert!(!rig.cwd.join("out").exists());
    assert_eq!(fs::read_dir(&rig.cwd).unwrap().count(), 0);
}

// The approved program may be a script with no `#!` line: the platform's spawn runs it with
// /bin/sh, as if it began `#!/bin/sh`. That is the program the user approved, and its argv
// still reaches it as literal words: no shell ever reads a command line built from them.
// macOS only: glibc's posix_spawn, which std uses on Linux, has no /bin/sh fallback, so there
// such a script fails to start (SPEC.md, "Releases and supported platforms").
#[cfg(target_os = "macos")]
#[test]
fn a_script_with_no_interpreter_line_runs_under_sh_with_its_argv_literal() {
    let rig = Rig::new();
    let path = rig.scratch.path().join("bare");
    write_executable(
        &path,
        "printf 'bare\\n'\nfor word in \"$@\"; do printf '%s\\n' \"$word\"; done\n",
    );
    let words = ["$(touch pwned)", "; touch pwned", "a b", "*"];
    let end = run(
        &runner(),
        rig.command(path.to_str().unwrap(), &words, 10_000),
    );
    let lines: Vec<String> = stdout_of(end).lines().map(str::to_string).collect();
    assert_eq!(lines, ["bare", words[0], words[1], words[2], words[3]]);
    assert_eq!(fs::read_dir(&rig.cwd).unwrap().count(), 0);
}

#[test]
fn the_environment_is_the_base_set_and_the_entrys_env_only() {
    std::env::set_var("COMBINE_TEST_LEAK_155", "leaked");
    let rig = Rig::new();
    let mut command = rig.command("/usr/bin/env", &[], 10_000);
    command.env.insert("GH_HOST".into(), "example.test".into());
    let text = stdout_of(run(&runner(), command));
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "GH_HOST=example.test",
            "HOME=/home/fixture",
            "LANG=en_US.UTF-8",
            "PATH=/usr/bin:/bin:/usr/sbin:/sbin",
        ]
    );
    assert!(!text.contains("CARGO_"));
    assert!(!text.contains("COMBINE_TEST_LEAK_155"));
}

#[test]
fn an_entrys_env_overrides_the_base_set() {
    let rig = Rig::new();
    let mut command = rig.command("/usr/bin/env", &[], 10_000);
    command.env.insert("LANG".into(), "C".into());
    let text = stdout_of(run(&runner(), command));
    assert!(text.lines().any(|line| line == "LANG=C"));
    assert!(!text.lines().any(|line| line == "LANG=en_US.UTF-8"));
}

#[test]
fn without_a_home_no_home_is_set() {
    let rig = Rig::new();
    let text = stdout_of(run(
        &CliRunner::new(None),
        rig.command("/usr/bin/env", &[], 10_000),
    ));
    assert!(!text.lines().any(|line| line.starts_with("HOME=")));
    assert!(text.lines().any(|line| line.starts_with("PATH=")));
}

#[test]
fn the_command_runs_in_its_folder() {
    let rig = Rig::new();
    let text = stdout_of(run(&runner(), rig.command("/bin/pwd", &[], 10_000)));
    assert_eq!(
        fs::canonicalize(text.trim()).unwrap(),
        fs::canonicalize(&rig.cwd).unwrap()
    );
}

#[test]
fn a_missing_folder_is_a_spawn_failure() {
    let rig = Rig::new();
    let mut command = rig.command("/bin/pwd", &[], 10_000);
    command.cwd = rig
        .scratch
        .path()
        .join("absent")
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(
        run(&runner(), command),
        CommandEnd::Failed(CommandFailure::Spawn)
    );
}

#[test]
fn stdin_is_empty() {
    let rig = Rig::new();
    let end = run(&runner(), rig.command("/bin/cat", &[], 10_000));
    assert_eq!(end, CommandEnd::Exited { stdout: Vec::new() });
}

#[test]
fn exactly_2_mb_is_accepted_and_one_byte_more_is_refused() {
    let rig = Rig::new();
    let cap = CLI_OUTPUT_MAX_BYTES.to_string();
    let over = (CLI_OUTPUT_MAX_BYTES + 1).to_string();
    match run(
        &runner(),
        rig.command("/usr/bin/head", &["-c", &cap, "/dev/zero"], 30_000),
    ) {
        CommandEnd::Exited { stdout } => assert_eq!(stdout.len(), CLI_OUTPUT_MAX_BYTES),
        other => panic!("expected an exit, got {other:?}"),
    }
    assert_eq!(
        run(
            &runner(),
            rig.command("/usr/bin/head", &["-c", &over, "/dev/zero"], 30_000)
        ),
        CommandEnd::Failed(CommandFailure::TooLarge)
    );
}

#[test]
fn a_timeout_kills_the_command_and_reaps_it() {
    let rig = Rig::new();
    let (program, child, grandchild) = tree_script(&rig);
    let _reaper = Reaper(grandchild.clone());
    let end = run(&runner(), rig.command(&program, &[], 1_500));
    assert_eq!(end, CommandEnd::TimedOut);
    let (child_pid, grandchild_pid) = wait_for_pids(&child, &grandchild);
    assert!(
        wait_until(BOUND, || !alive(&child_pid)),
        "the command is gone"
    );
    assert!(
        wait_until(BOUND, || !alive(&grandchild_pid)),
        "its grandchild is gone"
    );
}

#[test]
fn cancel_kills_the_whole_group() {
    let rig = Rig::new();
    let (program, child, grandchild) = tree_script(&rig);
    let _reaper = Reaper(grandchild.clone());
    let (running, rx) = start(&runner(), rig.command(&program, &[], 120_000));
    let (child_pid, grandchild_pid) = wait_for_pids(&child, &grandchild);
    assert!(alive(&child_pid) && alive(&grandchild_pid));
    running.cancel();
    assert_eq!(rx.recv_timeout(BOUND).unwrap(), CommandEnd::Cancelled);
    assert!(
        wait_until(BOUND, || !alive(&child_pid)),
        "the command is gone"
    );
    assert!(
        wait_until(BOUND, || !alive(&grandchild_pid)),
        "its grandchild is gone"
    );
}

#[test]
fn a_nonzero_exit_is_its_status() {
    let rig = Rig::new();
    let program = rig.script("exit3.sh", "echo partial; exit 3");
    assert_eq!(
        run(&runner(), rig.command(&program, &[], 10_000)),
        CommandEnd::Failed(CommandFailure::Status(3))
    );
}

/// The output itself never leaves the runner, only the number a web API's error names.
#[test]
fn a_failed_command_keeps_the_http_status_of_an_api_error() {
    let rig = Rig::new();
    let error = |status: &str| format!(r#"{{"message":"SECRET \"x\"","status":{status}}}"#);
    let long = format!(r#"{{"message":"{}","status":"404"}}"#, "x".repeat(70_000));
    for (output, http) in [
        (error(r#""404""#), Some(404)),
        (error(r#""599""#), Some(599)),
        (error(r#""200""#), None),
        (error(r#""+44""#), None),
        (error(r#""4040""#), None),
        (error("404"), None),
        (r#"{"status":"404"}"#.to_owned(), None),
        (r#"{"message":"a","status":"404"} more"#.to_owned(), None),
        ("HTTP 404: Not Found".to_owned(), None),
        (String::new(), None),
        (long, None),
    ] {
        let file = rig.scratch.path().join("output");
        std::fs::write(&file, &output).unwrap();
        let program = rig.script("api.sh", &format!("/bin/cat {}; exit 1", file.display()));
        let expected = match http {
            Some(http) => CommandFailure::Http { status: 1, http },
            None => CommandFailure::Status(1),
        };
        assert_eq!(
            run(&runner(), rig.command(&program, &[], 10_000)),
            CommandEnd::Failed(expected),
            "{}",
            &output[..output.len().min(60)]
        );
    }
}

#[test]
fn a_signal_is_a_signal_failure() {
    let rig = Rig::new();
    let program = rig.script("term.sh", "kill -TERM $$\n/bin/sleep 30");
    assert_eq!(
        run(&runner(), rig.command(&program, &[], 10_000)),
        CommandEnd::Failed(CommandFailure::Signal)
    );
}

#[test]
fn a_missing_or_unexecutable_program_is_a_spawn_failure() {
    let rig = Rig::new();
    let missing = rig.scratch.path().join("absent");
    assert_eq!(
        run(
            &runner(),
            rig.command(missing.to_str().unwrap(), &[], 10_000)
        ),
        CommandEnd::Failed(CommandFailure::Spawn)
    );
    let plain = rig.scratch.path().join("plain");
    fs::write(&plain, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        run(&runner(), rig.command(plain.to_str().unwrap(), &[], 10_000)),
        CommandEnd::Failed(CommandFailure::Spawn)
    );
}

#[test]
fn stderr_is_never_read() {
    let rig = Rig::new();
    let program = rig.script(
        "noisy.sh",
        "/usr/bin/head -c 2000000 /dev/zero | /usr/bin/tr '\\0' E >&2\necho ok",
    );
    let end = run(&runner(), rig.command(&program, &[], 30_000));
    assert!(!format!("{end:?}").contains("EEEE"));
    assert_eq!(
        end,
        CommandEnd::Exited {
            stdout: b"ok\n".to_vec()
        }
    );
}
