//! One test: it answers the daemon until something ends it, and then takes everything away.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use combine_protocol::{
    TryAnswer, TryAsk, TryFailure, TryMissing, TrySaid, TryScheme, TryStep, TrySystem, TryXcode,
    TRY_LOG_PART, TRY_PICTURE_MAX,
};

use super::inbox::{self, Inbox, Outbox};
use super::{sweep, Limits};
use crate::folder::{self, Folder, NoApp};
use crate::run::{note, Program, Runner, Unanswered};
use crate::xcode::{tell, Caller, Lacks, NoXcode, Phone, Xcode};

const ASKING: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_millis(250);
const LAST_WORDS: u64 = 4096;
/// The most of somebody else's words in a sentence.
const WORDS_MAX: usize = 200;

struct Test {
    folder: Folder,
    runner: Runner,
    inbox: Inbox,
    out: Outbox,
    limits: Limits,
    phone: Option<Phone>,
    app: Option<App>,
    /// How many apps were opened: each has a log of its own.
    opened: u64,
    /// `simctl create` is still under way, so nobody can say yet what there is to delete.
    is_unknown: bool,
}

struct App {
    bundle: String,
    pid: u32,
    is_running: bool,
}

pub fn run(all: &Path, limits: Limits) -> ExitCode {
    let (inbox, out) = match inbox::open(limits.total, limits.write) {
        Ok(both) => both,
        Err(error) => {
            note(format_args!(
                "its standard input is no socket of the daemon: {error}"
            ));
            return ExitCode::from(super::USAGE);
        }
    };
    let made = Folder::make(all).and_then(|folder| Ok((Runner::new(folder.lock()?), folder)));
    let (runner, folder) = match made {
        Ok(made) => made,
        Err(error) => {
            note(format_args!("{}: {error}", all.display()));
            return ExitCode::FAILURE;
        }
    };
    let mut test = Test {
        folder,
        runner,
        inbox,
        out,
        limits,
        phone: None,
        app: None,
        opened: 0,
        is_unknown: false,
    };
    // Whatever goes wrong in here, the phone is taken away.
    let (why, stop) = catch_unwind(AssertUnwindSafe(|| test.serve()))
        .unwrap_or_else(|_| ("the helper has a fault".into(), None));
    test.end(&why, stop)
}

/// The start of somebody else's words.
fn short(words: &str) -> String {
    words.chars().take(WORDS_MAX).collect()
}

/// An answer that isn't what was asked for.
type Answer = Result<TryAnswer, TryAnswer>;

fn failed(code: TryFailure, say: impl Into<String>) -> TryAnswer {
    TryAnswer::Failed {
        code,
        say: say.into(),
        printed: None,
    }
}

fn missing(what: TryMissing, say: impl Into<String>) -> TryAnswer {
    TryAnswer::Missing {
        what,
        say: say.into(),
    }
}

fn lacks(lacks: &Lacks) -> TryAnswer {
    match lacks {
        Lacks::Mac => missing(TryMissing::Mac, "iPhone apps need a Mac, and this host runs Linux."),
        Lacks::Xcode => missing(
            TryMissing::Xcode,
            "Xcode isn't installed on this Mac. The command line tools alone have no simulator.",
        ),
        Lacks::FirstStart => missing(
            TryMissing::XcodeFirstStart,
            "Open Xcode once on this Mac, so that it can finish its setup.",
        ),
        Lacks::System => missing(
            TryMissing::System,
            "Xcode has no iOS yet. Get it in Xcode's settings, or with: xcodebuild -downloadPlatform iOS",
        ),
    }
}

/// What failed goes to the log; the answer has a sentence.
fn unanswered(what: &str, why: &Unanswered) -> TryAnswer {
    note(format_args!("{what}: {}", tell(why)));
    match why {
        Unanswered::TooLong => failed(TryFailure::NoAnswer, format!("{what} took too long.")),
        Unanswered::BrokenOff => failed(
            TryFailure::NoAnswer,
            format!("{what} was broken off: the test ends."),
        ),
        Unanswered::Failed { .. } | Unanswered::Io(_) => failed(
            TryFailure::XcodeFailed,
            format!("{what} failed. The test's log on this host says why."),
        ),
    }
}

