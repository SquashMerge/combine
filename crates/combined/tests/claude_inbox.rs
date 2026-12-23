#![cfg(feature = "test-support")]
//! The Claude Code inbox adapter against a stand-in: this process binds the socket, writes the
//! session file for its own pid and is the peer the adapter checks. No test reads a real
//! agent's folder or dials a real agent's socket.

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use combined::adapters::inbox::AgentInboxes;
use combined::model::{AgentSession, Foreground, InboxTarget};
use combined::ports::{AgentInbox, InboxOutcome, NoInbox, SessionFacts};
use combined::testing::ShortTempDir;
use serde_json::{json, Value};

/// Far longer than the adapter's own limit of 2 s, so only a hang passes it.
const HUNG: Duration = Duration::from_secs(10);

/// A broken session file: what it is, and what puts it there.
type Case<'a> = (&'a str, Box<dyn Fn() + 'a>);

struct StandIn {
    dir: ShortTempDir,
    listener: UnixListener,
    socket: String,
    pid: u32,
}

impl StandIn {
    /// A listening session whose file is in order.
    fn new() -> StandIn {
        let dir = ShortTempDir::new();
        let socket = dir.path().join("in.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        fs::create_dir_all(dir.path().join("claude/sessions")).unwrap();
        let stand_in = StandIn {
            socket: socket.to_str().unwrap().to_string(),
            listener,
            pid: std::process::id(),
            dir,
        };
        stand_in.write_session(&stand_in.session());
        stand_in
    }

    fn session(&self) -> Value {
        json!({"peerProtocol": 1, "pid": self.pid, "messagingSocketPath": self.socket})
    }

    fn session_path(&self) -> PathBuf {
        self.dir
            .path()
            .join(format!("claude/sessions/{}.json", self.pid))
    }

    fn write_session(&self, session: &Value) {
        fs::write(self.session_path(), session.to_string()).unwrap();
    }

    fn inboxes(&self) -> AgentInboxes {
        let state = self.dir.path().join("state");
        AgentInboxes::new(self.dir.path().join("claude"), state).on_platform("macos")
    }

    fn target_with(&self, argv: &[&str]) -> InboxTarget {
        InboxTarget {
            session: AgentSession::ClaudeCode {
                socket: self.socket.clone(),
            },
            foreground: Some(Foreground {
                pid: self.pid,
                argv: argv.iter().map(|argument| argument.to_string()).collect(),
            }),
        }
    }

    fn target(&self) -> InboxTarget {
        self.target_with(&["claude"])
    }

    /// The next connection's bytes, up to the end of its stream.
    fn received(&self) -> Vec<u8> {
        let (mut stream, _) = self.listener.accept().unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        bytes
    }

    fn assert_nobody_connected(&self) {
        self.listener.set_nonblocking(true).unwrap();
        let connected = self.listener.accept().map(drop).map_err(|e| e.kind());
        assert_eq!(connected, Err(ErrorKind::WouldBlock));
        self.listener.set_nonblocking(false).unwrap();
    }
}

/// Both halves answer `why`, and nothing is dialled.
async fn assert_refused(
    stand_in: &StandIn,
    inboxes: &AgentInboxes,
    to: &InboxTarget,
    why: NoInbox,
    case: &str,
) {
    assert_eq!(inboxes.check(to).await, Err(why), "check: {case}");
    assert_eq!(
        inboxes.deliver(to, "hello").await,
        InboxOutcome::NotDelivered(why),
        "deliver: {case}"
    );
    stand_in.assert_nobody_connected();
}

#[tokio::test]
async fn writes_one_line() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    assert_eq!(
        inboxes.check(&stand_in.target()).await,
        Ok(SessionFacts::default())
    );
    stand_in.assert_nobody_connected();

    let text = "[combine events] 1 event\n\"quoted\" \u{7}";
    assert_eq!(
        inboxes.deliver(&stand_in.target(), text).await,
        InboxOutcome::Written
    );
    let bytes = stand_in.received();
    let expected = format!(
        "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":{}}}}}\n",
        Value::from(text)
    );
    assert_eq!(String::from_utf8(bytes).unwrap(), expected);
    stand_in.assert_nobody_connected();
}

#[tokio::test]
async fn no_foreground_is_unproven() {
    let stand_in = StandIn::new();
    let to = InboxTarget {
        foreground: None,
        ..stand_in.target()
    };
    let why = NoInbox::Unproven("no_foreground");
    assert_refused(&stand_in, &stand_in.inboxes(), &to, why, "no foreground").await;
}

