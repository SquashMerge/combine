//! `hosts.json`: the pure parser and the store that records a host's ID on first contact.
//!
//! Every [`ConfigError`] is Combine text that ends with at most one serde message or I/O error
//! kind, and entry errors name the entry's position, never its name.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use combine_protocol::HostId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::identity::{self, HostIdStore};
use super::this_mac::{entry_name, Entries, ThisMac};

pub const DEFAULT_COMBINED_PATH: &str = "/opt/homebrew/bin/combined";
pub const MAX_SOCKET_PATH_BYTES: usize = 103;

const MAX_FILE_BYTES: usize = 1 << 20;
pub(super) const MAX_NAME_CHARS: usize = 64;
const MAX_DESTINATION_BYTES: usize = 255;
const MAX_COMBINED_PATH_BYTES: usize = 1024;
const TEMP_PREFIX: &str = ".hosts.json.";
const MAX_TEMP_ATTEMPTS: u64 = 16;
const MAX_LOCK_ATTEMPTS: u32 = 8;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostsFileV1 {
    pub version: u32,
    pub hosts: Vec<HostEntryV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostEntryV1 {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combined_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostsConfig {
    pub hosts: Vec<HostConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    pub name: String,
    pub host_id: Option<HostId>,
    pub transport: Transport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    Ssh {
        destination: String,
        combined_path: String,
    },
    Local {
        socket: PathBuf,
    },
}

/// Why `hosts.json` is invalid, as text for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn invalid(text: impl Into<String>) -> ConfigError {
    ConfigError(text.into())
}

fn entry_error(position: usize, reason: impl fmt::Display) -> ConfigError {
    invalid(format!("hosts.json host {position}: {reason}"))
}

/// Parses and validates the bytes of `hosts.json`. Any failure makes the whole file invalid.
pub fn parse_hosts(bytes: &[u8]) -> Result<HostsConfig, ConfigError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(invalid("hosts.json is over 1 MiB"));
    }
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|e| invalid(format!("hosts.json is not valid JSON: {e}")))?;
    let Value::Object(object) = &value else {
        return Err(invalid("hosts.json is not a JSON object"));
    };
    match object.get("version") {
        None => return Err(invalid("hosts.json has no \"version\" field")),
        Some(Value::Number(n)) if n.as_u64() == Some(1) => {}
        Some(Value::Number(n)) if n.is_f64() => {
            return Err(invalid(
                "hosts.json has an unsupported \"version\"; this Combine reads version 1",
            ))
        }
        Some(Value::Number(n)) => {
            return Err(invalid(format!(
                "hosts.json has version {n}; this Combine reads version 1"
            )))
        }
        Some(_) => {
            return Err(invalid(
                "hosts.json has a \"version\" that is not a number; this Combine reads version 1",
            ))
        }
    }
    // Decoded from the bytes, not `value`, so a repeated key is an error here as it is for the
    // store, rather than the last copy winning.
    let file: HostsFileV1 = serde_json::from_slice(bytes)
        .map_err(|e| invalid(format!("hosts.json does not match the schema: {e}")))?;
    let mut hosts: Vec<HostConfig> = Vec::with_capacity(file.hosts.len());
    for (index, entry) in file.hosts.iter().enumerate() {
        let position = index + 1;
        let host = validate_entry(position, entry, &file.hosts[..index])?;
        hosts.push(host);
    }
    Ok(HostsConfig { hosts })
}

fn validate_entry(
    position: usize,
    entry: &HostEntryV1,
    earlier: &[HostEntryV1],
) -> Result<HostConfig, ConfigError> {
    let fail = |reason: &str| entry_error(position, reason);

    let name = entry.name.as_str();
    if name.is_empty() || name != name.trim() {
        return Err(fail("name is empty or has surrounding spaces"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(fail("name is longer than 64 characters"));
    }
    if name.chars().any(char::is_control) {
        return Err(fail("name has control characters"));
    }
    if let Some(m) = earlier.iter().position(|e| e.name == entry.name) {
        return Err(entry_error(
            position,
            format!("name is used by host {}", m + 1),
        ));
    }

    let transport = match (&entry.ssh, &entry.socket) {
        (Some(_), Some(_)) => return Err(fail("has both \"ssh\" and \"socket\"")),
        (None, None) => return Err(fail("needs \"ssh\" or \"socket\"")),
        (Some(destination), None) => {
            if !is_valid_destination(destination) {
                return Err(fail(
                    "\"ssh\" must be an SSH destination such as mini or user@host, not starting with \"-\"",
                ));
            }
            let combined_path = match &entry.combined_path {
                Some(path) if !is_valid_combined_path(path) => {
                    return Err(fail(
                        "\"combined_path\" must be an absolute path made of letters, digits and . _ / + -",
                    ))
                }
                Some(path) => path.clone(),
                None => DEFAULT_COMBINED_PATH.to_string(),
            };
            Transport::Ssh {
                destination: destination.clone(),
                combined_path,
            }
        }
        (None, Some(socket)) => {
            if entry.combined_path.is_some() {
                return Err(fail("\"combined_path\" is only for \"ssh\" hosts"));
            }
            if !socket.starts_with('/') {
                return Err(fail("\"socket\" must be an absolute path"));
            }
            if socket.len() > MAX_SOCKET_PATH_BYTES {
                return Err(entry_error(
                    position,
                    format!(
                        "\"socket\" is {} bytes; macOS allows at most {MAX_SOCKET_PATH_BYTES}",
                        socket.len()
                    ),
                ));
            }
            if socket.chars().any(char::is_control) {
                return Err(fail("\"socket\" has control characters"));
            }
            Transport::Local {
                socket: PathBuf::from(socket),
            }
        }
    };

    let host_id = match &entry.host_id {
        None => None,
        Some(id) => {
            if !identity::is_valid_host_id(id) {
                return Err(fail("\"host_id\" must be a lowercase UUID"));
            }
            if let Some(m) = earlier.iter().position(|e| e.host_id.as_ref() == Some(id)) {
                return Err(entry_error(
                    position,
                    format!("\"host_id\" is also used by host {}", m + 1),
                ));
            }
            Some(HostId(id.clone()))
        }
    };

    Ok(HostConfig {
        name: entry.name.clone(),
        host_id,
        transport,
    })
}

fn is_valid_destination(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_DESTINATION_BYTES
        && !s.starts_with('-')
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn is_valid_combined_path(s: &str) -> bool {
    s.starts_with('/')
        && s.len() <= MAX_COMBINED_PATH_BYTES
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'+' | b'-'))
}

/// Why the store did not record a host ID. The `Display` texts are Combine text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    Invalid,
    ChangedOnDisk,
    NoSuchEntry,
    AlreadyRecorded(HostId),
    DuplicateHostId {
        other: String,
    },
    /// The entry `name` has this Mac's socket and records another host ID.
    OtherId {
        name: String,
        recorded: HostId,
    },
    /// This Mac's entries aren't those that were shown.
    OtherEntries,
    /// The host is this Mac, which was taken out since the app started.
    TakenOut,
    /// With the change the file would be invalid, for this reason.
    WouldBeInvalid(ConfigError),
    Io(String),
}

impl StoreError {
    /// External text for the UI's detail line: the I/O error, for `Io` only.
    pub fn detail(&self) -> Option<String> {
        match self {
            StoreError::Io(text) => Some(text.clone()),
            _ => None,
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Invalid => {
                f.write_str("hosts.json is invalid, so Combine will not write it")
            }
            StoreError::ChangedOnDisk => f.write_str(
                "hosts.json changed on disk since Combine started; restart Combine to load it",
            ),
            StoreError::NoSuchEntry => f.write_str("hosts.json no longer has this host"),
            StoreError::AlreadyRecorded(id) => {
                write!(f, "hosts.json already records host ID {}", id.0)
            }
            StoreError::DuplicateHostId { other } => {
                write!(f, "host \"{other}\" in hosts.json already has this host ID")
            }
            StoreError::OtherId { name, recorded } => write!(
                f,
                "host \"{name}\" in hosts.json has this Mac's socket, but another host ID ({})",
                recorded.0
            ),
            StoreError::OtherEntries => {
                f.write_str("this Mac's entries in hosts.json changed meanwhile; look again")
            }
            StoreError::TakenOut => f.write_str(
                "it is this Mac, which was removed from Combine; set up this Mac again, or quit \
                 Combine and open it again",
            ),
            StoreError::WouldBeInvalid(error) => {
                write!(f, "Combine did not write hosts.json: {error}")
            }
            StoreError::Io(_) => f.write_str("could not write hosts.json"),
        }
    }
}

impl std::error::Error for StoreError {}

