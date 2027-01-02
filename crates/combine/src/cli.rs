//! The command line: argument parsing and the `main` that runs it.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;

use combine_protocol::PROTOCOL_VERSION;

use crate::approvals::{self, mcp_discovery::Family, ApprovalsAction, McpAction, TtyConfirm};
use crate::setup::Task;
use crate::trust::{self, TrustAction};
use crate::{ancestry, host_files, plugins, relay, settings, setup, socket};

pub const USAGE: &str = "usage: combine mcp [--socket <path>] [--config <path>]
       combine approvals list [--config <path>]
       combine approvals approve <label> [--config <path>]
       combine approvals revoke <label> [--config <path>]
       combine approvals mcp list [--project <directory>] [--config <path>]
       combine approvals mcp approve <label> [--config <path>]
       combine approvals mcp approve <name> --proposal [--as <label>] [--from claude|opencode] [--project <directory>] [--config <path>]
       combine approvals mcp revoke <label> [--config <path>]
       combine approvals mcp approve-tool <label> <tool> [--config <path>]
       combine approvals mcp revoke-tool <label> <tool> [--config <path>]
       combine plugin install <dir> [--project <path>] [--config <path>] [--show-files]
       combine plugin uninstall <name> [--project <dir>] [--config <path>]
       combine plugin setup <github|jira|linear> [--config <daemon.json>] [--show-files]
       combine trust list [--project <path>] [--socket <path>] [--config <path>]
       combine trust approve <manifest hash> [--project <path>] [--socket <path>] [--config <path>]
       combine trust revoke <panel> [--project <path>] [--config <path>]
       combine setup plan [--update | --remove]
       combine setup run [--update | --remove] <plan ID> [--delete-archive]
       combine license
       combine --version";

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    Mcp {
        socket: Option<PathBuf>,
        config: Option<PathBuf>,
    },
    Approvals {
        action: ApprovalsAction,
        config: Option<PathBuf>,
    },
    PluginInstall {
        dir: PathBuf,
        project: Option<PathBuf>,
        config: Option<PathBuf>,
        show_files: bool,
    },
    PluginUninstall {
        name: String,
        project: Option<PathBuf>,
        config: Option<PathBuf>,
    },
    PluginSetup {
        starter: plugins::setup::Starter,
        config: Option<PathBuf>,
        show_files: bool,
    },
    /// The daemon's private command, left out of [`USAGE`].
    PluginHelper {
        config: PathBuf,
    },
    Trust {
        action: TrustAction,
        project: Option<PathBuf>,
        socket: Option<PathBuf>,
        config: Option<PathBuf>,
    },
    SetupPlan {
        task: Task,
    },
    SetupRun {
        task: Task,
        id: String,
        delete_archive: bool,
    },
    License,
    Version,
    Help,
}

/// Parses the arguments after the program name. The error is the reason, without the usage.
pub fn parse(args: Vec<OsString>) -> Result<Invocation, String> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Err("no subcommand".to_string());
    };
    match first.to_str() {
        Some("--version") => no_more(args, Invocation::Version),
        Some("help" | "--help") => no_more(args, Invocation::Help),
        Some("license") => no_more(args, Invocation::License),
        Some("setup") => match args.next() {
            Some(action) if action == "plan" => match args.next() {
                None => Ok(Invocation::SetupPlan { task: Task::SetUp }),
                Some(flag) => match task_of(&flag) {
                    Some(task) => no_more(args, Invocation::SetupPlan { task }),
                    None => Err(format!("unexpected argument {}", flag.to_string_lossy())),
                },
            },
            Some(action) if action == "run" => parse_setup_run(args),
            _ => Err("setup needs plan, or run <plan ID>".to_string()),
        },
        Some("mcp") => parse_mcp(args),
        Some("approvals") => parse_approvals(args),
        Some("plugin") => parse_plugin(args),
        Some("trust") => parse_trust(args),
        _ => Err(format!("unknown subcommand {}", first.to_string_lossy())),
    }
}

fn no_more(
    mut rest: impl Iterator<Item = OsString>,
    invocation: Invocation,
) -> Result<Invocation, String> {
    match rest.next() {
        None => Ok(invocation),
        Some(extra) => Err(format!("unexpected argument {}", extra.to_string_lossy())),
    }
}

/// The task a flag of `combine setup` names.
fn task_of(flag: &OsStr) -> Option<Task> {
    match flag.to_str() {
        Some("--update") => Some(Task::Update),
        Some("--remove") => Some(Task::Remove),
        _ => None,
    }
}

