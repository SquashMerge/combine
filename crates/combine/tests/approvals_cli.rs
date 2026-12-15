//! `combine approvals`: the binary with no terminal, and the library flows with a scripted
//! confirmation.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use combine_cli::approvals::mcp_discovery::{self, Family, Inputs};
use combine_cli::approvals::{
    display_entry, quote_word, run, run_with_inputs, settings_lock_path, ApprovalsAction, Confirm,
    ConfirmError, McpAction,
};
use combine_cli::settings::{self, EntryState};
use combined::testing::ShortTempDir;
use serde_json::{json, Value};

const ZEROS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn text(approvals: &str) -> String {
    format!(
        r#"{{"version":1,"cli":[{{"label":"gh-prs","program":"/opt/homebrew/bin/gh","args":["pr","list","--json","number,title","--repo","{{repo}}","--limit","{{limit}}","--state","{{state}}"],"slots":{{"repo":{{"type":"string","pattern":"[a-z]+/[a-z]+"}},"limit":{{"type":"integer","min":1,"max":200}},"state":{{"type":"one_of","values":["open","all"]}}}},"env":{{"GH_HOST":"github.com","A":"x y"}},"output":"json"}},{{"label":"date","program":"/bin/date","ttl_ms":0}}],"approvals":{approvals}}}"#
    )
}

