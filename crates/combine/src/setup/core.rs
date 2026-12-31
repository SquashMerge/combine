//! Decides which herdr-core a setup uses: the one that is there, or the archive's. It asks a
//! program only for its version, and never starts, stops or changes a core.
//!
//! The rules about another core are the daemon's own (`combined`'s `start.rs` and `config.rs`):
//! with such a setting it starts no core, so a setup would leave a service that can't work.
//! `herdr_core_rules.json` in its test fixtures holds the cases both are tested with.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::ask::ask;
use super::daemon::{reach, Reached};
use super::files::{distinct, is_there};
use super::{Finding, Places};

const PROGRAM: &str = "herdr-core";
const PIN: &str = include_str!("../../../../tools/release/herdr-core.pin");
const MARK: &str = "combine-setup-environment";
/// launchd's own `PATH` for a service.
const SERVICE_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// The variables that decide where a herdr-core is and which core it runs.
const NAMES: [&str; 8] = [
    "PATH",
    "HOME",
    "HC_SOCKET",
    "HC_SESSION",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
];

/// Those of [`NAMES`] that are set and not empty.
type Vars = BTreeMap<&'static str, String>;

/// The herdr-core of a setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Core {
    /// The installed one at this path.
    Installed { path: PathBuf, version: String },
    /// None is there: the archive's gets installed.
    Bundled,
    /// It stops the setup.
    Stops(Vec<Finding>),
}

/// A herdr-core version; a prerelease is older than the release of the same numbers.
fn version(text: &str) -> Option<([u32; 3], bool)> {
    let mut parts = text.splitn(3, '.');
    let (major, minor, rest) = (parts.next()?, parts.next()?, parts.next()?);
    let suffix = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let patch = &rest[..rest.len() - suffix.len()];
    let number = |part: &str| part.parse::<u32>().ok();
    Some((
        [number(major)?, number(minor)?, number(patch)?],
        suffix.is_empty() || suffix.starts_with('+'),
    ))
}

fn pin(name: &str) -> &'static str {
    PIN.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        .expect("herdr-core.pin names it (tools/release/herdr_core.py checks it)")
}

fn minimum() -> &'static str {
    pin("minimum")
}

/// The version of the archive's herdr-core.
pub fn bundled_version() -> &'static str {
    pin("version")
}

/// Whether `text` is a version Combine can use.
pub fn new_enough(text: &str) -> bool {
    version(text).is_some_and(|found| Some(found) >= version(minimum()))
}

/// What in a `config.toml` of herdr-core moves its core, or may do so.
pub fn config_problem(text: &str) -> Option<&'static str> {
    let mut keys = text
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| Some(line.split_once('=')?.0.trim()));
    match keys.find(|key| *key == "socket" || key.starts_with(['"', '\'']))? {
        "socket" => Some("sets `socket`"),
        _ => Some("has a key in quotes, which may be `socket`"),
    }
}

fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The version the program at `path` reports, as in `hc 0.1.23`.
fn version_of(mac: &Places, path: &Path) -> Option<String> {
    #[cfg(feature = "test-support")]
    mac.refuse_outside(path);
    let answer = ask(path, None, &["--version"], &mac.env, &mac.home, mac.limit).ok()?;
    let line = answer
        .out
        .lines()
        .next()
        .filter(|_| answer.code == Some(0))?;
    line.split_whitespace().nth(1).map(str::to_owned)
}

/// The command that updates the herdr-core at `path`, as `combined` and `install-cli` name it.
fn update_command(path: &Path) -> Option<String> {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let real = real.to_string_lossy();
    if real.contains("/Cellar/") {
        Some("brew upgrade herdr-core".to_owned())
    } else if real.starts_with("/nix/store/") {
        None
    } else if real.contains("/mise/installs/") {
        Some("mise upgrade herdr-core".to_owned())
    } else {
        Some(format!("{} update", quoted(path)))
    }
}

