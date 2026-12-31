//! A Mac with an older Combine, for its update and its removal.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use combine_cli::setup::update;
use combine_protocol::{
    daemon_handshake, read_message, write_message, BackendInfo, ClientMessage, DaemonMessage,
    HostId, Terminals, VersionMismatch, PROTOCOL_VERSION,
};
use combined::testing::write_executable;
use serde_json::{json, Value};

use super::{Mac, AGENT, DATA, HOST};

pub const NOTE: &str = "Library/Application Support/com.squashmerge.combine/update-unfinished.json";
pub const BIN: &str = ".local/bin";

/// A program that is older or newer than the archive's.
pub fn program(path: &Path, version: &str, protocol: u32) {
    let name = path.file_name().unwrap().to_str().unwrap();
    let answer = format!("{name} {version} (protocol {protocol})");
    write_executable(path, &format!("#!/bin/sh\necho '{answer}'\n"));
}

/// What a daemon says of itself: its protocol, and its version if that is this one.
#[derive(Clone)]
pub struct Says {
    pub protocol: u32,
    pub version: &'static str,
    pub host: &'static str,
}

pub const NEW: Says = Says {
    protocol: PROTOCOL_VERSION,
    version: "0.0.1",
    host: HOST,
};

pub fn answer(mut stream: UnixStream, says: &Says) -> Option<()> {
    let mut reader = stream.try_clone().ok()?;
    if says.protocol != PROTOCOL_VERSION {
        let _: Option<ClientMessage> = read_message(&mut reader).ok()?;
        let mismatch = VersionMismatch {
            client: PROTOCOL_VERSION,
            daemon: says.protocol,
        };
        write_message(&mut stream, &DaemonMessage::Error(mismatch.into())).ok()?;
        return Some(());
    }
    daemon_handshake(&mut reader, &mut stream, &HostId(says.host.into())).ok()?;
    let ClientMessage::WatchTerminals(watch) = read_message(&mut reader).ok()?? else {
        return None;
    };
    let list = Terminals {
        request: Some(watch.request),
        terminals: Vec::new(),
        spaces: Vec::new(),
        backend: BackendInfo {
            id: "stand-in".into(),
            instance: None,
            version: None,
        },
        daemon_version: Some(says.version.into()),
    };
    write_message(&mut stream, &DaemonMessage::Terminals(list)).ok()
}

/// A Mac with an older Combine, as a setup or the guide leaves it, whose service is loaded.
pub struct Old {
    pub mac: Mac,
    pub socket: PathBuf,
}

impl Old {
    /// Everything but a daemon that answers.
    pub fn silent(version: &str, protocol: u32) -> Old {
        let mut mac = Mac::new();
        for name in ["combined", "combine"] {
            fs::create_dir_all(mac.home(BIN)).unwrap();
            program(&mac.home(BIN).join(name), version, protocol);
        }
        let starters = format!("{BIN}/combine-starters");
        mac.write(&format!("{starters}/github/plugin.json"), "old");
        mac.places.starters = vec![update::tree_hash(&mac.home(&starters)).unwrap()];
        mac.write(AGENT, &mac.service_text());
        mac.herdr_core("h/.local/bin/herdr-core", "0.1.23");
        mac.write(&format!("{DATA}/host.json"), &host_file(HOST));
        mac.write(".config/combine/trust.json", "{}");
        mac.write("project/.workspace/layout.json", "{}");
        let data = fs::Permissions::from_mode(0o700);
        fs::set_permissions(mac.home(DATA), data).unwrap();
        let socket = mac.home(DATA).join("combined.sock");
        let old = Old { mac, socket };
        old.job(Some(100));
        old.on("kill", &old.starts(200));
        old
    }

    /// With its daemon, which the new one follows once launchd's stand-in started that.
    pub fn new(version: &'static str, protocol: u32) -> Old {
        let old = Old::silent(version, protocol);
        let says = Says {
            protocol,
            version,
            host: HOST,
        };
        old.listen(says, NEW);
        old
    }

    /// Answers as `before` until the job started again, and then as `after`.
    pub fn listen(&self, before: Says, after: Says) {
        let listener = UnixListener::bind(&self.socket).unwrap();
        self.mac.answer("serves", "100");
        let started = self.mac.scratch.path().join("a/started");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let says = if started.exists() { &after } else { &before };
                answer(stream.unwrap(), says);
            }
        });
    }

    pub fn job_text(&self, pid: Option<u32>) -> String {
        let text = include_str!("../fixtures/launchctl/macos-26-print-loaded.txt")
            .replace("/Users/runner", self.mac.places.home.to_str().unwrap());
        let line = pid.map_or(String::new(), |pid| format!("\tpid = {pid}\n"));
        assert!(text.contains("\tpid = 1445\n"));
        // As launchctl says it of a job without a process.
        let state = pid.map_or("\tstate = spawn scheduled\n", |_| "\tstate = running\n");
        text.replace("\tpid = 1445\n", &line)
            .replace("\tstate = running\n", state)
    }

    pub fn job(&self, pid: Option<u32>) {
        self.mac.answer("job", &self.job_text(pid));
    }

    /// What `launchctl` does when it is told to `kill` or `kickstart`.
    pub fn on(&self, verb: &str, script: &str) {
        self.mac.answer(&format!("on-{verb}"), script);
    }

    /// The script in which the job starts as `pid`.
    pub fn starts(&self, pid: u32) -> String {
        self.mac
            .answer(&format!("job-{pid}"), &self.job_text(Some(pid)));
        self.mac.answer(&format!("serves-{pid}"), &pid.to_string());
        format!("cat job-{pid} >job; cat serves-{pid} >serves; : >started\n")
    }

    /// What launchd was told to do.
    pub fn told(&self) -> Vec<String> {
        let verbs = ["kill", "kickstart", "bootstrap", "bootout"];
        let calls = self.mac.calls().into_iter().filter(|call| {
            verbs
                .iter()
                .any(|verb| call.starts_with(&format!("launchctl {verb} ")))
        });
        calls.collect()
    }

    pub fn note(&self, version: &str) {
        let text = json!({"version": version, "target": "aarch64-apple-darwin"});
        self.mac.write(NOTE, &text.to_string());
    }

    /// Puts one of the archive's files in place.
    pub fn put(&self, name: &str) {
        let (from, to) = (
            self.mac.places.release.join(name),
            self.mac.home(BIN).join(name),
        );
        if from.is_dir() {
            let _ = fs::remove_dir_all(&to);
        }
        let copied = std::process::Command::new("/bin/cp")
            .arg("-R")
            .args([&from, &to])
            .status();
        assert!(copied.unwrap().success());
    }
}

/// Whoever opens it to read waits for good.
pub fn pipe(at: &Path) {
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    let made = std::process::Command::new("/usr/bin/mkfifo")
        .arg(at)
        .status();
    assert!(made.unwrap().success());
}

pub fn host_file(id: &str) -> String {
    json!({"version": 1, "host_id": id}).to_string()
}

#[track_caller]
pub fn failed(said: &(u8, Vec<Value>), step: &str) -> String {
    let last = said.1.last().unwrap();
    assert_eq!(
        (said.0, &last["type"], &last["step"]),
        (1, &json!("failed"), &json!(step)),
        "{said:?}"
    );
    last["found"].to_string()
}

pub fn target(mac: &Mac) -> String {
    format!("gui/{}/com.squashmerge.combined", mac.places.uid)
}

/// Takes `left` lines and then ends the run by a panic, as a kill at that point would.
pub struct Dies(pub usize);

impl Write for Dies {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0 == 0 {
            panic!("killed");
        }
        self.0 -= 1;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
