//! What a removal of this Mac's Combine would take, and how it goes (#618).
//!
//! What is Combine's is told as for an update (`update.rs`), but each part may be missing: so a
//! removal that was interrupted is finished by the next one. herdr-core and all data stay.

use std::fs;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::ask::ask;
use super::daemon::{self, Daemon};
use super::files::{compare, file_id, folder_problem, is_there, State, STARTERS};
use super::run::{sync_dir, PAUSE};
use super::update::{self, changed, file_hash, hash_of, Age, Files, Version};
use super::{
    core, elsewhere, service, Finding, Kind, Places, Plan, Step, AGENTS, APP_DATA, LOCK, MARKER,
    PROGRAMS,
};

/// Our notes, each with its folder: that a setup began, and an update, and the daemon's for outside
/// clients. The last one's folder is the user's, who may keep it elsewhere behind a link.
const NOTES: [(&str, &str); 3] = [
    (APP_DATA, MARKER),
    (APP_DATA, update::NOTE),
    (CONFIG, CLIENT_NOTE),
];
const CONFIG: &str = ".config/combine";
const CLIENT_NOTE: &str = "client.json";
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
    pub notes: Vec<Note>,
    /// The process of an installed `combined` that isn't the loaded job's: one that still ends after launchd
    /// forgot it, or that was started by hand. The run waits for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub still_runs: Option<u32>,
}

/// One of our own notes, as the plan saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    name: &'static str,
    hash: String,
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
    // First, since programs in them are asked below.
    let folders = folder_problems(mac);
    if !folders.is_empty() {
        return Plan::stop(mac, folders);
    }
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
    let mut notes = Vec::new();
    for (dir, name) in NOTES {
        let path = mac.home.join(dir).join(name);
        let is_ours = name == CLIENT_NOTE || update::version_noted(&path).is_ok();
        match note_hash(&path, name) {
            Ok(None) => {}
            Ok(Some(hash)) if is_ours => notes.push(Note { name, hash }),
            _ => {
                let text = format!("{} isn't a note of Combine's", path.display());
                found.push(Finding::new("note", text));
            }
        }
    }

    let (daemon, more) = daemon::look_closer(mac);
    if let Daemon::Unclear(why) = &daemon {
        unclear.push(why.clone());
    }
    let service_file = update::service_file(mac, &mut found, &mut unclear) == State::Same;
    let (mut service_loaded, mut still_runs) = (false, None);
    match service::job(mac) {
        Ok(Some(job)) if !job.is_stock(mac) => found.push(update::other_job()),
        Ok(job) => {
            service_loaded = job.is_some();
            let pid = job.and_then(|job| job.pid);
            update::is_of_the_job(more.as_ref(), pid, &mut found, &mut unclear);
            match running(mac) {
                Ok(pids) => still_runs = pids.into_iter().find(|other| Some(*other) != pid),
                Err(why) => unclear.push(why),
            }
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
    if let (1, Some(pid)) = (steps.len(), still_runs) {
        let text = format!(
            "Combine's files are gone, but a daemon of Combine still runs or is still ending \
             (process {pid}). Look again in a moment, or restart this Mac"
        );
        return Plan {
            host,
            ..stop("still_ending", &text)
        };
    }
    let removal = Some(Removal {
        socket,
        files,
        service_loaded,
        service_file,
        notes,
        still_runs,
    });
    if steps.len() == 1 {
        // With it the app finds an entry that was left in its list.
        return Plan {
            host,
            removal,
            ..Plan::new(mac, Kind::NotInstalled, Vec::new(), left(mac))
        };
    }
    Plan {
        host,
        installed,
        removal,
        ..Plan::new(mac, Kind::Remove, steps, Vec::new())
    }
}

/// What is wrong with the folders that something is deleted in. A link in the place of one would lead
/// to other files.
fn folder_problems(mac: &Places) -> Vec<Finding> {
    let folders = [".local/bin", AGENTS, APP_DATA].into_iter();
    let problems = folders.filter_map(|below| folder_problem(&mac.home, below, mac.uid));
    problems.map(|text| Finding::new("folder", text)).collect()
}

/// What a daemon writes for outside clients, and nothing more.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientNote {
    version: u32,
    program: String,
}

