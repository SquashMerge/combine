//! The tests that need the window server run only for the account logged in at the Mac's screen.

use std::fs::{metadata, OpenOptions};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Why they don't run for another account.
pub const WHY_NOT: &str = "this account isn't logged in at the screen";
/// Names a file that gets a line when tests can't run here: tools/verify ends with it.
const NOT_RUN: &str = "COMBINE_VERIFY_NOT_RUN";

/// Whether this account is the one logged in at the Mac's screen, also from a background job.
pub fn has_window_session() -> bool {
    let owner = |path: &Path| metadata(path).map(|found| found.uid()).ok();
    let program = std::env::current_exe().ok();
    owner(Path::new("/dev/console")) == program.and_then(|program| owner(&program))
}

/// Tells tools/verify that `what` didn't run.
pub fn say_not_run(what: &str) {
    let Some(path) = std::env::var_os(NOT_RUN) else {
        return;
    };
    let file = OpenOptions::new().append(true).create(true).open(path);
    let mut file = file.expect("the list of tests that didn't run");
    writeln!(file, "{what}: {WHY_NOT}").expect("a line in the list");
}
