#![cfg(feature = "test-support")]
//! Starting the user's default core when none runs. Every "herdr-core" here is a shell script in
//! the scratch directory, the "core" is a listener of the test, and every path is explicit. A
//! test build never looks for a real herdr-core (`backend::core_start_from_process`), and
//! the helpers refuse this account's own default socket.

mod common;
mod daemon_support;

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use combined::adapters::herdr_core::start::{ensure_running, CoreStart, CoreStarted, CoreVersion};
use combined::wiring::backend::{self, BackendChoice};
use combined::wiring::config::{self, DaemonEnv, HerdrCoreSource};
use daemon_support::{
    combined_command, refuse_default_herdr_core, DaemonPaths, DaemonProcess, ShortTempDir,
    ANSWER_WAIT,
};

/// A stand-in herdr-core. It answers `--version`; for anything else it notes its arguments and
/// environment, then runs `body`.
fn program(scratch: &ShortTempDir, body: &str) -> PathBuf {
    versioned(scratch, "herdr-core", "0.1.23", body)
}

fn versioned(scratch: &ShortTempDir, name: &str, version: &str, body: &str) -> PathBuf {
    let notes = scratch.path().display();
    let text = format!(
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo "hc {version}"; exit; fi
echo "$*" >>'{notes}/calls'
/usr/bin/env >'{notes}/env'
{body}
"#
    );
    script(scratch, name, &text)
}