/// The hash of the note `name` at `path`, if one is there.
fn note_hash(path: &Path, name: &str) -> io::Result<Option<String>> {
    match name {
        CLIENT_NOTE => client_note(path),
        _ => file_hash(path),
    }
}

/// The hash of the daemon's note for outside clients at `path`, if one is there. The folder is the
/// user's, so a file that isn't just as a daemon writes it is an error.
fn client_note(path: &Path) -> io::Result<Option<String>> {
    const MAX: u64 = 4096;
    let other = || io::Error::from(ErrorKind::InvalidData);
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        // Never opened otherwise: a pipe would hold this up.
        meta => meta?.is_file().then_some(()).ok_or_else(other)?,
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX + 1)
        .read_to_end(&mut bytes)?;
    let note: ClientNote = serde_json::from_slice(&bytes)?;
    let program = &note.program;
    // A list of the two values would be read too.
    let is_ours = bytes.first() == Some(&b'{')
        && bytes.len() as u64 <= MAX
        && note.version == 1
        && Path::new(program).is_absolute()
        && !program.contains(char::is_control);
    is_ours.then(|| Some(hash_of(&bytes))).ok_or_else(other)
}

/// What a removal leaves and the user may want to know of: what an interrupted run may have left, the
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
    // Only by their names, so nothing says to delete them.
    let texts = paths.iter().map(|path| {
        let at = path.display();
        format!("{at} may be left of an interrupted installation")
    });
    let notices = mac.home.join(NOTICES);
    let notices = is_there(&notices).then(|| {
        let at = notices.display();
        format!("{at} may be left of an installation by hand")
    });
    let texts = texts.chain(notices);
    let mut found: Vec<_> = texts.map(|text| Finding::new("left", text)).collect();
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

/// Which file a process runs, `ESRCH` when it is gone. The program gives this, as it does
/// [`daemon::PeerPid`].
pub type ProgramOf = fn(u32) -> io::Result<PathBuf>;

/// The user's processes that serve from the installed `combined`, whatever launchd knows of them: a
/// daemon may go on for a while after its job and its socket are gone. `ps` has only how each was
/// started, so its file is asked for. A `combined connect` of another computer has no data to write,
/// and doesn't count.
pub fn running(mac: &Places) -> Result<Vec<u32>, String> {
    let args = ["-x", "-ww", "-o", "pid=,args="];
    let mut env = mac.env.clone();
    // Without it a path's letters beyond ASCII are written in another way.
    env.push(("LC_ALL".into(), "en_US.UTF-8".into()));
    let answer = ask(&mac.ps, None, &args, &env, &mac.home, mac.limit)?;
    let unclear = "ps didn't say which programs run";
    // It lists at least itself.
    if answer.code != Some(0) || answer.out.trim().is_empty() {
        return Err(unclear.to_owned());
    }
    let installed = file_id(&mac.bin().join("combined")).ok();
    let mut found = Vec::new();
    for line in answer.out.lines() {
        let (pid, args) = line.trim_start().split_once(' ').ok_or(unclear)?;
        if !args.split(' ').any(|word| word == "serve") {
            continue;
        }
        let pid = pid.parse().map_err(|_| unclear)?;
        let program = (mac.program_of)(pid);
        if matches!(&program, Err(error) if error.raw_os_error() == Some(libc::ESRCH)) {
            continue;
        }
        let is_ours = match program.and_then(|path| file_id(&path)) {
            Ok(id) => Some(id) == installed,
            // Such as one that goes on after its file was deleted.
            Err(_) => args.contains("combined"),
        };
        if is_ours {
            found.push(pid);
        }
    }
    Ok(found)
}

