//! `combine setup run`: does what a plan said, once the user agreed to it.
//!
//! It holds `install-cli`'s lock from the second look to its end, and replaces nothing of what is
//! there: programs are added by `install-cli`, and the marker and the service file by a hard link.
//! (herdr-core's own installer can't promise that for a herdr-core installed in the same moment:
//! SPEC.md, "herdr-core on a host".) Each step that ended stays, and the marker says that a setup
//! began, so a later plan can finish it. Nobody has to read the output: the app may be gone.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::ask::{answer, begin, run_script, Ended};
use super::daemon::{self, Daemon};
use super::files::{compare, file_id, is_there, last_lines, State as There};
use super::{
    core, look, marker, remove, say, service, update, Finding, HerdrCore, Host, Kind, Marker,
    Places, Plan, Step, Task, AGENTS, APP_DATA, LOCK, LOG, LOG_LINES, MARKER,
};

/// How `install-cli` begins the line that says that Combine's own files are in place.
const PROGRAMS_ARE_IN: &str = "Installed combine, combined and starter plugins in ";
pub(super) const PAUSE: Duration = Duration::from_millis(300);
/// What the app writes to a removal that waits.
pub const GO: &[u8; 3] = b"go\n";

/// How far a step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Running,
    Done,
}

#[derive(Serialize)]
struct Progress {
    step: Step,
    state: State,
}

#[derive(Serialize)]
struct Output {
    step: Step,
    line: String,
}

/// The end of a run that worked. Adding the host is the app's.
#[derive(Serialize)]
struct Ready {
    host: Host,
    combine: PathBuf,
    /// What the user should know, such as a service that is switched off for the next login.
    found: Vec<Finding>,
}

/// The end of a removal that worked, with what it left on purpose.
#[derive(Serialize)]
struct Removed {
    found: Vec<Finding>,
}

enum Done {
    Ready(Ready),
    Removed(Removed),
}

/// The end of a run that didn't. What was done stays.
#[derive(Debug, Serialize)]
struct Failed {
    /// None when it didn't get to the first step.
    step: Option<Step>,
    /// The step ran into its time limit, and what it started may still go on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    still_runs: bool,
    found: Vec<Finding>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    log: Vec<String>,
}

impl Failed {
    fn new(step: Step, text: impl Into<String>) -> Failed {
        Failed::with(step, vec![Finding::new("failed", text)])
    }

    fn with(step: Step, found: Vec<Finding>) -> Failed {
        Failed {
            step: Some(step),
            still_runs: false,
            found,
            log: Vec::new(),
        }
    }

    /// Nothing of the plan was tried.
    fn before_the_steps(text: String) -> Failed {
        Failed {
            step: None,
            still_runs: false,
            found: vec![Finding::new("failed", text)],
            log: Vec::new(),
        }
    }
}

/// `install-cli`'s lock. It is released when the run ends, unless something of it still runs.
struct Lock {
    path: PathBuf,
    /// It is a folder, and another one may be put in its place.
    id: (u64, u64),
    keep: bool,
}

