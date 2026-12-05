//! Combine's own settings file: load, and safe writes that never replace an invalid or changed
//! file. A copy of the pattern in `state::store`, which is a peer layer.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use super::settings::{parse_settings, AppSettings};

pub const FILE_NAME: &str = "settings.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_TEMP_ATTEMPTS: u64 = 16;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// The file on disk failed to load, so a write needs `overwrite_invalid`.
    Invalid,
    /// The file is not what Combine last read or wrote.
    ChangedOnDisk,
    /// The new contents, `bytes` long, are over the size limit the loader accepts.
    TooLarge {
        bytes: u64,
    },
    Io(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Invalid => f.write_str(
                "the settings file is invalid, so Combine did not change it; reset it to replace it",
            ),
            StoreError::ChangedOnDisk => f.write_str(
                "the settings file changed on disk, so Combine did not overwrite it",
            ),
            StoreError::TooLarge { bytes } => write!(
                f,
                "the settings would be {bytes} bytes, over the {MAX_FILE_BYTES}-byte limit, so \
                 Combine did not save them"
            ),
            StoreError::Io(e) => write!(f, "could not write the settings file: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// What a load found: the settings (the version alone when the file is missing or invalid), the
/// text to show when the file could not be used, and `base`, the token of the snapshot this load
/// made the baseline. A save names the base its settings were built on.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsView {
    pub settings: AppSettings,
    pub error: Option<String>,
    pub base: u64,
}

/// Identity and change metadata of an oversized file, taken before its bounded read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

/// One bounded read of the file. A file within the limit is compared by its whole contents. An
/// oversized one is read only to one byte past the limit, so a change past that prefix is seen
/// by its `stamp` instead: a write changes its length or its change time, and a replacement its
/// inode. `stamp` is `None` for a file within the limit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    bytes: Vec<u8>,
    stamp: Option<Stamp>,
}

impl Snapshot {
    fn oversized(&self) -> bool {
        self.bytes.len() as u64 > MAX_FILE_BYTES
    }
}

/// The file as Combine last saw it. `file` is `None` when there was no file. `base` names this
/// snapshot: it is new whenever the baseline changes, higher than every base handed out before,
/// and never 0. So bases follow the order the store reads and writes the file, whatever order the
/// requests were sent in, and the web applies the reply that names the highest one.
struct Baseline {
    file: Option<Snapshot>,
    valid: bool,
    base: u64,
}

pub struct SettingsStore {
    path: PathBuf,
    baseline: Mutex<Option<Baseline>>,
    /// The last base handed out; changed only while `baseline` is locked.
    last_base: AtomicU64,
}

