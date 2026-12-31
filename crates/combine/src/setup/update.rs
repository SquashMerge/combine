//! What an update of this Mac's Combine to the archive's would do (#618), and the exchange of its
//! files.
//!
//! No record says what a setup put here, so everything is recognised anew by what it is, and an
//! installation by hand with the guide's paths counts too. What isn't recognised stops the plan.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use combine_protocol::PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ask::ask;
use super::core::{self, Core};
use super::daemon::{self, Daemon};
use super::files::{compare, folder_problem, is_there, State, STARTERS};
use super::{
    elsewhere, service, wrong_architecture, Finding, HerdrCore, Host, Kind, Places, Plan, Step,
    AGENTS, APP_DATA, LOCK, PROGRAMS,
};

/// How a Mach-O program begins: for one processor, or for several.
pub const MACH_O: [[u8; 4]; 2] = [[0xcf, 0xfa, 0xed, 0xfe], [0xca, 0xfe, 0xba, 0xbe]];
/// The starter trees of 0.1.0, and of 0.2.0 to 0.3.0.
pub const STARTERS_OF_RELEASES: [&str; 2] = [
    "cea07966583e7b01aeb9dde2772d504f994cba04e7988b5f76115c85f74926da",
    "d3cd6e20dbaa40d452428f086b00bdd9c1ce4565dcc1e1ca11eecda025a5859e",
];
/// The file that says an update began, in the app's data folder. The run deletes it at its end.
pub const NOTE: &str = "update-unfinished.json";

/// What the note says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    version: String,
    target: String,
}

/// The installed files by their hashes, `None` for one that is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Files {
    combined: Option<String>,
    combine: Option<String>,
    starters: Option<String>,
}

/// A version of Combine with its protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Version {
    numbers: [u32; 3],
    protocol: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Age {
    Older,
    Same,
    Newer,
}

fn numbers(text: &str) -> Option<[u32; 3]> {
    let parts = text.split('.').map(|part| {
        let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        digits.then(|| part.parse().ok()).flatten()
    });
    parts.collect::<Option<Vec<_>>>()?.try_into().ok()
}

impl Version {
    /// Reads the whole answer of a program to `--version`, such as `combine 0.3.0 (protocol 33)`.
    fn read(name: &str, answer: &str) -> Option<Version> {
        let line = answer.strip_suffix('\n').unwrap_or(answer);
        let (version, protocol) = line
            .strip_prefix(name)?
            .strip_prefix(' ')?
            .strip_suffix(')')?
            .split_once(" (protocol ")?;
        Some(Version {
            numbers: numbers(version)?,
            protocol: protocol.parse().ok()?,
        })
    }

    /// A program whose protocol is higher is newer, whatever its version: it was built between two
    /// releases.
    fn age(self, ours: Version) -> Age {
        if self.numbers > ours.numbers || self.protocol > ours.protocol {
            Age::Newer
        } else if self == ours {
            Age::Same
        } else {
            Age::Older
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The hash of a regular file, or `None` if nothing is there.
fn file_hash(path: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(meta) if meta.is_file() => Ok(Some(hex(&Sha256::digest(fs::read(path)?)))),
        Ok(_) => Err(io::Error::other("it isn't a regular file")),
    }
}

/// The hash of a tree: of each file's path in it, length and bytes, in the order of the paths.
/// Anything but files and folders with something in them is an error.
pub fn tree_hash(dir: &Path) -> io::Result<String> {
    fn list(dir: &Path, below: &str, found: &mut BTreeMap<String, PathBuf>) -> io::Result<()> {
        let before = found.len();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().into_string();
            let name = name.map_err(|_| io::Error::other("a name in it isn't text"))?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                list(&entry.path(), &format!("{below}{name}/"), found)?;
            } else if kind.is_file() {
                found.insert(format!("{below}{name}"), entry.path());
            } else {
                return Err(io::Error::other("it has something that isn't a file"));
            }
        }
        if found.len() == before {
            return Err(io::Error::other("it has an empty folder"));
        }
        Ok(())
    }
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(io::Error::other("it isn't a folder"));
    }
    let mut found = BTreeMap::new();
    list(dir, "", &mut found)?;
    let mut hash = Sha256::new();
    for (name, path) in found {
        let bytes = fs::read(path)?;
        hash.update(format!("{name}\0{}\0", bytes.len()));
        hash.update(bytes);
    }
    Ok(hex(&hash.finalize()))
}

