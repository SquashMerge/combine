#![cfg(feature = "test-support")]
//! Which herdr-core `combine setup plan` uses, and what stops it. Every herdr-core here is a
//! script, and every socket is in the scratch directory.

mod setup_support;

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use combine_cli::setup::core::{config_problem, new_enough};
use combine_cli::setup::{self, HerdrCore, Kind, Step};
use setup_support::{daemon, link, listen, Mac, DATA};

/// The cases that `combined` is tested with too (`crates/combined/tests/core_start.rs`).
#[test]
fn the_rules_are_the_daemons() {
    let text = include_str!("../../combined/tests/fixtures/herdr_core_rules.json");
    let rules: serde_json::Value = serde_json::from_str(text).unwrap();
    for case in rules["config"].as_array().unwrap() {
        let problem = config_problem(case["text"].as_str().unwrap());
        match case["moves"].as_str() {
            None => assert_eq!(problem, None, "{case}"),
            Some(moves) => assert!(
                problem.is_some_and(|found| found.starts_with(moves)),
                "{case}"
            ),
        }
    }
    for case in rules["versions"].as_array().unwrap() {
        let usable = new_enough(case["text"].as_str().unwrap());
        assert_eq!(Some(usable), case["usable"].as_bool(), "{case}");
    }
}

#[test]
fn uses_the_installed_core_where_the_daemon_looks() {
    // `path` is the service's PATH too, as `launchctl getenv` gives it.
    for at in ["path", "h/.local/bin", "opt", "usr"] {
        let mac = Mac::new();
        // One that is too old elsewhere doesn't matter, as for the daemon.
        if at != "path" {
            mac.herdr_core("path/herdr-core", "0.1.22");
        }
        let path = mac.herdr_core(&format!("{at}/herdr-core"), "0.1.23");
        // It may have a state folder and a core that runs: nothing is asked of it.
        fs::create_dir_all(mac.home(".local/state/herdr-core/default")).unwrap();
        let plan = mac.plan();
        assert_eq!(plan.plan, Kind::SetUp, "{plan:?}");
        assert!(!plan.steps.contains(&Step::HerdrCore));
        let version = "0.1.23".to_owned();
        assert_eq!(
            plan.herdr_core,
            Some(HerdrCore::Installed { path, version })
        );
    }
}

#[test]
fn core_stops() {
    let stops = |change: &dyn Fn(&Mac), code: &str| {
        let mac = Mac::new();
        change(&mac);
        let mut plan = mac.stops(&[code]);
        assert_eq!(plan.found.len(), 1, "{plan:?}");
        plan.found.remove(0)
    };

    // Too old, with the command that updates it, or without a version.
    let old = |mac: &Mac| drop(mac.herdr_core("opt/herdr-core", "0.1.22"));
    let found = stops(&old, "core_too_old");
    assert!(found.command.unwrap().ends_with("/opt/herdr-core update"));
    let brew = |mac: &Mac| {
        let real = mac.herdr_core("Cellar/herdr-core/0.1.22/herdr-core", "0.1.22");
        link(&real, &mac.scratch.path().join("opt/herdr-core"));
    };
    let command = stops(&brew, "core_too_old").command;
    assert_eq!(command.as_deref(), Some("brew upgrade herdr-core"));
    let mute = |mac: &Mac| drop(mac.herdr_core("opt/herdr-core", ""));
    assert_eq!(stops(&mute, "core_too_old").command, None);

    // Only on the shell's PATH, where the service doesn't look.
    let shell_only = |mac: &Mac| {
        let path = mac.herdr_core("my tools/herdr-core", "0.1.23");
        mac.shell_env(&format!(
            "export PATH='{}'",
            path.parent().unwrap().display()
        ));
    };
    let command = stops(&shell_only, "core_not_in_reach").command.unwrap();
    assert!(command.starts_with("mkdir -p /tmp/"), "{command}");
    assert!(
        command.contains("/h/.local/bin && ln -s '/tmp/"),
        "{command}"
    );
    assert!(command.ends_with("/h/.local/bin/herdr-core"), "{command}");

    let with_folder = |mac: &Mac| {
        fs::create_dir_all(mac.home(".local/bin")).unwrap();
        shell_only(mac);
    };
    let command = stops(&with_folder, "core_not_in_reach").command.unwrap();
    assert!(command.starts_with("ln -s '/tmp/"), "{command}");
    // A version of a command that failed is none.
    let fails = |mac: &Mac| {
        let path = mac.herdr_core("opt/herdr-core", "0.1.23");
        fs::write(path, "#!/bin/sh\necho hc 0.1.23\nexit 1\n").unwrap();
    };
    assert_eq!(stops(&fails, "core_too_old").command, None);

    // A link to nowhere, or a file that isn't a program, is in the way of the archive's.
    let dangling = |mac: &Mac| link(&mac.home("gone"), &mac.home(".local/bin/herdr-core"));
    stops(&dangling, "core_not_found");
    let file = |mac: &Mac| mac.write(".local/bin/herdr-core", "text");
    stops(&file, "core_not_found");

    // None, but something of one: its folders, and a core at the default socket of the service.
    for dir in [".local/state/herdr-core", ".local/share/herdr-core"] {
        stops(
            &|mac| fs::create_dir_all(mac.home(dir)).unwrap(),
            "core_not_found",
        );
    }
    let runs = |mac: &Mac| {
        let run = mac.scratch.path().join("run");
        runtime_dirs(mac, &run, &run);
        listen(&run.join("herdr-core/default.sock"), |_| ());
    };
    stops(&runs, "core_not_found");
    let odd = |mac: &Mac| {
        let run = mac.scratch.path().join("run/herdr-core");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("default.sock"), "").unwrap();
        let run = run.parent().unwrap();
        runtime_dirs(mac, run, run);
    };
    stops(&odd, "core_not_found");
    // A data folder of the shell's or the services'.
    for service in [true, false] {
        let data = |mac: &Mac| {
            let data = mac.scratch.path().join("data");
            fs::create_dir_all(data.join("herdr-core")).unwrap();
            if service {
                mac.answer("env-XDG_DATA_HOME", &format!("{}\n", data.display()));
            } else {
                mac.shell_env(&format!("export XDG_DATA_HOME='{}'", data.display()));
            }
        };
        stops(&data, "core_not_found");
    }
}

