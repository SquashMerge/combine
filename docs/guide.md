# Combine user guide

This guide covers everyday use of Combine 0.1 once you have installed it. If you haven't installed Combine yet, start with [install.md](install.md). To write your own plugin, see [plugins.md](plugins.md).

## Spaces and hosts

Combine puts all of your machines in one window. The left column is the **rail**, grouped by host in the order of your `hosts.json` file (for example `my-mac` and `build-box`).

- Each host runs its own `combined` daemon over a local Unix socket. The desktop app connects to a local daemon directly over that socket and to remote daemons over OpenSSH (`ssh -T -o BatchMode=yes <host> <combined_path> connect`). The daemon never opens a TCP port.
- Under each host, Combine lists **spaces** — one per project folder:
  - Terminals managed by the herdr app carry a `herdr.space` label and stay grouped together as one space (whose folder is the git root or directory most of its foreground tabs are in).
  - Terminals started outside the herdr app join the git root of their starting directory (or that directory itself outside git). A git worktree has its own root, so it gets its own space.
- Picking a space swaps the whole window to that space's tiles, tabs and active terminal, restored as you left it on this machine. Switching spaces never stops a terminal; the app only detaches while you are away.

### Organizing the rail

- **Reorder spaces:** drag a space row up or down within its host, or focus it and press `Alt+↑` / `Alt+↓`. Order is saved per client and host.
- **Collapse a host:** click the disclosure arrow beside a host name. A collapsed host still shows its connection status and a combined attention summary, so blocked or errored agents stay visible.
- **Attention badges and notices:** each space shows counts for agents that are `blocked`, in `error`, or `done`. Viewing a terminal clears only its `done` count; the `blocked` and `error` counts follow the agent's status. When an agent becomes `blocked` or `error`, Combine shows an in-app notice at the top of the rail, unless that terminal is in the focused tile while the window has focus; when a host first connects, agents already `blocked` or in `error` get a notice too. Notices take up to 3 slots; past 3, the newest 2 appear with a `+N more` button. `done` raises no notice. On macOS, the dock icon shows the total number of `blocked` agents across connected hosts.

### Adding and closing spaces

These two actions in the rail work on the spaces that herdr-core keeps on a host. The host must be connected.

- **New space…** picks a host, browses to an existing folder on it (or takes a typed absolute path) and asks for a name. **Create** adds the space and then tries to start one shell in that folder. If the shell doesn't start, Combine says so and the space stays.
- **Manage spaces…** lists every space on the host, including empty ones. **Close space…** first shows which terminal sessions will end, including those started from a terminal in the space, and closes only after you confirm. Your project files are not touched.
- If herdr-core can't confirm what happened, Combine says so and doesn't try again by itself. Open **Manage spaces…** and use **Refresh** to see the current list.

## Agent terminals

