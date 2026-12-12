//! Reads the host's trust.json and the plugin store, and keeps them current (SPEC.md, plugins).
//!
//! `<config>/trust.json` is read whole, strictly, through [`parse_trust_file`]. A notify watch on
//! `<config>` (creations, removals and modifications; never access events, which the re-read's
//! own open would cause), a check of the file's identity every second and a re-read every
//! [`TRUST_REREAD_MS`] on its own deadline notice a change, including a rename over the file. The
//! check is what bounds how late an install or approval takes effect: on macOS the watch's events
//! come through `fseventsd`, which under heavy file activity elsewhere on the host delivers them
//! minutes late (#329). The loop is the settings watch's ([`super::file_watch`]). A file that is
//! invalid or can't be read keeps the last good installs and approvals; a missing one empties
//! them.
//!
//! Each install's files are in `<config>/plugins/<plugin hash>/`. The daemon runs only the bytes
//! it approved, so each file there is opened once (`O_NOFOLLOW`, `O_NONBLOCK`, and a type check
//! on the opened file), fingerprinted from that open file's `fstat` before a bounded read, and
//! hashed from the buffer it read. The approved copy is built from those same buffers, never
//! from a second read. Every re-read compares each loaded plugin's files with their fingerprint
//! (length, mtime, ctime, device and inode) and loads and hashes again when anything differs,
//! so a store file changed after the install makes the plugin unavailable. The ctime catches a
//! same-size write whose mtime was set back. The check every second looks only at trust.json,
//! so a store file's change is found by the next re-read, at the latest the timed one.
//! `<config>/plugins` must be a real folder: a symlink there makes every install unavailable.
//!
//! A log line holds paths, names, error kinds and counts, and never any of a file's text.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use notify::{Config, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};

use super::file_watch::{self, Armed};
use super::safe_write;
use crate::core::{check_plugin, check_plugin_kinds};
use crate::model::{
    check_loader_files, parse_plugin_manifest, parse_trust_file, plugin_hash, valid_plugin_path,
    ApprovedPlugin, ManifestApproval, PluginInstall, TrustFile, TrustFileError, TrustFileErrorKind,
    ValueApproval, PLUGIN_BYTES_MAX, PLUGIN_DEPTH_MAX, PLUGIN_FILES_MAX, PLUGIN_FILE_MAX_BYTES,
    TRUST_MAX_BYTES,
};
use crate::ports::{HostTrust, HostTrustSnapshot, LoadedPlugin, TrustState, TrustWriteError};

/// How often the file and the store are read again even when the watch reported nothing, and a
/// watch that failed to arm is tried again.
pub const TRUST_REREAD_MS: u64 = 30_000;

const TRUST_FILE: &str = "trust.json";
const LOCK_FILE: &str = ".trust.json.lock";
const PLUGINS_DIR: &str = "plugins";
const MANIFEST_FILE: &str = "plugin.json";

type Log = Arc<dyn Fn(&str) + Send + Sync>;
type Hook = Arc<dyn Fn() + Send + Sync>;

/// What one read of trust.json found, as compared with the read before.
#[derive(PartialEq, Eq)]
enum Found {
    Missing,
    Unreadable(String),
    Bytes(Vec<u8>),
}

/// A store file's identity: length, modification time, status-change time, device and inode.
/// The status-change time (ctime) is set by the system on every write and every change of the
/// modification time, and a program can't set it, so a same-size write whose mtime was
/// restored still changes the stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
    dev: u64,
    ino: u64,
}

