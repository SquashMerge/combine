//! What web pages save, at `<space>/.workspace/panels/<id>/saved.json`. A plugin's page has a file
//! of its own there, `saved-<hash>.json`, so that another plugin's page at the same panel, or an
//! agent's, doesn't read it.
//!
//! The file is beside `page/`, not in it: it is never one of the page's files, so a save changes
//! neither the page's version nor its approval, and no path comes from the page. The folder is
//! checked as for the page's own files ([`super::page_files`]), and a save needs `panel.json` in
//! it, which a remove deletes first. The folder is looked at once more right before a file in it is
//! replaced or removed; one that is swapped after that look is best effort (SPEC.md, "Web pages").

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use combine_protocol::PAGE_STORE_MAX;
use serde::de::IgnoredAny;

use super::file_store::{content_hash, read_bounded, Bounded};
use super::page_files::{identity, open_folder, panel_folder};
use super::safe_write::stage;
use crate::core::PANEL_FILE;
use crate::model::{ContentHash, SpaceId};
use crate::ports::{is_page_data_file, DataPlace, PageDataError, PageDataStore};

/// The texts a panel's folder had when Combine last looked.
#[derive(Debug, Default)]
struct Known {
    folder: String,
    /// The hash of each, by its file's name.
    texts: BTreeMap<String, ContentHash>,
}

/// The saved texts on the real file system. One call at a time, so a save never meets the remove
/// of its panel.
#[derive(Debug, Default)]
pub struct FsPageData {
    known: Mutex<BTreeMap<(SpaceId, String), Known>>,
}

fn failed(error: &io::Error) -> PageDataError {
    PageDataError::Io(error.kind().to_string())
}

/// The saved text at `path`, never through a link.
fn read(path: &Path) -> Result<Option<Vec<u8>>, PageDataError> {
    match read_bounded(path, PAGE_STORE_MAX) {
        Ok(Bounded::Bytes(bytes)) => Ok(Some(bytes)),
        Ok(Bounded::TooLarge(_)) => Err(PageDataError::TooLarge),
        Ok(Bounded::NotRegular) => Err(PageDataError::NotRegular),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed(&error)),
    }
}

/// The panel's folder, when it is the one with the identity `folder`.
fn same_folder(space: &SpaceId, panel: &str, folder: &str) -> Result<PathBuf, PageDataError> {
    panel_folder(space, panel)
        .filter(|(_, meta)| identity(meta).as_deref() == Some(folder))
        .map(|(path, _)| path)
        .ok_or(PageDataError::Elsewhere)
}

fn is_json(bytes: &[u8]) -> bool {
    // Skipped text isn't checked to be UTF-8 when it is read from bytes.
    std::str::from_utf8(bytes).is_ok_and(|text| serde_json::from_str::<IgnoredAny>(text).is_ok())
}

fn is_regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

impl FsPageData {
    fn known(&self) -> MutexGuard<'_, BTreeMap<(SpaceId, String), Known>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Notes the text of the page at `place`; `None` for no file.
fn learn(
    known: &mut BTreeMap<(SpaceId, String), Known>,
    (space, panel): (&SpaceId, &str),
    place: &DataPlace,
    hash: Option<ContentHash>,
) {
    let of = known.entry((space.clone(), panel.to_owned())).or_default();
    if of.folder != place.folder {
        *of = Known {
            folder: place.folder.clone(),
            texts: BTreeMap::new(),
        };
    }
    match hash {
        Some(hash) => of.texts.insert(place.file.clone(), hash),
        None => of.texts.remove(&place.file),
    };
}

impl PageDataStore for FsPageData {
    fn load(
        &self,
        space: &SpaceId,
        panel: &str,
        place: &DataPlace,
    ) -> Result<Option<Vec<u8>>, PageDataError> {
        let mut known = self.known();
        let at = same_folder(space, panel, &place.folder)?;
        // Held open over the read, so its inode number can't go to another folder meanwhile.
        let _open = open_folder(&at).map_err(|error| failed(&error))?;
        let found = read(&at.join(&place.file))?;
        same_folder(space, panel, &place.folder)?;
        if found.as_deref().is_some_and(|bytes| !is_json(bytes)) {
            return Err(PageDataError::Broken);
        }
        let hash = found.as_deref().map(content_hash);
        learn(&mut known, (space, panel), place, hash);
        Ok(found)
    }

    fn save(
        &self,
        space: &SpaceId,
        panel: &str,
        place: &DataPlace,
        json: &[u8],
        may: &dyn Fn() -> bool,
    ) -> Result<(), PageDataError> {
        if json.len() > PAGE_STORE_MAX {
            return Err(PageDataError::TooLarge);
        }
        if !is_json(json) {
            return Err(PageDataError::NotJson);
        }
        let mut known = self.known();
        let at = same_folder(space, panel, &place.folder)?;
        let _open = open_folder(&at).map_err(|error| failed(&error))?;
        let target = at.join(&place.file);
        match fs::symlink_metadata(&target) {
            Ok(meta) if !meta.is_file() => return Err(PageDataError::NotRegular),
            _ => {}
        }
        let staged = stage(&target, json, 0o600).map_err(|error| failed(&error))?;
        if !is_regular(&at.join(PANEL_FILE)) {
            return Err(PageDataError::Elsewhere);
        }
        if !may() {
            return Err(PageDataError::NotAllowed);
        }
        same_folder(space, panel, &place.folder)?;
        staged.commit().map_err(|error| failed(&error))?;
        learn(&mut known, (space, panel), place, Some(content_hash(json)));
        Ok(())
    }

    fn note(&self, space: &SpaceId, panel: &str) {
        let mut known = self.known();
        let at = (space.clone(), panel.to_owned());
        let Some((path, folder)) = panel_folder(space, panel)
            .and_then(|(path, meta)| identity(&meta).map(|folder| (path, folder)))
        else {
            return;
        };
        if known.get(&at).is_some_and(|known| known.folder == folder) {
            return;
        }
        let entries = fs::read_dir(&path).into_iter().flatten().flatten();
        let names = entries.filter_map(|entry| entry.file_name().into_string().ok());
        let texts = names
            .filter(|name| is_page_data_file(name))
            .filter_map(|name| {
                let found = read(&path.join(&name)).ok().flatten()?;
                Some((name, content_hash(&found)))
            })
            .collect();
        known.insert(at, Known { folder, texts });
    }

    fn remove(&self, space: &SpaceId, panel: &str) {
        let known = self.known().remove(&(space.clone(), panel.to_owned()));
        let Some(Known { folder, texts }) = known else {
            return;
        };
        for (name, hash) in texts {
            let Ok(at) = same_folder(space, panel, &folder) else {
                return;
            };
            let file = at.join(name);
            if !matches!(read(&file), Ok(Some(bytes)) if content_hash(&bytes) == hash) {
                continue;
            }
            if same_folder(space, panel, &folder).is_err() {
                return;
            }
            if let Err(error) = fs::remove_file(&file) {
                eprintln!("combined: cannot remove what the page {panel} saved: {error}");
            }
        }
    }
}
