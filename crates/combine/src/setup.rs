//! `combine setup`: `plan` says what setting up this Mac would do, and does nothing; `run` does
//! it (#562).
//!
//! The app runs both from the daemon archive it carries, unpacked. A check without a clear answer
//! counts as "no": the plan then stops and says what was found. Every place and program comes
//! from [`Places`], so tests use a scratch home and stand-ins.

pub mod ask;
pub mod core;
pub mod daemon;
pub mod files;
pub mod remove;
pub mod run;
pub mod service;
pub mod update;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use combine_protocol::PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use self::core::Core;
use self::daemon::Daemon;
use self::files::{compare, compare_tree, distinct, folder_problem, is_there, State, STARTERS};

/// The app's data folder, below the home folder.
const APP_DATA: &str = "Library/Application Support/com.squashmerge.combine";
/// The file that says a setup of ours began. The app deletes it once it is connected.
const MARKER: &str = "setup-unfinished.json";
/// `install-cli`'s lock, in `~/.local/bin`.
const LOCK: &str = ".combine-install.lock";
const AGENTS: &str = "Library/LaunchAgents";
const LOG: &str = "Library/Logs/combined.log";
const LOG_LINES: usize = 20;
const PROGRAMS: [&str; 2] = ["combined", "combine"];
const LIMIT: Duration = Duration::from_secs(5);

/// Where a setup looks, and the programs it asks.
#[derive(Debug, Clone)]
pub struct Places {
    /// The unpacked daemon archive.
    pub release: PathBuf,
    pub version: String,
    /// The target the archive is for, such as `aarch64-apple-darwin`.
    pub target: String,
    pub home: PathBuf,
    pub uid: u32,
    /// Folders for programs of all users, where the daemon looks for a herdr-core too.
    pub shared_bins: Vec<PathBuf>,
    pub shell: PathBuf,
    pub launchctl: PathBuf,
    pub osascript: PathBuf,
    pub sw_vers: PathBuf,
    pub sysctl: PathBuf,
    pub ps: PathBuf,
    pub peer_pid: daemon::PeerPid,
    pub program_of: remove::ProgramOf,
    /// How a program of Combine's begins, so that no script is taken for one.
    pub magic: Vec<[u8; 4]>,
    /// The starter trees of the releases, by [`update::tree_hash`].
    pub starters: Vec<String>,
    /// The whole environment of every program asked.
    pub env: Vec<(OsString, OsString)>,
    /// The longest a program may take to answer.
    pub limit: Duration,
    /// The longest `install-cli` may take, a start by launchd, and the daemon until it answers.
    pub install_limit: Duration,
    pub start_limit: Duration,
    pub answer_limit: Duration,
    /// The longest an old daemon may take to end, and how long launchd may leave a job without a
    /// process before it is asked to start it.
    pub stop_limit: Duration,
    pub idle_limit: Duration,
}

