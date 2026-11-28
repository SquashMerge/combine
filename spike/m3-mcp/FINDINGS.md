# M3 experiment: reading agents' MCP servers

For #107. Run on the mini, 2026-11-28.

## Summary

The question: can the daemon, running next to a repo, use the MCP servers that repo's agents already have configured as loader sources?

**Answer:** yes for local stdio servers. The daemon can launch its own copy and call read tools in milliseconds. Remote OAuth servers need their own sign-in, and claude.ai connectors can't be reached.

Most of what this implies is already in SPEC's "The agents' MCP servers" section. The experiment adds proposals for two open points, secret-bearing definitions and OAuth without a listener; see "SPEC already specifies" and "The experiment proposes".

`spike/m3-mcp/` holds two throwaway scripts, outside the Cargo workspace, with nothing depending on them:

- **`inventory.py <project-dir>`** lists the server definitions the agent configs hold for a project. It is read-only. For each server it prints:
  - the source and the server name;
  - the transport;
  - for stdio, the executable's basename and how many arguments follow it;
  - for HTTP, the URL reduced to `scheme://host[:port]/path`;
  - whether any `env`, `headers`, `environment` or `oauth` keys are present.

  It never prints argument values, URL userinfo or query strings, or the values under those keys. A synthetic config with `--token=…`, URL userinfo, a query key and an `Authorization` header produced no secret in the output.
- **`probe.py`** is a stdio client limited to reviewed servers and calls. Anything else is refused, whatever the server's annotations say.
  - **Launch.** It starts the server with a minimal child environment, `PATH` and `HOME` only. It sends `initialize`, `notifications/initialized` and `tools/list`, makes at most one allowlisted read call, and times each step.
  - **Output.** It prints:
    - the timings and the negotiated protocol version;
    - tool names and their annotation flags;
    - result content types and sizes, and `structuredContent`'s top-level keys;
    - JSON-RPC error codes, not their messages.

    It prints no arguments, URLs, server strings, error messages or result text.

### Probe invocations

| Command | Launches | Calls, with exact arguments |
| --- | --- | --- |
| `python3 -I probe.py --server trellis --cwd <repo> --call workspace_describe` | `trellis mcp` | `trellis_workspace_describe` `{"schemaVersion": 1}`; the argument is required, and without it the tool answers an error |
| `python3 -I probe.py --server trellis --cwd <repo> --call search_symbols` | `trellis mcp` | `trellis_search_symbols` `{"schemaVersion": 1, "query": "PanelStore"}` |
| `python3 -I probe.py --server combine --cwd <project> --call list_panels` | `/opt/homebrew/bin/combine mcp --socket <combined.sock>` | `list_panels` `{}` |
| `python3 -I probe.py --server combine --cwd <project> --call panel_status` | same | `panel_status` `{"panel": "panel-1048577"}`, the S9 demo panel |

## What's discoverable

- **Project `.mcp.json`.** For `combine`: `trellis` (stdio, `trellis`, 1 argument). For the M2 demo project: `combine` (stdio, `combine`, 3 arguments). Neither has env.
- **`~/.claude.json`.** No user-scope servers. Local-scope servers exist for 2 other projects, which weren't listed. The file also holds account data, so a daemon must parse only its `mcpServers` subtrees and never log the file.
- **opencode.** The project's `opencode.json` has `trellis` (local, `command` as an argv array). Its config format differs from Claude's, so discovery needs one adapter per agent format.
- **Claude Code plugin servers.** These live under `~/.claude/plugins/.../.mcp.json`, including a `.trash` folder of removed plugins.
  - `linear` is HTTP (`https://mcp.linear.app/mcp`) with OAuth and no static headers.
  - `github` is HTTP with `headers`. The value wasn't read; it's probably a bearer token, but that's a guess.
  - Telling enabled plugins from leftovers needs Claude Code's plugin state, which is fragile. That's a guess.
- **claude.ai connectors** (Atlassian, Gmail, Drive and others) aren't in any local file, so the daemon can't reach them.

## Local stdio servers

