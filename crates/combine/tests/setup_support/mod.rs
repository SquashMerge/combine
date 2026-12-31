//! A Mac for `combine setup` that is only a scratch directory: a home folder, an unpacked
//! archive, and scripts in place of launchctl, osascript, the login shell and herdr-core. A
//! `test-support` build refuses this account's home folder and the system's programs.
#![allow(dead_code)]

pub mod old;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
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
        write_executable(
            &release.join("combined"),
            &format!(
                "#!/bin/sh\ncase $1 in\ncheck-config) if [ -f '{0}' ]; then cat '{0}'; exit 2; fi ;;\n*) echo '{1}' ;;\nesac\n",
                at("a/refused-config").display(),
                version.replace("combine", "combined")
            ),
        );
        for provider in ["github", "jira", "linear"] {
            let dir = release.join("combine-starters").join(provider);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("plugin.json"),
                format!("{{\"of\":\"{provider}\"}}"),
            )
            .unwrap();
            fs::write(dir.join("sources.json"), "{}").unwrap();
        }
        fs::write(release.join("com.squashmerge.combined.plist"), PLIST).unwrap();

        // Every stand-in answers from a file in `a`, and notes what it was asked.
        let (answers, calls) = (at("a"), at("calls"));
        let (a, calls) = (answers.display(), calls.display());
        let tool = |name: &str, body: &str| {
            let head = format!("#!/bin/sh\necho \"{name} $*\" >>'{calls}'\ncd '{a}' || exit 9\n");
            write_executable(&at("t").join(name), &format!("{head}{body}\n"));
        };
        tool(
            "launchctl",
            "case $1 in
getenv) if [ -f \"env-$2\" ]; then cat \"env-$2\"; fi ;;
print)
  # The run asks twice once its service file is there: in the last look, and right after it.
  if [ -f last-print ] && [ -f ../h/Library/LaunchAgents/com.squashmerge.combined.plist ]; then
    if [ -f asked ]; then (. ./last-print); fi
    : >asked
  fi
  if [ -f job ]; then cat job; else exit \"$(cat no-job)\"; fi ;;
print-disabled) [ ! -f last-switch ] || . ./last-switch; cat disabled ;;
bootstrap)
  if [ -f refuses ]; then cat refuses >&2; exit 5; fi
  cat job-to-be >job
  echo \"$3\" >bootstrapped ;;