fn parse_setup_run(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let mut first = args.next();
    let task = first.as_deref().and_then(task_of);
    if task.is_some() {
        first = args.next();
    }
    let task = task.unwrap_or(Task::SetUp);
    let id = first
        .and_then(|id| id.into_string().ok())
        .filter(|id| trust::valid_hash(id))
        .ok_or("setup run needs the ID that setup plan gave")?;
    match args.next() {
        None => Ok(Invocation::SetupRun {
            task,
            id,
            delete_archive: false,
        }),
        Some(flag) if flag == "--delete-archive" => no_more(
            args,
            Invocation::SetupRun {
                task,
                id,
                delete_archive: true,
            },
        ),
        Some(extra) => Err(format!("unexpected argument {}", extra.to_string_lossy())),
    }
}

fn parse_mcp(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let mut socket = None;
    let mut config = None;
    while let Some(flag) = args.next() {
        let (slot, name) = match flag.to_str() {
            Some("--socket") => (&mut socket, "--socket"),
            Some("--config") => (&mut config, "--config"),
            _ => return Err(format!("unknown argument {}", flag.to_string_lossy())),
        };
        if slot.is_some() {
            return Err(format!("{name} was given twice"));
        }
        match args.next() {
            Some(value) => *slot = Some(PathBuf::from(value)),
            None => return Err(format!("{name} needs a value")),
        }
    }
    Ok(Invocation::Mcp { socket, config })
}

fn parse_approvals(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let Some(action) = args.next() else {
        return Err("approvals needs list, approve <label> or revoke <label>".to_string());
    };
    let action = action.to_string_lossy().into_owned();
    if action == "mcp" {
        return parse_mcp_approvals(args);
    }
    let takes_label = match action.as_str() {
        "list" => false,
        "approve" | "revoke" => true,
        other => return Err(format!("unknown approvals action {other}")),
    };
    let mut label: Option<String> = None;
    let mut config = None;
    while let Some(arg) = args.next() {
        if arg.to_str() == Some("--config") {
            if config.is_some() {
                return Err("--config was given twice".to_string());
            }
            match args.next() {
                Some(value) => config = Some(PathBuf::from(value)),
                None => return Err("--config needs a value".to_string()),
            }
        } else if takes_label && label.is_none() && !arg.to_string_lossy().starts_with("--") {
            let text = arg.to_string_lossy().into_owned();
            if !settings::valid_label(&text) {
                return Err(
                    "a label is 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"
                        .to_string(),
                );
            }
            label = Some(text);
        } else {
            return Err(format!("unexpected argument {}", arg.to_string_lossy()));
        }
    }
    let action = match (action.as_str(), label) {
        ("list", _) => ApprovalsAction::List,
        ("approve", Some(label)) => ApprovalsAction::Approve(label),
        ("revoke", Some(label)) => ApprovalsAction::Revoke(label),
        (name, None) => return Err(format!("{name} needs a label")),
        _ => unreachable!("the action was checked above"),
    };
    Ok(Invocation::Approvals { action, config })
}

fn parse_mcp_approvals(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let action = args
        .next()
        .and_then(|s| s.into_string().ok())
        .ok_or("approvals mcp needs an action")?;
    let count = match action.as_str() {
        "list" => 0,
        "approve" | "revoke" => 1,
        "approve-tool" | "revoke-tool" => 2,
        _ => return Err("unknown MCP approvals action".into()),
    };
    let mut positional = Vec::new();
    let (mut config, mut project, mut label, mut from) = (None, None, None, None);
    let (mut proposal, mut options) = (false, true);
    while let Some(arg) = args.next() {
        if options && arg == "--" {
            options = false;
            continue;
        }
        let flag = arg.to_str().ok_or("MCP arguments must be UTF-8")?;
        if options && flag.starts_with('-') {
            if flag == "--proposal" {
                if proposal {
                    return Err("--proposal was given twice".into());
                }
                proposal = true;
                continue;
            }
            if !["--config", "--project", "--as", "--from"].contains(&flag) {
                return Err("unexpected MCP approval option".into());
            }
            let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
            if value.to_str().is_some_and(|s| s.starts_with("--")) {
                return Err(format!("{flag} needs a value"));
            }
            match flag {
                "--config" | "--project" => {
                    let slot = if flag == "--config" {
                        &mut config
                    } else {
                        &mut project
                    };
                    if slot.is_some() {
                        return Err(format!("{flag} was given twice"));
                    }
                    *slot = Some(PathBuf::from(value));
                }
                "--as" => {
                    if label.is_some() {
                        return Err("--as was given twice".into());
                    }
                    let value = value.into_string().map_err(|_| "invalid --as label")?;
                    if !settings::valid_label(&value) {
                        return Err("invalid --as label".into());
                    }
                    label = Some(value);
                }
                "--from" => {
                    if from.is_some() {
                        return Err("--from was given twice".into());
                    }
                    from = Some(match value.to_str() {
                        Some("claude") => Family::Claude,
                        Some("opencode") => Family::Opencode,
                        _ => return Err("--from must be claude or opencode".into()),
                    });
                }
                _ => unreachable!(),
            }
        } else {
            if positional.len() >= count {
                return Err("extra MCP approval argument".into());
            }
            positional.push(flag.to_owned());
        }
    }
    if positional.len() != count {
        return Err("missing MCP approval argument".into());
    }
    if proposal && action != "approve"
        || (label.is_some() || from.is_some()) && !(action == "approve" && proposal)
        || project.is_some() && !(action == "list" || action == "approve" && proposal)
    {
        return Err("option is not applicable to this MCP action".into());
    }
    if count > 0 && !(action == "approve" && proposal) && !settings::valid_label(&positional[0]) {
        return Err("invalid MCP storage label".into());
    }
    if count == 2 && !settings::valid_mcp_tool(&positional[1]) {
        return Err("invalid MCP tool name".into());
    }
    let action = match action.as_str() {
        "list" => McpAction::List { project },
        "approve" => McpAction::Approve {
            name: positional.remove(0),
            proposal,
            label,
            from,
            project,
        },
        "revoke" => McpAction::Revoke(positional.remove(0)),
        "approve-tool" => McpAction::ApproveTool {
            label: positional.remove(0),
            tool: positional.remove(0),
        },
        "revoke-tool" => McpAction::RevokeTool {
            label: positional.remove(0),
            tool: positional.remove(0),
        },
        _ => unreachable!(),
    };
    Ok(Invocation::Approvals {
        action: ApprovalsAction::Mcp(action),
        config,
    })
}

