//! The plugin store as the daemon accepts it: `<config>/plugins/<plugin hash>/`. The daemon
//! (`combined`'s `adapters/fs/host_trust.rs`) runs an install only from a store folder that
//! passes these rules, so `combine plugin install` uses the same rules before it reuses a
//! folder or reports a plugin as already installed. `plugin_parity.rs` holds the two to the
//! same verdict and reason.
//!
//! - `<config>/plugins` is a real folder, not a symlink.
//! - `plugins/<hash>` is a real folder, holding only regular files and folders: no symlink,
//!   special file or dot name, every path one the installer would write, within the plugin
//!   caps.
//! - Each file is opened once (`O_NOFOLLOW`, `O_NONBLOCK`, a type check on the opened file)
//!   and read with a bound, and the files hash to the install's plugin hash.
//! - Its plugin.json passes the four phases of checks and names the install's plugin and
//!   release, and each loader is UTF-8 text.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::kinds::{check_kinds, Kind};
use crate::plugin_manifest::{
    check_file_budgets, check_loader_files, check_plugin, parse_plugin_manifest, plugin_hash,
    valid_plugin_path, PluginManifest, PAGE_FILE_MAX_BYTES, PLUGIN_DEPTH_MAX, PLUGIN_FILES_MAX,
    PLUGIN_READ_MAX_BYTES,
};
use crate::trust_file::PluginInstall;

/// The store folder's name inside the folder holding trust.json.
pub const PLUGINS_DIR: &str = "plugins";

const MANIFEST_FILE: &str = "plugin.json";

/// Why a store folder can't be used, as the daemon words it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreRefusal {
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

impl StoreRefusal {
    /// The daemon's reason for an unavailable plugin, word for word.
    pub fn reason(&self, install: &PluginInstall) -> String {
        match self {
            StoreRefusal::Store => {
                "its plugin store folder is a symlink or isn't a folder".to_string()
            }
            StoreRefusal::Missing => "its installed files are missing; reinstall it".to_string(),
            StoreRefusal::Foreign => {
                "its store folder holds a file the installer didn't write".to_string()
            }
            StoreRefusal::Mismatch => {
                "its installed files no longer match the approved plugin hash; reinstall it"
                    .to_string()
            }
            StoreRefusal::Manifest { kind, detail } => {
                format!("its plugin.json can't be used ({kind}): {detail}")
            }
            StoreRefusal::Names { name, release } => format!(
                "its plugin.json names {name} {release}, not the installed {} {}",
                install.name, install.release
            ),
            StoreRefusal::Io(kind) => format!("its files can't be read ({kind:?})"),
        }
    }
}

/// An install's store folder as read: its files by path, in byte order, its manifest and its
/// parsed kinds by name.
pub struct Stored {
    pub files: Vec<(String, Vec<u8>)>,
    pub manifest: PluginManifest,
    pub kinds: BTreeMap<String, Kind>,
}

fn not_found_is_missing(error: &io::Error) -> StoreRefusal {
    match error.kind() {
        io::ErrorKind::NotFound => StoreRefusal::Missing,
        kind => StoreRefusal::Io(kind),
    }
}

/// Whether `store` (`<config>/plugins`) is a real folder.
pub fn check_root(store: &Path) -> Result<(), StoreRefusal> {
    let meta = fs::symlink_metadata(store).map_err(|e| not_found_is_missing(&e))?;
    if meta.is_dir() {
        Ok(())
    } else {
        Err(StoreRefusal::Store)
    }
}

/// The store folder of `install` under `trust_dir`, when the daemon would run it.
pub fn load(trust_dir: &Path, install: &PluginInstall) -> Result<Stored, StoreRefusal> {
    let store = trust_dir.join(PLUGINS_DIR);
    check_root(&store)?;
    load_folder(&store.join(&install.hash), install)
}