kill|kickstart|bootout) [ ! -f \"on-$1\" ] || . \"./on-$1\" ;;
*) exit 9 ;;
esac",
        );
        tool("osascript", "cat switch");
        tool("sw_vers", "cat macos");
        // `-x -ww -o pid=,args=`, padded as the real one's. `runs` has the daemons,
        // and `others` whole lines.
        tool(
            "ps",
            "combined=$HOME/.local/bin/combined
echo '    1 /sbin/launchd'
echo \"   40 $combined connect\"
echo \"   41 $combined serve\"
echo \"   42 $combined serve\"
if [ -f runs ]; then for pid in $(cat runs); do echo \"  $pid $combined serve\"; done; fi
if [ -f others ]; then cat others; fi",
        );
        tool(
            "sysctl",
            "[ ! -f when-asked ] || . ./when-asked; cat arm64 2>/dev/null",
        );
        // `-l -c <command>`, after what a profile may print.
        tool(
            "zsh",
            ". ./shell\necho Welcome\n[ \"$1\" = -l ] && eval \"$3\"",
        );
        let bin = at("path");
        fs::create_dir(&bin).unwrap();
        let mac = Mac {
            places: places(scratch.path(), release),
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

    /// Makes the archive whole, for a run: the release's own `install-cli`, with a scratch
    /// Homebrew and codesign, and a herdr-core that is a script.
    pub fn whole(mut self) -> Mac {
        let at = |name: &str| self.scratch.path().join(name);
        let release = unpacked(self.scratch.path());
        fs::create_dir(at("unpacked")).unwrap();
        fs::rename(&self.places.release, &release).unwrap();
        for (name, text) in [
            // Only where there is no real osascript for the rename.
            (
                "rename",
                "[ ! -e \"$6\" ] && [ ! -L \"$6\" ] && mv \"$5\" \"$6\" && echo 0",
            ),
            ("uname", "echo Darwin"),
            ("id", "echo 501"),
            ("codesign", "exit 0"),
        ] {
            write_executable(&at("t").join(name), &format!("#!/bin/sh\n{text}\n"));
        }
        let mut script = include_str!("../../../../tools/release/install-cli").to_owned();
        for (real, ours) in [
            ("/opt/homebrew/bin", at("opt")),
            ("/usr/local/bin", at("usr")),
            ("/home/linuxbrew/.linuxbrew/bin", at("brew")),
            ("/usr/bin/codesign", at("t/codesign")),
        ]
        .into_iter()
        .chain((!cfg!(target_os = "macos")).then(|| ("/usr/bin/osascript", at("t/rename"))))
        {
            assert!(script.contains(real), "{real}");
            script = script.replace(real, ours.to_str().unwrap());
        }
        fs::write(release.join("install-cli"), script).unwrap();
        let pin = include_str!("../../../../tools/release/herdr-core.pin");
        fs::write(release.join("herdr-core.pin"), pin).unwrap();
        let core = release.join("herdr-core");
        let inside = core.join("Herdr Core.app/Contents/MacOS");
        fs::create_dir_all(&inside).unwrap();
        let calls = at("calls");
        let program = format!(
            r#"#!/bin/sh
case $1 in
--version) echo "hc 0.1.23" ;;
--hc-install-bundle)
  echo "bundle" >>'{}'
  share=$HOME/.local/share/herdr-core
  mkdir -p "$share/active"
  cp -R "${{2%/Contents/MacOS/herdr-core}}" "$share/active/"
  ln -s "$share/active/Herdr Core.app/Contents/MacOS/herdr-core" "$3"
  mkdir -p "$HOME/.local/state/herdr-core" ;;
*) echo "core $*" >>'{}' ;;
esac
"#,
            calls.display(),
            calls.display()
        );
        for path in [core.join("herdr-core"), inside.join("herdr-core")] {
            write_executable(&path, &program);
        }
        for name in ["LICENSE", "THIRD-PARTY-NOTICES"] {
            fs::write(core.join(name), "text\n").unwrap();
        }
        self.places = whole_places(self.scratch.path());
        let job = include_str!("../fixtures/launchctl/macos-26-print-loaded.txt")
            .replace("/Users/runner", self.places.home.to_str().unwrap());
        self.answer("job-to-be", &job);
        self
    }

    /// Has the archive's `install-cli` run `change` in the home folder, once it put everything in
    /// place.
    pub fn after_the_install(&self, change: &str) {
        let script = self.places.release.join("install-cli");
        let text = fs::read_to_string(&script).unwrap();
        let change = format!("(cd \"$HOME\" && {{ {change}\n}})\n");
        // It ends after one of these: with the archive's herdr-core, or with the installed one.
        let mut text = text;
        for before in [
            "  installed=1\n",
            "if [ -z \"$found\" ]; then\n  echo \"install-cli: can't read",
        ] {
            assert_eq!(text.matches(before).count(), 1, "{before}");
            text = text.replace(before, &format!("{change}{before}"));
        }
        fs::write(script, text).unwrap();
    }

    /// Runs the plan with this ID. The lines it printed, and its exit code.
    pub fn run_id(&self, id: &str, delete: bool) -> (u8, Vec<serde_json::Value>) {
        let mut out = Vec::new();
        let code = setup::run::run(Ok(self.places.clone()), id, delete, &mut out);
        (code, lines(&out))
    }

    /// Plans and runs that plan, with a daemon that listens once launchd has the service.
    pub fn run(&self) -> (u8, Vec<serde_json::Value>) {
        let plan = setup::plan(&self.places);
        let _daemon = self.daemon_after_bootstrap();
        self.run_id(&plan.id, false)
    }

    /// Ends waiting when it is dropped.
    pub fn daemon_after_bootstrap(&self) -> Waiting {
        let started = self.scratch.path().join("a/bootstrapped");
        let socket = self.home(DATA).join("combined.sock");
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            while !started.exists() {
                if stopped.recv_timeout(Duration::from_millis(10)) != Err(RecvTimeoutError::Timeout)
                {
                    return;
                }
            }
            daemon(&socket);
        });
        Waiting(Some(stop), Some(thread))
    }

    /// Waits for an `install-cli` that outlived its run, and removes the staging it left.
    pub fn after_a_kill(&self) {
        let script = self.places.release.join("install-cli");
        let gone = || {
            let mut pgrep = std::process::Command::new("/usr/bin/pgrep");
            let found = pgrep.arg("-f").arg(&script).output().unwrap();
            found.status.code() == Some(1)
        };
        assert!(combined::testing::wait_until(Duration::from_secs(60), gone));
        for entry in fs::read_dir(self.home(".local/bin")).into_iter().flatten() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if name.starts_with(".combine-install.") && name != ".combine-install.lock" {
                fs::remove_dir_all(path).unwrap();
            }
        }
    }

    /// How often launchd was told to load the service.
    pub fn bootstraps(&self) -> usize {
        let calls = self.calls();
        calls
            .iter()
            .filter(|call| call.starts_with("launchctl bootstrap "))
            .count()
    }

    /// Nothing of a run is left but what it put in place.
    #[track_caller]
    pub fn tidy(&self) {
        for (dir, own) in [
            (".local/bin", ".combine"),
            ("Library/LaunchAgents", ".combine"),
            (APP_DATA, ".combine"),
        ] {
            let entries = fs::read_dir(self.home(dir)).into_iter().flatten();
            for entry in entries {
                let name = entry.unwrap().file_name().into_string().unwrap();
                assert!(!name.starts_with(own), "{dir}/{name} is left");
            }
        }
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
        write_executable(&path, &text);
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
        let earlier = self.calls().len();
        let plan = setup::plan(&self.places);
        assert_eq!(tree(&self.places.home), before, "it wrote something");
        for call in self.calls().split_off(earlier) {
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

/// The places of a Mac whose scratch directory is `root`, with the archive at `release`.
fn places(root: &Path, release: PathBuf) -> Places {
    let at = |name: &str| root.join(name);
    Places {
        release,
        version: "0.0.1".into(),
        target: TARGET.into(),
        home: at("h"),
        uid: fs::metadata(at("h")).unwrap().uid(),
        shared_bins: vec![at("opt"), at("usr")],
        shell: at("t/zsh"),
        launchctl: at("t/launchctl"),
        osascript: at("t/osascript"),
        sw_vers: at("t/sw_vers"),
        sysctl: at("t/sysctl"),
        ps: at("t/ps"),
        peer_pid: serves,
        program_of: runs,
        magic: vec![*b"#!/b"],
        starters: Vec::new(),
        env: vec![
            ("HOME".into(), at("h").into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ],
        limit: Duration::from_secs(20),
        install_limit: Duration::from_secs(60),
        start_limit: Duration::from_secs(20),
        answer_limit: Duration::from_secs(30),
        stop_limit: Duration::from_secs(20),
        idle_limit: Duration::from_millis(500),
    }
}

/// The process at the other end of a connection: the one that `a/serves` names, since every daemon
/// here is a thread of the test. The scratch folder is above the socket.
fn serves(stream: &UnixStream) -> io::Result<u32> {
    let address = stream.peer_addr()?;
    let mut above = address.as_pathname().expect("a path").ancestors();
    let pid = above.find_map(|dir| fs::read_to_string(dir.join("a/serves")).ok());
    let pid = pid.and_then(|pid| pid.trim().parse().ok());
    pid.ok_or_else(|| io::Error::other("nobody knows"))
}

/// The file of a process. Of the stand-in's nobody can say it, but for one that runs something else
/// and one that is gone.
fn runs(pid: u32) -> io::Result<PathBuf> {
    match pid {
        41 => Ok("/bin/sh".into()),
        42 => Err(io::Error::from_raw_os_error(libc::ESRCH)),
        _ => Err(io::Error::other("nobody knows")),
    }
}

fn unpacked(root: &Path) -> PathBuf {
    root.join(format!("unpacked/combined-0.0.1-{TARGET}"))
}

/// The places of a Mac that is [`Mac::whole`], for another process too.
pub fn whole_places(root: &Path) -> Places {
    let mut places = places(root, unpacked(root));
    places.env[1].1 = format!("{}:/usr/bin:/bin", root.join("t").display()).into();
    places
}

pub struct Waiting(
    Option<mpsc::Sender<()>>,
    Option<std::thread::JoinHandle<()>>,
);

impl Drop for Waiting {
    fn drop(&mut self) {
        drop(self.0.take());
        let _ = self.1.take().unwrap().join();
    }
}

pub fn lines(out: &[u8]) -> Vec<serde_json::Value> {
    let lines = out
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty());
    lines
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

/// Every path below `dir` with its mode, change time and content.
pub fn tree(dir: &Path) -> BTreeMap<PathBuf, (u32, i64, i64, Vec<u8>)> {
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
