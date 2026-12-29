//! Whether WebKit's own sandbox works here. Where it can't start, asking for it ends the program
//! that asks, so it is asked for in one of its own first: this program again, with an argument only
//! for that. It is the same program, from the same package and under the same rules of the system.
//! Unless a page is shown to run in a sandbox there, pages go without, and their tiles say so.

use std::cell::Cell;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gtk::{gio, glib};
use webkit2gtk::{LoadEvent, WebContext, WebContextExt, WebView, WebViewExt};

use super::border::caught;

/// The argument the program is started again with.
pub const TRIAL: &str = "--try-the-sandbox-of-web-pages";
/// How long the trial may take. Then it counts as failed.
pub const TIME: Duration = Duration::from_secs(10);

const LOADED_WITHOUT: i32 = 3;
const NOT_LOADED: i32 = 4;

/// What the trial said, for as long as this program runs.
static WORKS: OnceLock<bool> = OnceLock::new();

/// Calls `then` once it is known whether the sandbox works. The first call has it tried, away from
/// the main thread, on which this is to be called. An app that opens no page never tries it.
pub fn when_known(then: impl FnOnce() + 'static) {
    if WORKS.get().is_some() {
        return then();
    }
    glib::spawn_future_local(async {
        // When that fails it isn't known to work, and pages go without.
        let _ = gio::spawn_blocking(|| WORKS.get_or_init(works)).await;
        then();
    });
}

/// Whether pages have the sandbox.
pub fn is_on() -> bool {
    WORKS.get() == Some(&true)
}

fn works() -> bool {
    let tried = tried(Command::new("/proc/self/exe"), TIME);
    if tried != Tried::Works {
        eprintln!("web pages go without WebKit's sandbox, which doesn't work here: {tried:?}");
    }
    tried == Tried::Works
}

/// What became of the trial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tried {
    /// A page loaded, and its process has files of its own.
    Works,
    /// A page loaded, and its process has the files everybody has.
    Without,
    /// No page loaded, though the program lived.
    NotLoaded,
    /// The program was ended by this signal, as WebKit does where it can't start its sandbox.
    Killed(i32),
    /// The program said nothing in time, and was ended.
    Silent,
    /// The program couldn't be started, or ended in another way.
    Failed,
}

/// Starts `trial`, which is this program, and waits for what becomes of it, `time` at most.
pub fn tried(mut trial: Command, time: Duration) -> Tried {
    trial.arg(TRIAL).stdin(Stdio::null()).stdout(Stdio::null());
    // A group of its own, so that what it started ends with it.
    trial.process_group(0);
    match trial.spawn() {
        Ok(mut trial) => match ended(&mut trial, time) {
            Ok(Some(status)) => what(status),
            Ok(None) => Tried::Silent,
            Err(_) => Tried::Failed,
        },
        Err(_) => Tried::Failed,
    }
}

fn what(status: ExitStatus) -> Tried {
    match (status.code(), status.signal()) {
        (Some(0), _) => Tried::Works,
        (Some(LOADED_WITHOUT), _) => Tried::Without,
        (Some(NOT_LOADED), _) => Tried::NotLoaded,
        (_, Some(signal)) => Tried::Killed(signal),
        _ => Tried::Failed,
    }
}

