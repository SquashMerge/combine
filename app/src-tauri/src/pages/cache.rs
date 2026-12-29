//! The app's copy of pages' files, each kept under the hash of its bytes, so that pages and their
//! versions share what they have in common. It is a cache: losing any of it costs a fetch.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::address::sha256_hex;

/// The most bytes kept. Past it the files used longest ago go.
pub const CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;

pub struct FileCache {
    /// None keeps nothing.
    dir: Option<PathBuf>,
    max: u64,
    /// The bytes kept, or more: known once it was trimmed.
    kept: Cell<u64>,
}

/// Whether `hash` is one the daemon may name a file by. Anything else never becomes a path.
pub fn is_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl FileCache {
    pub fn new(dir: &Path) -> FileCache {
        FileCache::with_max(dir, CACHE_MAX_BYTES)
    }

    /// One that keeps nothing and touches no file.
    pub fn none() -> FileCache {
        FileCache {
            dir: None,
            max: 0,
            kept: Cell::new(0),
        }
    }

    pub fn with_max(dir: &Path, max: u64) -> FileCache {
        FileCache {
            dir: Some(dir.to_owned()),
            max,
            kept: Cell::new(0),
        }
    }

    /// The file with this hash. One whose bytes no longer have it is removed and counts as none.
    pub fn get(&self, hash: &str) -> Option<Vec<u8>> {
        if !is_hash(hash) {
            return None;
        }
        let path = self.dir.as_ref()?.join(hash);
        let bytes = fs::read(&path).ok()?;
        if sha256_hex(&bytes) != hash {
            let _ = fs::remove_file(&path);
            return None;
        }
        // The date says when it was last used; failing to set it only makes it go sooner.
        if let Ok(file) = File::options().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    /// Keeps a file whose bytes were checked against `hash`.
    pub fn put(&self, hash: &str, bytes: &[u8]) -> io::Result<()> {
        if !is_hash(hash) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        fs::create_dir_all(dir)?;
        let new = dir.join(format!("{hash}.new"));
        let written = File::create(&new)
            .and_then(|mut file| file.write_all(bytes))
            .and_then(|()| fs::rename(&new, dir.join(hash)));
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        // Also for a version that never gets whole.
        let added = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        self.kept.set(self.kept.get().saturating_add(added));
        if self.kept.get() > self.max {
            self.trim();
        }
        written
    }

    /// Removes the files used longest ago until the rest fits with room to spare, when they don't
    /// fit, and what a write left unfinished.
    pub fn trim(&self) {
        let Some(Ok(entries)) = self.dir.as_ref().map(fs::read_dir) else {
            return;
        };
        let mut kept = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.strip_suffix(".new").is_some_and(is_hash) {
                let _ = fs::remove_file(entry.path());
            } else if is_hash(name) {
                if let Ok(meta) = entry.metadata() {
                    let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    kept.push((used, meta.len(), entry.path()));
                }
            }
        }
        kept.sort();
        let mut total: u64 = kept.iter().map(|(_, size, _)| size).sum();
        // With room to spare, so that the next file doesn't have the folder read again.
        let goal = if total > self.max {
            self.max - self.max / 8
        } else {
            total
        };
        for (_, size, path) in kept {
            if total <= goal {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
        self.kept.set(total);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use combined::testing::ShortTempDir;

    use super::*;

    fn folder(cache: &FileCache) -> &Path {
        cache.dir.as_deref().expect("a folder")
    }

    fn age(cache: &FileCache, hash: &str, secs: u64) {
        let file = File::options()
            .write(true)
            .open(folder(cache).join(hash))
            .unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn a_file_is_kept_by_its_hash_and_a_damaged_one_is_none() {
        let temp = ShortTempDir::new();
        let cache = FileCache::new(&temp.path().join("files"));
        let hash = sha256_hex(b"one");
        assert_eq!(cache.get(&hash), None);
        cache.put(&hash, b"one").unwrap();
        assert_eq!(cache.get(&hash).as_deref(), Some(&b"one"[..]));
        fs::write(folder(&cache).join(&hash), b"two").unwrap();
        assert_eq!(cache.get(&hash), None);
        assert!(!folder(&cache).join(&hash).exists());
    }

    #[test]
    fn a_name_that_is_no_hash_never_becomes_a_path() {
        let temp = ShortTempDir::new();
        let cache = FileCache::new(&temp.path().join("files"));
        for name in ["../x", "", &"A".repeat(64), &format!("{}/", "a".repeat(63))] {
            assert!(cache.put(name, b"x").is_err(), "{name}");
            assert_eq!(cache.get(name), None);
        }
        assert!(!temp.path().join("x").exists());
    }

    #[test]
    fn the_files_used_longest_ago_go_first() {
        let temp = ShortTempDir::new();
        let dir = temp.path().join("files");
        let cache = FileCache::with_max(&dir, 100);
        let hashes: Vec<String> = ["aaaa", "bbbb", "cccc"]
            .iter()
            .map(|text| {
                let hash = sha256_hex(text.as_bytes());
                cache.put(&hash, text.as_bytes()).unwrap();
                hash
            })
            .collect();
        for (hash, secs) in hashes.iter().zip([300, 200, 100]) {
            age(&cache, hash, secs);
        }
        let cache = FileCache::with_max(&dir, 9);
        assert!(cache.get(&hashes[0]).is_some(), "used now");
        let unfinished = folder(&cache).join(format!("{}.new", hashes[0]));
        fs::write(&unfinished, b"x").unwrap();
        cache.trim();
        let left: Vec<bool> = hashes
            .iter()
            .map(|h| folder(&cache).join(h).exists())
            .collect();
        assert_eq!(left, [true, false, true]);
        assert!(!unfinished.exists());
    }

    #[test]
    fn it_stays_within_its_size_with_every_file() {
        let temp = ShortTempDir::new();
        let cache = FileCache::with_max(&temp.path().join("files"), 1_000);
        for n in 0..100_u32 {
            let bytes = n.to_string().repeat(50);
            cache
                .put(&sha256_hex(bytes.as_bytes()), bytes.as_bytes())
                .unwrap();
            let files = fs::read_dir(folder(&cache)).unwrap();
            let size: u64 = files.map(|f| f.unwrap().metadata().unwrap().len()).sum();
            assert!(size <= 1_000, "{size} bytes after {n}");
        }
    }
}
