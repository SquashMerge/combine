//! What the shim's ancestry says about the caller. A shared service that runs the shim means the
//! terminal its environment names isn't the caller's own: one service runs the agents of many
//! terminals, and its MCP servers inherit the ID of whichever terminal first started it. The
//! nearest OpenCode server above the shim is the one that runs the caller's session.

use std::io;
use std::time::Duration;

/// The most ancestors the walk reads.
const MAX_STEPS: usize = 64;
/// How often the walk is made when a process on it can't be read, such as one that just ended.
const WALKS: usize = 3;
/// The time between two walks: the children of a process that ends get their new parent a moment
/// after it can't be read any more.
const PAUSE: Duration = Duration::from_millis(5);

/// What the system tells of the program a process runs.
pub enum Program {
    /// Its arguments, the program first.
    Args(Vec<String>),
    /// Only its name: it is another user's.
    Name(String),
}

/// Reads a process's parent and its program. `main.rs` hands it in, since it needs `unsafe`, which
/// the library forbids.
pub type ReadProcess = fn(u32) -> io::Result<(u32, Program)>;

/// What one ancestor is to the walk.
enum Step {
    /// The terminal core: nothing above it runs the shim.
    Core,
    /// `codex app-server`.
    CodexService,
    OpenCode(OpenCode),
    Other,
}

/// How an `opencode` process was started.
enum OpenCode {
    /// `serve --service`: the one server every terminal's OpenCode talks to.
    Service,
    /// `serve --stdio`: the private server of one `opencode --standalone`.
    Standalone,
    /// Any other `serve`.
    OtherServer,
    NotServing,
}

fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Whether `args` run the subcommand `wanted`: before it stand only options, each with a value or
/// without one. A word after any other, or after `--`, is a prompt or an argument of another
/// subcommand. Which options take a value isn't known here, since such a table would age with every
/// release: where it matters, as in `codex --search exec app-server`, the answer is yes, which
/// drops the claim and is the safe side.
fn runs(args: &[String], wanted: &str) -> bool {
    let mut after_option = false;
    for arg in args {
        if arg == wanted {
            return true;
        }
        let option = arg.starts_with('-');
        if arg == "--" || (!option && !after_option) {
            return false;
        }
        after_option = option && !arg.contains('=');
    }
    false
}

fn step(program: &Program) -> Step {
    let args = match program {
        Program::Args(args) => args,
        // How it was started is unknown, so it may be a service.
        Program::Name(name) => {
            return match name.as_str() {
                "hc" | "herdr-core" => Step::Core,
                "codex" => Step::CodexService,
                "opencode" | "opencode.exe" | "opencode2" => Step::OpenCode(OpenCode::OtherServer),
                _ => Step::Other,
            }
        }
    };
    // An interpreter or a shell stands for the script it runs.
    let at = match args.first().map(|arg| base_name(arg)) {
        Some("node" | "bun" | "sh" | "bash" | "zsh") => 1,
        _ => 0,
    };
    let Some((program, rest)) = args.get(at..).and_then(<[String]>::split_first) else {
        return Step::Other;
    };
    let has = |wanted: &str| rest.iter().any(|arg| arg == wanted);
    match base_name(program) {
        "hc" | "herdr-core" => Step::Core,
        "codex" if runs(rest, "app-server") => Step::CodexService,
        "opencode" | "opencode.exe" | "opencode2" => Step::OpenCode(if !runs(rest, "serve") {
            OpenCode::NotServing
        } else {
            match (has("--stdio"), has("--service")) {
                (true, false) => OpenCode::Standalone,
                (false, true) => OpenCode::Service,
                _ => OpenCode::OtherServer,
            }
        }),
        _ => Step::Other,
    }
}

/// What the walk tells the shim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ancestry {
    /// Whether the shim must leave its terminal claim out.
    pub drops_claim: bool,
    /// The OpenCode server that runs the caller, `opencode` for the shared service and
    /// `opencode --standalone` for a private one; `None` for any other or none.
    pub agent_program: Option<&'static str>,
}

/// What the processes from `parent` up say, ending before pid 1 and before the terminal core.
/// `shared` is set at a shared service, also when the walk then fails.
fn walk(
    parent: u32,
    read: &impl Fn(u32) -> io::Result<(u32, Program)>,
    shared: &mut bool,
) -> io::Result<Option<&'static str>> {
    let mut nearest = None;
    let mut pid = parent;
    for _ in 0..MAX_STEPS {
        if pid <= 1 {
            break;
        }
        let (parent, program) = read(pid)?;
        match step(&program) {
            Step::Core => break,
            Step::CodexService => *shared = true,
            Step::OpenCode(opencode) => {
                *shared |= matches!(opencode, OpenCode::Service | OpenCode::OtherServer);
                nearest.get_or_insert(opencode);
            }
            Step::Other => {}
        }
        pid = parent;
    }
    Ok(match nearest {
        Some(OpenCode::Service) => Some("opencode"),
        Some(OpenCode::Standalone) => Some("opencode --standalone"),
        Some(OpenCode::OtherServer | OpenCode::NotServing) | None => None,
    })
}

/// What the ancestry of the process says whose parent `parent` names, or `None` when it can't be
/// read. What one walk saw of a shared service holds for the next ones. A process gets another
/// parent only when its own has ended, and then nobody can tell any more what that was.
pub fn ancestry_of(
    parent: impl Fn() -> u32,
    read: impl Fn(u32) -> io::Result<(u32, Program)>,
) -> Option<Ancestry> {
    let first = parent();
    let mut shared = false;
    for again in 0..WALKS {
        if again > 0 {
            std::thread::sleep(PAUSE);
        }
        let mut shared_now = false;
        let walked = walk(first, &read, &mut shared_now);
        if parent() != first {
            return None;
        }
        // A walk that misses a service seen before doesn't know who runs the caller.
        let missed = shared && !shared_now;
        shared |= shared_now;
        if let Ok(agent_program) = walked {
            return Some(Ancestry {
                drops_claim: shared,
                agent_program: agent_program.filter(|_| !missed),
            });
        }
    }
    None
}

/// What this shim's own ancestry says.
pub fn ancestry(read: ReadProcess) -> Option<Ancestry> {
    ancestry_of(std::os::unix::process::parent_id, read)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_core_is_named_by_the_program_and_not_by_an_argument() {
        let core = "/Applications/Herdr Core.app/Contents/MacOS/herdr-core";
        let args = |args: &[&str]| Program::Args(args.iter().map(|arg| arg.to_string()).collect());
        assert!(matches!(step(&args(&[core, "server"])), Step::Core));
        let service = args(&["/x/bin/codex", "app-server", "--cd", core]);
        assert!(matches!(step(&service), Step::CodexService));
    }
}