fn parse_plugin(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let Some(action) = args.next() else {
        return Err(
            "plugin needs install <dir>, uninstall <name> or setup <github|jira|linear>"
                .to_string(),
        );
    };
    let install = match action.to_str() {
        Some("setup") => return parse_plugin_setup(args),
        Some("helper") => return parse_plugin_helper(args),
        Some("install") => true,
        Some("uninstall") => false,
        _ => {
            return Err(format!(
                "unknown plugin action {}",
                action.to_string_lossy()
            ))
        }
    };
    let mut target: Option<OsString> = None;
    let mut project = None;
    let mut config = None;
    let mut show_files = false;
    while let Some(arg) = args.next() {
        let slot = match arg.to_str() {
            Some("--project") => Some((&mut project, "--project")),
            Some("--config") => Some((&mut config, "--config")),
            _ => None,
        };
        if let Some((slot, name)) = slot {
            if slot.is_some() {
                return Err(format!("{name} was given twice"));
            }
            match args.next() {
                Some(value) => *slot = Some(PathBuf::from(value)),
                None => return Err(format!("{name} needs a value")),
            }
        } else if install && arg == "--show-files" {
            if show_files {
                return Err("--show-files was given twice".to_string());
            }
            show_files = true;
        } else if target.is_none() && !arg.to_string_lossy().starts_with("--") {
            target = Some(arg);
        } else {
            return Err(format!("unexpected argument {}", arg.to_string_lossy()));
        }
    }
    match target {
        Some(dir) if install => Ok(Invocation::PluginInstall {
            dir: PathBuf::from(dir),
            project,
            config,
            show_files,
        }),
        Some(name) => Ok(Invocation::PluginUninstall {
            name: name.to_string_lossy().into_owned(),
            project,
            config,
        }),
        None if install => Err("plugin needs install <dir>".to_string()),
        None => Err("plugin needs uninstall <name>".to_string()),
    }
}

fn parse_plugin_helper(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    match (args.next(), args.next()) {
        (Some(flag), Some(config)) if flag == "--config" => no_more(
            args,
            Invocation::PluginHelper {
                config: PathBuf::from(config),
            },
        ),
        _ => Err("plugin helper needs --config <path>".to_string()),
    }
}

fn parse_plugin_setup(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let mut starter = None;
    let mut config = None;
    let mut show_files = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config") if config.is_none() => {
                let value = args
                    .next()
                    .filter(|value| !value.to_string_lossy().starts_with("--"))
                    .ok_or("--config needs a value")?;
                config = Some(PathBuf::from(value));
            }
            Some("--show-files") if !show_files => show_files = true,
            Some("--config") => return Err("--config was given twice".into()),
            Some("--show-files") => return Err("--show-files was given twice".into()),
            Some(name) if starter.is_none() && !name.starts_with('-') => {
                starter = Some(
                    plugins::setup::Starter::named(name)
                        .ok_or("plugin setup needs github, jira or linear")?,
                );
            }
            _ => {
                return Err(format!(
                    "unexpected setup argument {}",
                    arg.to_string_lossy()
                ))
            }
        }
    }
    Ok(Invocation::PluginSetup {
        starter: starter.ok_or("plugin setup needs github, jira or linear")?,
        config,
        show_files,
    })
}