fn starters_hash(dir: &Path) -> io::Result<Option<String>> {
    let path = dir.join(STARTERS);
    if is_there(&path) {
        tree_hash(&path).map(Some)
    } else {
        Ok(None)
    }
}

/// The hashes of Combine's files in `dir`. The error names the file.
fn files(dir: &Path) -> Result<Files, Finding> {
    let not_ours = |name: &str, error: io::Error| {
        let at = dir.join(name);
        Finding::new("not_ours", format!("{}: {error}", at.display()))
    };
    let program = |name: &str| file_hash(&dir.join(name)).map_err(|error| not_ours(name, error));
    Ok(Files {
        combined: program("combined")?,
        combine: program("combine")?,
        starters: starters_hash(dir).map_err(|error| not_ours(STARTERS, error))?,
    })
}

/// The version of the installed program `name`. A script is never asked, also not one that would
/// pass the question on.
fn version_of(mac: &Places, name: &str) -> Result<Version, String> {
    let path = mac.bin().join(name);
    let at = path.display();
    let not_ours = || format!("{at} isn't a program of Combine's");
    let mut start = [0; 4];
    File::open(&path)
        .and_then(|mut file| file.read_exact(&mut start))
        .map_err(|_| not_ours())?;
    if !mac.magic.contains(&start) {
        return Err(not_ours());
    }
    #[cfg(feature = "test-support")]
    mac.refuse_outside(&path);
    let answer = ask(&path, None, &["--version"], &mac.env, &mac.home, mac.limit)?;
    Version::read(name, &answer.out)
        .filter(|_| answer.code == Some(0))
        .ok_or_else(not_ours)
}

fn note_path(mac: &Places) -> PathBuf {
    mac.home.join(APP_DATA).join(NOTE)
}

/// Whether an update began, of whichever version. The error is something else in the note's place.
fn is_noted(mac: &Places) -> Result<bool, Finding> {
    let path = note_path(mac);
    if !is_there(&path) {
        return Ok(false);
    }
    let is_file = fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
    let bytes = fs::read(&path).unwrap_or_default();
    if is_file && serde_json::from_slice::<Note>(&bytes).is_ok() {
        return Ok(true);
    }
    let text = format!(
        "{} isn't Combine's note that an update began",
        path.display()
    );
    Err(Finding::new("update_note", text))
}

/// Notes that an update began, in the place of an earlier note.
pub fn write_note(mac: &Places) -> io::Result<()> {
    let text = serde_json::to_vec(&Note {
        version: mac.version.clone(),
        target: mac.target.clone(),
    })?;
    let dir = mac.home.join(APP_DATA);
    super::run::make_dir(&dir, 0o700)?;
    let unfinished = super::run::write_fresh(&dir, &text, 0o600)?;
    let renamed = fs::rename(&unfinished, note_path(mac));
    if renamed.is_err() {
        let _ = fs::remove_file(&unfinished);
    }
    renamed?;
    super::run::sync_dir(&dir)
}

pub fn remove_note(mac: &Places) -> io::Result<()> {
    fs::remove_file(note_path(mac))
}

