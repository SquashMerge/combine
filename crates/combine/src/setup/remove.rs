//! What a removal of this Mac's Combine would take, and how it goes (#618).
//!
//! What is Combine's is told as for an update (`update.rs`), but each part may be missing: so a
//! removal that was interrupted is finished by the next one. herdr-core and all data stay.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;

use super::ask::ask;
use super::daemon::{self, Daemon};
use super::files::{compare, folder_problem, is_there, State, STARTERS};
use super::run::{sync_dir, PAUSE};
use super::update::{self, changed, file_hash, Age, Files, Version};
use super::{
    core, elsewhere, service, Finding, Kind, Places, Plan, Step, AGENTS, APP_DATA, LOCK, MARKER,
    PROGRAMS,
};

/// Our notes in the app's data folder: that a setup began, and an update.
const NOTES: [&str; 2] = [MARKER, update::NOTE];
/// The notices of an installation by hand with the guide.
const NOTICES: &str = ".local/share/doc/combined";

/// What of Combine is on this Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Removal {
    /// Where the daemon listens. The app finds its entries by this and by the plan's host ID, if
    /// there is one.
    pub socket: PathBuf,
    pub files: Files,
    pub service_loaded: bool,
    pub service_file: bool,
    pub notes: Vec<&'static str>,
}

/// Looks at this Mac and says what a removal would do. It writes nothing.
pub fn plan(mac: &Places) -> Plan {
    #[cfg(feature = "test-support")]
    mac.refuse_this_mac();
    look(mac, false)
}

/// The plan. `holding` says that the caller holds `install-cli`'s lock.
pub(super) fn look(mac: &Places, holding: bool) -> Plan {
    decide(mac, holding).identified()
}

fn decide(mac: &Places, holding: bool) -> Plan {
    let stop = |code, text: &str| Plan::stop(mac, vec![Finding::new(code, text)]);
    if !mac.target.ends_with("-apple-darwin") {
        return stop("not_a_mac", "The app removes Combine only from a Mac");
    }
    if !holding && is_there(&mac.bin().join(LOCK)) {
        return Plan::locked(mac);
    }
    let (Some(ours), Ok(archive)) = (Version::of(mac), update::files(&mac.release)) else {
        return stop("archive", "the unpacked daemon archive isn't whole");
    };
    let files = match update::files(&mac.bin()) {
        Ok(files) => files,
        Err(finding) => return Plan::stop(mac, vec![finding]),
    };
    let (mut found, mut unclear) = (Vec::new(), Vec::new());

    let mut versions = Vec::new();
    for (name, hash) in PROGRAMS.into_iter().zip([&files.combined, &files.combine]) {
        if hash.is_some() {
            match update::version_of(mac, name) {
                Ok(version) => versions.push(version),
                Err(why) => found.push(Finding::new("not_ours", why)),
            }
        }
    }
    let starters = files.starters.as_ref();
    if starters.is_some_and(|tree| !update::is_known(mac, &archive, tree)) {
        let at = mac.bin().join(STARTERS);
        let at = at.display();
        // A later release's aren't known here.
        let is_newer = |version: &Version| version.age(ours) == Age::Newer;
        found.push(if versions.iter().any(is_newer) {
            let text = format!("Combine on this Mac is newer than this app, which can't tell {at}");
            Finding::new("newer", text)
        } else {
            Finding::new("not_ours", format!("{at} isn't a release's as it is"))
        });
    }
    match core::shell_path(mac) {
        Ok(on_path) => {
            for path in elsewhere(mac, on_path) {
                let text = format!("{} is there too", path.display());
                found.push(Finding::new("not_ours", text));
            }
        }
        Err(why) => unclear.push(why),
    }
    for below in [".local/bin", AGENTS, APP_DATA] {
        let problem = folder_problem(&mac.home, below, mac.uid);
        found.extend(problem.map(|text| Finding::new("folder", text)));
    }
    let mut notes = Vec::new();
    for name in NOTES {
        match update::version_noted(&note(mac, name)) {
            Ok(None) => {}
            Ok(Some(_)) => notes.push(name),
            Err(at) => {
                let text = format!("{at} isn't Combine's note that a setup or an update began");
                found.push(Finding::new("note", text));
            }
        }
    }

    let (daemon, more) = daemon::look_closer(mac);
    if let Daemon::Unclear(why) = &daemon {
        unclear.push(why.clone());
    }
    let service_file = update::service_file(mac, &mut found, &mut unclear) == State::Same;
    let mut service_loaded = false;
    match service::job(mac) {
        Ok(Some(job)) if !job.is_stock(mac) => found.push(update::other_job()),
        Ok(job) => {
            service_loaded = job.is_some();
            let pid = job.and_then(|job| job.pid);
            update::is_of_the_job(more.as_ref(), pid, &mut found, &mut unclear);
        }
        Err(why) => unclear.push(why),
    }
    let host = update::host(mac, &daemon, &mut found, &mut unclear);
    let socket = daemon::socket_of(&mac.home).unwrap_or_default();

    let installed = versions.iter().map(|version| version.numbers).min();
    let installed = installed.map(|[a, b, c]| format!("{a}.{b}.{c}"));
    unclear.dedup();
    let unclear = unclear.into_iter().map(|why| Finding::new("unclear", why));
    found.extend(unclear);
    if !found.is_empty() {
        return Plan {
            installed,
            ..Plan::stop(mac, found)
        };
    }

    let has_files = files.combined.is_some() || files.combine.is_some() || files.starters.is_some();
    let mut steps = vec![Step::Host];
    if service_loaded || service_file {
        steps.push(Step::RemoveService);
    }
    if has_files || !notes.is_empty() {
        steps.push(Step::RemovePrograms);
    }
    if steps.len() == 1 {
        return Plan {
            host,
            ..Plan::new(mac, Kind::NotInstalled, Vec::new(), left(mac))
        };
    }
    Plan {
        host,
        installed,
        removal: Some(Removal {
            socket,
            files,
            service_loaded,
            service_file,
            notes,
        }),
        ..Plan::new(mac, Kind::Remove, steps, Vec::new())
    }
}