/// Whether what was asked for may have happened, or may still. A call that somebody else ended, or that
/// gave words nobody can use, says as little as one that gave none.
fn is_unsure(why: &Unanswered) -> bool {
    !matches!(why, Unanswered::Failed { code: Some(_), .. })
}

impl Test {
    /// Answers until something ends the test. Why, and the number of the `stop` that did.
    fn serve(&mut self) -> (String, Option<u64>) {
        self.say(&TrySaid::Hello {
            version: env!("CARGO_PKG_VERSION").into(),
        });
        let begun = Instant::now();
        let (mut used, mut looked) = (begun, begun);
        loop {
            if let Some(request) = self.inbox.next(TICK) {
                let answer = self.answer(request.id, request.ask);
                // `stop` has the last answer, and breaks off this one.
                if let Some((answer, picture)) = answer {
                    self.out.answer(request.id, answer);
                    if let Some(jpeg) = picture {
                        self.out.picture(request.id, jpeg);
                    }
                }
                used = Instant::now();
            }
            self.look_at_reader();
            if let Some(end) = self.inbox.end.take() {
                return end;
            }
            if looked.elapsed() >= self.limits.look {
                looked = Instant::now();
                if let Some(why) = self.look_after() {
                    return (why, None);
                }
            }
            if used.elapsed() >= self.limits.idle {
                return ("nobody asked for anything for a while".into(), None);
            }
        }
    }

    /// Says something while a request is done. A daemon that doesn't read ends the test.
    fn say(&mut self, said: &TrySaid) {
        self.out.say(said);
        self.look_at_reader();
    }

    fn look_at_reader(&mut self) {
        if self.out.is_broken {
            self.inbox
                .end
                .get_or_insert(("the daemon doesn't read".into(), None));
        }
    }

    /// Takes everything away.
    fn end(mut self, why: &str, stop: Option<u64>) -> ExitCode {
        let why = short(why);
        note(format_args!("it ends: {why}"));
        if stop.is_none() {
            self.out.say(&TrySaid::Ending { why });
        }
        let Test {
            folder,
            runner,
            mut out,
            phone,
            is_unknown,
            ..
        } = self;
        // The clean-up has calls of its own.
        drop(runner);
        let result = if is_unknown {
            // The call goes on. It holds the lock, and `sweep` comes after it.
            let why = "simctl create gave no answer and may go on".to_owned();
            folder.keep(&why);
            Err(why)
        } else {
            sweep::take_away(folder, phone.as_ref().map(|phone| phone.id.as_str()))
                .inspect_err(|why| note(format_args!("{why}")))
        };
        match (result, stop) {
            (Ok(()), Some(id)) => out.answer(id, TryAnswer::Ended {}),
            (Ok(()), None) => {}
            (Err(_), Some(id)) => {
                out.answer(
                    id,
                    failed(
                        TryFailure::XcodeFailed,
                        "The phone couldn't be deleted yet. Combine tries again.",
                    ),
                );
                return ExitCode::FAILURE;
            }
            (Err(_), None) => return ExitCode::FAILURE,
        }
        ExitCode::SUCCESS
    }

    fn answer(&mut self, id: u64, ask: TryAsk) -> Option<(TryAnswer, Option<Vec<u8>>)> {
        let mut picture = None;
        let answer = match ask {
            TryAsk::Look {} => self.look(),
            TryAsk::Start { model, scheme } => self.start(id, model.as_deref(), scheme),
            TryAsk::Open { app, args } => self.open(Path::new(&app), &args),
            TryAsk::Picture {} => self.picture().map(|(answer, jpeg)| {
                picture = Some(jpeg);
                answer
            }),
            TryAsk::Log { from } => self.log(from),
            // The inbox keeps it for the end.
            TryAsk::Stop {} => return None,
        };
        Some((answer.unwrap_or_else(|no| no), picture))
    }