/// The files of a store folder by relative path. A symlink, a dot name, a special file or a
/// path the installer wouldn't write is [`StoreRefusal::Foreign`].
fn walk(root: &Path) -> Result<Vec<String>, StoreRefusal> {
    fn visit(
        folder: &Path,
        prefix: &str,
        depth: usize,
        out: &mut Vec<String>,
    ) -> Result<(), StoreRefusal> {
        let entries = fs::read_dir(folder).map_err(|e| not_found_is_missing(&e))?;
        for entry in entries {
            let entry = entry.map_err(|e| StoreRefusal::Io(e.kind()))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| StoreRefusal::Foreign)?;
            if name.starts_with('.') {
                return Err(StoreRefusal::Foreign);
            }
            let relative = format!("{prefix}{name}");
            let meta = fs::symlink_metadata(entry.path()).map_err(|e| not_found_is_missing(&e))?;
            if meta.is_dir() {
                if depth >= PLUGIN_DEPTH_MAX {
                    return Err(StoreRefusal::Foreign);
                }
                visit(&entry.path(), &format!("{relative}/"), depth + 1, out)?;
            } else if meta.is_file() {
                if !valid_plugin_path(&relative) || out.len() >= PLUGIN_FILES_MAX {
                    return Err(StoreRefusal::Foreign);
                }
                out.push(relative);
            } else {
                return Err(StoreRefusal::Foreign);
            }
        }
        Ok(())
    }
    let meta = fs::symlink_metadata(root).map_err(|e| not_found_is_missing(&e))?;
    if !meta.is_dir() {
        return Err(StoreRefusal::Foreign);
    }
    let mut out = Vec::new();
    visit(root, "", 1, &mut out)?;
    out.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(out)
}

/// Reads `folder` as the files of `install`, each file once, and checks them as the daemon
/// does. The caller has checked the store root.
pub fn load_folder(folder: &Path, install: &PluginInstall) -> Result<Stored, StoreRefusal> {
    let listed = walk(folder)?;
    let mut files: Vec<(String, Vec<u8>)> = Vec::with_capacity(listed.len());
    let mut total = 0usize;
    for path in listed {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(folder.join(&path))
            .map_err(|error| match error.raw_os_error() {
                Some(libc::ELOOP) => StoreRefusal::Foreign,
                _ => not_found_is_missing(&error),
            })?;
        let meta = file.metadata().map_err(|e| StoreRefusal::Io(e.kind()))?;
        if !meta.is_file() {
            return Err(StoreRefusal::Foreign);
        }
        let mut bytes = Vec::new();
        // plugin.json, which says which files are a page's, isn't read yet.
        file.take(PAGE_FILE_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| StoreRefusal::Io(e.kind()))?;
        total += bytes.len();
        if bytes.len() > PAGE_FILE_MAX_BYTES || total > PLUGIN_READ_MAX_BYTES {
            return Err(StoreRefusal::Foreign);
        }
        files.push((path, bytes));
    }

    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    if plugin_hash(&refs) != install.hash {
        return Err(StoreRefusal::Mismatch);
    }
    let manifest_bytes = refs
        .iter()
        .find(|(path, _)| *path == MANIFEST_FILE)
        .map(|(_, bytes)| *bytes)
        .ok_or(StoreRefusal::Missing)?;
    let manifest_error = |error: crate::plugin_manifest::ManifestError| StoreRefusal::Manifest {
        kind: error.kind.as_str(),
        detail: error.detail,
    };
    let manifest = parse_plugin_manifest(manifest_bytes).map_err(manifest_error)?;
    let sizes = refs.iter().map(|(path, bytes)| (*path, bytes.len()));
    check_file_budgets(&manifest, sizes).map_err(|_| StoreRefusal::Foreign)?;
    check_plugin(&manifest).map_err(manifest_error)?;
    check_loader_files(&manifest, &refs).map_err(manifest_error)?;
    let kinds = check_kinds(&manifest, &refs).map_err(manifest_error)?;
    if manifest.name != install.name || manifest.release != install.release {
        return Err(StoreRefusal::Names {
            name: manifest.name,
            release: manifest.release.to_string(),
        });
    }
    for panel in manifest.panels.values() {
        if let Some((_, bytes)) = refs.iter().find(|(path, _)| *path == panel.loader) {
            std::str::from_utf8(bytes).map_err(|_| StoreRefusal::Foreign)?;
        }
    }
    Ok(Stored {
        files,
        manifest,
        kinds,
    })
}