| Server | initialize | tools/list | Read call |
| --- | --- | --- | --- |
| `trellis mcp` 0.2.2, cwd = repo | 10–20 ms | 5–14 ms; 13 tools, each `readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, `openWorldHint: false` | `trellis_workspace_describe`: 1.6 s on the first run, then 0.25 s. `trellis_search_symbols`: 0.36 s on the first run, then 46–77 ms |
| `combine mcp` to the live `combined`, cwd = demo project | 20–35 ms | 17–18 ms; 6 tools, no annotations | `list_panels`: 16–18 ms. `panel_status`: 17 ms |

- **First runs were slower.** The first trellis runs came before the probe was reworked, inheriting the caller's environment. The reruns used the minimal environment. Why the reruns were faster isn't known; an index cache warmed by the first runs is a guess.
- **Results.**
  - trellis answers with one short text item, about 100 bytes, and its real result in `structuredContent`. Its top-level keys are `data`, `workspace`, `partial`, `truncated`, `truncationReason`, `warnings`, `catchingUp`, `evidenceBasis`, `requestId` and `schemaVersion`. Loaders need `structuredContent`.
  - Combine's tools answer JSON as text, about 400–500 bytes, with no `structuredContent`.
- **Version negotiation.** Asked for `2025-06-18`, trellis answered `2025-11-25`, and Combine answered `2025-06-18`. A client must check the negotiated version against the versions it knows.
- **Environment.** Both servers ran with `PATH` and `HOME` only, so neither needs the caller's wider environment.
- **Exit.** Both exit 0 when stdin closes.
- **Lifecycle.**
  - Start-up costs 10–35 ms. trellis's first call can be slow.
  - Keep one daemon-owned process per approved server and working directory, and stop it after an idle period. Don't start one per loader run.
- **No sharing.** The agent's own stdio process can't be shared, because its pipes belong to the agent, so the daemon runs its own instance.
  - 11 `trellis mcp` processes from other agents were already running here, and the probe's instances ran alongside them repeatedly.
  - Whether every server tolerates concurrent instances is a guess. A failure would surface as that source's error.

## Remote servers

- **OAuth servers (linear).** The agents' tokens can't be reused, and SPEC already says they won't be. The usual native-app redirect is a loopback HTTP listener (RFC 8252), which conflicts with the daemon's no-listener rule. Two options remain, both **untested and provider-dependent**:
  - the device authorization flow, which only some providers support;
  - a redirect the Combine app catches through a custom URL scheme, which only some providers allow.

  An app-caught redirect also means the app holds a token that the daemon needs. Moving it would take its own protocol message, plus a decision on custody: which side stores it, where, and how it's revoked. That decision belongs to M3's design, not to this experiment.
- **Static-header servers (github).** The credential sits in `headers`, or in the env they reference, so it falls under the secrets point below.

## SPEC already specifies

From "The agents' MCP servers" and the Security model:

- discovered servers are **proposals**, and nothing launches until its launch definition is approved;
- the approval is bound to a hash of the exact launch definition (executable path, args, env, cwd, URL);
- a changed definition **suspends** the approval and its tool approvals until they're approved again;
- tools are approved **one by one**, and `readOnlyHint` only pre-fills suggestions;
- remote OAuth servers: the daemon signs in itself and **doesn't borrow the agents' tokens**;
- claude.ai connectors are out of reach, so agents push snapshots instead.

The experiment found nothing that argues for loosening any of these. A pulled repo's `.mcp.json` can propose any command, which is exactly why approval is the boundary. The tool annotations were no help either: Combine's tools carry none, and trellis's are only its own claim.

## The experiment proposes

These are not in SPEC.

- **Secret-bearing values in `env` and `headers`.** SPEC launches with the approved env, which for some servers holds secrets. Copying those into `settings.json` would put credentials in a file. Proposal:
  - **One snapshot.** At launch, read the definition from its source config into one in-memory snapshot. Validate that snapshot against the approval, and launch from the same snapshot, so nothing can change between the check and the launch.
  - **Approval identity.** Make `env` and `headers` part of the approval identity, by key name and value.
  - **No raw digests.** Don't persist a plain per-value digest: a short or low-entropy secret could be guessed from its hash. Use a keyed hash with a daemon-local key, or compare against the source at launch and store no value-derived data at all.
  - **Never write the values out.** They stay out of `settings.json`, logs and the audit, and the approval prompt shows them masked.
- **Limits on launched servers.** A launched server runs with the user's rights, outside the loader isolate, the same trust as an allowlisted CLI. It needs the same limits: a per-call timeout, an idle stop, a minimal environment by default, and a kill when the daemon exits.
- **A discovery module** with one adapter per config format: `.mcp.json`, `~/.claude.json` user and local scope, opencode, and Claude plugins (enabled plugins only, if wanted). Its output is proposals with arguments and secrets masked, as `inventory.py` does.
- **A source runner** that keeps one process per approved server and working directory, with an idle stop, a per-call timeout and a version check, and passes `structuredContent` to loaders.
- **An OAuth design** settled before any remote MCP source is built, choosing between the device flow and an app-caught redirect with its token-custody decision.
- **A small separate follow-up:** add `readOnlyHint` to Combine's own `list_panels` and `panel_status` tools.
