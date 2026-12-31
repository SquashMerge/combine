//! Looks for a Combine daemon at the socket `combine mcp` would use.

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use combine_protocol::{
    client_handshake, read_message, write_message, ClientMessage, DaemonMessage, ErrorCode,
    HandshakeError, HostId, RequestId, WatchTerminals,
};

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

/// Which process is at the other end of a connection. The program gives this: the call needs
/// `unsafe`, which the library forbids.
pub type PeerPid = fn(&UnixStream) -> io::Result<u32>;

/// What a daemon that answers says besides its handshake, all on that one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct More {
    pub pid: Result<u32, String>,
    /// One of this protocol says it with its list of terminals.
    pub version: Option<String>,
}

type Hello = Result<combine_protocol::Welcome, HandshakeError>;

/// The handshake, and the daemon's version if `with_version`, in a thread of its own: a peer that
/// sends a byte now and then would outlast a limit for each read. Each of the two has `limit`.
fn hello(
    stream: &UnixStream,
    limit: Duration,
    with_version: bool,
) -> Option<(Hello, Option<String>)> {
    let (says_hello, hello) = mpsc::channel();
    let (says_version, version) = mpsc::channel();
    let mut reader = stream.try_clone().ok()?;
    let mut writer = stream.try_clone().ok()?;
    std::thread::spawn(move || {
        let reader: &mut dyn Read = &mut reader;
        let writer: &mut dyn Write = &mut writer;
        let hello = client_handshake(&mut *reader, &mut *writer);
        let goes_on = with_version && hello.is_ok();
        if says_hello.send(hello).is_ok() && goes_on {
            let _ = says_version.send(version_from(reader, writer));
        }
    });
    let answer = hello.recv_timeout(limit).ok();
    let version = match &answer {
        Some(Ok(_)) if with_version => version.recv_timeout(limit).ok().flatten(),
        _ => None,
    };
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Some((answer?, version))
}

fn version_from(reader: &mut dyn Read, writer: &mut dyn Write) -> Option<String> {
    let request = RequestId(1);
    let watch = ClientMessage::WatchTerminals(WatchTerminals { request });
    write_message(&mut *writer, &watch).ok()?;
    loop {
        if let DaemonMessage::Terminals(list) = read_message(&mut *reader).ok()?? {
            return list.daemon_version;
        }
    }
}

/// The socket of the user's daemon.
pub fn socket_of(home: &Path) -> Result<PathBuf, String> {
    let config = socket::default_config_path(Some(home)).expect("there is a home");
    socket::load_config(&config, false)
        .and_then(|config| socket::daemon_socket(None, config.as_ref(), Some(home)))
        .map_err(|error| error.to_string())
}

/// Looks at the user's daemon, which `daemon.json` may have moved.
pub fn look(mac: &Places) -> Daemon {
    look_at(mac, false).0
}

/// The same, and which process it is and of which version, if it answers in any protocol.
pub fn look_closer(mac: &Places) -> (Daemon, Option<More>) {
    look_at(mac, true)
}

fn look_at(mac: &Places, closer: bool) -> (Daemon, Option<More>) {
    let (home, limit) = (&*mac.home, mac.limit);
    let socket = match socket_of(home) {
        Ok(socket) => socket,
        Err(why) => return (Daemon::Unclear(why), None),
    };
    #[cfg(feature = "test-support")]
    mac.refuse_outside(&socket);
    let stream = match reach(&socket, limit) {
        Reached::Yes(stream) => stream,
        Reached::Unclear(why) => return (Daemon::Unclear(why), None),
        Reached::Nothing => {
            let gone = match socket.parent().map_or(Ok(()), usable_dir) {
                Ok(()) => Daemon::Gone,
                Err(why) => Daemon::Unclear(why),
            };
            return (gone, None);
        }
    };
    let at = socket.display();
    // Now, since macOS doesn't say it any more once the other end is closed.
    let pid = closer.then(|| {
        (mac.peer_pid)(&stream)
            .map_err(|error| format!("macOS didn't say which process is at {at}: {error}"))
    });
    let (hello, version) = match hello(&stream, limit, closer) {
        Some((hello, version)) => (Some(hello), version),
        None => (None, None),
    };
    let daemon = match hello {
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
    };
    let answers = matches!(
        daemon,
        Daemon::Answers { .. } | Daemon::OtherProtocol { .. }
    );
    let more = pid.filter(|_| answers).map(|pid| More { pid, version });
    (daemon, more)
}