impl Lock {
    /// `None` when somebody holds it.
    fn take(mac: &Places) -> io::Result<Option<Lock>> {
        // As `install-cli` creates it. The plan checked that it can.
        make_dir(&mac.bin(), 0o700)?;
        let path = mac.bin().join(LOCK);
        match fs::create_dir(&path) {
            Ok(()) => Ok(Some(Lock {
                id: file_id(&path)?,
                path,
                keep: false,
            })),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether it is still where it was taken. A lock that is there instead is somebody else's.
    fn is_held(&self) -> bool {
        file_id(&self.path).is_ok_and(|id| id == self.id)
    }

    /// Releases it if it is still there, and otherwise says so.
    fn release(&mut self) -> Option<Finding> {
        if std::mem::replace(&mut self.keep, true) {
            return None;
        }
        if self.is_held() {
            let _ = fs::remove_dir(&self.path);
            return None;
        }
        let text = format!(
            "This run's lock isn't at {} any more, and what is there now was left alone. If the \
             folder was moved, remove {LOCK} in it before it is used again",
            self.path.display()
        );
        Some(Finding::new("lock", text))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.release();
    }
}

pub(super) fn make_dir(path: &Path, mode: u32) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(mode).create(path)
}

/// Writes a whole file at `path`, which must not be there.
fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options.write(true).create_new(true).mode(mode).open(path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

/// Writes a whole file in `dir` under a name nobody has. It doesn't end in `.plist`: launchd reads
/// those at a login. What a killed run left has another process's number, or stays all the same.
pub(super) fn write_fresh(dir: &Path, bytes: &[u8], mode: u32) -> io::Result<PathBuf> {
    let mut number = 0;
    loop {
        let path = dir.join(format!(
            ".combine-setup.{}-{number}.tmp",
            std::process::id()
        ));
        match write_new(&path, bytes, mode) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists && number < 100 => number += 1,
            written => return written.map(|()| path),
        }
    }
}

/// Puts a new file in place, whole and only if nothing is there: a hard link replaces nothing.
fn publish(dir: &Path, path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let unfinished = write_fresh(dir, bytes, mode)?;
    let linked = fs::hard_link(&unfinished, path);
    let removed = fs::remove_file(&unfinished);
    linked?;
    removed?;
    sync_dir(dir)
}

pub(super) fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Notes that a setup of this version began. A marker that says so already stays, and anything
/// else in its place is an error.
fn write_marker(mac: &Places) -> io::Result<()> {
    let dir = mac.home.join(APP_DATA);
    make_dir(&dir, 0o700)?;
    if marker(mac) == There::Same {
        return Ok(());
    }
    let text = serde_json::to_vec(&Marker::of(mac))?;
    publish(&dir, &dir.join(MARKER), &text, 0o600)
}

/// Puts the service file in place, whole and only if none is there.
fn write_service_file(mac: &Places) -> io::Result<()> {
    let dir = mac.home.join(AGENTS);
    make_dir(&dir, 0o755)?;
    let text = mac.service_text()?;
    publish(&dir, &mac.service_file(), text.as_bytes(), 0o644)
}

/// The run's own state: where it is, and who listens.
struct Run<'a> {
    mac: &'a Places,
    out: &'a mut dyn Write,
    lock: Lock,
}

