//! The setup as the window sees it: one plan at a time, and one run of the plan it showed.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use serde::Deserialize;

use super::archive::{delete_old, unpack, Archive, Unpacked};
use super::helper;
use super::model::{
    During, Finding, Host, Kind, Line, Now, Plan, Progress, SetupState, Step, StepState, Task,
};

/// The helper's note that a setup began, in the app's data folder. It is the app's to remove, once
/// this Mac is connected.
pub const MARKER: &str = "setup-unfinished.json";
/// The lock of `install-cli` and of a run, below the home folder. While it is there, somebody's
/// setup goes on, or was cut short.
const LOCK: &str = ".local/bin/.combine-install.lock";
/// The least time between two states that are published.
const PUBLISH_EVERY: Duration = Duration::from_millis(100);
/// Longer than all the questions of a plan together.
const PLAN_LIMIT: Duration = Duration::from_secs(180);
/// What is kept of the installation's output: its last lines, and so many characters of each.
const OUTPUT_LINES: usize = 20;
const OUTPUT_CHARS: usize = 500;

/// This Mac as one of the app's hosts.
pub trait ThisMac: Send + Sync {
    /// Whether a connected host is this Mac: by what is installed here, or because it has the
    /// ID `id`.
    fn is_connected(&self, id: Option<&str>) -> bool;
    /// Why it couldn't be added to the hosts now, by what `hosts.json` is like.
    fn may_add(&self) -> Result<(), String>;
    /// The name of the host that is this Mac, connected or not, if one is and wasn't taken out.
    fn name(&self, host: &Host) -> Option<String>;
    /// Has the host that is this Mac connect again, whatever `hosts.json` is like. None if none is.
    fn connect_again(&self, host: &Host) -> Option<Result<Joined, String>>;
    /// Adds it, or has it connect again if it is in `hosts.json`, which must be as the app knows it.
    fn add(&self, host: &Host) -> Result<Joined, String>;
    /// Its entries in `hosts.json`, by the daemon's socket and its ID if that is known.
    fn entries(&self, socket: &str, id: Option<&str>) -> Result<Entries, String>;
    /// Takes them out, if they still are `listed`. After an error nothing was changed.
    fn take_out(&self, socket: &str, id: Option<&str>, listed: &[String]) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entries {
    pub names: Vec<String>,
    /// Hosts that may be this Mac too, which nobody can tell. They stay.
    pub unsure: Vec<String>,
}

/// What a look is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    /// Only a setup. A Mac that is connected needs none.
    SetUp,
    /// A setup, or an update of what is there.
    ThisMac,
    Removal,
}

/// This Mac is in the hosts. It may still have to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub name: String,
    pub already: bool,
}

/// Gets the newest state after a change, and may take its time.
pub trait SetupSink: Send + Sync {
    fn publish(&self, state: &SetupState);
}

/// Where the setup's files are.
pub struct Places {
    /// The daemon archive in the app. `None` where the app can't set up anything.
    pub archive: Option<Archive>,
    /// The folder for unpacked archives.
    pub cache: PathBuf,
    /// The app's data folder.
    pub data: PathBuf,
    pub tar: PathBuf,
    /// The helper's whole environment.
    pub env: Vec<(OsString, OsString)>,
}

struct Shown {
    state: SetupState,
    /// The archive of the last plan or run. The next look deletes it.
    unpacked: Option<Unpacked>,
    /// What the last look was for.
    look: Look,
    /// The daemon of the last plan or run, which may be in the hosts through SSH.
    daemon: Option<String>,
}

struct Inner {
    places: Places,
    mac: Box<dyn ThisMac>,
    sink: Box<dyn SetupSink>,
    shown: Mutex<Shown>,
    changed: Condvar,
}

pub struct SetupService(Arc<Inner>);