impl Stamp {
    fn of(meta: &fs::Metadata) -> Stamp {
        Stamp {
            len: meta.len(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

/// Each file of a store folder by path, in path order.
type Fingerprint = Vec<(String, Stamp)>;

/// Why a store folder can't be used.
#[derive(Clone)]
enum Refusal {
    /// `<config>/plugins` is a symlink or isn't a folder.
    Store,
    Missing,
    Foreign,
    Mismatch,
    Manifest {
        kind: &'static str,
        detail: String,
    },
    Names {
        name: String,
        release: String,
    },
    Io(io::ErrorKind),
}

impl Refusal {
    fn reason(&self, install: &PluginInstall) -> String {
        match self {
            Refusal::Store => "its plugin store folder is a symlink or isn't a folder".to_string(),
            Refusal::Missing => "its installed files are missing; reinstall it".to_string(),
            Refusal::Foreign => {
                "its store folder holds a file the installer didn't write".to_string()
            }
            Refusal::Mismatch => {
                "its installed files no longer match the approved plugin hash; reinstall it"
                    .to_string()
            }
            Refusal::Manifest { kind, detail } => {
                format!("its plugin.json can't be used ({kind}): {detail}")
            }
            Refusal::Names { name, release } => format!(
                "its plugin.json names {name} {release}, not the installed {} {}",
                install.name, install.release
            ),
            Refusal::Io(kind) => format!("its files can't be read ({kind:?})"),
        }
    }
}

/// An install's files as last loaded.
struct Cached {
    install: PluginInstall,
    fingerprint: Fingerprint,
    approved: Arc<ApprovedPlugin>,
}

/// What a re-read keeps between calls. One re-read runs at a time.
#[derive(Default)]
struct Work {
    last: Option<Found>,
    /// A valid trust.json was loaded at some point.
    loaded_once: bool,
    cache: Vec<Cached>,
    /// The (hash, reason) pairs already logged as unavailable.
    logged: BTreeSet<(String, String)>,
}

struct Inner {
    dir: PathBuf,
    log: Log,
    work: Mutex<Work>,
    snapshot: Mutex<HostTrustSnapshot>,
    hooks: Mutex<Vec<Hook>>,
}

/// trust.json and the plugin store, read and watched.
pub struct FsHostTrust {
    inner: Arc<Inner>,
}

impl FsHostTrust {
    /// Reads `<config_dir>/trust.json` and the store and watches them, logging to stderr.
    pub fn start(config_dir: impl Into<PathBuf>) -> Arc<FsHostTrust> {
        FsHostTrust::start_with_log(
            config_dir,
            Arc::new(|line: &str| eprintln!("combined: {line}")),
        )
    }

    /// Reads once, so the installs are loaded before this returns, then watches from the
    /// `combined-trust` thread.
    pub fn start_with_log(config_dir: impl Into<PathBuf>, log: Log) -> Arc<FsHostTrust> {
        FsHostTrust::start_with_interval(config_dir, log, Duration::from_millis(TRUST_REREAD_MS))
    }

    /// As [`FsHostTrust::start_with_log`], with the timed re-read every `reread` instead of
    /// every [`TRUST_REREAD_MS`], so a test can tell the watch from the timer.
    pub fn start_with_interval(
        config_dir: impl Into<PathBuf>,
        log: Log,
        reread: Duration,
    ) -> Arc<FsHostTrust> {
        FsHostTrust::start_inner(config_dir, log, reread, arm, None)
    }

    /// [`FsHostTrust::start_with_log`] with a watch that is armed but never reports an event, as
    /// when `fseventsd` holds the events back. Returns once the thread has armed it and read the
    /// file, so a change made after this returns can only be seen by the thread's own checks.
    #[cfg(feature = "test-support")]
    pub fn start_without_events(config_dir: impl Into<PathBuf>, log: Log) -> Arc<FsHostTrust> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let deaf: ArmFn = |_, _| Some(Box::new(()));
        let reread = Duration::from_millis(TRUST_REREAD_MS);
        let trust = FsHostTrust::start_inner(config_dir, log, reread, deaf, Some(ready_tx));
        let _ = ready_rx.recv();
        trust
    }

    fn start_inner(
        config_dir: impl Into<PathBuf>,
        log: Log,
        reread: Duration,
        arm: ArmFn,
        ready: Option<mpsc::Sender<()>>,
    ) -> Arc<FsHostTrust> {
        let trust = FsHostTrust::unwatched(config_dir, log);
        let weak = Arc::downgrade(&trust.inner);
        // A thread that won't spawn leaves the trust state as read at start.
        let _ = thread::Builder::new()
            .name("combined-trust".to_string())
            .spawn(move || watch_loop(weak, reread, arm, ready));
        trust
    }

    /// Reads once and starts no thread: [`FsHostTrust::reread`] is the only way to see a change.
    pub fn unwatched(config_dir: impl Into<PathBuf>, log: Log) -> Arc<FsHostTrust> {
        let trust = Arc::new(FsHostTrust {
            inner: Arc::new(Inner {
                dir: config_dir.into(),
                log,
                work: Mutex::new(Work::default()),
                snapshot: Mutex::new(HostTrustSnapshot::missing()),
                hooks: Mutex::new(Vec::new()),
            }),
        });
        trust.reread();
        trust
    }

    /// Reads trust.json again, then checks each loaded plugin's files against their
    /// fingerprint, and applies what changed.
    pub fn reread(&self) {
        self.inner.reread();
    }
}

impl HostTrust for FsHostTrust {
    fn current(&self) -> HostTrustSnapshot {
        lock(&self.inner.snapshot).clone()
    }

    fn on_change(&self, wake: Box<dyn Fn() + Send + Sync>) {
        lock(&self.inner.hooks).push(Arc::from(wake));
    }

    fn record(&self, approval: ManifestApproval) -> Result<(), TrustWriteError> {
        let result = self.inner.write_with(|file| file.with_approval(approval));
        self.inner.reread();
        result
    }

    fn record_value(&self, approval: ValueApproval) -> Result<(), TrustWriteError> {
        let result = self.inner.write_with(|file| file.with_value(approval));
        self.inner.reread();
        result
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    fn trust_path(&self) -> PathBuf {
        self.dir.join(TRUST_FILE)
    }

    fn reread(&self) {
        let mut work = lock(&self.work);
        let previous = lock(&self.snapshot).clone();
        let path = self.trust_path();
        let shown = path.display();
        let mut lines = Vec::new();

        let read = read_trust(&path);
        let mut loaded_line = false;
        let (file, state) = if work.last.as_ref() == Some(&read) {
            (previous.file.clone(), previous.state.clone())
        } else {
            let applied = match &read {
                Found::Missing => {
                    if work.loaded_once {
                        lines.push(format!(
                            "{shown} is gone; no plugin is installed and no panel is approved until it is back"
                        ));
                    }
                    work.loaded_once = false;
                    (Arc::new(TrustFile::empty()), TrustState::Missing)
                }
                Found::Unreadable(detail) => {
                    lines.push(format!(
                        "{shown} can't be used (unreadable): {detail}; keeping the last good installs and approvals"
                    ));
                    let error = TrustFileError {
                        kind: TrustFileErrorKind::Json,
                        detail: detail.clone(),
                    };
                    (previous.file.clone(), TrustState::Invalid(error))
                }
                Found::Bytes(bytes) => match parse_trust_file(bytes) {
                    Ok(file) => {
                        work.loaded_once = true;
                        loaded_line = true;
                        (Arc::new(file), TrustState::Loaded)
                    }
                    Err(error) => {
                        lines.push(format!(
                            "{shown} can't be used ({}): {}; keeping the last good installs and approvals",
                            error.kind.as_str(),
                            error.detail
                        ));
                        (previous.file.clone(), TrustState::Invalid(error))
                    }
                },
            };
            work.last = Some(read);
            applied
        };

        let plugins = self.load_plugins(&mut work, &file);
        let unavailable = plugins.iter().filter(|p| p.approved.is_err()).count();
        if loaded_line {
            lines.push(format!(
                "{shown} loaded: {} plugin installs ({unavailable} unavailable), {} panel approvals",
                file.plugins().len(),
                file.manifests().len()
            ));
        }
        let mut logged = BTreeSet::new();
        for plugin in &plugins {
            if let Err(reason) = &plugin.approved {
                let key = (plugin.install.hash.clone(), reason.clone());
                if !work.logged.contains(&key) {
                    lines.push(format!(
                        "plugin {} {} ({}) is unavailable: {reason}",
                        plugin.install.name,
                        plugin.install.release,
                        plugin.install.scope.as_str()
                    ));
                }
                logged.insert(key);
            }
        }
        work.logged = logged;

        let changed = {
            let mut snapshot = lock(&self.snapshot);
            let file = if *snapshot.file == *file {
                snapshot.file.clone()
            } else {
                file
            };
            let same = snapshot.state == state
                && Arc::ptr_eq(&snapshot.file, &file)
                && *snapshot.plugins == plugins;
            if !same {
                *snapshot = HostTrustSnapshot {
                    generation: snapshot.generation + 1,
                    state,
                    file,
                    plugins: Arc::new(plugins),
                };
            }
            !same
        };
        drop(work);

        for line in &lines {
            (self.log)(line);
        }
        if changed {
            let hooks = lock(&self.hooks).clone();
            for hook in hooks {
                hook();
            }
        }
    }

    /// Each install of `file` with its approved copy or the reason it has none. A copy whose
    /// install record and files are unchanged is kept.
    fn load_plugins(&self, work: &mut Work, file: &TrustFile) -> Vec<LoadedPlugin> {
        let store = self.dir.join(PLUGINS_DIR);
        let root = check_store_root(&store);
        let old = std::mem::take(&mut work.cache);
        let mut plugins = Vec::new();
        for install in file.plugins() {
            let folder = store.join(&install.hash);
            let kept = old
                .iter()
                .find(|cached| same_record(&cached.install, install));
            let approved = match (&root, kept) {
                (Err(refusal), _) => Err(refusal.clone()),
                (Ok(()), Some(cached)) if still_matches(&folder, &cached.fingerprint) => {
                    Ok(cached.clone_parts())
                }
                (Ok(()), _) => load_plugin(&folder, install),
            };
            plugins.push(match approved {
                Ok((fingerprint, approved)) => {
                    work.cache.push(Cached {
                        install: install.clone(),
                        fingerprint,
                        approved: approved.clone(),
                    });
                    LoadedPlugin {
                        install: install.clone(),
                        approved: Ok(approved),
                    }
                }
                Err(refusal) => LoadedPlugin {
                    install: install.clone(),
                    approved: Err(refusal.reason(install)),
                },
            });
        }
        plugins
    }

    /// Writes the file `edit` makes of the current one, under the file's lock.
    fn write_with(
        &self,
        edit: impl FnOnce(&TrustFile) -> TrustFile,
    ) -> Result<(), TrustWriteError> {
        let io_error = |error: io::Error| TrustWriteError::Io(format!("{:?}", error.kind()));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(io_error)?;
        let guard = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(self.dir.join(LOCK_FILE))
            .map_err(io_error)?;
        guard.lock().map_err(io_error)?;

        let path = self.trust_path();
        let first = read_trust(&path);
        let current = match &first {
            Found::Missing => TrustFile::empty(),
            Found::Unreadable(detail) => return Err(TrustWriteError::Io(detail.clone())),
            Found::Bytes(bytes) => parse_trust_file(bytes).map_err(TrustWriteError::Invalid)?,
        };
        let next = edit(&current);
        let encoded = next.encode();
        if encoded == current.encode() {
            return Ok(());
        }
        // Never write what the parser would refuse.
        parse_trust_file(encoded.as_bytes()).map_err(TrustWriteError::Invalid)?;
        // Stage and sync first, then compare, so an edit made meanwhile isn't overwritten.
        let staged = safe_write::stage(&path, encoded.as_bytes(), 0o600).map_err(io_error)?;
        if read_trust(&path) != first {
            return Err(TrustWriteError::Changed);
        }
        staged.commit().map_err(io_error)
    }
}

impl Cached {
    fn clone_parts(&self) -> (Fingerprint, Arc<ApprovedPlugin>) {
        (self.fingerprint.clone(), self.approved.clone())
    }
}

/// The record a copy was loaded for; when it was installed doesn't matter.
fn same_record(a: &PluginInstall, b: &PluginInstall) -> bool {
    a.scope == b.scope && a.name == b.name && a.release == b.release && a.hash == b.hash
}

/// Reads at most [`TRUST_MAX_BYTES`] + 1 bytes of the file at `path`.
fn read_trust(path: &Path) -> Found {
    let unreadable =
        |kind: io::ErrorKind| Found::Unreadable(format!("trust.json couldn't be read ({kind:?})"));
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Missing,
        Err(error) => return unreadable(error.kind()),
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return unreadable(io::ErrorKind::InvalidInput),
        Err(error) => return unreadable(error.kind()),
    }
    let mut bytes = Vec::new();
    match file
        .take(TRUST_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
    {
        Ok(_) => Found::Bytes(bytes),
        Err(error) => unreadable(error.kind()),
    }
}

/// The files of a store folder by relative path, each with what `lstat` says of it. A symlink, a
/// dot name, a special file or a path the installer wouldn't write is [`Refusal::Foreign`].
fn walk(root: &Path) -> Result<Fingerprint, Refusal> {
    fn visit(
        folder: &Path,
        prefix: &str,
        depth: usize,
        out: &mut Fingerprint,
    ) -> Result<(), Refusal> {
        let entries = fs::read_dir(folder).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Refusal::Missing,
            kind => Refusal::Io(kind),
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| Refusal::Io(error.kind()))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Refusal::Foreign)?;
            if name.starts_with('.') {
                return Err(Refusal::Foreign);
            }
            let relative = format!("{prefix}{name}");
            let meta = fs::symlink_metadata(entry.path()).map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => Refusal::Missing,
                kind => Refusal::Io(kind),
            })?;
            if meta.is_dir() {
                if depth >= PLUGIN_DEPTH_MAX {
                    return Err(Refusal::Foreign);
                }
                visit(&entry.path(), &format!("{relative}/"), depth + 1, out)?;
            } else if meta.is_file() {
                if !valid_plugin_path(&relative) || out.len() >= PLUGIN_FILES_MAX {
                    return Err(Refusal::Foreign);
                }
                out.push((relative, Stamp::of(&meta)));
            } else {
                return Err(Refusal::Foreign);
            }
        }
        Ok(())
    }
    let meta = fs::symlink_metadata(root).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => Refusal::Missing,
        kind => Refusal::Io(kind),
    })?;
    if !meta.is_dir() {
        return Err(Refusal::Foreign);
    }
    let mut out = Vec::new();
    visit(root, "", 1, &mut out)?;
    out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    Ok(out)
}