impl Places {
    /// This Mac's. A `test-support` build has none: it plans only for what a test gives it.
    pub fn of_this_mac(
        peer_pid: daemon::PeerPid,
        program_of: remove::ProgramOf,
    ) -> Result<Places, String> {
        if cfg!(feature = "test-support") {
            return Err("a test build doesn't look at this Mac".to_owned());
        }
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = var("HOME")
            .map(|home| Path::new(&home).components().collect::<PathBuf>())
            .filter(|home| home.is_absolute())
            .ok_or("HOME must be an absolute path")?;
        let exe =
            std::env::current_exe().map_err(|error| format!("which program is it: {error}"))?;
        let release = exe.parent().ok_or("the program is in no folder")?;
        let mut env: Vec<_> = ["HOME", "USER", "LOGNAME", "SHELL", "LANG", "TMPDIR"]
            .into_iter()
            .filter_map(|name| Some((name.into(), var(name)?)))
            .collect();
        env.push(("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()));
        let id = ask::ask(Path::new("/usr/bin/id"), None, &["-u"], &env, &home, LIMIT)?;
        Ok(Places {
            release: release.to_path_buf(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            target: format!(
                "{}-{}",
                std::env::consts::ARCH,
                if cfg!(target_os = "macos") {
                    "apple-darwin"
                } else {
                    std::env::consts::OS
                }
            ),
            uid: id
                .out
                .trim()
                .parse()
                .map_err(|_| "id didn't say who you are")?,
            home,
            shared_bins: ["/opt/homebrew/bin", "/usr/local/bin"]
                .map(PathBuf::from)
                .into(),
            shell: var("SHELL").map(PathBuf::from).unwrap_or_default(),
            launchctl: "/bin/launchctl".into(),
            osascript: "/usr/bin/osascript".into(),
            sw_vers: "/usr/bin/sw_vers".into(),
            sysctl: "/usr/sbin/sysctl".into(),
            ps: "/bin/ps".into(),
            peer_pid,
            program_of,
            magic: update::MACH_O.into(),
            starters: update::STARTERS_OF_RELEASES.map(str::to_owned).into(),
            env,
            limit: LIMIT,
            install_limit: Duration::from_secs(300),
            start_limit: Duration::from_secs(30),
            // The daemon's own limit for starting herdr-core is 60 s.
            answer_limit: Duration::from_secs(75),
            stop_limit: Duration::from_secs(30),
            idle_limit: Duration::from_secs(5),
        })
    }

    fn bin(&self) -> PathBuf {
        self.home.join(".local/bin")
    }

    fn service_file(&self) -> PathBuf {
        self.home
            .join(AGENTS)
            .join(format!("{}.plist", service::LABEL))
    }

    /// What the service file must say.
    fn service_text(&self) -> io::Result<String> {
        let template = self.release.join(format!("{}.plist", service::LABEL));
        let template = std::fs::read_to_string(template)?;
        Ok(service::service_file(&template, &self.home))
    }

    /// Panics when a test would look at the real Mac.
    #[cfg(feature = "test-support")]
    pub(crate) fn refuse_this_mac(&self) {
        let real = std::env::var_os("HOME").map(PathBuf::from);
        if let Some(path) = self.real_place(real.as_deref()) {
            panic!("a test would look at the real Mac: {}", path.display());
        }
    }

    /// Panics when a test would use something outside its scratch folder, the home folder's parent.
    /// It is asked right before a herdr-core or a `combine` is run and a socket is connected to.
    #[cfg(feature = "test-support")]
    fn refuse_outside(&self, path: &Path) {
        // What isn't there is as real as the nearest folder that is.
        let resolved = |path: &Path| {
            let mut above = path.ancestors();
            above.find_map(|dir| dir.canonicalize().ok())
        };
        let scratch = self.home.parent().and_then(resolved);
        let inside = resolved(path)
            .zip(scratch)
            .is_some_and(|(path, scratch)| path.starts_with(scratch));
        assert!(inside, "outside the scratch folder: {}", path.display());
    }

    /// The first place that isn't a test's own, links followed. `real` is the user's home folder.
    #[cfg(feature = "test-support")]
    pub fn real_place(&self, real: Option<&Path>) -> Option<PathBuf> {
        let resolved = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let real = real.map(resolved);
        let env_home = self.env.iter().find(|(name, _)| name == "HOME");
        let env_home = env_home.map(|(_, value)| PathBuf::from(value));
        let homes = [Some(self.home.clone()), env_home];
        let homes = homes.into_iter().flatten().filter(|home| {
            let home = resolved(home);
            real.as_ref().is_some_and(|real| home.starts_with(real))
        });
        let programs = [
            &self.shell,
            &self.launchctl,
            &self.osascript,
            &self.sysctl,
            &self.sw_vers,
            &self.ps,
        ];
        let system = programs.into_iter().chain(&self.shared_bins);
        let system = system.filter(|path| {
            let path = resolved(path);
            let mut dirs = ["/bin", "/usr", "/sbin", "/System", "/opt"].iter();
            dirs.any(|dir| path.starts_with(dir))
        });
        homes.chain(system.cloned()).next()
    }
}

/// What a plan is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    SetUp,
    Update,
    Remove,
}

/// Which plan it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A daemon works already: only the host is added.
    Connect,
    /// A daemon answers in another protocol.
    OtherProtocol,
    /// `install-cli`'s lock is there.
    Locked,
    /// A setup of ours began and can be finished.
    Finish,
    /// Our service is loaded, but its daemon doesn't answer: launchd tries again by itself.
    Silent,
    /// Nothing of Combine is there.
    SetUp,
    /// Anything else: nothing is done.
    Stop,
    /// Only of an update: the installed Combine is older than this one.
    Update,
    /// An update began and can be finished.
    FinishUpdate,
    /// The installed Combine is this version.
    UpToDate,
    /// The installed Combine is newer than this one, which never goes back.
    Newer,
    /// Only of a removal: what is there is Combine's, and can go.
    Remove,
    /// Nothing of Combine is there to remove.
    NotInstalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// `install-cli` puts Combine's programs in place.
    Programs,
    /// `install-cli` installs the archive's herdr-core.
    HerdrCore,
    ServiceFile,
    Start,
    /// The app adds this Mac to its hosts, or takes it out before a removal.
    Host,
    /// The installed programs and starters make way for the archive's.
    Replace,
    /// The service starts again, with the new program.
    Restart,
    /// The service is stopped, and its file deleted.
    RemoveService,
    /// The programs, the starters and our own notes are deleted.
    RemovePrograms,
}

/// Something that was found and stops the plan, or explains it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// What the app's page goes by; the text is for the user.
    pub code: &'static str,
    pub text: String,
    /// A command that helps, for the user to run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl Finding {
    pub fn new(code: &'static str, text: impl Into<String>) -> Finding {
        Finding {
            code,
            text: text.into(),
            command: None,
        }
    }