fn parse_trust(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let Some(action) = args.next() else {
        return Err("trust needs list or approve <manifest hash>".to_string());
    };
    let revokes = action == "revoke";
    let takes_hash = match action.to_str() {
        Some("list" | "revoke") => false,
        Some("approve") => true,
        _ => return Err(format!("unknown trust action {}", action.to_string_lossy())),
    };
    let mut hash: Option<String> = None;
    let mut panel: Option<String> = None;
    let mut project = None;
    let mut socket = None;
    let mut config = None;
    while let Some(arg) = args.next() {
        let slot = match arg.to_str() {
            Some("--project") => Some((&mut project, "--project")),
            Some("--socket") => Some((&mut socket, "--socket")),
            Some("--config") => Some((&mut config, "--config")),
            _ => None,
        };
        if let Some((slot, name)) = slot {
            if slot.is_some() {
                return Err(format!("{name} was given twice"));
            }
            match args.next() {
                Some(value) => *slot = Some(PathBuf::from(value)),
                None => return Err(format!("{name} needs a value")),
            }
        } else if revokes && panel.is_none() && !arg.to_string_lossy().starts_with("--") {
            let text = arg.to_str().filter(|text| !text.is_empty());
            panel = Some(text.ok_or("a panel ID is text")?.to_owned());
        } else if takes_hash && hash.is_none() && !arg.to_string_lossy().starts_with("--") {
            let text = arg.to_string_lossy().into_owned();
            if !trust::valid_hash(&text) {
                return Err("a manifest hash is 64 lowercase hex digits".to_string());
            }
            hash = Some(text);
        } else {
            return Err(format!("unexpected argument {}", arg.to_string_lossy()));
        }
    }
    let action = match (takes_hash, hash) {
        _ if revokes => {
            if socket.is_some() {
                return Err("trust revoke takes no --socket".to_string());
            }
            TrustAction::Revoke(panel.ok_or("trust revoke needs the ID of a web page's panel")?)
        }
        (false, _) => TrustAction::List,
        (true, Some(hash)) => TrustAction::Approve(hash),
        (true, None) => return Err("trust needs list or approve <manifest hash>".to_string()),
    };
    Ok(Invocation::Trust {
        action,
        project,
        socket,
        config,
    })
}

/// The `LICENSE` of every release archive, which `install-cli` doesn't install, and where the
/// notices are, which at 2 MB aren't worth compiling in.
const LICENSE: &str = concat!(
    include_str!("../../../LICENSE"),
    "\nThird-party notices: THIRD-PARTY-NOTICES.txt in the release archive, or About Combine in the app.\n"
);

