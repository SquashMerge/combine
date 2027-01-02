//! One phone, from making it to deleting it.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{read_json, Caller, Choice};
use crate::run::{Program, Unanswered};

const BOOT: Duration = Duration::from_secs(600);
const CALL: Duration = Duration::from_secs(120);
const PICTURE: Duration = Duration::from_secs(30);
const END: Duration = Duration::from_secs(90);
const LOOK: Duration = Duration::from_secs(20);
const AGAIN: Duration = Duration::from_millis(300);
/// How long a phone's programs may take to end after it was shut down.
const LEAVING: Duration = Duration::from_secs(10);

/// A way to `simctl` in one test's device set.
struct Simctl<'a> {
    developer: &'a Path,
    set: &'a Path,
}

impl Simctl<'_> {
    fn args(&self, args: &[OsString]) -> Vec<OsString> {
        let mut all: Vec<OsString> = vec!["simctl".into(), "--set".into(), self.set.into()];
        all.extend_from_slice(args);
        all
    }

    fn call(
        &self,
        caller: &mut Caller<'_>,
        args: &[OsString],
        limit: Duration,
    ) -> Result<String, Unanswered> {
        caller.call(Program::Xcrun, Some(self.developer), self.args(args), limit)
    }

    /// Each phone of the set and its state.
    fn phones(&self, caller: &mut Caller<'_>) -> Result<BTreeMap<String, String>, Unanswered> {
        #[derive(Deserialize)]
        struct List {
            devices: BTreeMap<String, Vec<Device>>,
        }
        #[derive(Deserialize)]
        struct Device {
            udid: String,
            state: String,
        }
        let said = self.call(caller, &words(["list", "-j", "devices"]), LOOK.max(CALL))?;
        let list: List = read_json(&said)?;
        Ok(list
            .devices
            .into_values()
            .flatten()
            .map(|it| (it.udid, it.state))
            .collect())
    }
}

fn words<const N: usize>(words: [&str; N]) -> [OsString; N] {
    words.map(OsString::from)
}

/// Whether this is a phone's full ID.
pub fn is_id(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte),
        })
}

pub struct Phone {
    developer: PathBuf,
    set: PathBuf,
    pub id: String,
    pub scale: u32,
}

/// What a picture turned out to be.
pub struct Shot {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Phone {
    /// Makes it. `made` gets its ID from the call itself, also if this program is gone by then.
    pub fn make(
        caller: &mut Caller<'_>,
        developer: &Path,
        set: &Path,
        made: &Path,
        choice: &Choice,
    ) -> Result<Phone, Unanswered> {
        let simctl = Simctl { developer, set };
        let args = simctl.args(&words([
            "create",
            "Combine test",
            &choice.model_id,
            &choice.system_id,
        ]));
        let id = caller.keep(Program::Xcrun, Some(developer), args, CALL, Some(made))?;
        let id = id.trim().to_owned();
        if !is_id(&id) {
            return Err(Unanswered::Failed {
                code: None,
                words: format!("simctl create gave no ID: {id:?}"),
            });
        }
        Ok(Phone {
            developer: developer.to_path_buf(),
            set: set.to_path_buf(),
            id,
            scale: choice.scale,
        })
    }

    fn call<const N: usize>(
        &self,
        caller: &mut Caller<'_>,
        args: [&str; N],
        limit: Duration,
    ) -> Result<String, Unanswered> {
        Simctl {
            developer: &self.developer,
            set: &self.set,
        }
        .call(caller, &words(args), limit)
    }

    /// Starts it and waits until it can be used.
    pub fn start(&self, caller: &mut Caller<'_>, scheme: Option<&str>) -> Result<(), Unanswered> {
        self.call(caller, ["boot", &self.id], CALL)?;
        self.call(caller, ["bootstatus", &self.id], BOOT)?;
        if let Some(scheme) = scheme {
            self.call(caller, ["ui", &self.id, "appearance", scheme], CALL)?;
        }
        Ok(())
    }

    /// Whether it still runs.
    pub fn is_running(&self, caller: &mut Caller<'_>) -> Result<bool, Unanswered> {
        let phones = Simctl {
            developer: &self.developer,
            set: &self.set,
        }
        .phones(caller)?;
        Ok(phones.get(&self.id).is_some_and(|state| state == "Booted"))
    }

    pub fn install(&self, caller: &mut Caller<'_>, app: &Path) -> Result<(), Unanswered> {
        let args = ["install".into(), self.id.clone().into(), app.into()];
        Simctl {
            developer: &self.developer,
            set: &self.set,
        }
        .call(caller, &args, CALL)
        .map(drop)
    }

