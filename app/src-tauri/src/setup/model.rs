//! What `combine setup` says, one JSON object a line, and what the window is told of it. The app and
//! the helper it carries are of one version, so each knows all the other's words.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What a plan is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Task {
    #[default]
    SetUp,
    Update,
    Remove,
}

impl Task {
    fn is_set_up(&self) -> bool {
        *self == Task::SetUp
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Connect,
    OtherProtocol,
    Locked,
    Finish,
    Silent,
    SetUp,
    Stop,
    /// These four are answers to an update.
    Update,
    FinishUpdate,
    UpToDate,
    Newer,
    /// And these to a removal.
    Remove,
    NotInstalled,
}

impl Kind {
    /// Whether a run would do something.
    pub fn may_run(self) -> bool {
        use Kind::*;
        matches!(
            self,
            Connect | SetUp | Finish | Update | FinishUpdate | Remove
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Programs,
    HerdrCore,
    ServiceFile,
    Start,
    /// The app's own: this Mac joins its hosts, or leaves them before a removal.
    Host,
    Replace,
    Restart,
    RemoveService,
    RemovePrograms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Running,
    Done,
    // How a step of a run that failed can have ended, besides `Done`. The app says these.
    Failed,
    /// It ran into its time limit, or the helper ended without a word, and what it started may
    /// still go on.
    MayStillRun,
    NotStarted,
}

/// Something that was found. The page goes by the code; the text is for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub code: String,
    pub text: String,
    /// A command that helps, for the user to run.
    #[serde(default)]
    pub command: Option<String>,
}

impl Finding {
    pub fn new(code: &str, text: impl Into<String>) -> Finding {
        Finding {
            code: code.to_owned(),
            text: text.into(),
            command: None,
        }
    }
}

/// The daemon a host entry is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub socket: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HerdrCore {
    Installed { path: PathBuf, version: String },
    Bundled,
}

/// What a removal found, as far as the app needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Removal {
    /// Where the daemon listens.
    pub socket: String,
    /// The process of a daemon that still ends. The run waits for it.
    #[serde(default)]
    pub still_runs: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Plan {
    /// The helper's own, until the app gives the plan an ID with [`Plan::seal`].
    pub id: String,
    /// The ID that the helper knows the plan by. Empty until then.
    #[serde(skip)]
    pub helper_id: String,
    pub plan: Kind,
    pub version: String,
    pub target: String,
    pub steps: Vec<Step>,
    pub found: Vec<Finding>,
    #[serde(default)]
    pub herdr_core: Option<HerdrCore>,
    #[serde(default)]
    pub host: Option<Host>,
    /// An installed `combine` that agents can use.
    #[serde(default)]
    pub combine: Option<PathBuf>,
    /// The daemon's last log lines.
    #[serde(default)]
    pub log: Vec<String>,
    /// The version that is there, of an update or a removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal: Option<Removal>,
    /// The app's own, by their names: the hosts that a removal takes out of `hosts.json`, or the one
    /// that an update connects again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<String>,
}

impl Plan {
    /// Gives the plan the ID that the page confirms: over all of it, with what the app added, such as
    /// the hosts that go and those that stay. The helper's covers only what is on this Mac.
    pub fn seal(&mut self) {
        if self.helper_id.is_empty() {
            self.helper_id = std::mem::take(&mut self.id);
        }
        self.id.clone_from(&self.helper_id);
        let json = serde_json::to_vec(self).expect("a plan is plain JSON");
        let hash = Sha256::digest(json);
        self.id = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub step: Step,
    pub state: StepState,
}

/// One line of the helper.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Line {
    /// The answer to `plan`. To `run` it means that this Mac gets another plan by now, and that
    /// nothing was done.
    Plan(Box<Plan>),
    Step(Progress),
    /// A line of `install-cli`.
    Output {
        line: String,
    },
    /// A removal holds its lock and changed nothing yet. It goes on once it is told to.
    Waits,
    /// The end of a removal that worked, with what stays.
    Removed {
        found: Vec<Finding>,
    },
    /// The end of any other run that worked.
    Ready {
        host: Host,
        combine: PathBuf,
        found: Vec<Finding>,
    },
    /// The end of a run that didn't. What was done stays.
    Failed {
        /// None when it didn't get to the first step.
        step: Option<Step>,
        /// The step's time was up, and what it started may still go on.
        #[serde(default)]
        still_runs: bool,
        found: Vec<Finding>,
        #[serde(default)]
        log: Vec<String>,
    },
    /// The helper couldn't even look.
    Error(Finding),
}

impl Line {
    /// Whether nothing comes after it.
    pub fn is_last(&self) -> bool {
        !matches!(self, Line::Step(_) | Line::Output { .. } | Line::Waits)
    }
}

/// What failed. The look that a run begins with is a look too: nothing was done yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum During {
    Look,
    Run,
}

/// Where the setup is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Now {
    /// This app carries no daemon archive, or isn't on a Mac: the guide says how.
    Unavailable,
    Idle,
    Looking,
    /// The app is connected to this Mac's daemon.
    IsSetUp,
    /// What a run would do. `changed` says that it takes the place of the plan the user chose:
    /// nothing was done.
    Planned {
        plan: Plan,
        changed: bool,
    },
    /// The user's plan is being done: its steps so far, and the installation's last lines.
    Running {
        plan: Plan,
        steps: Vec<Progress>,
        output: Vec<String>,
    },
    /// This Mac is in the hosts under this name, `already` if it was before. Whether it is connected
    /// says that host's own state.
    Added {
        name: String,
        already: bool,
        combine: Option<PathBuf>,
        found: Vec<Finding>,
    },
    /// The new daemon of this version answers. As with `Added`, the host may still have to connect.
    Updated {
        name: String,
        version: String,
        found: Vec<Finding>,
    },
    /// Combine is off this Mac. These hosts went out of `hosts.json`, and their rows go at the next
    /// start.
    Removed {
        entries: Vec<String>,
        found: Vec<Finding>,
    },
    /// The daemon works, but this Mac couldn't be added to the hosts.
    NotAdded {
        why: String,
        combine: Option<PathBuf>,
        found: Vec<Finding>,
    },
    /// Looking failed, and nothing was done; or a run did, and what was done stays.
    Failed {
        during: During,
        /// The step a run stopped at, if it got to one and the helper said so.
        step: Option<Step>,
        /// What each step of the run's plan came to, in the plan's order. Empty for a look.
        steps: Vec<Progress>,
        /// The `entries` of the run's plan, which its steps name.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        entries: Vec<String>,
        found: Vec<Finding>,
        log: Vec<String>,
    },
}

/// What the window gets, whole. Not each change is sent, so numbers are left out; the newest counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupState {
    pub revision: u32,
    /// What it is about. Left out for a setup.
    #[serde(skip_serializing_if = "Task::is_set_up")]
    pub task: Task,
    pub now: Now,
}
