# Running the Combine daemon

`combined` is the daemon: one per agent host, running as you. `SPEC.md`, "Hosts and connections" and "Persistence", is the design; this page is how to install and check it. You run the commands below yourself. To have the app set up a Mac instead, after you confirm it, see [Set up this Mac from the app](install.md#set-up-this-mac-from-the-app).

To install from a release, on macOS or Linux, follow [install.md](install.md); it also has the systemd user unit for Linux. This page builds from source on macOS.

## Paths

| Name | Path | Holds |
| --- | --- | --- |
| `<daemon config>` | `~/.config/combine/` | `daemon.json`, the start-up settings; `settings.json`, CLI and MCP sources and their approvals; `trust.json`, plugin installs, panel approvals, detail popups approved for every space, and the web pages that may load; `plugins/`, installed plugin files |
| `<daemon data>` | `~/Library/Application Support/com.squashmerge.combined/`, mode 0700 | `host.json`, `ids.json`, `combined.lock`, `combined.sock`, `combined.sock.lock`, `tracker.json` (the Tracker), `threads/` (requests and comments on panels), `scratch/` (scratch panels), `spaces/` (layouts of projects that can't be written) |
| `<daemon cache>` | `~/Library/Caches/com.squashmerge.combined/` | cached source data (later milestones) |
| log | `~/Library/Logs/combined.log` | stdout and stderr when run by launchd |

The daemon's socket is `<daemon data>/combined.sock`, mode 0600. A `hosts.json` entry for this machine uses that path as its `socket`.

## `daemon.json`

Optional. With no file at `~/.config/combine/daemon.json`, every default applies. In a file, `version` is required and every other field is optional. Paths must be absolute, and an unknown field, a missing or different `version`, bad JSON or a relative path stops the start with exit 2.

```json
{
  "version": 1,
  "backend": "herdr-core",
  "herdr_core_socket": "/Users/me/.local/state/herdr-core/default/default.sock",
  "data_dir": "/Users/me/Library/Application Support/com.squashmerge.combined",
  "socket": "/Users/me/Library/Application Support/com.squashmerge.combined/combined.sock"
}
```

| Field | Meaning | Default |
| --- | --- | --- |
| `backend` | `herdr-core`. `fake` exists only in builds with the `test-support` feature | `herdr-core` |
| `herdr_core_socket` | herdr-core's socket | `HC_SOCKET`, else `$XDG_RUNTIME_DIR/herdr-core/<session>.sock` (on Linux `/run/user/<uid>` stands in for an unset variable if that folder exists), else `${XDG_STATE_HOME:-$HOME/.local/state}/herdr-core/<session>/<session>.sock`, with `<session>` from `HC_SESSION` or `default` |
| `data_dir` | the `<daemon data>` directory | see Paths |
| `socket` | the daemon's socket | `<data_dir>/combined.sock` |

`combined serve --config <path>` reads another file; a missing file named that way stops the start. The flag also decides where `settings.json` is read: in the same directory as the `daemon.json` in use. `combine approvals` takes the same `--config` (SPEC.md, "CLI approvals" and "MCP approvals"). A socket path is at most 103 bytes.

## Before you install

- The release `combined` serves herdr-core, which is the default backend.
- `"backend": "fake"` exists only in `test-support` builds, and the release build refuses it.
- herdr-core 0.1.23 or newer must be installed for your user ([herdr-core](https://github.com/herdrdev/herdr-core)). The daemon starts it if it isn't running (Starting herdr-core, below).

## Install

From the repository root:

```sh
cargo build --release -p combined -p combine@0.3.0
install -m 0755 target/release/combined target/release/combine /opt/homebrew/bin/
mkdir -p /opt/homebrew/share/doc/combined
install -m 0644 LICENSE THIRD-PARTY-NOTICES.txt /opt/homebrew/share/doc/combined/
mkdir -p ~/Library/Logs
sed "s#__HOME__#$HOME#g" crates/combined/launchd/com.squashmerge.combined.plist \
  > ~/Library/LaunchAgents/com.squashmerge.combined.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.squashmerge.combined.plist
launchctl print gui/$(id -u)/com.squashmerge.combined
```

The plist runs `/opt/homebrew/bin/combined serve` at load and keeps it running (`RunAtLoad`, `KeepAlive`, `ThrottleInterval` 10). Change the path in the installed copy if you put the binary elsewhere.

The app's Plugins screen runs `combine` from the folder that holds the real `combined` file (after symlinks are followed), so install both there. A build from source like this has no `combine-starters/` folder beside them, so the screen can't offer the starter plugins; [install.md](install.md) installs them.

`combined` has third-party code compiled in (Pele, under its MIT notice and Lucide's ISC notice), so keep `LICENSE` and `THIRD-PARTY-NOTICES.txt` with it. If the binary goes elsewhere, put both files in that prefix's `share/doc/combined/`.

## Uninstall

```sh
launchctl bootout gui/$(id -u)/com.squashmerge.combined
rm ~/Library/LaunchAgents/com.squashmerge.combined.plist
rm /opt/homebrew/bin/combined /opt/homebrew/bin/combine
rm -r /opt/homebrew/share/doc/combined
```

These are the paths of Install, above. The app, its list of machines, your data and your agents' settings stay. For those, and for a Mac that was set up from the app, see [Remove Combine from a Mac](install.md#remove-combine-from-a-mac).

## Starting herdr-core

When `combined` starts and no core runs at the default core's socket, it starts one: for example after a reboot. The log then says `combined: started herdr-core with <program>`.

- **Which one:** only your default core. `combined` starts nothing with another socket in `herdr_core_socket`, with `HC_SOCKET` or `HC_SESSION` set, with an `XDG_STATE_HOME` other than `~/.local/state`, or when herdr-core's `config.toml` sets `socket` or has a key in quotes, which `combined` doesn't read. The log names the setting, and `combined` exits 3 until you start that core.
- **How:** it runs `herdr-core ls --json` once, for at most 60 s. herdr-core starts a stopped core for such a command by itself, with the environment of your login shell. So your terminals get your own `PATH`, and nothing from the service's plist or unit. A core that is just starting or being updated is waited for.
- **Which program:** the first `herdr-core` that is 0.1.23 or newer. An older one would give your terminals the service's environment, so with only such a one `combined` starts nothing, exits 3 and names the command that updates it.
- **Where it looks:** its own `PATH`, `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin` and `/home/linuxbrew/.linuxbrew/bin`. If yours is elsewhere, link it: `ln -s <path> ~/.local/bin/herdr-core`.
- **It never stops, restarts, updates or removes a core.**
- **To keep a core stopped,** stop the `combined` service first (`launchctl bootout gui/$(id -u)/com.squashmerge.combined`, or `systemctl --user stop combined.service`), then run `herdr-core server stop`. A `combined` that is running doesn't start the core again: it waits for it, and connects once you start it. But the next time `combined` itself starts, after a login, a reboot or an upgrade, it starts the core too: it can't tell a core you stopped from one that a reboot ended.

## Fail-fast and restarts

The daemon doesn't wait for a core that it doesn't start or can't start. If the socket is missing, or herdr-core doesn't answer `hello` (2 s to connect, 5 s for the answer), at start, or the backend's watch ends while running, `combined` exits 3 and, because of `KeepAlive`, launchd starts it again every 10 s. Clients reconnect and get `gap` for attachments the new process doesn't know.

A stop that isn't SIGTERM or SIGINT (SIGKILL, a crash, power loss) is handled like a crash: the OS releases both locks, the next start replaces the stale socket, and a layout change still inside its debounce is lost. SIGTERM and SIGINT are a clean shutdown (see Shutdown).

## Layouts

The daemon owns each space's layout. Clients watch a space and change it with `mutate_layout` (`SPEC.md`, "Wire protocol" and "Persistence").

- **File:** `<project>/.workspace/layout.json`, where `<project>` is the space's folder. A fresh space starts with one tile, `main`, holding the follow-active tab `.active-terminal`; nothing is written until the first change. The first write creates `.workspace/`, 500 ms to 2 s after the first accepted change, and a write that falls back never creates it. The daemon never overwrites a `layout.json` it can't parse; an invalid file shows an error in the client and the last good layout stays on screen.
- **Writes:** a change is written 500 ms after the latest one and at most 2 s after the first. A space switch, an unwatch, a client disconnect and a clean shutdown write at once, unless the file is invalid. A crash or SIGKILL loses a change still waiting.
- **Outside edits:** edit `layout.json` by hand or with `git` while the daemon runs and it reloads the file. If you edit a field the daemon has an unsaved change to, your edit wins and the daemon drops its change, and the client shows a notice.
- **Read-only projects:** if `.workspace/` can't be written, the layout is kept in `<daemon data>/spaces/<sha256 of the space's folder path>/layout.json` and the client marks the space read-only. That file then takes priority: delete it to go back to the project's `layout.json`. While it exists, edits to the project's file are ignored.
- **Symlinks:** the daemon refuses a symlink at `.workspace`, under it, or at `layout.json` or a `panel.json`; a template's `cwd` follows symlinks but must stay inside the project (SPEC.md, Terminal templates).

## Open-file limit and watching

macOS refuses to watch more than a twelfth of the soft open-file limit in paths per process, and launchd starts the daemon with a soft limit of 256. The daemon watches one path per space, its `.workspace/`, for every space in use (one that nothing has used for 10 minutes rests until its next use), so it raises its soft limit at start-up, before it watches anything, to the lesser of the hard limit and 10,240 (macOS refuses more). It never lowers a higher soft limit, and it logs the result once: `combined: open-file limit 10240 (hard unlimited), raised from 256`. If the raise fails, it logs why and carries on with the limit it has. The launchd plist sets no limit of its own.

If a space still can't be watched (the cap is reached, say), the daemon logs `combined: cannot watch <space>, so edits made outside Combine to its layout and panels are not seen until it can be: <error>`, once per distinct error. It tries again every 30 s, and when it succeeds it logs `watching <space> again` and reads that space's layout and panels again. The space still works through Combine meanwhile; only outside edits go unseen. Clients aren't told: the log is the only place it shows. A `.workspace/` created after its space was watched that can't be watched is retried the same way, and logged as `combined: cannot watch <space>/.workspace: <error>`. Its outside edits are still seen meanwhile, by a check of the files every second.

## Shutdown

SIGTERM and SIGINT stop the daemon cleanly. It writes every pending layout change, closes its connections, releases both locks and exits 0. Both handlers are registered before the daemon connects to herdr-core, and start-up is cancellable: a SIGTERM or SIGINT while it is connecting to herdr-core, reading the first terminal watch or listing terminals for the first time stops it at once with exit 0, before the socket is bound, so it leaves no socket behind. The ID block it reserved is spent. launchd's `bootout` sends SIGTERM, so an uninstall or a restart through `launchctl` loses no layout change that can be written. Changes held while `layout.json` is invalid, and writes that fail, aren't written. Terminals keep running in herdr-core; clients reconnect to the next daemon and get `gap` for attachments it doesn't know.

## Check the bridge over ssh

This is a manual check. It is not part of the automated pass criteria: no automated test runs ssh or reads `~/.ssh`. `sh tools/verify-herdr-core` runs `combined connect` as a subprocess with piped stdio, which is what `ssh -T` runs on the far side. The general form is `ssh -T -o BatchMode=yes localhost <path>/combined connect`. Keep the daemon's `daemon.json` at `~/.config/combine/daemon.json`, or pass `--socket <path>` to `combined connect`. With Remote Login on, this sends a `hello` for protocol version 35 through `combined connect` and prints the reply:

```sh
printf '\000\000\000\047\001{"type":"hello","protocol_version":35}' \
  | ssh -T -o BatchMode=yes localhost /opt/homebrew/bin/combined connect | xxd | head
```

Use the absolute path of `combined` on that machine in place of `<path>`. The frame is a 4-byte big-endian length (39), the kind byte (1, control) and a 38-byte JSON payload `{"type":"hello","protocol_version":35}`. The reply is a control frame holding `{"type":"welcome","protocol_version":35,"host_id":"..."}`, and the `host_id` is this host's ID, the one in `host.json`. Use matching builds of the app, daemons and latency client: `combined connect` forwards frames unchanged, and the handshake rejects a different version.

## Which ssh to use for the bridge

The app reaches each host's daemon with `ssh -T <host> <path>/combined connect`. Use macOS Remote Login (OpenSSH) for this, not Tailscale SSH.

Keystroke echo at typing speed, measured for #42 (`docs/m1-acceptance.md`), against the 30 ms budget:

| Bridge | p95 | p99 | Within budget |
| --- | --- | --- | --- |
| OpenSSH, LAN name (`homebox.local`) | 11.4 ms | 28.0 ms | yes |
| macOS `sshd` over the tailnet (tailnet IP, Tailscale SSH off) | 13.3 ms | 36.0 ms | close, no |
| Tailscale SSH (MagicDNS name, `RunSSH` on) | 25.9 ms | 61.4 ms | no |

Tailscale SSH answers in `tailscaled`, not in `sshd`, and adds most of the tail. WireGuard itself adds only a few milliseconds.

**At home:** point the host at its LAN name, in `~/.ssh/config` on the client:

```
Host mini
  HostName homebox.local
  User me
```

**Away from home:** use the tailnet, but reach `sshd` rather than Tailscale SSH.
- Tailscale SSH is a setting of the host, not of the client. While it is on, port 22 on the host's tailnet address goes to `tailscaled`.
- To use `sshd` over the tailnet, turn Tailscale SSH off on that host (`sudo tailscale set --ssh=false`), and give the tailnet name or address as `HostName`.
- This was measured at p99 36 ms: better than Tailscale SSH, but just over budget.

**Host keys:** keep host-key checking on. The first time you connect to a new name or address, accept the host key interactively, after checking its fingerprint against `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` on the host. The app's bridge uses `BatchMode=yes`, so it can't answer that prompt.

## Plugins and panel approvals

In the app, **Plugins…** installs, updates, uninstalls and approves sources for plugins on a host (see [guide.md](guide.md#the-plugins-screen)). On the host, these commands manage plugins and the approvals of plugin panels. All of them take `--config <path of daemon.json>` to name the directory of `trust.json` (default `~/.config/combine/`), and none has a flag that skips its question.

```
combine plugin install <dir> [--project <path>] [--config <path>] [--show-files]
combine plugin uninstall <name> [--project <dir>] [--config <path>]
combine trust list [--project <path>] [--socket <path>] [--config <path>]
combine trust approve <manifest hash> [--project <path>] [--socket <path>] [--config <path>]
combine trust revoke <panel> [--project <path>] [--config <path>]
```

- **Files.** `<daemon config>/trust.json` holds the installs and the approvals (mode 0600), `<daemon config>/.trust.json.lock` is held while it is written, and `<daemon config>/plugins/<plugin hash>/` holds each installed plugin's files. A project holds `.workspace/settings.json` (space settings) and `.workspace/plugins.lock.json`, both meant to be committed.
- **`plugin install`** shows a summary of the plugin (`--show-files` adds the files, panel types, kinds and events) and asks on `/dev/tty` before it records anything. It doesn't need the daemon.
- **`plugin uninstall`** shows what is removed and what stays, then asks on `/dev/tty`. It removes the install record and, unless another install uses it, the installed copy. Sources, approvals and placed panels stay. It works for a project whose folder is gone, and doesn't need the daemon.
- **The Plugins screen.** For each request the daemon runs the `combine` next to it, so `combine` must be installed beside the real `combined` file. The daemon's log has one line for each part of a confirmed change:

  ```
  combined: plugin install name=github release=2.2.1 scope=host hash=<hash> outcome=done origin=user
  combined: plugin uninstall name=github release=2.2.1 scope=project:"/path" outcome=done origin=user
  combined: source approve kind=cli label=<label> plugin=github outcome=done origin=user
  combined: source approve kind=mcp label=linear tools=list_issues,get_issue plugin=linear outcome=done origin=user
  ```

  `outcome` is `done`, `partial`, `unknown` or `refused`. When only part of a change happened, each line describes its own part, and `refused` means that part was not changed. No command, environment name or value is logged.
- **`trust list` and `trust approve` need the daemon running.** They ask it over the same socket `combine mcp` uses (`--socket`, else the `socket` or `data_dir` of the `daemon.json` in use), one space at a time. With no daemon they exit 2 (`can't reach the Combine daemon`). Without `--project` they cover every space the daemon's terminal list names, so a space with no terminal in it can't be reached until one runs there.
- **`trust approve <hash>`** shows the execution manifest the daemon hashed, checks that its SHA-256 is the hash, and asks `Approve? [y/N] ` on `/dev/tty`. It exits 2 when no terminal is attached.
- **Popups approved for every space** are the list `popups` in `trust.json`, each with its plugin, release and panel type. `trust list` doesn't show them. Deleting an entry takes it back in every space, except where `manifests` holds an approval for that space; the running daemon sees the change.
- **Web pages.** `trust list` ends with the web page approvals saved in `trust.json`, and shows them with no daemon running too. They are what the file says: a page can still ask, because its files or sites changed. `trust revoke <panel>` takes one back by its panel's ID; it needs no daemon and doesn't ask. A running daemon closes the page in every app when it sees the file change: usually within a second, and within 30 when the system reports no change. Name the space with `--project` when two have a page with that ID. The daemon logs `combined: trust space=<space> page=<panel> version=<version> changes=<true|false> origin=user` for an approval and `combined: trust space=<space> page=<panel> revoked origin=user` for a revoke in the app.
- **Update `combine` and `combined` together.** An older one refuses a `trust.json` that has a web page's record or a popup's approval for every space.
- **Exit codes.** 0 done or already done; 1 refused, declined or not found; 2 usage, config or IO, no terminal, no daemon, or a refused channel.

## MCP sources for plugin panels

A scheduled loader can call `ctx.mcp.call(server, tool, args)` only for a declared `capabilities.mcp` entry in its approved plugin execution manifest. Separately, approve the stored server with `combine approvals mcp approve <label>` and the exact, case-sensitive tool with `combine approvals mcp approve-tool <label> <tool>`. An approval binds the current definition hash; changing a launch setting, including `bearer_env`, invalidates it. Installing a plugin doesn't grant either approval.

`list_sources` reports stored metadata and effective approved tool names only. It doesn't contact servers, and `ctx.mcp` only calls tools; it doesn't list them. A live `tools/list` catalog and `readOnlyHint` suggestions are deferred to #340.

For HTTPS, set `bearer_env` to the exact variable name the daemon should read. Use a dedicated variable in the launchd plist's `EnvironmentVariables`, and restart the service after changing its environment. No prefix is required. Don't reuse an ambient variable such as `HOME`: its normal daemon and approved-child behavior is unchanged. The MCP client doesn't store the bearer or send it to stdio servers. An unset, empty or unusable bearer fails with `auth_required` before network traffic or use of cached data. There is no OAuth or browser flow.

Stdio uses the approved executable, arguments, working directory and environment overrides. On macOS an executable script needs a shebang; there's no shell fallback. The stdio launcher is not supported on Linux; HTTPS is available there.

## Events sent to agents' inboxes

For an agent that subscribed to space events, the daemon reaches the agent's own inbox. It reads these only then, and only files its own user owns:

| Agent | Reads | Connects to |
| --- | --- | --- |
| Claude Code (macOS) | `$CLAUDE_CONFIG_DIR/sessions/<pid>.json`, else `~/.claude/sessions/<pid>.json` | the session's message socket, a Unix socket |
| OpenCode | `$XDG_STATE_HOME/opencode/service.json`, else `~/.local/state/opencode/service.json` | the local HTTP service that file names, on the loopback address |

The variables are the daemon's own, and only absolute paths count. A daemon run by launchd doesn't see those set in your shell, so set them in the plist's `EnvironmentVariables` if your agents use them. The password in OpenCode's service file is sent only to that service and is never logged.

Each delivery writes a `combined: event delivery` line to the log with `route=inbox` or `route=typed` and a `result`. `queued` is OpenCode accepting the events. `written` means every byte reached Claude Code's socket, not that the agent read them. `not_delivered` has a `reason`, such as `session_file`, `connect` or `service_file`; `unknown` means the events may or may not have arrived, and they aren't sent again. A `not_delivered` reason that lasts is logged once, until the result changes.

## Check that no network port is open

```sh
lsof -nP -a -p "$(pgrep -x combined)" -iTCP
lsof -a -p "$(pgrep -x combined)" -U    # lists combined.sock
```

The first has no `LISTEN` rows. An idle daemon has no network socket; a daemon calling an approved HTTPS source can have an outbound TCP connection, and one delivering events to OpenCode has a connection to OpenCode's service on the loopback address. The second lists `combined.sock` and the daemon's other Unix sockets (its connections to herdr-core, its clients' connections and the runtime's internal socket pair), none of them a network socket.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | `combined connect` ended cleanly: the socket reached EOF or stdout closed (EPIPE). Stdin EOF alone only half-closes the socket. `combined serve` stopped on SIGTERM or SIGINT |
| 1 | a runtime failure (for example a failed write to `ids.json`), or `combined connect` couldn't reach a daemon, couldn't read stdin, or hit another I/O error |
| 2 | bad usage, a bad `daemon.json`, a bad data directory or file in it, or another daemon already serving the socket or data directory |
| 3 | herdr-core is unavailable: it isn't running and couldn't be started, its socket doesn't answer at start, or its watch ended while running |

## Troubleshooting

- **`host.json`:** the daemon writes it once, on first start, and never rewrites it. If it is unreadable, not valid JSON, another version, or holds something that isn't a lowercase UUID, the daemon exits 2 and names the file. Fix or remove it by hand; removing it gives the host a new ID, and clients that stored the old one refuse the host.
- **`ids.json`:** it reserves attachment IDs so they never repeat across restarts. An invalid one stops the start (exit 2) and is never reset. Deleting it by hand resets the ID counter, so an old client cursor is answered with `gap` unless an ID happens to collide.
- **herdr-core doesn't start:** an exit 3 with `herdr-core didn't start` has herdr-core's own message on the line before it. Run `herdr-core server start` in a terminal, and see `core.log` in herdr-core's state folder (`~/.local/state/herdr-core/default/`). If herdr-core's own `config.toml` sets `socket`, start the core yourself and set `herdr_core_socket` to the same path.
- **herdr-core socket:** an exit 3 for a socket path that fails the start check (not absolute, over 103 bytes, missing or not a socket) names the path, where it came from (`daemon.json`, `HC_SOCKET`, `HC_SESSION` with `XDG_RUNTIME_DIR` or `XDG_STATE_HOME`, or the default) and a hint. An exit 3 for a core that doesn't connect or answer `hello` gives only the socket and the reason: `cannot start the herdr-core backend on <socket>: <reason>`. launchd starts with a minimal environment, so set `herdr_core_socket` in `daemon.json` if herdr-core's session isn't the default. Check with `ls -l <path>`, and with `hc server status --json` against that session. Never point a test at your default herdr-core.
- **Another daemon:** exit 2 with "another combined is serving ..." (the socket's lock) or "another combined is using data dir ..." (the data directory's lock) means another daemon holds that lock. Stop it first.
