//! `combine approvals`: the binary with no terminal, and the library flows with a scripted
//! confirmation.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use combine_cli::approvals::{
    display_entry, run, settings_lock_path, ApprovalsAction, Confirm, ConfirmError,
};
use combine_cli::settings::{self, EntryState};
use combined::testing::ShortTempDir;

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
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn settings_text(dir: &Path) -> String {
    fs::read_to_string(dir.join("settings.json")).unwrap()
}

#[test]
fn list_shows_each_entry_with_its_state_and_definition() {
    let dir = ShortTempDir::new();
    let (h1, h2) = write_fixture(dir.path());
    let output = binary(dir.path(), &["approvals", "list"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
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
    assert_eq!(stdout(&output), expected);
}

#[test]
fn list_with_no_settings_file_says_so() {
    let dir = ShortTempDir::new();
    let output = binary(dir.path(), &["approvals", "list"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout(&output),
        format!(
            "no settings.json at {}/settings.json: no CLI source is allowlisted\n",
            dir.path().display()
        )
    );
}

#[test]
fn approve_without_a_terminal_refuses_with_exit_2() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let before = settings_text(dir.path());
    let output = binary(dir.path(), &["approvals", "approve", "gh-prs"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        stderr(&output),
        "combine: approve asks on a terminal, and none is attached: run it in your own shell\n"
    );
    assert_eq!(settings_text(dir.path()), before);
}

#[test]
fn revoke_removes_the_approval_and_drops_orphans() {
    let dir = ShortTempDir::new();
    write_fixture(dir.path());
    let output = binary(dir.path(), &["approvals", "revoke", "date"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "revoked date\n");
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
    assert_eq!(stderr(&output), "combine: gh-prs has no approval\n");
    assert_eq!(settings_text(dir.path()), before);

    let empty = ShortTempDir::new();
    let output = binary(empty.path(), &["approvals", "revoke", "gh-prs"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr(&output), "combine: gh-prs has no approval\n");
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
        assert_eq!(
            stderr(&output),
            format!(
                "combine: {}/settings.json can't be used (version): settings.json must be an object whose version is 1\n",
                dir.path().display()
            )
        );
        assert_eq!(settings_text(dir.path()), bad);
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
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn approve(label: &str) -> ApprovalsAction {
    ApprovalsAction::Approve(label.to_string())
}

#[test]
fn approve_shows_the_definition_then_records_its_hash() {
    let dir = ShortTempDir::new();
    let (h1, _) = write_fixture(dir.path());
    let mut confirm = Scripted::answering(true);
    let outcome = approvals(dir.path(), approve("gh-prs"), &mut confirm);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_eq!(outcome.out, format!("approved gh-prs ({h1})\n"));
    let expected = format!(
        "gh-prs: pending
  A=\"x y\" GH_HOST=github.com /opt/homebrew/bin/gh pr list --json number,title --repo {{repo: string matching [a-z]+/[a-z]+}} --limit {{limit: integer from 1 to 200}} --state {{state: one of open | all}}
  cwd: the space directory
  output: json; timeout: 8000 ms (default); ttl: 10000 ms (default)
  definition hash: {h1}
"
    );
    assert_eq!(confirm.shown, [expected]);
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
    assert_eq!(
        outcome.err,
        "combine: not approved; settings.json is unchanged\n"
    );
    assert_eq!(settings_text(dir.path()), before);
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
    assert_eq!(
        outcome.err,
        "combine: settings.json changed while this ran, so it was not written; run the command again\n"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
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
    assert_eq!(
        (outcome.code, outcome.out.as_str()),
        (0, "date is already approved\n")
    );
    assert!(confirm.shown.is_empty());
    assert_eq!(settings_text(dir.path()), before);
}

#[test]
fn approving_a_changed_entry_records_the_new_hash() {
    let dir = ShortTempDir::new();
    let (h1, _) = write_fixture(dir.path());
    let stale = text(&format!(r#"{{"gh-prs":"{ZEROS}"}}"#));
    fs::write(dir.path().join("settings.json"), stale).unwrap();
    let mut confirm = Scripted::answering(true);
    let outcome = approvals(dir.path(), approve("gh-prs"), &mut confirm);
    assert_eq!(outcome.code, 0, "{}", outcome.err);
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
    assert_eq!(codes, [0, 1], "{} / {}", approved.err, revoked.err);
    let loser = if approved.code == 1 {
        &approved
    } else {
        &revoked
    };
    assert_eq!(
        loser.err,
        "combine: settings.json changed while this ran, so it was not written; run the command again\n"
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