/// How `trial` ended, or None when it had to be ended. Its group is gone in any case.
fn ended(trial: &mut Child, time: Duration) -> io::Result<Option<ExitStatus>> {
    let until = Instant::now() + time;
    let in_time = loop {
        if has_ended(trial)? {
            break true;
        }
        if Instant::now() >= until {
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Ok(group) = i32::try_from(trial.id()) {
        // SAFETY: a call with two numbers. The group is the one made for the trial: its number is
        // the trial's, which nobody else gets before the trial is waited for, below.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    let status = trial.wait()?;
    Ok(in_time.then_some(status))
}

/// Whether `trial` has ended. It is still to be waited for then.
fn has_ended(trial: &Child) -> io::Result<bool> {
    // SAFETY: a struct of numbers, for which zeros are good, and a call that fills it and keeps no
    // pointer to it. It leaves the number 0 when there is nothing to tell.
    unsafe {
        let mut told: libc::siginfo_t = std::mem::zeroed();
        let how = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        if libc::waitid(libc::P_PID, trial.id(), &raw mut told, how) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(told.si_pid() != 0)
    }
}

/// Runs the trial and ends the program, if it was started for that. To be called before anything
/// else: it opens no window, speaks to no host and reads none of Combine's files.
pub fn try_if_asked() {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == TRIAL) {
        std::process::exit(caught(trial).unwrap_or(NOT_LOADED));
    }
}

fn trial() -> i32 {
    // Its end by a signal is expected, and is nothing to keep a dump of or to tell the user: with
    // the limit 1 the system makes none and starts no program that would. The alarm ends it when
    // nobody waits for it any more.
    let none = libc::rlimit {
        rlim_cur: 1,
        rlim_max: 1,
    };
    // SAFETY: plain calls, one of them with a struct that lives until it returns.
    unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &raw const none);
        libc::alarm(2 * u32::try_from(TIME.as_secs()).unwrap_or(10));
    }
    if gtk::init().is_err() {
        return NOT_LOADED;
    }
    let context = WebContext::new_ephemeral();
    context.set_sandbox_enabled(true);
    let web = WebView::builder().web_context(&context).build();
    thread_local!(static SAYS: Cell<i32> = const { Cell::new(NOT_LOADED) });
    web.connect_load_changed(|_, event| {
        if event == LoadEvent::Finished {
            let own = caught(has_own_files).unwrap_or(false);
            SAYS.set(if own { 0 } else { LOADED_WITHOUT });
            gtk::main_quit();
        }
    });
    web.connect_web_process_terminated(|_, _| {
        SAYS.set(NOT_LOADED);
        glib::idle_add_local_once(gtk::main_quit);
    });
    web.load_html("<!doctype html>", None);
    gtk::main();
    SAYS.get()
}

/// Whether the process that has the page has a mount namespace that isn't this program's.
fn has_own_files() -> bool {
    let files = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/mnt")).ok();
    let (Some(ours), Some(pages)) = (files("self"), page_process().and_then(|pid| files(&pid)))
    else {
        return false;
    };
    ours != pages
}

/// The number of the page's process, somewhere below this one.
fn page_process() -> Option<String> {
    let own = std::process::id().to_string();
    let entries = std::fs::read_dir("/proc").ok()?;
    let all: Vec<(String, String, String)> = entries
        .filter_map(|entry| {
            let pid = entry.ok()?.file_name().into_string().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // A name can have spaces and brackets.
            let (before, after) = stat.rsplit_once(')')?;
            let name = before.split_once('(')?.1.to_owned();
            let parent = after.split_whitespace().nth(1)?.to_owned();
            Some((pid, name, parent))
        })
        .collect();
    let is_below = |pid: &str| {
        let mut at = pid.to_owned();
        for _ in 0..16 {
            let Some((_, _, parent)) = all.iter().find(|(pid, _, _)| *pid == at) else {
                return false;
            };
            if *parent == own {
                return true;
            }
            at.clone_from(parent);
        }
        false
    };
    // The system keeps 15 letters of a name.
    let mut pages = all.iter().filter(|(_, name, _)| name == "WebKitWebProces");
    pages
        .find(|(pid, _, _)| is_below(pid))
        .map(|(pid, _, _)| pid.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(does: &str) -> Command {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", does]);
        shell
    }

    #[test]
    fn each_end_of_the_trial_is_told_from_the_others() {
        let long = Duration::from_secs(60);
        for (does, tells) in [
            ("exit 0", Tried::Works),
            ("exit 3", Tried::Without),
            ("exit 4", Tried::NotLoaded),
            ("exit 1", Tried::Failed),
            ("kill -TRAP $$", Tried::Killed(libc::SIGTRAP)),
        ] {
            assert_eq!(tried(shell(does), long), tells, "{does}");
        }
        assert_eq!(tried(Command::new("/no/such/program"), long), Tried::Failed);
    }

    #[test]
    fn a_trial_ends_with_all_it_started() {
        // One that says nothing, and one that leaves something behind.
        for (then, tells) in [("wait", Tried::Silent), ("exit 0", Tried::Works)] {
            let folder = combined::testing::ShortTempDir::new();
            let file = folder.path().join("started");
            let mut trial = shell(&format!("sleep 600 & echo $! >\"$STARTED\"; {then}"));
            trial.env("STARTED", &file);
            let time = Duration::from_secs(if tells == Tried::Silent { 1 } else { 60 });
            let began = Instant::now();
            assert_eq!(tried(trial, time), tells);
            assert!(began.elapsed() < Duration::from_secs(30));
            let started = std::fs::read_to_string(&file).expect("it started one");
            let stat = format!("/proc/{}/stat", started.trim());
            // One that ended may still be listed until it is waited for.
            let runs = || std::fs::read_to_string(&stat).is_ok_and(|stat| !stat.contains(") Z "));
            let until = Instant::now() + Duration::from_secs(10);
            while runs() {
                assert!(Instant::now() < until, "it still runs");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
