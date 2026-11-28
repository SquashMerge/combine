# M3 experiment: reading agents' MCP servers

For #107. Run on the mini, 2026-11-28.

## Summary

The M3 experiment from #107: can the daemon, running next to a repo, use the MCP servers that repo's agents already have configured as loader sources? Run on the mini, 2026-11-28.

`spike/m3-mcp/` holds two throwaway scripts, outside the workspace, with nothing depending on them:
- `inventory.py` lists the definitions agent configs hold for a project. It reads only, and prints names, transport and command or URL. It never prints the values of `env`, `headers` or tokens.
- `probe.py` is a stdio client. It launches a server as configured, sends `initialize` and `tools/list`, calls one read tool, and times each step.

**Answer:** yes for local stdio servers. The daemon can launch its own copy and call read tools in milliseconds. Remote OAuth servers need their own sign-in, and claude.ai connectors can't be reached. That matches SPEC's "The agents' MCP servers" section, with two gaps listed under Security.

## What's discoverable

- **Project `.mcp.json`.** For `combine`: `trellis` (stdio, `trellis mcp`). For the M2 demo project: `combine` (stdio, `combine mcp --socket …`). Neither has env.
- **`~/.claude.json`.** No user-scope servers. Local-scope servers exist for 2 other projects, which weren't listed. The file also holds account data, so the daemon must parse only its `mcpServers` subtrees and never log the file.
- **opencode.** The project's `opencode.json` has `trellis` (local, argv `["trellis","mcp"]`). Its config format differs from Claude's, so discovery needs one adapter per agent format.
- **Claude Code plugin servers.** These live under `~/.claude/plugins/.../.mcp.json`, including a `.trash` folder of removed plugins.
  - `linear` is HTTP (`https://mcp.linear.app/mcp`) with OAuth and no static headers.
  - `github` is HTTP with `headers`. The value wasn't read; it's probably a bearer token.
  - Telling enabled plugins from leftovers needs Claude Code's plugin state, which is fragile. That's a guess.
- **claude.ai connectors** (Atlassian, Gmail, Drive and others) aren't in any local file, so the daemon can't reach them.

## Local stdio servers

| Server | initialize | tools/list | read call |
| --- | --- | --- | --- |
| `trellis mcp` 0.2.2, cwd = repo | 15–20 ms | 11–14 ms; 13 tools, all `readOnlyHint: true` | `trellis_workspace_describe`: 1.6 s on the first call, which loads the workspace. `trellis_search_symbols`: 0.36 s |
| `combine mcp` to the live `combined` | 35 ms | 17 ms; 6 tools, no annotations | `list_panels`: 16 ms |

- **Version negotiation.** Asked for `2025-06-18`, trellis answered `2025-11-25`. The daemon's client must check the negotiated version against the versions it knows.
- **Loaders need `structuredContent`.** trellis puts its real result there; the text is only a one-line summary.
- **Clean exit.** Both servers exit 0 when stdin closes.
- **Lifecycle.** Start-up is cheap, about 15–35 ms, but trellis's first call is slow.
  - Keep one daemon-owned process per approved server and working directory, and stop it after an idle period.
  - Don't start one per loader run.
- **No sharing.** The agent's own stdio process can't be shared, because its pipes belong to the agent. The daemon runs its own instance. 11 `trellis mcp` processes from other agents were already running, and the probe's 12th worked alongside them three times. Whether every server tolerates concurrent instances is a guess; a failure would surface as that source's error.

## Remote servers

- **OAuth (linear).** The daemon can't reuse the agents' tokens, and SPEC already says it won't. SPEC's "the daemon signs in itself" also has a problem: the usual native-app OAuth redirect is a loopback HTTP listener, which conflicts with "no listeners". M3 needs either a flow without a listener (device authorization, where supported) or a redirect the Combine app catches with a custom URL scheme, the app then handing the token to the daemon over the existing connection. Not tested.
- **Static-header servers (github).** The credential sits in `headers`, or in the env they reference.

## Security, against SPEC's threat model

- **Approval stays the boundary.** `.mcp.json` comes from the repo, so a pulled repo can propose any command. SPEC's model holds up: proposals only, approval bound to a hash of the launch definition, and suspension when the definition changes.
- **Gap: secrets in `env` and `headers`.** SPEC stores and launches with a fixed env. For servers whose config holds secrets, the recommendation is:
  - approve `env` and `headers` by key name plus a hash of each value;
  - read the values from the source config at launch, so a changed value suspends the approval;
  - never copy the values into `settings.json`, logs or the audit;
  - show masked values in the approval prompt.
- **Annotations aren't evidence.** Combine's own tools carry none, and trellis's are just its own claim. Per-tool approval stays.
- **Server processes need limits.** A launched server runs with the user's rights, outside the isolate, the same trust as an allowlisted CLI. It needs the same limits: a per-call timeout, an idle stop, and a kill when the daemon exits.

## For M3

1. A discovery module with one adapter per config format, producing proposals with secrets masked.
2. An approval record holding the definition hash plus `env` and `headers` key names and value hashes, never the values.
3. A source runner: one daemon-owned process per approved server and working directory, with an idle stop, a per-call timeout and a version check, passing `structuredContent` to loaders.
4. An OAuth design without a listener, settled before any remote MCP source is built.
5. A small separate follow-up: `readOnlyHint` on `list_panels` and `panel_status`.