    /// Opens an app. What it prints goes to `log_path(number)`. Its process ID.
    pub fn open(
        &self,
        caller: &mut Caller<'_>,
        bundle: &str,
        number: u64,
        args: &[String],
    ) -> Result<u32, Unanswered> {
        let log = log_name(number);
        let (out, err) = (format!("--stdout={log}"), format!("--stderr={log}"));
        let mut all: Vec<OsString> = words(["launch", &out, &err, &self.id, bundle]).into();
        all.extend(args.iter().map(OsString::from));
        let said = Simctl {
            developer: &self.developer,
            set: &self.set,
        }
        .call(caller, &all, CALL)?;
        said.trim()
            .strip_prefix(bundle)
            .and_then(|rest| rest.strip_prefix(": "))
            .and_then(|pid| pid.parse().ok())
            .filter(|pid| *pid != 0)
            .ok_or_else(|| Unanswered::Failed {
                code: None,
                words: format!("simctl launch gave no process: {said:?}"),
            })
    }

    /// Ends the app. `false` when `simctl` says no, as it does where nothing runs.
    pub fn close(&self, caller: &mut Caller<'_>, bundle: &str) -> Result<bool, Unanswered> {
        match self.call(caller, ["terminate", &self.id, bundle], CALL) {
            Ok(_) => Ok(true),
            Err(Unanswered::Failed { code: Some(_), .. }) => Ok(false),
            Err(why) => Err(why),
        }
    }

    /// `simctl` puts what is in `/tmp` into the phone's own folder of that name.
    pub fn log_path(&self, number: u64) -> PathBuf {
        self.set
            .join(&self.id)
            .join("data")
            .join(log_name(number).trim_start_matches('/'))
    }

    /// Whether the process is there and is the phone's: its command names it. One look at a busy Mac can
    /// miss a process, so only two that find nothing say that it ended.
    pub fn has_process(&self, caller: &mut Caller<'_>, pid: u32) -> Result<bool, Unanswered> {
        if self.sees_process(caller, pid)? {
            return Ok(true);
        }
        thread::sleep(AGAIN);
        self.sees_process(caller, pid)
    }

    fn sees_process(&self, caller: &mut Caller<'_>, pid: u32) -> Result<bool, Unanswered> {
        let pid = pid.to_string();
        match caller.call(
            Program::Ps,
            None,
            ["-ww", "-o", "stat=,command=", "-p", &pid],
            LOOK,
        ) {
            Ok(said) => Ok(said.contains(&self.id) && !said.trim_start().starts_with('Z')),
            Err(Unanswered::Failed { .. }) => Ok(false),
            Err(why) => Err(why),
        }
    }

    /// The screen, as small as its points: a place in the picture is one on the screen.
    pub fn picture(
        &self,
        caller: &mut Caller<'_>,
        folder: &Path,
        most: usize,
    ) -> Result<Shot, Unanswered> {
        let (whole, small) = (folder.join("whole.jpg"), folder.join("small.jpg"));
        let shot = self.take_picture(caller, &whole, &small, most);
        let _ = fs::remove_file(whole);
        let _ = fs::remove_file(small);
        shot
    }