fn note(mac: &Places, name: &str) -> PathBuf {
    mac.home.join(APP_DATA).join(name)
}

/// What a removal leaves and the user may want to know of: what an interrupted run left, the
/// notices of an installation by hand, and a `daemon.json`, with which a setup refuses this Mac.
pub(super) fn left(mac: &Places) -> Vec<Finding> {
    let mut paths = Vec::new();
    for (below, start, end) in [
        (".local/bin", ".combine-install.", ""),
        (AGENTS, ".combine-setup.", ".tmp"),
        (APP_DATA, ".combine-setup.", ".tmp"),
    ] {
        let entries = fs::read_dir(mac.home.join(below)).into_iter().flatten();
        paths.extend(entries.flatten().map(|entry| entry.path()).filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name != LOCK && name.starts_with(start) && name.ends_with(end)
        }));
    }
    paths.sort();
    let notices = mac.home.join(NOTICES);
    paths.extend(is_there(&notices).then_some(notices));
    let mut found = Vec::new();
    for path in paths {
        let text = format!("{} is left of an installation", path.display());
        let command = format!("rm -r {}", core::quoted(&path));
        found.push(Finding::new("left", text).with(Some(command)));
    }
    let config = crate::socket::default_config_path(Some(&mac.home)).expect("there is a home");
    if is_there(&config) {
        let text = format!(
            "{} stays. With it, this Mac is set up again only by hand, not from the app",
            config.display()
        );
        found.push(Finding::new("daemon_config", text));
    }
    found
}

/// Whether the process `pid` is gone.
fn is_gone(mac: &Places, pid: u32) -> Result<bool, String> {
    let pid = pid.to_string();
    let args = ["-p", &pid, "-o", "pid="];
    let answer = ask(&mac.ps, None, &args, &mac.env, &mac.home, mac.limit)?;
    match (answer.code, answer.out.trim()) {
        (Some(1), "") => Ok(true),
        (Some(0), found) if found == pid => Ok(false),
        _ => Err("ps didn't say whether its process still runs".to_owned()),
    }
}