#[tokio::test]
async fn bad_session_files_are_unproven() {
    let stand_in = StandIn::new();
    let path = stand_in.session_path();
    let good = stand_in.session().to_string();
    let elsewhere = stand_in.dir.path().join("elsewhere.json");
    fs::write(&elsewhere, &good).unwrap();
    let why = NoInbox::Unproven("session_file");
    let padded = |length: usize| format!("{good}{}", " ".repeat(length - good.len()));

    fs::write(&path, padded(64 * 1024)).unwrap();
    assert_eq!(
        stand_in.inboxes().check(&stand_in.target()).await,
        Ok(SessionFacts::default()),
        "64 KiB is allowed"
    );

    let cases: [Case; 6] = [
        ("missing", Box::new(|| {})),
        (
            "a symlink",
            Box::new(|| std::os::unix::fs::symlink(&elsewhere, &path).unwrap()),
        ),
        (
            "over 64 KiB",
            Box::new(|| fs::write(&path, padded(64 * 1024 + 1)).unwrap()),
        ),
        ("a folder", Box::new(|| fs::create_dir(&path).unwrap())),
        (
            "a pipe",
            Box::new(|| {
                let made = Command::new("/usr/bin/mkfifo").arg(&path).status();
                assert!(made.unwrap().success());
            }),
        ),
        ("not JSON", Box::new(|| fs::write(&path, "{").unwrap())),
    ];
    for (case, make) in &cases {
        if path.is_dir() {
            fs::remove_dir(&path).unwrap();
        } else {
            let _ = fs::remove_file(&path);
        }
        make();
        let started = Instant::now();
        let to = stand_in.target();
        assert_refused(&stand_in, &stand_in.inboxes(), &to, why, case).await;
        assert!(started.elapsed() < HUNG, "{case}");
    }

    fs::remove_file(&path).unwrap();
    fs::write(&path, &good).unwrap();
    let (own, _other) = tokio::net::UnixStream::pair().unwrap();
    let other_user = own.peer_cred().unwrap().uid() + 1;
    let inboxes = stand_in.inboxes().as_user(other_user);
    let to = stand_in.target();
    assert_refused(&stand_in, &inboxes, &to, why, "another owner").await;
}

#[tokio::test]
async fn unknown_protocol_or_pid() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    let to = stand_in.target();
    for (field, value, why) in [
        ("peerProtocol", json!(2), "protocol"),
        ("peerProtocol", Value::Null, "protocol"),
        ("pid", json!(stand_in.pid + 1), "pid"),
    ] {
        let mut session = stand_in.session();
        session[field] = value.clone();
        stand_in.write_session(&session);
        let case = format!("{field}: {value}");
        assert_refused(&stand_in, &inboxes, &to, NoInbox::Unproven(why), &case).await;
    }
    for path in [
        Value::Null,
        json!("in.sock"),
        json!(format!("/tmp/{}", "x".repeat(99))),
    ] {
        let mut session = stand_in.session();
        session["messagingSocketPath"] = path.clone();
        stand_in.write_session(&session);
        let why = NoInbox::Unproven("socket_path");
        assert_refused(&stand_in, &inboxes, &to, why, &path.to_string()).await;
    }

    let mut without_pid = stand_in.session();
    without_pid.as_object_mut().unwrap().remove("pid");
    stand_in.write_session(&without_pid);
    assert_eq!(inboxes.check(&to).await, Ok(SessionFacts::default()));
}

#[tokio::test]
async fn another_socket_is_another_session() {
    let stand_in = StandIn::new();
    let mut to = stand_in.target();
    to.session = AgentSession::ClaudeCode {
        socket: stand_in
            .dir
            .path()
            .join("nested.sock")
            .display()
            .to_string(),
    };
    let inboxes = stand_in.inboxes();
    assert_refused(&stand_in, &inboxes, &to, NoInbox::OtherSession, "nested").await;
}

#[tokio::test]
async fn bypass_flags_hold() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    for argv in [
        &["claude", "--dangerously-skip-permissions"][..],
        &["claude", "--permission-mode", "bypassPermissions"],
        &["claude", "--permission-mode=bypassPermissions", "-c"],
    ] {
        let to = stand_in.target_with(argv);
        let case = argv.join(" ");
        assert_refused(&stand_in, &inboxes, &to, NoInbox::HoldsMessages, &case).await;
    }
    for argv in [
        &["claude", "--permission-mode", "plan"][..],
        &[
            "claude",
            "--permission-mode=acceptEdits",
            "bypassPermissions",
        ],
    ] {
        assert_eq!(
            inboxes.check(&stand_in.target_with(argv)).await,
            Ok(SessionFacts::default()),
            "{argv:?}"
        );
    }
}

#[tokio::test]
async fn another_session_wins_over_bypass() {
    let stand_in = StandIn::new();
    let mut to = stand_in.target_with(&["claude", "--dangerously-skip-permissions"]);
    to.session = AgentSession::ClaudeCode {
        socket: stand_in
            .dir
            .path()
            .join("nested.sock")
            .display()
            .to_string(),
    };
    let inboxes = stand_in.inboxes();
    assert_refused(&stand_in, &inboxes, &to, NoInbox::OtherSession, "both").await;
}

