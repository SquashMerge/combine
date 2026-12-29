//! Looks for a Combine daemon at the socket `combine mcp` would use.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use combine_protocol::{client_handshake, ErrorCode, HandshakeError, HostId};

use super::Places;
use crate::socket;

/// What is at the daemon's socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Daemon {
    /// It answers in this protocol.
    Answers { socket: PathBuf, host_id: HostId },
    /// It answers in another protocol; the text is the mismatch's.
    OtherProtocol { socket: PathBuf, text: String },
    /// Nothing is there, or nothing answers on what a crash left.
    Gone,
    /// Anything else, which isn't "no daemon".
    Unclear(String),
}

/// What a connection to a socket says.
#[derive(Debug)]
pub enum Reached {
    Yes(UnixStream),
    /// The file is missing, or refuses.
    Nothing,
    Unclear(String),
}

/// Connects to `path` without waiting longer than `limit`.
pub fn reach(path: &Path, limit: Duration) -> Reached {
    let at = path.display();
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Reached::Nothing,
        Err(error) => return Reached::Unclear(format!("{at} can't be looked at: {error}")),
        Ok(meta) if meta.file_type().is_socket() => {}
        Ok(_) => return Reached::Unclear(format!("{at} isn't a socket")),
    }
    let (sender, receiver) = mpsc::channel();
    let target = path.to_path_buf();
    std::thread::spawn(move || sender.send(UnixStream::connect(target)));
    match receiver.recv_timeout(limit) {
        Ok(Ok(stream)) => Reached::Yes(stream),
        Ok(Err(error))
            if matches!(
                error.kind(),
                ErrorKind::ConnectionRefused | ErrorKind::NotFound
            ) =>
        {
            Reached::Nothing
        }
        Ok(Err(error)) => Reached::Unclear(format!("{at} can't be connected to: {error}")),
        Err(_) => Reached::Unclear(format!("{at} doesn't accept a connection")),
    }
}

/// Whether a daemon could make its socket in `dir`, as `combined` checks it when it starts.
fn usable_dir(dir: &Path) -> Result<(), String> {
    match std::fs::metadata(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Ok(meta) if meta.is_dir() && meta.permissions().mode() & 0o077 == 0 => Ok(()),
        Ok(meta) if meta.is_dir() => Err(format!(
            "{} is open to other users, and the daemon refuses it",
            dir.display()
        )),
        Ok(_) => Err(format!("{} isn't a folder", dir.display())),
        Err(error) => Err(format!("{} can't be looked at: {error}", dir.display())),
    }
}

/// The handshake, in a thread of its own: a peer that sends a byte now and then would outlast a
/// limit for each read.
fn hello(
    stream: UnixStream,
    limit: Duration,
) -> Option<Result<combine_protocol::Welcome, HandshakeError>> {
    let (sender, receiver) = mpsc::channel();
    let mut reader = stream.try_clone().ok()?;
    let mut writer = stream.try_clone().ok()?;
    std::thread::spawn(move || {
        let reader: &mut dyn Read = &mut reader;
        let writer: &mut dyn Write = &mut writer;
        sender.send(client_handshake(reader, writer))
    });
    let answer = receiver.recv_timeout(limit).ok();
    let _ = stream.shutdown(std::net::Shutdown::Both);
    answer
}

/// Looks at the user's daemon, which `daemon.json` may have moved.
pub fn look(mac: &Places) -> Daemon {
    let (home, limit) = (&*mac.home, mac.limit);
    let config = socket::default_config_path(Some(home)).expect("there is a home");
    let socket = socket::load_config(&config, false)
        .and_then(|config| socket::daemon_socket(None, config.as_ref(), Some(home)));
    let socket = match socket {
        Ok(socket) => socket,
        Err(error) => return Daemon::Unclear(error.to_string()),
    };
    #[cfg(feature = "test-support")]
    mac.refuse_outside(&socket);
    let stream = match reach(&socket, limit) {
        Reached::Yes(stream) => stream,
        Reached::Unclear(why) => return Daemon::Unclear(why),
        Reached::Nothing => {
            return match socket.parent().map_or(Ok(()), usable_dir) {
                Ok(()) => Daemon::Gone,
                Err(why) => Daemon::Unclear(why),
            }
        }
    };
    let at = socket.display();
    match hello(stream, limit) {
        None => Daemon::Unclear(format!("something at {at} accepts but doesn't answer")),
        Some(Ok(welcome)) => Daemon::Answers {
            socket,
            host_id: welcome.host_id,
        },
        Some(Err(HandshakeError::VersionMismatch(mismatch))) => Daemon::OtherProtocol {
            socket,
            text: mismatch.to_string(),
        },
        Some(Err(HandshakeError::Refused(error))) if error.code == ErrorCode::VersionMismatch => {
            Daemon::OtherProtocol {
                text: error.trimmed_message().to_owned(),
                socket,
            }
        }
        Some(Err(error)) => Daemon::Unclear(format!(
            "something at {at} doesn't answer as Combine's daemon: {error}"
        )),
    }
}
