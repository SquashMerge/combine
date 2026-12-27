//! The agent inbox adapter: [`AgentInbox`] over the harnesses' own session and service files,
//! sockets and local services (SPEC.md, "Repository layout and architecture rules"). It is the
//! only code that reads an agent's session or service file, or connects to its socket or
//! service. Its folders come from wiring, and it logs nothing.

mod claude_code;
mod http;
mod opencode;

use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tokio::net::UnixStream;

use self::claude_code::ClaudeCode;
use self::opencode::OpenCode;
use crate::model::{AgentSession, InboxTarget};
use crate::ports::{AgentInbox, InboxOutcome, NoInbox, SessionFacts};

/// Every program's inbox.
pub struct AgentInboxes {
    claude_code: ClaudeCode,
    opencode: OpenCode,
}

impl AgentInboxes {
    /// `claude_dir` is Claude Code's own folder, which holds `sessions/`. `state_dir` is the
    /// user's state folder, under which OpenCode keeps `opencode/service.json`.
    pub fn new(claude_dir: PathBuf, state_dir: PathBuf) -> AgentInboxes {
        AgentInboxes {
            claude_code: ClaudeCode::new(claude_dir),
            opencode: OpenCode::new(state_dir),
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
        self.opencode.uid = Some(uid);
        self
    }

    /// Takes `uid` for the user a socket's listener must run as, and only for that.
    #[cfg(feature = "test-support")]
    pub fn expect_peer_uid(mut self, uid: u32) -> AgentInboxes {
        self.claude_code.peer_uid = Some(uid);
        self
    }

    /// Runs `hook` between a connection's peer check and its first write.
    #[cfg(feature = "test-support")]
    pub fn before_write(mut self, hook: impl Fn() + Send + Sync + 'static) -> AgentInboxes {
        self.claude_code.before_write = Some(Box::new(hook));
        self
    }

    /// Runs `hook` once a message's whole line is written, before the write side is shut.
    #[cfg(feature = "test-support")]
    pub fn after_write(mut self, hook: impl Fn() + Send + Sync + 'static) -> AgentInboxes {
        self.claude_code.after_write = Some(Box::new(hook));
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
            AgentSession::OpenCode { session } => self.opencode.check(session).await,
        }
    }

    async fn deliver(&self, to: &InboxTarget, text: &str) -> InboxOutcome {
        match &to.session {
            AgentSession::ClaudeCode { socket } => {
                self.claude_code
                    .deliver(socket, to.foreground.as_ref(), text)
                    .await
            }
            AgentSession::OpenCode { session } => self.opencode.deliver(session, text).await,
        }
    }
}

/// The user this process runs as, read from a socket to itself.
fn own_uid() -> Option<u32> {
    let (end, _other) = UnixStream::pair().ok()?;
    Some(end.peer_cred().ok()?.uid())
}

/// The bytes of `path`, if it is a regular file, not a symlink, that `owner` owns, that has
/// none of the mode bits in `shut` and that holds at most `max` bytes. Opening it never blocks,
/// whatever it is.
fn read_own_file(path: &Path, owner: u32, max: u64, shut: u32) -> Option<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.uid() != owner || metadata.mode() & shut != 0 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}
