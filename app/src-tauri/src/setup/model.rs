//! What `combine setup` says, one JSON object a line, and what the window is told of it. The app and
//! the helper it carries are of one version, so each knows all the other's words.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Programs,
    HerdrCore,
    ServiceFile,
    Start,
    /// The app's own: this Mac joins its hosts.
    Host,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Plan {
    pub id: String,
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
    Plan(Plan),
    Step(Progress),
    /// A line of `install-cli`.
    Output {
        line: String,
    },
    /// The end of a run that worked.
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
        !matches!(self, Line::Step(_) | Line::Output { .. })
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
        found: Vec<Finding>,
        log: Vec<String>,
    },
}

/// What the window gets, whole. Not each change is sent, so numbers are left out; the newest counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupState {
    pub revision: u32,
    pub now: Now,
}