impl SetupService {
    /// `connections` says each time that a host connected.
    pub fn start(
        places: Places,
        mac: Box<dyn ThisMac>,
        sink: Box<dyn SetupSink>,
        connections: Receiver<()>,
    ) -> SetupService {
        let now = match places.archive {
            Some(_) => Now::Idle,
            None => Now::Unavailable,
        };
        let inner = Arc::new(Inner {
            places,
            mac,
            sink,
            shown: Mutex::new(Shown {
                state: SetupState {
                    revision: 0,
                    task: Task::SetUp,
                    now,
                },
                unpacked: None,
                look: Look::SetUp,
                daemon: None,
            }),
            changed: Condvar::new(),
        });
        // It lasts as long as the app.
        let publisher = Arc::clone(&inner);
        let publishing = thread::Builder::new()
            .name("setup-publish".into())
            .spawn(move || publisher.publish_changes());
        if let Err(error) = publishing {
            eprintln!("combine: could not start publishing the setup: {error}");
        }
        let watcher = Arc::clone(&inner);
        let watching = thread::Builder::new()
            .name("setup-marker".into())
            .spawn(move || {
                watcher.delete_old_archives();
                for () in connections {
                    watcher.remove_marker();
                }
            });
        if let Err(error) = watching {
            eprintln!("combine: could not watch for the end of a setup: {error}");
        }
        SetupService(inner)
    }

    pub fn state(&self) -> SetupState {
        self.0.shown().state.clone()
    }

    /// Looks at this Mac and shows the plan.
    pub fn look(&self, look: Look) -> Result<(), String> {
        let archive = (self.0.places.archive.clone())
            .ok_or("this app carries no daemon archive to set up this Mac with")?;
        let mut shown = self.0.free()?;
        let before = shown.unpacked.take();
        shown.look = look;
        shown.state.task = match look {
            Look::SetUp | Look::ThisMac => Task::SetUp,
            Look::Removal => Task::Remove,
        };
        self.0.show(&mut shown, Now::Looking);
        drop(shown);
        self.0.work(move |inner| {
            // One that was run may still be read while the lock is there; it goes when it is old.
            if let Some(before) = before.filter(|b| !b.handed_over || !inner.is_locked()) {
                before.delete();
            }
            inner.look(&archive, look)
        });
        Ok(())
    }

    /// Does the plan that is shown, by its ID, and says what that is for.
    pub fn run(&self, id: &str) -> Result<Task, String> {
        let mut shown = self.0.free()?;
        let plan = match &shown.state.now {
            Now::Planned { plan, .. } if plan.id == id => plan.clone(),
            _ => return Err("this plan isn't the newest one: look at this Mac again".to_owned()),
        };
        if !plan.plan.may_run() {
            return Err("there is nothing to do in this plan".to_owned());
        }
        let unpacked = shown.unpacked.take().ok_or("the plan's archive is gone")?;
        let now = Now::Running {
            plan: plan.clone(),
            steps: Vec::new(),
            output: Vec::new(),
        };
        let task = shown.state.task;
        self.0.show(&mut shown, now);
        drop(shown);
        self.0.work(move |inner| inner.run(plan, unpacked));
        Ok(task)
    }
}