    pub fn with(self, command: Option<String>) -> Finding {
        Finding { command, ..self }
    }

    fn disabled(mac: &Places) -> Finding {
        let command = format!("launchctl enable gui/{}/{}", mac.uid, service::LABEL);
        Finding::new(
            "service_disabled",
            "Combine's background service is disabled in launchctl",
        )
        .with(Some(command))
    }

    fn switched_off() -> Finding {
        Finding::new(
            "switched_off",
            "Combine's background service (combined) is switched off in System Settings, \
             General, Login Items & Extensions. Turn it on there, then look again",
        )
    }
}

/// The daemon a host entry is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Host {
    pub socket: PathBuf,
    pub id: String,
}

/// The herdr-core a run uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HerdrCore {
    Installed { path: PathBuf, version: String },
    Bundled,
}

/// The answer of `combine setup plan`, as one line of JSON with `"type":"plan"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    /// A hash of what decides the steps. `combine setup run` takes it, and looks again.
    pub id: String,
    pub plan: Kind,
    pub version: String,
    pub target: String,
    pub steps: Vec<Step>,
    pub found: Vec<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub herdr_core: Option<HerdrCore>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<Host>,
    /// An installed `combine` of this protocol, for the agents' MCP settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combine: Option<PathBuf>,
    /// The daemon's last log lines.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<String>,
    /// The version an update found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
    /// The files an update found, which it replaces.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<update::Files>,
    /// What a removal found of Combine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal: Option<remove::Removal>,
}

impl Plan {
    fn new(mac: &Places, plan: Kind, steps: Vec<Step>, found: Vec<Finding>) -> Plan {
        Plan {
            id: String::new(),
            plan,
            version: mac.version.clone(),
            target: mac.target.clone(),
            steps,
            found,
            herdr_core: None,
            host: None,
            combine: None,
            log: Vec::new(),
            installed: None,
            files: None,
            removal: None,
        }
    }