[herdr-core](https://github.com/herdrdev/herdr-core) owns every terminal's PTY, scrollback and lifetime underneath Combine. Combine streams output live without polling.

### Terminal tabs

A tile can hold two kinds of terminal tab:

- **Follow-active (`.active-terminal`):** the default tab in a fresh space. It follows whichever terminal you pick in the rail or command palette. A layout holds at most one follow-active tab.
- **Pinned terminal (`.terminal/<instance>/<id>`):** stays fixed to one specific terminal. Use the tile's `+` button (or split a tile) and pick **Herdr terminal** to pin an existing terminal or start a new one in that tile.

### Input ownership

Multiple windows or `hc attach` sessions can watch the same terminal, but only one viewer owns keyboard input and sets the PTY size at a time. Other viewers see the terminal letterboxed at the owner's size. Typing in a terminal panel, picking it from a space click, tab dropdown or tile chooser, or clicking **Take input** claims ownership.

### Starting, ending and pasting

- **Add a terminal to the space:** click `+` on the selected space in the rail (or run **Add terminal** from the command palette) to start a plain shell or a project terminal template from `.workspace/panels/<id>/panel.json`. The menu shows the exact `env`, `argv` and `cwd`; clicking an entry approves and runs that exact definition.
- **Ask an agent from a tile:** click a tile's `+` (or split) and pick **Describe…** to send a panel request directly to the last-focused running agent in that space.
- **End or remove terminals:** open the command palette (`Cmd+K`) to run **End terminal…** on a running terminal, **Remove terminal** on an exited one, or **Stop events** on a terminal subscribed to space events.
- **Image paste (macOS):** pasting an image with no text (`Cmd+V`, or `Ctrl+V` when the clipboard holds an image and no plain text) uploads the image to that terminal's host folder and types the path into the terminal. On Linux there is no image paste and `Ctrl+V` always sends `^V`.
- **Modified keys:** while a TUI enables kitty keyboard protocol flag 1, modified `Enter` (`Shift+Enter`, `Ctrl+Enter`, `Alt+Enter`), modified `Tab`/`Backspace`, and `Escape` are sent in disambiguated form so agent TUIs can tell them apart from plain keys.

## Panels

Beside terminals, tiles can hold panels created by you or by agents in that space. Each tile is a tab stack; use the tile bar to split right, split down, close a tile, or add a panel. Drag split dividers to resize (double-click resets to 50/50).

### Panel lifetimes

- **Persistent panels** live in `<project>/.workspace/panels/<id>/` and survive restarts. Closing one removes its tab from the layout without deleting its files; reopen it from the command palette.
- **Scratch panels** live in the daemon's own data directory and are deleted when closed, or 7 days after their last change. Pin a scratch panel to move it into `.workspace/panels/<id>/` and keep it.

### What panels can show

| Type | How it's created | What it draws |
| --- | --- | --- |
| **Mermaid diagram** | Agent (`show_diagram` or `create_panel`) or `.workspace/panels/` | Mermaid 12.1.0 diagrams rendered with Pele, checked headless by the daemon before display |
| **Markdown note** | Agent (`create_panel`) or `.workspace/panels/` | Sanitized CommonMark (no raw HTML) with syntax-highlighted fenced code blocks |
| **Static records** | Agent (`create_panel` with `renderer: "records"`) | Always scratch; opens in a popup over the app until you close or pin it. Draws tables (`row`, `issue`, `pull_request`, `check`), logs (`log`) or charts (`series`) |
| **Plugin panel** | Panel picker (`+` → **Plugin**) or agent (`create_panel` with `plugin`) | Live data fetched by a JS loader in the daemon, drawn through a kind's View or a built-in records renderer (tables, details, diffs, logs, charts) |
| **Events panel** | Panel picker (**Built-in → Events**) or `create_panel` with `combine@1/events` | A live log of matching space events; runs no loader and needs no approval |

### Working with tables

Records tables and kind View tables support:

- **Sorting:** click a sortable column header (or press `Enter` on it) to toggle ascending, descending and original order. In a View table, a column is sortable only if its kind gives it a `sort`.
- **Filtering:** type in the free-text filter box, or open a column's funnel button for per-column text/value filters. Records tables have a funnel on every column; a View table only on columns its kind marks `filter: true`, which the starter issue and pull request kinds don't. Filters and sorting apply to loaded rows only.
- **Columns:** open **Columns** in the toolbar to show, hide, reorder or rename columns, and drag column separators (or use `←`/`→` on a focused separator) to resize. Double-click or press `Enter` on a separator to fit width.
- **Paging:** a paged kind View shows **Load more** after the whole View, when more records are available; it serves the View's first list or table that draws the panel's own records (and infinite-paging Views also request the next page when you scroll to the end). A direct records table shows only its first page, with no **Load more**.
- **Copy:** press `Cmd+C` / `Ctrl+C` on a focused row to copy its visible columns, tab-separated.

## Plugins and kinds

A **kind** is a shared data contract and declarative View — for example, an issue list or a pull request diff. Several plugins can fill the same kind, so GitHub, Jira and Linear issues look and behave the same way.

Combine ships six built-in starter kinds:

| Kind | What it shows | Selection |
| --- | --- | --- |
| `combine@1/issue-list` | Issue table (ID, Title, State, Assignees, Labels, Updated) | Sets `selected_issue` |
| `combine@1/issue-detail` | Issue fields, Markdown body, comments with coverage, links | Reads `selected_issue` |
| `combine@1/pr-list` | Pull request table (ID, Title, State, Author, Assignees, Checks, Review, Updated) | Sets `selected_pr` |
| `combine@1/pr-detail` | Pull request fields, Markdown body, comments, links | Reads `selected_pr` |
| `combine@1/checks` | Check runs table (Name, State, Subject, Finished) | Reads `selected_pr` |
| `combine@1/diff` | Per-file unified diff with collapsible unchanged runs and local paging | Reads `selected_pr` |

### Starter plugins

The [daemon/CLI archive](install.md#2-install-combined-and-combine) includes all three starters. Run setup on the agent host as the user who runs `combined`, not on a separate desktop client. Setup shows the plugin and its pending source grants before asking once for confirmation. It doesn't sign in, place panels or approve their execution and inputs.

For `gh` and `acli`, setup uses `/opt/homebrew/bin` with a native arm64 Mac build. With an x86_64 Mac build (including under Rosetta), it uses `/opt/homebrew/bin` if that exact path is a directory, otherwise `/usr/local/bin`. It checks only the chosen directory on macOS, even if a tool is missing there. On Linux it checks `/usr/bin` then `/usr/local/bin`. It doesn't search your shell's `PATH`.

#### GitHub

1. Install the [GitHub CLI](https://cli.github.com/) and run `gh auth login` for GitHub.com. The detail, checks and diff panels are verified with `gh 2.106.1`.
2. Run `combine plugin setup github` and review its `gh` definitions.
3. Place **Issues**, **Pull requests** or **Action runs** from the GitHub plugin in the panel picker. They use the space's GitHub checkout unless you set `github.repo` to `owner/name` in `.workspace/settings.json`. Issues and Pull requests can also filter with `github.assignee`. Select a row to open details, or place **Issue detail**, **Pull request detail**, **Checks** and **Diff** where you want them.

#### Jira

1. [Install Atlassian CLI (`acli`)](https://developer.atlassian.com/cloud/acli/guides/install-acli/) and `gh`. Run `acli jira auth login` to sign in to Jira Cloud, then `acli jira auth status` to verify the site. Run `gh auth login` for GitHub.com if you haven't already; the Jira detail panel uses `gh` for pull request lookup.
2. Run `combine plugin setup jira` and review the definitions for both programs.
3. From an issue URL like `https://acme.atlassian.net/browse/ENG-123`, use `acme.atlassian.net` (the `*.atlassian.net` host, without `https://` or a path) for `jira.site`, and `ENG` (the project key before `-123`) for `jira.project`. Set both in the panel picker or add them to `<project>/.workspace/settings.json`:

   ```json
   {"version":1,"settings":{"jira.site":"acme.atlassian.net","jira.project":"ENG"}}
   ```

4. Place **Open issues** and **Issue detail** from the Jira plugin in the panel picker. When you select a GitHub.com pull request in this space, the placed Jira detail panel shows the issue for the first matching project key in the PR's title, branch, then body. Separately, a GitHub issue whose title contains a matching key gets a typed Jira `relates` link in the Issues panel when `jira.site` and `jira.project` are valid. That link doesn't require fetching the Jira issue.

#### Linear

1. In your Linear account's **Security & access** settings, create a personal API key. Prefer a read-only key restricted to the team you want to use. Put the key in the [daemon's service environment](#linear-api-key-on-the-daemon) and restart the service.
2. Run `combine plugin setup linear` and review the official Linear MCP server and its three tool grants. Setup does not read or store the API key.
3. From an issue URL like `https://linear.app/acme/issue/ENG-123/example`, use `acme` (the workspace slug) for `linear.workspace`, and `ENG` (the team key from `ENG-123`) for `linear.team`. Set both in the picker or in `<project>/.workspace/settings.json`:

   ```json
   {"version":1,"settings":{"linear.workspace":"acme","linear.team":"ENG"}}
   ```

4. Place **Linear issues** from the Linear plugin in the panel picker and select a row to open its details. Place **Linear issue detail** too if you want to keep it open beside the list.

#### Placing and approving starter panels

Use the tile's `+` → **Plugin**. When the picker asks for a space setting, saving it there approves that value. If you edit `.workspace/settings.json` directly, keep the other keys under `settings`; the edit itself doesn't approve the new values. The picker only auto-approves a new execution manifest if every setting value it reads is already approved. Otherwise, use **Review and approve** in the panel (or detail popup) to review its execution manifest and the setting values it reads. These approvals are separate from the source grants in setup.

#### Linear API key on the daemon

The host's `settings.json` holds `bearer_env: "LINEAR_API_KEY"`, the name only. Don't put the key itself in either the host's `settings.json` or the space's `.workspace/settings.json`. Set it on the `combined` service, not just in the shell that runs setup. Enter the key in a private file only after the permission step succeeds. Use an editor that preserves mode `0600` while writing and doesn't leave backup, swap or history copies of the key. Don't paste the key into a shell command or commit the file.

**macOS (launchd).** Restrict the installed plist before editing it:

```sh
plist="$HOME/Library/LaunchAgents/com.squashmerge.combined.plist"
chmod 0600 "$plist"
```

Once `chmod` succeeds, edit that plist. Add this inside the outer `<dict>` (or add the key to the existing `EnvironmentVariables` dictionary), replacing the placeholder with your key:

```xml
<key>EnvironmentVariables</key>
<dict>
    <key>LINEAR_API_KEY</key>
    <string>REPLACE_WITH_LINEAR_API_KEY</string>
</dict>
```

Reload the installed agent; use `bootout` only if it's already loaded:

```sh
launchctl bootout "gui/$(id -u)" "$plist"
launchctl bootstrap "gui/$(id -u)" "$plist"
```

**Linux (systemd user service).** Prepare a private environment file before editing it. This keeps any existing file contents:

```sh
(
  set -eu
  umask 077
  file="$HOME/.config/combine/linear.env"
  mkdir -p "$HOME/.config/combine"
  test ! -L "$file"
  if [ ! -e "$file" ]; then
    (set -C; : >"$file")
  fi
  test -f "$file"
  chmod 0600 "$file"
)
```

Once preparation succeeds, edit `~/.config/combine/linear.env` and add `LINEAR_API_KEY=REPLACE_WITH_LINEAR_API_KEY`, replacing the placeholder with your key. Run `systemctl --user edit combined.service` and create a drop-in that holds only the path, not the key:

```ini
[Service]
EnvironmentFile=%h/.config/combine/linear.env
```

After saving, reload and restart:

```sh
systemctl --user daemon-reload
systemctl --user restart combined.service
```

## Selection and the detail popup

Panels in a space coordinate through **selection keys** such as `selected_issue` and `selected_pr`, held per client connection and space.

- **With a detail panel placed:** clicking or pressing `Enter` on a row in an issue or pull request list updates every placed detail panel in the space that follows that key, regardless of which tile it sits in or which plugin built it. For example, clicking a GitHub PR updates placed GitHub **Pull request detail**, **Checks** and **Diff** panels, and also updates a placed Jira **Issue detail** panel if it finds a matching Jira key.
- **Without a detail panel placed (detail popup):** if no placed tab in the layout follows that selection (inactive tabs count as placed), clicking or pressing `Enter` on a list row opens a **detail popup** over the window with the matching detail View:
  - GitHub, Jira and Linear issue lists open that plugin's issue detail.
  - GitHub pull requests open a three-tab popup: **Detail**, **Checks** and **Diff**.
  - Dismiss the popup with **Close**, `Escape`, or a click on the backdrop. Dismissing keeps the row selected and does not write any project files or add any tiles.
  - If the popup's underlying execution manifest isn't approved yet, click **Review and approve** inside the popup to approve it.
- Press `Escape` on a focused list row to clear the selection, where the list's View supports clearing it.

## Clickable related links

Issue and pull request details include **Detail links** and **Record links** sections (for example, Jira issue keys extracted from a GitHub issue's title when `jira.project` and `jira.site` are configured).

Each link entry can offer up to two separate controls:

- **Open in browser:** opens an `http://` or `https://` URL in your system browser (Combine's webview never navigates).
- **Open detail:** follows a related issue or pull request reference inside Combine. It's offered from the built-in issue and pull request detail Views, and reaches GitHub issues and pull requests on `github.com`, Jira issues on the space's resolved Jira site, and Linear issues in its resolved workspace and team, through the starter plugins. If a matching detail panel is placed in the space, that panel updates (without switching tabs); otherwise the detail popup opens or updates to show the related item. This works from both placed detail panels and inside the detail popup itself.

## Approvals and trust

Repository files, agent-built panels, CLI output and MCP tool responses are treated as **untrusted data**. Nothing checked into a repository runs on its own. Static Mermaid diagrams, Markdown notes and static records run no code, so they render sanitized without approval.

When a panel runs code or reaches an external tool on your host, Combine separates trust into distinct gates. Approving one never grants another:

1. **CLI allowlist (`combine approvals`):** `~/.config/combine/settings.json` defines each allowed executable (absolute path), fixed argument template and typed argument slots. Loaders can only call labels approved in your own terminal:
   ```sh
   combine approvals list
   combine approvals approve <label>
   combine approvals revoke <label>
   ```
   Editing an entry changes its hash and suspends it (`changed`) until you approve it again.
2. **MCP sources (`combine approvals mcp`):** scheduled plugin loaders can call MCP tools only on servers and exact tool names you approved on the host. You can list proposals discovered from Claude Code or OpenCode configs, approve a proposal or stored definition, and approve each tool separately:
   ```sh
   combine approvals mcp list --project ~/projects/your-repo
   combine approvals mcp approve <name> --proposal --project ~/projects/your-repo
   combine approvals mcp approve-tool <label> <tool>
   ```
   For HTTPS servers, `settings.json` stores only the environment variable name (`bearer_env`), never the secret; set that variable in the daemon's service environment (such as the launchd plist's `EnvironmentVariables`) and restart `combined`. Stdio MCP servers are supported on macOS; HTTPS works on both macOS and Linux.
3. **Plugin installs (`combine plugin install <dir>`):** a first install shows every file and its SHA-256 hash, panel types, kinds, event declarations and declared capabilities; a reinstall with changes shows what changed from the installed copy. Either way it asks `Approve? [y/N]` on `/dev/tty`. Reinstalling the release and bytes already installed in that scope doesn't ask and leaves approvals as they are; if the stored copy no longer verifies, it is written again. For the three shipped starters only, `combine plugin setup` combines install review with review of explicitly listed new or changed source definitions and grants.
4. **Panel execution manifests (`combine trust` or the app):** every plugin panel has a hashed execution manifest covering the space folder, plugin hash, panel type, declared capabilities, resolved parameters, space settings read, and kind contract/selection reads. Until approved, the panel shows `untrusted` and runs nothing. Approve from the panel header's **Review and approve** button, or in a terminal on the host:
   ```sh
   combine trust list
   combine trust approve <manifest hash>
   ```
   Approving a panel also approves the space-setting values it reads. Saving a setting in the panel picker records a value approval for that key and value. Placing a panel from the picker — or an agent creating one with `create_panel` — approves its initial manifest automatically only when every space setting it reads is already user-approved; otherwise it stays `untrusted` for your review.

## The agents' MCP server

Register the `combine mcp` stdio shim **per project**, never user-global:

```sh
claude mcp add --scope project combine -- combine mcp
```

Or add it to `<project>/.mcp.json`:

```json
{
  "mcpServers": {
    "combine": {
      "command": "combine",
      "args": ["mcp"]
    }
  }
}
```

Use the absolute path (such as `~/.local/bin/combine` expanded to your home path) if `~/.local/bin` isn't on your agents' `PATH`.

When an agent connects, `combined` matches it to its space using `HC_TERMINAL_ID` and `HC_TERMINAL_SOCKET` (set by herdr-core), or falls back to the nearest listed space containing the process's working directory.

### Available MCP tools

| Group | Tools | What agents can do |
| --- | --- | --- |
| **Panels** | `show_diagram`, `create_panel`, `update_panel`, `panel_status`, `list_panels`, `remove_panel`, `refresh_panel` | Draw and iteratively fix Mermaid diagrams, write Markdown notes, pop up scratch records tables/logs/charts, place or refresh plugin panels, and remove panels |
| **Loaders & sources** | `run_loader`, `list_sources` | Test a loader in the sandbox against approved CLI sources and inspect which CLI and MCP sources exist on the host |
| **Kinds** | `list_kinds`, `get_kind` | Discover built-in and installed kinds available in the space and read their definitions |
| **Space events** | `emit_event`, `list_event_topics`, `subscribe_events`, `unsubscribe_events` | Coordinate across agents and panels on `agent/<name>` or plugin topics, and opt in to receiving matching events as terminal prompts |

Modern MCP clients (protocol `2026-07-28`) also receive:

- **Built-in skills:** `skill://combine/panels/SKILL.md`, `skill://combine/loaders/SKILL.md`, `skill://combine/space-events/SKILL.md` and `skill://combine/plugins/SKILL.md` (with `references/view-language.md` and the record JSON schemas).
- **Events extension:** `events/list`, `events/poll` and `events/stream` for polling or streaming space events without typing prompts into the terminal.

No MCP tool can approve CLI entries, MCP servers or tools, plugin installs, repo panels, or space settings.

## Keyboard basics

| Context | Shortcut | Action |
| --- | --- | --- |
| **App** | `Cmd+K` | Open or close the command palette (spaces, terminals, panels, actions, retry hosts, settings) |
| **App** | `Cmd+,` | Open **Settings** (theme, Follow herdr, fonts) |
| **Rail** | `Alt+↑` / `Alt+↓` | Move the focused space up or down within its host |
| **Split divider** | `←`/`→` or `↑`/`↓` (`Shift` for 10%, `Home`/`End` to limits) | Resize a focused split divider |
| **Tables & lists** | `↑` / `↓` / `Home` / `End` / `PageUp` / `PageDown` | Move focus across rows (in kind View tables, type-ahead also matches the first visible text column; in View lists, the first text in each item) |
| **Tables & lists** | `Enter` | Records table: open the row's URL. View table or list: run the row's click actions (in the starter lists, select the row) |
| **View tables & lists** | `Escape` | Clear the selection, where the View supports clearing it |
| **Tables** | `Cmd+C` / `Ctrl+C` | Copy the focused row's visible columns (tab-separated) |
| **Detail popup** | `←` / `→` / `Home` / `End`, then `Enter` or `Space` | Switch tabs (**Detail**, **Checks**, **Diff**) |
| **Dialogs & popups** | `Escape` | Close the active dialog, picker, palette or detail popup |
| **Terminals (macOS)** | `Cmd+V` or `Ctrl+V` | Paste an image from the clipboard into the host terminal folder when no plain text is on the clipboard |

> **Linux:** the app shortcuts use `Ctrl` where macOS uses `Cmd`: `Ctrl+K` opens the command palette and `Ctrl+,` opens **Settings**. A focused terminal keeps `Ctrl+K` for its program (in a shell it deletes to the end of the line), so open the palette from outside the terminal.

## Where settings and files live

### Client machine (desktop app)

- **macOS:** `~/Library/Application Support/com.squashmerge.combine/`
- **Linux:** `~/.local/share/com.squashmerge.combine/` by default, or `$XDG_DATA_HOME/com.squashmerge.combine/` when `XDG_DATA_HOME` is set to an absolute path

| File | Purpose |
| --- | --- |
| `hosts.json` | Configured hosts, SSH destinations or local socket path, rail order, and recorded `host_id`s |
| `settings.json` | App-wide theme and font settings, including **Follow herdr** (enabled by default; reads `$HERDR_APP_HOME` or `~/.config/herdr-app/`) |
| `hosts/<host-id>.json` | Per-client UI state: last space, space order, collapsed state, active tabs, active terminal, selection state and table view state |

### Agent host (daemon and CLI)

- **Daemon config:** `~/.config/combine/` (or the directory of `--config <daemon.json>`)
- **Daemon data:** `~/Library/Application Support/com.squashmerge.combined/` (mode `0700`, same default on macOS and Linux; override `data_dir` in `daemon.json`)

| File | Purpose |
| --- | --- |
| `<daemon config>/daemon.json` | Optional startup config (`herdr_core_socket`, `data_dir`, `socket`) |
| `<daemon config>/settings.json` | CLI allowlist, stored MCP servers, and their approvals |
| `<daemon config>/trust.json` | Installed plugins, panel execution manifest approvals, and space-setting value approvals |
| `<daemon config>/plugins/<hash>/` | Installed plugin files, stored by content hash |
| `<daemon data>/host.json` | Stable host UUID (written once on first start) |
| `<daemon data>/combined.sock` | The daemon's Unix socket |
| `<daemon data>/scratch/` | Scratch panels (expired 7 days after last change) |
| `<daemon data>/spaces/<sha256>/layout.json` | Fallback layout used when a project's `.workspace/` isn't writable |

### Project folder (on the agent host)

`<project>/.workspace/`:

| File | Commit to git? | Purpose |
| --- | --- | --- |
| `layout.json` | No (host-specific) | Split tree and tile tabs for this space |
| `panels/<id>/` | Optional | Persistent panel files (`panel.json`, `diagram.mmd`, `content.md`, `records.json`) |
| `settings.json` | Yes | Space settings (for example `github.repo`, `jira.site`, `linear.team`) |
| `plugins.lock.json` | Yes | Pinned plugin `release` and `hash` expected by this project |

Combine never writes a `.gitignore` file for `.workspace/`.

## Troubleshooting

- **SSH host won't connect:** Combine runs `ssh -T -o BatchMode=yes <host> <combined_path> connect`, so it cannot answer prompts. Test `ssh <host>` in a terminal to accept the host key, ensure your key is in `ssh-agent` (`ssh-add`), and check that `combined_path` in `hosts.json` is an absolute path (non-interactive SSH does not load your shell `PATH`).
- **Host ID mismatch:** if you deleted `host.json` or pointed an existing `hosts.json` entry at a different machine, the app refuses it. Remove the stale `host_id` from `hosts.json` only after confirming you are reaching the intended machine.
- **Protocol version mismatch (`protocol version mismatch: client <c>, daemon <d>`):** the app and every daemon must run the same protocol version (23 in 0.1.0). Upgrade both the app and `combined` on each host, then restart the daemon service.
- **Daemon won't start or keeps restarting:** check the log (`~/Library/Logs/combined.log` on macOS, `journalctl --user -u combined.service -n 50` on Linux).
  - **Exit 3:** `combined` couldn't reach `herdr-core`. Check `~/.local/bin/herdr-core server status` and verify `herdr_core_socket` in `daemon.json` if you use a non-default session.
  - **Exit 2:** bad `daemon.json`, unreadable `host.json` / `ids.json`, or another `combined` already holding the socket or data directory lock.
- **Panel shows `untrusted`:** approve the execution manifest with **Review and approve** in the panel header, or run `combine trust list` and `combine trust approve <manifest hash>` on the host.
- **Panel shows `not_approved`:** the loader called a CLI entry or MCP server/tool that isn't approved on the host (or whose definition changed). Run `combine approvals list` or `combine approvals mcp list` and approve the required entry, then press **Retry** on the panel.
- **Panel shows Failed or Last run failed:** fix what the message names (an approval, a sign-in, a source that timed out), then press **Retry** below it. A new result replaces the failure, and a different failure replaces the message. The "retrying…" note is the app's estimate, not the loader's status: the host never reports a run in progress, so the note ends with the next result or failure, or after about 15 s, when **Retry** is offered again. On a **Failed** panel with no result yet, a run that fails again ends it at once, even with the same message. On **Last run failed**, a repeat failure with the same message can look unchanged, so the note waits out the 15 s. The run may still be queued or going then. On a **Failed** panel (no result yet), a Retry pressed while that run is waiting or running, or one for a failure that has since been replaced, is ignored. On **Last run failed**, Retry is the panel's ordinary refresh of the result shown, so pressing it again asks for another run.
- **Source error `auth_required`:** this is a source error code, not a panel status. When a loader returns it as its first error with no records, the panel shows `empty_with_errors` with `auth_required` in its summary; a loader that doesn't catch it shows `loader_error`. Sign in to the underlying CLI on the host (`gh auth login`), or for an HTTPS MCP server verify the `bearer_env` variable is set in the daemon's service environment and restart `combined`.
- **Source error `rate_limited`:** also a source error code, shown the same ways as `auth_required`. A source failed or timed out recently and is in exponential backoff (10 s up to 10 min). Fix the underlying failure and retry once backoff clears.
- **Panel shows `lockfile_mismatch`:** the installed plugin doesn't match the release and hash pinned in `.workspace/plugins.lock.json`. Install the pinned release with `combine plugin install`, or update the pin to the installed release and hash.
- **Panel shows `plugin_wrong_major`:** the panel names a major version of the plugin (such as `@1`) that isn't installed on the host. Install a release of that major, or place the installed major's panel type from the picker; the lockfile doesn't change which major a panel names. Major-version upgrades (`@1` → `@2`) require placing the new panel type from the picker.
- **Panel shows `kind_missing`:** a kind the panel fills or follows can't be resolved, and the message says why. The kind may belong to another plugin that isn't installed at the major it names, can't be used, doesn't match the lockfile or lacks the kind; it may name a built-in kind that doesn't exist or isn't at `combine@1`; or the panel's `reads` may name a kind that sets no key, or two kinds that set the same key. Check the named kind reference and `reads`, as well as that plugin's install and pin.
- **Agent MCP calls fail with `unknown_caller`:** `combine mcp` must run from a herdr-core terminal or with its working directory inside a space listed by the host's daemon.
- **Space marked read-only:** `.workspace/` couldn't be written, so Combine saved the layout under `<daemon data>/spaces/<sha256>/layout.json`. Once that fallback file exists it takes priority; delete it to return to `<project>/.workspace/layout.json`.