fn script(scratch: &ShortTempDir, name: &str, text: &str) -> PathBuf {
    let path = scratch.path().join(name);
    fs::write(&path, text).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn calls(scratch: &ShortTempDir) -> Vec<String> {
    fs::read_to_string(scratch.path().join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn start(scratch: &ShortTempDir, socket: &Path, programs: Vec<PathBuf>) -> CoreStart {
    refuse_default_herdr_core(socket, scratch);
    CoreStart {
        socket: socket.to_path_buf(),
        programs,
        minimum: CoreVersion::parse("0.1.23").unwrap(),
        config: scratch.path().join("config.toml"),
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        dir: scratch.path().to_path_buf(),
        limit: ANSWER_WAIT,
    }
}

/// The cases that `combine setup` is tested with too (`crates/combine/tests/setup_core.rs`).
fn rules() -> serde_json::Value {
    serde_json::from_str(include_str!("fixtures/herdr_core_rules.json")).unwrap()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn run(start: &CoreStart) -> Result<CoreStarted, String> {
    runtime().block_on(ensure_running(start, || Ok(())))
}

/// Listens at `socket` once the stand-in has been called, as a core that it started would.
fn core_after_call(scratch: &ShortTempDir, socket: &Path) -> std::thread::JoinHandle<UnixListener> {
    let (called, ready) = (
        scratch.path().join("calls"),
        scratch.path().join("listening"),
    );
    let socket = socket.to_path_buf();
    std::thread::spawn(move || {
        let deadline = Instant::now() + ANSWER_WAIT;
        while !called.exists() {
            assert!(Instant::now() < deadline, "the stand-in was never called");
            std::thread::sleep(Duration::from_millis(5));
        }
        // As herdr-core does while it holds its lock: a stale socket goes first.
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        fs::write(ready, "").unwrap();
        listener
    })
}

const UNTIL_LISTENING: &str = "while [ ! -e \"${0%/*}/listening\" ]; do sleep 0.02; done";

#[test]
fn a_missing_core_is_started_once() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let program = program(&scratch, UNTIL_LISTENING);
    let core = core_after_call(&scratch, &socket);
    let started = run(&start(
        &scratch,
        &socket,
        vec![scratch.path().join("absent"), program.clone()],
    ));
    assert_eq!(started, Ok(CoreStarted::With(program)));
    // Only the reading command: never `server`, `update` or anything that acts on a core.
    assert_eq!(calls(&scratch), ["ls --json"]);
    drop(core.join().unwrap());
}

#[test]
fn a_stale_socket_counts_as_no_core_and_is_left_to_herdr_core() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    drop(UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    // A child that another test is just starting holds a copy of the listener until it execs.
    assert!(daemon_support::wait_until(ANSWER_WAIT, || {
        UnixStream::connect(&socket)
            .is_err_and(|error| error.kind() == ErrorKind::ConnectionRefused)
    }));

    // A start that fails leaves the file: only herdr-core removes it, under its own lock.
    let failing = program(&scratch, "exit 1");
    let error = run(&start(&scratch, &socket, vec![failing])).unwrap_err();
    assert!(error.contains("didn't start"), "{error}");
    assert!(error.contains("server start"), "{error}");
    assert!(socket.exists());
    fs::remove_file(scratch.path().join("calls")).unwrap();

    let program = program(&scratch, UNTIL_LISTENING);
    let core = core_after_call(&scratch, &socket);
    let started = run(&start(&scratch, &socket, vec![program.clone()]));
    assert_eq!(started, Ok(CoreStarted::With(program)));
    drop(core.join().unwrap());
}

#[test]
fn nothing_runs_when_a_core_answers_or_something_else_is_there() {
    let scratch = ShortTempDir::new();
    let program = program(&scratch, "exit 0");
    let running = scratch.sock("r.sock");
    let _core = UnixListener::bind(&running).unwrap();
    let file = scratch.path().join("file");
    fs::write(&file, "keep").unwrap();
    for socket in [running, file.clone()] {
        let result = run(&start(&scratch, &socket, vec![program.clone()]));
        assert_eq!(result, Ok(CoreStarted::NotNeeded), "{}", socket.display());
    }
    assert_eq!(calls(&scratch), [""; 0]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "keep");
}

#[test]
fn a_start_that_leaves_no_core_there_says_so() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let program = program(&scratch, "exit 0");
    let error = run(&start(&scratch, &socket, vec![program])).unwrap_err();
    assert!(error.contains("no core listens there"), "{error}");
    assert_eq!(calls(&scratch).len(), 1);
}

#[test]
fn an_old_program_starts_nothing_and_is_named() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let old = versioned(&scratch, "old", "0.1.22", "exit 0");
    let error = run(&start(&scratch, &socket, vec![old.clone()])).unwrap_err();
    let named = format!("{} is 0.1.22", old.display());
    assert!(error.contains(&named), "{error}");
    assert!(error.contains("0.1.23 or newer"), "{error}");
    assert!(
        error.contains(&format!("`{} update`", old.display())),
        "{error}"
    );

    let odd = versioned(&scratch, "odd", "unknown", "exit 0");
    let error = run(&start(&scratch, &socket, vec![odd])).unwrap_err();
    assert!(error.contains("doesn't say its version"), "{error}");
    assert_eq!(calls(&scratch), [""; 0]);
}

#[test]
fn a_prerelease_of_the_minimum_starts_nothing() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let beta = versioned(&scratch, "beta", "0.1.23-beta.1", "exit 0");
    let error = run(&start(&scratch, &socket, vec![beta])).unwrap_err();
    assert!(error.contains("0.1.23 (a prerelease)"), "{error}");
    assert_eq!(calls(&scratch), [""; 0]);
}

/// The socket and `config.toml` are looked at after the program said its version: here that is
/// when the user's run folder appears, or the setting is written.
#[test]
fn a_socket_that_moves_while_the_program_is_asked_starts_nothing() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let user = scratch.path().join("1");
    let slow = |name: &str, action: &str| {
        let body =
            format!("#!/bin/sh\n{action}\necho \"$*\" >>\"${{0%/*}}/calls\"\necho hc 0.1.23\n");
        script(&scratch, name, &body)
    };

    let home = scratch.path().join("home");
    let default = home.join(".local/state/herdr-core/default/default.sock");
    let makes_dir = slow("dir", "mkdir \"${0%/*}/1\"");
    let mut plan = start(&scratch, &default, vec![makes_dir]);
    let still_default = || {
        let env = DaemonEnv {
            xdg_runtime_dir: config::runtime_dir(None, Some(user.clone())),
            ..home_env(home.to_str().unwrap())
        };
        config::still_default_core(&default, &env)
    };
    assert_eq!(still_default(), Ok(()));
    let error = runtime()
        .block_on(ensure_running(&plan, still_default))
        .unwrap_err();
    let now = user.join("herdr-core/default.sock");
    assert!(error.contains(now.to_str().unwrap()), "{error}");

    plan.socket = socket;
    plan.programs = vec![slow(
        "cfg",
        "echo 'socket = \"/x\"' >\"${0%/*}/config.toml\"",
    )];
    let error = run(&plan).unwrap_err();
    assert!(error.contains("sets `socket`"), "{error}");
    assert_eq!(calls(&scratch), ["--version", "--version"]);
}

