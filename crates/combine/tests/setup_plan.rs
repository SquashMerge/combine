#![cfg(feature = "test-support")]
//! `combine setup plan` on scratch Macs (`setup_support`): which plan each state gets. Every
//! plan here is checked to have written nothing and asked only questions.

mod setup_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use combine_cli::setup::service::read_job;
use combine_cli::setup::{self, HerdrCore, Kind, Places, Step};
use combine_protocol::{write_message, DaemonMessage, VersionMismatch, PROTOCOL_VERSION};
use setup_support::{daemon, link, listen, Mac, AGENT, ALL, APP_DATA, DATA, HOST, MARKER};

#[test]
fn a_fresh_mac_gets_every_step() {
    let mac = Mac::new();
    let plan = mac.plan();
    assert_eq!(
        (plan.plan, &plan.steps[..]),
        (Kind::SetUp, &ALL[..]),
        "{plan:?}"
    );
    assert_eq!(plan.herdr_core, Some(HerdrCore::Bundled));
    assert!(plan.found.is_empty());

    // The same Mac gives the same plan, and a herdr-core of the user's another one.
    assert_eq!(mac.plan().id, plan.id);
    let core = mac.herdr_core("opt/herdr-core", "0.2.0");
    let with_core = mac.plan();
    assert_eq!(
        with_core.steps,
        [Step::Programs, Step::ServiceFile, Step::Start, Step::Host]
    );
    let version = "0.2.0".to_owned();
    let installed = HerdrCore::Installed {
        path: core,
        version,
    };
    assert_eq!(with_core.herdr_core, Some(installed));
    assert_ne!(with_core.id, plan.id);

    // Our own marker and nothing else: nothing was installed yet.
    mac.marker();
    assert_eq!(mac.plan().plan, Kind::SetUp);
    // Another version's, or something else in its place, is not ours to replace.
    for text in [r#"{"version":"0.0.0","target":"x"}"#, "theirs"] {
        mac.write(MARKER, text);
        let plan = mac.stops(&["setup_marker"]);
        let command = plan.found[0].command.as_deref().unwrap();
        assert!(command.starts_with("rm '"), "{command}");
    }
    fs::remove_file(mac.home(MARKER)).unwrap();
    fs::create_dir(mac.home(MARKER)).unwrap();
    let plan = mac.stops(&["setup_marker"]);
    assert_eq!(plan.found[0].command, None);
}