impl Inner {
    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state, if nothing is going on.
    fn free(&self) -> Result<MutexGuard<'_, Shown>, String> {
        let shown = self.shown();
        match shown.state.now {
            Now::Looking | Now::Running { .. } => Err("a setup is already going on".to_owned()),
            _ => Ok(shown),
        }
    }

    fn show(&self, shown: &mut Shown, now: Now) {
        shown.state.now = now;
        self.touch(shown);
    }

    /// The state is another one now. It is published apart, so nobody here waits for the sink.
    fn touch(&self, shown: &mut Shown) {
        shown.state.revision = shown.state.revision.wrapping_add(1);
        self.changed.notify_all();
    }

    /// Publishes the newest state each time it changed, the last one always, and leaves out those
    /// that came too fast.
    fn publish_changes(&self) {
        let mut published = 0;
        loop {
            let shown = self.shown();
            let shown = self
                .changed
                .wait_while(shown, |shown| shown.state.revision == published)
                .unwrap_or_else(PoisonError::into_inner);
            let state = shown.state.clone();
            drop(shown);
            published = state.revision;
            self.sink.publish(&state);
            thread::sleep(PUBLISH_EVERY);
        }
    }

    /// Whether a setup holds its lock on this Mac, also when that can't be told.
    fn is_locked(&self) -> bool {
        let home = self.places.env.iter().find(|(name, _)| name == "HOME");
        home.is_none_or(|(_, home)| {
            let lock = fs::symlink_metadata(Path::new(home).join(LOCK));
            !lock.is_err_and(|error| error.kind() == ErrorKind::NotFound)
        })
    }

    /// Something may still read the archive of a run that kept the lock.
    fn delete_old_archives(&self) {
        if !self.is_locked() {
            delete_old(&self.places.cache);
        }
    }

    /// The end without a word from the helper about the step it stopped at.
    fn failed(&self, during: During, code: &str, text: impl Into<String>) -> Now {
        Now::Failed {
            during,
            step: None,
            steps: match during {
                During::Look => Vec::new(),
                During::Run => self.outcomes(None),
            },
            entries: self.entries(),
            found: vec![Finding::new(code, text)],
            log: Vec::new(),
        }
    }

    /// What each step of the run that goes on came to, now that it stopped: `at` is the step the
    /// helper stopped at, and how. Of one that began and has no end nobody knows.
    fn outcomes(&self, at: Option<Progress>) -> Vec<Progress> {
        let shown = self.shown();
        let Now::Running { plan, steps, .. } = &shown.state.now else {
            return Vec::new();
        };
        let outcome = |step: Step| {
            let known = at.iter().chain(steps).find(|known| known.step == step);
            match known.map(|known| known.state) {
                None => StepState::NotStarted,
                Some(StepState::Running) => StepState::MayStillRun,
                Some(state) => state,
            }
        };
        let steps = plan.steps.iter().map(|&step| Progress {
            step,
            state: outcome(step),
        });
        steps.collect()
    }

    /// The hosts that the run which goes on names.
    fn entries(&self) -> Vec<String> {
        match &self.shown().state.now {
            Now::Running { plan, .. } => plan.entries.clone(),
            _ => Vec::new(),
        }
    }

    /// Runs `job` on a thread of its own and shows what it came to.
    fn work(self: &Arc<Self>, job: impl FnOnce(&Inner) -> Now + Send + 'static) {
        let inner = Arc::clone(self);
        let started = thread::Builder::new().name("setup".into()).spawn(move || {
            let now = job(&inner);
            inner.show(&mut inner.shown(), now);
            // It may have connected while a run still needed the marker.
            inner.remove_marker();
        });
        if let Err(error) = started {
            let text = format!("the setup can't be started: {error}");
            let now = self.failed(During::Look, "failed", text);
            self.show(&mut self.shown(), now);
        }
    }

    fn look(&self, archive: &Archive, look: Look) -> Now {
        self.delete_old_archives();
        if look == Look::SetUp && self.mac.is_connected(None) {
            return Now::IsSetUp;
        }
        let Places {
            cache, tar, env, ..
        } = &self.places;
        let unpacked = match unpack(archive, cache, tar, env) {
            Ok(unpacked) => unpacked,
            Err(why) => return self.failed(During::Look, "archive", why),
        };
        let ask = |task| helper::plan(&unpacked.release, task, env, PLAN_LIMIT);
        let (task, plan) = match look {
            Look::SetUp => (Task::SetUp, ask(Task::SetUp)),
            Look::ThisMac => self.setup_or_update(&ask),
            Look::Removal => (Task::Remove, ask(Task::Remove)),
        };
        self.shown().state.task = task;
        self.plan(plan, unpacked, false)
    }

    /// The helper's plan for a Mac as it is found: an update if it is connected, or if a setup has
    /// nothing to do and the update knows why. Otherwise the setup's.
    fn setup_or_update(
        &self,
        ask: &dyn Fn(Task) -> Result<Plan, String>,
    ) -> (Task, Result<Plan, String>) {
        if self.mac.is_connected(None) {
            return (Task::Update, ask(Task::Update));
        }
        let setup = ask(Task::SetUp);
        let Ok(plan) = &setup else {
            return (Task::SetUp, setup);
        };
        let host = plan.host.as_ref();
        if host.is_some_and(|host| self.mac.is_connected(Some(&host.id))) {
            self.shown().daemon = host.map(|host| host.id.clone());
            return (Task::Update, ask(Task::Update));
        }
        if matches!(plan.plan, Kind::OtherProtocol | Kind::Silent | Kind::Stop) {
            if let Ok(update) = ask(Task::Update) {
                let began = |found: &Finding| found.code == "update_unfinished";
                let knows = match update.plan {
                    Kind::Update | Kind::FinishUpdate | Kind::Newer => true,
                    Kind::Stop => {
                        plan.plan == Kind::OtherProtocol || update.found.iter().any(began)
                    }
                    _ => false,
                };
                if knows {
                    return (Task::Update, Ok(update));
                }
            }
        }
        (Task::SetUp, setup)
    }

    /// Shows the helper's plan, unless the app knows better: it alone knows whether it is connected,
    /// whether it could add the host at the end, and which hosts a removal takes out.
    fn plan(&self, plan: Result<Plan, String>, unpacked: Unpacked, changed: bool) -> Now {
        let mut plan = match plan {
            Ok(plan) => plan,
            Err(why) => {
                unpacked.delete();
                return self.failed(During::Look, "unclear", why);
            }
        };
        let task = self.shown().state.task;
        if let Some(host) = &plan.host {
            self.shown().daemon = Some(host.id.clone());
            if task == Task::SetUp && self.mac.is_connected(Some(&host.id)) {
                unpacked.delete();
                return Now::IsSetUp;
            }
        }
        if plan.steps.contains(&Step::Host) {
            let hosts = match task {
                Task::SetUp | Task::Update => {
                    self.joins(task, &plan).map(|names| plan.entries = names)
                }
                Task::Remove => self.list_entries(&mut plan),
            };
            if let Err(why) = hosts {
                plan = Plan {
                    plan: Kind::Stop,
                    steps: Vec::new(),
                    found: vec![Finding::new("hosts_file", why)],
                    ..plan
                };
            }
        }
        if plan.plan == Kind::NotInstalled {
            self.name_left_entries(&mut plan);
        }
        plan.seal();
        self.shown().unpacked = Some(unpacked);
        Now::Planned { plan, changed }
    }

    /// The host that an update of this Mac connects again, if it is one already. Any other Mac is added
    /// at the end of `plan`, or the error says why it couldn't be.
    fn joins(&self, task: Task, plan: &Plan) -> Result<Vec<String>, String> {
        let host = plan.host.as_ref().filter(|_| task == Task::Update);
        match host.and_then(|host| self.mac.name(host)) {
            Some(name) => Ok(vec![name]),
            None => self.mac.may_add().map(|()| Vec::new()),
        }
    }

    /// Puts the hosts that a removal takes out in its plan.
    fn list_entries(&self, plan: &mut Plan) -> Result<(), String> {
        let (socket, id) = place(plan)?;
        let entries = self.mac.entries(&socket, id.as_deref())?;
        if entries.names.is_empty() {
            plan.steps.retain(|step| *step != Step::Host);
        }
        plan.entries = entries.names;
        plan.found.extend(entries.unsure.iter().map(|name| {
            let text = format!(
                "the host \"{name}\" has no ID in hosts.json yet, so it may be this Mac too, over \
                 SSH. It stays"
            );
            Finding::new("unsure_host", text)
        }));
        Ok(())
    }

    /// With Combine gone from this Mac, says which hosts in the list are still for it.
    fn name_left_entries(&self, plan: &mut Plan) {
        // Only a removal says where the daemon was.
        let Ok((socket, id)) = place(plan) else {
            return;
        };
        let entries = match self.mac.entries(&socket, id.as_deref()) {
            Ok(entries) => entries,
            Err(why) => {
                let text =
                    format!("Combine can't tell if this Mac is still in this app's list: {why}");
                plan.found.push(Finding::new("hosts_file", text));
                return;
            }
        };
        plan.found.extend(entries.names.iter().map(|name| {
            let text = format!(
                "The host \"{name}\" is still in this app's list, but can't connect. Set up this Mac \
                 again, or take its entry out of hosts.json"
            );
            Finding::new("still_listed", text)
        }));
    }

    /// Takes this Mac out of the hosts, as the plan says, while the helper waits. After an error the
    /// helper isn't told to go on.
    fn leave_hosts(&self, plan: &Plan) -> Result<(), String> {
        let progress = |state| {
            if plan.steps.contains(&Step::Host) {
                self.progress(Line::Step(Progress {
                    step: Step::Host,
                    state,
                }));
            }
        };
        progress(StepState::Running);
        let (socket, id) = place(plan)?;
        // Also without any: there may be one by now.
        self.mac.take_out(&socket, id.as_deref(), &plan.entries)?;
        progress(StepState::Done);
        Ok(())
    }

    fn run(&self, plan: Plan, mut unpacked: Unpacked) -> Now {
        let env = &self.places.env;
        let (task, look) = {
            let shown = self.shown();
            (shown.state.task, shown.look)
        };
        // Another app must not take it for an old one before the helper has its lock.
        unpacked.renew();
        // It may have done so since the plan.
        if let (false, Some(archive)) = (unpacked.is_whole(), &self.places.archive) {
            unpacked.delete();
            return match self.look(archive, look) {
                Now::Planned { plan, .. } => Now::Planned {
                    plan,
                    changed: true,
                },
                other => other,
            };
        }
        // Before anything is done: without it the last step would fail, or be another one than was shown.
        if task != Task::Remove && self.joins(task, &plan).as_ref() != Ok(&plan.entries) {
            return self.plan(Ok(plan), unpacked, true);
        }
        if plan.plan == Kind::Connect {
            // Nothing is installed or started, only looked at again.
            let again = helper::plan(&unpacked.release, task, env, PLAN_LIMIT);
            return match again {
                Ok(Plan {
                    id,
                    host: Some(host),
                    combine,
                    found,
                    ..
                }) if id == plan.helper_id => {
                    unpacked.delete();
                    self.add(&host, combine, found)
                }
                other => self.plan(other, unpacked, true),
            };
        }
        let mut refused = None;
        let ended = helper::run(
            &unpacked.release,
            task,
            &plan.helper_id,
            env,
            &mut |line| self.progress(line),
            &mut || match self.leave_hosts(&plan) {
                Ok(()) => true,
                Err(why) => {
                    refused = Some(why);
                    false
                }
            },
        );
        if let Ok(Line::Plan(plan)) = ended {
            return self.plan(Ok(*plan), unpacked, true);
        }
        // The helper deletes it if it can. If not, the next look does.
        unpacked.handed_over = true;
        self.shown().unpacked = Some(unpacked);
        if let Some(why) = refused {
            return Now::Failed {
                during: During::Run,
                step: Some(Step::Host),
                steps: self.outcomes(Some(Progress {
                    step: Step::Host,
                    state: StepState::Failed,
                })),
                entries: plan.entries,
                found: vec![Finding::new("hosts_file", why)],
                log: Vec::new(),
            };
        }
        match ended {
            Ok(Line::Ready { host, found, .. }) if task == Task::Update => {
                self.updated(&host, plan.version, found)
            }
            Ok(Line::Removed { found }) => Now::Removed {
                entries: plan.entries,
                found,
            },
            Ok(Line::Ready {
                host,
                combine,
                found,
            }) => self.add(&host, Some(combine), found),
            Ok(Line::Failed {
                step,
                still_runs,
                found,
                log,
            }) => Now::Failed {
                during: During::Run,
                step,
                steps: self.outcomes(step.map(|step| Progress {
                    step,
                    state: if still_runs {
                        StepState::MayStillRun
                    } else {
                        StepState::Failed
                    },
                })),
                entries: plan.entries,
                found,
                log,
            },
            // It couldn't look, and did nothing.
            Ok(Line::Error(found)) => self.failed(During::Look, &found.code, found.text),
            Ok(Line::Plan(_) | Line::Step(_) | Line::Output { .. } | Line::Waits) => {
                unreachable!("not a run's last line")
            }
            Err(why) => self.failed(During::Run, "failed", why),
        }
    }

    fn progress(&self, line: Line) {
        let mut shown = self.shown();
        if let Now::Running { steps, output, .. } = &mut shown.state.now {
            match line {
                Line::Step(progress) => match steps.iter_mut().find(|s| s.step == progress.step) {
                    Some(step) => *step = progress,
                    None => steps.push(progress),
                },
                Line::Output { line } => {
                    if output.len() == OUTPUT_LINES {
                        output.remove(0);
                    }
                    output.push(line.chars().take(OUTPUT_CHARS).collect());
                }
                _ => return,
            }
            self.touch(&mut shown);
        }
    }

    fn join(&self, task: Task, host: &Host) -> Result<Joined, String> {
        self.shown().daemon = Some(host.id.clone());
        self.progress(Line::Step(Progress {
            step: Step::Host,
            state: StepState::Running,
        }));
        let there = (task == Task::Update).then(|| self.mac.connect_again(host));
        (there.flatten()).unwrap_or_else(|| self.mac.add(host))
    }

    fn updated(&self, host: &Host, version: String, found: Vec<Finding>) -> Now {
        match self.join(Task::Update, host) {
            Ok(Joined { name, .. }) => Now::Updated {
                name,
                version,
                found,
            },
            Err(why) => Now::NotAdded {
                why,
                combine: None,
                found,
            },
        }
    }

    fn add(&self, host: &Host, combine: Option<PathBuf>, found: Vec<Finding>) -> Now {
        match self.join(Task::SetUp, host) {
            Ok(Joined { name, already }) => Now::Added {
                name,
                already,
                combine,
                found,
            },
            Err(why) => Now::NotAdded {
                why,
                combine,
                found,
            },
        }
    }

    /// Removes the marker of this app's setup if this Mac is connected and no run needs it, also none
    /// of another app.
    fn remove_marker(&self) {
        // Held to the end, so that no run begins meanwhile.
        let shown = self.shown();
        if matches!(shown.state.now, Now::Running { .. })
            || !self.mac.is_connected(shown.daemon.as_deref())
            || !self.is_own_marker()
            || self.is_locked()
        {
            return;
        }
        match fs::remove_file(self.places.data.join(MARKER)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                eprintln!("combine: could not remove {MARKER}: {error}");
            }
            _ => {}
        }
    }

    /// Whether the marker is a setup's of the archive in this app. Anything else there isn't ours.
    fn is_own_marker(&self) -> bool {
        let path = self.places.data.join(MARKER);
        if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            return false;
        }
        let marker = fs::read(&path).unwrap_or_default();
        let marker = serde_json::from_slice::<Marker>(&marker);
        (self.places.archive.as_ref().zip(marker.ok())).is_some_and(|(archive, marker)| {
            archive.version == marker.version && archive.target == marker.target
        })
    }
}

/// The socket and the host ID that a removal's plan goes by.
fn place(plan: &Plan) -> Result<(String, Option<String>), String> {
    let removal = plan.removal.as_ref();
    let removal = removal.ok_or("combine setup didn't say where the daemon listens")?;
    let id = plan.host.as_ref().map(|host| host.id.clone());
    Ok((removal.socket.clone(), id))
}

/// What the marker says.
#[derive(Deserialize)]
struct Marker {
    version: String,
    target: String,
}

#[cfg(test)]
pub(crate) mod tests;