impl Run<'_> {
    fn tell(&mut self, kind: &str, value: impl Serialize) {
        // The app may be gone, and the run goes on.
        let _ = say(self.out, kind, value);
    }

    fn step(&mut self, step: Step, state: State) {
        self.tell("step", Progress { step, state });
    }

    /// Runs `install-cli` for the steps `steps` says it has.
    fn install(&mut self, plan: &Plan, on_path: &[PathBuf]) -> Result<(), Failed> {
        let has = |step| plan.steps.contains(&step);
        let (programs, core) = (has(Step::Programs), has(Step::HerdrCore));
        let mut step = if programs {
            Step::Programs
        } else if core {
            Step::HerdrCore
        } else {
            return Ok(());
        };
        self.step(step, State::Running);
        let choice = match &plan.herdr_core {
            Some(HerdrCore::Installed { path, .. }) => path.clone().into_os_string(),
            _ => "bundled".into(),
        };
        let args: [OsString; 3] = ["--lock-held".into(), "--setup".into(), choice];
        let (mut env, system): (Vec<_>, Vec<_>) =
            (self.mac.env.iter().cloned()).partition(|(name, _)| name != "PATH");
        let system = system.into_iter().map(|(_, value)| value).next();
        let system = system.unwrap_or_default();
        let folders = std::env::split_paths(&system).chain(on_path.iter().cloned());
        let folders = folders.filter(|dir| dir.is_absolute());
        let path = std::env::join_paths(folders)
            .map_err(|_| Failed::new(step, "the login shell's PATH can't be used"))?;
        env.push(("PATH".into(), path));
        let script = self.mac.release.join("install-cli");
        let (home, limit) = (&self.mac.home, self.mac.install_limit);
        let mut last = VecDeque::new();
        let ended = run_script(&script, &args, &env, home, limit, &mut |line| {
            let programs_are_in = line.starts_with(PROGRAMS_ARE_IN);
            if last.len() == LOG_LINES {
                last.pop_front();
            }
            last.push_back(line.clone());
            self.tell("output", Output { step, line });
            if programs_are_in && step == Step::Programs && core {
                self.step(Step::Programs, State::Done);
                step = Step::HerdrCore;
                self.step(step, State::Running);
            }
        });
        let problem = match ended {
            Ok(Ended::With(Some(0))) => {
                self.step(step, State::Done);
                return Ok(());
            }
            Ok(Ended::With(_)) => "The installation stopped with an error".to_owned(),
            Ok(Ended::AtLimit) => {
                let seconds = limit.as_secs();
                format!("The installation took longer than {seconds} s and was ended")
            }
            Ok(Ended::StillRuns) => {
                self.lock.keep = true;
                format!(
                    "The installation didn't end within {} s, and something of it may still run",
                    limit.as_secs()
                )
            }
            Err(why) => why,
        };
        Err(Failed {
            log: last.into(),
            still_runs: self.lock.keep,
            ..Failed::new(step, problem)
        })
    }

    /// Everything is looked at again right before the start: only a finished setup of ours whose
    /// service isn't loaded and may start passes.
    fn may_start(&self, plan: &Plan) -> Result<(), Failed> {
        let stop = |found| Err(Failed::with(Step::Start, found));
        let (now, _) = look(self.mac, true);
        if now.plan == Kind::Connect {
            let text = "A Combine daemon answers by now, so none was started";
            return stop(vec![Finding::new("daemon_appeared", text)]);
        }
        if now.plan != Kind::Finish || now.steps != [Step::Start, Step::Host] {
            // What was found is the reason; a service that is switched off is seen only now.
            let text = "This Mac changed meanwhile, so nothing was started";
            let changed = vec![Finding::new("changed", text)];
            return stop(if now.found.is_empty() {
                changed
            } else {
                now.found
            });
        }
        let wanted = match &plan.herdr_core {
            Some(installed @ HerdrCore::Installed { .. }) => installed.clone(),
            _ => HerdrCore::Installed {
                path: self.mac.bin().join("herdr-core"),
                version: core::bundled_version().to_owned(),
            },
        };
        if now.herdr_core.as_ref() != Some(&wanted) {
            let text = "Another herdr-core, or another version of it, would be used than the one \
                        of the plan, so nothing was started";
            return stop(vec![Finding::new("changed", text)]);
        }
        // The look took a moment, for the login shell above all. These are the quick ones, the
        // slowest first.
        if daemon::look(self.mac) != Daemon::Gone {
            let text = "A Combine daemon appeared, so nothing was started";
            return stop(vec![Finding::new("daemon_appeared", text)]);
        }
        if !matches!(service::job(self.mac), Ok(None)) {
            let text = "The service of a Combine daemon appeared, so nothing was started";
            return stop(vec![Finding::new("changed", text)]);
        }
        let file = self.mac.service_file();
        let unclear = |why| Finding::new("unclear", why);
        let mut found = Vec::new();
        match service::switch(self.mac, &file) {
            Ok(switch) if switch.may_start() => {}
            Ok(_) => found.push(Finding::switched_off()),
            Err(why) => found.push(unclear(why)),
        }
        match service::is_disabled(self.mac) {
            Ok(false) => {}
            Ok(true) => found.push(Finding::disabled(self.mac)),
            Err(why) => found.push(unclear(why)),
        }
        // Last the files, which take no other program: what changes after this isn't seen.
        let config = self.mac.home.join(".config/combine/daemon.json");
        if is_there(&config) {
            let text = format!("{} appeared, so nothing was started", config.display());
            found.push(Finding::new("changed", text));
        }
        if marker(self.mac) != There::Same {
            let text = "The note of this setup changed, so nothing was started";
            found.push(Finding::new("changed", text));
        }
        let text = self.mac.service_text();
        if !text.is_ok_and(|text| compare(&file, text.as_bytes(), false) == There::Same) {
            let text = format!("{} changed, so nothing was started", file.display());
            found.push(Finding::new("changed", text));
        }
        if !found.is_empty() {
            return stop(found);
        }
        Ok(())
    }

    fn start(&mut self) -> Result<Ready, Failed> {
        let mac = self.mac;
        let file = mac.service_file();
        let domain = format!("gui/{}", mac.uid);
        let failed = |text: String| Failed::new(Step::Start, text);
        // Its own words are on the error output.
        let launchctl = mac.launchctl.to_string_lossy();
        let args = [
            "-c",
            "exec \"$0\" \"$@\" 2>&1",
            &launchctl,
            "bootstrap",
            &domain,
            &file.to_string_lossy(),
        ];
        let sh = Path::new("/bin/sh");
        let child = begin(sh, None, &args, &mac.env, &mac.home).map_err(failed)?;
        let answer = answer(sh, child, mac.start_limit).map_err(|_| Failed {
            still_runs: true,
            ..failed("launchctl didn't finish the start in time".to_owned())
        })?;
        if answer.code != Some(0) {
            let said = answer.out.lines().next().unwrap_or_default();
            return Err(failed(format!("launchd didn't take the service: {said}")));
        }
        let deadline = Instant::now() + mac.answer_limit;
        let (socket, host_id) = loop {
            let why = match daemon::look(mac) {
                Daemon::Answers { socket, host_id } => break (socket, host_id),
                Daemon::OtherProtocol { text, .. } => return Err(failed(text)),
                Daemon::Gone => "nothing is at its socket".to_owned(),
                Daemon::Unclear(why) => why,
            };
            if Instant::now() >= deadline {
                let seconds = mac.answer_limit.as_secs();
                return Err(Failed {
                    still_runs: true,
                    log: last_lines(&mac.home.join(LOG), LOG_LINES),
                    ..failed(format!(
                        "The daemon was started, but didn't answer within {seconds} s: {why}. \
                         launchd tries again by itself"
                    ))
                });
            }
            std::thread::sleep(PAUSE);
        };
        let mut found = Vec::new();
        if !service::switch(mac, &file).is_ok_and(service::Switch::may_start) {
            found.push(Finding::new(
                "may_not_come_back",
                "Combine runs now, but its background service (combined) may be switched off in \
                 System Settings, General, Login Items & Extensions, so it may not start at your \
                 next login",
            ));
        }
        Ok(Ready {
            host: Host {
                socket,
                id: host_id.0,
            },
            combine: mac.bin().join("combine"),
            found,
        })
    }

    /// Has the service start again, and waits for the new daemon. `combined` writes what it still
    /// has to when it is told to end, and launchd starts it again by itself.
    fn restart(&mut self, plan: &Plan) -> Result<Ready, Failed> {
        let mac = self.mac;
        let failed = |text: String| Failed::new(Step::Restart, text);
        let changed = "The background service changed; look again".to_owned();
        let target = format!("gui/{}/{}", mac.uid, service::LABEL);
        // From here on every start is one of the new program.
        let old = match service::job(mac).map_err(failed)? {
            Some(job) if job.is_stock(mac) => job.pid,
            Some(_) => return Err(failed(changed)),
            None => return Err(Failed::with(Step::Restart, vec![update::not_loaded(mac)])),
        };
        if old.is_some() {
            // Whether it worked shows below: it may have ended by itself.
            let _ = service::launchctl(mac, &["kill", "SIGTERM", &target]);
        }
        let told = Instant::now();
        let (mut ended, mut idle) = (None, None);
        // How the one `kickstart` went.
        let mut asked: Option<Result<(), String>> = None;
        let (mut why, mut came) = ("it wasn't started".to_owned(), false);
        let host = loop {
            let job = service::job(mac);
            let unread = job.as_ref().err().cloned();
            match job {
                Ok(None) => {
                    return Err(Failed::with(Step::Restart, vec![update::not_loaded(mac)]));
                }
                Ok(Some(job)) if !job.is_stock(mac) => return Err(failed(changed)),
                Ok(Some(job)) if job.pid.is_none() => {
                    ended.get_or_insert_with(Instant::now);
                    let since = idle.get_or_insert_with(Instant::now);
                    // The loaded job may be one that launchd doesn't start again by itself. This
                    // does nothing to one that runs.
                    if asked.is_none() && since.elapsed() >= mac.idle_limit {
                        let answer = service::launchctl(mac, &["kickstart", &target]);
                        asked = Some(match answer {
                            Ok(answer) if answer.code == Some(0) => Ok(()),
                            Ok(_) => Err("launchctl refused to start it".to_owned()),
                            Err(why) => Err(why),
                        });
                    }
                }
                Ok(Some(job)) if job.pid != old => {
                    ended.get_or_insert_with(Instant::now);
                    (idle, came) = (None, true);
                    match self.is_new_daemon(plan, job.pid) {
                        Ok(host) => break host,
                        Err(text) => why = text,
                    }
                }
                // The old one still ends, or launchctl gave no answer that can be read.
                _ => idle = None,
            }
            let stuck = ended.is_none() && told.elapsed() >= mac.stop_limit;
            let silent = ended.is_some_and(|ended: Instant| ended.elapsed() >= mac.answer_limit);
            if stuck || silent {
                let text = if let Some(why) = unread {
                    format!(
                        "The new programs are in place, but it isn't known whether the new daemon \
                         runs: {why}. Look again, or restart this Mac"
                    )
                } else if stuck {
                    format!(
                        "The new programs are in place, but the old daemon didn't end within {} s. \
                         Look again, or restart this Mac",
                        mac.stop_limit.as_secs()
                    )
                } else {
                    let then = match asked {
                        // `KeepAlive` is in the service's file, so it hasn't been idle for long.
                        None if idle.is_some() => ". launchd tries again by itself".to_owned(),
                        None => String::new(),
                        Some(Err(why)) => format!(". launchd was asked to start it: {why}"),
                        Some(Ok(())) if idle.is_some() => {
                            let then = if came {
                                "it ended again"
                            } else {
                                "it doesn't run"
                            };
                            format!(". launchd was asked to start it, and {then}")
                        }
                        Some(Ok(())) => String::new(),
                    };
                    format!(
                        "The new programs are in place, but the new daemon didn't answer within \
                         {} s: {why}{then}",
                        mac.answer_limit.as_secs()
                    )
                };
                return Err(Failed {
                    still_runs: true,
                    log: last_lines(&mac.home.join(LOG), LOG_LINES),
                    ..failed(text)
                });
            }
            std::thread::sleep(PAUSE);
        };
        Ok(Ready {
            host,
            combine: mac.bin().join("combine"),
            found: Vec::new(),
        })
    }

    /// Whether the daemon that answers is the process `pid`, of the archive's version and the same
    /// host as before. The error is what it is instead.
    fn is_new_daemon(&self, plan: &Plan, pid: Option<u32>) -> Result<Host, String> {
        let mac = self.mac;
        let (daemon, more) = daemon::look_closer(mac);
        let (socket, id) = match daemon {
            Daemon::Answers { socket, host_id } => (socket, host_id.0),
            Daemon::OtherProtocol { text, .. } => return Err(text),
            Daemon::Gone => return Err("nothing is at its socket".to_owned()),
            Daemon::Unclear(why) => return Err(why),
        };
        let more = more.expect("it answers");
        if Some(more.pid?) != pid {
            return Err("another program answers at its socket".to_owned());
        }
        if plan.host.as_ref().is_some_and(|host| host.id != id) {
            return Err("it has another host ID than before".to_owned());
        }
        match more.version {
            Some(version) if version == mac.version => Ok(Host { socket, id }),
            Some(version) => Err(format!("it is version {version}")),
            None => Err("it doesn't say its version".to_owned()),
        }
    }

    /// The steps of an update.
    fn update_steps(&mut self, plan: &Plan) -> Result<Ready, Failed> {
        let mac = self.mac;
        update::write_note(mac).map_err(|error| {
            Failed::before_the_steps(format!("The update can't be noted: {error}"))
        })?;
        if let Some(files) = plan
            .files
            .as_ref()
            .filter(|_| plan.steps.contains(&Step::Replace))
        {
            self.step(Step::Replace, State::Running);
            update::replace(mac, files).map_err(|why| Failed::new(Step::Replace, why))?;
            self.step(Step::Replace, State::Done);
        }
        self.step(Step::Restart, State::Running);
        let mut ready = self.restart(plan)?;
        if let Err(error) = update::remove_note(mac) {
            let text = format!("The note that the update began can't be removed: {error}");
            ready.found.push(Finding::new("update_note", text));
        }
        self.step(Step::Restart, State::Done);
        Ok(ready)
    }

    /// The steps of a removal. The app takes this Mac out of its hosts first, but only once nothing
    /// else can change what is here: so this waits for its word, and without it nothing was done.
    fn removal_steps(&mut self, plan: &Plan, input: &mut dyn Read) -> Result<Removed, Failed> {
        #[derive(Serialize)]
        struct Nothing {}

        let mac = self.mac;
        let removal = plan.removal.as_ref().expect("a removal's plan has it");
        self.tell("waits", Nothing {});
        let mut word = [0; GO.len()];
        if input.read_exact(&mut word).is_err() || word != *GO {
            let text = "The app didn't say to go on, so nothing was removed";
            return Err(Failed::before_the_steps(text.to_owned()));
        }
        // That may have taken long, and only the lock was held.
        let now = remove::look(mac, true);
        if now.id != plan.id {
            let text =
                "This Mac isn't as in the plan any more, or can't be looked at just now, so \
                        nothing was deleted. Look again";
            let mut failed = Failed::before_the_steps(text.to_owned());
            failed.found.extend(now.found);
            return Err(failed);
        }
        if !self.lock.is_held() {
            let text = "Something took this run's lock away, so nothing was deleted. Look again";
            return Err(Failed::before_the_steps(text.to_owned()));
        }
        let stop = |step, is_planned| {
            remove::stop_service(mac, is_planned).map_err(|(why, still_runs)| Failed {
                still_runs,
                ..Failed::new(step, why)
            })
        };
        let step = Step::RemoveService;
        if plan.steps.contains(&step) {
            self.step(step, State::Running);
            stop(step, true)?;
            remove::delete_service_file(mac).map_err(|why| Failed::new(step, why))?;
            self.step(step, State::Done);
        }
        let step = Step::RemovePrograms;
        if plan.steps.contains(&step) {
            self.step(step, State::Running);
            // Also after the service's step: one may have been started since.
            stop(step, false)?;
            remove::delete_programs(mac, removal).map_err(|why| Failed::new(step, why))?;
            self.step(step, State::Done);
        }
        Ok(Removed {
            found: remove::left(mac),
        })
    }

    /// The steps of `plan`, in order.
    fn steps(&mut self, plan: &Plan, on_path: &[PathBuf]) -> Result<Ready, Failed> {
        let mac = self.mac;
        write_marker(mac).map_err(|error| {
            Failed::before_the_steps(format!("The setup can't be noted: {error}"))
        })?;
        self.install(plan, on_path)?;
        let step = Step::ServiceFile;
        if plan.steps.contains(&step) {
            self.step(step, State::Running);
            write_service_file(mac).map_err(|error| {
                let at = mac.service_file();
                Failed::new(step, format!("{} can't be written: {error}", at.display()))
            })?;
            self.step(step, State::Done);
        }
        self.step(Step::Start, State::Running);
        // launchd doesn't make the log's folder.
        let log = mac.home.join(LOG);
        make_dir(log.parent().unwrap_or(&log), 0o700)
            .map_err(|error| Failed::new(Step::Start, format!("no folder for the log: {error}")))?;
        self.may_start(plan)?;
        let ready = self.start()?;
        self.step(Step::Start, State::Done);
        Ok(ready)
    }
}

