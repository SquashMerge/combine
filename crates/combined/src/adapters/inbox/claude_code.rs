//! Claude Code's inbox: the Unix socket its session file names, which takes one JSON line per
//! message and answers nothing.
//!
//! The socket is only dialled once the session file of the terminal's foreground process names
//! the socket the subscriber named, and only written to once the process listening on it is
//! that one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;

use super::{own_uid, read_own_file};
use crate::model::Foreground;
use crate::ports::{InboxOutcome, NoInbox, SessionFacts};

/// The longest one check or one delivery takes.
const LIMIT: Duration = Duration::from_secs(2);
const SESSION_FILE_MAX_BYTES: u64 = 64 * 1024;
/// The longest socket path macOS takes.
const SOCKET_PATH_MAX_BYTES: usize = 103;
/// The only `peerProtocol` whose message line is known.
const PEER_PROTOCOL: u64 = 1;

/// What is read of `sessions/<pid>.json`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionFile {
    peer_protocol: Option<u64>,
    pid: Option<u64>,
    messaging_socket_path: Option<String>,
}

#[derive(Serialize)]
struct Line<'a> {
    r#type: &'static str,
    message: Message<'a>,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    content: &'a str,
}

pub(super) struct ClaudeCode {
    dir: PathBuf,
    pub(super) os: &'static str,
    /// Stands in for the daemon's own user.
    #[cfg(feature = "test-support")]
    pub(super) uid: Option<u32>,
    /// Stands in for the user the socket's listener must run as.
    #[cfg(feature = "test-support")]
    pub(super) peer_uid: Option<u32>,
    #[cfg(feature = "test-support")]
    pub(super) before_write: Option<Box<dyn Fn() + Send + Sync>>,
    #[cfg(feature = "test-support")]
    pub(super) after_write: Option<Box<dyn Fn() + Send + Sync>>,
}

/// A session that passed every check short of connecting.
struct Proven {
    uid: u32,
    pid: u32,
}

impl ClaudeCode {
    pub(super) fn new(dir: PathBuf) -> ClaudeCode {
        ClaudeCode {
            dir,
            os: std::env::consts::OS,
            #[cfg(feature = "test-support")]
            uid: None,
            #[cfg(feature = "test-support")]
            peer_uid: None,
            #[cfg(feature = "test-support")]
            before_write: None,
            #[cfg(feature = "test-support")]
            after_write: None,
        }
    }

    fn user(&self) -> Option<u32> {
        #[cfg(feature = "test-support")]
        if self.uid.is_some() {
            return self.uid;
        }
        own_uid()
    }

    /// The user the process listening on a session's socket must run as: the daemon's `own`.
    fn peer_user(&self, own: u32) -> u32 {
        #[cfg(feature = "test-support")]
        if let Some(uid) = self.peer_uid {
            return uid;
        }
        own
    }

    pub(super) async fn check(
        &self,
        socket: &str,
        foreground: Option<&Foreground>,
    ) -> Result<SessionFacts, NoInbox> {
        match tokio::time::timeout(LIMIT, self.proven(socket, foreground)).await {
            Ok(proven) => proven.map(|_| SessionFacts::default()),
            Err(_) => Err(NoInbox::Unproven("timeout")),
        }
    }

    /// Reads everything again, so a delivery goes by the session as it is now.
    pub(super) async fn deliver(
        &self,
        socket: &str,
        foreground: Option<&Foreground>,
        text: &str,
    ) -> InboxOutcome {
        let mut accepted = 0;
        let sent =
            tokio::time::timeout(LIMIT, self.send(socket, foreground, text, &mut accepted)).await;
        // Once a byte has left, the session may have the message, whatever failed next.
        match sent {
            Ok(Ok(())) => InboxOutcome::Written,
            Ok(Err(why)) if accepted == 0 => InboxOutcome::NotDelivered(why),
            Err(_) if accepted == 0 => InboxOutcome::NotDelivered(NoInbox::Unproven("timeout")),
            Ok(Err(_)) | Err(_) => InboxOutcome::Unknown,
        }
    }