/// The host ID that the daemon wrote in its data folder, if it did.
fn host_id(home: &Path) -> Result<Option<String>, String> {
    #[derive(Deserialize)]
    struct HostFile {
        host_id: String,
    }
    let config = crate::socket::default_config_path(Some(home)).expect("there is a home");
    let config = crate::socket::load_config(&config, false).map_err(|error| error.to_string())?;
    let data = config.and_then(|config| config.data_dir);
    let path = data
        .unwrap_or_else(|| home.join(crate::socket::DATA_DIR_UNDER_HOME))
        .join("host.json");
    match fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{} can't be read: {error}", path.display())),
        Ok(bytes) => serde_json::from_slice::<HostFile>(&bytes)
            .map(|file| Some(file.host_id))
            .map_err(|_| format!("{} has no host ID", path.display())),
    }
}

/// What in `daemon.json` has the daemon use another herdr-core than the user's own.
fn another_core(mac: &Places) -> Result<Option<Finding>, String> {
    #[derive(Deserialize)]
    struct Config {
        herdr_core_socket: Option<PathBuf>,
    }
    let path = crate::socket::default_config_path(Some(&mac.home)).expect("there is a home");
    let bytes = match fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        read => read.map_err(|error| format!("{} can't be read: {error}", path.display()))?,
    };
    let config: Config = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} can't be read: {error}", path.display()))?;
    let Some(socket) = config.herdr_core_socket else {
        return Ok(None);
    };
    let text = format!("herdr_core_socket in {} names another core", path.display());
    Ok((socket != core::default_socket(mac)?).then(|| Finding::new("other_core", text)))
}

/// The protocol of a daemon that refused ours, by its own words.
fn protocol_in(text: &str) -> Option<u32> {
    text.rsplit_once(", daemon ")?.1.parse().ok()
}

