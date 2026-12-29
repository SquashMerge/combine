//! A Mac for `combine setup` that is only a scratch directory: a home folder, an unpacked
//! archive, and scripts in place of launchctl, osascript, the login shell and herdr-core. A
//! `test-support` build refuses this account's home folder and the system's programs.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use combine_cli::setup::{self, service, Kind, Places, Plan, Step};
use combine_protocol::{daemon_handshake, HostId};
use combined::testing::{write_executable, ShortTempDir};

pub const HOST: &str = "3f2b8c1e-7a54-4d0b-9c3f-0123456789ab";
pub const TARGET: &str = "aarch64-apple-darwin";
pub const PLIST: &str = include_str!("../../../combined/launchd/com.squashmerge.combined.plist");
pub const DATA: &str = "Library/Application Support/com.squashmerge.combined";
pub const APP_DATA: &str = "Library/Application Support/com.squashmerge.combine";
pub const MARKER: &str =
    "Library/Application Support/com.squashmerge.combine/setup-unfinished.json";
pub const AGENT: &str = "Library/LaunchAgents/com.squashmerge.combined.plist";
/// All steps of a setup with nothing there.
pub const ALL: [Step; 5] = [
    Step::Programs,
    Step::HerdrCore,
    Step::ServiceFile,
    Step::Start,
    Step::Host,
];

pub struct Mac {
    pub scratch: ShortTempDir,
    pub places: Places,
}

impl Mac {
    /// A Mac with nothing of Combine and no herdr-core.
    pub fn new() -> Mac {
        let scratch = ShortTempDir::new();
        let at = |name: &str| scratch.path().join(name);
        for dir in ["h", "r", "t", "a", "opt", "usr"] {
            fs::create_dir(at(dir)).unwrap();
        }
        let release = at("r");
        let version = format!(
            "combine 0.0.1 (protocol {})",
            combine_protocol::PROTOCOL_VERSION
        );
        write_executable(
            &release.join("combine"),
            &format!("#!/bin/sh\necho '{version}'\n"),
        );
        write_executable(&release.join("combined"), "#!/bin/sh\nexit 1\n");
        for file in ["combine.src", "combined.src"] {
            fs::remove_file(release.join(file)).unwrap();
        }
        for provider in ["github", "jira", "linear"] {
            let dir = release.join("combine-starters").join(provider);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("plugin.json"),
                format!("{{\"of\":\"{provider}\"}}"),
            )
            .unwrap();
        }
        fs::write(release.join("com.squashmerge.combined.plist"), PLIST).unwrap();

