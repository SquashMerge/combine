//! Which `git` runs, with what environment and settings, so that it starts nothing a
//! repository names.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The oldest git used.
pub(super) const OLDEST: (u32, u32) = (2, 38);
/// The oldest git that can be told not to fetch what a partial clone lacks.
pub(super) const OLDEST_FOR_PARTIAL: (u32, u32) = (2, 45);
/// The most filter and hook names turned off; a repository with more isn't read.
pub(super) const NAMES_MAX: usize = 200;

/// The places a git is looked for, never `PATH` or the project. `/usr/bin/git` of macOS isn't
/// one: without the Command Line Tools it opens Apple's install window.
pub fn default_programs() -> Vec<PathBuf> {
    let places: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/Library/Developer/CommandLineTools/usr/bin/git",
            "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
            "/opt/homebrew/bin/git",
            "/usr/local/bin/git",
        ]
    } else {
        &["/usr/bin/git", "/usr/local/bin/git"]
    };
    places.iter().map(PathBuf::from).collect()
}

#[derive(Debug, Clone)]
pub(super) struct Program {
    pub path: PathBuf,
    pub version: (u32, u32),
}

/// The version in `git version 2.54.0 (Apple Git-157)`.
pub(super) fn parse_version(output: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(output).ok()?;
    let mut parts = text.strip_prefix("git version ")?.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.split(' ').next()?.parse().ok()?;
    Some((major, minor))
}

/// The settings every command runs with, over every file of settings.
const PINNED: [(&str, &str); 13] = [
    ("core.fsmonitor", "false"),
    ("core.hooksPath", "/dev/null"),
    ("core.quotePath", "true"),
    ("core.bigFileThreshold", "2m"),
    ("core.untrackedCache", "false"),
    // Without it a private index still makes a shared file in `.git`.
    ("core.splitIndex", "false"),
    ("diff.orderFile", "/dev/null"),
    ("diff.suppressBlankEmpty", "false"),
    // Without it a file that was only touched is listed with no patch.
    ("diff.autoRefreshIndex", "true"),
    ("diff.renameLimit", "1000"),
    ("diff.algorithm", "myers"),
    ("diff.indentHeuristic", "true"),
    ("safe.bareRepository", "explicit"),
];

/// The settings that turn off what a repository or its user names: each filter and each hook.
/// Names are bytes: one read as text would be turned off under another name, and run.
#[derive(Debug, Default)]
pub(super) struct Overrides(Vec<(OsString, OsString)>);

impl Overrides {
    pub fn new(filters: &[Vec<u8>], hooks: &[Vec<u8>]) -> Overrides {
        let mut settings: Vec<(OsString, OsString)> = PINNED
            .iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        let mut off = |section: &str, name: &[u8], variable: &str, value: &str| {
            let key = [section.as_bytes(), name, variable.as_bytes()].join(&b'.');
            settings.push((OsString::from_vec(key), value.into()));
        };
        for name in filters {
            for variable in ["clean", "smudge", "process"] {
                off("filter", name, variable, "");
            }
            off("filter", name, "required", "false");
        }
        for name in hooks {
            off("hook", name, "enabled", "false");
        }
        Overrides(settings)
    }
}

/// What a command's environment is made of. Everything else is cleared.
pub(super) struct Environment<'a> {
    pub home: Option<&'a OsStr>,
    pub extra: &'a [(OsString, OsString)],
}

/// What a command that could write is given in place of the repository's own.
#[derive(Default, Clone, Copy)]
pub(super) struct Private<'a> {
    pub index: Option<&'a Path>,
    /// Where new objects go, and the repository's, which are only read.
    pub objects: Option<(&'a Path, &'a OsStr)>,
}

/// `program` in `folder`, ready to take its own arguments.
pub(super) fn command(
    program: &Path,
    folder: &Path,
    environment: &Environment<'_>,
    overrides: &Overrides,
    private: Private<'_>,
) -> Command {
    let mut command = Command::new(program);
    command
        .arg("--no-pager")
        .current_dir(folder)
        .env_clear()
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(home) = environment.home {
        command.env("HOME", home);
    }
    command.envs(environment.extra.iter().map(|(key, value)| (key, value)));
    command.env("GIT_CONFIG_COUNT", overrides.0.len().to_string());
    for (at, (key, value)) in overrides.0.iter().enumerate() {
        command.env(format!("GIT_CONFIG_KEY_{at}"), key);
        command.env(format!("GIT_CONFIG_VALUE_{at}"), value);
    }
    if let Some(index) = private.index {
        command.env("GIT_INDEX_FILE", index);
    }
    if let Some((own, repository)) = private.objects {
        command
            .env("GIT_OBJECT_DIRECTORY", own)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", repository);
    }
    command
}

/// `path` as one entry of `GIT_ALTERNATE_OBJECT_DIRECTORIES`, which is cut at `:` unless the
/// entry is quoted.
pub(super) fn quoted(path: &[u8]) -> OsString {
    let mut entry = vec![b'"'];
    for byte in path {
        if matches!(byte, b'"' | b'\\') {
            entry.push(b'\\');
        }
        entry.push(*byte);
    }
    entry.push(b'"');
    OsString::from_vec(entry)
}

/// `bytes` as the operating system's text.
pub(super) fn os(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_read_as_git_writes_it() {
        for (output, version) in [
            ("git version 2.54.0 (Apple Git-157)\n", Some((2, 54))),
            ("git version 2.38.1\n", Some((2, 38))),
            ("git version 2.45.0.windows.1\n", Some((2, 45))),
            ("git 2.45\n", None),
            ("", None),
        ] {
            assert_eq!(parse_version(output.as_bytes()), version, "{output:?}");
        }
    }
}