/// Looks at this Mac and says what an update would do. It writes nothing.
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
    if !mac.target.ends_with("-apple-darwin") {
        let text = "Combine updates only a Mac from the app";
        return Plan::stop(mac, vec![Finding::new("not_a_mac", text)]);
    }
    if !holding && is_there(&mac.bin().join(LOCK)) {
        return Plan::locked(mac);
    }
    let stop = |found| Plan::stop(mac, found);
    let (Some(ours), Ok(archive)) = (numbers(&mac.version), files(&mac.release)) else {
        let text = "the unpacked daemon archive isn't whole";
        return stop(vec![Finding::new("archive", text)]);
    };
    let ours = Version {
        numbers: ours,
        protocol: PROTOCOL_VERSION,
    };
    let files = match files(&mac.bin()) {
        Ok(files) => files,
        Err(finding) => return stop(vec![finding]),
    };
    if files.combined.is_none() && files.combine.is_none() {
        let text = format!("Combine isn't installed in {}", mac.bin().display());
        return stop(vec![Finding::new("not_installed", text)]);
    }
    let noted = match is_noted(mac) {
        Ok(noted) => noted,
        Err(finding) => return stop(vec![finding]),
    };

    // Whose the files are, and how old.
    let mut found = Vec::new();
    let mut versions = Vec::new();
    for name in PROGRAMS {
        match version_of(mac, name) {
            Ok(version) => versions.push(version),
            Err(why) => found.push(Finding::new("not_ours", why)),
        }
    }
    let installed = versions.iter().map(|version| version.numbers).min();
    let mut ages: Vec<Age> = versions.iter().map(|version| version.age(ours)).collect();
    let known = |tree: &String| {
        archive.starters.as_ref() == Some(tree) || mac.starters.iter().any(|known| known == tree)
    };
    let starters = mac.bin().join(STARTERS);
    match &files.starters {
        Some(tree) if known(tree) => {}
        None if noted => {}
        Some(_) => found.push(Finding::new(
            "not_ours",
            format!("{} isn't a release's as it is", starters.display()),
        )),
        None => found.push(Finding::new(
            "not_ours",
            format!("{} is missing", starters.display()),
        )),
    }

    // The daemon that answers. One that a loaded job starts over and over may be cured by this.
    let daemon = daemon::look(mac);
    let mut unclear = Vec::new();
    let mut answers = None;
    match &daemon {
        Daemon::Gone => {}
        Daemon::Unclear(why) => unclear.push(why.clone()),
        Daemon::Answers { socket, .. } => {
            answers = Some(socket.clone());
            let version = daemon::version(mac, socket);
            ages.extend(version.and_then(|text| {
                let numbers = numbers(&text)?;
                Some(Version { numbers, ..ours }.age(ours))
            }));
        }
        Daemon::OtherProtocol { socket, text } => {
            answers = Some(socket.clone());
            match protocol_in(text) {
                Some(protocol) => ages.push(Version { protocol, ..ours }.age(ours)),
                None => unclear.push(text.clone()),
            }
        }
    }
    let as_it_is = |kind| Plan {
        installed: installed.map(|[a, b, c]| format!("{a}.{b}.{c}")),
        ..Plan::new(mac, kind, Vec::new(), Vec::new())
    };
    if ages.contains(&Age::Newer) {
        return as_it_is(Kind::Newer);
    }
    if found.is_empty() && !noted && !ages.contains(&Age::Older) {
        return as_it_is(Kind::UpToDate);
    }

    let (core, on_path) = core::choose(mac);
    for path in elsewhere(mac, on_path) {
        let text = format!("{} is there too", path.display());
        found.push(Finding::new("not_ours", text));
    }
    for below in [".local/bin", AGENTS, APP_DATA] {
        let problem = folder_problem(&mac.home, below, mac.uid);
        found.extend(problem.map(|text| Finding::new("folder", text)));
    }
    service_problems(mac, answers.as_deref(), &mut found, &mut unclear);
    let host = match (daemon::socket_of(&mac.home), host_id(&mac.home)) {
        (Ok(socket), Ok(Some(id))) => Some(Host { socket, id }),
        (Ok(_), Ok(None)) if answers.is_none() => None,
        (Ok(_), Ok(None)) => {
            let text = "a Combine daemon answers, but its data folder has no host ID";
            found.push(Finding::new("another_daemon", text));
            None
        }
        (Err(why), _) | (_, Err(why)) => {
            unclear.push(why);
            None
        }
    };
    if let (Daemon::Answers { host_id, .. }, Some(host)) = (&daemon, &host) {
        if host_id.0 != host.id {
            let text = "the Combine daemon that answers has another host ID than its data folder";
            found.push(Finding::new("another_daemon", text));
        }
    }
    match another_core(mac) {
        Ok(finding) => found.extend(finding),
        Err(why) => unclear.push(why),
    }
    let herdr_core = match core {
        Core::Installed { path, version } => Some(HerdrCore::Installed { path, version }),
        Core::Bundled => {
            let text = "there is no herdr-core on this Mac, and an update installs none";
            found.push(Finding::new("core_not_found", text));
            None
        }
        Core::Stops(why) => {
            found.extend(why);
            None
        }
    };
    match wrong_architecture(mac) {
        Ok(false) => {}
        Ok(true) => found.push(Finding::new(
            "wrong_architecture",
            "this is Combine for Intel Macs, and this Mac has Apple silicon: download Combine \
             for Apple silicon",
        )),
        Err(why) => unclear.push(why),
    }
    let unclear = unclear.into_iter().map(|why| Finding::new("unclear", why));
    found.extend(unclear);
    if !found.is_empty() {
        return Plan {
            installed: as_it_is(Kind::Stop).installed,
            ..stop(found)
        };
    }

    let mut steps = vec![Step::Restart, Step::Host];
    if files != archive {
        steps.insert(0, Step::Replace);
    }
    let kind = if noted {
        Kind::FinishUpdate
    } else {
        Kind::Update
    };
    Plan {
        steps,
        host,
        herdr_core,
        files: Some(files),
        ..as_it_is(kind)
    }
}

