//! Whether this user has seen what Combine's license allows: `<client data>/license-notice.json`
//! holds the hash of the `LICENSE` whose notice was closed, so another text shows it again. What
//! can't be read counts as not seen, and the next write replaces it.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::file::{read_bounded, StateFile};

pub const FILE_NAME: &str = "license-notice.json";
const VERSION: u64 = 1;
const MAX_FILE_BYTES: u64 = 4 * 1024;

pub struct LicenseNotice {
    disk: StateFile,
    license: String,
    /// Closed in this run. It holds also when the file couldn't be written, so that a page that is
    /// loaded again doesn't bring the notice back.
    closed: AtomicBool,
}

impl LicenseNotice {
    /// `license` is the text of the license this app carries.
    pub fn new(data_dir: PathBuf, license: &str) -> LicenseNotice {
        let hash = Sha256::digest(license.as_bytes());
        LicenseNotice {
            disk: StateFile::new(data_dir.join(FILE_NAME)),
            license: hash.iter().map(|byte| format!("{byte:02x}")).collect(),
            closed: AtomicBool::new(false),
        }
    }

    pub fn due(&self) -> bool {
        !self.closed.load(Ordering::Relaxed) && self.stored().as_ref() != Some(&self.license)
    }

    fn stored(&self) -> Option<String> {
        let bytes = read_bounded(self.disk.path(), MAX_FILE_BYTES).ok()??;
        let file: Value = serde_json::from_slice(&bytes).ok()?;
        (file["version"] == json!(VERSION))
            .then(|| file["license"].as_str().map(str::to_owned))
            .flatten()
    }

    /// The user closed the notice. An error means that the next start shows it again.
    pub fn close(&self) -> io::Result<()> {
        self.closed.store(true, Ordering::Relaxed);
        let _lock = self.disk.lock()?;
        let file = json!({"version": VERSION, "license": self.license});
        let mut bytes = serde_json::to_vec_pretty(&file)?;
        bytes.push(b'\n');
        self.disk.write(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::super::testing::TestDir;
    use super::*;

    fn at(dir: &TestDir, license: &str) -> LicenseNotice {
        LicenseNotice::new(dir.path().to_owned(), license)
    }

    #[test]
    fn it_is_due_until_closed_and_again_for_another_license() {
        let dir = TestDir::new();
        let first = at(&dir, "one");
        assert!(first.due());
        // A start that didn't close it leaves nothing behind.
        assert!(at(&dir, "one").due());
        first.close().unwrap();
        assert!(!first.due());
        assert!(!at(&dir, "one").due());
        let changed = at(&dir, "two");
        assert!(changed.due());
        changed.close().unwrap();
        assert!(!at(&dir, "two").due());
        let mode = fs::metadata(dir.path().join(FILE_NAME))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_file_that_cant_be_used_counts_as_not_seen_and_is_replaced() {
        let huge = format!(
            r#"{{"version":1,"x":"{}"}}"#,
            "x".repeat(MAX_FILE_BYTES as usize)
        );
        for text in ["", "{", "[]", r#"{"version":2}"#, r#"{"version":1}"#, &huge] {
            let dir = TestDir::new();
            fs::write(dir.path().join(FILE_NAME), text).unwrap();
            assert!(at(&dir, "one").due(), "{text:.40}");
            at(&dir, "one").close().unwrap();
            assert!(!at(&dir, "one").due(), "{text:.40}");
        }
    }

    #[test]
    fn a_file_that_cant_be_written_keeps_it_closed_for_this_run_only() {
        let dir = TestDir::new();
        // A folder at the file's place: the rename over it fails, for root too.
        fs::create_dir(dir.path().join(FILE_NAME)).unwrap();
        let notice = at(&dir, "one");
        assert!(notice.due());
        assert!(notice.close().is_err());
        assert!(!notice.due());
        assert!(at(&dir, "one").due());
    }
}