    async fn proven(
        &self,
        socket: &str,
        foreground: Option<&Foreground>,
    ) -> Result<Proven, NoInbox> {
        if self.os != "macos" {
            return Err(NoInbox::Unavailable("platform"));
        }
        let foreground = foreground.ok_or(NoInbox::Unproven("no_foreground"))?;
        let uid = self.user().ok_or(NoInbox::Unproven("own_user"))?;
        let path = self
            .dir
            .join("sessions")
            .join(format!("{}.json", foreground.pid));
        let file = tokio::task::spawn_blocking(move || {
            let bytes = read_own_file(&path, uid, SESSION_FILE_MAX_BYTES, 0)?;
            serde_json::from_slice::<SessionFile>(&bytes).ok()
        })
        .await
        .ok()
        .flatten()
        .ok_or(NoInbox::Unproven("session_file"))?;

        if file.peer_protocol != Some(PEER_PROTOCOL) {
            return Err(NoInbox::Unproven("protocol"));
        }
        if file.pid.is_some_and(|pid| pid != u64::from(foreground.pid)) {
            return Err(NoInbox::Unproven("pid"));
        }
        let named = file
            .messaging_socket_path
            .filter(|path| Path::new(path).is_absolute() && path.len() <= SOCKET_PATH_MAX_BYTES)
            .ok_or(NoInbox::Unproven("socket_path"))?;
        if named != socket {
            return Err(NoInbox::OtherSession);
        }
        // After the socket: a session nested under a bypassing one is another session.
        if bypasses_permissions(&foreground.argv) {
            return Err(NoInbox::HoldsMessages);
        }
        Ok(Proven {
            uid,
            pid: foreground.pid,
        })
    }

    /// Writes the message's one line, counting into `accepted` the bytes the socket has taken.
    async fn send(
        &self,
        socket: &str,
        foreground: Option<&Foreground>,
        text: &str,
        accepted: &mut usize,
    ) -> Result<(), NoInbox> {
        let proven = self.proven(socket, foreground).await?;
        let mut stream = UnixStream::connect(socket)
            .await
            .map_err(|_| NoInbox::Unavailable("connect"))?;
        let listens = stream.peer_cred().is_ok_and(|peer| {
            peer.uid() == self.peer_user(proven.uid)
                && peer.pid().and_then(|pid| u32::try_from(pid).ok()) == Some(proven.pid)
        });
        if !listens {
            return Err(NoInbox::Unproven("peer"));
        }
        #[cfg(feature = "test-support")]
        if let Some(hook) = &self.before_write {
            hook();
        }

        let mut line = serde_json::to_vec(&Line {
            r#type: "user",
            message: Message {
                role: "user",
                content: text,
            },
        })
        .map_err(|_| NoInbox::Unavailable("encode"))?;
        line.push(b'\n');
        let failed = NoInbox::Unavailable("write");
        while *accepted < line.len() {
            match stream.write(&line[*accepted..]).await {
                Ok(0) | Err(_) => return Err(failed),
                Ok(written) => *accepted += written,
            }
        }
        #[cfg(feature = "test-support")]
        if let Some(hook) = &self.after_write {
            hook();
        }
        // The session has the whole line. macOS fails this once the session has hung up.
        let _ = stream.shutdown().await;
        Ok(())
    }
}

/// Whether the program was started with permission prompts bypassed, under which Claude Code
/// holds a message from its socket for approval.
fn bypasses_permissions(argv: &[String]) -> bool {
    argv.iter().any(|argument| {
        argument == "--dangerously-skip-permissions"
            || argument == "--permission-mode=bypassPermissions"
    }) || argv
        .windows(2)
        .any(|pair| pair == ["--permission-mode", "bypassPermissions"])
}
