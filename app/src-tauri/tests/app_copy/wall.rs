//! Whether something keeps this program from the network and from the user's own files. It tries,
//! since nobody else can know it of a program that already runs. Who starts a copy puts the wall up
//! (`tools/app-copy/`).

use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::net::TcpStream;
use std::path::PathBuf;

/// A harmless file outside the copy's folder, there for this test alone.
pub const OUTSIDE: &str = "COPY_OUTSIDE";
/// The home folder of this account. macOS itself would name the copy's.
pub const HOME: &str = "COPY_OUTSIDE_HOME";

/// Why no wall stands, if none does. Only a refusal counts: a port where nobody listens or a file
/// that isn't there says nothing.
pub fn missing() -> Option<String> {
    let path = |name| std::env::var_os(name).map(PathBuf::from);
    let (Some(outside), Some(home)) = (path(OUTSIDE), path(HOME)) else {
        return Some(format!("{OUTSIDE} and {HOME} aren't set"));
    };
    let tries = [
        (
            "reach 127.0.0.1",
            TcpStream::connect(("127.0.0.1", 1)).map(drop),
        ),
        ("read a file outside", File::open(outside).map(drop)),
        // What is in it is of no interest.
        ("list the home folder", fs::read_dir(home).map(drop)),
    ];
    tries
        .into_iter()
        .find_map(|(what, tried)| not_refused(what, tried))
}

fn not_refused(what: &str, tried: io::Result<()>) -> Option<String> {
    match tried {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => None,
        Err(error) => Some(format!("nothing refused to {what}: {error}")),
        Ok(()) => Some(format!("it could {what}")),
    }
}