#[test]
fn a_file_that_comes_to_the_path_while_the_program_is_asked_stays() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let body = "#!/bin/sh\necho kept >\"${0%/*}/d.sock\"\necho \"$*\" >>\"${0%/*}/calls\"\necho hc 0.1.23\n";
    let program = script(&scratch, "file", body);
    let started = run(&start(&scratch, &socket, vec![program]));
    assert!(matches!(started, Ok(CoreStarted::NotNeeded)), "{started:?}");
    assert_eq!(calls(&scratch), ["--version"]);
    assert_eq!(std::fs::read_to_string(&socket).unwrap(), "kept\n");
}

#[test]
fn an_old_program_listed_before_a_new_one_is_passed_over() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let old = versioned(&scratch, "old", "0.1.22", "exit 1");
    let new = versioned(&scratch, "new", "0.2.0", UNTIL_LISTENING);
    let core = core_after_call(&scratch, &socket);
    let started = run(&start(&scratch, &socket, vec![old, new.clone()]));
    assert_eq!(started, Ok(CoreStarted::With(new)));
    assert_eq!(calls(&scratch), ["ls --json"]);
    drop(core.join().unwrap());
}

#[test]
fn a_program_that_never_says_its_version_is_ended() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let hangs = "#!/bin/sh\necho $$ >\"${0%/*}/pid\"\nexec sleep 300\n";
    let path = script(&scratch, "hangs", hangs);
    let error = run(&start(&scratch, &socket, vec![path])).unwrap_err();
    assert!(error.contains("doesn't say its version"), "{error}");
    let pid = fs::read_to_string(scratch.path().join("pid")).unwrap();
    assert!(!alive(pid.trim()), "the command still runs");
}

#[test]
fn versions_compare_by_number() {
    let version = |text| CoreVersion::parse(text).unwrap();
    assert!(version("0.1.100") > version("0.1.23"));
    assert!(version("0.2.0") > version("0.1.100"));
    assert!(version("0.1.23-beta.1") < version("0.1.23"));
    assert!(version("0.1.24-beta.1") > version("0.1.23"));
    assert_eq!(version("0.1.23+build.5"), version("0.1.23"));
    for odd in ["", "0.1", "0.1.", "a.b.c", "v0.1.23"] {
        assert_eq!(CoreVersion::parse(odd), None, "{odd}");
    }
    assert_eq!(backend::minimum_core(), version("0.1.23"));
    for case in rules()["versions"].as_array().unwrap() {
        let found = CoreVersion::parse(case["text"].as_str().unwrap());
        let usable = found.is_some_and(|found| found >= backend::minimum_core());
        assert_eq!(Some(usable), case["usable"].as_bool(), "{case}");
    }
}

#[test]
fn a_socket_in_herdr_cores_config_starts_nothing() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let plan = start(&scratch, &socket, vec![program(&scratch, "exit 0")]);
    let rules = rules();
    let cases = |moves: bool| {
        let cases = rules["config"].as_array().unwrap().iter();
        cases.filter(move |case| case["moves"].is_string() == moves)
    };
    for case in cases(true) {
        fs::write(&plan.config, case["text"].as_str().unwrap()).unwrap();
        let error = run(&plan).unwrap_err();
        let problem = format!("config.toml {}", case["moves"].as_str().unwrap());
        assert!(error.contains(&problem), "{case}: {error}");
        assert!(error.contains("herdr_core_socket"), "{error}");
    }
    fs::remove_file(&plan.config).unwrap();
    fs::create_dir(&plan.config).unwrap();
    let error = run(&plan).unwrap_err();
    assert!(error.contains("can't be read"), "{error}");
    assert_eq!(calls(&scratch), [""; 0]);

    // Other settings, and a comment, move nothing: the program runs.
    fs::remove_dir(&plan.config).unwrap();
    for (count, case) in cases(false).enumerate() {
        fs::write(&plan.config, case["text"].as_str().unwrap()).unwrap();
        run(&plan).unwrap_err();
        assert_eq!(calls(&scratch).len(), count + 1, "{case}");
    }
    assert_eq!(calls(&scratch)[0], "ls --json");
}