#[tokio::test]
async fn wrong_peer_gets_nothing() {
    let mut stand_in = StandIn::new();
    // The terminal's process is another one than the socket's listener.
    stand_in.pid += 1;
    stand_in.write_session(&stand_in.session());
    let inboxes = stand_in.inboxes();
    let to = stand_in.target();
    assert_eq!(inboxes.check(&to).await, Ok(SessionFacts::default()));
    assert_eq!(
        inboxes.deliver(&to, "hello").await,
        InboxOutcome::NotDelivered(NoInbox::Unproven("peer"))
    );
    assert_eq!(stand_in.received(), b"");
}

#[tokio::test]
async fn another_users_listener_gets_nothing() {
    let stand_in = StandIn::new();
    let (own, _other) = tokio::net::UnixStream::pair().unwrap();
    let inboxes = stand_in
        .inboxes()
        .expect_peer_uid(own.peer_cred().unwrap().uid() + 1);
    assert_eq!(
        inboxes.deliver(&stand_in.target(), "hello").await,
        InboxOutcome::NotDelivered(NoInbox::Unproven("peer"))
    );
    assert_eq!(stand_in.received(), b"");
}

#[tokio::test]
async fn a_hang_up_after_the_line_is_still_written() {
    let stand_in = StandIn::new();
    let listener = stand_in.listener.try_clone().unwrap();
    // The session takes the line and hangs up before the sender shuts its side.
    let inboxes = stand_in.inboxes().after_write(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        assert!(line.ends_with('\n'), "{line:?}");
    });
    assert_eq!(
        inboxes.deliver(&stand_in.target(), "hello").await,
        InboxOutcome::Written
    );
}

#[tokio::test]
async fn dead_socket_is_not_delivered() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    let to = stand_in.target();
    let refused = InboxOutcome::NotDelivered(NoInbox::Unavailable("connect"));
    // The file stays behind a listener that has gone: the connect is refused.
    drop(stand_in.listener);
    assert_eq!(inboxes.deliver(&to, "hello").await, refused);
    fs::remove_file(&stand_in.socket).unwrap();
    assert_eq!(inboxes.deliver(&to, "hello").await, refused);
}

#[tokio::test]
async fn first_write_error_is_not_delivered() {
    let stand_in = StandIn::new();
    let listener = stand_in.listener.try_clone().unwrap();
    // The session hangs up after the peer check, before a byte is written.
    let inboxes = stand_in
        .inboxes()
        .before_write(move || drop(listener.accept().unwrap()));
    assert_eq!(
        inboxes.deliver(&stand_in.target(), "hello").await,
        InboxOutcome::NotDelivered(NoInbox::Unavailable("write"))
    );
}

#[tokio::test]
async fn partial_write_is_unknown() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    // More than a socket holds unread.
    let text = "x".repeat(4 << 20);

    // A session that never reads can't hang the send.
    let started = Instant::now();
    assert_eq!(
        inboxes.deliver(&stand_in.target(), &text).await,
        InboxOutcome::Unknown
    );
    assert!(started.elapsed() < HUNG, "{:?}", started.elapsed());
    let (silent, _) = stand_in.listener.accept().unwrap();
    drop(silent);

    // A session that hangs up part way.
    let listener = stand_in.listener.try_clone().unwrap();
    let reader = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.read_exact(&mut [0; 16]).unwrap();
    });
    assert_eq!(
        inboxes.deliver(&stand_in.target(), &text).await,
        InboxOutcome::Unknown
    );
    reader.join().unwrap();
}

#[tokio::test]
async fn rereads_each_send() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    let to = stand_in.target();
    assert_eq!(inboxes.deliver(&to, "one").await, InboxOutcome::Written);
    stand_in.received();

    let mut session = stand_in.session();
    session["messagingSocketPath"] = json!(stand_in.dir.path().join("next.sock"));
    stand_in.write_session(&session);
    assert_eq!(
        inboxes.deliver(&to, "two").await,
        InboxOutcome::NotDelivered(NoInbox::OtherSession)
    );

    fs::remove_file(stand_in.session_path()).unwrap();
    assert_eq!(
        inboxes.deliver(&to, "three").await,
        InboxOutcome::NotDelivered(NoInbox::Unproven("session_file"))
    );
    stand_in.assert_nobody_connected();

    stand_in.write_session(&stand_in.session());
    assert_eq!(inboxes.deliver(&to, "four").await, InboxOutcome::Written);
    stand_in.received();
}

#[tokio::test]
async fn other_platforms_are_unavailable() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes().on_platform("linux");
    let to = stand_in.target();
    let why = NoInbox::Unavailable("platform");
    assert_refused(&stand_in, &inboxes, &to, why, "linux").await;
}