/// What keeps the service from being ours, or from being started again. `answers` is the socket
/// where a daemon answers.
fn service_problems(
    mac: &Places,
    answers: Option<&Path>,
    found: &mut Vec<Finding>,
    unclear: &mut Vec<String>,
) {
    let file = mac.service_file();
    let at = file.display();
    let text = mac.service_text();
    match text.map(|text| compare(&file, text.as_bytes(), false)) {
        Ok(State::Same) => {}
        Ok(State::Missing) => {
            let text = format!("{at}, Combine's background service, isn't there");
            found.push(Finding::new("service_file", text));
        }
        Ok(State::Other) => {
            let text = format!("{at} was changed, or isn't Combine's");
            found.push(Finding::new("service_file", text));
        }
        Err(error) => unclear.push(format!("the archive's service file can't be read: {error}")),
    }
    match service::job(mac) {
        Ok(Some(job)) if !job.is_stock(mac) => {
            let text = "launchd has Combine's service loaded with other settings than its file's";
            found.push(Finding::new("service_loaded", text));
        }
        Ok(Some(job)) => {
            let theirs = answers.map(|socket| match job.pid {
                Some(pid) => daemon::has_socket(mac, pid, socket),
                None => Ok(false),
            });
            match theirs {
                None | Some(Ok(true)) => {}
                Some(Ok(false)) => {
                    let text = "a Combine daemon answers that isn't the background service's";
                    found.push(Finding::new("another_daemon", text));
                }
                Some(Err(why)) => unclear.push(why),
            }
        }
        Ok(None) => found.push(not_loaded(mac)),
        Err(why) => unclear.push(why),
    }
    match service::is_disabled(mac) {
        Ok(false) => {}
        Ok(true) => found.push(Finding::disabled(mac)),
        Err(why) => unclear.push(why),
    }
    if is_there(&file) {
        match service::switch(mac, &file) {
            Ok(switch) if switch.may_start() => {}
            Ok(_) => found.push(Finding::switched_off()),
            Err(why) => unclear.push(why),
        }
    }
}

pub(super) fn not_loaded(mac: &Places) -> Finding {
    let file = core::quoted(&mac.service_file());
    let command = format!("launchctl bootstrap gui/{} {file}", mac.uid);
    let text = "Combine's background service isn't loaded. Start it, then look again";
    Finding::new("service_not_loaded", text).with(Some(command))
}

fn copy(from: &Path, to: &Path, mode: u32) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    let mut file = options.write(true).create_new(true).mode(mode).open(to)?;
    file.write_all(&fs::read(from)?)?;
    // Whatever the umask is.
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.sync_all()
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else {
            copy(&entry.path(), &to, 0o644)?;
        }
    }
    Ok(())
}

/// Puts the archive's files in the place of `old`, those the user saw in the plan, in the order of
/// `install-cli`. Each is compared with `old` right before, and one that is the archive's already
/// stays. The caller holds the lock.
pub(super) fn replace(mac: &Places, old: &Files) -> Result<(), String> {
    let bin = mac.bin();
    let stage = (0..100).find_map(|number| {
        let name = format!(".combine-install.{}-{number}", std::process::id());
        let path = bin.join(name);
        match DirBuilder::new().mode(0o700).create(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => None,
            made => Some(made.map(|()| path)),
        }
    });
    let stage = stage
        .unwrap_or_else(|| Err(io::Error::other("too many are left there")))
        .map_err(|error| format!("no folder can be made in {}: {error}", bin.display()))?;
    let done = exchange(mac, old, &stage);
    // The old starters, unless they went back.
    let _ = fs::remove_dir_all(&stage);
    done
}