/// Writes the review's `list` fixture: `gh-prs` pending, `date` approved, `gone` an orphan.
/// Returns the definition hashes of `gh-prs` and `date`.
fn write_fixture(dir: &Path) -> (String, String) {
    let path = dir.join("settings.json");
    fs::write(&path, text(&format!(r#"{{"gone":"{ZEROS}"}}"#))).unwrap();
    let parsed = settings::parse(&fs::read_to_string(&path).unwrap()).unwrap();
    let h1 = parsed.entry("gh-prs").unwrap().definition_hash.clone();
    let h2 = parsed.entry("date").unwrap().definition_hash.clone();
    fs::write(
        &path,
        text(&format!(r#"{{"date":"{h2}","gone":"{ZEROS}"}}"#)),
    )
    .unwrap();
    (h1, h2)
}

fn binary(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_combine"))
        .env_clear()
        .env("HOME", dir)
        .args(args)
        .arg("--config")
        .arg(dir.join("daemon.json"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stdout(output: &std::process::Output) -> String {
    output_text(&output.stdout)
}

fn stderr(output: &std::process::Output) -> String {
    output_text(&output.stderr)
}

fn output_text(bytes: &[u8]) -> String {
    std::str::from_utf8(bytes)
        .expect("CLI output is not UTF-8")
        .to_owned()
}

fn settings_text(dir: &Path) -> String {
    fs::read_to_string(dir.join("settings.json")).unwrap()
}

#[test]
fn list_shows_each_entry_with_its_state_and_definition() {
    let dir = ShortTempDir::new();
    let (h1, h2) = write_fixture(dir.path());
    let output = binary(dir.path(), &["approvals", "list"]);
    assert_eq!(output.status.code(), Some(0), "CLI listing failed");
    let expected = format!(
        "settings.json: {}/settings.json
gh-prs: pending
  A=\"x y\" GH_HOST=github.com /opt/homebrew/bin/gh pr list --json number,title --repo {{repo: string matching [a-z]+/[a-z]+}} --limit {{limit: integer from 1 to 200}} --state {{state: one of open | all}}
  cwd: the space directory
  output: json; timeout: 8000 ms (default); ttl: 10000 ms (default)
  definition hash: {h1}
date: approved
  /bin/date
  cwd: the space directory
  output: text; timeout: 8000 ms (default); ttl: 0 ms
  definition hash: {h2}
orphan approval gone: no CLI source has this label; it is dropped on the next write
",
        dir.path().display()
    );
    assert!(stdout(&output) == expected, "CLI listing did not match");
}

#[test]
fn list_with_no_settings_file_says_so() {
    let dir = ShortTempDir::new();
    let output = binary(dir.path(), &["approvals", "list"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout(&output)
            == format!(
                "no settings.json at {}/settings.json: no CLI source is allowlisted\n",
                dir.path().display()
            ),
        "unexpected listing with missing settings"
    );
}

#[test]
fn approve_without_a_terminal_refuses_with_exit_2() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let before = settings_text(dir.path());
    let output = binary(dir.path(), &["approvals", "approve", "gh-prs"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output) == "combine: approve asks on a terminal, and none is attached: run it in your own shell\n",
        "unexpected missing-terminal diagnostic"
    );
    assert!(
        settings_text(dir.path()) == before,
        "refusal changed settings"
    );
}

#[test]
fn revoke_removes_the_approval_and_drops_orphans() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let output = binary(dir.path(), &["approvals", "revoke", "date"]);
    assert_eq!(output.status.code(), Some(0), "revocation failed");
    assert!(
        stdout(&output) == "revoked date\n",
        "unexpected revocation response"
    );
    let parsed = combined::model::parse_host_settings(&settings_text(dir.path())).unwrap();
    let date = parsed.entry("date").unwrap();
    assert_eq!(parsed.state(date), combined::model::EntryState::Pending);
    assert!(parsed.approvals().is_empty());
    assert!(parsed.orphans().is_empty());
}

#[test]
fn revoke_without_an_approval_exits_1() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let before = settings_text(dir.path());
    let output = binary(dir.path(), &["approvals", "revoke", "gh-prs"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output) == "combine: gh-prs has no approval\n",
        "unexpected revocation refusal"
    );
    assert!(
        settings_text(dir.path()) == before,
        "refusal changed settings"
    );

    let empty = ShortTempDir::new();
    let output = binary(empty.path(), &["approvals", "revoke", "gh-prs"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output) == "combine: gh-prs has no approval\n",
        "unexpected revocation refusal"
    );
    assert!(!empty.path().join("settings.json").exists());
}

#[test]
fn an_invalid_settings_file_is_never_written() {
    let dir = ShortTempDir::new();
    let bad = r#"{"version":2,"cli":[],"approvals":{"a":"b"}}"#;
    fs::write(dir.path().join("settings.json"), bad).unwrap();
    for args in [
        &["approvals", "list"][..],
        &["approvals", "approve", "a"],
        &["approvals", "revoke", "a"],
    ] {
        let output = binary(dir.path(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            stderr(&output) == format!(
                "combine: {}/settings.json can't be used (version): settings.json must be an object whose version is 1\n",
                dir.path().display()
            ),
            "unexpected invalid-settings diagnostic"
        );
        assert!(
            settings_text(dir.path()) == bad,
            "invalid settings were overwritten"
        );
    }
}

#[test]
fn usage_errors_exit_2() {
    let dir = ShortTempDir::new();
    for args in [
        &["approvals"][..],
        &["approvals", "grant"],
        &["approvals", "approve"],
        &["approvals", "approve", "Bad_Label"],
        &["approvals", "list", "extra"],
    ] {
        let output = binary(dir.path(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(stderr(&output).contains("usage: combine mcp"), "{args:?}");
        assert!(stdout(&output).is_empty());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_combine"))
        .env_clear()
        .args(["approvals", "list"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).starts_with("combine: HOME is not set"));
}

/// A confirmation that answers `answer` and runs `during` while the question is open.
struct Scripted {
    answer: Result<bool, ConfirmError>,
    during: Option<Box<dyn FnOnce()>>,
    shown: Vec<String>,
}

impl Scripted {
    fn answering(answer: bool) -> Scripted {
        Scripted {
            answer: Ok(answer),
            during: None,
            shown: Vec::new(),
        }
    }
}

impl Confirm for Scripted {
    fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError> {
        self.shown.push(shown.to_string());
        if let Some(during) = self.during.take() {
            during();
        }
        self.answer.clone()
    }
}

struct Outcome {
    code: u8,
    out: String,
    err: String,
}

fn approvals(dir: &Path, action: ApprovalsAction, confirm: &mut Scripted) -> Outcome {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(
        &action,
        &dir.join("settings.json"),
        confirm,
        &mut out,
        &mut err,
    );
    Outcome {
        code,
        out: output_text(&out),
        err: output_text(&err),
    }
}

fn approve(label: &str) -> ApprovalsAction {
    ApprovalsAction::Approve(label.to_string())
}

struct McpFixture {
    _dir: ShortTempDir,
    host: std::path::PathBuf,
    inputs: Inputs,
}

impl McpFixture {
    fn new() -> Self {
        let dir = ShortTempDir::new();
        let root = dir.path().canonicalize().unwrap();
        let (home, xdg, project, host) = (
            root.join("home"),
            root.join("xdg"),
            root.join("project"),
            root.join("host"),
        );
        for path in [&home, &xdg, &project, &host] {
            fs::create_dir_all(path).unwrap();
        }
        fs::create_dir(project.join("bin")).unwrap();
        let program = project.join("bin/standin");
        fs::write(
            &program,
            b"not a program: discovery must never launch or read this file",
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            _dir: dir,
            host,
            inputs: Inputs {
                home: Some(home),
                xdg_config_home: Some(xdg.into_os_string()),
                path: Some(project.join("bin").into_os_string()),
                cwd: project,
            },
        }
    }

    fn source(&self, family: Family, entries: Value) {
        let (path, value) = match family {
            Family::Claude => (
                self.inputs.cwd.join(".mcp.json"),
                json!({"mcpServers": entries}),
            ),
            Family::Opencode => (
                self.inputs.cwd.join("opencode.json"),
                json!({"mcp": {"servers": entries}}),
            ),
        };
        fs::write(path, value.to_string()).unwrap();
    }

    fn local(&self, family: Family) -> Value {
        match family {
            Family::Claude => {
                json!({"command":"standin", "args":["ARG_PAYLOAD"], "env":{"Z":"ENV_SECRET_Z","A":"ENV_SECRET_A"}})
            }
            Family::Opencode => {
                json!({"type":"local", "command":["standin","ARG_PAYLOAD"], "environment":{"Z":"ENV_SECRET_Z","A":"ENV_SECRET_A"}})
            }
        }
    }

    fn remote(&self, family: Family) -> Value {
        match family {
            Family::Claude => {
                json!({"type":"http","url":"https://example.test/mcp","headers":{"Authorization":"Bearer ${API_KEY}"}})
            }
            Family::Opencode => {
                json!({"type":"remote","url":"https://example.test/mcp","headers":{"Authorization":"Bearer {env:API_KEY}"}})
            }
        }
    }

    fn run(&self, action: McpAction, confirm: &mut Scripted) -> Outcome {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with_inputs(
            &ApprovalsAction::Mcp(action),
            &self.host.join("settings.json"),
            confirm,
            &mut out,
            &mut err,
            &self.inputs,
        );
        Outcome {
            code,
            out: output_text(&out),
            err: output_text(&err),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_combine"));
        command
            .env_clear()
            .env("HOME", self.inputs.home.as_ref().unwrap())
            .env(
                "XDG_CONFIG_HOME",
                self.inputs.xdg_config_home.as_ref().unwrap(),
            )
            .env("PATH", self.inputs.path.as_ref().unwrap())
            .env("API_KEY", "BEARER_VALUE_SENTINEL")
            .current_dir(&self.inputs.cwd)
            .args(["approvals", "mcp", args[0], "--config"])
            .arg(self.host.join("daemon.json"))
            .args(&args[1..]);
        command
    }

    fn binary(&self, args: &[&str]) -> std::process::Output {
        self.command(args).stdin(Stdio::null()).output().unwrap()
    }

    fn parsed(&self) -> settings::Settings {
        settings::parse(&settings_text(&self.host)).unwrap()
    }

    fn no_write(&self) {
        assert!(!self.host.join("settings.json").exists());
        assert!(!settings_lock_path(&self.host.join("settings.json")).exists());
    }
}

fn import(name: &str, label: Option<&str>, from: Option<Family>) -> McpAction {
    McpAction::Approve {
        name: name.into(),
        proposal: true,
        label: label.map(str::to_owned),
        from,
        project: None,
    }
}

struct PtyChild {
    child: Option<std::process::Child>,
    master: Option<fs::File>,
}

impl std::ops::Deref for PtyChild {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        self.child.as_ref().unwrap()
    }
}

impl std::ops::DerefMut for PtyChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.child.as_mut().unwrap()
    }
}

impl PtyChild {
    fn wait_with_output(mut self) -> std::io::Result<std::process::Output> {
        self.master.take();
        self.child.take().unwrap().wait_with_output()
    }
}

impl Drop for PtyChild {
    fn drop(&mut self) {
        self.master.take();
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A fresh controlling terminal for this one scratch CLI child. stdout/stderr are separate
/// pipes, so displaying a secret there cannot accidentally pass a terminal-display assertion.
fn terminal_approval(
    fixture: &McpFixture,
    args: &[&str],
    answer: &[u8],
    during: impl FnOnce(&str),
) -> (String, std::process::Output) {
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;
    use std::time::Instant;

    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes two owned descriptors; no termios or window-size override.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    // SAFETY: successful openpty returned distinct owned descriptors.
    let master = unsafe { fs::File::from_raw_fd(master) };
    let slave = unsafe { fs::File::from_raw_fd(slave) };
    // SAFETY: both descriptors are live. Do not inherit PTY endpoints through exec, and
    // keep reads nonblocking so a failed child cannot defeat the helper's deadline.
    unsafe {
        assert_eq!(
            libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC),
            0
        );
        assert_eq!(
            libc::fcntl(slave.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC),
            0
        );
        assert_eq!(
            libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK),
            0
        );
    }
    let mut command = fixture.command(args);
    command
        .stdin(Stdio::from(slave))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: only async-signal-safe syscalls run between fork and exec. The inherited slave
    // on fd 0 becomes this child's controlling terminal, never an installed agent's terminal.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as libc::c_ulong, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = PtyChild {
        child: Some(command.spawn().unwrap()),
        master: Some(master),
    };
    drop(command);
    let mut shown = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !shown.ends_with(b"Approve? [y/N] ") {
        if Instant::now() >= deadline {
            panic!("no terminal prompt before the deadline");
        }
        let mut poll = libc::pollfd {
            fd: child.master.as_ref().unwrap().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll points at one initialized pollfd for the live master descriptor.
        if unsafe { libc::poll(&mut poll, 1, 100) } <= 0 {
            continue;
        }
        let mut bytes = [0; 4096];
        match child.master.as_mut().unwrap().read(&mut bytes) {
            Ok(0) => break,
            Ok(n) => shown.extend_from_slice(&bytes[..n]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
            Err(error) => panic!("read terminal: {error}"),
        }
    }
    let shown = output_text(&shown);
    if !shown.ends_with("Approve? [y/N] ") {
        panic!("child exited before the terminal prompt");
    }
    during(&shown);
    child.master.as_mut().unwrap().write_all(answer).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait_with_output();
            panic!("approval child did not exit");
        }
        // macOS drains a controlling tty during session-leader exit. Consume the answer's
        // echo as well as the pre-question display, rather than waiting with unread output.
        let mut tail = [0; 4096];
        let _ = child.master.as_mut().unwrap().read(&mut tail);
        thread::sleep(Duration::from_millis(10));
    }
    (shown, child.wait_with_output().unwrap())
}

#[test]
fn approve_shows_the_definition_then_records_its_hash() {
    let dir = ShortTempDir::new();
    let (h1, _) = write_fixture(dir.path());
    let mut confirm = Scripted::answering(true);
    let outcome = approvals(dir.path(), approve("gh-prs"), &mut confirm);
    assert_eq!(outcome.code, 0, "approval failed");
    assert!(outcome.err.is_empty(), "approval emitted a diagnostic");
    assert!(
        outcome.out == format!("approved gh-prs ({h1})\n"),
        "unexpected approval response"
    );
    let expected = format!(
        "gh-prs: pending
  A=\"x y\" GH_HOST=github.com /opt/homebrew/bin/gh pr list --json number,title --repo {{repo: string matching [a-z]+/[a-z]+}} --limit {{limit: integer from 1 to 200}} --state {{state: one of open | all}}
  cwd: the space directory
  output: json; timeout: 8000 ms (default); ttl: 10000 ms (default)
  definition hash: {h1}
"
    );
    assert!(
        confirm.shown == [expected],
        "unexpected confirmation display"
    );
    let parsed = combined::model::parse_host_settings(&settings_text(dir.path())).unwrap();
    assert_eq!(
        parsed.state(parsed.entry("gh-prs").unwrap()),
        combined::model::EntryState::Approved
    );
    assert_eq!(
        parsed.state(parsed.entry("date").unwrap()),
        combined::model::EntryState::Approved
    );
    assert!(parsed.orphans().is_empty());
}

#[test]
fn a_declined_approval_writes_nothing() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let before = settings_text(dir.path());
    let mut confirm = Scripted::answering(false);
    let outcome = approvals(dir.path(), approve("gh-prs"), &mut confirm);
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.err == "combine: not approved; settings.json is unchanged\n",
        "unexpected declined-approval diagnostic"
    );
    assert!(
        settings_text(dir.path()) == before,
        "decline changed settings"
    );
    assert_eq!(listing(dir.path()).len(), 1);
}

/// The folder's file names, sorted. The settings lock stays once a write has taken it.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_file_changed_during_the_prompt_is_not_written() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let path = dir.path().join("settings.json");
    let changed = text("{}");
    let mut confirm = Scripted::answering(true);
    let (target, replacement) = (path.clone(), changed.clone());
    confirm.during = Some(Box::new(move || fs::write(target, replacement).unwrap()));
    let outcome = approvals(dir.path(), approve("gh-prs"), &mut confirm);
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.err == "combine: settings.json changed while this ran, so it was not written; run the command again\n",
        "unexpected competing-write diagnostic"
    );
    assert!(
        fs::read_to_string(&path).unwrap() == changed,
        "competing settings were overwritten"
    );
    assert_eq!(
        listing(dir.path()),
        [".settings.json.lock", "settings.json"]
    );
}

#[test]
fn an_already_approved_entry_needs_no_prompt() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let before = settings_text(dir.path());
    let mut confirm = Scripted::answering(false);
    let outcome = approvals(dir.path(), approve("date"), &mut confirm);
    assert_eq!(outcome.code, 0, "approval no-op failed");
    assert!(
        outcome.out == "date is already approved\n",
        "unexpected approval no-op response"
    );
    assert!(confirm.shown.is_empty());
    assert!(
        settings_text(dir.path()) == before,
        "approval no-op changed settings"
    );
}

#[test]
fn approving_a_changed_entry_records_the_new_hash() {
    let dir = ShortTempDir::new();
    let (h1, _) = write_fixture(dir.path());
    let stale = text(&format!(r#"{{"gh-prs":"{ZEROS}"}}"#));
    fs::write(dir.path().join("settings.json"), stale).unwrap();
    let mut confirm = Scripted::answering(true);
    let outcome = approvals(dir.path(), approve("gh-prs"), &mut confirm);
    assert_eq!(outcome.code, 0, "reapproval failed");
    assert!(confirm.shown[0].starts_with("gh-prs: changed since approval\n"));
    let parsed = settings::parse(&settings_text(dir.path())).unwrap();
    assert_eq!(parsed.approvals()["gh-prs"], h1);
    assert_eq!(
        parsed.state(parsed.entry("gh-prs").unwrap()),
        EntryState::Approved
    );
    let entry = parsed.entry("gh-prs").unwrap();
    assert!(display_entry(entry, EntryState::Approved).starts_with("gh-prs: approved\n"));
}

#[test]
fn the_display_shows_a_not_found_exit() {
    let text = json!({"version": 1, "cli": [
        {"label": "look", "program": "/usr/bin/look", "args": ["x"], "ttl_ms": 0,
         "output": "text", "not_found": {"status": 1, "check": "probe"}},
        {"label": "probe", "program": "/usr/bin/probe"}
    ]})
    .to_string();
    let parsed = settings::parse(&text).unwrap();
    let look = display_entry(parsed.entry("look").unwrap(), EntryState::Pending);
    assert!(
        look.contains(
            "  output: text; timeout: 8000 ms (default); ttl: 0 ms\n  not found: exit status 1 doesn't back off while probe has no failure on record\n  definition hash: "
        ),
        "{look}"
    );
    let probe = display_entry(parsed.entry("probe").unwrap(), EntryState::Pending);
    assert!(!probe.contains("not found:"), "{probe}");
}

#[test]
fn a_written_file_is_mode_0600_with_no_temp_file_left() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    fs::set_permissions(
        dir.path().join("settings.json"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let mut confirm = Scripted::answering(true);
    let outcome = approvals(dir.path(), approve("gh-prs"), &mut confirm);
    assert_eq!(outcome.code, 0);
    let mode = fs::metadata(dir.path().join("settings.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        listing(dir.path()),
        [".settings.json.lock", "settings.json"]
    );
}

#[test]
fn two_writers_take_turns_and_neither_loses_the_others_change() {
    let dir = ShortTempDir::new();
    let (h1, h2) = write_fixture(dir.path());
    let before = settings_text(dir.path());
    let path = dir.path().to_path_buf();
    // Another writer is inside its compare and replace.
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(settings_lock_path(&path.join("settings.json")))
        .unwrap();
    held.lock().unwrap();
    let (approved, revoked) = thread::scope(|scope| {
        let approving =
            scope.spawn(|| approvals(&path, approve("gh-prs"), &mut Scripted::answering(true)));
        let revoking = scope.spawn(|| {
            approvals(
                &path,
                ApprovalsAction::Revoke("date".to_string()),
                &mut Scripted::answering(true),
            )
        });
        thread::sleep(Duration::from_millis(300));
        let waited = !approving.is_finished() && !revoking.is_finished();
        let untouched = settings_text(&path) == before;
        held.unlock().unwrap();
        let answers = (approving.join().unwrap(), revoking.join().unwrap());
        assert!(
            waited,
            "a writer replaced settings.json while the lock was held"
        );
        assert!(untouched, "settings.json changed while the lock was held");
        answers
    });
    // Both read the same file before the lock came free: the first to take it writes, and the
    // second finds the file changed and writes nothing.
    let mut codes = [approved.code, revoked.code];
    codes.sort_unstable();
    assert_eq!(codes, [0, 1], "expected one competing write to refuse");
    let loser = if approved.code == 1 {
        &approved
    } else {
        &revoked
    };
    assert!(
        loser.err == "combine: settings.json changed while this ran, so it was not written; run the command again\n",
        "unexpected competing-write diagnostic"
    );
    let parsed = combined::model::parse_host_settings(&settings_text(&path)).unwrap();
    let approvals = parsed.approvals();
    if approved.code == 0 {
        assert_eq!(approvals.get("gh-prs"), Some(&h1));
        assert_eq!(approvals.get("date"), Some(&h2));
    } else {
        assert_eq!(approvals.get("gh-prs"), None);
        assert_eq!(approvals.get("date"), None);
    }
}

#[test]
fn mcp_exact_source_names_require_explicit_valid_destinations_in_both_families() {
    for family in [Family::Claude, Family::Opencode] {
        let fixture = McpFixture::new();
        let names = ["", " ", "Mixed", "mixed", "\u{e9}", "-leading"];
        let entries = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let mut entry = fixture.local(family);
                match family {
                    Family::Claude => entry["args"] = json!([format!("exact-{index}")]),
                    Family::Opencode => {
                        entry["command"] = json!(["standin", format!("exact-{index}")])
                    }
                }
                (name.to_string(), entry)
            })
            .collect::<serde_json::Map<_, _>>();
        fixture.source(family, Value::Object(entries));
        let listed = fixture.binary(&["list"]);
        assert_eq!(listed.status.code(), Some(0), "discovery listing failed");
        for name in names {
            assert!(stdout(&listed).contains(&format!(
                "source {}:",
                combine_cli::approvals::quote_word(name)
            )));
            if !settings::valid_label(name) {
                let refused = fixture.binary(&["approve", "--proposal", "--", name]);
                assert_eq!(
                    refused.status.code(),
                    Some(1),
                    "invalid destination was not refused"
                );
                assert!(stderr(&refused).contains("--as <label>"));
                fixture.no_write();
            }
        }
        for (index, name) in names.iter().enumerate() {
            let label = format!("destination-{index}");
            let mut confirm = Scripted::answering(true);
            let result = fixture.run(import(name, Some(&label), None), &mut confirm);
            assert_eq!(result.code, 0, "proposal import failed");
            let parsed = fixture.parsed();
            let server = parsed.mcp().server(&label).unwrap();
            assert_eq!(parsed.mcp().state(server), EntryState::Approved);
            assert_eq!(
                parsed.mcp().approvals()[&label].hash,
                server.definition_hash
            );
            assert!(confirm.shown[0].contains(&server.definition_hash));
            let settings::McpLaunch::Stdio { args, .. } = &server.launch else {
                panic!()
            };
            assert!(
                args == &[format!("exact-{index}")],
                "wrong proposal was imported"
            );
            let saved: Value = serde_json::from_str(&settings_text(&fixture.host)).unwrap();
            assert_eq!(saved["mcp"]["servers"].as_array().unwrap().len(), index + 1);
            for field in ["source", "origins", "comparison_hash"] {
                assert!(!saved["mcp"]["servers"][index]
                    .as_object()
                    .unwrap()
                    .contains_key(field));
            }
        }
        assert!(fixture.parsed().mcp().server("mixed").is_none());
        let output = fixture.binary(&[
            "approve",
            "--proposal",
            "--as",
            "via-terminal",
            "--",
            "-leading",
        ]);
        assert_eq!(output.status.code(), Some(2));
        assert!(stderr(&output).contains("none is attached"));
        assert!(!stderr(&output).contains("ENV_SECRET"));
    }
}

#[test]
fn mcp_flag_restrictions_exit_two_and_legacy_mcp_label_still_works() {
    let fixture = McpFixture::new();
    for args in [
        vec!["list", "--as", "a"],
        vec!["list", "--from", "claude"],
        vec!["revoke", "a", "--project", "."],
        vec!["approve", "a", "--as", "b"],
        vec!["approve", "a", "--from", "claude"],
        vec!["approve", "a", "--project", "."],
        vec!["approve", "a", "--proposal", "--proposal"],
        vec!["approve", "a", "--proposal", "--as", "Bad"],
        vec!["approve", "a", "--proposal", "--as", "a", "--as", "b"],
        vec![
            "approve",
            "a",
            "--proposal",
            "--from",
            "claude",
            "--from",
            "opencode",
        ],
        vec!["approve", "a", "--proposal", "--from", "other"],
        vec!["approve", "a", "--proposal", "--as"],
        vec!["approve", "a", "--proposal", "--from"],
        vec!["list", "--project", ".", "--project", "."],
        vec!["list", "--project"],
        vec!["approve-tool", "a", "bad/tool"],
        vec!["approve-tool", "a", "tool", "--proposal"],
        vec!["revoke-tool", "a", "tool", "--as", "b"],
        vec!["list", "extra"],
        vec!["approve", "a", "--proposal", "extra"],
        vec!["approve", "--yes", "a"],
    ] {
        let output = fixture.binary(&args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            stderr(&output)
        );
        fixture.no_write();
    }
    fs::write(
        fixture.host.join("settings.json"),
        r#"{"version":1,"cli":[{"label":"mcp","program":"/bin/not-run"}]}"#,
    )
    .unwrap();
    let result = approvals(
        &fixture.host,
        approve("mcp"),
        &mut Scripted::answering(true),
    );
    assert_eq!(result.code, 0, "legacy CLI approval failed");
    assert!(fixture.parsed().approvals().contains_key("mcp"));
}

#[test]
fn mcp_collisions_are_visible_safe_and_selected_only_by_resolved_family() {
    let fixture = McpFixture::new();
    let claude = fixture.local(Family::Claude);
    let mut opencode = fixture.local(Family::Opencode);
    opencode["command"] = json!(["standin", "DIFFERENT_ARG_PAYLOAD"]);
    fixture.source(Family::Claude, json!({"sample":claude}));
    fixture.source(Family::Opencode, json!({"sample":opencode}));
    let discovered = mcp_discovery::discover(None, &fixture.inputs).unwrap();
    let hashes = discovered
        .proposals
        .iter()
        .map(|p| p.comparison_hash.clone().unwrap())
        .collect::<Vec<_>>();
    assert_ne!(hashes[0], hashes[1]);
    let listed = fixture.binary(&["list"]);
    assert_eq!(listed.status.code(), Some(0));
    assert_eq!(stdout(&listed).matches("source sample:").count(), 2);
    for hash in &hashes {
        assert!(stdout(&listed).contains(hash));
    }
    let mut confirm = Scripted::answering(true);
    let refusal = fixture.run(import("sample", None, None), &mut confirm);
    assert_eq!(refusal.code, 1);
    assert!(confirm.shown.is_empty());
    for text in [&refusal.err, &stdout(&listed), &stderr(&listed)] {
        for forbidden in ["ENV_SECRET", "ARG_PAYLOAD", "standin"] {
            assert!(
                !text.contains(forbidden),
                "collision diagnostic disclosed launch data"
            );
        }
    }
    assert!(refusal.err.contains("claude"));
    assert!(refusal.err.contains("opencode"));
    for hash in hashes {
        assert!(refusal.err.contains(&hash));
    }
    fixture.no_write();
    for family in [Family::Claude, Family::Opencode] {
        let destination = family.as_str();
        let selected = fixture.run(
            import("sample", Some(destination), Some(family)),
            &mut confirm,
        );
        assert_eq!(selected.code, 0, "family selection failed");
        let parsed = fixture.parsed();
        let settings::McpLaunch::Stdio { args, .. } =
            &parsed.mcp().server(destination).unwrap().launch
        else {
            panic!()
        };
        assert!(
            args[0]
                == if family == Family::Claude {
                    "ARG_PAYLOAD"
                } else {
                    "DIFFERENT_ARG_PAYLOAD"
                },
            "the wrong family was selected"
        );
    }
    fixture.source(
        Family::Opencode,
        json!({"sample":{"type":"remote","oauth":true}}),
    );
    let before = settings_text(&fixture.host);
    let count = confirm.shown.len();
    for from in [None, Some(Family::Opencode)] {
        let result = fixture.run(import("sample", None, from), &mut confirm);
        assert_eq!(result.code, 1);
        assert!(result.err.contains("comparison_hash: unavailable"));
    }
    let missing = fixture.run(import("absent", None, Some(Family::Claude)), &mut confirm);
    assert_eq!(missing.code, 1);
    assert_eq!(confirm.shown.len(), count);
    assert!(
        settings_text(&fixture.host) == before,
        "refusal changed settings"
    );
}

#[test]
fn mcp_oversized_at_the_default_label_is_refused_without_hiding_other_proposals() {
    let fixture = McpFixture::new();
    let name = "a".repeat(64);
    let mut claude = fixture.local(Family::Claude);
    fixture.source(Family::Claude, json!({&name: &claude}));
    let discovery = mcp_discovery::discover(None, &fixture.inputs).unwrap();
    let default_size = discovery.proposals[0]
        .at_label(&name)
        .unwrap()
        .canonical_json()
        .len();
    // Account for the scratch absolute paths and normalized defaults. The definition is one
    // byte over the cap at the default label but fits at discovery's shorter temporary label.
    let padding = "x".repeat(settings::SETTINGS_MAX_BYTES + 1 - default_size);
    claude["args"] = json!([format!("ARG_PAYLOAD{padding}")]);
    fixture.source(Family::Claude, json!({&name: claude}));
    assert!(
        fs::metadata(fixture.inputs.cwd.join(".mcp.json"))
            .unwrap()
            .len()
            <= settings::SETTINGS_MAX_BYTES as u64
    );
    fixture.source(
        Family::Opencode,
        json!({&name: fixture.remote(Family::Opencode), "z-other": fixture.local(Family::Opencode)}),
    );

    let diagnostic = "MCP definition exceeds 1 MiB";
    let refused_row = format!("source {name}: refused at default label");
    let supported_row = format!("source {name}: supported");
    let listed = fixture.binary(&["list"]);
    assert_eq!(listed.status.code(), Some(0));
    let listing = stdout(&listed);
    assert!(listing.contains(&refused_row));
    assert!(listing.contains(diagnostic));
    assert!(listing.contains(&supported_row));
    assert!(listing.contains("source z-other: supported"));

    let ambiguous = fixture.binary(&["approve", &name, "--proposal"]);
    assert_eq!(ambiguous.status.code(), Some(1));
    let ambiguity = stderr(&ambiguous);
    assert!(ambiguity.contains("cannot select source"));
    assert!(ambiguity.contains(&refused_row));
    assert!(ambiguity.contains(diagnostic));
    assert!(ambiguity.contains(&supported_row));

    let selected = fixture.binary(&["approve", &name, "--proposal", "--from", "claude"]);
    assert_eq!(selected.status.code(), Some(1));
    assert!(stderr(&selected).contains(diagnostic));
    for output in [&listed, &ambiguous, &selected] {
        for text in [stdout(output), stderr(output)] {
            assert!(
                !["ARG_PAYLOAD", "ENV_SECRET", "standin", "Approve?"]
                    .iter()
                    .any(|forbidden| text.contains(forbidden)),
                "listing or refusal disclosed launch data or asked for approval"
            );
        }
    }
    fixture.no_write();
}

#[test]
fn mcp_equal_launches_coalesce_without_binding_source_names_or_storage_labels() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Claude,
        json!({"Mixed":fixture.local(Family::Claude), "z":fixture.local(Family::Claude)}),
    );
    fixture.source(
        Family::Opencode,
        json!({"z":fixture.local(Family::Opencode), "Mixed":fixture.local(Family::Opencode)}),
    );
    let discovered = mcp_discovery::discover(None, &fixture.inputs).unwrap();
    let variants = mcp_discovery::variants(&discovered.proposals, None);
    assert_eq!(
        variants.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["Mixed", "z"]
    );
    assert_eq!(variants[0].comparison_hash, variants[1].comparison_hash);
    assert_eq!(
        variants[0]
            .origins
            .iter()
            .map(|o| o.family)
            .collect::<Vec<_>>(),
        [Family::Claude, Family::Opencode]
    );
    assert_eq!(variants[0].comparison_hash.as_ref().unwrap().len(), 64);
    let a = variants[0].at_label("a").unwrap();
    let b = variants[0].at_label("b").unwrap();
    assert_ne!(a.definition_hash, b.definition_hash);
    let list = fixture.binary(&["list"]);
    let listing = stdout(&list);
    let mixed = listing
        .split("source Mixed:")
        .nth(1)
        .unwrap()
        .split("source z:")
        .next()
        .unwrap();
    assert!(!mixed.contains("definition_hash"));
    assert!(mixed.contains("--as <label>"));
    assert!(mixed.contains("env: [A, Z]"));
    let mut confirm = Scripted::answering(true);
    assert_eq!(
        fixture
            .run(import("Mixed", Some("a"), None), &mut confirm)
            .code,
        0
    );
    assert_eq!(
        fixture
            .run(import("Mixed", Some("b"), None), &mut confirm)
            .code,
        0
    );
    let parsed = fixture.parsed();
    assert_eq!(
        parsed.mcp().server("a").unwrap().definition_hash,
        a.definition_hash
    );
    assert_eq!(
        parsed.mcp().server("b").unwrap().definition_hash,
        b.definition_hash
    );
    assert!(!settings_text(&fixture.host).contains("comparison_hash"));
    assert!(!settings_text(&fixture.host).contains("origins"));
    assert!(!settings_text(&fixture.host).contains("Mixed"));
}

#[test]
fn mcp_substitutions_are_unsupported_in_every_launch_position_and_family() {
    for family in [Family::Claude, Family::Opencode] {
        let fixture = McpFixture::new();
        for prefix in [
            "${",
            "{env:",
            "{file:",
            "${UNRESOLVED}",
            "{env:UNRESOLVED}",
            "{file:must-not-read}",
        ] {
            for field in [
                "command",
                "args-first",
                "args-last",
                "env",
                "cwd",
                "url",
                "header-name",
                "header-value",
            ] {
                let mut value = if matches!(field, "url" | "header-name" | "header-value") {
                    fixture.remote(family)
                } else {
                    fixture.local(family)
                };
                let marker = format!("SUBSTITUTION_SECRET{prefix}");
                match field {
                    "command" => {
                        value["command"] = if family == Family::Claude {
                            json!(marker)
                        } else {
                            json!([marker])
                        };
                    }
                    "args-first" | "args-last" => {
                        let args = if field == "args-first" {
                            json!([marker, "ordinary"])
                        } else {
                            json!(["ordinary", marker])
                        };
                        if family == Family::Claude {
                            value["args"] = args;
                        } else {
                            let mut command = vec![json!("standin")];
                            command.extend(args.as_array().unwrap().clone());
                            value["command"] = json!(command);
                        }
                    }
                    "env" => {
                        value[if family == Family::Claude {
                            "env"
                        } else {
                            "environment"
                        }] = json!({"A":marker})
                    }
                    "cwd" => value["cwd"] = json!(marker),
                    "url" => value["url"] = json!(format!("https://example.test/{marker}")),
                    "header-name" => value["headers"] = json!({marker:"literal"}),
                    "header-value" => value["headers"] = json!({"Authorization":marker}),
                    _ => unreachable!(),
                }
                fixture.source(family, json!({"sample":value}));
                let listed = fixture.binary(&["list"]);
                assert_eq!(listed.status.code(), Some(0), "{family:?} {field} {prefix}");
                assert!(stdout(&listed).contains("source sample: unsupported"));
                assert!(stdout(&listed).contains("comparison_hash: unavailable"));
                assert!(stdout(&listed).contains("launch substitutions are unsupported"));
                if !matches!(field, "url" | "header-name" | "header-value") {
                    assert!(stdout(&listed).contains(if field == "env" {
                        "env: [A]"
                    } else {
                        "env: [A, Z]"
                    }));
                }
                let selected = fixture.binary(&["approve", "sample", "--proposal"]);
                assert_eq!(
                    selected.status.code(),
                    Some(1),
                    "substitution was not refused"
                );
                for output in [
                    &stdout(&listed),
                    &stderr(&listed),
                    &stdout(&selected),
                    &stderr(&selected),
                ] {
                    assert!(
                        !output.contains("SUBSTITUTION_SECRET"),
                        "substitution was disclosed"
                    );
                }
                fixture.no_write();
            }
        }
        for authorization in [
            "Bearer ${API_KEY} extra",
            "Bearer {env:API_KEY} extra",
            "Bearer ${API_KEY:-default}",
            "Bearer literal",
            if family == Family::Claude {
                "Bearer {env:API_KEY}"
            } else {
                "Bearer ${API_KEY}"
            },
        ] {
            let mut remote = fixture.remote(family);
            remote["headers"]["Authorization"] = json!(authorization);
            fixture.source(family, json!({"sample":remote}));
            let listed = fixture.binary(&["list"]);
            let selected = fixture.binary(&["approve", "sample", "--proposal"]);
            assert_eq!(selected.status.code(), Some(1));
            assert_http_redacted(
                &[
                    &stdout(&listed),
                    &stderr(&listed),
                    &stdout(&selected),
                    &stderr(&selected),
                ],
                &[],
            );
            fixture.no_write();
        }
    }
}

fn assert_http_redacted(channels: &[&str], placeholders: &[&str]) {
    for channel in channels {
        assert!(
            !channel.contains("Bearer ") && !channel.contains("BEARER_VALUE_SENTINEL"),
            "HTTP authorization data was disclosed"
        );
        for placeholder in placeholders {
            assert!(
                !channel.contains(placeholder),
                "HTTP fixture data was disclosed"
            );
        }
    }
}

#[test]
fn mcp_remote_oauth_and_header_policy_never_look_up_bearer_values() {
    for family in [Family::Claude, Family::Opencode] {
        let fixture = McpFixture::new();
        let valid = fixture.remote(family);
        fixture.source(family, json!({"sample":valid}));
        let initial = mcp_discovery::discover(None, &fixture.inputs)
            .unwrap()
            .proposals[0]
            .comparison_hash
            .clone();
        if family == Family::Opencode {
            let mut value = fixture.remote(family);
            value["oauth"] = json!(false);
            fixture.source(family, json!({"sample":value}));
            assert_eq!(
                mcp_discovery::discover(None, &fixture.inputs)
                    .unwrap()
                    .proposals[0]
                    .comparison_hash,
                initial
            );
            for oauth in [
                json!(true),
                json!({}),
                json!({"clientId":"OAUTH_SECRET"}),
                json!(null),
                json!("false"),
                json!(0),
            ] {
                let mut value = fixture.remote(family);
                value["oauth"] = oauth;
                fixture.source(family, json!({"sample":value}));
                let output = fixture.binary(&["approve", "sample", "--proposal"]);
                assert_eq!(output.status.code(), Some(1));
                assert_http_redacted(&[&stdout(&output), &stderr(&output)], &["OAUTH_SECRET"]);
                fixture.no_write();
            }
        }
        for headers in [
            json!({"Authorization":"Bearer PLACEHOLDER_LITERAL"}),
            json!({"Authorization": if family == Family::Claude { "Bearer ${API_KEY}" } else { "Bearer {env:API_KEY}" }, "authorization":"PLACEHOLDER_CASE_VARIANT"}),
            json!({"Authorization": if family == Family::Claude { "Bearer ${API_KEY}" } else { "Bearer {env:API_KEY}" }, "X-Placeholder-Header":"PLACEHOLDER_EXTRA_VALUE"}),
        ] {
            let mut value = fixture.remote(family);
            value["headers"] = headers;
            fixture.source(family, json!({"sample":value}));
            let listed = fixture.binary(&["list"]);
            let output = fixture.binary(&["approve", "sample", "--proposal"]);
            assert_eq!(output.status.code(), Some(1));
            assert_http_redacted(
                &[
                    &stdout(&listed),
                    &stderr(&listed),
                    &stdout(&output),
                    &stderr(&output),
                ],
                &[
                    "PLACEHOLDER_LITERAL",
                    "PLACEHOLDER_CASE_VARIANT",
                    "X-Placeholder-Header",
                    "PLACEHOLDER_EXTRA_VALUE",
                ],
            );
            fixture.no_write();
        }
        fixture.source(family, json!({"sample":fixture.remote(family)}));
        let listed = fixture.binary(&["list"]);
        assert_eq!(listed.status.code(), Some(0));
        assert!(
            stdout(&listed).contains("source sample: supported"),
            "single header was not supported"
        );
        let no_terminal = fixture.binary(&["approve", "sample", "--proposal"]);
        assert_eq!(no_terminal.status.code(), Some(2));
        assert_http_redacted(
            &[
                &stdout(&listed),
                &stderr(&listed),
                &stdout(&no_terminal),
                &stderr(&no_terminal),
            ],
            &[],
        );
        fixture.no_write();
        let (shown, output) = terminal_approval(
            &fixture,
            &["approve", "sample", "--proposal"],
            b"yes\n",
            |_| {},
        );
        assert_eq!(output.status.code(), Some(0), "single header grant failed");
        assert!(shown.contains("bearer_env: API_KEY"));
        assert_http_redacted(
            &[
                &shown,
                &stdout(&output),
                &stderr(&output),
                &settings_text(&fixture.host),
            ],
            &[],
        );
        let server = fixture.parsed().mcp().servers()[0].clone();
        assert!(
            matches!(server.launch, settings::McpLaunch::Http { bearer_env: Some(ref name), .. } if name == "API_KEY")
        );
    }
}

#[test]
fn mcp_invalid_jsonc_does_not_mask_a_lower_proposal() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Opencode,
        json!({"sample":{"type":"local","command":["standin","lower"]}}),
    );
    let lower = fixture.binary(&["list"]);
    assert_eq!(lower.status.code(), Some(0));
    assert!(stdout(&lower).contains("source sample: supported"));

    let source = fixture.inputs.cwd.join("opencode.jsonc");
    let origin = quote_word(source.to_str().unwrap());
    let diagnostic = format!("combine: {origin}: file is not a valid JSON object");
    let expected_stderr =
        stderr(&lower).replace(&format!("combine: {origin}: file is missing"), &diagnostic);
    let higher = r#"{"mcp":{"servers":{
        "sample":{"type":"local","command":["standin","higher"]},
        "higher-only":{"type":"local","command":["standin"]}
    }},"metadata":null}"#;

    for (case, invalid) in [
        ("non-JSON whitespace", higher.replacen('{', "{\u{a0}", 1)),
        ("non-JSON whitespace at EOF", format!("{higher}\x0c")),
        (
            "unescaped line break",
            higher.replace("\"higher\"", "\"higher\narg\""),
        ),
        (
            "unescaped C0 after an escape",
            higher.replace("\"higher\"", "\"higher\\t\x1farg\""),
        ),
        ("unquoted key", higher.replace("\"metadata\"", "metadata")),
        ("leading-zero number", higher.replace("null", "01")),
        ("non-JSON escape", higher.replace("null", r#""\x41""#)),
        (
            "missing comma",
            higher.replace(",\"metadata\"", " \"metadata\""),
        ),
    ] {
        fs::write(&source, &invalid).unwrap();
        let listed = fixture.binary(&["list"]);
        assert_eq!(listed.status.code(), Some(0), "{case}");
        assert!(
            stderr(&listed) == expected_stderr,
            "{case}: expected only the fixed invalid-file diagnostic for the higher source"
        );
        assert!(
            listed.stdout == lower.stdout,
            "{case}: malformed JSONC changed the lower-priority listing"
        );
        assert!(fs::read_to_string(&source).unwrap() == invalid);
        fixture.no_write();
    }
}

#[test]
fn mcp_jsonc_comments_and_trailing_commas_preserve_proposal_values() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Opencode,
        json!({"sample":{"type":"local","command":[
            "standin",
            "https://example.test/*literal*/",
            "\"// quoted\"",
            "backslash\\",
            "escaped:\n\t\u{1f}\u{a0}🚀"
        ]}}),
    );
    let strict = fixture.binary(&["list"]);
    assert_eq!(strict.status.code(), Some(0));
    assert!(stdout(&strict).contains("source sample: supported"));

    let source = fixture.inputs.cwd.join("opencode.jsonc");
    let jsonc = concat!(
        "\t/* comment with non-JSON whitespace: \u{a0}\x0b and an unmatched \" */\r\n",
        r#"{"mcp":{"servers":{"sample":{
            "type": /* a comment between tokens */ "local",
            "command": [
                "standin",
                "https:\/\/example.test/*literal*/",
                "\"// quoted\"",
                "backslash\\", // line comment
                "escaped:\n\t\u001f"#,
        "\u{a0}",
        r#"\uD83D\uDE80",
            ],
        },},},} // comment at EOF"#
    );
    fs::write(&source, jsonc).unwrap();
    let listed = fixture.binary(&["list"]);
    assert_eq!(listed.status.code(), Some(0));
    let listing = stdout(&listed);
    assert!(
        listing.contains("opencode.jsonc"),
        "the JSONC source did not win"
    );
    assert!(
        listing.replace("opencode.jsonc", "opencode.json") == stdout(&strict),
        "JSONC changed the normalized proposal values"
    );
    let missing = format!(
        "combine: {}: file is missing\n",
        quote_word(source.to_str().unwrap())
    );
    assert!(
        stderr(&listed) == stderr(&strict).replace(&missing, ""),
        "valid JSONC emitted an unexpected diagnostic"
    );
    assert!(fs::read_to_string(&source).unwrap() == jsonc);
    fixture.no_write();
}