#[test]
fn no_program_says_how_to_get_one() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let plain = scratch.path().join("plain");
    fs::write(&plain, "not executable").unwrap();
    let error = run(&start(&scratch, &socket, vec![plain, "herdr-core".into()])).unwrap_err();
    assert!(error.contains("install-cli"), "{error}");
}

#[test]
fn a_start_over_its_limit_is_ended() {
    let scratch = ShortTempDir::new();
    let socket = scratch.sock("d.sock");
    let program = program(&scratch, "echo $$ >\"${0%/*}/pid\"\nexec sleep 300");
    let mut plan = start(&scratch, &socket, vec![program]);
    plan.limit = Duration::from_secs(2);
    let error = run(&plan).unwrap_err();
    assert!(error.contains("within 2 s"), "{error}");
    let pid = fs::read_to_string(scratch.path().join("pid")).unwrap();
    assert!(!alive(pid.trim()), "the command still runs");
}

fn alive(pid: &str) -> bool {
    let kill = Command::new("/bin/kill").args(["-0", "--", pid]).output();
    kill.unwrap().status.success()
}

fn home_env(home: &str) -> DaemonEnv {
    DaemonEnv {
        home: Some(home.into()),
        ..DaemonEnv::default()
    }
}

fn at(socket: &str) -> BackendChoice {
    BackendChoice::HerdrCore {
        socket: socket.into(),
        source: HerdrCoreSource::ConfigFile,
    }
}

/// `backend::core_start` for paths that exist nowhere: it only decides, and runs nothing.
fn decide(choice: &BackendChoice, env: &DaemonEnv) -> Result<CoreStart, String> {
    backend::core_start(choice, env, |_| None, vec!["/nowhere/herdr-core".into()])
}

#[test]
fn only_the_default_core_is_started() {
    let default = "/h/.local/state/herdr-core/default/default.sock";
    let env = home_env("/h");
    // Also when daemon.json names the default core's socket.
    assert!(decide(&at(default), &env).is_ok());
    let refused = decide(&at("/h/other.sock"), &env).unwrap_err();
    assert!(refused.contains("herdr_core_socket"), "{refused}");
    assert!(decide(&BackendChoice::Fake, &env).is_err());

    // The environment picks another core, or the same one by name: nothing is started.
    for (socket, session) in [
        (Some("/h/other.sock"), None),
        (Some(default), None),
        (None, Some("work")),
        (None, Some("default")),
    ] {
        let env = DaemonEnv {
            hc_socket: socket.map(PathBuf::from),
            hc_session: session.map(str::to_string),
            ..home_env("/h")
        };
        let named = if socket.is_some() {
            "HC_SOCKET"
        } else {
            "HC_SESSION"
        };
        let refused = decide(&at(default), &env).unwrap_err();
        assert!(refused.contains(named), "{refused}");
    }

    // Another state folder has locks of its own, also with the same socket.
    let env = |state: &str| DaemonEnv {
        xdg_state_home: Some(state.into()),
        xdg_runtime_dir: Some("/run/user/1".into()),
        ..home_env("/h")
    };
    let socket = at("/run/user/1/herdr-core/default.sock");
    let refused = decide(&socket, &env("/h/state")).unwrap_err();
    assert!(refused.contains("XDG_STATE_HOME"), "{refused}");
    assert!(decide(&socket, &env("/h/.local/state")).is_ok());

    // With a runtime folder, as on Linux, the default core is there and nowhere else.
    let env = DaemonEnv {
        xdg_runtime_dir: Some("/run/user/1".into()),
        ..home_env("/h")
    };
    assert!(decide(&at("/run/user/1/herdr-core/default.sock"), &env).is_ok());
    assert!(decide(&at(default), &env).is_err());
}

