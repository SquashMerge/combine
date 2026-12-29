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
    /// A plugin drew the page. Left out for every other one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plugin: bool,
}

/// What is known of a page's store.
#[derive(Clone)]
struct Kept {
    key: PageKey,
    generation: u32,
    plugin: bool,
}

impl Kept {
    fn store(&self) -> StoreId {
        StoreId::new(&self.key, self.generation)
    }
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
    pages: BTreeMap<PageRef, Kept>,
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
                        let kept = Kept {
                            key,
                            generation: entry.generation,
                            plugin: entry.plugin,
                        };
                        stores.pages.insert(page, kept);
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
                .map(|(page, kept)| Entry {
                    host: page.host.0.clone(),
                    space: page.space.clone(),
                    panel: page.panel.clone(),
                    key: kept.key.as_str().to_owned(),
                    generation: kept.generation,
                    plugin: kept.plugin,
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
    /// at the same panel is another page: the store before it is to be deleted. `plugin` says whether
    /// a plugin draws the page now.
    pub fn of(&mut self, page: &PageRef, key: &PageKey, plugin: bool) -> Result<StoreId, String> {
        if self.unreadable {
            return Err(self.refusal());
        }
        if let Some(kept) = self.pages.get_mut(page) {
            if kept.key == *key {
                let store = kept.store();
                if std::mem::replace(&mut kept.plugin, plugin) != plugin {
                    self.save();
                }
                return Ok(store);
            }
            self.forget_quietly(page);
        }
        // A page that comes back to an earlier key must not meet a store that is to be deleted.
        let generation = self.unused(key, 0);
        let kept = Kept {
            key: key.clone(),
            generation,
            plugin,
        };
        let store = kept.store();
        self.pages.insert(page.clone(), kept);
        self.save();
        Ok(store)
    }

    /// The store a page has, if it ever opened here.
    pub fn known(&self, page: &PageRef) -> Option<StoreId> {
        self.pages.get(page).map(Kept::store)
    }

    /// Whether the page that has a store here was a plugin's.
    pub fn is_plugins(&self, page: &PageRef) -> bool {
        self.pages.get(page).is_some_and(|kept| kept.plugin)
    }

    /// Gives a page a new store, since the one it has couldn't be emptied, which is then to be
    /// deleted. Only once that is on disk is it so: after an error the page has the store it had.
    pub fn renew(&mut self, page: &PageRef) -> Result<(), String> {
        if self.unreadable {
            return Err(self.refusal());
        }
        let Some(before) = self.pages.get(page).cloned() else {
            return Ok(());
        };
        let deleting = self.delete.len();
        self.discard(before.store());
        let generation = self.unused(&before.key, before.generation.saturating_add(1));
        let kept = Kept {
            generation,
            ..before.clone()
        };
        self.pages.insert(page.clone(), kept);
        self.write().inspect_err(|_| {
            self.delete.truncate(deleting);
            self.pages.insert(page.clone(), before);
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

    /// Drops a page that is gone; its store is to be deleted.
    pub fn forget_page(&mut self, page: &PageRef) {
        if self.pages.contains_key(page) {
            self.forget_quietly(page);
            self.save();
        }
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
            .filter(|(page, kept)| {
                page.host == *host && page.space == space && gone(page, &kept.key)
            })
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
        let first = stores.of(&p, &key, false).unwrap();
        let other = stores.of(&q, &PageKey::new(&q, "r"), false).unwrap();
        assert_ne!(first, other);

        let mut stores = Stores::load(&path);
        assert_eq!(stores.known(&p), Some(first));
        assert_eq!(stores.of(&p, &key, false).unwrap(), first);
        stores.renew(&p).unwrap();
        let second = stores.of(&p, &key, false).unwrap();
        assert_ne!(second, first);

        let mut stores = Stores::load(&path);
        assert_eq!(stores.of(&p, &key, false).unwrap(), second);
        assert_eq!(stores.to_delete(), [first]);
        // The folder came back: another key, another store, and the old one goes.
        let third = stores.of(&p, &PageKey::new(&p, "s"), false).unwrap();
        assert_eq!(stores.to_delete(), [first, second]);
        // Back at the first key, it meets none of the stores that still wait to be deleted.
        let fourth = stores.of(&p, &key, false).unwrap();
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
    fn a_plugins_page_is_marked_as_long_as_the_store_is_its_own() {
        let temp = ShortTempDir::new();
        let path = temp.path().join("stores.json");
        let (p, q) = (page("p"), page("q"));
        let key = |page, record| PageKey::new(page, record);
        let mut stores = Stores::load(&path);
        let ordinary = stores.of(&q, &key(&q, "r"), false).unwrap();
        // As every file was before there was a mark.
        assert!(!fs::read_to_string(&path).unwrap().contains("plugin"));
        let mut stores = Stores::load(&path);
        assert_eq!(stores.known(&q), Some(ordinary));
        stores.of(&p, &key(&p, "r"), true).unwrap();
        // Written again for something else, and for a new store of its own.
        let mut stores = Stores::load(&path);
        stores.renew(&q).unwrap();
        stores.renew(&p).unwrap();
        let mut stores = Stores::load(&path);
        assert!(stores.is_plugins(&p) && !stores.is_plugins(&q));
        // Another page takes the panel, with its own key or, however that came, the same.
        for (record, plugin) in [("s", false), ("t", true), ("t", false), ("t", true)] {
            stores.of(&p, &key(&p, record), plugin).unwrap();
            assert_eq!(Stores::load(&path).is_plugins(&p), plugin, "{record}");
        }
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
            assert!(stores.of(&p, &key, false).is_err());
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
        let first = stores.of(&p, &key, false).unwrap();
        // The file can't be written: something else has the name of its new text.
        let blocker = path.with_extension("json.new");
        fs::create_dir(&blocker).unwrap();
        assert!(stores.renew(&p).is_err());
        assert_eq!(stores.of(&p, &key, false), Ok(first));
        assert!(stores.to_delete().is_empty());
        assert_eq!(Stores::load(&path).known(&p), Some(first));
        fs::remove_dir(&blocker).unwrap();
        // Nor is it certain to stay there when its folder can't be synced.
        let mode = |mode| fs::set_permissions(temp.path(), fs::Permissions::from_mode(mode));
        mode(0o300).unwrap();
        let renewed = stores.renew(&p);
        mode(0o700).unwrap();
        assert!(renewed.is_err());
        assert_eq!(stores.of(&p, &key, false), Ok(first));
        assert_eq!(Stores::load(&path).known(&p), Some(first));
        stores.renew(&p).unwrap();
        let mut again = Stores::load(&path);
        assert_ne!(again.of(&p, &key, false), Ok(first));
        assert_eq!(again.to_delete(), [first]);
    }
}