        // Every stand-in answers from a file in `a`, and notes what it was asked.
        let (answers, calls) = (at("a"), at("calls"));
        let (a, calls) = (answers.display(), calls.display());
        let tool = |name: &str, body: &str| {
            let head = format!("#!/bin/sh\necho \"{name} $*\" >>'{calls}'\ncd '{a}' || exit 9\n");
            write_executable(&at("t").join(name), &format!("{head}{body}\n"));
            at("t").join(name)
        };
        let launchctl = tool(
            "launchctl",
            "case $1 in
getenv) if [ -f \"env-$2\" ]; then cat \"env-$2\"; fi ;;
print) if [ -f job ]; then cat job; else exit \"$(cat no-job)\"; fi ;;
print-disabled) cat disabled ;;
*) exit 9 ;;
esac",
        );
        let osascript = tool("osascript", "cat switch");
        let sw_vers = tool("sw_vers", "cat macos");
        let sysctl = tool("sysctl", "cat arm64 2>/dev/null");
        // `-l -c <command>`, after what a profile may print.
        let shell = tool(
            "zsh",
            ". ./shell\necho Welcome\n[ \"$1\" = -l ] && eval \"$3\"",
        );
        let bin = at("path");
        fs::create_dir(&bin).unwrap();
        let mac = Mac {
            places: Places {
                release,
                version: "0.0.1".into(),
                target: TARGET.into(),
                home: at("h"),
                uid: fs::metadata(at("h")).unwrap().uid(),
                shared_bins: vec![at("opt"), at("usr")],
                shell,
                launchctl,
                osascript,
                sw_vers,
                sysctl,
                env: vec![
                    ("HOME".into(), at("h").into()),
                    ("PATH".into(), "/usr/bin:/bin".into()),
                ],
                limit: Duration::from_secs(20),
            },
            scratch,
        };
        mac.answer("no-job", "113");
        mac.answer("disabled", "\n\tdisabled services = {\n\t}\n");
        mac.answer("switch", "status 3\n");
        mac.answer("macos", "26.7.3\n");
        // Not the system's folders: a real program of this machine may be there.
        mac.answer("env-PATH", &format!("{}\n", bin.display()));
        mac.shell_env("");
        mac
    }

    pub fn answer(&self, name: &str, text: &str) {
        fs::write(self.scratch.path().join("a").join(name), text).unwrap();
    }

    /// The login shell's profile: `export NAME=value` lines after its `PATH`.
    pub fn shell_env(&self, more: &str) {
        let path = self.scratch.path().join("path");
        self.answer(
            "shell",
            &format!("export PATH='{}'\n{more}\n", path.display()),
        );
    }

    pub fn home(&self, below: &str) -> PathBuf {
        self.places.home.join(below)
    }

    pub fn write(&self, below: &str, text: &str) {
        let path = self.home(below);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A herdr-core at `path` of the scratch directory that says it is `version`, and notes
    /// anything else it is asked.
    pub fn herdr_core(&self, path: &str, version: &str) -> PathBuf {
        let path = self.scratch.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let calls = self.scratch.path().join("calls");
        let text = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'hc {version}'; exit; fi\necho \"core $*\" >>'{}'\n",
            calls.display()
        );
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    pub fn marker(&self) {
        self.write(
            MARKER,
            &format!(r#"{{"version":"0.0.1","target":"{TARGET}"}}"#),
        );
    }

    /// The service file the setup writes.
    pub fn service_text(&self) -> String {
        service::service_file(PLIST, &self.places.home)
    }

    /// Everything a run puts in place, with its marker.
    pub fn installed(&self) {
        self.marker();
        let bin = self.home(".local/bin");
        fs::create_dir_all(&bin).unwrap();
        let copied = std::process::Command::new("/bin/cp")
            .arg("-R")
            .args(
                ["combine", "combined", "combine-starters"]
                    .map(|name| self.places.release.join(name)),
            )
            .arg(&bin)
            .status()
            .unwrap();
        assert!(copied.success());
        self.write(AGENT, &self.service_text());
        self.herdr_core("h/.local/bin/herdr-core", "0.1.23");
    }

    /// `launchctl print` of a job loaded from `path` that runs `program`.
    pub fn job(&self, path: &Path, program: &Path) {
        let real = include_str!("../fixtures/launchctl/macos-26-print-failing.txt");
        let text = real
            .replace(
                "/Users/runner/Library/LaunchAgents/com.squashmerge.combined.plist",
                path.to_str().unwrap(),
            )
            .replace(
                "/Users/runner/.local/bin/combined",
                program.to_str().unwrap(),
            );
        self.answer("job", &text);
    }

    pub fn own_job(&self) {
        self.job(&self.home(AGENT), &self.home(".local/bin/combined"));
    }

    /// The plan. It wrote nothing below the home folder and only asked.
    pub fn plan(&self) -> Plan {
        let before = tree(&self.places.home);
        let plan = setup::plan(&self.places);
        assert_eq!(tree(&self.places.home), before, "it wrote something");
        for call in self.calls() {
            let asks =
                ["getenv", "print", "print-disabled"].map(|verb| format!("launchctl {verb} "));
            let harmless = ["osascript ", "zsh -l -c ", "sw_vers ", "sysctl "];
            let mut allowed = asks.iter().map(String::as_str).chain(harmless);
            // A question of several lines leaves its other lines in the notes.
            let first = call.starts_with("launchctl") || call.starts_with("core");
            assert!(
                !first || allowed.any(|call_of| call.starts_with(call_of)),
                "{call}"
            );
        }
        plan
    }

    pub fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.scratch.path().join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    /// The plan stops, runs nothing, and names every one of `codes`.
    #[track_caller]
    pub fn stops(&self, codes: &[&str]) -> Plan {
        let plan = self.plan();
        assert_eq!(plan.plan, Kind::Stop, "{plan:?}");
        assert!(plan.steps.is_empty(), "{plan:?}");
        for code in codes {
            assert!(
                plan.found.iter().any(|found| found.code == *code),
                "{code}: {plan:?}"
            );
        }
        plan
    }
}

/// Every path below `dir` with its mode, change time and content.
fn tree(dir: &Path) -> BTreeMap<PathBuf, (u32, i64, i64, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(path) = open.pop() {
        let meta = fs::symlink_metadata(&path).unwrap();
        let bytes = if meta.is_file() {
            fs::read(&path).unwrap_or_default()
        } else {
            Vec::new()
        };
        if meta.is_dir() {
            // A folder a test closed can't be listed.
            let entries = fs::read_dir(&path).into_iter().flatten();
            open.extend(entries.map(|entry| entry.unwrap().path()));
        }
        found.insert(path, (meta.mode(), meta.ctime(), meta.ctime_nsec(), bytes));
    }
    found
}

/// Listens at `socket` and answers one connection with `answer`, in a private folder.
pub fn listen(socket: &Path, answer: impl FnOnce(std::os::unix::net::UnixStream) + Send + 'static) {
    let dir = socket.parent().unwrap();
    fs::create_dir_all(dir).unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            answer(stream);
        }
    });
}

/// A daemon that answers one `hello`.
pub fn daemon(socket: &Path) {
    listen(socket, |mut stream| {
        let mut reader = stream.try_clone().unwrap();
        let _ = daemon_handshake(&mut reader, &mut stream, &HostId(HOST.into()));
    });
}

pub fn link(to: &Path, at: &Path) {
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    symlink(to, at).unwrap();
}