/// `XDG_RUNTIME_DIR` of the login shell and of services.
fn runtime_dirs(mac: &Mac, shell: &Path, service: &Path) {
    mac.shell_env(&format!("export XDG_RUNTIME_DIR='{}'", shell.display()));
    let service = format!("{}\n", service.display());
    mac.answer("env-XDG_RUNTIME_DIR", &service);
}

/// The daemon must reach the core that the user's own terminals are in, also when a usable
/// herdr-core is there.
#[test]
fn services_that_would_miss_the_users_core_stop() {
    let with = |change: &dyn Fn(&Mac), text: &str| {
        let mac = Mac::new();
        mac.herdr_core("opt/herdr-core", "0.1.23");
        change(&mac);
        let plan = mac.stops(&["other_core"]);
        assert_eq!(plan.found.len(), 1, "{plan:?}");
        assert!(plan.found[0].text.contains(text), "{text}: {plan:?}");
    };
    let run = Path::new("/nowhere/run");
    let differs = "XDG_RUNTIME_DIR differs between your login shell and services";
    with(
        &|mac| mac.shell_env("export XDG_RUNTIME_DIR=/nowhere/run"),
        differs,
    );
    with(
        &|mac| mac.answer("env-XDG_RUNTIME_DIR", "/nowhere/run\n"),
        differs,
    );
    with(
        &|mac| runtime_dirs(mac, run, Path::new("/nowhere/other")),
        differs,
    );
    // What the daemon itself refuses.
    let relative = Path::new("run");
    with(
        &|mac| runtime_dirs(mac, relative, relative),
        "must be an absolute path",
    );
    let long = PathBuf::from(format!("/{}", "x".repeat(90)));
    with(&|mac| runtime_dirs(mac, &long, &long), "the limit is 103");
    with(
        &|mac| mac.answer("env-HOME", "/nowhere\n"),
        "HOME is /nowhere",
    );

    let mac = Mac::new();
    mac.herdr_core("opt/herdr-core", "0.1.23");
    runtime_dirs(&mac, run, run);
    mac.answer("env-HOME", &format!("{}\n", mac.places.home.display()));
    assert_eq!(mac.plan().plan, Kind::SetUp);
}