/// Prints the whole text. A reader that has seen enough (`head`, a pager) is no failure.
fn print_text(text: &str) -> ExitCode {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            eprintln!("combine: could not print it: {error}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

fn usage_error(reason: &str) -> ExitCode {
    eprintln!("combine: {reason}");
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// Runs the command line. `combine mcp` never returns: it ends the process itself.
/// `peer_pid` says which process is at the other end of a connection, `program_of` which file a
/// process runs, and `parent_and_program` who started a process and which program it is.
pub fn main(
    peer_pid: fn(&UnixStream) -> io::Result<u32>,
    program_of: fn(u32) -> io::Result<PathBuf>,
    parent_and_program: ancestry::ReadProcess,
) -> ExitCode {
    let invocation = match parse(std::env::args_os().skip(1).collect()) {
        Ok(invocation) => invocation,
        Err(reason) => return usage_error(&reason),
    };
    match invocation {
        Invocation::Version => {
            println!(
                "combine {} (protocol {PROTOCOL_VERSION})",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::SUCCESS
        }
        Invocation::SetupPlan { task } => ExitCode::from(setup::run_plan(
            setup::Places::of_this_mac(peer_pid, program_of),
            task,
            &mut std::io::stdout().lock(),
        )),
        Invocation::SetupRun {
            task,
            id,
            delete_archive: delete,
        } => {
            let mac = setup::Places::of_this_mac(peer_pid, program_of);
            let out = &mut io::stdout().lock();
            ExitCode::from(match task {
                Task::SetUp => setup::run::run(mac, &id, delete, out),
                Task::Update => setup::run::run_update(mac, &id, delete, out),
                Task::Remove => {
                    setup::run::run_remove(mac, &id, delete, &mut io::stdin().lock(), out)
                }
            })
        }
        Invocation::License => print_text(LICENSE),
        Invocation::Help => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Invocation::Approvals { action, config } => {
            let path = match approvals::settings_path(config, home().as_deref()) {
                Ok(path) => path,
                Err(reason) => return usage_error(&reason),
            };
            ExitCode::from(approvals::run(
                &action,
                &path,
                &mut TtyConfirm,
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            ))
        }
        Invocation::PluginInstall {
            dir,
            project,
            config,
            show_files,
        } => {
            let trust_dir = match plugins::trust_dir_path(config, home().as_deref()) {
                Ok(path) => path,
                Err(reason) => return usage_error(&reason),
            };
            ExitCode::from(plugins::run(
                &dir,
                project.as_deref(),
                &trust_dir,
                show_files,
                &mut TtyConfirm,
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            ))
        }
        Invocation::PluginUninstall {
            name,
            project,
            config,
        } => {
            let trust_dir = match plugins::trust_dir_path(config, home().as_deref()) {
                Ok(path) => path,
                Err(reason) => return usage_error(&reason),
            };
            ExitCode::from(plugins::uninstall::run(
                &name,
                project.as_deref(),
                &trust_dir,
                &mut TtyConfirm,
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            ))
        }
        Invocation::PluginSetup {
            starter,
            config,
            show_files,
        } => {
            let trust_dir = match plugins::trust_dir_path(config, home().as_deref()) {
                Ok(path) => path,
                Err(reason) => return usage_error(&reason),
            };
            ExitCode::from(plugins::setup::run(
                starter,
                &trust_dir,
                show_files,
                &mut TtyConfirm,
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            ))
        }
        Invocation::PluginHelper { config } => {
            // A panic's message could quote a file; the daemon reads no reply as no answer.
            std::panic::set_hook(Box::new(|_| {}));
            let trust_dir = host_files::parent_dir(&config);
            ExitCode::from(plugins::helper::run(
                trust_dir,
                &mut std::io::stdin().lock(),
                &mut std::io::stdout().lock(),
            ))
        }
        Invocation::Trust {
            action,
            project,
            socket: flag,
            config,
        } => {
            let home = home();
            let trust_dir = match plugins::trust_dir_path(config.clone(), home.as_deref()) {
                Ok(path) => path,
                Err(reason) => return usage_error(&reason),
            };
            let socket = match find_socket(flag, config, home.as_deref()) {
                Ok(socket) => socket,
                Err(e) => return usage_error(&e.to_string()),
            };
            ExitCode::from(trust::run(
                &action,
                project.as_deref(),
                &socket,
                &trust_dir,
                &mut TtyConfirm,
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            ))
        }
        Invocation::Mcp {
            socket: flag,
            config,
        } => {
            let home = home();
            let socket = match find_socket(flag, config, home.as_deref()) {
                Ok(socket) => socket,
                Err(e) => return usage_error(&e.to_string()),
            };
            relay::run(&socket, relay::caller_from_env(parent_and_program))
        }
    }
}

fn find_socket(
    flag: Option<PathBuf>,
    config: Option<PathBuf>,
    home: Option<&std::path::Path>,
) -> Result<PathBuf, socket::SocketError> {
    let config = if flag.is_some() {
        None
    } else if let Some(path) = config {
        socket::load_config(&path, true)?
    } else if let Some(path) = socket::default_config_path(home) {
        socket::load_config(&path, false)?
    } else {
        None
    };
    socket::daemon_socket(flag, config.as_ref(), home)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn mcp(socket: Option<&str>, config: Option<&str>) -> Result<Invocation, String> {
        Ok(Invocation::Mcp {
            socket: socket.map(PathBuf::from),
            config: config.map(PathBuf::from),
        })
    }

    fn approvals(action: ApprovalsAction, config: Option<&str>) -> Result<Invocation, String> {
        Ok(Invocation::Approvals {
            action,
            config: config.map(PathBuf::from),
        })
    }

    fn plugin_install(
        dir: &str,
        project: Option<&str>,
        config: Option<&str>,
    ) -> Result<Invocation, String> {
        Ok(Invocation::PluginInstall {
            dir: PathBuf::from(dir),
            project: project.map(PathBuf::from),
            config: config.map(PathBuf::from),
            show_files: false,
        })
    }

    fn plugin_uninstall(
        name: &str,
        project: Option<&str>,
        config: Option<&str>,
    ) -> Result<Invocation, String> {
        Ok(Invocation::PluginUninstall {
            name: name.into(),
            project: project.map(PathBuf::from),
            config: config.map(PathBuf::from),
        })
    }

    fn trust_invocation(
        action: TrustAction,
        project: Option<&str>,
        socket: Option<&str>,
        config: Option<&str>,
    ) -> Result<Invocation, String> {
        Ok(Invocation::Trust {
            action,
            project: project.map(PathBuf::from),
            socket: socket.map(PathBuf::from),
            config: config.map(PathBuf::from),
        })
    }

    #[test]
    fn the_parse_table() {
        let hash = "ab".repeat(32);
        let table: Vec<(Vec<&str>, Result<Invocation, String>)> =
            vec![
            (vec!["mcp"], mcp(None, None)),
            (vec!["mcp", "--socket", "/a"], mcp(Some("/a"), None)),
            (vec!["mcp", "--config", "/c"], mcp(None, Some("/c"))),
            (
                vec!["mcp", "--config", "/c", "--socket", "/a"],
                mcp(Some("/a"), Some("/c")),
            ),
            (vec!["--version"], Ok(Invocation::Version)),
            (vec!["license"], Ok(Invocation::License)),
            (
                vec!["license", "--all"],
                Err("unexpected argument --all".into()),
            ),
            (vec!["help"], Ok(Invocation::Help)),
            (vec!["--help"], Ok(Invocation::Help)),
            (vec![], Err("no subcommand".into())),
            (vec!["serve"], Err("unknown subcommand serve".into())),
            (
                vec!["mcp", "--socket", "/a", "--socket", "/b"],
                Err("--socket was given twice".into()),
            ),
            (
                vec!["mcp", "--config", "/a", "--config", "/b"],
                Err("--config was given twice".into()),
            ),
            (
                vec!["mcp", "--socket"],
                Err("--socket needs a value".into()),
            ),
            (
                vec!["mcp", "--bogus"],
                Err("unknown argument --bogus".into()),
            ),
            (vec!["mcp", "/a"], Err("unknown argument /a".into())),
            (vec!["--version", "x"], Err("unexpected argument x".into())),
            (
                vec!["approvals", "list"],
                approvals(ApprovalsAction::List, None),
            ),
            (
                vec!["approvals", "list", "--config", "/c/daemon.json"],
                approvals(ApprovalsAction::List, Some("/c/daemon.json")),
            ),
            (
                vec!["approvals", "approve", "gh-prs"],
                approvals(ApprovalsAction::Approve("gh-prs".into()), None),
            ),
            (
                vec!["approvals", "--config", "/c", "revoke"],
                Err("unknown approvals action --config".into()),
            ),
            (
                vec!["approvals", "revoke", "--config", "/c", "date"],
                approvals(ApprovalsAction::Revoke("date".into()), Some("/c")),
            ),
            (
                vec!["approvals"],
                Err("approvals needs list, approve <label> or revoke <label>".into()),
            ),
            (
                vec!["approvals", "grant", "x"],
                Err("unknown approvals action grant".into()),
            ),
            (
                vec!["approvals", "approve"],
                Err("approve needs a label".into()),
            ),
            (
                vec!["approvals", "revoke", "--config", "/c"],
                Err("revoke needs a label".into()),
            ),
            (
                vec!["approvals", "approve", "Bad_Label"],
                Err(
                    "a label is 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"
                        .into(),
                ),
            ),
            (
                vec!["approvals", "list", "extra"],
                Err("unexpected argument extra".into()),
            ),
            (
                vec!["approvals", "approve", "a", "b"],
                Err("unexpected argument b".into()),
            ),
            (
                vec!["approvals", "list", "--bogus"],
                Err("unexpected argument --bogus".into()),
            ),
            (
                vec!["approvals", "list", "--config", "/a", "--config", "/b"],
                Err("--config was given twice".into()),
            ),
            (
                vec!["approvals", "list", "--config"],
                Err("--config needs a value".into()),
            ),
            (
                vec!["plugin"],
                Err(
                    "plugin needs install <dir>, uninstall <name> or setup <github|jira|linear>"
                        .into(),
                ),
            ),
            (
                vec!["plugin", "install"],
                Err("plugin needs install <dir>".into()),
            ),
            (
                vec!["plugin", "install", "--project", "/p"],
                Err("plugin needs install <dir>".into()),
            ),
            (
                vec!["plugin", "remove", "x"],
                Err("unknown plugin action remove".into()),
            ),
            (
                vec!["plugin", "install", "./jira"],
                plugin_install("./jira", None, None),
            ),
            (
                vec![
                    "plugin", "install", "--config", "/c/daemon.json", "./jira", "--project",
                    "/p",
                ],
                plugin_install("./jira", Some("/p"), Some("/c/daemon.json")),
            ),
            (
                vec!["plugin", "install", "--show-files", "./jira"],
                Ok(Invocation::PluginInstall {
                    dir: "./jira".into(),
                    project: None,
                    config: None,
                    show_files: true,
                }),
            ),
            (
                vec!["plugin", "install", "a", "--show-files", "--show-files"],
                Err("--show-files was given twice".into()),
            ),
            (
                vec!["plugin", "uninstall", "jira"],
                plugin_uninstall("jira", None, None),
            ),
            (
                vec!["plugin", "helper", "--config", "/c/daemon.json"],
                Ok(Invocation::PluginHelper {
                    config: PathBuf::from("/c/daemon.json"),
                }),
            ),
            (
                vec!["plugin", "helper"],
                Err("plugin helper needs --config <path>".into()),
            ),
            (
                vec!["plugin", "helper", "--config", "/c", "x"],
                Err("unexpected argument x".into()),
            ),
            (
                vec![
                    "plugin", "uninstall", "--config", "/c/daemon.json", "jira", "--project",
                    "/p",
                ],
                plugin_uninstall("jira", Some("/p"), Some("/c/daemon.json")),
            ),
            (
                vec!["plugin", "uninstall"],
                Err("plugin needs uninstall <name>".into()),
            ),
            (
                vec!["plugin", "uninstall", "jira", "--show-files"],
                Err("unexpected argument --show-files".into()),
            ),
            (
                vec!["plugin", "uninstall", "a", "b"],
                Err("unexpected argument b".into()),
            ),
            (
                vec!["plugin", "install", "a", "b"],
                Err("unexpected argument b".into()),
            ),
            (
                vec!["plugin", "install", "a", "--bogus"],
                Err("unexpected argument --bogus".into()),
            ),
            (
                vec!["plugin", "install", "a", "--project", "/p", "--project", "/q"],
                Err("--project was given twice".into()),
            ),
            (
                vec!["plugin", "install", "a", "--config", "/p", "--config", "/q"],
                Err("--config was given twice".into()),
            ),
            (
                vec!["plugin", "install", "a", "--project"],
                Err("--project needs a value".into()),
            ),
            (
                vec!["plugin", "install", "a", "--config"],
                Err("--config needs a value".into()),
            ),
            (
                vec!["setup", "plan"],
                Ok(Invocation::SetupPlan { task: Task::SetUp }),
            ),
            (
                vec!["setup", "plan", "--update"],
                Ok(Invocation::SetupPlan { task: Task::Update }),
            ),
            (
                vec!["setup", "plan", "--remove"],
                Ok(Invocation::SetupPlan { task: Task::Remove }),
            ),
            (
                vec!["setup", "plan", "--update", "--remove"],
                Err("unexpected argument --remove".into()),
            ),
            (
                vec!["setup", "run", "--remove", hash.as_str(), "--delete-archive"],
                Ok(Invocation::SetupRun {
                    task: Task::Remove,
                    id: hash.clone(),
                    delete_archive: true,
                }),
            ),
            (
                vec!["setup", "run", "--remove", "--update", hash.as_str()],
                Err("setup run needs the ID that setup plan gave".into()),
            ),
            (
                vec!["setup", "run", "--update", hash.as_str()],
                Ok(Invocation::SetupRun {
                    task: Task::Update,
                    id: hash.clone(),
                    delete_archive: false,
                }),
            ),
            (
                vec!["setup", "run", "--update"],
                Err("setup run needs the ID that setup plan gave".into()),
            ),
            (
                vec!["setup"],
                Err("setup needs plan, or run <plan ID>".into()),
            ),
            (
                vec!["setup", "run", hash.as_str()],
                Ok(Invocation::SetupRun {
                    task: Task::SetUp,
                    id: hash.clone(),
                    delete_archive: false,
                }),
            ),
            (
                vec!["setup", "run", hash.as_str(), "--delete-archive"],
                Ok(Invocation::SetupRun {
                    task: Task::SetUp,
                    id: hash.clone(),
                    delete_archive: true,
                }),
            ),
            (
                vec!["setup", "run"],
                Err("setup run needs the ID that setup plan gave".into()),
            ),
            (
                vec!["setup", "run", "--delete-archive"],
                Err("setup run needs the ID that setup plan gave".into()),
            ),
            (
                vec!["setup", "run", hash.as_str(), "--force"],
                Err("unexpected argument --force".into()),
            ),
            (
                vec!["setup", "plan", "x"],
                Err("unexpected argument x".into()),
            ),
            (
                vec!["trust"],
                Err("trust needs list or approve <manifest hash>".into()),
            ),
            (
                vec!["trust", "drop"],
                Err("unknown trust action drop".into()),
            ),
            (
                vec!["trust", "revoke"],
                Err("trust revoke needs the ID of a web page's panel".into()),
            ),
            (
                vec!["trust", "revoke", "map", "--project", "/p"],
                trust_invocation(TrustAction::Revoke("map".into()), Some("/p"), None, None),
            ),
            (
                vec!["trust", "revoke", "map", "docs"],
                Err("unexpected argument docs".into()),
            ),
            (
                vec!["trust", "revoke", "map", "--socket", "/s"],
                Err("trust revoke takes no --socket".into()),
            ),
            (
                vec!["trust", "approve"],
                Err("trust needs list or approve <manifest hash>".into()),
            ),
            (
                vec!["trust", "approve", "--project", "/p"],
                Err("trust needs list or approve <manifest hash>".into()),
            ),
            (
                vec!["trust", "approve", "ABC"],
                Err("a manifest hash is 64 lowercase hex digits".into()),
            ),
            (
                vec!["trust", "list"],
                trust_invocation(TrustAction::List, None, None, None),
            ),
            (
                vec![
                    "trust", "list", "--config", "/c/daemon.json", "--socket", "/s", "--project",
                    "/p",
                ],
                trust_invocation(TrustAction::List, Some("/p"), Some("/s"), Some("/c/daemon.json")),
            ),
            (
                vec!["trust", "approve", hash.as_str(), "--project", "/p"],
                trust_invocation(TrustAction::Approve(hash.clone()), Some("/p"), None, None),
            ),
            (
                vec!["trust", "list", hash.as_str()],
                Err(format!("unexpected argument {hash}")),
            ),
            (
                vec!["trust", "approve", hash.as_str(), "x"],
                Err("unexpected argument x".into()),
            ),
            (
                vec!["trust", "list", "--project", "/p", "--project", "/q"],
                Err("--project was given twice".into()),
            ),
            (
                vec!["trust", "list", "--socket", "/p", "--socket", "/q"],
                Err("--socket was given twice".into()),
            ),
            (
                vec!["trust", "list", "--config", "/p", "--config", "/q"],
                Err("--config was given twice".into()),
            ),
            (
                vec!["trust", "list", "--project"],
                Err("--project needs a value".into()),
            ),
            (
                vec!["trust", "list", "--socket"],
                Err("--socket needs a value".into()),
            ),
            (
                vec!["trust", "list", "--bogus"],
                Err("unexpected argument --bogus".into()),
            ),
        ];
        for (input, expected) in table {
            assert_eq!(parse(args(&input)), expected, "{input:?}");
        }
    }

    #[test]
    fn the_usage_names_every_form() {
        for form in [
            "combine mcp [--socket <path>] [--config <path>]",
            "combine approvals list [--config <path>]",
            "combine approvals approve <label> [--config <path>]",
            "combine approvals revoke <label> [--config <path>]",
            "combine plugin install <dir> [--project <path>] [--config <path>] [--show-files]",
            "combine plugin uninstall <name> [--project <dir>] [--config <path>]",
            "combine plugin setup <github|jira|linear> [--config <daemon.json>] [--show-files]",
            "combine trust list [--project <path>] [--socket <path>] [--config <path>]",
            "combine trust approve <manifest hash> [--project <path>] [--socket <path>] [--config <path>]",
            "combine trust revoke <panel> [--project <path>] [--config <path>]",
            "combine setup plan [--update | --remove]",
            "combine setup run [--update | --remove] <plan ID> [--delete-archive]",
            "combine license",
            "combine --version",
        ] {
            assert!(USAGE.contains(form), "{form}");
        }
        assert_eq!(USAGE.lines().count(), 20);
    }

    #[test]
    fn plugin_setup_parses_only_starters_and_its_two_flags() {
        use plugins::setup::Starter;
        for (name, starter) in [
            ("github", Starter::Github),
            ("jira", Starter::Jira),
            ("linear", Starter::Linear),
        ] {
            assert_eq!(
                parse(args(&[
                    "plugin",
                    "setup",
                    name,
                    "--config",
                    "/c/daemon.json",
                    "--show-files"
                ])),
                Ok(Invocation::PluginSetup {
                    starter,
                    config: Some("/c/daemon.json".into()),
                    show_files: true,
                }),
            );
        }
        for tail in [
            vec![],
            vec!["Linear"],
            vec!["./linear"],
            vec!["linear", "jira"],
            vec!["linear", "--project", "/p"],
            vec!["linear", "--yes"],
            vec!["linear", "--show-files", "--show-files"],
            vec!["linear", "--config", "--show-files"],
            vec!["linear", "--config", "/p", "--config", "/q"],
        ] {
            let mut command = vec!["plugin", "setup"];
            command.extend(tail);
            assert!(parse(args(&command)).is_err(), "{command:?}");
        }
    }
}