/// `path` as one word for a shell.
pub fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+@".contains(c);
    if text.chars().all(plain) {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The user's login shell's variables, read as herdr-core reads them.
fn shell_vars(mac: &Places) -> Result<Vars, String> {
    let shell = mac.shell.to_string_lossy();
    if !mac.shell.is_absolute() {
        return Err("the login shell isn't known".to_owned());
    }
    let name = shell.rsplit('/').next().unwrap_or_default();
    let script = format!("echo {MARK}; exec /usr/bin/env");
    // csh and tcsh take `-l` only alone; a name with a dash makes them a login shell too.
    let dashed = format!("-{name}");
    let answer = match name {
        "csh" | "tcsh" => ask(
            &mac.shell,
            Some(&dashed),
            &["-c", &script],
            &mac.env,
            &mac.home,
            mac.limit,
        ),
        _ => ask(
            &mac.shell,
            None,
            &["-l", "-c", &script],
            &mac.env,
            &mac.home,
            mac.limit,
        ),
    }?;
    let after = answer
        .out
        .split_once(&format!("{MARK}\n"))
        .filter(|_| answer.code == Some(0))
        .map(|(_, after)| after);
    let vars: Vars = after
        .ok_or_else(|| format!("{shell} didn't give its environment"))?
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(_, value)| !value.is_empty())
        .filter_map(|(name, value)| {
            let name = NAMES.into_iter().find(|known| *known == name)?;
            Some((name, value.to_owned()))
        })
        .collect();
    if vars.contains_key("PATH") {
        Ok(vars)
    } else {
        Err(format!("{shell} gave no PATH"))
    }
}

/// The variables a service gets from launchd.
fn service_vars(mac: &Places) -> Result<Vars, String> {
    let mut vars = Vars::new();
    for name in NAMES {
        let args = ["getenv", name];
        let answer = ask(&mac.launchctl, None, &args, &mac.env, &mac.home, mac.limit)?;
        if answer.code != Some(0) {
            return Err(format!("launchctl can't say whether {name} is set"));
        }
        // An unset variable is an empty line or none.
        let value = answer.out.trim_end_matches('\n');
        if !value.is_empty() {
            vars.insert(name, value.to_owned());
        }
    }
    Ok(vars)
}

/// The settings in `vars` that select another core than the default one.
fn another_core(mac: &Places, vars: &Vars, whose: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut add = |text: String| found.push(Finding::new("other_core", text));
    for name in ["HC_SOCKET", "HC_SESSION"] {
        if vars.contains_key(name) {
            add(format!(
                "{name} is set {whose}, which selects another herdr-core"
            ));
        }
    }
    let state = vars.get("XDG_STATE_HOME").map(Path::new);
    if state.is_some_and(|state| state != mac.home.join(".local/state")) {
        add(format!(
            "XDG_STATE_HOME isn't ~/.local/state {whose}, which selects another herdr-core"
        ));
    }
    let config = vars
        .get("XDG_CONFIG_HOME")
        .map_or(".config", String::as_str);
    let config = mac.home.join(config).join("herdr-core/config.toml");
    let problem = match std::fs::read_to_string(&config) {
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => Some(format!("can't be read ({error})")),
        Ok(text) => config_problem(&text).map(str::to_owned),
    };
    if let Some(problem) = problem {
        add(format!(
            "{} {problem}, so herdr-core may use another socket",
            config.display()
        ));
    }
    found
}

/// Where the default core would listen by `vars`, with herdr-core's own state folder.
fn socket_of(mac: &Places, vars: &Vars) -> PathBuf {
    match vars.get("XDG_RUNTIME_DIR") {
        Some(run) => Path::new(run).join("herdr-core/default.sock"),
        None => mac
            .home
            .join(".local/state/herdr-core/default/default.sock"),
    }
}

/// Where the daemon's default core listens.
pub fn default_socket(mac: &Places) -> Result<PathBuf, String> {
    Ok(socket_of(mac, &service_vars(mac)?))
}

/// What in the services' variables keeps the daemon from the user's own core: another home
/// folder, or another socket than the one the terminals of the user's shell use.
fn out_of_reach(mac: &Places, shell: &Vars, service: &Vars) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut add = |text: String| found.push(Finding::new("other_core", text));
    if let Some(home) = service
        .get("HOME")
        .filter(|home| Path::new(home) != mac.home)
    {
        add(format!(
            "HOME is {home} for services (launchctl getenv), not your home folder"
        ));
    }
    let (theirs, ours) = (socket_of(mac, shell), socket_of(mac, service));
    if let Err(error) = crate::socket::short_socket("herdr-core's socket", ours.clone()) {
        add(format!("the daemon would refuse its herdr-core: {error}"));
    } else if theirs != ours {
        add(format!(
            "XDG_RUNTIME_DIR differs between your login shell and services (launchctl getenv): \
             your terminals' herdr-core listens at {}, and Combine would look at {} and not \
             show them",
            theirs.display(),
            ours.display()
        ));
    }
    found
}

