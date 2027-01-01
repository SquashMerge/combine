//! Combine's whole app as a private copy that nobody sees (#563): the worktree's own code with its
//! real menu and setup, far off every screen, which a program drives over a socket in the copy's
//! folder. The page is not in the program but in that folder, so a change of the web part needs no
//! build of this.
//!
//! One program, two roles, as in starts_mac. From a bundle and with `COPY_ROOT` it is the copy
//! (`copy.rs`). Otherwise it is the test of that, which starts copies with a small page of its own,
//! no daemon and no herdr-core. Like pages_mac it needs the account logged in at the Mac's screen.
//!
//! Who starts a copy walls it in (tools/app-copy). The copy tests that itself (`wall.rs`).

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("a copy of the app is made on macOS only");
    println!("\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}

#[cfg(target_os = "macos")]
#[path = "../support/at_screen.rs"]
mod at_screen;
#[cfg(target_os = "macos")]
mod cases;
#[cfg(target_os = "macos")]
mod console;
#[cfg(target_os = "macos")]
mod copy;
#[cfg(target_os = "macos")]
mod decoy;
#[cfg(target_os = "macos")]
mod drive;
#[cfg(target_os = "macos")]
mod guards;
#[cfg(target_os = "macos")]
mod page_files;
#[cfg(target_os = "macos")]
mod picture;
#[cfg(target_os = "macos")]
mod place;
#[cfg(target_os = "macos")]
#[path = "../support/pages/program.rs"]
mod program;
#[cfg(target_os = "macos")]
mod wall;

#[cfg(target_os = "macos")]
fn main() {
    if std::env::var_os(copy::ROOT).is_some() {
        copy::main();
    }
    cases::main();
}
