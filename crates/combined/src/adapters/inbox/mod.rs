//! The agent inbox adapter: [`AgentInbox`] over the harnesses' own session files and sockets
//! (SPEC.md, "Repository layout and architecture rules"). It is the only code that reads an
//! agent's session file or dials its socket. Its folders come from wiring, and it logs nothing.

mod claude_code;

use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tokio::net::UnixStream;

use self::claude_code::ClaudeCode;
use crate::model::{AgentSession, InboxTarget};
use crate::ports::{AgentInbox, InboxOutcome, NoInbox, SessionFacts};

/// Every program's inbox.
pub struct AgentInboxes {
    claude_code: ClaudeCode,
}

impl AgentInboxes {
    /// `claude_dir` is Claude Code's own folder, which holds `sessions/`.
    pub fn new(claude_dir: PathBuf) -> AgentInboxes {
        AgentInboxes {
            claude_code: ClaudeCode::new(claude_dir),
        }
    }

    /// Behaves as on the operating system `os` names, as `std::env::consts::OS` does.
    #[cfg(feature = "test-support")]
    pub fn on_platform(mut self, os: &'static str) -> AgentInboxes {
        self.claude_code.os = os;
        self
    }

    /// Takes `uid` for the daemon's own user: a test can't make a file another user owns.
    #[cfg(feature = "test-support")]
    pub fn as_user(mut self, uid: u32) -> AgentInboxes {
        self.claude_code.uid = Some(uid);
        self
    }

    /// Runs `hook` between a connection's peer check and its first write.
    #[cfg(feature = "test-support")]
    pub fn before_write(mut self, hook: impl Fn() + Send + Sync + 'static) -> AgentInboxes {
        self.claude_code.before_write = Some(Box::new(hook));
        self
    }
}

#[async_trait]
impl AgentInbox for AgentInboxes {
    async fn check(&self, to: &InboxTarget) -> Result<SessionFacts, NoInbox> {
        match &to.session {
            AgentSession::ClaudeCode { socket } => {
                self.claude_code.check(socket, to.foreground.as_ref()).await
            }
            AgentSession::OpenCode { .. } => Err(NoInbox::Unavailable("none")),
        }
    }

    async fn deliver(&self, to: &InboxTarget, text: &str) -> InboxOutcome {
        match &to.session {
            AgentSession::ClaudeCode { socket } => {
                self.claude_code
                    .deliver(socket, to.foreground.as_ref(), text)
                    .await
            }
            AgentSession::OpenCode { .. } => {
                InboxOutcome::NotDelivered(NoInbox::Unavailable("none"))
            }
        }
    }
}

/// The user this process runs as, read from a socket to itself.
fn own_uid() -> Option<u32> {
    let (end, _other) = UnixStream::pair().ok()?;
    Some(end.peer_cred().ok()?.uid())
}

/// The bytes of `path`, if it is a regular file, not a symlink, that `owner` owns and that
/// holds at most `max` bytes. Opening it never blocks, whatever it is.
fn read_own_file(path: &Path, owner: u32, max: u64) -> Option<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.uid() != owner {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}