enum StoreState {
    Invalid,
    Loaded { bytes: Vec<u8> },
}

/// The locked `hosts.json`: the file itself, where it is once links are followed, and its bytes.
struct Held {
    file: fs::File,
    target: PathBuf,
    bytes: Vec<u8>,
}

/// The file behind the rail. Writes only a host's ID and this Mac's entries, never over an invalid or
/// changed file.
pub struct HostsStore {
    path: PathBuf,
    state: Mutex<StoreState>,
    /// The IDs this Mac was taken out with. No other entry gets one of them, not even right after the
    /// write, until this Mac is added again. Locked only while `state` is.
    taken: Mutex<Vec<HostId>>,
}

impl HostsStore {
    /// A missing file means no hosts. An invalid or unreadable one leaves the store refusing
    /// every write. An unreadable file's error names only the kind of I/O error, so it stays
    /// Combine text.
    pub fn load(path: PathBuf) -> (HostsStore, Result<HostsConfig, ConfigError>) {
        let loaded = match read_capped(&path) {
            Ok(bytes) => parse_hosts(&bytes).map(|config| (config, bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Ok((HostsConfig { hosts: Vec::new() }, Vec::new()))
            }
            Err(e) => Err(invalid(format!(
                "hosts.json could not be read: {}",
                e.kind()
            ))),
        };
        match loaded {
            Ok((config, bytes)) => {
                let store = HostsStore {
                    path,
                    state: Mutex::new(StoreState::Loaded { bytes }),
                    taken: Mutex::default(),
                };
                (store, Ok(config))
            }
            Err(error) => {
                let store = HostsStore {
                    path,
                    state: Mutex::new(StoreState::Invalid),
                    taken: Mutex::default(),
                };
                (store, Err(error))
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn taken(&self) -> MutexGuard<'_, Vec<HostId>> {
        self.taken.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes an exclusive advisory lock on `hosts.json` itself, so concurrent store instances
    /// and processes serialize their whole read-compare-write. The file is opened read-only and
    /// never created: `None` means it does not exist. A writer renames a new file over the old
    /// one, so after locking, the handle must still be the file at the path; otherwise it is
    /// released and the lock is retaken on the new file.
    fn lock_file(&self) -> Result<Option<fs::File>, StoreError> {
        for _ in 0..MAX_LOCK_ATTEMPTS {
            let file = match fs::File::open(&self.path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return match fs::symlink_metadata(&self.path) {
                        Ok(at_path) if at_path.is_symlink() => Err(StoreError::Io(
                            "hosts.json is a link that leads nowhere".to_string(),
                        )),
                        _ => Ok(None),
                    }
                }
                Err(e) => return Err(io_error(e)),
            };
            file.lock().map_err(io_error)?;
            if self.is_at_path(&file).map_err(io_error)? {
                return Ok(Some(file));
            }
        }
        Err(StoreError::Io(
            "hosts.json kept being replaced while locking it".to_string(),
        ))
    }

    /// Whether the path, links followed, still leads to this open file.
    fn is_at_path(&self, file: &fs::File) -> io::Result<bool> {
        let held = file.metadata()?;
        match fs::metadata(&self.path) {
            Ok(at_path) => Ok((at_path.dev(), at_path.ino()) == (held.dev(), held.ino())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The locked file, whose bytes must be the `loaded` ones. `None` if there is none, and was none.
    fn unchanged(&self, loaded: &[u8]) -> Result<Option<Held>, StoreError> {
        let Some(file) = self.lock_file()? else {
            return if loaded.is_empty() {
                Ok(None)
            } else {
                Err(StoreError::ChangedOnDisk)
            };
        };
        let bytes = capped(&file).map_err(io_error)?;
        if bytes != loaded || bytes.is_empty() {
            return Err(StoreError::ChangedOnDisk);
        }
        let target = fs::canonicalize(&self.path).map_err(io_error)?;
        Ok(Some(Held {
            file,
            target,
            bytes,
        }))
    }

    /// Whether the store could write the file now: it was valid and hasn't changed since. Writes
    /// nothing.
    pub fn may_write(&self) -> Result<(), StoreError> {
        match &*self.lock() {
            StoreState::Loaded { bytes } => self.unchanged(bytes).map(drop),
            StoreState::Invalid => Err(StoreError::Invalid),
        }
    }

    /// Adds this Mac at the end, by its daemon's socket and host ID, unless it is there already. A
    /// missing file is made, and never in the place of one made meanwhile. `computer` is the
    /// computer's name.
    pub fn add_this_mac(
        &self,
        computer: &str,
        socket: &str,
        host_id: &HostId,
    ) -> Result<ThisMac, StoreError> {
        let mut state = self.lock();
        let StoreState::Loaded { bytes: loaded } = &*state else {
            return Err(StoreError::Invalid);
        };
        let held = self.unchanged(loaded)?;
        let mut file: HostsFileV1 = match &held {
            Some(held) => serde_json::from_slice(&held.bytes).map_err(|_| StoreError::Invalid)?,
            None => HostsFileV1 {
                version: 1,
                hosts: Vec::new(),
            },
        };
        if let Some(there) = this_mac_in(&file.hosts, socket, host_id) {
            return Ok(there);
        }
        let names: Vec<&str> = file.hosts.iter().map(|e| e.name.as_str()).collect();
        file.hosts.push(HostEntryV1 {
            name: entry_name(computer, &names),
            ssh: None,
            combined_path: None,
            socket: Some(socket.to_owned()),
            host_id: Some(host_id.0.clone()),
        });
        let (out, mut config) = checked_bytes(&file)?;
        let added = config.hosts.pop().expect("it was just added");
        match &held {
            Some(held) => self.replace(held, &out)?,
            None => self.create_whole(&out)?,
        }
        drop(held);
        *state = StoreState::Loaded { bytes: out };
        self.taken().clear();
        Ok(ThisMac::Added(added))
    }

    /// This Mac's entries by its daemon's socket and its host ID, if that is known. The file must be
    /// the one the app loaded. Writes nothing.
    pub fn this_macs_entries(
        &self,
        socket: &str,
        host_id: Option<&HostId>,
    ) -> Result<Entries, StoreError> {
        let state = self.lock();
        let StoreState::Loaded { bytes: loaded } = &*state else {
            return Err(StoreError::Invalid);
        };
        match self.unchanged(loaded)? {
            Some(held) => entries_in(&parsed(&held)?.hosts, socket, host_id),
            None => Ok(Entries::default()),
        }
    }

    /// Takes this Mac's entries out, if they still are `listed`. From then on their IDs and `host_id`
    /// are reserved, also if there was no entry.
    pub fn take_this_mac_out(
        &self,
        socket: &str,
        host_id: Option<&HostId>,
        listed: &[String],
    ) -> Result<(), StoreError> {
        let mut state = self.lock();
        let StoreState::Loaded { bytes: loaded } = &*state else {
            return Err(StoreError::Invalid);
        };
        let held = self.unchanged(loaded)?;
        let mut file = held.as_ref().map(parsed).transpose()?;
        let hosts = file.as_ref().map_or(&[][..], |file| &file.hosts);
        if entries_in(hosts, socket, host_id)?.names != listed {
            return Err(StoreError::OtherEntries);
        }
        let gone = hosts.iter().filter(|entry| listed.contains(&entry.name));
        let recorded = gone.filter_map(|entry| entry.host_id.clone().map(HostId));
        let ids: Vec<HostId> = recorded.chain(host_id.cloned()).collect();
        if let (Some(held), Some(file), false) = (held, file.as_mut(), listed.is_empty()) {
            file.hosts.retain(|entry| !listed.contains(&entry.name));
            let (out, _) = checked_bytes(file)?;
            self.replace(&held, &out)?;
            drop(held);
            *state = StoreState::Loaded { bytes: out };
        }
        self.taken().extend(ids);
        Ok(())
    }

    /// Makes `hosts.json`, and its folder if that is missing too. The file appears whole, through a
    /// link, which replaces nothing.
    fn create_whole(&self, bytes: &[u8]) -> Result<(), StoreError> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| StoreError::Io(e.to_string()))?;
        }
        self.publish(&self.path, bytes, |temp| {
            match fs::hard_link(temp, &self.path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(StoreError::ChangedOnDisk)
                }
                done => done.map_err(io_error)?,
            }
            let _ = fs::remove_file(temp);
            Ok(())
        })
    }

    /// Puts `bytes` in the place of the held file, and leaves a link that leads there as it is.
    fn replace(&self, held: &Held, bytes: &[u8]) -> Result<(), StoreError> {
        self.publish(&held.target, bytes, |temp| self.swap(held, temp))
    }

    /// Renames `temp` over the held file, unless that isn't what it was: an editor doesn't take the
    /// lock. One that saves between this look and the rename can't be told.
    fn swap(&self, held: &Held, temp: &Path) -> Result<(), StoreError> {
        let same = self.is_at_path(&held.file).map_err(io_error)?
            && fs::canonicalize(&self.path).is_ok_and(|target| target == held.target)
            && read_capped(&held.target).is_ok_and(|bytes| bytes == held.bytes);
        if !same {
            return Err(StoreError::ChangedOnDisk);
        }
        fs::rename(temp, &held.target).map_err(io_error)
    }

    /// Writes `bytes` to a new, uniquely named temp file next to `target` and hands it to `place`.
    /// The temp file is created exclusively (`O_EXCL`), so an existing entry at a candidate name,
    /// symlinks included, is skipped and never followed or truncated.
    fn publish(
        &self,
        target: &Path,
        bytes: &[u8],
        place: impl Fn(&Path) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let first = NEXT_TEMP.fetch_add(MAX_TEMP_ATTEMPTS, Ordering::Relaxed);
        self.publish_from(first, target, bytes, place)
    }

    fn publish_from(
        &self,
        first: u64,
        target: &Path,
        bytes: &[u8],
        place: impl Fn(&Path) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        for n in first..first + MAX_TEMP_ATTEMPTS {
            let temp = temp_beside(target, n);
            let mut file = match OpenOptions::new().write(true).create_new(true).open(&temp) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_error(e)),
            };
            let result = self
                .match_private_mode(&file)
                .and_then(|()| file.write_all(bytes))
                .and_then(|()| file.sync_all())
                .map_err(io_error)
                .and_then(|()| {
                    drop(file);
                    place(&temp)
                });
            if result.is_err() {
                let _ = fs::remove_file(&temp);
            }
            return result;
        }
        Err(StoreError::Io(
            "no free temporary file name next to hosts.json".to_string(),
        ))
    }