/// Whether the store root `<config>/plugins` is a real folder. Every install is read through
/// it, so a symlink there would make the daemon run files from somewhere else.
fn check_store_root(store: &Path) -> Result<(), Refusal> {
    let meta = fs::symlink_metadata(store).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => Refusal::Missing,
        kind => Refusal::Io(kind),
    })?;
    if meta.is_dir() {
        Ok(())
    } else {
        Err(Refusal::Store)
    }
}

/// Whether the folder's files are exactly those fingerprinted when the copy was loaded.
fn still_matches(folder: &Path, fingerprint: &Fingerprint) -> bool {
    matches!(walk(folder), Ok(now) if now == *fingerprint)
}

/// Loads `folder` as the files of `install`: each file once, the hash and the checks over those
/// buffers, and the approved copy from the same buffers.
fn load_plugin(
    folder: &Path,
    install: &PluginInstall,
) -> Result<(Fingerprint, Arc<ApprovedPlugin>), Refusal> {
    let listed = walk(folder)?;
    let mut fingerprint = Vec::with_capacity(listed.len());
    let mut files: Vec<(String, Vec<u8>)> = Vec::with_capacity(listed.len());
    let mut total = 0usize;
    for (path, _) in listed {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(folder.join(&path))
            .map_err(|error| match error.raw_os_error() {
                Some(libc::ELOOP) => Refusal::Foreign,
                _ if error.kind() == io::ErrorKind::NotFound => Refusal::Missing,
                _ => Refusal::Io(error.kind()),
            })?;
        let meta = file.metadata().map_err(|error| Refusal::Io(error.kind()))?;
        if !meta.is_file() {
            return Err(Refusal::Foreign);
        }
        let stamp = Stamp::of(&meta);
        let mut bytes = Vec::new();
        file.take(PLUGIN_FILE_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| Refusal::Io(error.kind()))?;
        total += bytes.len();
        if bytes.len() > PLUGIN_FILE_MAX_BYTES || total > PLUGIN_BYTES_MAX {
            return Err(Refusal::Foreign);
        }
        fingerprint.push((path.clone(), stamp));
        files.push((path, bytes));
    }

    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    if plugin_hash(&refs) != install.hash {
        return Err(Refusal::Mismatch);
    }
    let manifest_bytes = refs
        .iter()
        .find(|(path, _)| *path == MANIFEST_FILE)
        .map(|(_, bytes)| *bytes)
        .ok_or(Refusal::Missing)?;
    let manifest_error = |error: crate::model::ManifestError| Refusal::Manifest {
        kind: error.kind.as_str(),
        detail: error.detail,
    };
    let manifest = parse_plugin_manifest(manifest_bytes).map_err(manifest_error)?;
    check_plugin(&manifest).map_err(manifest_error)?;
    check_loader_files(&manifest, &refs).map_err(manifest_error)?;
    check_plugin_kinds(&manifest, &refs).map_err(manifest_error)?;
    if manifest.name != install.name || manifest.release != install.release {
        return Err(Refusal::Names {
            name: manifest.name,
            release: manifest.release.to_string(),
        });
    }

    let mut loaders = BTreeMap::new();
    for panel in manifest.panels.values() {
        if let Some((_, bytes)) = refs.iter().find(|(path, _)| *path == panel.loader) {
            let text = std::str::from_utf8(bytes).map_err(|_| Refusal::Foreign)?;
            loaders.insert(panel.loader.clone(), Arc::<str>::from(text));
        }
    }
    let kinds = manifest
        .kinds
        .iter()
        .filter_map(|name| {
            let path = format!("kinds/{name}.json");
            refs.iter()
                .find(|(file, _)| *file == path)
                .map(|(_, bytes)| (name.clone(), Arc::<[u8]>::from(*bytes)))
        })
        .collect();
    let approved = Arc::new(ApprovedPlugin {
        manifest,
        hash: install.hash.clone(),
        loaders,
        kinds,
    });
    Ok((fingerprint, approved))
}