#[test]
fn mcp_duplicate_authorization_members_mask_lower_proposals_without_disclosure() {
    for (relative, family) in [
        (".mcp.json", Family::Claude),
        ("opencode.json", Family::Opencode),
        ("opencode.jsonc", Family::Opencode),
    ] {
        let fixture = McpFixture::new();
        let lower = json!({"sample":fixture.remote(family)});
        let authorization = match family {
            Family::Claude => {
                fs::write(
                    fixture.inputs.home.as_ref().unwrap().join(".claude.json"),
                    json!({"mcpServers":lower}).to_string(),
                )
                .unwrap();
                "Bearer ${DUPLICATE_PLACEHOLDER_LAST}"
            }
            Family::Opencode => {
                if relative == "opencode.jsonc" {
                    fixture.source(family, lower);
                } else {
                    let dir =
                        std::path::PathBuf::from(fixture.inputs.xdg_config_home.as_ref().unwrap())
                            .join("opencode");
                    fs::create_dir(&dir).unwrap();
                    fs::write(
                        dir.join("opencode.json"),
                        json!({"mcp":{"servers":lower}}).to_string(),
                    )
                    .unwrap();
                }
                "Bearer {env:DUPLICATE_PLACEHOLDER_LAST}"
            }
        };
        let entry = format!(
            r#"{{"type":"{}","url":"https://example.test/mcp","headers":{{"Authorization":"Bearer DUPLICATE_PLACEHOLDER_FIRST","Authorization":"{authorization}"}}}}"#,
            if family == Family::Claude {
                "http"
            } else {
                "remote"
            }
        );
        let sibling = fixture.remote(family);
        let document = match relative {
            ".mcp.json" => format!(r#"{{"mcpServers":{{"sample":{entry},"sibling":{sibling}}}}}"#),
            "opencode.json" => {
                format!(r#"{{"mcp":{{"servers":{{"sample":{entry},"sibling":{sibling}}}}}}}"#)
            }
            "opencode.jsonc" => format!(
                r#"{{/* JSONC */ "mcp":{{"servers":{{"sample":{entry},"sibling":{sibling},}},}},}}"#
            ),
            _ => unreachable!(),
        };
        let source = fixture.inputs.cwd.join(relative);
        fs::write(&source, &document).unwrap();
        let listed = fixture.binary(&["list"]);
        let listing = stdout(&listed);
        assert_eq!(listed.status.code(), Some(0), "discovery listing failed");
        assert!(
            listing.contains("source sample: unsupported"),
            "duplicate header must leave an unsupported proposal"
        );
        assert!(
            listing.contains("source sibling: supported"),
            "discovery skipped the whole file"
        );
        assert_eq!(listing.matches("source sample:").count(), 1);
        assert!(listing.contains("comparison_hash: unavailable"));
        assert!(listing.contains("only one Authorization header is supported"));
        assert!(listing.contains(relative), "selected origin was not listed");
        let refusal =
            fixture.binary(&["approve", "sample", "--proposal", "--from", family.as_str()]);
        let diagnostic = stderr(&refusal);
        assert_eq!(
            refusal.status.code(),
            Some(1),
            "selection did not refuse before prompting"
        );
        assert!(diagnostic.contains("only one Authorization header is supported"));
        assert!(diagnostic.contains("comparison_hash: unavailable"));

        let mut confirm = Scripted::answering(true);
        let result = fixture.run(import("sample", None, None), &mut confirm);
        assert_eq!(result.code, 1, "duplicate header was not refused");
        assert!(
            confirm.shown.is_empty(),
            "duplicate header reached confirmation"
        );
        assert_http_redacted(
            &[
                &listing,
                &stderr(&listed),
                &stdout(&refusal),
                &diagnostic,
                &result.out,
                &result.err,
            ],
            &["DUPLICATE_PLACEHOLDER_FIRST", "DUPLICATE_PLACEHOLDER_LAST"],
        );
        fixture.no_write();
        assert!(
            fs::read_to_string(&source).unwrap() == document,
            "discovery rewrote the source"
        );
    }
}

#[test]
fn mcp_terminal_snapshot_tool_grant_and_changed_discovery_are_independent() {
    for family in [Family::Claude, Family::Opencode] {
        let fixture = McpFixture::new();
        fixture.source(family, json!({"sample":fixture.local(family)}));
        let proposal = mcp_discovery::discover(None, &fixture.inputs)
            .unwrap()
            .proposals[0]
            .at_label("chosen")
            .unwrap();
        let mut scripted = Scripted::answering(false);
        assert_eq!(
            fixture
                .run(import("sample", Some("chosen"), None), &mut scripted)
                .code,
            1
        );
        fixture.no_write();
        let (shown, result) = terminal_approval(
            &fixture,
            &["approve", "sample", "--proposal", "--as", "chosen"],
            b" YeS \n",
            |shown| {
                assert!(shown.contains("ENV_SECRET_A"));
                assert!(shown.contains("ENV_SECRET_Z"));
                assert!(shown.contains("MCP server chosen"));
                assert!(shown.contains(&proposal.definition_hash));
                let mut replacement = fixture.local(family);
                if family == Family::Claude {
                    replacement["args"] = json!(["SOURCE_CHANGED"]);
                } else {
                    replacement["command"] = json!(["standin", "SOURCE_CHANGED"]);
                }
                fixture.source(family, json!({"sample":replacement}));
            },
        );
        assert_eq!(result.status.code(), Some(0), "proposal import failed");
        assert!(
            shown.replace("\r\n", "\n") == format!("{}Approve? [y/N] ", scripted.shown[0]),
            "terminal and scripted confirmation displays differ"
        );
        assert!(shown.find("ENV_SECRET_A").unwrap() < shown.find("Approve? [y/N] ").unwrap());
        assert!(stdout(&result).is_empty());
        assert!(!stderr(&result).contains("ENV_SECRET"));
        let parsed = fixture.parsed();
        assert!(
            parsed.mcp().server("chosen") == Some(&proposal),
            "stored definition differs from the prompt"
        );
        assert!(parsed.mcp().effective_tools(&proposal).is_empty());
        let (tool_shown, tool_result) = terminal_approval(
            &fixture,
            &["approve-tool", "chosen", "issues.read"],
            b"y\n",
            |_| {},
        );
        assert_eq!(tool_result.status.code(), Some(0), "tool grant failed");
        assert!(tool_shown.contains("No live catalog check"));
        assert!(tool_shown.contains(&proposal.definition_hash));
        assert!(!tool_shown.contains("ENV_SECRET"));
        assert_eq!(
            fixture.parsed().mcp().effective_tools(&proposal),
            ["issues.read"]
        );
        let before = settings_text(&fixture.host);
        // The source's default label differs from the destination; it cannot inherit that grant.
        let listed = fixture.binary(&["list"]);
        assert!(stdout(&listed).contains("chosen: approved"));
        assert!(stdout(&listed).contains("unapproved proposal"));
        assert!(stdout(&listed).contains("env: [A, Z]"));
        assert!(!stdout(&listed).contains("ENV_SECRET"));
        assert!(!stderr(&listed).contains("ENV_SECRET"));
        assert!(!stdout(&listed).contains("SOURCE_CHANGED"));
        assert!(
            settings_text(&fixture.host) == before,
            "listing changed settings"
        );
        let mut confirm = Scripted::answering(false);
        assert_eq!(
            fixture
                .run(import("sample", Some("chosen"), None), &mut confirm)
                .code,
            1
        );
        assert!(confirm.shown[0].contains("SOURCE_CHANGED"));
        assert!(
            settings_text(&fixture.host) == before,
            "decline changed settings"
        );
        confirm.answer = Ok(true);
        assert_eq!(
            fixture
                .run(import("sample", Some("chosen"), None), &mut confirm)
                .code,
            0
        );
        let replaced = fixture.parsed();
        let server = replaced.mcp().server("chosen").unwrap();
        assert_ne!(server.definition_hash, proposal.definition_hash);
        assert!(replaced.mcp().effective_tools(server).is_empty());
    }
}

#[test]
fn mcp_no_terminal_decline_eof_and_noop_do_not_create_a_lock() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Claude,
        json!({"sample":fixture.local(Family::Claude)}),
    );
    let output = fixture.binary(&["approve", "sample", "--proposal"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(!stdout(&output).contains("ENV_SECRET"));
    assert!(!stderr(&output).contains("ENV_SECRET"));
    fixture.no_write();
    for answer in [b"n\n".as_slice(), b"\n", b"\x04"] {
        let (_, output) = terminal_approval(
            &fixture,
            &["approve", "sample", "--proposal"],
            answer,
            |_| {},
        );
        assert_eq!(output.status.code(), Some(1), "proposal was not declined");
        fixture.no_write();
    }
    let mut command = fixture.command(&["approve", "sample", "--proposal"]);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    let _ = child.stdin.take().unwrap().write_all(b"yes\n");
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(2));
    fixture.no_write();
    let mut confirm = Scripted::answering(true);
    assert_eq!(
        fixture.run(import("sample", None, None), &mut confirm).code,
        0
    );
    fs::remove_file(settings_lock_path(&fixture.host.join("settings.json"))).unwrap();
    let before = settings_text(&fixture.host);
    confirm.shown.clear();
    assert_eq!(
        fixture.run(import("sample", None, None), &mut confirm).code,
        0
    );
    assert!(confirm.shown.is_empty());
    assert!(
        settings_text(&fixture.host) == before,
        "approval no-op changed settings"
    );
    assert!(!settings_lock_path(&fixture.host.join("settings.json")).exists());
}

#[test]
fn mcp_stored_grants_do_not_discover_and_stale_tools_require_server_reapproval() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Claude,
        json!({"sample":fixture.local(Family::Claude)}),
    );
    let mut confirm = Scripted::answering(true);
    assert_eq!(
        fixture.run(import("sample", None, None), &mut confirm).code,
        0
    );
    assert_eq!(
        fixture
            .run(
                McpAction::ApproveTool {
                    label: "sample".into(),
                    tool: "z".into()
                },
                &mut confirm
            )
            .code,
        0
    );
    assert_eq!(
        fixture
            .run(
                McpAction::ApproveTool {
                    label: "sample".into(),
                    tool: "old.other".into()
                },
                &mut confirm
            )
            .code,
        0
    );
    let before = settings_text(&fixture.host);
    let mut value: Value = serde_json::from_str(&before).unwrap();
    value["mcp"]["servers"][0]["args"] = json!(["MANUAL_EDIT"]);
    fs::write(fixture.host.join("settings.json"), value.to_string()).unwrap();
    let parsed = fixture.parsed();
    let server = parsed.mcp().server("sample").unwrap();
    assert_eq!(parsed.mcp().state(server), EntryState::Changed);
    assert!(parsed.mcp().effective_tools(server).is_empty());
    let shown = confirm.shown.len();
    assert_eq!(
        fixture
            .run(
                McpAction::ApproveTool {
                    label: "sample".into(),
                    tool: "a".into()
                },
                &mut confirm
            )
            .code,
        1
    );
    assert_eq!(confirm.shown.len(), shown);
    assert_eq!(
        fixture
            .run(
                McpAction::RevokeTool {
                    label: "sample".into(),
                    tool: "z".into()
                },
                &mut confirm
            )
            .code,
        0
    );
    assert_eq!(
        fixture.parsed().mcp().approvals()["sample"].tools,
        ["old.other"]
    );
    // A deliberately invalid project could only fail if stored approval tried discovery.
    let stored = McpAction::Approve {
        name: "sample".into(),
        proposal: false,
        label: None,
        from: None,
        project: None,
    };
    let mut inputs = fixture.inputs.clone();
    inputs.cwd = fixture.inputs.cwd.join("not-a-directory");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        run_with_inputs(
            &ApprovalsAction::Mcp(stored),
            &fixture.host.join("settings.json"),
            &mut confirm,
            &mut out,
            &mut err,
            &inputs
        ),
        0
    );
    assert!(err.is_empty());
    assert_eq!(
        fixture
            .parsed()
            .mcp()
            .state(fixture.parsed().mcp().server("sample").unwrap()),
        EntryState::Approved
    );
    assert!(fixture.parsed().mcp().approvals()["sample"]
        .tools
        .is_empty());
    assert_eq!(
        fixture
            .run(McpAction::Revoke("sample".into()), &mut confirm)
            .code,
        0
    );
    assert_eq!(
        fixture
            .run(McpAction::Revoke("sample".into()), &mut confirm)
            .code,
        1
    );
    assert_eq!(
        fixture
            .run(
                McpAction::ApproveTool {
                    label: "sample".into(),
                    tool: "a".into()
                },
                &mut confirm
            )
            .code,
        1
    );
}