/// Has launchd stop our job and forget it if `is_planned`, and waits until no daemon of Combine is
/// left, also one that launchd forgot before. The error also says whether it may still be stopping.
pub(super) fn stop_service(mac: &Places, is_planned: bool) -> Result<(), (String, bool)> {
    let not_ours = || {
        (
            "The background service changed; look again".to_owned(),
            false,
        )
    };
    let told = Instant::now();
    match service::job(mac).map_err(|why| (why, false))? {
        None => {}
        Some(job) if is_planned && job.is_stock(mac) => {
            let target = format!("gui/{}/{}", mac.uid, service::LABEL);
            let args = ["bootout", &target];
            let (env, home) = (&mac.env, &mac.home);
            // It may wait for the job's end itself. Whether it worked shows below.
            let _ = ask(&mac.launchctl, None, &args, env, home, mac.stop_limit);
        }
        Some(_) => return Err(not_ours()),
    }
    loop {
        let why = match service::job(mac) {
            Ok(None) => match running(mac).as_deref() {
                Ok([]) => return Ok(()),
                Ok([pid, ..]) => format!("A daemon of Combine still runs (process {pid})"),
                Err(why) => why.clone(),
            },
            Ok(Some(job)) if !job.is_stock(mac) => return Err(not_ours()),
            Ok(Some(_)) => "launchd still has the background service".to_owned(),
            Err(why) => why,
        };
        if told.elapsed() >= mac.stop_limit {
            let text = format!(
                "{why}, also after {} s. No program was deleted. Look again, or restart this Mac \
                 first",
                mac.stop_limit.as_secs()
            );
            return Err((text, true));
        }
        std::thread::sleep(PAUSE);
    }
}

/// The folders once more, right before something in them is deleted.
fn check_folders(mac: &Places) -> Result<(), String> {
    let problem = folder_problems(mac).into_iter().next();
    problem.map_or(Ok(()), |finding| Err(finding.text))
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
    check_folders(mac)?;
    let file = mac.service_file();
    let text = mac.service_text().map_err(|error| failed(&file, error))?;
    delete(&file, compare(&file, text.as_bytes(), false))?;
    sync(&mac.home.join(AGENTS))
}

/// Deletes the programs, the starters and last our notes, each only as the plan saw it.
pub(super) fn delete_programs(mac: &Places, removal: &Removal) -> Result<(), String> {
    check_folders(mac)?;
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
    for (dir, name) in NOTES {
        let path = mac.home.join(dir).join(name);
        delete(&path, note_state(&path, name, &removal.notes))?;
    }
    sync(&mac.home.join(APP_DATA))?;
    sync(&mac.home.join(CONFIG))
}

/// The note `name` at `path` compared with those of the plan.
fn note_state(path: &Path, name: &'static str, notes: &[Note]) -> State {
    match note_hash(path, name) {
        Ok(None) => State::Missing,
        Ok(Some(hash)) => match notes.contains(&Note { name, hash }) {
            true => State::Same,
            false => State::Other,
        },
        Err(_) => State::Other,
    }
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

#[cfg(test)]
mod tests {
    use combined::testing::ShortTempDir;

    use super::*;

    /// Another file may have come there since the plan. It is read no further than a note can be,
    /// so one that is longer is never the plan's, though its hash is.
    #[test]
    fn the_last_look_reads_no_more_than_a_note() {
        let scratch = ShortTempDir::new();
        let path = scratch.path().join(CLIENT_NOTE);
        let state = |len: usize| {
            let rest = len - r#"{"version":1,"program":"/"}"#.len();
            let text = format!(r#"{{"version":1,"program":"/{}"}}"#, "x".repeat(rest));
            fs::write(&path, &text).unwrap();
            let (name, hash) = (CLIENT_NOTE, hash_of(text.as_bytes()));
            note_state(&path, name, &[Note { name, hash }])
        };
        assert!(matches!(state(4096), State::Same));
        assert!(matches!(state(4097), State::Other));
    }
}