#[test]
fn the_users_run_folder_stands_in_for_the_variable() {
    let scratch = ShortTempDir::new();
    let user = scratch.path().join("1");
    let dir = |variable: Option<&str>| {
        config::runtime_dir(variable.map(PathBuf::from), Some(user.clone()))
    };
    assert_eq!(dir(None), None, "it isn't there");
    fs::create_dir(&user).unwrap();
    assert_eq!(dir(None), Some(user.clone()));
    assert_eq!(dir(Some("/r")), Some("/r".into()));

    // The program is told the folder, so that it looks where the daemon looked.
    let env = DaemonEnv {
        xdg_runtime_dir: dir(None),
        ..home_env("/h")
    };
    let socket = user.join("herdr-core/default.sock");
    let start = decide(&at(socket.to_str().unwrap()), &env).unwrap();
    assert_eq!(start.socket, socket);
    let told = ("XDG_RUNTIME_DIR".into(), user.into_os_string());
    assert!(start.env.contains(&told), "{:?}", start.env);
}

#[test]
fn the_config_file_is_the_one_herdr_core_reads() {
    let default = "/h/.local/state/herdr-core/default/default.sock";
    let config = |home: Option<&str>| {
        let var = |name: &str| {
            home.filter(|_| name == "XDG_CONFIG_HOME")
                .map(OsString::from)
        };
        let start = backend::core_start(&at(default), &home_env("/h"), var, Vec::new());
        start.unwrap().config
    };
    assert_eq!(config(None), Path::new("/h/.config/herdr-core/config.toml"));
    assert_eq!(config(Some("/c")), Path::new("/c/herdr-core/config.toml"));
    assert_eq!(config(Some("c")), Path::new("/h/c/herdr-core/config.toml"));
}

#[test]
fn the_start_gets_no_credential_of_the_service() {
    let var = |name: &str| Some(OsString::from(format!("<{name}>")));
    let env = DaemonEnv {
        xdg_runtime_dir: Some("/run/user/1".into()),
        ..home_env("/h")
    };
    let socket = at("/run/user/1/herdr-core/default.sock");
    let start = backend::core_start(&socket, &env, var, Vec::new()).unwrap();
    let names: Vec<&str> = start
        .env
        .iter()
        .map(|(name, _)| name.to_str().unwrap())
        .collect();
    for needed in ["HOME", "PATH", "SHELL", "XDG_RUNTIME_DIR", "SSH_AUTH_SOCK"] {
        assert!(names.contains(&needed), "{needed}");
    }
    assert!(
        !names.iter().any(|name| name.starts_with("HC_")
            || name.starts_with("SSH_CONN")
            || name.contains("KEY")
            || name.contains("TOKEN")),
        "{names:?}"
    );
    assert_eq!(start.dir, Path::new("/h"));
}

#[test]
fn the_program_is_looked_for_in_fixed_places() {
    let path = OsString::from("/a:relative::/b");
    let found = backend::core_programs(Some(&path), Path::new("/h"));
    let expected = [
        "/a/herdr-core",
        "/b/herdr-core",
        "/h/.local/bin/herdr-core",
        "/opt/homebrew/bin/herdr-core",
        "/usr/local/bin/herdr-core",
        "/home/linuxbrew/.linuxbrew/bin/herdr-core",
    ];
    assert_eq!(found, expected.map(PathBuf::from));
}

/// A `daemon.json` without `herdr_core_socket`, so the daemon uses the default core of its HOME,
/// which is the scratch home. Returns the config and that core's socket.
fn default_config(scratch: &ShortTempDir, paths: &DaemonPaths) -> (PathBuf, PathBuf) {
    let dir = scratch.path().join(&paths.name);
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("daemon.json");
    let text = serde_json::json!({
        "version": 1, "data_dir": paths.data_dir, "socket": paths.socket,
    });
    fs::write(&config, text.to_string()).unwrap();
    let socket = scratch
        .path()
        .join("home/.local/state/herdr-core/default/default.sock");
    refuse_default_herdr_core(&socket, scratch);
    (config, socket)
}