/// The events the watch asks for: creations, removals and modifications (renames included).
/// Access events (a file opened, read or closed) are left out: the re-read itself opens
/// trust.json, and on Linux notify reports that open by default, so it would wake the next
/// re-read.
const WATCHED: EventKindMask = EventKindMask::CORE;

/// Turns the watch's events into wakes of the watch loop: an event outside [`WATCHED`] wakes
/// nothing, and wakes coalesce, at most one waiting.
#[derive(Clone)]
struct Wakes {
    tx: mpsc::SyncSender<()>,
}

fn wakes() -> (Wakes, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::sync_channel(1);
    (Wakes { tx }, rx)
}

impl Wakes {
    /// A watcher error (events lost) wakes the loop, as a change does.
    fn notice(&self, event: &notify::Result<notify::Event>) {
        let wanted = match event {
            Ok(event) => WATCHED.matches(&event.kind),
            Err(_) => true,
        };
        if wanted {
            // Full means a wake is already waiting.
            let _ = self.tx.try_send(());
        }
    }
}

/// Arms a watch on the config folder whose events go to the [`Wakes`], or None when it can't.
type ArmFn = fn(&Path, &Wakes) -> Option<Armed>;

/// Arms a non-recursive watch on the config folder, asking only for [`WATCHED`] events.
fn arm(folder: &Path, events: &Wakes) -> Option<Armed> {
    let events = events.clone();
    let mut watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| events.notice(&event),
        Config::default().with_event_kinds(WATCHED),
    )
    .ok()?;
    watcher.watch(folder, RecursiveMode::NonRecursive).ok()?;
    Some(Box::new(watcher))
}