    fn take_picture(
        &self,
        caller: &mut Caller<'_>,
        whole: &Path,
        small: &Path,
        most: usize,
    ) -> Result<Shot, Unanswered> {
        let args = [
            "io".into(),
            self.id.clone().into(),
            "screenshot".into(),
            "--type=jpeg".into(),
            whole.into(),
        ];
        Simctl {
            developer: &self.developer,
            set: &self.set,
        }
        .call(caller, &args, PICTURE)?;
        let (width, height) = size_of(caller, whole)?;
        let points = |pixels: u32| ((pixels + self.scale / 2) / self.scale).max(1);
        let (width, height) = (points(width), points(height));
        for quality in ["80", "50", "20"] {
            let mut args: Vec<OsString> = words([
                "-s",
                "formatOptions",
                quality,
                "--resampleHeightWidth",
                &height.to_string(),
                &width.to_string(),
            ])
            .into();
            args.extend([whole.into(), "--out".into(), small.into()]);
            caller.call(Program::Sips, None, args, PICTURE)?;
            let jpeg = fs::read(small)?;
            if jpeg.len() <= most {
                if size_of(caller, small)? != (width, height) {
                    return Err(Unanswered::Failed {
                        code: None,
                        words: "its picture couldn't be made smaller".into(),
                    });
                }
                return Ok(Shot {
                    jpeg,
                    width,
                    height,
                });
            }
        }
        Err(Unanswered::Failed {
            code: None,
            words: "its picture is too large".into(),
        })
    }
}

fn log_name(number: u64) -> String {
    format!("/tmp/combine-test-{number}.log")
}

fn size_of(caller: &mut Caller<'_>, picture: &Path) -> Result<(u32, u32), Unanswered> {
    let mut args: Vec<OsString> = words(["-g", "pixelWidth", "-g", "pixelHeight"]).into();
    args.push(picture.into());
    let said = caller.call(Program::Sips, None, args, PICTURE)?;
    let side = |name: &str| {
        said.lines()
            .find_map(|line| line.trim().strip_prefix(name)?.trim().parse().ok())
    };
    match (side("pixelWidth:"), side("pixelHeight:")) {
        (Some(width), Some(height)) => Ok((width, height)),
        _ => Err(Unanswered::Failed {
            code: None,
            words: format!("sips can't read the picture: {said:?}"),
        }),
    }
}

/// Shuts down and deletes what is in a test's device set, and sees that nothing is left in it. All in
/// it is this test's, since nobody else knows the set. `made` is the ID that `create` printed.
pub fn clean_up(
    caller: &mut Caller<'_>,
    developer: &Path,
    set: &Path,
    made: &str,
) -> Result<(), String> {
    let simctl = Simctl { developer, set };
    let told = |what: &str, why: Unanswered| format!("simctl {what}: {}", tell(&why));
    let mut ids: Vec<String> = Vec::new();
    for (id, state) in simctl.phones(caller).map_err(|why| told("list", why))? {
        if !is_id(&id) {
            return Err(format!("simctl list gave {id:?} for an ID"));
        }
        if state != "Shutdown" {
            // One that is on its way down says no; the list below has the last word.
            let _ = simctl.call(caller, &words(["shutdown", &id]), END);
        }
        simctl
            .call(caller, &words(["delete", &id]), END)
            .map_err(|why| told("delete", why))?;
        ids.push(id);
    }
    let left = simctl.phones(caller).map_err(|why| told("list", why))?;
    if !left.is_empty() {
        return Err(format!("{} phones are still in its set", left.len()));
    }
    if is_id(made) && !ids.iter().any(|id| id == made) {
        ids.push(made.to_owned());
        if runs(caller, set, &ids)? {
            // Its folder was deleted, but the simulator may still know it.
            let _ = simctl.call(caller, &words(["shutdown", made]), END);
        }
    }
    // An empty set is no proof: somebody may have deleted the folder under a phone that runs.
    let end = Instant::now() + LEAVING;
    while runs(caller, set, &ids)? {
        if Instant::now() >= end {
            return Err(
                "its programs still run, and the simulator doesn't know it any more".into(),
            );
        }
        thread::sleep(AGAIN);
    }
    // `simctl delete` leaves a folder of logs, named by the ID.
    if let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
    {
        for id in ids {
            let _ = fs::remove_dir_all(home.join("Library/Logs/CoreSimulator").join(id));
        }
    }
    Ok(())
}

/// Whether a program runs whose command names one of the phones, or the set they are in.
pub fn runs(caller: &mut Caller<'_>, set: &Path, ids: &[String]) -> Result<bool, String> {
    let inside = format!("{}/", set.display());
    Ok(commands(caller)?.lines().any(|line| {
        line.contains(&inside) || names(line, set) || ids.iter().any(|id| line.contains(id))
    }))
}

/// Whether a call is under way in this set. The phone's own programs are none: they name what is in
/// it. Only two looks that find nothing say that there is none.
pub fn is_called(caller: &mut Caller<'_>, set: &Path) -> Result<bool, String> {
    let mut sees = || Ok(commands(caller)?.lines().any(|line| names(line, set)));
    if sees()? {
        return Ok(true);
    }
    thread::sleep(AGAIN);
    sees()
}

fn commands(caller: &mut Caller<'_>) -> Result<String, String> {
    caller
        .call(Program::Ps, None, ["-A", "-ww", "-o", "command="], LOOK)
        .map_err(|why| format!("ps: {}", tell(&why)))
}

/// Whether the command has the set itself as a word, as in `simctl --set <set> create`.
fn names(command: &str, set: &Path) -> bool {
    let set = set.display().to_string();
    command
        .match_indices(&set)
        .any(|(at, _)| matches!(command[at + set.len()..].chars().next(), None | Some(' ')))
}

/// For a log. What goes to the daemon has sentences of its own.
pub fn tell(why: &Unanswered) -> String {
    match why {
        Unanswered::Failed { code, words } => {
            let words = words.trim();
            let from = words.char_indices().rev().nth(499).map_or(0, |(at, _)| at);
            format!("failed ({code:?}): {}", &words[from..])
        }
        Unanswered::TooLong => "took too long".into(),
        Unanswered::BrokenOff => "was broken off".into(),
        Unanswered::Io(error) => error.to_string(),
    }
}