/// Deletes the unpacked archive, if it is one: the folder has its name, and lies in a folder of
/// the app's own, which goes too if nothing else is in it.
fn delete_archive(mac: &Places) {
    let name = format!("combined-{}-{}", mac.version, mac.target);
    if mac.release.file_name() == Some(name.as_ref()) {
        let _ = fs::remove_dir_all(&mac.release);
        if let Some(parent) = mac.release.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

/// `combine setup run`: does the plan with the ID `id`. When this Mac now gets another plan, that
/// one is the only answer, with exit code 0, and nothing was done. Otherwise the last line is
/// `ready` with exit code 0, or `failed` with 1. `delete` hands the unpacked archive over: it is
/// deleted at the end of a run that began.
pub fn run(mac: Result<Places, String>, id: &str, delete: bool, out: &mut dyn Write) -> u8 {
    run_as(mac, Task::SetUp, id, delete, &mut io::empty(), out)
}

/// `combine setup run --update`: the same for the plan of an update.
pub fn run_update(mac: Result<Places, String>, id: &str, delete: bool, out: &mut dyn Write) -> u8 {
    run_as(mac, Task::Update, id, delete, &mut io::empty(), out)
}

/// `combine setup run --remove`: the same for the plan of a removal. When it holds the lock and the
/// plan is still the same, it says `waits`, and goes on only when it reads [`GO`] from `input`. Its
/// last line is `removed` instead of `ready`.
pub fn run_remove(
    mac: Result<Places, String>,
    id: &str,
    delete: bool,
    input: &mut dyn Read,
    out: &mut dyn Write,
) -> u8 {
    run_as(mac, Task::Remove, id, delete, input, out)
}

fn run_as(
    mac: Result<Places, String>,
    task: Task,
    id: &str,
    delete: bool,
    input: &mut dyn Read,
    out: &mut dyn Write,
) -> u8 {
    let mac = match mac {
        Ok(mac) => mac,
        Err(text) => {
            let _ = say(out, "error", Finding::new("unclear", text));
            return 1;
        }
    };
    #[cfg(feature = "test-support")]
    mac.refuse_this_mac();
    let another = |plan: Plan, out: &mut dyn Write| {
        let _ = say(out, "plan", plan);
        0
    };
    let look = |holding| match task {
        Task::SetUp => look(&mac, holding),
        Task::Update => (update::look(&mac, holding), Vec::new()),
        Task::Remove => (remove::look(&mac, holding), Vec::new()),
    };
    let (plan, _) = look(false);
    let does = [
        Kind::SetUp,
        Kind::Finish,
        Kind::Update,
        Kind::FinishUpdate,
        Kind::Remove,
    ];
    if plan.id != id || !does.contains(&plan.plan) {
        return another(plan, out);
    }
    let mut lock = match Lock::take(&mac) {
        Ok(Some(lock)) => lock,
        Ok(None) => return another(Plan::locked(&mac).identified(), out),
        Err(error) => {
            let text = format!("The installation can't be locked: {error}");
            let _ = say(out, "failed", Failed::before_the_steps(text));
            return 1;
        }
    };
    let (mut plan, on_path) = look(true);
    if plan.id != id {
        plan.found.extend(lock.release());
        return another(plan, out);
    }
    let mut run = Run {
        mac: &mac,
        out,
        lock,
    };
    let mut ended = match task {
        Task::SetUp => run.steps(&plan, &on_path).map(Done::Ready),
        Task::Update => run.update_steps(&plan).map(Done::Ready),
        Task::Remove => run.removal_steps(&plan, input).map(Done::Removed),
    };
    // Not under a program that may still read it.
    if delete && !run.lock.keep {
        delete_archive(&mac);
    }
    let code = u8::from(ended.is_err());
    // Before the last line: whoever reads it may look again at once.
    let Run { out, mut lock, .. } = run;
    let found = match &mut ended {
        Ok(Done::Ready(ready)) => &mut ready.found,
        Ok(Done::Removed(removed)) => &mut removed.found,
        Err(failed) => &mut failed.found,
    };
    found.extend(lock.release());
    let _ = match ended {
        Ok(Done::Ready(ready)) => say(out, "ready", ready),
        Ok(Done::Removed(removed)) => say(out, "removed", removed),
        Err(failed) => say(out, "failed", failed),
    };
    code
}
