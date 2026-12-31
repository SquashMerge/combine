//! What launchd and Login Items say about the daemon's service. It asks and changes nothing.
//!
//! `launchctl print` has no stable format, so whatever can't be read is an error and never "no".
//! `tests/fixtures/launchctl` holds real outputs of macOS 15 and 26.

use std::path::{Path, PathBuf};

use super::ask::ask;
use super::Places;

pub const LABEL: &str = "com.squashmerge.combined";
/// `launchctl print`'s exit code for a service that isn't loaded.
const NOT_LOADED: i32 = 113;
/// The states in which macOS was seen to give a job without a process. In any other, one that isn't
/// named isn't none.
const IDLE: [&str; 2] = ["not running", "spawn scheduled"];

/// The service file of the archive for `home`, with the guide's two replacements.
pub fn service_file(template: &str, home: &Path) -> String {
    let home = home
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    template
        .replace(
            "/opt/homebrew/bin/combined",
            &format!("{home}/.local/bin/combined"),
        )
        .replace("__HOME__", &home)
}

/// The loaded job of our label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// The service file it was loaded from.
    pub path: PathBuf,
    pub program: PathBuf,
    /// The program's name first.
    pub arguments: Vec<String>,
    /// The names of the variables it gets of its own.
    pub sets: Vec<String>,
    /// Its process, if it runs.
    pub pid: Option<u32>,
}

impl Job {
    /// Whether it is the job of the service file that a setup and the guide write.
    pub fn is_stock(&self, mac: &Places) -> bool {
        let program = mac.bin().join("combined");
        let moves = |name: &String| {
            ["HOME", "PATH"].contains(&name.as_str())
                || ["HC_", "XDG_"].iter().any(|start| name.starts_with(start))
        };
        self.path == mac.service_file()
            && self.program == program
            && self.arguments == [program.to_string_lossy().as_ref(), "serve"]
            && !self.sets.iter().any(moves)
    }
}

/// Reads `launchctl print`: only the job's own lines, which have one tab.
pub fn read_job(text: &str) -> Option<Job> {
    let value = |name: &str| {
        let mut found = text
            .lines()
            .filter_map(|line| line.strip_prefix('\t')?.strip_prefix(name))
            .filter_map(|rest| rest.strip_prefix(" = "));
        found.next().filter(|_| found.next().is_none())
    };
    let list = |name: &str| -> Vec<String> {
        text.lines()
            .skip_while(|line| *line != format!("\t{name} = {{"))
            .skip(1)
            .take_while(|line| *line != "\t}")
            .map(|line| line.trim().to_owned())
            .collect()
    };
    let sets = list("environment").into_iter();
    let pid = match text.lines().any(|line| line.starts_with("\tpid = ")) {
        true => Some(value("pid")?.parse().ok().filter(|pid| *pid > 0)?),
        false if IDLE.contains(&value("state")?) => None,
        false => return None,
    };
    Some(Job {
        path: value("path")?.into(),
        program: value("program")?.into(),
        arguments: list("arguments"),
        sets: sets
            .map(|line| line.split(" => ").next().unwrap_or_default().to_owned())
            .collect(),
        pid,
    })
}

/// Asks `launchctl` for something.
pub fn launchctl(mac: &Places, args: &[&str]) -> Result<super::ask::Answer, String> {
    ask(&mac.launchctl, None, args, &mac.env, &mac.home, mac.limit)
}

/// The job of our label, if launchd has one loaded for this user.
pub fn job(mac: &Places) -> Result<Option<Job>, String> {
    let target = format!("gui/{}/{LABEL}", mac.uid);
    let answer = launchctl(mac, &["print", &target])?;
    match answer.code {
        Some(NOT_LOADED) => Ok(None),
        Some(0) => read_job(&answer.out)
            .map(Some)
            .ok_or_else(|| "launchctl's description of the service can't be read".to_owned()),
        _ => Err(format!("launchctl can't say whether {LABEL} is loaded")),
    }
}