/// Has launchd stop our job and forget it, and waits until its process is gone. The error also says
/// whether it may still be stopping.
pub(super) fn stop_service(mac: &Places) -> Result<(), (String, bool)> {
    let not_ours = || {
        (
            "The background service changed; look again".to_owned(),
            false,
        )
    };
    let mut pid = match service::job(mac).map_err(|why| (why, false))? {
        None => return Ok(()),
        Some(job) if job.is_stock(mac) => job.pid,
        Some(_) => return Err(not_ours()),
    };
    let target = format!("gui/{}/{}", mac.uid, service::LABEL);
    let args = ["bootout", &target];
    let told = Instant::now();
    // It may wait for the job's end itself. Whether it worked shows below.
    let _ = ask(
        &mac.launchctl,
        None,
        &args,
        &mac.env,
        &mac.home,
        mac.stop_limit,
    );
    loop {
        let why = match service::job(mac) {
            Ok(None) => match pid.map_or(Ok(true), |pid| is_gone(mac, pid)) {
                Ok(true) => return Ok(()),
                Ok(false) => "its process still runs".to_owned(),
                Err(why) => why,
            },
            Ok(Some(job)) if !job.is_stock(mac) => return Err(not_ours()),
            Ok(Some(job)) => {
                pid = job.pid.or(pid);
                "launchd still has it".to_owned()
            }
            Err(why) => why,
        };
        if told.elapsed() >= mac.stop_limit {
            let text = format!(
                "The background service didn't stop within {} s: {why}. Nothing was deleted. Look \
                 again, or restart this Mac first",
                mac.stop_limit.as_secs()
            );
            return Err((text, true));
        }
        std::thread::sleep(PAUSE);
    }
}

fn failed(path: &Path, error: io::Error) -> String {
    format!("{} can't be deleted: {error}", path.display())
}

/// Deletes the file at `path`, which is `state` compared with the plan. One that is gone by now is
/// no error.
fn delete(path: &Path, state: State) -> Result<(), String> {
    match state {
        State::Missing => Ok(()),
        State::Same => fs::remove_file(path).map_err(|error| failed(path, error)),
        State::Other => Err(changed(path)),
    }
}

/// Has the deletions in `dir` last, if it is there.
fn sync(dir: &Path) -> Result<(), String> {
    match sync_dir(dir) {
        Err(error) if is_there(dir) => Err(failed(dir, error)),
        _ => Ok(()),
    }
}

pub(super) fn delete_service_file(mac: &Places) -> Result<(), String> {
    let file = mac.service_file();
    let text = mac.service_text().map_err(|error| failed(&file, error))?;
    delete(&file, compare(&file, text.as_bytes(), false))?;
    sync(&mac.home.join(AGENTS))
}

/// Deletes the programs, the starters and last our notes, each only as the plan saw it.
pub(super) fn delete_programs(mac: &Places, removal: &Removal) -> Result<(), String> {
    let bin = mac.bin();
    let files = &removal.files;
    for (name, old) in PROGRAMS.into_iter().zip([&files.combined, &files.combine]) {
        let path = bin.join(name);
        let state = match file_hash(&path) {
            Ok(None) => State::Missing,
            Ok(now) if now == *old => State::Same,
            _ => State::Other,
        };
        delete(&path, state)?;
    }
    delete_starters(&bin, files.starters.as_deref())?;
    sync(&bin)?;
    for name in NOTES {
        let path = note(mac, name);
        let state = match update::version_noted(&path) {
            Ok(None) => State::Missing,
            Ok(Some(_)) if removal.notes.contains(&name) => State::Same,
            _ => State::Other,
        };
        delete(&path, state)?;
    }
    sync(&mac.home.join(APP_DATA))
}

/// The starters get another name first, so that half of them never stand in their place.
fn delete_starters(bin: &Path, old: Option<&str>) -> Result<(), String> {
    let place = bin.join(STARTERS);
    if !is_there(&place) {
        return Ok(());
    }
    let old = old.ok_or_else(|| changed(&place))?;
    let aside = (0..100)
        .map(|number| bin.join(format!(".combine-install.{}-{number}", std::process::id())))
        .find(|path| !is_there(path))
        .ok_or_else(|| format!("too much is left in {}", bin.display()))?;
    update::take_away(&place, &aside, old)?;
    fs::remove_dir_all(&aside).map_err(|error| failed(&aside, error))
}