/// Without a program anywhere: the archive's is installed only if nothing else hints at one.
fn none_found(mac: &Places, shell: &Vars, service: &Vars) -> Core {
    let mut found = Vec::new();
    let link = mac.bin().join(PROGRAM);
    if is_there(&link) {
        let text = format!("{} is there, but isn't a program", link.display());
        found.push(Finding::new("core_not_found", text));
    }
    let data = [shell, service].map(|vars| vars.get("XDG_DATA_HOME"));
    let data = data.into_iter().flatten().map(PathBuf::from);
    let dirs = [".local/state", ".local/share"].map(|dir| mac.home.join(dir));
    for dir in distinct(dirs.into_iter().chain(data).map(|dir| dir.join(PROGRAM))) {
        if is_there(&dir) {
            found.push(Finding::new(
                "core_not_found",
                format!(
                    "{} is there, but no herdr-core program was found",
                    dir.display()
                ),
            ));
        }
    }
    // The shell's is the same (`out_of_reach`).
    let socket = socket_of(mac, service);
    #[cfg(feature = "test-support")]
    mac.refuse_outside(&socket);
    match reach(&socket, mac.limit) {
        Reached::Nothing => {}
        Reached::Yes(_) => found.push(Finding::new(
            "core_not_found",
            format!(
                "a herdr-core runs at {}, but no herdr-core program was found",
                socket.display()
            ),
        )),
        Reached::Unclear(why) => found.push(Finding::new("core_not_found", why)),
    }
    if found.is_empty() {
        Core::Bundled
    } else {
        Core::Stops(found)
    }
}

/// The folders of a `PATH`.
fn dirs_of(path: &str) -> impl Iterator<Item = PathBuf> + '_ {
    std::env::split_paths(path)
}

/// The folders of the login shell's `PATH`.
pub fn shell_path(mac: &Places) -> Result<Vec<PathBuf>, String> {
    Ok(dirs_of(&shell_vars(mac)?["PATH"]).collect())
}

/// Finds the herdr-core of a setup. The other value is the login shell's `PATH` folders, where a
/// Combine may be too.
pub fn choose(mac: &Places) -> (Core, Vec<PathBuf>) {
    let unclear = |why: String| Core::Stops(vec![Finding::new("unclear", why)]);
    let shell = match shell_vars(mac) {
        Ok(vars) => vars,
        Err(why) => return (unclear(why), Vec::new()),
    };
    let on_path: Vec<PathBuf> = dirs_of(&shell["PATH"]).collect();
    let service = match service_vars(mac) {
        Ok(vars) => vars,
        Err(why) => return (unclear(why), on_path),
    };
    let mut others = another_core(mac, &shell, "in your login shell");
    for finding in another_core(mac, &service, "for services (launchctl getenv)") {
        // The same config.toml is named once.
        if !others.contains(&finding) {
            others.push(finding);
        }
    }
    others.extend(out_of_reach(mac, &shell, &service));
    if !others.is_empty() {
        return (Core::Stops(others), on_path);
    }

    // Where the daemon looks (`core_programs` in combined's wiring), then the shell's folders.
    let path = service.get("PATH").map_or(SERVICE_PATH, String::as_str);
    let own = [mac.home.join(".local/bin")];
    let looks = distinct(dirs_of(path).chain(own).chain(mac.shared_bins.clone()));
    let mut old = None;
    for path in looks.iter().map(|dir| dir.join(PROGRAM)) {
        if !is_program(&path) {
            continue;
        }
        match version_of(mac, &path) {
            Some(version) if new_enough(&version) => {
                return (Core::Installed { path, version }, on_path)
            }
            version => {
                old.get_or_insert((path, version));
            }
        }
    }
    let of_shell = distinct(on_path.iter().cloned())
        .into_iter()
        .map(|dir| dir.join(PROGRAM))
        .filter(|path| is_program(path));
    for path in of_shell {
        match version_of(mac, &path) {
            Some(version) if new_enough(&version) => {
                let link = mac.home.join(".local/bin").join(PROGRAM);
                let text = format!(
                    "{} is herdr-core {version}, but the background service doesn't look there",
                    path.display()
                );
                let mut command = format!("ln -s {} {}", quoted(&path), quoted(&link));
                if !is_there(&mac.bin()) {
                    command = format!("mkdir -p {} && {command}", quoted(&mac.bin()));
                }
                let command = (!is_there(&link)).then_some(command);
                let found = Finding::new("core_not_in_reach", text).with(command);
                return (Core::Stops(vec![found]), on_path);
            }
            version => {
                old.get_or_insert((path, version));
            }
        }
    }
    let Some((path, version)) = old else {
        return (none_found(mac, &shell, &service), on_path);
    };
    let at = path.display();
    let text = match &version {
        Some(version) => format!(
            "{at} is herdr-core {version}; Combine needs {} or newer",
            minimum()
        ),
        None => format!("{at} doesn't say its version"),
    };
    let command = version.is_some().then(|| update_command(&path)).flatten();
    let found = Finding::new("core_too_old", text).with(command);
    (Core::Stops(vec![found]), on_path)
}
