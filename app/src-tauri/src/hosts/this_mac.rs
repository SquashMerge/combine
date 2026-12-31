//! This Mac as a host of its own app: what adding it to `hosts.json` came to, and its name there.

use combine_protocol::HostId;

use super::config::{HostConfig, MAX_NAME_CHARS};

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
    use super::*;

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