#[test]
fn mcp_first_create_and_existing_file_races_preserve_the_competing_bytes() {
    for existing in [false, true] {
        let fixture = McpFixture::new();
        fixture.source(
            Family::Claude,
            json!({"sample":fixture.local(Family::Claude)}),
        );
        if existing {
            fs::write(fixture.host.join("settings.json"), r#"{"version":1}"#).unwrap();
        }
        let mut confirm = Scripted::answering(true);
        let target = fixture.host.join("settings.json");
        let competing = "{\"version\":1,\"cli\":[]}\n";
        confirm.during = Some(Box::new(move || fs::write(target, competing).unwrap()));
        let outcome = fixture.run(import("sample", None, None), &mut confirm);
        assert_eq!(outcome.code, 1);
        assert!(outcome.err.contains("changed while this ran"));
        assert!(
            settings_text(&fixture.host) == competing,
            "competing settings were overwritten"
        );
        assert!(settings_lock_path(&fixture.host.join("settings.json")).exists());
        assert!(!listing(&fixture.host)
            .iter()
            .any(|name| name.ends_with(".tmp")));
    }
}

#[test]
fn mcp_two_first_imports_compare_absence_under_the_same_lock() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Claude,
        json!({"a":fixture.local(Family::Claude), "b":fixture.local(Family::Claude)}),
    );
    let barrier = std::sync::Barrier::new(2);
    struct Together<'a>(&'a std::sync::Barrier);
    impl Confirm for Together<'_> {
        fn confirm(&mut self, _: &str) -> Result<bool, ConfirmError> {
            self.0.wait();
            Ok(true)
        }
    }
    let results = thread::scope(|scope| {
        let attempt = |name| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_with_inputs(
                &ApprovalsAction::Mcp(import(name, None, None)),
                &fixture.host.join("settings.json"),
                &mut Together(&barrier),
                &mut out,
                &mut err,
                &fixture.inputs,
            );
            (code, output_text(&err))
        };
        let a = scope.spawn(move || attempt("a"));
        let b = scope.spawn(move || attempt("b"));
        [a.join().unwrap(), b.join().unwrap()]
    });
    let mut codes = results.iter().map(|r| r.0).collect::<Vec<_>>();
    codes.sort();
    assert_eq!(codes, [0, 1], "expected one competing write to refuse");
    assert!(results
        .iter()
        .find(|r| r.0 == 1)
        .unwrap()
        .1
        .contains("changed while this ran"));
    let parsed = fixture.parsed();
    assert_eq!(parsed.mcp().servers().len(), 1);
    assert_eq!(
        parsed.mcp().state(&parsed.mcp().servers()[0]),
        EntryState::Approved
    );
    assert_eq!(
        fs::metadata(fixture.host.join("settings.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn mcp_invalid_oversized_and_nonregular_settings_are_never_overwritten() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Claude,
        json!({"sample":fixture.local(Family::Claude)}),
    );
    for text in [
        "not JSON".to_owned(),
        r#"{"version":1,"mcp":null}"#.into(),
        " ".repeat(settings::SETTINGS_MAX_BYTES + 1),
    ] {
        fs::write(fixture.host.join("settings.json"), &text).unwrap();
        for args in [
            vec!["list"],
            vec!["approve", "sample", "--proposal"],
            vec!["revoke", "sample"],
        ] {
            let output = fixture.binary(&args);
            assert_eq!(
                output.status.code(),
                Some(2),
                "invalid settings were not refused"
            );
            assert!(
                settings_text(&fixture.host) == text,
                "invalid settings were overwritten"
            );
            assert!(!settings_lock_path(&fixture.host.join("settings.json")).exists());
        }
    }
    fs::remove_file(fixture.host.join("settings.json")).unwrap();
    fs::create_dir(fixture.host.join("settings.json")).unwrap();
    assert_eq!(
        fixture
            .binary(&["approve", "sample", "--proposal"])
            .status
            .code(),
        Some(2)
    );
    assert!(!settings_lock_path(&fixture.host.join("settings.json")).exists());
}

#[test]
fn mcp_changed_literal_claude_command_requires_fresh_approval() {
    let fixture = McpFixture::new();
    let original_program = fixture.inputs.cwd.join("bin/standin");
    let replacement_program = fixture.inputs.cwd.join("bin/replacement");
    fs::write(&replacement_program, b"not a program").unwrap();
    fs::set_permissions(&replacement_program, fs::Permissions::from_mode(0o700)).unwrap();
    let mut definition = fixture.local(Family::Claude);
    definition["command"] = json!(original_program);
    fixture.source(Family::Claude, json!({"sample":definition}));

    let args = ["approve", "sample", "--proposal"];
    let (_, output) = terminal_approval(&fixture, &args, b"yes\n", |_| {});
    assert_eq!(output.status.code(), Some(0), "initial server grant failed");
    let (_, output) = terminal_approval(
        &fixture,
        &["approve-tool", "sample", "issues.read"],
        b"yes\n",
        |_| {},
    );
    assert_eq!(output.status.code(), Some(0), "initial tool grant failed");
    let stored = fixture.parsed();
    let original = stored.mcp().server("sample").expect("original server");
    assert!(
        matches!(&original.launch, settings::McpLaunch::Stdio { program, .. }
        if Some(program.as_str()) == original_program.to_str())
    );
    assert_eq!(stored.mcp().effective_tools(original), ["issues.read"]);
    let path = fixture.host.join("settings.json");
    let original_bytes = fs::read(&path).unwrap();
    let lock = settings_lock_path(&path);
    fs::remove_file(&lock).unwrap();

    definition["command"] = json!(replacement_program);
    fixture.source(Family::Claude, json!({"sample":definition}));
    let list = fixture.binary(&["list"]);
    assert_eq!(list.status.code(), Some(0), "discovery listing failed");
    let listing = stdout(&list);
    assert!(
        listing.contains("sample: approved"),
        "original server lost approval"
    );
    assert!(
        listing.contains("state: changed; stored_match: changed; unapproved proposal"),
        "a command-only edit must show as a changed, unapproved proposal"
    );
    assert!(
        fs::read(&path).unwrap() == original_bytes,
        "listing rewrote the approved snapshot"
    );
    assert_eq!(
        fixture.binary(&args).status.code(),
        Some(2),
        "a replacement without a terminal must refuse, not take the approval no-op"
    );
    let (_, declined) = terminal_approval(&fixture, &args, b"no\n", |_| {});
    assert_eq!(
        declined.status.code(),
        Some(1),
        "replacement was not declined"
    );
    assert!(
        !lock.exists(),
        "replacement took a write lock without consent"
    );
    assert!(
        fs::read(&path).unwrap() == original_bytes,
        "replacement rewrote the snapshot without consent"
    );
    let still_stored = fixture.parsed();
    assert!(still_stored.mcp().server("sample") == Some(original));
    assert_eq!(
        still_stored.mcp().effective_tools(original),
        ["issues.read"]
    );

    let (shown, accepted) = terminal_approval(&fixture, &args, b"yes\n", |_| {});
    assert_eq!(accepted.status.code(), Some(0), "replacement grant failed");
    let replaced = fixture.parsed();
    let server = replaced.mcp().server("sample").expect("replacement server");
    assert!(
        matches!(&server.launch, settings::McpLaunch::Stdio { program, .. }
        if Some(program.as_str()) == replacement_program.to_str())
    );
    assert_ne!(server.definition_hash, original.definition_hash);
    assert!(
        shown.contains(&server.definition_hash),
        "replacement hash was not shown"
    );
    let approval = &replaced.mcp().approvals()["sample"];
    assert_eq!(approval.hash, server.definition_hash);
    assert!(
        approval.tools.is_empty(),
        "replacement retained the old tool grant"
    );
    assert!(replaced.mcp().effective_tools(server).is_empty());
}

#[test]
fn mcp_changed_default_proposal_and_remapping_replace_only_the_destination_in_place() {
    let fixture = McpFixture::new();
    fixture.source(
        Family::Claude,
        json!({"sample":fixture.local(Family::Claude)}),
    );
    let mut confirm = Scripted::answering(true);
    for label in ["sample", "destination", "tail"] {
        assert_eq!(
            fixture
                .run(import("sample", Some(label), None), &mut confirm)
                .code,
            0
        );
    }
    assert_eq!(
        fixture
            .run(
                McpAction::ApproveTool {
                    label: "destination".into(),
                    tool: "old.tool".into()
                },
                &mut confirm
            )
            .code,
        0
    );
    let before = fixture.parsed();
    let bytes = settings_text(&fixture.host);
    let mut changed = fixture.local(Family::Claude);
    changed["args"] = json!(["CHANGED_ARG_PAYLOAD"]);
    fixture.source(Family::Claude, json!({"sample":changed}));
    let list = fixture.binary(&["list"]);
    assert!(stdout(&list).contains("sample: approved"));
    assert!(stdout(&list).contains("state: changed; stored_match: changed; unapproved proposal"));
    assert!(!stdout(&list).contains("CHANGED_ARG_PAYLOAD"));
    assert!(
        settings_text(&fixture.host) == bytes,
        "listing changed settings"
    );
    assert_eq!(
        fixture
            .run(import("sample", Some("destination"), None), &mut confirm)
            .code,
        0
    );
    let after = fixture.parsed();
    assert_eq!(
        after
            .mcp()
            .servers()
            .iter()
            .map(|s| s.label.as_str())
            .collect::<Vec<_>>(),
        ["sample", "destination", "tail"]
    );
    for label in ["sample", "tail"] {
        assert!(
            after.mcp().server(label) == before.mcp().server(label),
            "remapping changed a different stored server"
        );
        assert!(
            after.mcp().approvals()[label] == before.mcp().approvals()[label],
            "remapping changed a different approval"
        );
    }
    assert!(after.mcp().approvals()["destination"].tools.is_empty());
}

#[test]
fn mcp_limits_apply_to_imports_and_tool_grants_but_not_discovery_listing() {
    let fixture = McpFixture::new();
    let entries = (0..17)
        .map(|n| (format!("s{n:02}"), fixture.local(Family::Claude)))
        .collect::<serde_json::Map<_, _>>();
    fixture.source(Family::Claude, Value::Object(entries));
    let listed = fixture.binary(&["list"]);
    assert_eq!(stdout(&listed).matches(": supported").count(), 17);
    fixture.no_write();
    let mut confirm = Scripted::answering(true);
    for n in 0..16 {
        assert_eq!(
            fixture
                .run(import(&format!("s{n:02}"), None, None), &mut confirm)
                .code,
            0
        );
    }
    fs::remove_file(settings_lock_path(&fixture.host.join("settings.json"))).unwrap();
    let count = confirm.shown.len();
    assert_eq!(fixture.run(import("s16", None, None), &mut confirm).code, 1);
    assert_eq!(confirm.shown.len(), count);
    assert!(!settings_lock_path(&fixture.host.join("settings.json")).exists());
    let mut value: Value = serde_json::from_str(&settings_text(&fixture.host)).unwrap();
    value["mcp"]["approvals"]["s00"]["tools"] =
        json!((0..64).map(|n| format!("tool.{n:02}")).collect::<Vec<_>>());
    fs::write(fixture.host.join("settings.json"), value.to_string()).unwrap();
    let before = settings_text(&fixture.host);
    for action in [
        McpAction::ApproveTool {
            label: "s00".into(),
            tool: "tool.extra".into(),
        },
        import("s00", None, None),
    ] {
        let result = fixture.run(action.clone(), &mut confirm);
        assert_eq!(
            result.code,
            if matches!(action, McpAction::ApproveTool { .. }) {
                1
            } else {
                0
            }
        );
        assert_eq!(confirm.shown.len(), count);
        assert!(
            settings_text(&fixture.host) == before,
            "no-op or refusal changed settings"
        );
        assert!(!settings_lock_path(&fixture.host.join("settings.json")).exists());
    }
}

#[test]
fn mcp_declined_first_import_does_not_create_parents_but_confirmation_can_create_them() {
    let mut fixture = McpFixture::new();
    fixture.host = fixture.host.join("missing/deeper");
    fixture.source(
        Family::Claude,
        json!({"sample":fixture.local(Family::Claude)}),
    );
    let mut confirm = Scripted::answering(false);
    assert_eq!(
        fixture.run(import("sample", None, None), &mut confirm).code,
        1
    );
    assert!(!fixture.host.exists());
    confirm.answer = Ok(true);
    assert_eq!(
        fixture.run(import("sample", None, None), &mut confirm).code,
        0
    );
    assert_eq!(fixture.parsed().mcp().servers().len(), 1);
}

#[test]
fn mcp_terminal_stdin_without_a_controlling_tty_emits_no_detailed_values() {
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    let fixture = McpFixture::new();
    fixture.source(
        Family::Claude,
        json!({"sample":fixture.local(Family::Claude)}),
    );
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes owned descriptors; this test never uses an existing tty.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    // SAFETY: both descriptors are owned, distinct results from the successful call.
    let (_master, slave) = unsafe { (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave)) };
    let mut command = fixture.command(&["approve", "sample", "--proposal"]);
    command.stdin(Stdio::from(slave));
    // SAFETY: setsid is async-signal-safe. Deliberately do not acquire the slave as controlling tty.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    for text in [stdout(&output), stderr(&output)] {
        assert!(!text.contains("ENV_SECRET"));
    }
    fixture.no_write();
}