fn exchange(mac: &Places, old: &Files, stage: &Path) -> Result<(), String> {
    let (bin, release) = (mac.bin(), &mac.release);
    let failed = |error: io::Error| format!("The new files can't be written: {error}");
    let archive = files(release).map_err(|finding| finding.text)?;
    copy_tree(&release.join(STARTERS), &stage.join(STARTERS)).map_err(failed)?;
    for name in PROGRAMS {
        copy(&release.join(name), &stage.join(name), 0o755).map_err(failed)?;
    }
    if files(stage).ok().as_ref() != Some(&archive) {
        return Err("The new files weren't written as they are in the app".to_owned());
    }

    let changed = |path: &Path| format!("{} changed meanwhile; look again", path.display());
    let place = bin.join(STARTERS);
    if old.starters != archive.starters {
        if starters_hash(&bin).ok().as_ref() != Some(&old.starters) {
            return Err(changed(&place));
        }
        let aside = stage.join("previous");
        let had = old.starters.is_some();
        if had {
            fs::rename(&place, &aside).map_err(failed)?;
        }
        if let Err(error) = fs::rename(stage.join(STARTERS), &place) {
            if had {
                let _ = fs::rename(&aside, &place);
            }
            return Err(failed(error));
        }
    }
    let programs = [
        ("combined", &old.combined, &archive.combined),
        ("combine", &old.combine, &archive.combine),
    ];
    for (name, old, new) in programs {
        let place = bin.join(name);
        if old == new {
            continue;
        }
        if file_hash(&place).ok().as_ref() != Some(old) {
            return Err(changed(&place));
        }
        fs::rename(stage.join(name), &place).map_err(failed)?;
    }
    super::run::sync_dir(&bin).map_err(failed)?;
    if files(&bin).ok().as_ref() == Some(&archive) {
        Ok(())
    } else {
        Err("Combine's files changed while they were replaced; look again".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_whole_and_compared() {
        let read = |text: &str| Version::read("combine", text);
        let ours = read("combine 0.4.0 (protocol 34)\n").unwrap();
        for (text, age) in [
            ("combine 0.4.0 (protocol 34)", Age::Same),
            ("combine 0.3.0 (protocol 33)\n", Age::Older),
            ("combine 0.3.9 (protocol 34)\n", Age::Older),
            ("combine 0.4.0 (protocol 33)\n", Age::Older),
            ("combine 0.10.0 (protocol 34)\n", Age::Newer),
            // From source, after the release before this one.
            ("combine 0.3.0 (protocol 35)\n", Age::Newer),
        ] {
            assert_eq!(read(text).unwrap().age(ours), age, "{text}");
        }
        for text in [
            "",
            "combined 0.3.0 (protocol 33)\n",
            "combine 0.3 (protocol 33)\n",
            "combine 0.3.0-beta (protocol 33)\n",
            "combine +0.3.0 (protocol 33)\n",
            "combine 0.3.0\n",
            "combine 0.3.0 (protocol 33)\nmore\n",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
        let text = "protocol version mismatch: client 34, daemon 33";
        assert_eq!(protocol_in(text), Some(33));
        assert_eq!(protocol_in("something else"), None);
    }

    #[test]
    fn a_tree_is_known_by_all_that_is_in_it() {
        let dir = combined::testing::ShortTempDir::new();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir_all(at("t/github")).unwrap();
        fs::write(at("t/github/plugin.json"), "{}").unwrap();
        fs::write(at("t/github/a.js"), "").unwrap();
        // The releases' hashes were made the same way from their tags. This one is of
        // "github/a.js\0" "0\0" "github/plugin.json\0" "2\0" "{}".
        let hash = tree_hash(&at("t")).unwrap();
        let bytes = b"github/a.js\x000\0github/plugin.json\x002\0{}";
        assert_eq!(hash, hex(&Sha256::digest(bytes)));

        fs::write(at("t/github/more"), "").unwrap();
        assert_ne!(tree_hash(&at("t")).unwrap(), hash);
        fs::remove_file(at("t/github/more")).unwrap();
        fs::create_dir(at("t/github/empty")).unwrap();
        assert!(tree_hash(&at("t")).is_err());
        fs::remove_dir(at("t/github/empty")).unwrap();
        std::os::unix::fs::symlink("a.js", at("t/github/link")).unwrap();
        assert!(tree_hash(&at("t")).is_err());
    }
}