    /// Runs `what` with a caller, and the phone if there is one.
    fn with<T>(&mut self, what: impl FnOnce(&mut Caller<'_>, Option<&Phone>) -> T) -> T {
        let words = self.folder.logs();
        let inbox = &mut self.inbox;
        let mut break_off = || inbox.is_ending();
        let mut caller = Caller {
            runner: &mut self.runner,
            words: &words,
            break_off: &mut break_off,
        };
        what(&mut caller, self.phone.as_ref())
    }

    fn with_phone<T>(
        &mut self,
        say: &str,
        what: impl FnOnce(&mut Caller<'_>, &Phone) -> Result<T, Unanswered>,
    ) -> Result<T, TryAnswer> {
        self.with(|caller, phone| match phone {
            Some(phone) => what(caller, phone).map_err(|why| unanswered(say, &why)),
            None => Err(failed(
                TryFailure::NotNow,
                "There is no phone yet. Start one first.",
            )),
        })
    }

    fn find(&mut self) -> Result<(Xcode, u64), TryAnswer> {
        let set = self.folder.phones();
        self.with(|caller, _| {
            let xcode = Xcode::find(caller).map_err(|why| match why {
                NoXcode::Lacks(what) => lacks(&what),
                NoXcode::Unanswered(why) => unanswered("Asking Xcode", &why),
            })?;
            let args = ["-P".into(), "-k".into(), set.into_os_string()];
            let said = caller.call(Program::Df, None, args, ASKING);
            let free = said.map_err(|why| unanswered("Asking for the free space", &why))?;
            let free = free_bytes(&free)
                .ok_or_else(|| failed(TryFailure::XcodeFailed, "The free space isn't known."))?;
            Ok((xcode, free))
        })
    }

    fn look(&mut self) -> Answer {
        #[cfg(feature = "test-support")]
        assert!(
            std::env::var_os("COMBINE_TRY_FAULT").is_none() || self.phone.is_none(),
            "a test asked for a fault"
        );
        let (xcode, free_bytes) = self.find()?;
        let systems = xcode.systems.iter().map(|system| TrySystem {
            name: system.name.clone(),
            version: system.version.clone(),
            models: system.models(),
        });
        Ok(TryAnswer::Looked {
            systems: systems.collect(),
            xcode: TryXcode {
                path: xcode.developer.display().to_string(),
                version: xcode.version,
            },
            free_bytes,
        })
    }

    fn start(&mut self, id: u64, model: Option<&str>, scheme: Option<TryScheme>) -> Answer {
        if self.phone.is_some() {
            return Err(failed(
                TryFailure::NotNow,
                "This test has its phone already.",
            ));
        }
        let (xcode, free) = self.find()?;
        let Some(choice) = xcode.choose(model) else {
            let say = format!(
                "No {} can be made here. These can: {}.",
                short(model.unwrap_or("iPhone")),
                xcode.models().join(", ")
            );
            return Err(missing(TryMissing::Model, say));
        };
        if free < self.limits.free {
            let say = format!(
                "A simulated iPhone needs {} GB free, and this Mac has {}.",
                self.limits.free / 1_000_000_000,
                free / 1_000_000_000
            );
            return Err(missing(TryMissing::Space, say));
        }
        self.say(&TrySaid::Step {
            id,
            what: TryStep::Making,
        });
        let (set, made) = (self.folder.phones(), self.folder.made());
        let phone =
            self.with(|caller, _| Phone::make(caller, &xcode.developer, &set, &made, &choice));
        let phone = phone.map_err(|why| {
            // Where it couldn't even be called, there is nothing to wait for.
            self.is_unknown = is_unsure(&why) && !matches!(why, Unanswered::Io(_));
            self.inbox
                .end
                .get_or_insert(("simctl create gave no phone".into(), None));
            unanswered("Making the phone", &why)
        })?;
        let name = phone.id.clone();
        self.phone = Some(phone);
        self.say(&TrySaid::Step {
            id,
            what: TryStep::Starting,
        });
        let scheme = scheme.map(|scheme| match scheme {
            TryScheme::Light => "light",
            TryScheme::Dark => "dark",
        });
        if let Err(no) = self.with_phone("Starting the phone", |caller, phone| {
            phone.start(caller, scheme)
        }) {
            // One that didn't start is of no use, and a second try would meet it half way.
            self.inbox
                .end
                .get_or_insert(("its phone didn't start".into(), None));
            return Err(no);
        }
        Ok(TryAnswer::Started {
            phone: name,
            model: choice.model,
            system: choice.system,
        })
    }

    fn open(&mut self, app: &Path, args: &[String]) -> Answer {
        self.with_phone("Asking for the phone", |_, _| Ok(()))?;
        let inbox = &mut self.inbox;
        let bundle = folder::take(app, &self.folder.app(), &mut || inbox.is_ending());
        let bundle = bundle.map_err(|why| {
            let code = match &why {
                NoApp::BrokenOff => TryFailure::NoAnswer,
                NoApp::Unfit(_) => TryFailure::NoApp,
                NoApp::NotForSimulator => TryFailure::NotForSimulator,
            };
            failed(code, why.to_string())
        })?;
        if let Some(old) = &self.app {
            let (bundle, pid) = (old.bundle.clone(), old.pid);
            self.close(&bundle, Some(pid))?;
            self.app = None;
        }
        self.with_phone("Installing the app", |caller, phone| {
            phone.install(caller, &bundle.path)
        })?;
        self.opened += 1;
        let number = self.opened;
        let opened = self
            .with(|caller, phone| phone.map(|phone| phone.open(caller, &bundle.id, number, args)));
        let pid = match opened {
            Some(Ok(pid)) => pid,
            // `simctl launch` also says no where the app ended as it opened.
            Some(Err(why)) if !is_unsure(&why) => {
                note(format_args!("simctl launch {}", tell(&why)));
                return Err(self.app_ended("The app didn't open, or ended as it did."));
            }
            // It may run all the same, and nobody knows its process.
            Some(Err(why)) => {
                let _ = self.close(&bundle.id, None);
                return Err(unanswered("Opening the app", &why));
            }
            None => return Err(failed(TryFailure::NotNow, "There is no phone.")),
        };
        self.app = Some(App {
            bundle: bundle.id.clone(),
            pid,
            is_running: true,
        });
        let settled = Instant::now() + self.limits.settle;
        loop {
            if !self.with_phone("Asking for the app", |caller, phone| {
                phone.has_process(caller, pid)
            })? {
                self.app = None;
                return Err(self.app_ended("The app ended as it opened."));
            }
            if Instant::now() >= settled {
                break;
            }
            std::thread::sleep(TICK.min(self.limits.settle));
        }
        Ok(TryAnswer::Opened {
            bundle: bundle.id,
            built_at: bundle.built_at,
            sha256: bundle.sha256,
        })
    }

    /// Ends an app. Where that isn't sure the test ends, so that no app runs without anybody knowing.
    fn close(&mut self, bundle: &str, pid: Option<u32>) -> Result<(), TryAnswer> {
        let closed = self.with_phone("Closing the app", |caller, phone| {
            Ok(phone.close(caller, bundle)?
                || match pid {
                    Some(pid) => !phone.has_process(caller, pid)?,
                    None => false,
                })
        });
        if !matches!(closed, Ok(true)) {
            self.inbox
                .end
                .get_or_insert(("nobody knows whether its app still runs".into(), None));
        }
        match closed? {
            true => Ok(()),
            false => Err(failed(
                TryFailure::XcodeFailed,
                "The app that was open couldn't be closed, so the test ends.",
            )),
        }
    }

    fn app_ended(&self, say: &str) -> TryAnswer {
        let printed = self.read_log(None, LAST_WORDS).map(|(text, _, _)| text);
        TryAnswer::Failed {
            code: TryFailure::AppEnded,
            say: say.into(),
            printed,
        }
    }

    /// Whether the app runs. Says so to the daemon when it ended.
    fn look_at_app(&mut self) -> Result<bool, TryAnswer> {
        let Some(pid) = self
            .app
            .as_ref()
            .filter(|app| app.is_running)
            .map(|app| app.pid)
        else {
            return Ok(false);
        };
        let is_running = self.with_phone("Asking for the app", |caller, phone| {
            phone.has_process(caller, pid)
        })?;
        if !is_running {
            if let Some(app) = &mut self.app {
                app.is_running = false;
            }
            self.say(&TrySaid::AppEnded {});
        }
        Ok(is_running)
    }

    fn picture(&mut self) -> Result<(TryAnswer, Vec<u8>), TryAnswer> {
        let folder = self.folder.logs();
        let shot = self.with_phone("Taking the picture", |caller, phone| {
            phone.picture(caller, &folder, TRY_PICTURE_MAX)
        })?;
        let app_running = self.look_at_app()?;
        Ok((
            TryAnswer::Picture {
                width: shot.width,
                height: shot.height,
                app_running,
            },
            shot.jpeg,
        ))
    }

    fn log(&mut self, from: u64) -> Answer {
        if self.opened == 0 {
            return Err(failed(TryFailure::NotNow, "No app was opened yet."));
        }
        let (text, next, more) =
            self.read_log(Some(from), TRY_LOG_PART as u64)
                .unwrap_or((String::new(), from, false));
        Ok(TryAnswer::Log { text, next, more })
    }

    /// What the newest app printed, from a byte on, or its end. Where to go on, and whether there is more.
    fn read_log(&self, from: Option<u64>, most: u64) -> Option<(String, u64, bool)> {
        let path = self.phone.as_ref()?.log_path(self.opened);
        // The app can put anything in its place, and opening a pipe would wait for a writer.
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut file = File::open(path).ok()?;
        let length = file.metadata().ok()?.len();
        let from = from
            .unwrap_or_else(|| length.saturating_sub(most))
            .min(length);
        file.seek(SeekFrom::Start(from)).ok()?;
        let mut bytes = Vec::new();
        file.take(most).read_to_end(&mut bytes).ok()?;
        // A part ends before a letter that isn't whole.
        if from + (bytes.len() as u64) < length {
            if let Err(error) = std::str::from_utf8(&bytes) {
                if error.error_len().is_none() && error.valid_up_to() > 0 {
                    bytes.truncate(error.valid_up_to());
                }
            }
        }
        let next = from + bytes.len() as u64;
        Some((
            String::from_utf8_lossy(&bytes).into_owned(),
            next,
            next < length,
        ))
    }

    /// Now and then: why the test ends by itself, if it does.
    fn look_after(&mut self) -> Option<String> {
        if !self.folder.is_whole(&self.phone.as_ref()?.id) {
            return Some("its folder was deleted".into());
        }
        // One that gives no answer says nothing about the phone.
        if let Ok(false) = self.with_phone("Asking for the phone", |caller, phone| {
            phone.is_running(caller)
        }) {
            return Some("its phone doesn't run any more".into());
        }
        let _ = self.look_at_app();
        let printed = self.phone.as_ref()?.log_path(self.opened);
        if std::fs::metadata(printed).is_ok_and(|facts| facts.len() > self.limits.log) {
            return Some("its app printed too much".into());
        }
        None
    }
}

/// The fourth column of `df -P -k`.
fn free_bytes(said: &str) -> Option<u64> {
    let last = said.lines().last()?;
    let mut columns = last.split_whitespace();
    let at = columns.by_ref().position(|column| column.ends_with('%'))?;
    last.split_whitespace()
        .nth(at.checked_sub(1)?)?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_space_is_read() {
        let said = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 971350180 700000000 250000000 74% /System/Volumes/Data\n";
        assert_eq!(free_bytes(said), Some(256_000_000_000));
        // A file system's name may hold a space.
        assert_eq!(free_bytes("map auto_home 10 0 3 0% /home"), Some(3072));
        assert_eq!(free_bytes("nothing"), None);
    }
}