    fn stop(mac: &Places, found: Vec<Finding>) -> Plan {
        Plan::new(mac, Kind::Stop, Vec::new(), found)
    }

    fn locked(mac: &Places) -> Plan {
        let text = "A setup of Combine may still be running on this Mac. Wait a few minutes, \
                    then look again. If this stays and nothing is installing Combine any more, \
                    an earlier setup was interrupted: remove the lock it left";
        let command = format!("rmdir {}", core::quoted(&mac.bin().join(LOCK)));
        let found = Finding::new("locked", text).with(Some(command));
        Plan::new(mac, Kind::Locked, Vec::new(), vec![found])
    }

    /// Gives the plan its ID. The log and `combine` are only shown, so they don't count, and a
    /// process that a removal waits for may end at any time.
    fn identified(mut self) -> Plan {
        let facts = Plan {
            id: String::new(),
            combine: None,
            log: Vec::new(),
            removal: self.removal.clone().map(|removal| remove::Removal {
                still_runs: None,
                ..removal
            }),
            ..self.clone()
        };
        let json = serde_json::to_vec(&facts).expect("a plan is plain JSON");
        let hash = Sha256::digest(json);
        self.id = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        self
    }
}

/// What the marker says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Marker {
    version: String,
    target: String,
}

impl Marker {
    fn of(mac: &Places) -> Marker {
        Marker {
            version: mac.version.clone(),
            target: mac.target.clone(),
        }
    }
}

/// Whether a setup of this archive began here (`Same`), or something else is at the marker's place.
fn marker(mac: &Places) -> State {
    let path = mac.home.join(APP_DATA).join(MARKER);
    if !is_there(&path) {
        return State::Missing;
    }
    let is_file = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
    let ours = Marker::of(mac);
    let same = is_file
        && std::fs::read(&path).is_ok_and(|bytes| {
            serde_json::from_slice(&bytes).is_ok_and(|found: Marker| found == ours)
        });
    if same {
        State::Same
    } else {
        State::Other
    }
}

/// Combine's own files on this Mac.
struct Ours {
    /// The two programs and the starters are all there.
    programs: bool,
    service_file: bool,
    /// Everything of Combine's that is there, and whether it is this archive's.
    there: Vec<(PathBuf, bool)>,
}

/// What of Combine is in the folders for all users and in `also`.
fn elsewhere(mac: &Places, also: Vec<PathBuf>) -> Vec<PathBuf> {
    let own = [mac.bin()].into_iter();
    let dirs = distinct(own.chain(mac.shared_bins.clone()).chain(also));
    let names = || PROGRAMS.into_iter().chain([STARTERS]);
    let paths = dirs
        .iter()
        .skip(1)
        .flat_map(|dir| names().map(|name| dir.join(name)));
    paths.filter(|path| is_there(path)).collect()
}

fn ours(mac: &Places, also: Vec<PathBuf>) -> io::Result<Ours> {
    let bin = mac.bin();
    let mut there = Vec::new();
    let mut note = |path: PathBuf, state: State| {
        if state != State::Missing {
            there.push((path, state == State::Same));
        }
        state == State::Same
    };
    let mut programs = true;
    for name in PROGRAMS {
        let release = std::fs::read(mac.release.join(name))?;
        let path = bin.join(name);
        let state = compare(&path, &release, true);
        programs &= note(path, state);
    }
    let starters = bin.join(STARTERS);
    let state = compare_tree(&starters, &mac.release.join(STARTERS))?;
    programs &= note(starters, state);

    let wanted = mac.service_text()?;
    let file = mac.service_file();
    let state = compare(&file, wanted.as_bytes(), false);
    let service_file = note(file, state);

    for path in elsewhere(mac, also) {
        note(path, State::Other);
    }
    Ok(Ours {
        programs,
        service_file,
        there,
    })
}

