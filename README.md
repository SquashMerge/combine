# Combine

Combine is one desktop window over the [herdr-core](https://github.com/herdrdev/herdr-core) agent terminals on each of your machines, plus the panels your agents build next to them: diagrams, notes, tables, diffs, charts and logs. It is named for the combine harvester and for the verb: it combines every agent terminal, and the views agents build around them, into one window.

A small daemon (`combined`) runs on each agent host, owns the terminals through herdr-core, serves the agents' MCP server and runs panel loaders. The desktop app connects to each daemon over SSH, or over a Unix socket on the same machine. The daemon opens no network port.

## What you can do

- **Work across machines in one window.** See every host's spaces (grouped by project folder) in one rail, add or close spaces from the app, and follow agents with badges (blocked, errored, or unviewed done) and in-app notices when one becomes blocked or errored. Switching spaces restores your exact tiles and tabs without stopping terminals.
- **Let agents build panels beside their terminals.** Register `combine mcp` and agents can draw Mermaid diagrams (checked headless before you see them), write Markdown notes, show ad-hoc tables or logs, and place live plugin panels.
- **Keep live views of your tools next to the code.** Set up the bundled starter plugins for GitHub (`gh`), Jira (`acli`) and Linear (MCP) from the app's **Plugins** screen or with `combine plugin setup`, or write your own. Lists and details work across plugins: click a GitHub pull request to view its detail, checks, diff and related Jira issue, or click a row without a detail panel placed to inspect it in a popup.
- **Review changes and answer on the spot.** See what changed in a project's files against a branch or commit, comment on lines of a diff, a passage of a note or a node of a diagram, and send the comments to an agent. The **Tracker** lists what your agents need from you, over all your machines.
- **Stay in control of what runs.** Nothing from a repository runs on its own. You approve CLI commands, MCP servers and tools, and plugin installs explicitly, and a review names each one before you confirm. A plugin panel runs only once its execution manifest is approved: placing one from the picker, or an agent creating one, approves it only when every space setting it reads is a value you already approved; otherwise you review and approve it.

## Quick start

1. On a Mac, from 0.3.0 on, install the app and click **Set up this Mac** ([how](docs/install.md#set-up-this-mac-from-the-app)). Otherwise follow [docs/install.md](docs/install.md) to install `combined`, `combine` (with `herdr-core`, if you don't have it), the daemon service and the Combine app, then add your hosts to `hosts.json`. Install the starter plugins you want from **Plugins…** in the app, or on the host with `combine plugin setup github`, `jira`, or `linear`.
2. Open Combine and pick a space — or click **New space…** in the rail to create one (you can also start an agent directly with `~/.local/bin/herdr-core run --bg claude`).
3. Register the MCP server on each agent host so your agents can create panels (`claude mcp add --scope user combine -- combine mcp`; [docs/install.md](docs/install.md#register-the-mcp-server) has Codex, OpenCode and Antigravity, and one project only).
4. Read the [User guide](docs/guide.md) to learn spaces, panels, starter plugins, approvals, shortcuts and troubleshooting, or the [Plugin guide](docs/plugins.md) to write your own plugin.

## Install

Combine runs on macOS (Apple silicon and Intel) and Linux (x86_64 and arm64). Releases are on the [releases page](https://github.com/SquashMerge/combine/releases); [docs/install.md](docs/install.md) covers the daemon and CLI, herdr-core, running the daemon as a service, the app and adding hosts. [docs/daemon.md](docs/daemon.md) covers running `combined` from source on macOS and checking the SSH bridge.

## Status

Early: 0.2.1 is the latest release. The app and every daemon it connects to must run the same wire protocol version (29 in 0.2.0 and 0.2.1), so upgrade them together when a release changes it ([Upgrading](docs/install.md#upgrading)). The full specification and milestones are in [SPEC.md](SPEC.md).

## Working on it

Read [AGENTS.md](AGENTS.md) first. The architecture is enforced from the first commit: `trellis rules check` (`.trellis/rules.toml`) and `python3 -I tools/arch-guard/check.py` must both be clean.

## License

Combine is source-available under the [Business Source License 1.1](LICENSE) (`BUSL-1.1`).
You may use it in production free of charge if you are an individual, use it non-commercially
or for education or research, or are an organization (with affiliates) of no more than 5
employees and contractors, under US$5M annual revenue and under US$50M total outside funding.
Non-production use (reading, modifying, testing) is always free; anyone may also evaluate it in
production for up to 30 days. While a version is under the BSL, offering it, or a product
substantially derived from it, to third parties as a commercial hosted service or embedded
product is outside the free grant and needs a commercial license. Each version converts to the
Apache License 2.0 three years after it is first publicly distributed under BSL-1.1, and those
restrictions then end.
The licensor is squashmerge.ai; for commercial licensing, contact support@squashmerge.ai. The [LICENSE](LICENSE) text governs; this
summary does not.

Third-party material is not part of the Licensed Work and keeps its own license; [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt) lists what the app and the daemon ship, with each license text. **About Combine** in the app shows both files, and `combine license` prints the license.
