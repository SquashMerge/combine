//! Which data store each page has, and the stores that are to be deleted: `stores.json` in the
//! app's data folder. A page's store outlives its views, the app and the connection to its host.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use combine_protocol::HostId;
use serde::{Deserialize, Serialize};

use super::address::{PageKey, PageRef, StoreId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    host: String,
    space: String,
    panel: String,
    key: String,
    generation: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    pages: Vec<Entry>,
    /// Stores nothing uses any more, until each is deleted.
    delete: Vec<String>,
}

pub struct Stores {
    path: PathBuf,
    pages: BTreeMap<PageRef, (PageKey, u32)>,
    delete: Vec<StoreId>,
    /// The file is from a later Combine or unreadable. It stays as it is, and no page has a store:
    /// the one it would get may be one that was cleared.
    unreadable: bool,
}

impl Stores {
    pub fn load(path: &Path) -> Stores {
        let mut stores = Stores {
            path: path.to_owned(),
            pages: BTreeMap::new(),
            delete: Vec::new(),
            unreadable: false,
        };
        let text = match fs::read(path) {
            Ok(text) => text,
            Err(error) => {
                stores.unreadable = error.kind() != io::ErrorKind::NotFound;
                return stores;
            }
        };
        match serde_json::from_slice::<File>(&text) {
            Ok(file) if file.version == 1 => {
                for entry in file.pages {
                    let page = PageRef {
                        host: HostId(entry.host),
                        space: entry.space,
                        panel: entry.panel,
                    };
                    if let Some(key) = PageKey::from_text(&entry.key) {
                        stores.pages.insert(page, (key, entry.generation));
                    }
                }
                stores.delete = file
                    .delete
                    .iter()
                    .filter_map(|id| StoreId::parse(id))
                    .collect();
            }
            _ => {
                eprintln!("{} can't be read; it is left alone", path.display());
                stores.unreadable = true;
            }
        }
        stores
    }

    fn refusal(&self) -> String {
        let path = self.path.display();
        format!("{path} can't be read, so it isn't known which data is the page's")
    }

    /// Writes the file. After an error the one before is still there.
    fn write(&self) -> Result<(), String> {
        if self.unreadable {
            return Err(self.refusal());
        }
        let file = File {
            version: 1,
            pages: self
                .pages
                .iter()
                .map(|(page, (key, generation))| Entry {
                    host: page.host.0.clone(),
                    space: page.space.clone(),
                    panel: page.panel.clone(),
                    key: key.as_str().to_owned(),
                    generation: *generation,
                })
                .collect(),
            delete: self.delete.iter().map(StoreId::to_string).collect(),
        };
        let new = self.path.with_extension("json.new");
        let written = serde_json::to_vec_pretty(&file)
            .map_err(io::Error::from)
            .and_then(|text| {
                if let Some(folder) = self.path.parent() {
                    fs::create_dir_all(folder)?;
                }
                let folder = self.path.parent().map(fs::File::open).transpose()?;
                let mut file = fs::File::create(&new)?;
                file.write_all(&text)?;
                // Without both a power cut could bring back a store that was cleared.
                file.sync_all()?;
                fs::rename(&new, &self.path)?;
                folder.map_or(Ok(()), |folder| folder.sync_all())
            });
        written.map_err(|error| format!("could not write {}: {error}", self.path.display()))
    }

    /// Writes the file where a failure loses nothing: the next start finds the same out again.
    fn save(&self) {
        if let Err(error) = self.write() {
            eprintln!("{error}");
        }
    }

    /// The store of a page that is about to open, or why it can have none. A page with another key
    /// at the same panel is another page: the store before it is to be deleted.
    pub fn of(&mut self, page: &PageRef, key: &PageKey) -> Result<StoreId, String> {
        if self.unreadable {
            return Err(self.refusal());
        }
        if let Some((known, generation)) = self.pages.get(page) {
            if known == key {
                return Ok(StoreId::new(key, *generation));
            }
            self.forget_quietly(page);
        }
        // A page that comes back to an earlier key must not meet a store that is to be deleted.
        let generation = self.unused(key, 0);
        self.pages.insert(page.clone(), (key.clone(), generation));
        self.save();
        Ok(StoreId::new(key, generation))
    }

    /// The store a page has, if it ever opened here.
    pub fn known(&self, page: &PageRef) -> Option<StoreId> {
        let (key, generation) = self.pages.get(page)?;
        Some(StoreId::new(key, *generation))
    }

    /// Gives a page a new store, since the one it has couldn't be emptied, which is then to be
    /// deleted. Only once that is on disk is it so: after an error the page has the store it had.
    pub fn renew(&mut self, page: &PageRef) -> Result<(), String> {
        if self.unreadable {
            return Err(self.refusal());
        }
        let Some((key, before)) = self.pages.get(page).cloned() else {
            return Ok(());
        };
        let deleting = self.delete.len();
        self.discard(StoreId::new(&key, before));
        let generation = self.unused(&key, before.saturating_add(1));
        self.pages.insert(page.clone(), (key.clone(), generation));
        self.write().inspect_err(|_| {
            self.delete.truncate(deleting);
            self.pages.insert(page.clone(), (key, before));
            // The new text may be in place already, only not for sure.
            self.save();
        })
    }