/// An installed `combine` that speaks this protocol.
fn usable_combine(mac: &Places) -> Option<PathBuf> {
    let protocol = format!("(protocol {PROTOCOL_VERSION})");
    let dirs = [mac.bin()].into_iter().chain(mac.shared_bins.clone());
    dirs.map(|dir| dir.join("combine")).find(|path| {
        let args = ["--version"];
        #[cfg(feature = "test-support")]
        mac.refuse_outside(path);
        ask::ask(path, None, &args, &mac.env, &mac.home, mac.limit).is_ok_and(|answer| {
            answer.code == Some(0)
                && answer.out.starts_with("combine ")
                && answer.out.trim_end().ends_with(&protocol)
        })
    })
}

/// Whether an Intel archive runs on Apple silicon. The error is a question without an answer.
fn wrong_architecture(mac: &Places) -> Result<bool, String> {
    if !mac.target.starts_with("x86_64-") {
        return Ok(false);
    }
    // An Intel Mac doesn't know the name; with `-i` that is no error, and there is no output.
    let args = ["-in", "hw.optional.arm64"];
    let answer = ask::ask(&mac.sysctl, None, &args, &mac.env, &mac.home, mac.limit)?;
    match (answer.code, answer.out.trim()) {
        (Some(0), "1") => Ok(true),
        (Some(0), "" | "0") => Ok(false),
        _ => Err("macOS didn't say which processor this Mac has".to_owned()),
    }
}

/// Looks at this Mac and says what a setup would do. It writes nothing.
pub fn plan(mac: &Places) -> Plan {
    #[cfg(feature = "test-support")]
    mac.refuse_this_mac();
    look(mac, false).0
}

/// The plan, and the folders of the login shell's `PATH`. `holding` says that the caller holds
/// `install-cli`'s lock.
fn look(mac: &Places, holding: bool) -> (Plan, Vec<PathBuf>) {
    let mut on_path = Vec::new();
    let plan = decide(mac, holding, &mut on_path);
    (plan.identified(), on_path)
}

fn decide(mac: &Places, holding: bool, on_path: &mut Vec<PathBuf>) -> Plan {
    if !mac.target.ends_with("-apple-darwin") {
        let text = "Combine sets up only a Mac from the app";
        return Plan::stop(mac, vec![Finding::new("not_a_mac", text)]);
    }
    let daemon = daemon::look(mac);
    if let Daemon::Answers { socket, host_id } = &daemon {
        return Plan {
            host: Some(Host {
                socket: socket.clone(),
                id: host_id.0.clone(),
            }),
            combine: usable_combine(mac),
            ..Plan::new(mac, Kind::Connect, vec![Step::Host], Vec::new())
        };
    }
    let lock = mac.bin().join(LOCK);
    if !holding && is_there(&lock) {
        return Plan::locked(mac);
    }
    if let Daemon::OtherProtocol { text, .. } = &daemon {
        let found = vec![Finding::new("other_protocol", text)];
        return Plan::new(mac, Kind::OtherProtocol, Vec::new(), found);
    }
    match decide_from_files(mac, daemon, on_path) {
        Ok(plan) => plan,
        Err(error) => {
            let text = format!("the unpacked daemon archive isn't whole: {error}");
            Plan::stop(mac, vec![Finding::new("archive", text)])
        }
    }
}