/// Re-reads as [`file_watch::watch_loop`] says, with the timed re-read every `reread`: on each
/// wake of a watch `arm` arms, when trust.json's identity changed, and on the deadline. `ready`
/// is told once the first attempt to arm has been made and, when it armed, the file read.
fn watch_loop(inner: Weak<Inner>, reread: Duration, arm: ArmFn, ready: Option<mpsc::Sender<()>>) {
    let Some((dir, path)) = inner
        .upgrade()
        .map(|inner| (inner.dir.clone(), inner.trust_path()))
    else {
        return;
    };
    let (events_tx, events_rx) = wakes();
    file_watch::watch_loop(
        inner,
        &path,
        reread,
        &events_rx,
        || arm(&dir, &events_tx),
        Inner::reread,
        ready,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval(hash: &str) -> ManifestApproval {
        ManifestApproval {
            hash: hash.to_string(),
            space: "/work/p".to_string(),
            panel: "issues".to_string(),
            origin: crate::model::Origin::Agent,
            at_ms: 5,
            settings: BTreeMap::new(),
        }
    }

    #[test]
    fn an_edit_while_the_new_trust_file_is_staged_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("cht-stage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(TRUST_FILE);
        fs::write(&path, TrustFile::empty().encode()).unwrap();
        let trust = FsHostTrust::unwatched(&dir, Arc::new(|_: &str| {}));
        let edited = TrustFile::empty()
            .with_approval(approval(&"b".repeat(64)))
            .encode();
        let (outside, bytes) = (path.clone(), edited.clone());
        super::super::safe_write::staging::during(move || fs::write(&outside, bytes).unwrap());
        let outcome = trust.record(approval(&"a".repeat(64)));
        assert_eq!(outcome, Err(TrustWriteError::Changed));
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.contains(".tmp"))
            .collect();
        assert!(names.is_empty(), "{names:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_watch_ignores_access_events_and_coalesces_its_wakes() {
        use notify::event::{
            AccessKind, AccessMode, CreateKind, DataChange, EventKind, ModifyKind, RenameMode,
        };
        let event = |kind| Ok(notify::Event::new(kind));
        let (wakes, rx) = wakes();
        for access in [
            AccessKind::Open(AccessMode::Any),
            AccessKind::Open(AccessMode::Read),
            AccessKind::Close(AccessMode::Read),
            AccessKind::Close(AccessMode::Write),
            AccessKind::Read,
            AccessKind::Any,
        ] {
            wakes.notice(&event(EventKind::Access(access)));
        }
        assert!(rx.try_recv().is_err(), "an access event woke the watch");

        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            EventKind::Remove(notify::event::RemoveKind::File),
            EventKind::Any,
        ] {
            wakes.notice(&event(kind));
            assert!(rx.try_recv().is_ok(), "{kind:?} didn't wake the watch");
        }
        wakes.notice(&Err(notify::Error::generic("lost events")));
        assert!(rx.try_recv().is_ok(), "an error didn't wake the watch");

        for _ in 0..5 {
            wakes.notice(&event(EventKind::Modify(ModifyKind::Data(DataChange::Any))));
        }
        assert!(rx.try_recv().is_ok());
        assert!(
            rx.try_recv().is_err(),
            "five changes left more than one wake"
        );
    }

    #[test]
    fn a_walk_of_a_missing_folder_is_missing() {
        assert!(matches!(
            walk(Path::new("/nonexistent-combined-trust-folder")),
            Err(Refusal::Missing)
        ));
    }
}