#[test]
fn works_already() {
    let by_hand = |mac: &Mac| mac.home(DATA).join("combined.sock");
    // By hand, with programs that aren't ours, and a lock that a run left.
    let mac = Mac::new();
    daemon(&by_hand(&mac));
    mac.write(".local/bin/combined", "another");
    fs::create_dir(mac.home(".local/bin/.combine-install.lock")).unwrap();
    let plan = mac.plan();
    assert_eq!(
        (plan.plan, &plan.steps[..]),
        (Kind::Connect, &[Step::Host][..])
    );
    let host = plan.host.unwrap();
    assert_eq!((host.socket, host.id.as_str()), (by_hand(&mac), HOST));
    assert_eq!(plan.combine, None, "no usable combine is there");
    assert!(mac.calls().is_empty(), "{:?}", mac.calls());

    // A daemon.json with a socket, and one with only a data folder.
    for (key, value, socket) in [
        ("socket", "s/x.sock", "s/x.sock"),
        ("data_dir", "d", "d/combined.sock"),
    ] {
        let mac = Mac::new();
        let at = |name: &str| mac.scratch.path().join(name);
        let config = format!(r#"{{"version":1,"{key}":"{}"}}"#, at(value).display());
        mac.write(".config/combine/daemon.json", &config);
        daemon(&at(socket));
        let plan = mac.plan();
        assert_eq!(plan.plan, Kind::Connect, "{plan:?}");
        assert_eq!(plan.host.unwrap().socket, at(socket));
    }

    // Ours, whose app quit right after the start: the installed `combine` is named.
    let mac = Mac::new();
    mac.installed();
    mac.own_job();
    daemon(&by_hand(&mac));
    let plan = mac.plan();
    assert_eq!(
        (plan.plan, &plan.steps[..]),
        (Kind::Connect, &[Step::Host][..])
    );
    assert_eq!(plan.combine, Some(mac.home(".local/bin/combine")));
    assert!(mac.calls().is_empty(), "{:?}", mac.calls());
}

#[test]
fn other_protocol() {
    let mac = Mac::new();
    listen(&mac.home(DATA).join("combined.sock"), |mut stream| {
        let mismatch = VersionMismatch {
            client: PROTOCOL_VERSION,
            daemon: PROTOCOL_VERSION - 1,
        };
        let _ = write_message(&mut stream, &DaemonMessage::Error(mismatch.into()));
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
    });
    let plan = mac.plan();
    assert_eq!(
        (plan.plan, plan.steps.len()),
        (Kind::OtherProtocol, 0),
        "{plan:?}"
    );
    assert!(plan.found[0].text.contains("version mismatch"), "{plan:?}");
}

#[test]
fn a_lock_comes_first() {
    let mac = Mac::new();
    mac.installed();
    let lock = mac.home(".local/bin/.combine-install.lock");
    fs::create_dir(&lock).unwrap();
    let plan = mac.plan();
    assert_eq!((plan.plan, plan.steps.len()), (Kind::Locked, 0));
    let command = format!("rmdir {}", lock.display());
    assert_eq!(plan.found[0].command, Some(command));
}

#[test]
fn a_setup_of_ours_is_finished() {
    // Complete: only the start. A job that was loaded once says `enabled`, a new file `notFound`.
    let mac = Mac::new();
    mac.installed();
    for switch in ["status 1\n", "status 3\n"] {
        mac.answer("switch", switch);
        let plan = mac.plan();
        assert_eq!(
            (plan.plan, &plan.steps[..]),
            (Kind::Finish, &[Step::Start, Step::Host][..]),
            "{plan:?}"
        );
    }
    // What is missing is named, each alone and all together.
    let missing = |mac: &Mac| mac.plan().steps;
    fs::remove_file(mac.home(AGENT)).unwrap();
    assert_eq!(missing(&mac), [Step::ServiceFile, Step::Start, Step::Host]);
    fs::remove_dir_all(mac.home(".local/bin/combine-starters")).unwrap();
    assert_eq!(
        missing(&mac),
        [Step::Programs, Step::ServiceFile, Step::Start, Step::Host]
    );
    fs::remove_file(mac.home(".local/bin/herdr-core")).unwrap();
    let plan = mac.plan();
    assert_eq!((plan.plan, &plan.steps[..]), (Kind::Finish, &ALL[..]));
}

#[test]
fn loaded_but_silent() {
    let mac = Mac::new();
    mac.installed();
    mac.own_job();
    let lines: Vec<String> = (0..30)
        .map(|line| format!("line {line}\u{1b}[31m"))
        .collect();
    mac.write("Library/Logs/combined.log", &lines.join("\n"));
    let plan = mac.plan();
    assert_eq!((plan.plan, plan.steps.len()), (Kind::Silent, 0), "{plan:?}");
    assert_eq!((plan.log.len(), plan.log[0].as_str()), (20, "line 10[31m"));

    // What says more than "wait" isn't swallowed: a switch that is off, a question that failed.
    for (name, text, code) in [
        ("switch", "status 2\n", "switched_off"),
        ("switch", "status 9\n", "unclear"),
        ("disabled", "nothing\n", "unclear"),
        (
            "disabled",
            include_str!("fixtures/launchctl/macos-26-print-disabled-off.txt"),
            "service_disabled",
        ),
    ] {
        let before = fs::read_to_string(mac.scratch.path().join("a").join(name)).unwrap();
        mac.answer(name, text);
        assert!(mac.stops(&["service_loaded", code]).log.is_empty());
        mac.answer(name, &before);
    }
    // launchd can't start what isn't there.
    for gone in [".local/bin/combined", ".local/bin/combine"] {
        let text = fs::read(mac.home(gone)).unwrap();
        fs::remove_file(mac.home(gone)).unwrap();
        let plan = mac.stops(&["service_loaded"]);
        assert_eq!(plan.found.len(), 1, "{plan:?}");
        assert!(plan.found[0].text.contains("not all of Combine's programs"));
        // The page links the guide: a daemon may still be using the service.
        assert_eq!(plan.found[0].command, None);
        fs::write(mac.home(gone), text).unwrap();
        fs::set_permissions(mac.home(gone), fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(mac.plan().plan, Kind::Silent);

    // Not ours: another service file, another program, or no marker. The log isn't shown then.
    let (agent, program) = (mac.home(AGENT), mac.home(".local/bin/combined"));
    let other = mac.scratch.path().join("other");
    for (path, program) in [(&other, &program), (&agent, &other)] {
        mac.job(path, program);
        assert!(mac.stops(&["service_loaded"]).log.is_empty());
    }
    mac.own_job();
    fs::remove_file(mac.home(MARKER)).unwrap();
    mac.stops(&["service_loaded", "combine_is_there"]);
}

#[test]
fn launchctls_descriptions_are_read() {
    for text in [
        include_str!("fixtures/launchctl/macos-15-print-loaded.txt"),
        include_str!("fixtures/launchctl/macos-15-print-failing.txt"),
        include_str!("fixtures/launchctl/macos-26-print-loaded.txt"),
        include_str!("fixtures/launchctl/macos-26-print-failing.txt"),
    ] {
        let home = Path::new("/Users/runner");
        let job = read_job(text).unwrap();
        assert_eq!(job.path, home.join(AGENT));
        assert_eq!(job.program, home.join(".local/bin/combined"));
        // Without one of the two lines, or with one twice, it can't be read.
        assert_eq!(
            read_job(&text.replace("\tprogram = ", "\tprograms = ")),
            None
        );
        assert_eq!(read_job(&format!("{text}\tpath = /other\n")), None);
        // Nor is a process that can't be read none.
        for pid in ["\tpid = \n", "\tpid = 1x\n", "\tpid = 1\n\tpid = 2\n"] {
            assert_eq!(read_job(&format!("{text}{pid}")), None);
        }
        // Without a number only a state that says so is no process.
        let without: String = text
            .lines()
            .filter(|line| !line.starts_with("\tpid = ") && !line.starts_with("\tstate = "))
            .map(|line| format!("{line}\n"))
            .collect();
        for (state, idle) in [
            ("not running", true),
            ("running", false),
            ("waiting", false),
        ] {
            let read = read_job(&format!("{without}\tstate = {state}\n"));
            assert_eq!(read.is_some_and(|job| job.pid.is_none()), idle, "{state}");
        }
        assert_eq!(read_job(&without), None);
    }
    // A description that can't be read is no answer.
    let mac = Mac::new();
    mac.answer("job", "something else\n");
    mac.stops(&["unclear"]);
}

#[test]
fn marker_is_no_pass() {
    // Each of these on a Mac with a complete setup of ours.
    let with = |change: &dyn Fn(&mut Mac), code: &str| {
        let mut mac = Mac::new();
        mac.installed();
        change(&mut mac);
        mac.stops(&[code]);
    };
    for file in [
        ".local/bin/combined",
        ".local/bin/combine",
        ".local/bin/combine-starters/jira/plugin.json",
        ".local/bin/combine-starters/jira/more.json",
        AGENT,
    ] {
        with(&|mac| mac.write(file, "foreign"), "combine_is_there");
    }
    with(
        &|mac| {
            let path = mac.home(".local/bin/combined");
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        },
        "combine_is_there",
    );
    with(
        &|mac| fs::write(mac.scratch.path().join("usr/combine"), "").unwrap(),
        "combine_is_there",
    );
    with(
        &|mac| {
            mac.write(
                MARKER,
                r#"{"version":"0.0.0","target":"aarch64-apple-darwin"}"#,
            )
        },
        "combine_is_there",
    );
    with(&|mac| mac.write(MARKER, "{"), "combine_is_there");
    with(
        &|mac| {
            let other = mac.scratch.path().join("other");
            mac.job(&other, &other);
        },
        "service_loaded",
    );
    with(
        &|mac| mac.write(".config/combine/daemon.json", "{}"),
        "daemon_config",
    );

    // Something accepts at the daemon's socket and says nothing, or isn't a daemon.
    with(
        &|mac| {
            mac.places.limit = Duration::from_secs(2);
            listen(&mac.home(DATA).join("combined.sock"), |stream| {
                std::thread::sleep(Duration::from_secs(30));
                drop(stream);
            });
        },
        "unclear",
    );
    with(
        &|mac| {
            listen(&mac.home(DATA).join("combined.sock"), |mut stream| {
                let _ = std::io::Write::write_all(&mut stream, b"HTTP/1.1 400 Bad Request\r\n\r\n");
            });
        },
        "unclear",
    );
}

#[test]
fn not_a_fresh_mac() {
    // Each thing of Combine alone, wherever it may be, a link to nowhere too.
    let on_path = "path/combine-starters";
    for (at, code) in [
        ("h/.local/bin/combined", "combine_is_there"),
        ("h/.local/bin/combine", "combine_is_there"),
        ("h/.local/bin/combine-starters", "combine_is_there"),
        ("opt/combined", "combine_is_there"),
        ("usr/combine", "combine_is_there"),
        (on_path, "combine_is_there"),
        (
            "h/Library/LaunchAgents/com.squashmerge.combined.plist",
            "combine_is_there",
        ),
        ("h/.config/combine/daemon.json", "daemon_config"),
    ] {
        let mac = Mac::new();
        let nowhere = mac.scratch.path().join("nowhere");
        link(&nowhere, &mac.scratch.path().join(at));
        // A daemon.json that leads nowhere can't be read as one, or counts as missing: it stops.
        let plan = mac.stops(&[code]);
        let named = plan.found.iter().any(|found| found.text.contains(at));
        assert!(named, "{at}: {plan:?}");
    }
    let mac = Mac::new();
    mac.own_job();
    mac.stops(&["service_loaded"]);
}

#[test]
fn a_socket_that_isnt_missing_or_refused_is_no_missing_daemon() {
    let mac = Mac::new();
    let socket = mac.home(DATA).join("combined.sock");
    // A crash's leftover refuses: nothing is there.
    fs::create_dir_all(socket.parent().unwrap()).unwrap();
    fs::set_permissions(socket.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    leave_a_dead_socket(&socket);
    assert_eq!(mac.plan().plan, Kind::SetUp);
    // A file, and then a folder that the daemon would refuse.
    fs::remove_file(&socket).unwrap();
    fs::write(&socket, "").unwrap();
    mac.stops(&["unclear"]);
    fs::remove_file(&socket).unwrap();
    fs::set_permissions(socket.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    mac.stops(&["unclear"]);
    // A path that no socket can have, and a daemon.json that can't be read as one.
    let long = format!(r#"{{"socket":"/{}"}}"#, "x".repeat(120));
    for config in [long.as_str(), "{", r#"{"socket":"relative"}"#] {
        let mac = Mac::new();
        mac.write(".config/combine/daemon.json", config);
        mac.stops(&["unclear", "daemon_config"]);
    }
}

#[test]
fn may_not_start() {
    let mac = Mac::new();
    mac.installed();
    // Switched off, disabled, and every answer that isn't known.
    mac.answer("switch", "status 2\n");
    let plan = mac.stops(&["switched_off"]);
    assert!(plan.found[0].text.contains("Login Items"), "{plan:?}");
    for answer in ["status 0\n", "status 7\n", "", "none\n", "status 1\nmore\n"] {
        mac.answer("switch", answer);
        mac.stops(&["unclear"]);
    }
    // Only a macOS older than the switch may lack it.
    mac.answer("switch", "none\n");
    mac.answer("macos", "12.7.6\n");
    assert_eq!(mac.plan().plan, Kind::Finish);
    for answer in [
        "12.not-a-version\n",
        "12\n",
        "12.7.6 beta\n",
        "12.7\n12.7\n",
        "",
    ] {
        mac.answer("macos", answer);
        mac.stops(&["unclear"]);
    }
    let failed = "#!/bin/sh\necho 12.7.6\nexit 1\n";
    let sw_vers = fs::read_to_string(&mac.places.sw_vers).unwrap();
    combined::testing::write_executable(&mac.places.sw_vers, failed);
    mac.stops(&["unclear"]);
    combined::testing::write_executable(&mac.places.sw_vers, &sw_vers);

    mac.answer("switch", "status 1\n");
    for (list, code) in [
        (
            include_str!("fixtures/launchctl/macos-15-print-disabled-off.txt"),
            "service_disabled",
        ),
        (
            include_str!("fixtures/launchctl/macos-26-print-disabled-off.txt"),
            "service_disabled",
        ),
        (
            "disabled services = {\n\"com.squashmerge.combined\" => true\n}\n",
            "service_disabled",
        ),
        (
            "disabled services = {\n\"com.squashmerge.combined\" => perhaps\n}\n",
            "unclear",
        ),
        (
            "disabled services = {\n\"com.squashmerge.combined\"=> disabled\n}\n",
            "unclear",
        ),
        (
            "disabled services = {\n\"com.apple.other\" => perhaps\n}\n",
            "unclear",
        ),
        ("nothing\n", "unclear"),
    ] {
        mac.answer("disabled", list);
        mac.stops(&[code]);
    }
    for list in [
        include_str!("fixtures/launchctl/macos-15-print-disabled-on.txt"),
        include_str!("fixtures/launchctl/macos-26-print-disabled-on.txt"),
    ] {
        mac.answer("disabled", list);
        assert_eq!(mac.plan().plan, Kind::Finish);
    }

    // A question that fails or doesn't end.
    mac.answer("no-job", "1");
    mac.stops(&["unclear"]);
    mac.answer("no-job", "113");
    let mut slow = Mac::new();
    slow.installed();
    slow.places.limit = Duration::from_secs(2);
    combined::testing::write_executable(&slow.places.osascript, "#!/bin/sh\nexec sleep 30\n");
    slow.stops(&["unclear"]);

    // A finished setup that was switched off later: the switch is named too.
    fs::remove_file(mac.home(MARKER)).unwrap();
    mac.answer("switch", "status 2\n");
    mac.stops(&["combine_is_there", "switched_off"]);
}

#[test]
fn folders() {
    for below in [
        ".local",
        ".local/bin",
        "Library",
        "Library/LaunchAgents",
        "Library/Logs",
        APP_DATA,
    ] {
        let mac = Mac::new();
        let elsewhere = mac.scratch.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        link(&elsewhere, &mac.home(below));
        mac.stops(&["folder"]);
        fs::remove_file(mac.home(below)).unwrap();
        fs::write(mac.home(below), "").unwrap();
        mac.stops(&["folder"]);
        fs::remove_file(mac.home(below)).unwrap();
        fs::create_dir(mac.home(below)).unwrap();
        assert_eq!(mac.plan().plan, Kind::SetUp, "{below}");
        fs::set_permissions(mac.home(below), fs::Permissions::from_mode(0o500)).unwrap();
        mac.stops(&["folder"]);
        fs::set_permissions(mac.home(below), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut mac = Mac::new();
    mac.places.uid += 1;
    mac.stops(&["folder"]);
}

#[test]
fn wrong_machine() {
    let mut mac = Mac::new();
    mac.answer("arm64", "1\n");
    assert_eq!(mac.plan().plan, Kind::SetUp);
    mac.places.target = "x86_64-apple-darwin".into();
    mac.stops(&["wrong_architecture"]);
    for intel in ["", "0\n"] {
        mac.answer("arm64", intel);
        assert_eq!(mac.plan().plan, Kind::SetUp);
    }
    // Anything else is no answer: another text, and a question that failed.
    mac.answer("arm64", "maybe\n");
    mac.stops(&["unclear"]);
    fs::remove_file(mac.scratch.path().join("a/arm64")).unwrap();
    mac.stops(&["unclear"]);
    mac.places.target = "x86_64-linux".into();
    mac.stops(&["not_a_mac"]);
}

#[test]
fn a_damaged_archive_stops() {
    let mac = Mac::new();
    fs::remove_file(mac.places.release.join("combined")).unwrap();
    mac.stops(&["archive"]);
}

#[test]
fn the_answer_is_one_line_of_json() {
    let mac = Mac::new();
    let mut out = Vec::new();
    assert_eq!(
        setup::run_plan(Ok(mac.places.clone()), setup::Task::SetUp, &mut out),
        0
    );
    assert_eq!(out.iter().filter(|byte| **byte == b'\n').count(), 1);
    let line: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        (&line["type"], &line["plan"]),
        (&"plan".into(), &"set_up".into()),
        "{line}"
    );
    assert_eq!(line["steps"][1], "herdr_core");
    assert_eq!(line["herdr_core"], "bundled");
    assert_eq!(line["id"].as_str().unwrap().len(), 64);
}

/// Only the check itself runs here, with stand-ins for what is real.
#[test]
fn a_test_build_follows_links_to_what_is_real() {
    let mac = Mac::new();
    let real = mac.scratch.path().join("real");
    fs::create_dir_all(real.join("inside")).unwrap();
    assert_eq!(mac.places.real_place(Some(&real)), None);
    let alias = mac.scratch.path().join("alias");
    link(&real, &alias);
    let refused = |change: &dyn Fn(&mut Places), path: &Path| {
        let mut places = mac.places.clone();
        change(&mut places);
        assert_eq!(places.real_place(Some(&real)).as_deref(), Some(path));
    };
    refused(&|places| places.home = alias.clone(), &alias);
    refused(
        &|places| places.home = alias.join("inside"),
        &alias.join("inside"),
    );
    refused(&|places| places.env[0].1 = alias.clone().into(), &alias);
    let shell = mac.scratch.path().join("shell");
    link(Path::new("/bin/sh"), &shell);
    refused(&|places| places.shell = shell.clone(), &shell);
    refused(
        &|places| places.shell = "/bin/zsh".into(),
        Path::new("/bin/zsh"),
    );
    refused(&|places| places.launchctl = shell.clone(), &shell);
}

/// The built command has a test build's features here, so it must not look at this Mac.
#[test]
fn a_test_build_refuses_this_mac() {
    assert!(Places::of_this_mac(|_| Ok(1), |_| Ok("/x".into())).is_err());
    let mac = Mac::new();
    let output = Command::new(env!("CARGO_BIN_EXE_combine"))
        .args(["setup", "plan"])
        .env_clear()
        .env("HOME", &mac.places.home)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let line = String::from_utf8(output.stdout).unwrap();
    assert!(
        line.contains("a test build doesn't look at this Mac"),
        "{line}"
    );
}

/// Leaves a socket's file behind, as a daemon that died does. A process that another test forks
/// holds a copy of the listener until its exec, so this waits until nothing answers there.
/// Each try stays in the listener's queue, which refuses too once it holds 128: 10 seconds of
/// tries 100 ms apart can't fill it.
fn leave_a_dead_socket(socket: &Path) {
    drop(UnixListener::bind(socket).unwrap());
    let end = Instant::now() + Duration::from_secs(10);
    while UnixStream::connect(socket).is_ok() {
        assert!(Instant::now() < end, "something still listens there");
        std::thread::sleep(Duration::from_millis(100));
    }
}