fn serve(
    scratch: &ShortTempDir,
    paths: &DaemonPaths,
    config: &Path,
    program: Option<&Path>,
    extra: &[(&str, &str)],
) -> DaemonProcess {
    let mut command = combined_command(scratch);
    command.envs(extra.iter().copied());
    if let Some(program) = program {
        command.env(backend::TEST_HERDR_CORE_VAR, program);
    }
    DaemonProcess::spawn_command(scratch, paths, command, &["serve", "--config"], config)
}

#[test]
fn the_daemon_starts_the_default_core_and_connects_to_it() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    let (config, socket) = default_config(&scratch, &paths);
    fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let program = program(&scratch, UNTIL_LISTENING);
    let core = core_after_call(&scratch, &socket);
    let mut daemon = serve(
        &scratch,
        &paths,
        &config,
        Some(&program),
        &[("LINEAR_API_KEY", "canary")],
    );
    let listener = core.join().unwrap();
    // The look before the backend's own connection says nothing; `hello` comes on the next one.
    let hello = std::thread::spawn(move || {
        for stream in listener.incoming() {
            use std::io::BufRead;
            let mut line = String::new();
            let mut reader = std::io::BufReader::new(stream.unwrap());
            if reader.read_line(&mut line).unwrap() > 0 {
                return line;
            }
        }
        String::new()
    });
    assert_eq!(daemon.wait_exit().code(), Some(3), "{}", daemon.log());
    assert!(hello.join().unwrap().contains("hello"));
    let log = daemon.log();
    assert!(log.contains("started herdr-core with"), "{log}");
    assert!(log.contains("cannot start the herdr-core backend"), "{log}");
    assert_eq!(calls(&scratch), ["ls --json"]);
    let env = fs::read_to_string(scratch.path().join("env")).unwrap();
    assert!(!env.contains("canary"), "{env}");
    assert!(env.contains("HOME="), "{env}");
}

#[test]
fn the_daemon_starts_nothing_for_another_core_or_without_a_named_stand_in() {
    let scratch = ShortTempDir::new();
    let program = program(&scratch, "exit 0");
    let other = scratch.sock("other.sock");
    let other = other.to_str().unwrap();

    let named = DaemonPaths::in_scratch(&scratch, "named");
    let config = daemon_support::write_daemon_config(&scratch, &named, "herdr-core");
    let mut daemon = serve(&scratch, &named, &config, Some(&program), &[]);
    assert_eq!(daemon.wait_exit().code(), Some(3));
    let log = daemon.log();
    assert!(
        log.contains("herdr_core_socket in daemon.json names another"),
        "{log}"
    );

    for (name, extra) in [
        ("socket", vec![("HC_SOCKET", other)]),
        ("session", vec![("HC_SESSION", "work")]),
    ] {
        let paths = DaemonPaths::in_scratch(&scratch, name);
        let (config, _) = default_config(&scratch, &paths);
        let mut daemon = serve(&scratch, &paths, &config, Some(&program), &extra);
        assert_eq!(daemon.wait_exit().code(), Some(3), "{name}");
        let log = daemon.log();
        assert!(log.contains(&format!("{} is set", extra[0].0)), "{log}");
    }

    let paths = DaemonPaths::in_scratch(&scratch, "unnamed");
    let (config, _) = default_config(&scratch, &paths);
    let mut daemon = serve(&scratch, &paths, &config, None, &[]);
    assert_eq!(daemon.wait_exit().code(), Some(3));
    assert_eq!(calls(&scratch), [""; 0]);
}

#[test]
fn a_stop_during_the_start_ends_it() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    let (config, _) = default_config(&scratch, &paths);
    let program = program(&scratch, "echo $$ >\"${0%/*}/pid\"\nexec sleep 300");
    let mut daemon = serve(&scratch, &paths, &config, Some(&program), &[]);
    let pid = scratch.path().join("pid");
    assert!(daemon_support::wait_until(ANSWER_WAIT, || {
        fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n'))
    }));
    daemon.terminate();
    assert_eq!(daemon.wait_exit().code(), Some(0), "{}", daemon.log());
    let pid = fs::read_to_string(&pid).unwrap();
    assert!(!alive(pid.trim()), "the command outlived the daemon");
}