/// Reads `launchctl print-disabled`: whether our label is disabled. macOS 12 and older say
/// `true` for disabled.
pub fn read_disabled(text: &str) -> Option<bool> {
    let list = text
        .split_once("disabled services = {")?
        .1
        .split_once('}')?;
    let mut ours = None;
    // A line of any other form could be about our label.
    for line in list
        .0
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let (label, state) = line.strip_prefix('"')?.split_once("\" => ")?;
        let disabled = match state {
            "disabled" | "true" => true,
            "enabled" | "false" => false,
            _ => return None,
        };
        if label == LABEL && ours.replace(disabled).is_some() {
            return None;
        }
    }
    Some(ours.unwrap_or(false))
}

/// What macOS says about the service's switch in System Settings, Login Items & Extensions, for
/// a service file that is there. The hosted Macs of #562 (macOS 15.8 and 26.7) answered:
///
/// | The file | `SMAppService` |
/// |---|---|
/// | Written just now, for the first time | `notFound`, and `enabled` some seconds later |
/// | Its service was loaded before, or is; also deleted and written again | `enabled` |
/// | Switched off; also deleted and written again, at once | `requiresApproval` |
/// | Not there, switched off or not | `notRegistered` |
///
/// So "off" is never mistaken for new, and only without a file it can't be seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// `enabled`: macOS knows it and it may run.
    On,
    /// `notFound`: macOS has nothing on record, so nobody switched it off.
    New,
    /// `requiresApproval`: switched off.
    Off,
    /// macOS 12 or older, which has no such switch.
    NoSuchSwitch,
}

impl Switch {
    /// Whether the service may be started.
    pub fn may_start(self) -> bool {
        self != Switch::Off
    }
}

/// `SMAppService.statusForLegacyURL` for the file named by the first argument.
const QUESTION: &str = "function run(argv) {
  ObjC.import('Foundation');
  ObjC.import('ServiceManagement');
  if (typeof $.SMAppService === 'undefined') return 'none';
  return 'status ' + $.SMAppService.statusForLegacyURL($.NSURL.fileURLWithPath(argv[0]));
}";

/// Asks about the switch of the service file at `file`, which must be there. An answer that isn't
/// in [`Switch`]'s table is an error, which starts nothing.
pub fn switch(mac: &Places, file: &Path) -> Result<Switch, String> {
    let file = file.to_str().ok_or("the service file's path isn't text")?;
    let args = ["-l", "JavaScript", "-e", QUESTION, file];
    let answer = ask(&mac.osascript, None, &args, &mac.env, &mac.home, mac.limit)?;
    let unclear = || "macOS didn't say whether the background service is switched on".to_owned();
    if answer.code != Some(0) {
        return Err(unclear());
    }
    match answer.out.trim_end() {
        "status 1" => Ok(Switch::On),
        "status 2" => Ok(Switch::Off),
        "status 3" => Ok(Switch::New),
        "none" if is_before_13(mac)? => Ok(Switch::NoSuchSwitch),
        _ => Err(unclear()),
    }
}

fn is_before_13(mac: &Places) -> Result<bool, String> {
    let args = ["-productVersion"];
    let answer = ask(&mac.sw_vers, None, &args, &mac.env, &mac.home, mac.limit)?;
    // The whole answer must be a version, such as 12.7.6.
    let line = answer.out.strip_suffix('\n').unwrap_or(&answer.out);
    let numbers: Option<Vec<u32>> = line.split('.').map(|part| part.parse().ok()).collect();
    numbers
        .filter(|numbers| answer.code == Some(0) && (2..=3).contains(&numbers.len()))
        .map(|numbers| numbers[0] < 13)
        .ok_or_else(|| "the version of macOS can't be read".to_owned())
}

/// Whether `launchctl disable` was used on the service.
pub fn is_disabled(mac: &Places) -> Result<bool, String> {
    let answer = launchctl(mac, &["print-disabled", &format!("gui/{}", mac.uid)])?;
    read_disabled(&answer.out)
        .filter(|_| answer.code == Some(0))
        .ok_or_else(|| "launchctl's list of disabled services can't be read".to_owned())
}