    /// If `hosts.json` is private to its owner (no group or other bits), the replacement is too
    /// (0600). Otherwise the temp file keeps the default mode from the umask.
    #[cfg(unix)]
    fn match_private_mode(&self, file: &fs::File) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        match fs::metadata(&self.path) {
            Ok(meta) if meta.permissions().mode() & 0o077 == 0 => {
                file.set_permissions(fs::Permissions::from_mode(0o600))
            }
            _ => Ok(()),
        }
    }

    #[cfg(not(unix))]
    fn match_private_mode(&self, _file: &fs::File) -> io::Result<()> {
        Ok(())
    }
}

fn io_error(e: io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

fn temp_beside(target: &Path, n: u64) -> PathBuf {
    target.with_file_name(format!("{TEMP_PREFIX}{}.{n}.tmp", std::process::id()))
}

/// The file's bytes, once they are found to be a `hosts.json` that loads.
fn checked_bytes(file: &HostsFileV1) -> Result<(Vec<u8>, HostsConfig), StoreError> {
    let mut out = serde_json::to_vec_pretty(file).map_err(|e| StoreError::Io(e.to_string()))?;
    out.push(b'\n');
    let config = parse_hosts(&out).map_err(StoreError::WouldBeInvalid)?;
    Ok((out, config))
}

/// What the entries say of this Mac: a host with its ID, else one with its socket. Of several with
/// its socket, one that records another ID counts first, wherever it stands. An `ssh` entry without
/// an ID may be this Mac too, which only its first contact can tell.
fn this_mac_in(hosts: &[HostEntryV1], socket: &str, host_id: &HostId) -> Option<ThisMac> {
    if let Some(entry) = hosts
        .iter()
        .find(|e| e.host_id.as_ref() == Some(&host_id.0))
    {
        return Some(ThisMac::Listed {
            name: entry.name.clone(),
        });
    }
    let at_socket: Vec<&HostEntryV1> = hosts
        .iter()
        .filter(|e| e.socket.as_deref().is_some_and(|s| same_file(s, socket)))
        .collect();
    let other = at_socket.iter().find_map(|e| {
        Some(ThisMac::OtherId {
            name: e.name.clone(),
            recorded: HostId(e.host_id.clone()?),
        })
    });
    other.or_else(|| {
        at_socket.first().map(|e| ThisMac::Listed {
            name: e.name.clone(),
        })
    })
}

/// The entries with this Mac's host ID, over SSH too, and those with its socket and no ID. Without
/// an ID to go by, all with its socket.
fn entries_in(
    hosts: &[HostEntryV1],
    socket: &str,
    host_id: Option<&HostId>,
) -> Result<Entries, StoreError> {
    let mut entries = Entries::default();
    for entry in hosts {
        let at_socket = (entry.socket.as_deref()).is_some_and(|other| same_file(other, socket));
        let is_ours = match (&entry.host_id, host_id) {
            (Some(recorded), Some(ours)) if *recorded == ours.0 => true,
            (Some(recorded), Some(_)) if at_socket => {
                return Err(StoreError::OtherId {
                    name: entry.name.clone(),
                    recorded: HostId(recorded.clone()),
                })
            }
            _ => at_socket,
        };
        if is_ours {
            entries.names.push(entry.name.clone());
        } else if entry.ssh.is_some() && entry.host_id.is_none() {
            entries.unsure.push(entry.name.clone());
        }
    }
    Ok(entries)
}

fn parsed(held: &Held) -> Result<HostsFileV1, StoreError> {
    serde_json::from_slice(&held.bytes).map_err(|_| StoreError::Invalid)
}

pub(super) fn same_file(a: &str, b: &str) -> bool {
    a == b || real(a).is_some_and(|a| Some(a) == real(b))
}

/// Where `path` is once links are followed. A daemon that stopped leaves no socket: then its folder's
/// place counts.
fn real(path: &str) -> Option<PathBuf> {
    fs::canonicalize(path).ok().or_else(|| {
        let path = Path::new(path);
        // The socket's own name can be a link too.
        let path = path
            .parent()?
            .join(fs::read_link(path).unwrap_or_else(|_| path.to_owned()));
        Some(
            fs::canonicalize(path.parent()?)
                .ok()?
                .join(path.file_name()?),
        )
    })
}

/// Reads at most one byte past [`MAX_FILE_BYTES`], enough for [`parse_hosts`] to refuse a file
/// that is too big without reading all of it.
fn read_capped(path: &Path) -> io::Result<Vec<u8>> {
    capped(&fs::File::open(path)?)
}

fn capped(file: &fs::File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl HostIdStore for HostsStore {
    fn record_first_contact(&self, name: &str, host_id: &HostId) -> Result<(), StoreError> {
        let mut state = self.lock();
        let StoreState::Loaded { bytes: loaded } = &*state else {
            return Err(StoreError::Invalid);
        };
        if self.taken().contains(host_id) {
            return Err(StoreError::TakenOut);
        }
        let Some(held) = self.unchanged(loaded)? else {
            return Err(StoreError::NoSuchEntry);
        };
        let mut file: HostsFileV1 =
            serde_json::from_slice(&held.bytes).map_err(|_| StoreError::Invalid)?;
        let Some(index) = file.hosts.iter().position(|e| e.name == name) else {
            return Err(StoreError::NoSuchEntry);
        };
        if let Some(existing) = &file.hosts[index].host_id {
            return Err(StoreError::AlreadyRecorded(HostId(existing.clone())));
        }
        if let Some(other) = file
            .hosts
            .iter()
            .find(|e| e.host_id.as_deref() == Some(host_id.0.as_str()))
        {
            return Err(StoreError::DuplicateHostId {
                other: other.name.clone(),
            });
        }
        file.hosts[index].host_id = Some(host_id.0.clone());
        let (out, _) = checked_bytes(&file)?;
        self.replace(&held, &out)?;
        drop(held);
        *state = StoreState::Loaded { bytes: out };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::fresh_dir;
    use std::os::unix::fs::symlink;

    use serde_json::json;

    use super::*;

    const ID_A: &str = "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c";
    const ID_B: &str = "0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c";

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            TestDir(fresh_dir(&std::env::temp_dir(), "combine-hosts-config"))
        }

        fn file(&self) -> PathBuf {
            self.0.join("hosts.json")
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_leftovers(dir: &TestDir) -> Vec<String> {
        fs::read_dir(&dir.0)
            .expect("list test dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(TEMP_PREFIX) && n.ends_with(".tmp"))
            .collect()
    }

    fn parse(text: &str) -> Result<HostsConfig, ConfigError> {
        parse_hosts(text.as_bytes())
    }

    fn error_text(text: &str) -> String {
        parse(text).expect_err("should be invalid").to_string()
    }

    fn one_entry(entry: &str) -> String {
        format!(r#"{{"version": 1, "hosts": [{entry}]}}"#)
    }

    fn id(s: &str) -> HostId {
        HostId(s.to_string())
    }

    fn store_with(dir: &TestDir, text: &str) -> HostsStore {
        fs::write(dir.file(), text).expect("write hosts.json");
        let (store, config) = HostsStore::load(dir.file());
        config.expect("valid hosts.json");
        store
    }

    #[test]
    fn parses_ssh_and_local_entries_in_file_order() {
        let text = format!(
            r#"{{"version": 1, "hosts": [
                {{"name": "this-mac", "socket": "/tmp/combine-local/combined.sock"}},
                {{"name": "mini", "ssh": "mini", "combined_path": "/usr/local/bin/combined", "host_id": "{ID_A}"}}
            ]}}"#
        );
        let config = parse(&text).expect("valid");
        assert_eq!(
            config.hosts,
            vec![
                HostConfig {
                    name: "this-mac".to_string(),
                    host_id: None,
                    transport: Transport::Local {
                        socket: PathBuf::from("/tmp/combine-local/combined.sock")
                    },
                },
                HostConfig {
                    name: "mini".to_string(),
                    host_id: Some(id(ID_A)),
                    transport: Transport::Ssh {
                        destination: "mini".to_string(),
                        combined_path: "/usr/local/bin/combined".to_string()
                    },
                },
            ]
        );
    }

    #[test]
    fn defaults_combined_path() {
        let config = parse(&one_entry(r#"{"name": "mini", "ssh": "user@mini"}"#)).expect("valid");
        assert_eq!(
            config.hosts[0].transport,
            Transport::Ssh {
                destination: "user@mini".to_string(),
                combined_path: DEFAULT_COMBINED_PATH.to_string()
            }
        );
    }

    #[test]
    fn rejects_missing_version() {
        assert_eq!(
            error_text(r#"{"hosts": []}"#),
            "hosts.json has no \"version\" field"
        );
        assert_eq!(error_text("[]"), "hosts.json is not a JSON object");
        assert!(error_text("{").starts_with("hosts.json is not valid JSON: "));
    }

    #[test]
    fn rejects_unsupported_version() {
        assert_eq!(
            error_text(r#"{"version": 2, "hosts": []}"#),
            "hosts.json has version 2; this Combine reads version 1"
        );
    }

    #[test]
    fn a_fraction_or_exponent_version_is_not_echoed() {
        for version in ["1e2", "1.0", "1.5"] {
            assert_eq!(
                error_text(&format!(r#"{{"version": {version}, "hosts": []}}"#)),
                "hosts.json has an unsupported \"version\"; this Combine reads version 1",
                "{version}"
            );
        }
        assert_eq!(
            error_text(r#"{"version": -3, "hosts": []}"#),
            "hosts.json has version -3; this Combine reads version 1"
        );
    }

    #[test]
    fn rejects_repeated_keys() {
        let top = error_text(r#"{"version": 1, "hosts": [], "hosts": []}"#);
        assert!(
            top.starts_with("hosts.json does not match the schema: duplicate field"),
            "{top}"
        );
        let entry = error_text(&one_entry(r#"{"name": "a", "ssh": "a", "ssh": "b"}"#));
        assert!(
            entry.starts_with("hosts.json does not match the schema: duplicate field"),
            "{entry}"
        );
    }

    #[test]
    fn rejects_non_number_version() {
        assert_eq!(
            error_text(r#"{"version": "x\u001b[31m", "hosts": []}"#),
            "hosts.json has a \"version\" that is not a number; this Combine reads version 1"
        );
    }

    #[test]
    fn rejects_unknown_fields() {
        let top = error_text(r#"{"version": 1, "hosts": [], "extra": true}"#);
        assert!(
            top.starts_with("hosts.json does not match the schema: "),
            "{top}"
        );
        let entry = error_text(&one_entry(r#"{"name": "a", "ssh": "a", "port": 22}"#));
        assert!(
            entry.starts_with("hosts.json does not match the schema: "),
            "{entry}"
        );
    }

    #[test]
    fn rejects_duplicate_names() {
        let text = format!(
            "{},{}",
            r#"{"name": "a", "ssh": "a"}"#, r#"{"name": "a", "ssh": "b"}"#
        );
        assert_eq!(
            error_text(&one_entry(&text)),
            "hosts.json host 2: name is used by host 1"
        );
    }

    #[test]
    fn rejects_duplicate_host_ids() {
        let text = format!(
            r#"{{"name": "a", "ssh": "a", "host_id": "{ID_A}"}},{{"name": "b", "ssh": "b", "host_id": "{ID_A}"}}"#
        );
        assert_eq!(
            error_text(&one_entry(&text)),
            "hosts.json host 2: \"host_id\" is also used by host 1"
        );
    }

    #[test]
    fn rejects_both_or_neither_transport() {
        assert_eq!(
            error_text(&one_entry(
                r#"{"name": "a", "ssh": "a", "socket": "/tmp/a.sock"}"#
            )),
            "hosts.json host 1: has both \"ssh\" and \"socket\""
        );
        assert_eq!(
            error_text(&one_entry(r#"{"name": "a"}"#)),
            "hosts.json host 1: needs \"ssh\" or \"socket\""
        );
        assert_eq!(
            error_text(&one_entry(
                r#"{"name": "a", "socket": "/tmp/a.sock", "combined_path": "/x"}"#
            )),
            "hosts.json host 1: \"combined_path\" is only for \"ssh\" hosts"
        );
    }

    #[test]
    fn rejects_unsafe_combined_path() {
        let reason = "hosts.json host 1: \"combined_path\" must be an absolute path made of letters, digits and . _ / + -";
        for path in [
            "combined",
            "/opt/a b/combined",
            "/opt/$(x)",
            "/opt/a;b",
            "/opt/\u{e9}",
        ] {
            let entry = format!(r#"{{"name": "a", "ssh": "a", "combined_path": "{path}"}}"#);
            assert_eq!(error_text(&one_entry(&entry)), reason, "{path}");
        }
        let long = format!("/{}", "a".repeat(1024));
        let entry = format!(r#"{{"name": "a", "ssh": "a", "combined_path": "{long}"}}"#);
        assert_eq!(error_text(&one_entry(&entry)), reason);
    }

    #[test]
    fn rejects_destination_starting_with_dash() {
        let reason = "hosts.json host 1: \"ssh\" must be an SSH destination such as mini or user@host, not starting with \"-\"";
        for dest in ["-oProxyCommand=x", "", "a b", "a\\tb"] {
            let entry = format!(r#"{{"name": "a", "ssh": "{dest}"}}"#);
            assert_eq!(error_text(&one_entry(&entry)), reason, "{dest:?}");
        }
    }

    #[test]
    fn rejects_socket_path_over_103_bytes() {
        let ok = format!("/{}", "a".repeat(102));
        assert!(parse(&one_entry(&format!(r#"{{"name": "a", "socket": "{ok}"}}"#))).is_ok());
        let long = format!("/{}", "a".repeat(103));
        assert_eq!(
            error_text(&one_entry(&format!(
                r#"{{"name": "a", "socket": "{long}"}}"#
            ))),
            "hosts.json host 1: \"socket\" is 104 bytes; macOS allows at most 103"
        );
        assert_eq!(
            error_text(&one_entry(r#"{"name": "a", "socket": "relative.sock"}"#)),
            "hosts.json host 1: \"socket\" must be an absolute path"
        );
    }

    #[test]
    fn rejects_socket_with_control_characters() {
        assert_eq!(
            error_text(&one_entry(
                r#"{"name": "a", "socket": "/tmp/a\u001b.sock"}"#
            )),
            "hosts.json host 1: \"socket\" has control characters"
        );
    }

    #[test]
    fn rejects_invalid_host_id() {
        for bad in ["", "not-a-uuid", &ID_A.to_uppercase()] {
            let entry = format!(r#"{{"name": "a", "ssh": "a", "host_id": "{bad}"}}"#);
            assert_eq!(
                error_text(&one_entry(&entry)),
                "hosts.json host 1: \"host_id\" must be a lowercase UUID",
                "{bad}"
            );
        }
        assert!(parse(&one_entry(r#"{"name": "a", "ssh": "a", "host_id": null}"#)).is_ok());
    }

    #[test]
    fn rejects_file_over_1_mib() {
        let mut bytes = br#"{"version": 1, "hosts": []}"#.to_vec();
        bytes.resize((1 << 20) + 1, b' ');
        assert_eq!(
            parse_hosts(&bytes).expect_err("too big").to_string(),
            "hosts.json is over 1 MiB"
        );
        bytes.truncate(1 << 20);
        assert!(parse_hosts(&bytes).is_ok());
    }

    #[test]
    fn entry_errors_name_the_position() {
        let name = "n".repeat(1000);
        let entry = format!(r#"{{"name": "{name}", "ssh": "a"}}"#);
        assert_eq!(
            error_text(&one_entry(&entry)),
            "hosts.json host 1: name is longer than 64 characters"
        );
        assert_eq!(
            error_text(&one_entry(r#"{"name": " a", "ssh": "a"}"#)),
            "hosts.json host 1: name is empty or has surrounding spaces"
        );
        assert_eq!(
            error_text(&one_entry(r#"{"name": "a\u001bb", "ssh": "a"}"#)),
            "hosts.json host 1: name has control characters"
        );
    }

    #[test]
    fn missing_file_means_no_hosts() {
        let dir = TestDir::new();
        let (store, config) = HostsStore::load(dir.file());
        assert_eq!(config.expect("no hosts"), HostsConfig { hosts: Vec::new() });
        assert_eq!(store.path(), dir.file());
        assert_eq!(
            store.record_first_contact("mini", &id(ID_A)),
            Err(StoreError::NoSuchEntry)
        );
        assert!(!dir.file().exists());
    }

    #[test]
    fn an_unreadable_file_is_invalid_and_names_only_the_error_kind() {
        let dir = TestDir::new();
        fs::create_dir(dir.file()).expect("a directory where hosts.json goes");
        let (store, config) = HostsStore::load(dir.file());
        assert_eq!(
            config.expect_err("unreadable").to_string(),
            "hosts.json could not be read: is a directory"
        );
        assert_eq!(
            store.record_first_contact("mini", &id(ID_A)),
            Err(StoreError::Invalid)
        );
        assert!(temp_leftovers(&dir).is_empty());
    }

    #[test]
    fn load_refuses_a_file_over_1_mib() {
        let dir = TestDir::new();
        let mut bytes = br#"{"version": 1, "hosts": []}"#.to_vec();
        bytes.resize(3 << 20, b' ');
        fs::write(dir.file(), &bytes).expect("write");
        assert_eq!(
            read_capped(&dir.file()).expect("read").len(),
            MAX_FILE_BYTES + 1,
            "the read stops one byte past the cap"
        );
        let (store, config) = HostsStore::load(dir.file());
        assert_eq!(
            config.expect_err("too big").to_string(),
            "hosts.json is over 1 MiB"
        );
        assert_eq!(
            store.record_first_contact("mini", &id(ID_A)),
            Err(StoreError::Invalid)
        );
    }

    #[test]
    fn records_first_contact_with_safe_write() {
        let dir = TestDir::new();
        let store = store_with(
            &dir,
            r#"{"version": 1, "hosts": [{"name": "this-mac", "socket": "/tmp/a.sock"}, {"name": "mini", "ssh": "mini"}]}"#,
        );
        store
            .record_first_contact("mini", &id(ID_A))
            .expect("recorded");
        assert!(temp_leftovers(&dir).is_empty());
        let written = fs::read_to_string(dir.file()).expect("read");
        assert!(written.ends_with("}\n"));
        let value: Value = serde_json::from_str(&written).expect("json");
        assert_eq!(
            value,
            serde_json::json!({
                "version": 1,
                "hosts": [
                    {"name": "this-mac", "socket": "/tmp/a.sock"},
                    {"name": "mini", "ssh": "mini", "host_id": ID_A}
                ]
            })
        );
        assert!(!written.contains("combined_path"));
        let (_, reloaded) = HostsStore::load(dir.file());
        assert_eq!(reloaded.expect("valid").hosts[1].host_id, Some(id(ID_A)));
    }

    #[test]
    fn never_overwrites_invalid_file() {
        let dir = TestDir::new();
        let bytes = br#"{"version": 2, "hosts": []}"#;
        fs::write(dir.file(), bytes).expect("write");
        let (store, config) = HostsStore::load(dir.file());
        assert!(config.is_err());
        assert_eq!(
            store.record_first_contact("mini", &id(ID_A)),
            Err(StoreError::Invalid)
        );
        assert_eq!(fs::read(dir.file()).expect("read"), bytes);
        assert!(temp_leftovers(&dir).is_empty());
    }

    #[test]
    fn refuses_write_when_changed_on_disk() {
        let dir = TestDir::new();
        let store = store_with(
            &dir,
            r#"{"version": 1, "hosts": [{"name": "mini", "ssh": "mini"}]}"#,
        );
        let edited = br#"{"version": 1, "hosts": [{"name": "mini", "ssh": "other"}]}"#;
        fs::write(dir.file(), edited).expect("edit");
        assert_eq!(
            store.record_first_contact("mini", &id(ID_A)),
            Err(StoreError::ChangedOnDisk)
        );
        assert_eq!(fs::read(dir.file()).expect("read"), edited);
    }

    #[test]
    fn never_rewrites_recorded_host_id() {
        let dir = TestDir::new();
        let text = format!(
            r#"{{"version": 1, "hosts": [{{"name": "mini", "ssh": "mini", "host_id": "{ID_A}"}}]}}"#
        );
        let store = store_with(&dir, &text);
        assert_eq!(
            store.record_first_contact("mini", &id(ID_B)),
            Err(StoreError::AlreadyRecorded(id(ID_A)))
        );
        assert_eq!(fs::read_to_string(dir.file()).expect("read"), text);
        assert_eq!(
            store.record_first_contact("gone", &id(ID_B)),
            Err(StoreError::NoSuchEntry)
        );
    }

    #[test]
    fn refuses_first_contact_with_another_entrys_host_id() {
        let dir = TestDir::new();
        let text = format!(
            r#"{{"version": 1, "hosts": [{{"name": "mini", "ssh": "mini", "host_id": "{ID_A}"}}, {{"name": "spare", "ssh": "spare"}}]}}"#
        );
        let store = store_with(&dir, &text);
        assert_eq!(
            store.record_first_contact("spare", &id(ID_A)),
            Err(StoreError::DuplicateHostId {
                other: "mini".to_string()
            })
        );
        assert_eq!(fs::read_to_string(dir.file()).expect("read"), text);
    }

    const TWO_HOSTS: &str = r#"{"version": 1, "hosts": [{"name": "mini", "ssh": "mini"}, {"name": "spare", "ssh": "spare"}]}"#;

    #[cfg(unix)]
    fn replace_from(store: &HostsStore, first: u64, bytes: &[u8]) -> Result<(), StoreError> {
        store.publish_from(first, store.path(), bytes, |temp| {
            fs::rename(temp, store.path()).map_err(io_error)
        })
    }

    #[test]
    fn refuses_to_follow_a_symlink_at_the_temp_path() {
        let dir = TestDir::new();
        let store = store_with(&dir, TWO_HOSTS);
        let sentinel = dir.0.join("unrelated.txt");
        fs::write(&sentinel, b"keep me").expect("sentinel");
        symlink(&sentinel, dir.0.join(".hosts.json.tmp")).expect("old name");
        symlink(&sentinel, temp_beside(store.path(), 5000)).expect("first candidate");

        replace_from(&store, 5000, b"{\"version\": 1, \"hosts\": []}\n")
            .expect("skips the symlink");
        assert_eq!(fs::read(&sentinel).expect("read"), b"keep me");
        let meta = fs::symlink_metadata(dir.file()).expect("meta");
        assert!(meta.file_type().is_file() && !meta.file_type().is_symlink());

        let store = store_with(&dir, TWO_HOSTS);
        store
            .record_first_contact("mini", &id(ID_A))
            .expect("recorded");
        assert_eq!(fs::read(&sentinel).expect("read"), b"keep me");
        let meta = fs::symlink_metadata(dir.file()).expect("meta");
        assert!(meta.file_type().is_file());
        assert!(fs::read_to_string(dir.file()).expect("read").contains(ID_A));
    }

    #[test]
    fn a_pre_existing_temp_name_is_skipped_not_truncated() {
        let dir = TestDir::new();
        let store = store_with(&dir, TWO_HOSTS);
        fs::write(temp_beside(store.path(), 7000), b"someone else's file").expect("planted");
        replace_from(&store, 7000, b"new bytes").expect("written");
        assert_eq!(
            fs::read(temp_beside(store.path(), 7000)).expect("read"),
            b"someone else's file"
        );
        assert_eq!(fs::read(dir.file()).expect("read"), b"new bytes");

        for n in 8000..8000 + MAX_TEMP_ATTEMPTS {
            fs::write(temp_beside(store.path(), n), b"taken").expect("planted");
        }
        let err = replace_from(&store, 8000, b"x").expect_err("all taken");
        assert!(matches!(err, StoreError::Io(_)));
        assert_eq!(fs::read(dir.file()).expect("read"), b"new bytes");
    }

    #[test]
    fn a_failed_write_removes_its_temp_file() {
        let dir = TestDir::new();
        let store = store_with(&dir, TWO_HOSTS);
        fs::remove_file(dir.file()).expect("remove hosts.json");
        fs::create_dir(dir.file()).expect("a directory the rename cannot replace");
        let err = replace_from(&store, 9000, b"new bytes").expect_err("the rename fails");
        assert!(matches!(err, StoreError::Io(_)), "{err:?}");
        assert!(temp_leftovers(&dir).is_empty());
        assert!(dir.file().is_dir());
    }

    #[test]
    fn two_store_instances_do_not_corrupt_each_other() {
        let dir = TestDir::new();
        fs::write(dir.file(), TWO_HOSTS).expect("write");
        let (first, _) = HostsStore::load(dir.file());
        let (second, _) = HostsStore::load(dir.file());
        first
            .record_first_contact("mini", &id(ID_A))
            .expect("first");
        assert_eq!(
            second.record_first_contact("spare", &id(ID_B)),
            Err(StoreError::ChangedOnDisk)
        );
        let file: HostsFileV1 =
            serde_json::from_slice(&fs::read(dir.file()).expect("read")).expect("valid json");
        assert_eq!(file.hosts[0].host_id.as_deref(), Some(ID_A));
        assert_eq!(file.hosts[1].host_id, None);
        assert!(temp_leftovers(&dir).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn private_file_mode_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TestDir::new();
        let store = store_with(&dir, TWO_HOSTS);
        fs::set_permissions(dir.file(), fs::Permissions::from_mode(0o600)).expect("chmod");
        store
            .record_first_contact("mini", &id(ID_A))
            .expect("recorded");
        let mode = fs::metadata(dir.file()).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn concurrent_store_instances_never_lose_a_record() {
        use std::sync::Barrier;
        use std::thread;

        for round in 0..60 {
            let dir = TestDir::new();
            fs::write(dir.file(), TWO_HOSTS).expect("write");
            let (first, _) = HostsStore::load(dir.file());
            let (second, _) = HostsStore::load(dir.file());
            let barrier = Barrier::new(2);
            let (a, b) = thread::scope(|scope| {
                let a = scope.spawn(|| {
                    barrier.wait();
                    first.record_first_contact("mini", &id(ID_A))
                });
                let b = scope.spawn(|| {
                    barrier.wait();
                    second.record_first_contact("spare", &id(ID_B))
                });
                (a.join().expect("thread a"), b.join().expect("thread b"))
            });
            let file: HostsFileV1 =
                serde_json::from_slice(&fs::read(dir.file()).expect("read")).expect("valid json");
            let recorded: Vec<Option<&str>> =
                file.hosts.iter().map(|h| h.host_id.as_deref()).collect();
            match (a, b) {
                (Ok(()), Err(StoreError::ChangedOnDisk)) => {
                    assert_eq!(recorded, [Some(ID_A), None], "round {round}")
                }
                (Err(StoreError::ChangedOnDisk), Ok(())) => {
                    assert_eq!(recorded, [None, Some(ID_B)], "round {round}")
                }
                other => panic!("round {round}: unexpected outcomes {other:?}"),
            }
            assert!(temp_leftovers(&dir).is_empty(), "round {round}");
        }
    }

    const SOCKET: &str = "/nowhere/data/combined.sock";

    fn add(store: &HostsStore) -> Result<ThisMac, StoreError> {
        store.add_this_mac("Studio", SOCKET, &id(ID_A))
    }

    fn this_mac(name: &str) -> HostConfig {
        HostConfig {
            name: name.to_string(),
            host_id: Some(id(ID_A)),
            transport: Transport::Local {
                socket: PathBuf::from(SOCKET),
            },
        }
    }

    #[test]
    fn add_this_mac_makes_a_missing_file_and_its_folder() {
        let dir = TestDir::new();
        let path = dir.0.join("app data").join("hosts.json");
        let (store, loaded) = HostsStore::load(path.clone());
        assert!(loaded.expect("no file is no hosts").hosts.is_empty());
        assert_eq!(add(&store), Ok(ThisMac::Added(this_mac("Studio"))));
        let bytes = fs::read(&path).expect("read");
        assert_eq!(
            parse_hosts(&bytes).expect("valid").hosts,
            [this_mac("Studio")]
        );
        let files = fs::read_dir(path.parent().expect("folder")).expect("list");
        assert_eq!(files.count(), 1, "no temporary file is left");
        // The store goes on from what it wrote.
        assert_eq!(
            add(&store),
            Ok(ThisMac::Listed {
                name: "Studio".to_string()
            })
        );
        assert_eq!(fs::read(&path).expect("read"), bytes);
    }

    #[test]
    fn add_this_mac_appends_one_entry_and_keeps_the_others() {
        let dir = TestDir::new();
        let text = r#"{"version": 1, "hosts": [
            {"name": "Studio", "ssh": "me@studio", "combined_path": "/opt/bin/combined"},
            {"name": "mini", "ssh": "mini"}]}"#;
        let store = store_with(&dir, text);
        let mut expected = parse_hosts(text.as_bytes()).expect("valid").hosts;
        expected.push(this_mac("Studio 2"));
        assert_eq!(add(&store), Ok(ThisMac::Added(this_mac("Studio 2"))));
        let bytes = fs::read(dir.file()).expect("read");
        assert_eq!(parse_hosts(&bytes).expect("valid").hosts, expected);
        // Another host's first contact is still recorded, and one with this Mac's ID is refused.
        assert_eq!(
            store.record_first_contact("Studio", &id(ID_A)),
            Err(StoreError::DuplicateHostId {
                other: "Studio 2".to_string()
            })
        );
        store
            .record_first_contact("mini", &id(ID_B))
            .expect("recorded");
        assert!(temp_leftovers(&dir).is_empty());
    }

    #[test]
    fn add_this_mac_writes_nothing_when_an_entry_has_its_socket_or_id() {
        let listed = || ThisMac::Listed {
            name: "there".to_string(),
        };
        let real = TestDir::new();
        let socket = real.0.join("combined.sock");
        fs::write(&socket, b"").expect("a file in the socket's place");
        let other_way = real.0.join("link");
        symlink(&real.0, &other_way).expect("link");
        let socket = socket.to_str().expect("UTF-8").to_string();
        let other_way = other_way.join("combined.sock");
        for (entry, expected) in [
            (serde_json::json!({ "socket": socket }), listed()),
            (serde_json::json!({ "socket": other_way }), listed()),
            (
                serde_json::json!({ "socket": socket, "host_id": ID_A }),
                listed(),
            ),
            (
                serde_json::json!({ "socket": "/other.sock", "host_id": ID_A }),
                listed(),
            ),
            (
                serde_json::json!({ "ssh": "studio", "host_id": ID_A }),
                listed(),
            ),
            (
                serde_json::json!({ "socket": socket, "host_id": ID_B }),
                ThisMac::OtherId {
                    name: "there".to_string(),
                    recorded: id(ID_B),
                },
            ),
        ] {
            let dir = TestDir::new();
            let mut entry = entry;
            entry["name"] = "there".into();
            let text = serde_json::json!({ "version": 1, "hosts": [entry] }).to_string();
            let store = store_with(&dir, &text);
            assert_eq!(
                store.add_this_mac("Studio", &socket, &id(ID_A)),
                Ok(expected),
                "{text}"
            );
            assert_eq!(fs::read(dir.file()).expect("read"), text.as_bytes());
        }
    }

    #[test]
    fn add_this_mac_leaves_a_file_made_changed_or_deleted_meanwhile() {
        for made in ["", r#"{"version": 1, "hosts": []}"#, "not JSON"] {
            let dir = TestDir::new();
            let (store, _) = HostsStore::load(dir.file());
            fs::write(dir.file(), made).expect("made meanwhile");
            assert_eq!(add(&store), Err(StoreError::ChangedOnDisk), "{made:?}");
            assert_eq!(fs::read(dir.file()).expect("read"), made.as_bytes());

            // The same, made after the look and right before the file is put in its place.
            assert_eq!(store.create_whole(b"new"), Err(StoreError::ChangedOnDisk));
            assert_eq!(fs::read(dir.file()).expect("read"), made.as_bytes());

            let store = store_with(&dir, TWO_HOSTS);
            fs::write(dir.file(), made).expect("changed meanwhile");
            assert_eq!(add(&store), Err(StoreError::ChangedOnDisk), "{made:?}");
            assert_eq!(fs::read(dir.file()).expect("read"), made.as_bytes());
            assert!(temp_leftovers(&dir).is_empty());
        }
        let dir = TestDir::new();
        let store = store_with(&dir, TWO_HOSTS);
        fs::remove_file(dir.file()).expect("deleted meanwhile");
        assert_eq!(add(&store), Err(StoreError::ChangedOnDisk));
        assert!(!dir.file().exists());
    }

    #[test]
    fn add_this_mac_refuses_an_invalid_file_and_an_entry_that_would_make_it_so() {
        let dir = TestDir::new();
        fs::write(dir.file(), "{").expect("write");
        let (store, loaded) = HostsStore::load(dir.file());
        loaded.expect_err("invalid");
        assert_eq!(add(&store), Err(StoreError::Invalid));
        assert_eq!(fs::read(dir.file()).expect("read"), b"{");

        let dir = TestDir::new();
        let (store, _) = HostsStore::load(dir.file());
        let long = format!("/{}", "x".repeat(MAX_SOCKET_PATH_BYTES));
        let error = store
            .add_this_mac("Studio", &long, &id(ID_A))
            .expect_err("too long a socket");
        assert_eq!(
            error.to_string(),
            "Combine did not write hosts.json: hosts.json host 1: \"socket\" is 104 bytes; macOS allows at most 103"
        );
        assert!(!dir.file().exists());
    }

    /// Each way of writing: this Mac's entry, and another host's ID.
    type Write = fn(&HostsStore) -> Result<(), StoreError>;
    const WRITES: [Write; 2] = [
        |store| add(store).map(drop),
        |store| store.record_first_contact("mini", &id(ID_B)),
    ];
    const MINI: &str = r#"{"version": 1, "hosts": [{"name": "mini", "ssh": "mini"}]}"#;

    #[test]
    fn a_save_after_the_new_file_was_begun_is_kept() {
        let edited: &[u8] = br#"{"version": 1, "hosts": []}"#;
        let by_rename = |dir: &TestDir| {
            fs::write(dir.0.join("editor"), edited).expect("save");
            fs::rename(dir.0.join("editor"), dir.file()).expect("rename");
        };
        let in_place = |dir: &TestDir| fs::write(dir.file(), edited).expect("save");
        for save in [&by_rename as &dyn Fn(&TestDir), &in_place] {
            let dir = TestDir::new();
            let store = store_with(&dir, MINI);
            let held = store.unchanged(MINI.as_bytes()).expect("as it was");
            let held = held.expect("a file");
            let done = store.publish(&held.target, b"new", |temp| {
                save(&dir);
                store.swap(&held, temp)
            });
            assert_eq!(done, Err(StoreError::ChangedOnDisk));
            assert_eq!(fs::read(dir.file()).expect("read"), edited);
            assert!(temp_leftovers(&dir).is_empty());
            assert_eq!(store.replace(&held, b"new"), Err(StoreError::ChangedOnDisk));
        }
        // The same bytes in another file are a save too.
        let dir = TestDir::new();
        let store = store_with(&dir, MINI);
        let held = store.unchanged(MINI.as_bytes()).expect("as it was");
        fs::write(dir.0.join("editor"), MINI).expect("save");
        fs::rename(dir.0.join("editor"), dir.file()).expect("rename");
        assert_eq!(
            store.replace(&held.expect("a file"), b"new"),
            Err(StoreError::ChangedOnDisk)
        );
    }

    #[test]
    fn a_link_stays_and_the_file_it_leads_to_is_written() {
        for write in WRITES {
            let (dir, elsewhere) = (TestDir::new(), TestDir::new());
            let real = elsewhere.0.join("my hosts.json");
            fs::write(&real, MINI).expect("write");
            symlink(&real, dir.file()).expect("link");
            let (store, loaded) = HostsStore::load(dir.file());
            loaded.expect("valid");
            write(&store).expect("written");
            assert_eq!(fs::read_link(dir.file()).expect("still a link"), real);
            assert!(!fs::symlink_metadata(&real).expect("there").is_symlink());
            assert_ne!(fs::read(&real).expect("read"), MINI.as_bytes());
            assert!(temp_leftovers(&dir).is_empty() && temp_leftovers(&elsewhere).is_empty());
            // It is what the next start reads, and what the store goes on from.
            let hosts = HostsStore::load(dir.file()).1.expect("valid").hosts;
            assert!(hosts.iter().any(|h| h.host_id.is_some()));
            assert_eq!(add(&store).map(drop), Ok(()));

            // Led elsewhere meanwhile.
            let other = elsewhere.0.join("other.json");
            fs::write(&other, MINI).expect("write");
            fs::remove_file(dir.file()).expect("unlink");
            symlink(&other, dir.file()).expect("link");
            assert_eq!(write(&store), Err(StoreError::ChangedOnDisk));
            assert_eq!(fs::read(&other).expect("read"), MINI.as_bytes());
        }
    }

    #[test]
    fn a_link_that_leads_nowhere_is_refused() {
        let dir = TestDir::new();
        let nowhere = dir.0.join("nowhere.json");
        symlink(&nowhere, dir.file()).expect("link");
        let (store, _) = HostsStore::load(dir.file());
        let error = add(&store).expect_err("refused");
        assert_eq!(
            error.detail().as_deref(),
            Some("hosts.json is a link that leads nowhere")
        );
        assert_eq!(fs::read_link(dir.file()).expect("still a link"), nowhere);
        assert!(!nowhere.exists());
        assert!(temp_leftovers(&dir).is_empty());
    }

    #[test]
    fn no_write_makes_the_file_too_large_to_load() {
        // Just under the limit, in the layout the store writes itself, so that any entry or ID more
        // is over it.
        let mut file: HostsFileV1 = serde_json::from_str(MINI).expect("valid");
        let filler = |n: usize, len: usize| HostEntryV1 {
            name: format!("filler {n}"),
            ssh: Some("x".repeat(len)),
            combined_path: None,
            socket: None,
            host_id: None,
        };
        let size = |file: &HostsFileV1| serde_json::to_vec_pretty(file).expect("JSON").len() + 1;
        let mut n = 0;
        while size(&file) + 700 < MAX_FILE_BYTES {
            // Many at a time: the size is measured anew for each round.
            for _ in 0..((MAX_FILE_BYTES - size(&file)) / 700).max(1) {
                file.hosts.push(filler(n, 255));
                n += 1;
            }
        }
        while size(&file) + 60 < MAX_FILE_BYTES {
            file.hosts.push(filler(n, 1));
            n += 1;
        }
        let (bytes, _) = checked_bytes(&file).expect("still valid");
        let text = String::from_utf8(bytes).expect("UTF-8");
        for write in WRITES {
            let dir = TestDir::new();
            let store = store_with(&dir, &text);
            assert_eq!(
                write(&store),
                Err(StoreError::WouldBeInvalid(invalid(
                    "hosts.json is over 1 MiB"
                )))
            );
            assert_eq!(fs::read(dir.file()).expect("read"), text.as_bytes());
            // One that has grown past it meanwhile isn't read whole, and is a change.
            fs::write(dir.file(), " ".repeat(MAX_FILE_BYTES + 5)).expect("grown");
            assert_eq!(write(&store), Err(StoreError::ChangedOnDisk));
        }
    }

    #[test]
    fn of_several_entries_with_this_socket_the_order_says_nothing() {
        let entry = |name: &str, socket: &str, host_id: Option<&str>| HostEntryV1 {
            name: name.to_string(),
            ssh: None,
            combined_path: None,
            socket: Some(socket.to_string()),
            host_id: host_id.map(str::to_string),
        };
        let plain = entry("plain", SOCKET, None);
        let pinned = entry("pinned", SOCKET, Some(ID_B));
        let mine = entry("mine", "/other.sock", Some(ID_A));
        let listed = |name: &str| ThisMac::Listed {
            name: name.to_string(),
        };
        let conflict = ThisMac::OtherId {
            name: "pinned".to_string(),
            recorded: id(ID_B),
        };
        for (mut hosts, expected) in [
            (vec![plain.clone()], listed("plain")),
            (vec![plain.clone(), pinned.clone()], conflict),
            (vec![plain, pinned, mine], listed("mine")),
        ] {
            for _ in 0..2 {
                let found = this_mac_in(&hosts, SOCKET, &id(ID_A));
                assert_eq!(found.as_ref(), Some(&expected));
                hosts.reverse();
            }
        }
    }

    /// Which entries a removal takes out, by its socket and its ID, and with no ID.
    #[test]
    fn exact_entries() {
        let entries = |text: &str, host_id: Option<&str>| {
            let dir = TestDir::new();
            let text = format!(r#"{{"version": 1, "hosts": [{text}]}}"#);
            let store = store_with(&dir, &text);
            let id = host_id.map(id);
            let found = store.this_macs_entries(SOCKET, id.as_ref());
            assert_eq!(fs::read(dir.file()).expect("read"), text.as_bytes());
            if let Ok(entries) = &found {
                let all = parse_hosts(text.as_bytes()).expect("valid").hosts;
                store
                    .take_this_mac_out(SOCKET, id.as_ref(), &entries.names)
                    .expect("taken out");
                let bytes = fs::read(dir.file()).expect("read");
                let left = parse_hosts(&bytes).expect("valid").hosts;
                let kept = all.iter().filter(|h| !entries.names.contains(&h.name));
                assert!(
                    kept.eq(&left),
                    "the others stay as they are, in their order"
                );
                if entries.names.is_empty() {
                    assert_eq!(bytes, text.as_bytes());
                }
                assert!(temp_leftovers(&dir).is_empty());
                // The store goes on from what it wrote.
                let rest = store.this_macs_entries(SOCKET, id.as_ref()).expect("rest");
                assert!(rest.names.is_empty());
            }
            found
        };
        let list = |names: &[&str], unsure: &[&str]| {
            let owned = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
            Ok(Entries {
                names: owned(names),
                unsure: owned(unsure),
            })
        };
        let mine = format!(r#"{{"name": "mine", "socket": "{SOCKET}", "host_id": "{ID_A}"}}"#);
        let plain = format!(r#"{{"name": "plain", "socket": "{SOCKET}"}}"#);
        let ssh = format!(r#"{{"name": "ssh", "ssh": "me@studio", "host_id": "{ID_A}"}}"#);
        let others = format!(
            r#"{{"name": "new", "ssh": "mini"}}, {{"name": "other", "ssh": "mbp", "host_id": "{ID_B}"}},
               {{"name": "far", "socket": "/other.sock"}}"#
        );
        let all = |first: &str| format!("{first}, {others}");
        let new = &["new"][..];
        assert_eq!(entries(&all(&mine), Some(ID_A)), list(&["mine"], new));
        assert_eq!(entries(&all(&ssh), Some(ID_A)), list(&["ssh"], new));
        assert_eq!(
            entries(&format!("{others}, {plain}, {ssh}"), Some(ID_A)),
            list(&["plain", "ssh"], new)
        );
        assert_eq!(entries(&others, Some(ID_A)), list(&[], new));
        let conflict = StoreError::OtherId {
            name: "mine".to_string(),
            recorded: id(ID_A),
        };
        assert_eq!(
            entries(&format!("{mine}, {plain}"), Some(ID_B)),
            Err(conflict)
        );
        // Its data folder is gone.
        assert_eq!(
            entries(&format!("{mine}, {plain}"), None),
            list(&["mine", "plain"], &[])
        );
    }

    /// A daemon that stopped has no socket, and its entry may spell the folder in another way.
    #[test]
    fn an_entry_through_a_link_is_found_without_the_socket() {
        let dir = TestDir::new();
        let real = dir.0.join("real");
        fs::create_dir(&real).expect("folder");
        symlink(&real, dir.0.join("link")).expect("link");
        symlink(real.join("a.sock"), dir.0.join("mine.sock")).expect("link");
        let at = |folder: &str, name: &str| {
            let path = dir.0.join(folder).join(name);
            path.to_str().expect("UTF-8").to_owned()
        };
        let entries = |socket: String, id_of: Option<&str>| {
            let id_of = id_of.map_or(json!(null), |id| json!(id));
            let mine = json!({"name": "mine", "socket": socket, "host_id": id_of});
            let other = json!({"name": "other", "socket": at("link", "b.sock")});
            let text = json!({"version": 1, "hosts": [mine, other]}).to_string();
            let store = store_with(&dir, &text);
            store.this_macs_entries(&at("real", "a.sock"), Some(&id(ID_A)))
        };
        let mine = Entries {
            names: vec!["mine".to_string()],
            unsure: Vec::new(),
        };
        assert_eq!(entries(at("link", "a.sock"), None), Ok(mine.clone()));
        assert_eq!(entries(at("", "mine.sock"), None), Ok(mine));
        let conflict = StoreError::OtherId {
            name: "mine".to_string(),
            recorded: id(ID_B),
        };
        assert_eq!(entries(at("link", "a.sock"), Some(ID_B)), Err(conflict));
    }

    /// Whatever connects right after the write: no other entry gets this Mac's ID.
    #[test]
    fn the_id_of_a_mac_that_was_taken_out_is_reserved() {
        let recorded = format!(
            r#"{{"version":1,"hosts":[{{"name":"mine","socket":"{SOCKET}","host_id":"{ID_A}"}},{{"name":"ssh","ssh":"me@studio"}}]}}"#
        );
        for (text, listed, host_id) in [
            (&*recorded, &["mine"][..], Some(ID_A)),
            // By the entry alone, or by the daemon alone.
            (&*recorded, &["mine"], None),
            (
                r#"{"version":1,"hosts":[{"name":"ssh","ssh":"me@studio"}]}"#,
                &[],
                Some(ID_A),
            ),
        ] {
            let dir = TestDir::new();
            let store = store_with(&dir, text);
            let listed: Vec<_> = listed.iter().map(|n| n.to_string()).collect();
            let host_id = host_id.map(id);
            let wrong = ["ssh".to_string()];
            let refused = store.take_this_mac_out(SOCKET, host_id.as_ref(), &wrong);
            assert_eq!(refused, Err(StoreError::OtherEntries));
            (store.take_this_mac_out(SOCKET, host_id.as_ref(), &listed)).expect("taken out");
            let bytes = fs::read(dir.file()).expect("read");
            let contact = |of: &str| store.record_first_contact("ssh", &id(of));
            assert_eq!(contact(ID_A), Err(StoreError::TakenOut));
            assert_eq!(fs::read(dir.file()).expect("read"), bytes);

            add(&store).expect("added");
            let other = "Studio".to_string();
            assert_eq!(contact(ID_A), Err(StoreError::DuplicateHostId { other }));
            assert_eq!(contact(ID_B), Ok(()));
        }
    }

    #[test]
    fn this_mac_is_taken_out_only_as_it_was_listed() {
        let dir = TestDir::new();
        let store = store_with(&dir, TWO_HOSTS);
        add(&store).expect("added");
        let bytes = fs::read(dir.file()).expect("read");
        let take = |listed: &[&str]| {
            let listed: Vec<_> = listed.iter().map(|n| n.to_string()).collect();
            store.take_this_mac_out(SOCKET, Some(&id(ID_A)), &listed)
        };
        for listed in [&[][..], &["mini"], &["Studio", "mini"]] {
            assert_eq!(take(listed), Err(StoreError::OtherEntries), "{listed:?}");
        }
        assert_eq!(fs::read(dir.file()).expect("read"), bytes);
        fs::write(dir.file(), "changed").expect("changed meanwhile");
        assert_eq!(take(&["Studio"]), Err(StoreError::ChangedOnDisk));
        assert_eq!(fs::read(dir.file()).expect("read"), b"changed");

        // Without a file there is nothing to take out, and none is made.
        let dir = TestDir::new();
        let (store, _) = HostsStore::load(dir.file());
        assert_eq!(store.take_this_mac_out(SOCKET, None, &[]), Ok(()));
        assert!(!dir.file().exists());
        fs::write(dir.file(), "{").expect("write");
        let (store, _) = HostsStore::load(dir.file());
        let found = store.this_macs_entries(SOCKET, None);
        assert_eq!(found, Err(StoreError::Invalid));
    }

    #[test]
    fn store_error_texts() {
        assert_eq!(
            StoreError::Invalid.to_string(),
            "hosts.json is invalid, so Combine will not write it"
        );
        assert_eq!(
            StoreError::ChangedOnDisk.to_string(),
            "hosts.json changed on disk since Combine started; restart Combine to load it"
        );
        assert_eq!(
            StoreError::NoSuchEntry.to_string(),
            "hosts.json no longer has this host"
        );
        assert_eq!(
            StoreError::AlreadyRecorded(id(ID_A)).to_string(),
            format!("hosts.json already records host ID {ID_A}")
        );
        assert_eq!(
            StoreError::DuplicateHostId {
                other: "mini".to_string()
            }
            .to_string(),
            "host \"mini\" in hosts.json already has this host ID"
        );
        let io = StoreError::Io("disk full".to_string());
        assert_eq!(io.to_string(), "could not write hosts.json");
        assert_eq!(io.detail(), Some("disk full".to_string()));
        assert_eq!(StoreError::Invalid.detail(), None);
    }
}