/// The rest of the table, when no daemon answers and nobody holds the lock.
fn decide_from_files(
    mac: &Places,
    daemon: Daemon,
    shell_path: &mut Vec<PathBuf>,
) -> io::Result<Plan> {
    let (core, on_path) = core::choose(mac);
    shell_path.clone_from(&on_path);
    let ours = ours(mac, on_path)?;
    let noted = marker(mac);
    let marker = noted == State::Same;
    let mut found = Vec::new();
    let mut unclear = |why: String| found.push(Finding::new("unclear", why));

    let mut gone = true;
    if let Daemon::Unclear(why) = daemon {
        gone = false;
        unclear(why);
    }
    let job = service::job(mac).unwrap_or_else(|why| {
        unclear(why);
        None
    });
    let disabled = service::is_disabled(mac).unwrap_or_else(|why| {
        unclear(why);
        false
    });
    let file = mac.service_file();
    // Without a file macOS doesn't say whether the service was switched off, so the run asks
    // again once it wrote one.
    let off = is_there(&file)
        && service::switch(mac, &file)
            .map(|switch| !switch.may_start())
            .unwrap_or_else(|why| {
                unclear(why);
                false
            });

    let foreign: Vec<_> = ours
        .there
        .iter()
        .filter(|(_, same)| !(marker && *same))
        .map(|(path, _)| {
            let at = path.display();
            Finding::new(
                "combine_is_there",
                if marker {
                    format!("{at} isn't this version's")
                } else {
                    format!("{at} is there already")
                },
            )
        })
        .collect();
    if let Some(job) = &job {
        let own = marker
            && foreign.is_empty()
            && ours.service_file
            && job.path == file
            && job.program == mac.bin().join("combined");
        // Whatever else was found says more than "wait": a question without an answer too.
        if own && ours.programs && gone && !off && !disabled && found.is_empty() {
            return Ok(Plan {
                log: files::last_lines(&mac.home.join(LOG), LOG_LINES),
                ..Plan::new(mac, Kind::Silent, Vec::new(), Vec::new())
            });
        }
        let label = service::LABEL;
        let from = job.path.display();
        let text = format!("launchd has the service {label} loaded, from {from}");
        let text = if own && !ours.programs {
            format!("{text}, but not all of Combine's programs are there")
        } else {
            text
        };
        found.push(Finding::new("service_loaded", text));
    }
    found.extend(foreign);
    if noted == State::Other {
        let path = mac.home.join(APP_DATA).join(MARKER);
        let at = path.display();
        // `rm` is no advice for a folder, and Combine never makes one there.
        let (text, command) = if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            let text = format!("{at} is a folder, where Combine notes that a setup began");
            (text, None)
        } else {
            let text = format!(
                "{at} is there, but isn't this version's: another version of Combine may have \
                 begun a setup. If none is running, remove the file"
            );
            (text, Some(format!("rm {}", core::quoted(&path))))
        };
        found.push(Finding::new("setup_marker", text).with(command));
    }
    if disabled {
        found.push(Finding::disabled(mac));
    }
    if off {
        found.push(Finding::switched_off());
    }
    let config = crate::socket::default_config_path(Some(&mac.home)).expect("there is a home");
    if is_there(&config) {
        found.push(Finding::new(
            "daemon_config",
            format!(
                "{} is there, but its daemon doesn't answer",
                config.display()
            ),
        ));
    }
    let herdr_core = match core {
        Core::Installed { path, version } => Some(HerdrCore::Installed { path, version }),
        Core::Bundled => Some(HerdrCore::Bundled),
        Core::Stops(why) => {
            found.extend(why);
            None
        }
    };
    let logs = Path::new(LOG).parent().and_then(Path::to_str);
    for below in [".local/bin", AGENTS, logs.unwrap_or(LOG), APP_DATA] {
        if let Some(text) = folder_problem(&mac.home, below, mac.uid) {
            let finding = Finding::new("folder", text);
            if !found.contains(&finding) {
                found.push(finding);
            }
        }
    }
    match wrong_architecture(mac) {
        Ok(false) => {}
        Ok(true) => found.push(Finding::new(
            "wrong_architecture",
            "this is Combine for Intel Macs, and this Mac has Apple silicon: download Combine \
             for Apple silicon",
        )),
        Err(why) => found.push(Finding::new("unclear", why)),
    }
    if !found.is_empty() {
        return Ok(Plan::stop(mac, found));
    }

    let bundled = herdr_core == Some(HerdrCore::Bundled);
    let steps = [
        (Step::Programs, !ours.programs),
        (Step::HerdrCore, bundled),
        (Step::ServiceFile, !ours.service_file),
        (Step::Start, true),
        (Step::Host, true),
    ];
    let steps = steps.into_iter().filter(|(_, needed)| *needed);
    // A marker without any file is a setup that ended before its first change.
    let kind = if ours.there.is_empty() {
        Kind::SetUp
    } else {
        Kind::Finish
    };
    Ok(Plan {
        herdr_core,
        ..Plan::new(mac, kind, steps.map(|(step, _)| step).collect(), Vec::new())
    })
}

