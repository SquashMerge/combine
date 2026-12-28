//! What web pages save, at `<space>/.workspace/panels/<id>/saved.json`.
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
use crate::ports::{PageDataError, PageDataStore, PAGE_DATA_FILE};

/// The text a page's folder had when Combine last looked: the folder, and the text's hash, or
/// `None` without one.
type Known = (String, Option<ContentHash>);

/// The saved texts on the real file system. One call at a time, so a save never meets the remove
/// of its panel.
#[derive(Debug, Default)]
pub struct FsPageData {
    known: Mutex<BTreeMap<(SpaceId, String), Known>>,
}

fn failed(error: &io::Error) -> PageDataError {
    PageDataError::Io(error.kind().to_string())
}

/// The saved text in `folder`, never through a link.
fn read(folder: &Path) -> Result<Option<Vec<u8>>, PageDataError> {
    match read_bounded(&folder.join(PAGE_DATA_FILE), PAGE_STORE_MAX) {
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

impl PageDataStore for FsPageData {
    fn load(
        &self,
        space: &SpaceId,
        panel: &str,
        folder: &str,
    ) -> Result<Option<Vec<u8>>, PageDataError> {
        let mut known = self.known();
        let at = same_folder(space, panel, folder)?;
        // Held open over the read, so its inode number can't go to another folder meanwhile.
        let _open = open_folder(&at).map_err(|error| failed(&error))?;
        let found = read(&at)?;
        same_folder(space, panel, folder)?;
        if found.as_deref().is_some_and(|bytes| !is_json(bytes)) {
            return Err(PageDataError::Broken);
        }
        let hash = found.as_deref().map(content_hash);
        known.insert((space.clone(), panel.to_owned()), (folder.to_owned(), hash));
        Ok(found)
    }

    fn save(
        &self,
        space: &SpaceId,
        panel: &str,
        folder: &str,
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
        let at = same_folder(space, panel, folder)?;
        let _open = open_folder(&at).map_err(|error| failed(&error))?;
        let target = at.join(PAGE_DATA_FILE);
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
        same_folder(space, panel, folder)?;
        staged.commit().map_err(|error| failed(&error))?;
        let hash = Some(content_hash(json));
        known.insert((space.clone(), panel.to_owned()), (folder.to_owned(), hash));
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
        if known.get(&at).is_some_and(|(of, _)| *of == folder) {
            return;
        }
        if let Ok(found) = read(&path) {
            known.insert(at, (folder, found.as_deref().map(content_hash)));
        }
    }

    fn remove(&self, space: &SpaceId, panel: &str) {
        let Some((folder, Some(hash))) = self.known().remove(&(space.clone(), panel.to_owned()))
        else {
            return;
        };
        let Ok(at) = same_folder(space, panel, &folder) else {
            return;
        };
        if !matches!(read(&at), Ok(Some(bytes)) if content_hash(&bytes) == hash) {
            return;
        }
        if same_folder(space, panel, &folder).is_err() {
            return;
        }
        if let Err(error) = fs::remove_file(at.join(PAGE_DATA_FILE)) {
            eprintln!("combined: cannot remove what the page {panel} saved: {error}");
        }
    }
}