/// Every setting with which `combined` starts no core, in the shell and for services, also when
/// a usable herdr-core is there.
#[test]
fn another_core_stops() {
    for (name, value) in [
        ("HC_SOCKET", "/x.sock"),
        ("HC_SESSION", "default"),
        ("XDG_STATE_HOME", "/x"),
    ] {
        for shell in [true, false] {
            let mac = Mac::new();
            mac.herdr_core("opt/herdr-core", "0.1.23");
            if shell {
                mac.shell_env(&format!("export {name}={value}"));
            } else {
                mac.answer(&format!("env-{name}"), &format!("{value}\n"));
            }
            let plan = mac.stops(&["other_core"]);
            assert!(plan.found[0].text.contains(name), "{plan:?}");
        }
    }
    // The default state folder spelled out is the default core, and so is an empty variable.
    let mac = Mac::new();
    let state = mac.home(".local/state");
    mac.shell_env(&format!(
        "export XDG_STATE_HOME='{}' HC_SOCKET=",
        state.display()
    ));
    assert_eq!(mac.plan().plan, Kind::SetUp);

    // config.toml, in the default folder and where either environment moves it.
    let config = "h/.config/herdr-core/config.toml";
    for (at, shell, service) in [
        (config, None, None),
        ("c/herdr-core/config.toml", Some("c"), None),
        ("c/herdr-core/config.toml", None, Some("c")),
    ] {
        let mac = Mac::new();
        let path = mac.scratch.path().join(at);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let dir = |name: &str| mac.scratch.path().join(name).display().to_string();
        if let Some(name) = shell {
            mac.shell_env(&format!("export XDG_CONFIG_HOME='{}'", dir(name)));
        }
        if let Some(name) = service {
            mac.answer("env-XDG_CONFIG_HOME", &format!("{}\n", dir(name)));
        }
        fs::write(&path, "notes = true\n").unwrap();
        assert_eq!(mac.plan().plan, Kind::SetUp);
        fs::write(&path, "socket = \"/x.sock\"\n").unwrap();
        let plan = mac.stops(&["other_core"]);
        assert_eq!(plan.found.len(), 1, "{plan:?}");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        mac.stops(&["other_core"]);
    }
}

/// What the shell or launchd names outside a test's folder is refused before it is used. What is
/// "outside" here is another test's folder.
#[test]
fn a_test_build_stays_in_its_folder() {
    let refused = |mac: &Mac| {
        let plan = catch_unwind(AssertUnwindSafe(|| setup::plan(&mac.places)));
        let why = plan.unwrap_err().downcast::<String>().unwrap();
        assert!(why.starts_with("outside the scratch folder"), "{why}");
    };
    let (mac, other) = (Mac::new(), Mac::new());
    let core = other.herdr_core("opt/herdr-core", "0.1.23");
    let ran = other.scratch.path().join("ran");
    fs::write(&core, format!("#!/bin/sh\n: >'{}'\n", ran.display())).unwrap();
    let path = core.parent().unwrap().display().to_string();
    mac.shell_env(&format!("export PATH='{path}'"));
    refused(&mac);
    mac.shell_env("");
    mac.answer("env-PATH", &format!("{path}\n"));
    refused(&mac);
    // A link in its own folder leads outside too.
    mac.answer("env-PATH", "/nowhere\n");
    link(&core, &mac.home(".local/bin/herdr-core"));
    refused(&mac);
    assert!(!ran.exists());

    // And for the `combine` beside a daemon that answers.
    let mac = Mac::new();
    daemon(&mac.home(DATA).join("combined.sock"));
    link(&core, &mac.home(".local/bin/combine"));
    refused(&mac);
    assert!(!ran.exists());

    let (mac, run) = (Mac::new(), other.scratch.path().join("run"));
    let (sender, receiver) = std::sync::mpsc::channel();
    listen(&run.join("herdr-core/default.sock"), move |_| {
        let _ = sender.send(());
    });
    runtime_dirs(&mac, &run, &run);
    refused(&mac);
    // The same for a daemon that daemon.json names.
    let config = format!(
        r#"{{"socket":"{}/herdr-core/default.sock"}}"#,
        run.display()
    );
    let mac = Mac::new();
    mac.write(".config/combine/daemon.json", &config);
    refused(&mac);
    let wait = std::time::Duration::from_millis(200);
    assert!(receiver.recv_timeout(wait).is_err(), "it connected");
}

#[test]
fn a_shell_that_doesnt_answer_stops() {
    // The last one leaves a program that may still write to its answer.
    for profile in [
        "exit 1",
        "unset PATH",
        "exec /bin/echo nothing",
        "/bin/sleep 3 &",
    ] {
        let mac = Mac::new();
        mac.shell_env(profile);
        mac.stops(&["unclear"]);
    }
    let mut mac = Mac::new();
    mac.places.limit = std::time::Duration::from_secs(2);
    mac.shell_env("exec /bin/sleep 30");
    mac.stops(&["unclear"]);
    let mut mac = Mac::new();
    mac.places.shell = Default::default();
    mac.stops(&["unclear"]);
    // launchd's own answer is needed as well.
    let mac = Mac::new();
    fs::remove_file(&mac.places.launchctl).unwrap();
    mac.stops(&["unclear"]);
}