    /// The first generation from `from` on whose store doesn't wait to be deleted.
    fn unused(&self, key: &PageKey, from: u32) -> u32 {
        (from..=u32::MAX)
            .find(|generation| !self.delete.contains(&StoreId::new(key, *generation)))
            .unwrap_or(from)
    }

    fn discard(&mut self, store: StoreId) {
        if !self.delete.contains(&store) {
            self.delete.push(store);
        }
    }

    fn forget_quietly(&mut self, page: &PageRef) {
        if let Some(store) = self.known(page) {
            self.discard(store);
        }
        self.pages.remove(page);
    }

    /// Drops the pages of a space for which `gone` says so; their stores are to be deleted.
    pub fn forget(
        &mut self,
        host: &HostId,
        space: &str,
        gone: impl Fn(&PageRef, &PageKey) -> bool,
    ) {
        let pages: Vec<PageRef> = self
            .pages
            .iter()
            .filter(|(page, (key, _))| page.host == *host && page.space == space && gone(page, key))
            .map(|(page, _)| page.clone())
            .collect();
        for page in &pages {
            self.forget_quietly(page);
        }
        if !pages.is_empty() {
            self.save();
        }
    }

    pub fn to_delete(&self) -> &[StoreId] {
        &self.delete
    }

    pub fn deleted(&mut self, store: StoreId) {
        self.delete.retain(|other| *other != store);
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use combined::testing::ShortTempDir;

    use super::*;

    fn page(panel: &str) -> PageRef {
        PageRef {
            host: HostId("h".to_owned()),
            space: "/s".to_owned(),
            panel: panel.to_owned(),
        }
    }

    #[test]
    fn a_pages_store_is_kept_renewed_and_forgotten() {
        let temp = ShortTempDir::new();
        let path = temp.path().join("pages/stores.json");
        let (p, q) = (page("p"), page("q"));
        let key = PageKey::new(&p, "r");
        let mut stores = Stores::load(&path);
        assert_eq!(stores.known(&p), None);
        let first = stores.of(&p, &key).unwrap();
        let other = stores.of(&q, &PageKey::new(&q, "r")).unwrap();
        assert_ne!(first, other);

        let mut stores = Stores::load(&path);
        assert_eq!(stores.known(&p), Some(first));
        assert_eq!(stores.of(&p, &key).unwrap(), first);
        stores.renew(&p).unwrap();
        let second = stores.of(&p, &key).unwrap();
        assert_ne!(second, first);

        let mut stores = Stores::load(&path);
        assert_eq!(stores.of(&p, &key).unwrap(), second);
        assert_eq!(stores.to_delete(), [first]);
        // The folder came back: another key, another store, and the old one goes.
        let third = stores.of(&p, &PageKey::new(&p, "s")).unwrap();
        assert_eq!(stores.to_delete(), [first, second]);
        // Back at the first key, it meets none of the stores that still wait to be deleted.
        let fourth = stores.of(&p, &key).unwrap();
        assert!(![first, second, third].contains(&fourth));

        stores.forget(&p.host, "/other", |_, _| true);
        assert_eq!(stores.known(&p), Some(fourth));
        stores.forget(&p.host, "/s", |page, _| page.panel == "p");
        assert_eq!((stores.known(&p), stores.known(&q)), (None, Some(other)));
        for store in [first, second, third, fourth] {
            assert!(stores.to_delete().contains(&store));
            stores.deleted(store);
        }
        assert!(Stores::load(&path).to_delete().is_empty());
    }

    #[test]
    fn a_file_it_cannot_read_is_left_alone() {
        let temp = ShortTempDir::new();
        let path = temp.path().join("stores.json");
        for text in ["{", r#"{"version":2,"pages":[],"delete":[]}"#] {
            fs::write(&path, text).unwrap();
            let mut stores = Stores::load(&path);
            // It may say that the page's first store was cleared, so no page gets one.
            let p = page("p");
            let key = PageKey::new(&p, "r");
            assert!(stores.of(&p, &key).is_err());
            assert!(stores.renew(&p).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn a_store_is_renewed_on_disk_or_not_at_all() {
        let temp = ShortTempDir::new();
        let path = temp.path().join("stores.json");
        let p = page("p");
        let key = PageKey::new(&p, "r");
        let mut stores = Stores::load(&path);
        let first = stores.of(&p, &key).unwrap();
        // The file can't be written: something else has the name of its new text.
        let blocker = path.with_extension("json.new");
        fs::create_dir(&blocker).unwrap();
        assert!(stores.renew(&p).is_err());
        assert_eq!(stores.of(&p, &key), Ok(first));
        assert!(stores.to_delete().is_empty());
        assert_eq!(Stores::load(&path).known(&p), Some(first));
        fs::remove_dir(&blocker).unwrap();
        // Nor is it certain to stay there when its folder can't be synced.
        let mode = |mode| fs::set_permissions(temp.path(), fs::Permissions::from_mode(mode));
        mode(0o300).unwrap();
        let renewed = stores.renew(&p);
        mode(0o700).unwrap();
        assert!(renewed.is_err());
        assert_eq!(stores.of(&p, &key), Ok(first));
        assert_eq!(Stores::load(&path).known(&p), Some(first));
        stores.renew(&p).unwrap();
        let mut again = Stores::load(&path);
        assert_ne!(again.of(&p, &key), Ok(first));
        assert_eq!(again.to_delete(), [first]);
    }
}