/// Prints one line of JSON, the way the app reads it.
fn say(out: &mut dyn Write, kind: &str, value: impl Serialize) -> io::Result<()> {
    #[derive(Serialize)]
    struct Line<'a, T> {
        r#type: &'a str,
        #[serde(flatten)]
        value: T,
    }
    let mut line = serde_json::to_vec(&Line {
        r#type: kind,
        value,
    })?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()
}

/// `combine setup plan` for `mac`. It returns the exit code: 0 whenever there is a plan, also one
/// that stops. With another `task`, `combine setup plan --update` or `--remove`.
pub fn run_plan(mac: Result<Places, String>, task: Task, out: &mut dyn Write) -> u8 {
    let plan = match task {
        Task::SetUp => plan,
        Task::Update => update::plan,
        Task::Remove => remove::plan,
    };
    let said = match mac {
        Ok(mac) => say(out, "plan", plan(&mac)).map(|()| 0),
        Err(text) => say(out, "error", Finding::new("unclear", text)).map(|()| 1),
    };
    said.unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// docs/install.md, Remove Combine from a Mac: it deletes what a setup makes, by its full name,
    /// and the data only of Combine. `tools/setup-mac/app.sh` runs these commands on a real Mac.
    #[test]
    fn the_guide_deletes_exactly_what_a_setup_makes() {
        let guide = include_str!("../../../docs/install.md");
        let (_, part) = guide
            .split_once("\n## Remove Combine from a Mac\n")
            .unwrap();
        let (part, _) = part.split_once("\n## ").unwrap();
        let found: Vec<&str> = part
            .lines()
            .filter(|line| line.starts_with("rm ") || line.starts_with("launchctl "))
            .collect();

        let job = format!("\"gui/$(id -u)/{}\"", service::LABEL);
        let service_file = format!("{AGENTS}/{}.plist", service::LABEL);
        let id = APP_DATA.rsplit_once('/').unwrap().1;
        let in_app = |file: &str| format!("{APP_DATA}/{file}");
        let at = |path: &str| format!("~/{}", path.replace(' ', "\\ "));
        let [combined, combine] = PROGRAMS.map(|name| at(&format!(".local/bin/{name}")));
        let expected = [
            format!("launchctl bootout {job}"),
            format!("launchctl print {job}"),
            format!("rm {}", at(&service_file)),
            format!("rm {combined} {combine}"),
            format!("rm -r {}", at(&format!(".local/bin/{STARTERS}"))),
            format!("rm -f {}", at(&in_app(MARKER))),
            format!("rm -f {}", at(&in_app(update::NOTE))),
            format!("rm -f {}", at(".config/combine/client.json")),
            format!("rm {}", at(&in_app("hosts.json"))),
            format!("rm -r {}", at(crate::socket::DATA_DIR_UNDER_HOME)),
            format!("rm -r {}", at(".config/combine")),
            format!("rm {}", at(LOG)),
            format!("rm -r {}", at(APP_DATA)),
            format!("rm -r {}", at(&format!("Library/Caches/{id}"))),
            format!("rm -r {}", at(&format!("Library/WebKit/{id}"))),
        ];
        assert_eq!(found, expected);
        assert!(part.contains(&format!("`rmdir ~/.local/bin/{LOCK}`")));
    }
}
