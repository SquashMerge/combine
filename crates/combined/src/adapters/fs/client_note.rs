//! The note that says where this host's `combined` is, for clients that reach the host by SSH
//! (SPEC.md, "The interface for outside clients").

use std::fs::DirBuilder;
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use super::safe_write::write_atomic;

/// Under the home folder.
const NOTE: &str = ".config/combine/client.json";

/// The most bytes of a note, which a client and a removal read.
const NOTE_MAX: usize = 4096;

/// Writes the note for the program at `program`, in the place of an earlier one. A path that a client
/// wouldn't take is an error.
pub fn write(home: &Path, program: &Path) -> io::Result<()> {
    let refused = |why: &str| io::Error::new(ErrorKind::InvalidData, format!("its path {why}"));
    let path = program.to_str().ok_or_else(|| refused("isn't UTF-8"))?;
    if !program.is_absolute() || path.contains(char::is_control) {
        return Err(refused("isn't absolute or has a control character"));
    }
    let text = serde_json::json!({"version": 1, "program": path}).to_string();
    if text.len() > NOTE_MAX {
        return Err(refused("is too long"));
    }
    let note = home.join(NOTE);
    let dir = note.parent().expect("it is in a folder");
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    write_atomic(&note, text.as_bytes(), 0o600)
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::testing::ShortTempDir;

    #[test]
    fn a_path_that_no_client_takes_is_not_written() {
        let home = ShortTempDir::new();
        let note = home.path().join(NOTE);
        let long = format!("/{}", "x".repeat(NOTE_MAX));
        for path in [
            "combined",
            "./combined",
            "/a\nb",
            "/a\u{7f}",
            "/a\u{85}",
            &long,
        ] {
            assert!(write(home.path(), Path::new(path)).is_err(), "{path:?}");
            assert!(!note.exists());
        }
        write(home.path(), Path::new("/a b/ü/combined")).unwrap();
        let text = std::fs::read_to_string(&note).unwrap();
        assert!(text.contains("/a b/ü/combined"));
    }
}
