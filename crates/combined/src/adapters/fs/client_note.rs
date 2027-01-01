//! The note that says where this host's `combined` is, for clients that reach the host by SSH
//! (SPEC.md, "The interface for outside clients").

use std::fs::DirBuilder;
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use super::safe_write::write_atomic;

/// Under the home folder.
const NOTE: &str = ".config/combine/client.json";

/// Writes the note for the program at `program`, in the place of an earlier one.
pub fn write(home: &Path, program: &Path) -> io::Result<()> {
    let program = program
        .to_str()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "the program's path isn't UTF-8"))?;
    let text = serde_json::json!({"version": 1, "program": program}).to_string();
    let note = home.join(NOTE);
    let dir = note.parent().expect("it is in a folder");
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    write_atomic(&note, text.as_bytes(), 0o600)
}