/// Reads at most one byte past the limit, so an oversized file is seen without reading it whole.
/// The open file's metadata is taken before the read, so a write during the read changes what
/// the next read sees. `None` means there is no file.
fn read_bounded(path: &Path) -> io::Result<Option<Snapshot>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    let stamp = Stamp {
        dev: meta.dev(),
        ino: meta.ino(),
        len: meta.len(),
        mtime: (meta.mtime(), meta.mtime_nsec()),
        ctime: (meta.ctime(), meta.ctime_nsec()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    let mut snapshot = Snapshot { bytes, stamp: None };
    if snapshot.oversized() {
        snapshot.stamp = Some(stamp);
    }
    Ok(Some(snapshot))
}

/// Judges what a read found: the settings, and why the file is not usable.
fn judge(read: io::Result<Option<Snapshot>>) -> (Option<Snapshot>, SettingsView) {
    let invalid = |file: Option<Snapshot>, error: String| {
        let view = SettingsView {
            settings: AppSettings::empty(),
            error: Some(error),
            base: 0,
        };
        (file, view)
    };
    match read {
        Err(e) => invalid(None, format!("the settings file could not be read: {e}")),
        Ok(None) => {
            let view = SettingsView {
                settings: AppSettings::empty(),
                error: None,
                base: 0,
            };
            (None, view)
        }
        Ok(Some(file)) if file.oversized() => {
            invalid(Some(file), "the settings file is too large".to_string())
        }
        Ok(Some(file)) => match parse_settings(&file.bytes) {
            Ok(settings) => {
                let view = SettingsView {
                    settings,
                    error: None,
                    base: 0,
                };
                (Some(file), view)
            }
            Err(e) => invalid(Some(file), format!("the settings file is invalid: {e}")),
        },
    }
}

/// The bytes a write stores: pretty-printed JSON and a trailing newline. Refuses contents the
/// loader would reject as too large, so a successful write always loads again.
fn encode(settings: &AppSettings) -> Result<Vec<u8>, StoreError> {
    let mut bytes =
        serde_json::to_vec_pretty(settings).map_err(|e| StoreError::Io(e.to_string()))?;
    bytes.push(b'\n');
    let len = bytes.len() as u64;
    if len > MAX_FILE_BYTES {
        return Err(StoreError::TooLarge { bytes: len });
    }
    Ok(bytes)
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        SettingsStore {
            path,
            baseline: Mutex::new(None),
            last_base: AtomicU64::new(0),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn next_base(&self) -> u64 {
        self.last_base.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Reads the file from disk. What it read becomes the baseline a later write is checked
    /// against, so a write refuses a file that changed after this load. The returned `base`
    /// names that baseline: it stays the same when the read matches the baseline already held,
    /// and is new otherwise.
    pub fn load(&self) -> SettingsView {
        let mut baseline = self.baseline.lock().unwrap_or_else(PoisonError::into_inner);
        let (file, mut view) = judge(read_bounded(&self.path));
        let valid = view.error.is_none();
        let base = match baseline.as_ref() {
            Some(known) if known.file == file && known.valid == valid => known.base,
            _ => self.next_base(),
        };
        *baseline = Some(Baseline { file, valid, base });
        view.base = base;
        view
    }

    /// Replaces the file with `settings` and returns the new base. `base` is the base of the
    /// snapshot the settings were built on. A save is refused as changed on disk unless `base`
    /// names the current baseline and the file still matches it, so settings built on any other
    /// snapshot never replace the file; this holds with or without `overwrite_invalid`, so Reset
    /// never replaces a file that changed after it was shown. An invalid file is refused unless
    /// `overwrite_invalid`.
    pub fn save(
        &self,
        settings: &AppSettings,
        overwrite_invalid: bool,
        base: u64,
    ) -> Result<u64, StoreError> {
        let bytes = encode(settings)?;
        if let Some(dir) = self.path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|e| StoreError::Io(e.to_string()))?;
        }
        let _lock = self.lock_file()?;
        let mut baseline = self.baseline.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(known) = baseline.as_mut().filter(|known| known.base == base) else {
            return Err(StoreError::ChangedOnDisk);
        };
        if !known.valid && !overwrite_invalid {
            return Err(StoreError::Invalid);
        }
        let current = read_bounded(&self.path).map_err(|e| StoreError::Io(e.to_string()))?;
        if current != known.file {
            return Err(StoreError::ChangedOnDisk);
        }
        let first = NEXT_TEMP.fetch_add(MAX_TEMP_ATTEMPTS, Ordering::Relaxed);
        self.write_safely_from(&bytes, first)?;
        let base = self.next_base();
        *known = Baseline {
            file: Some(Snapshot { bytes, stamp: None }),
            valid: true,
            base,
        };
        Ok(base)
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// `<settings file>.lock`, next to the settings file.
    fn lock_path(&self) -> PathBuf {
        self.path
            .with_file_name(format!("{}.lock", self.file_name()))
    }

    /// Takes an exclusive advisory lock on the lock file, so concurrent stores and processes
    /// serialize their whole read-compare-write. The lock file is created (mode 0600) on first
    /// use and never renamed or removed, so every writer locks the same inode. A symlink or
    /// anything but a regular file at its path is refused.
    fn lock_file(&self) -> Result<fs::File, StoreError> {
        let path = self.lock_path();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| StoreError::Io(e.to_string()))?;
        let held = file.metadata().map_err(|e| StoreError::Io(e.to_string()))?;
        let at_path = fs::symlink_metadata(&path).map_err(|e| StoreError::Io(e.to_string()))?;
        if !at_path.file_type().is_file()
            || (at_path.dev(), at_path.ino()) != (held.dev(), held.ino())
        {
            return Err(StoreError::Io(
                "the settings lock file is not a regular file".to_string(),
            ));
        }
        file.lock().map_err(|e| StoreError::Io(e.to_string()))?;
        Ok(file)
    }

    fn temp_path(&self, n: u64) -> PathBuf {
        let name = self.file_name();
        self.path
            .with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
    }

    /// Writes `bytes` to a new, uniquely named temp file next to the settings file (`O_EXCL`,
    /// mode 0600, so an existing entry at a candidate name is skipped and never followed), syncs
    /// it, renames it over the settings file, then syncs the directory.
    fn write_safely_from(&self, bytes: &[u8], first: u64) -> Result<(), StoreError> {
        for n in first..first + MAX_TEMP_ATTEMPTS {
            let temp = self.temp_path(n);
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)
            {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(StoreError::Io(e.to_string())),
            };
            let result = file
                .write_all(bytes)
                .and_then(|()| file.sync_all())
                .and_then(|()| {
                    drop(file);
                    fs::rename(&temp, &self.path)
                })
                .and_then(|()| self.sync_dir());
            return result.map_err(|e| {
                let _ = fs::remove_file(&temp);
                StoreError::Io(e.to_string())
            });
        }
        Err(StoreError::Io(
            "no free temporary file name next to the settings file".to_string(),
        ))
    }

    fn sync_dir(&self) -> io::Result<()> {
        match self.path.parent() {
            Some(dir) => fs::File::open(dir)?.sync_all(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::super::settings::ThemeChoice;
    use super::super::testing::TestDir;
    use super::*;

    fn store_in(dir: &TestDir) -> SettingsStore {
        SettingsStore::new(dir.path().join("data").join(FILE_NAME))
    }

    fn sample() -> AppSettings {
        AppSettings {
            follow_herdr: Some(false),
            theme: Some(ThemeChoice::Name("moss".to_string())),
            font_size: Some(16.0),
            ..AppSettings::empty()
        }
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .expect("list dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    fn write_file(store: &SettingsStore, contents: impl AsRef<[u8]>) {
        fs::create_dir_all(store.path().parent().expect("folder")).expect("folder");
        fs::write(store.path(), contents).expect("write");
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        let base = store.load().base;
        store.save(&sample(), false, base).expect("save");
        let view = SettingsStore::new(store.path().to_path_buf()).load();
        assert_eq!(
            (view.settings, view.error),
            (sample(), None),
            "a new store reads what was saved"
        );
        let file = fs::metadata(store.path()).expect("settings file");
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
        let folder = fs::metadata(store.path().parent().expect("folder")).expect("folder");
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
        assert!(leftovers(store.path().parent().expect("folder")).is_empty());
        let text = fs::read_to_string(store.path()).expect("text");
        assert!(
            text.ends_with("}\n") && !text.contains("\"font\""),
            "{text}"
        );
    }

    #[test]
    fn a_save_without_a_load_is_refused() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        assert_eq!(
            store.save(&sample(), false, 0),
            Err(StoreError::ChangedOnDisk)
        );
        assert_eq!(
            store.save(&sample(), true, 1),
            Err(StoreError::ChangedOnDisk)
        );
        assert!(!store.path().exists());
    }

    #[test]
    fn the_base_names_the_baseline_and_moves_only_when_it_changes() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        let first = store.load().base;
        assert_ne!(first, 0);
        assert_eq!(store.load().base, first, "an unchanged file keeps its base");
        let saved = store.save(&sample(), false, first).expect("save");
        assert!(saved > first, "a write makes a new, higher baseline");
        assert_eq!(store.load().base, saved, "reading back the write keeps it");
        write_file(&store, "{\"version\": 1, \"font_size\": 20}");
        let changed = store.load().base;
        assert!(
            changed > saved,
            "an outside edit makes a new, higher baseline"
        );
        assert_eq!(
            store.save(&sample(), false, saved),
            Err(StoreError::ChangedOnDisk),
            "settings built on the old snapshot are refused"
        );
        store
            .save(&sample(), false, changed)
            .expect("built on the new snapshot");
    }

    /// The web read a snapshot, then the file changed outside Combine before the save. The save
    /// names the base it was built on, so it can't erase the outside edit, even when a later
    /// read (whose reply the web never applied) moved the baseline to the edited file.
    #[test]
    fn an_outside_edit_between_the_read_and_the_save_is_never_erased() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        write_file(
            &store,
            "{\"version\": 1, \"theme\": \"ink\", \"font_size\": 16}",
        );
        let shown = store.load().base;
        write_file(
            &store,
            "{\"version\": 1, \"theme\": \"moss\", \"font_size\": 20}",
        );
        let paper = AppSettings {
            theme: Some(ThemeChoice::Name("paper".to_string())),
            font_size: Some(16.0),
            ..AppSettings::empty()
        };
        assert_eq!(
            store.save(&paper, false, shown),
            Err(StoreError::ChangedOnDisk)
        );
        let unapplied = store.load().base;
        assert_ne!(unapplied, shown);
        assert_eq!(
            store.save(&paper, false, shown),
            Err(StoreError::ChangedOnDisk),
            "a read the web never applied doesn't make its old base current"
        );
        assert_eq!(
            store.save(&paper, true, shown),
            Err(StoreError::ChangedOnDisk)
        );
        assert_eq!(
            store.load().settings.font_size,
            Some(20.0),
            "the outside edit is kept"
        );
    }

    #[test]
    fn whole_number_spellings_load_without_error() {
        for text in [
            r#"{"version": 1.0}"#,
            r#"{"version": 1.0, "font_weight": 500.0}"#,
        ] {
            let dir = TestDir::new();
            let store = store_in(&dir);
            write_file(&store, text);
            let view = store.load();
            assert_eq!(view.error, None, "{text}");
            assert_eq!(view.settings.version, 1);
            store.save(&view.settings, false, view.base).expect("save");
            let written = fs::read_to_string(store.path()).expect("text");
            assert!(
                written.contains("\"version\": 1,") || written.contains("\"version\": 1\n"),
                "{written}"
            );
            assert!(
                !written.contains("1.0") && !written.contains("500.0"),
                "{written}"
            );
        }
    }

    #[test]
    fn missing_file_loads_version_only() {
        let dir = TestDir::new();
        let view = store_in(&dir).load();
        assert_eq!((view.settings, view.error), (AppSettings::empty(), None));
    }

    #[test]
    fn refuses_invalid_unless_overwrite() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        write_file(&store, "{\"version\": 2}");
        let view = store.load();
        assert_eq!(view.settings, AppSettings::empty());
        assert!(view.error.expect("an error").contains("version"));
        assert_eq!(
            store.save(&sample(), false, view.base),
            Err(StoreError::Invalid)
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("kept"),
            "{\"version\": 2}"
        );
        store.save(&sample(), true, view.base).expect("overwrite");
        assert_eq!(store.load().settings, sample());
    }

    #[test]
    fn refuses_changed_on_disk() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        let base = store.load().base;
        let base = store.save(&sample(), false, base).expect("save");
        fs::write(store.path(), "{\"version\": 1, \"font_size\": 20}").expect("edit");
        assert_eq!(
            store.save(&AppSettings::empty(), false, base),
            Err(StoreError::ChangedOnDisk)
        );
        assert_eq!(
            store.save(&AppSettings::empty(), true, base),
            Err(StoreError::ChangedOnDisk)
        );
        let base = store.load().base;
        store
            .save(&AppSettings::empty(), false, base)
            .expect("after a load");
    }

    #[test]
    fn a_file_created_after_a_missing_load_is_not_overwritten() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        let base = store.load().base;
        write_file(&store, "{\"version\": 1}");
        assert_eq!(
            store.save(&sample(), false, base),
            Err(StoreError::ChangedOnDisk)
        );
    }

    /// An oversized file whose first 65,537 bytes, and length, stay the same between the load
    /// and Reset: only the tail changes. Reset must refuse it and leave it as it is.
    #[test]
    fn reset_refuses_an_oversized_file_whose_tail_changed_after_the_load() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        let mut text = vec![b' '; 70_000];
        write_file(&store, &text);
        let view = store.load();
        assert!(view.error.expect("error").contains("too large"));
        let at_load = fs::metadata(store.path()).expect("meta");
        *text.last_mut().expect("tail") = b'x';
        {
            let mut file = OpenOptions::new()
                .write(true)
                .open(store.path())
                .expect("open in place");
            file.write_all(&text).expect("rewrite in place");
        }
        let after = fs::metadata(store.path()).expect("meta");
        assert_eq!((after.ino(), after.len()), (at_load.ino(), at_load.len()));
        assert_eq!(
            store.save(&AppSettings::empty(), true, view.base),
            Err(StoreError::ChangedOnDisk)
        );
        assert_eq!(fs::read(store.path()).expect("kept"), text);
        // A load shows the new file; Reset then replaces it.
        let base = store.load().base;
        store
            .save(&AppSettings::empty(), true, base)
            .expect("reset");
        assert_eq!(store.load().error, None);
    }

    #[test]
    fn reset_refuses_an_oversized_file_that_grew_past_the_prefix() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        write_file(&store, vec![b' '; 70_000]);
        let base = store.load().base;
        let mut file = OpenOptions::new()
            .append(true)
            .open(store.path())
            .expect("open");
        file.write_all(b"tail").expect("append");
        drop(file);
        assert_eq!(
            store.save(&AppSettings::empty(), true, base),
            Err(StoreError::ChangedOnDisk)
        );
        assert_eq!(fs::metadata(store.path()).expect("kept").len(), 70_004);
    }

    #[test]
    fn reset_replaces_an_unchanged_oversized_file() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        write_file(&store, vec![b' '; 70_000]);
        let base = store.load().base;
        assert_eq!(
            store.load().base,
            base,
            "an unchanged oversized file keeps its base"
        );
        store
            .save(&AppSettings::empty(), true, base)
            .expect("reset");
        assert_eq!(store.load().error, None);
    }

    #[test]
    fn reset_refuses_a_file_that_changed_after_the_load() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        write_file(&store, "{\"version\": 2}");
        let base = store.load().base;
        fs::write(store.path(), "{\"version\": 3}").expect("edit");
        assert_eq!(
            store.save(&AppSettings::empty(), true, base),
            Err(StoreError::ChangedOnDisk)
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("kept"),
            "{\"version\": 3}"
        );
    }

    #[test]
    fn an_oversized_file_loads_as_invalid_and_oversized_settings_are_not_saved() {
        let dir = TestDir::new();
        let store = store_in(&dir);
        write_file(&store, vec![b' '; 70_000]);
        let view = store.load();
        assert!(view.error.expect("error").contains("too large"));
        let big = AppSettings {
            font: Some("a".repeat(70_000)),
            ..AppSettings::empty()
        };
        assert!(matches!(
            store.save(&big, true, view.base),
            Err(StoreError::TooLarge { .. })
        ));
    }
}
