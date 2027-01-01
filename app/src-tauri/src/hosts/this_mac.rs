//! This Mac as a host of its own app: what adding it to `hosts.json` came to, and its name there.

use std::fs;
use std::path::{Path, PathBuf};

use combine_protocol::HostId;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::config::{same_file, HostConfig, Transport, MAX_NAME_CHARS};

const DATA_DIR: &str = "Library/Application Support/com.squashmerge.combined";

/// What `daemon.json` may say of the daemon's place. The rest of it is the daemon's.
#[derive(Default, Deserialize)]
struct DaemonConfig {
    socket: Option<PathBuf>,
    data_dir: Option<PathBuf>,
}

/// The daemon's `host.json`.
#[derive(Deserialize)]
struct HostFile {
    host_id: String,
}

/// Whether `host`, with the ID it is known by, is the Combine installed in `home`: it has the ID in
/// that daemon's data, or that daemon's socket. Another local socket can lead to another machine.
pub(super) fn is_own(home: &Path, host: &HostConfig, id: Option<&HostId>) -> bool {
    let config: DaemonConfig = read(&home.join(".config/combine/daemon.json")).unwrap_or_default();
    let data = config.data_dir.unwrap_or_else(|| home.join(DATA_DIR));
    let own: Option<HostFile> = read(&data.join("host.json"));
    if let (Some(own), Some(id)) = (own, id) {
        return own.host_id == id.0;
    }
    let socket = config.socket.unwrap_or_else(|| data.join("combined.sock"));
    matches!(&host.transport, Transport::Local { socket: at }
        if same_file(&at.to_string_lossy(), &socket.to_string_lossy()))
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// What adding this Mac came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThisMac {
    Added(HostConfig),
    /// It is in `hosts.json` already, by its socket or its host ID, connected or not. Nothing was
    /// written.
    Listed {
        name: String,
    },
    /// The entry with its socket records another host ID. Nothing was written.
    OtherId {
        name: String,
        recorded: HostId,
    },
}

/// The entries of `hosts.json` that a removal of this Mac's Combine takes out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entries {
    pub names: Vec<String>,
    /// Those with `ssh` and no host ID, which stay: nobody can tell whether one is this Mac.
    pub unsure: Vec<String>,
}

const NO_NAME: &str = "This Mac";

/// The computer's name, as System Settings shows it.
#[cfg(target_os = "macos")]
pub fn computer_name() -> String {
    // Only the name the Mac gives itself: nothing is looked up on the network.
    #[allow(deprecated)]
    let host = objc2_foundation::NSHost::currentHost();
    host.localizedName()
        .map_or_else(|| NO_NAME.to_owned(), |name| name.to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn computer_name() -> String {
    NO_NAME.to_owned()
}

/// A name `hosts.json` takes for the computer `computer`, and no entry has yet: at most 64
/// characters, with a number at its end if the plain one is taken.
pub(super) fn entry_name(computer: &str, taken: &[&str]) -> String {
    let clean: String = computer.chars().filter(|c| !c.is_control()).collect();
    let base = match clean.trim() {
        "" => NO_NAME,
        name => name,
    };
    let with_end = |end: &str| {
        let kept: String = base.chars().take(MAX_NAME_CHARS - end.len()).collect();
        format!("{}{end}", kept.trim_end())
    };
    std::iter::once(with_end(""))
        .chain((2u64..).map(|n| with_end(&format!(" {n}"))))
        .find(|name| !taken.contains(&name.as_str()))
        .expect("there is always another number")
}

#[cfg(test)]
mod tests {
    use combined::testing::ShortTempDir;

    use super::*;

    #[test]
    fn only_the_installed_combine_is_this_mac() {
        let (ours, other) = ("11111111-2222-4333-8444-555555555555", "another");
        let home = ShortTempDir::new();
        let home = home.path();
        let write = |path: &str, text: String| {
            let path = home.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let is_own = |transport: &Transport, id: Option<&str>| {
            let host = HostConfig {
                name: "a host".to_owned(),
                transport: transport.clone(),
                host_id: None,
            };
            is_own(home, &host, id.map(|id| HostId(id.to_owned())).as_ref())
        };
        let local = |socket: PathBuf| Transport::Local { socket };
        let forwarded = local(home.join("forwarded.sock"));
        let ssh = Transport::Ssh {
            destination: "mini".to_owned(),
            combined_path: "/opt/combined".to_owned(),
        };
        let usual = local(home.join(DATA_DIR).join("combined.sock"));
        assert!(is_own(&usual, None), "nothing else is known yet");
        assert!(!is_own(&forwarded, None));
        assert!(!is_own(&ssh, None));

        write(
            &format!("{DATA_DIR}/host.json"),
            format!(r#"{{"version":1,"host_id":"{ours}"}}"#),
        );
        for (transport, without) in [(&usual, true), (&forwarded, false), (&ssh, false)] {
            assert!(is_own(transport, Some(ours)));
            assert!(!is_own(transport, Some(other)));
            assert_eq!(is_own(transport, None), without);
        }

        // The daemon's own settings say where it is.
        let socket = home.join("own.sock").display().to_string();
        write(
            ".config/combine/daemon.json",
            format!(r#"{{"version":1,"socket":"{socket}","more":1}}"#),
        );
        assert!(is_own(&local(socket.into()), None));
        assert!(!is_own(&usual, None));
        let data = home.join("data").display().to_string();
        write(
            ".config/combine/daemon.json",
            format!(r#"{{"data_dir":"{data}"}}"#),
        );
        assert!(is_own(&local(home.join("data/combined.sock")), None));
        assert!(!is_own(&usual, None));
        write("data/host.json", format!(r#"{{"host_id":"{other}"}}"#));
        assert!(is_own(&ssh, Some(other)) && !is_own(&ssh, Some(ours)));
    }

    #[test]
    fn a_name_is_one_hosts_json_takes() {
        let long = "x".repeat(70);
        let taken = "x".repeat(64);
        for (computer, taken, name) in [
            ("Studio", &[][..], "Studio".to_owned()),
            ("Studio", &["Studio"], "Studio 2".to_owned()),
            ("Studio", &["Studio 2", "Studio"], "Studio 3".to_owned()),
            (" Stu\u{7}dio\n", &[], "Studio".to_owned()),
            ("", &[], NO_NAME.to_owned()),
            (" \n", &[NO_NAME], format!("{NO_NAME} 2")),
            (&long, &[], taken.clone()),
            (&long, &[&taken], format!("{} 2", "x".repeat(62))),
        ] {
            assert_eq!(entry_name(computer, taken), name);
        }
        // A cut right after a space leaves none at the end.
        let spaced = format!("{} yy", "é".repeat(63));
        assert_eq!(entry_name(&spaced, &[]), "é".repeat(63));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn this_computer_has_a_name() {
        assert!(!computer_name().trim().is_empty());
    }
}
