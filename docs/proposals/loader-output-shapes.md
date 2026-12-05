# Proposal: loader output and standard record types

Status: **draft, revised with the owner's decisions of 2026-11-29 and opencode's reviews** (#107, `.reviews/opencode-159.md` and `opencode-160.md`). No code. Based on SPEC rev 48 (main 5cfc914).
- **Settled:** the decisions listed in section 14.
- **Starting values:** the shapes, fields and caps elsewhere, which stay open to the owner's reaction before they go into SPEC.
- **Superseded in part** by `kinds-and-groups.md` (#214): groups are plugins, M4's detail and diff record types, and kinds that arrive as plugin files (its section 16).

#107 left one thing open: the concrete shape of what a loader returns for the common record types, including the envelope, the fields each type requires, paging, freshness and errors. This draft proposes those. It also covers:
- the config parameters a plugin panel type declares (#141);
- the space settings they default from;
- how all of it is approved, survives a restart, and reaches the client.

It builds on decisions already taken:

- **MVC (owner, 2026-11-28).**
  - The loader is the controller.
  - The record types, defined as JSON Schemas, are the model.
  - The view is drawn automatically from the model for now.
  - Kinds and the view language stay in M4.
- **Plugins provide panel types; groups are layouts only (#107).**
  - A panel instance is a plugin's panel type plus its parameters, referenced as `plugin@major/panel`.
  - Groups resolve only against installed plugins and run nothing.
  - Custom panels are plugins too.
- **Config parameters (#141).** Each panel type declares the parameters it needs. The app asks for them when a panel of that type is added, and the loader receives them as input.
- **Already in SPEC:**
  - the loader `ctx` API, the isolate, run generations, refresh policies, the limits and the threat model;
  - repo-origin trust and the execution manifest;
  - source paging (`next_cursor`, `truncated`, append and snapshot modes);
  - the validation pipeline;
  - `IssueRef`, `IssueRow` and state normalization.

  This draft keeps all of them. Where it changes one, it says so.
- **Event bus.** It is a separate track (E1–E3, `space-event-bus.md`). A loader re-run by an event reads `ctx.event`.
  - **Relationships live in loader results,** never in events (section 2).
  - **Event facts can be shown while they last.** E3's `Events` view shows them while the space's ring holds them, through a bounded projection onto `log` (section 13).
  - **Event text is never persisted** (section 8).

The short version:

- **A loader returns one envelope**, `{ type, records, page, as_of, errors }`. The daemon adds a trace of the `ctx` calls it actually made. That trace is an observation; everything in the records stays the loader's claim.
- **Each record type is a versioned JSON Schema that Combine ships,** named `combine/<name>@<major>`, in lockstep with the daemon and the app. A plugin panel type declares the one type it produces, and the daemon validates every record against it.
- **There are six standard types for M3:** `row`, `issue`, `pull_request`, `check`, `log` and `series`.
- **Identity uses one `Ref` shape,** `{ backend, site, scope, id }`. Records point at records in other services through `links` that carry a short summary of their target. Correlating is the loader's job.
- **Auto-rendering is a fixed mapping** from type to Table, Log or Chart.
- **Parameters** are a small JSON Schema subset. They cover only what the space doesn't imply.
- **Space settings.** A space has a committed settings file, `.workspace/settings.json`, that parameters default from. Settings and group values that arrive from a repo are approved once on each host, through SPEC's existing repo-origin approval.
- **No disk cache of results in M3.** After a daemon restart, panels come back with their config and reload.
- **Results over 1 MiB are pulled by the client in bounded chunks.**

## 1. The envelope

A loader's default export returns one object:

```js
// panels/pr-list/loader.js in the github plugin
import { ok } from "@combine/loader";

export default async function load(ctx) {
  const prs = await ctx.cli.run("gh-pr-list", { state: ctx.params.state, limit: ctx.params.limit });
  return ok("combine/pull_request@1", prs.map(toPullRequest), {
    page: { next_cursor: null, truncated: prs.length >= ctx.params.limit },
  });
}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `type` | yes | The record type, exactly as the panel type's manifest declares it (`combine/pull_request@1`). A mismatch is `invalid_output`. |
| `records` | yes | The records, each valid against the type's schema. |
| `page` | when the panel type declares `paging` | `{ next_cursor: string \| null, truncated: bool }`, exactly SPEC's paging. Without `paging` it must be absent. |
| `as_of` | no | RFC 3339 time: when the data was true at its source, if the loader knows better than the daemon (section 6). |
| `errors` | no | Per-source problems that didn't stop the run: `[{ source, code, message }]` (section 7). |

- **A bare array is shorthand** for `{ type: <declared type>, records: [...] }`. It is allowed only when the panel type declares no `paging`, as SPEC already allows.
- **Unknown top-level fields are refused** (`invalid_output`).
- **What the client receives** is the envelope plus the daemon's own fields:
  - `result_id`: unique per published result, used by the transfer in section 9;
  - `run_at`;
  - `revision`;
  - `generation`;
  - `trace` (below).

**The trace: calls observed, not claims verified.**

- **What it is.** The daemon records the `ctx` calls the run actually made: `trace: [{ kind, label, outcome }]`.
- **Each entry carries a label the daemon chose, never anything the loader asked for.** So no arguments, paths, terminal text, event payloads or error text appear:

  | `kind` | `label` |
  | --- | --- |
  | `cli` | the allowlist entry's own label |
  | `mcp` | the approved server's label and the tool name |
  | `file` | `project file`, with no path |
  | `terminal` | `terminal`, with no id |
  | `event` | the topic, which is a declared name, never a payload (E3) |
- **A denied call names nothing.** A call to something that isn't approved is `{ kind, label: "not approved", outcome: "denied" }`, so a loader can't put a chosen string into the trace by asking for it.
- **Outcomes:**
  - `ok`;
  - `failed`;
  - `denied`;
  - `timeout`;
  - `cancelled`;
  - `cached`: answered from a fresh source-cache entry, with no fetch;
  - `shared`: answered by another run's in-flight fetch of the same source.
- **Caps:** at most 64 entries and 8 KiB encoded. Beyond that the daemon keeps a count of the dropped entries.
- **What it means.** The trace shows which calls happened. It is not evidence that a given row or link came from them. `ref`, `links`, `as_of` and loader-written `errors` stay the loader's claims, and the UI labels the trace "calls made", nothing stronger.
- **What it doesn't replace.** The trace isn't part of any cache key. Source-approval identity (the allowlist entry, the server approval) still belongs to authorization and cache identity, as SPEC's cache key already says.

## 2. Identity, links and extensions

**`Ref`** is SPEC's `IssueRef`, made general and given a site:

```json
{ "backend": "github", "site": "github.com", "scope": "squashmerge/combine", "id": "145" }
```

- **`backend`:** the service (`github`, `jira`, `linear`, `gitlab`, ...), lower-case, 1 to 32 bytes.
- **`site`:** the instance's host name, lower-case, 1 to 253 bytes: `github.com`, a GitHub Enterprise host, `acme.atlassian.net`, `linear.app`. Two GitHub instances can't collide.
- **`scope`:** that service's namespace, 1 to 256 bytes:
  - `owner/name` for GitHub;
  - the project key for Jira, which `site` already makes unique;
  - the workspace and team for Linear (`acme/ENG`), as SPEC rev 48 has it, because `linear.app` is shared by every workspace.
- **`id`:** the service's own key (`145`, `PROJ-45`, `ENG-7`), 1 to 128 bytes.
- **Case:** the loader normalizes case the way the service compares it. GitHub's `scope` is lower-cased, because GitHub ignores case in owner and repo names; Jira and Linear keys are upper-cased. `@combine/loader`'s `ref()` does this for the known backends. Other backends are compared exactly as given.
- **Uniqueness:** the four fields are unique within one record type. A record's `ref` is its identity, compared as canonical JSON. That makes it:
  - the source-paging key (`/ref`);
  - the dedup key across pages and refreshes;
  - what a selection stores, in M4.

**`links`** point from a record to records elsewhere. A link is `{ rel, type?, ref?, url?, label, state? }`:

- **`rel`:** `implements`, `fixes`, `relates`, `blocks`, `blocked_by`, `parent` or `checks`.
- **`type`:** the target's record type name without its version (`issue`, `pull_request`, `check`). It is required when `ref` is present, because a `Ref` is unique only within a type.
- **`ref` and `url`:** at least one is required. A link with only a `url` is a plain cross-reference that Combine can't match to another panel's record.
- **`label`:** required, at most 512 bytes. For example `PROJ-45 Fix login`.
- **`state`:** optional, and only on a link with `type` and `ref`. It is a word of the `type`'s state enum, validated against it. A URL-only link carries no `state`.

**A link holds a short summary of its target, never the target itself (owner, 2026-11-29).** "This PR implements PROJ-45" lives in the PR record, with PROJ-45's label and state.
- **Links are data in the loader's result.** The relationship returns whenever the loader runs again, including after a daemon restart (section 8).
- **Events are not for relationships.** An event (`space-event-bus.md`) says that something happened. It can trigger a refresh through E3's `OnEvent`, but it never holds a relationship.

**The loader does the joining.** The daemon joins nothing. `@combine/loader` has small pure helpers for this:
- `issueKeys(text, patterns)`, which finds keys like `PROJ-45` in a branch, title or body;
- `ref(...)`;
- `link(...)`.

**`ext`** holds plugin-specific fields, keyed by plugin name: `ext: { "github": { "mergeable": "clean" } }` (owner, 2026-11-29).
- **Who may write which key.** A record may carry only the producing plugin's own key. The daemon refuses any other name, so a key's presence means that plugin wrote it.
- **Validation.** A plugin may ship a schema for its block in its manifest. The daemon then validates against it, and refuses unknown keys.
- **Size.** The block counts toward the record's size caps.
- **What it changes in SPEC:** it replaces SPEC's untyped `extra` on `IssueRow`.

## 3. The standard record types (M3)

Combine ships these schemas (owner, 2026-11-29: this set for M3).
- **Times** are RFC 3339 strings.
- **`url` fields** are absolute `https` or `http` URLs with no edge whitespace or control characters. The client only ever opens them through `open_url` (section 4).

### `combine/row@1`: a generic table row

This is for anything that isn't one of the other types: a Trellis summary, a deploy list, a file listing.

```json
{ "key": "api-gateway", "url": "https://grafana.example/d/api", "cells": { "service": "api-gateway", "p95_ms": 182, "status": "Degraded", "owners": ["ana", "li"] } }
```

- **`key`:** a string, required, unique in the result. It is the source-paging key, `/key`.
- **`url`:** optional. It is where a row click goes.
- **`cells`:** required, at most 32 entries. Each value is a scalar (string, number, boolean or null). The exception is a column the manifest types as `tags`: its value is a list of at most 16 strings of at most 64 bytes each.
- **Columns:** the panel type's manifest declares them, each with an id, a label and a type: `text`, `number`, `time`, `url`, `state`, `user` or `tags`. A cell whose value doesn't fit its column's type is `invalid_output`.

### `combine/issue@1`

These are SPEC's `IssueRow` fields, except that `ref` gains `site` and `extra` becomes `ext`.

- **Required:**
  - `ref`
  - `title`
  - `state`: `Open`, `InProgress` or `Closed`, per SPEC's state normalization
  - `native_state`
  - `url`
  - `assignees` and `labels`, both lists of strings
  - `updated_at`
- **Optional:** `priority` (`Urgent`, `High`, `Medium`, `Low` or `None`, with `native_priority`), `links` and `ext`.

### `combine/pull_request@1`

- **Required:**
  - `ref`
  - `title`
  - `state`: `Open`, `Draft`, `Merged` or `Closed`
  - `author`
  - `url`
  - `head` and `base`
  - `updated_at`
- **Optional:**
  - `checks`: `{ state: "Passing" | "Failing" | "Pending" | "None", total, failed }`
  - `review`: `{ state: "Approved" | "ChangesRequested" | "ReviewRequired" | "None" }`
  - `additions` and `deletions`
  - `links`, where the linked Jira or Linear issue goes
  - `ext`

### `combine/check@1`: a CI run or check

- **Required:**
  - `ref`
  - `name`
  - `state`: `Queued`, `Running`, `Passed`, `Failed`, `Cancelled` or `Skipped`
  - `native_state`
  - `url`
- **Optional:**
  - `subject`: `{ type, ref }` of the PR or commit it ran for (the type is required, as for links)
  - `started_at` and `finished_at`
  - `ext`

### `combine/log@1`: one log line

- **Required:** `at` and `text`, where `text` is one line of at most 4 KiB.
- **Optional:** `level` (`error`, `warn`, `info` or `debug`), `source` and `ext`.
- **No id; order is the identity (owner, 2026-11-29).**
  - A result lists lines in the order the source gave them.
  - A refresh replaces the panel's lines with the new result.
  - A log panel type declares no source `paging`.
- **Retention.**
  - A log result over the 8 MiB result cap is `invalid_output`, like any other type (section 5).
  - Within that cap, the daemon cuts the result to its newest 5,000 lines (SPEC's retention) before publishing it. The panel then says "showing the newest 5,000 lines".
  - The cut is at whole lines, never part of one. 5,000 lines of 4 KiB would be about 19.5 MiB, so for long lines the byte cap is reached first, and the loader has to return fewer lines.

### `combine/series@1`: one data point

- **Required:** `series` (the line or bar group), `x` and `y` (a number).
- **What `x` is.** The panel type's manifest declares `x_axis: "time"` or `x_axis: "category"`, and every point must match it. With `time`, `x` is an RFC 3339 time and the Chart draws lines. With `category`, `x` is a string and the Chart draws bars.
- **`unit`:** optional, at most 32 bytes. All points of one `series` share one unit, and a mismatch is `invalid_output`.
- **Points:** two points with the same `series` and `x` are `invalid_output`.
- **Paging:** a series panel type declares no source `paging` in M3.
- **`ext`:** optional.

### Not in M3

These wait for M4's kinds, because they need the view language to show more than a table:
- the detail records (`issue_detail`, which SPEC already has as `IssueDetail`, and `pull_request_detail`);
- `diff`, `commit`, `review`, `deployment` and `file`.

They join the registry with the same naming and the same `Ref`.

## 4. Auto-rendering (the view, for now)

The client draws a panel from its record type and the panel type's **descriptor**. The descriptor is the manifest's view inputs: a `row` panel's columns, and a `series` panel's `x_axis`.
- **They arrive together.** A result is announced with the panel revision and the descriptor hash it was validated against, and the client draws it only with that descriptor.
- **An install changes the descriptor.** A plugin install or update that changes the descriptor changes the panel revision, so a result is never drawn with columns from another version.

| Type | Renderer | What's shown |
| --- | --- | --- |
| `row` | Table | The manifest's columns, in order |
| `issue` | Table | ID, title, state, assignees, updated; plus "linked" when any record has `links` |
| `pull_request` | Table | Number, title, state, author, checks, review, updated; plus "linked", showing each link's label and state, for example `PROJ-45 · In progress` |
| `check` | Table | Name, state, subject, finished |
| `log` | Log | `at`, `level`, `text`; tail with pause |
| `series` | Chart | Lines or bars by `x_axis`, one series per `series` value |

- **The renderer-input check still runs.** This is SPEC's validation step 3. The auto-rendering is a fixed binding, so step 2 (binding a kind's view) has nothing to do in M3, but each record is still checked against its renderer's input contract.
- **States** are drawn as a glyph plus the word, with the same tokens and contrast rules as the rail.
- **A row click opens the record's `url` in M3 (owner, 2026-11-29).**
  - `row` uses its optional `url`. A row without one isn't clickable.
  - Setting group state from a row is M4's selection.
- **`open_url` rules apply to every URL:**
  - `https` and `http` only;
  - opened only on the user's click or Enter, never automatically;
  - never fetched to show a preview.
- **Remote text is text.** Every string from a record, a link or an error is drawn as text. It is never markup, a formatter, an action or a URL to fetch.
- **The Table renderer's promises apply:** sort, filter, copy, keyboard navigation and virtualisation.

## 5. Limits on what reaches the client

> **Superseded by SPEC rev 63 (#157).** The caps, the one-frame pull and the memory budgets below are replaced by SPEC's Loader output (Caps), Limits and Version 11 messages. The values here are history.

- **One result.** At most 8 MiB encoded. A bigger one is `invalid_output`, with the size.
- **One record.** At most 16 KiB encoded.
- **Every table result sent.** A `row`, `issue`, `pull_request` or `check` result sent to a client holds at most 10,000 records (SPEC's "Table rows sent to a client"). That applies whether the panel pages or not.
  - An unpaged or snapshot result over 10,000 records is `invalid_output`, even when it is under 8 MiB.
- **Appended source pages.** For one panel the daemon keeps at most 10,000 records and at most 8 MiB, summed over every appended page.
  - **Where the cut happens.** The daemon cuts at whole records, at the end, when it appends a page: it keeps the earlier records and drops whatever of the new page doesn't fit.
  - The panel then shows "showing the first <n>" and stops offering more.
  - So two pages of 10,000 rows, or of 8 MiB, can never both be kept, though each page fits on its own.
- **Kept and sent are the same.** What the daemon keeps for an appended panel is exactly what it sends.
- **Across a host.** Each store has its own budget and its own rule:
  - **Results.** In-memory results are at most 256 MiB. Past that, the daemon drops the least recently shown panels' last good results first.
  - **Source cache.** The shared source cache is at most 128 MiB, with its own rule. Past that, it evicts the least recently used entries that no in-flight run is waiting on. An entry bigger than 16 MiB, an eighth of the budget, isn't cached at all: the run that fetched it uses it, and the next run fetches again.
  - **Recovery after eviction.**
    - A panel not shown anywhere whose result was dropped shows "Loading…" and reloads when it's next shown.
    - A panel a client is showing whose current result is evicted is never left waiting: the daemon re-runs it at once, admitted like a manual refresh, whatever its refresh policy, `Manual` included. It then announces the new result.
  - A client keeps complete results for at most 64 MiB of panels per host. It drops results of panels it isn't showing, and pulls them again when they're shown.
  - These are starting values.
- **Field caps** (starting values), measured on the JSON-escaped form, as E1 does for agent text:

  | Field | Cap |
  | --- | --- |
  | `title` and a link's `label` | 512 bytes |
  | other strings | 4 KiB |
  | `links` per record | 32 |
  | `labels` and `assignees` | 64 entries each |
  | `ext` | 4 KiB per record |
  | `errors` | 32 entries, each `message` at most 1 KiB |

  A value over its cap is `invalid_output`, not cut silently, so a loader learns about it while it's being written.
- **The MCP path** keeps one frame per reply. `panel_status` and `run_loader` return:
  - the counts;
  - **up to** 20 records and 5 errors, as many as fit, with the whole encoded reply at most 64 KiB (four maximum-size records already fill it);
  - never the whole result.

  The daemon checks the audience (section 8) **before** it picks the sample. It only ever samples results its caller may see.

## 6. Freshness

This is SPEC's model, applied to results:
- **Fresh and stale.** A source cache entry is fresh until its interval has passed, as SPEC says, and stale after that.
  - An `Interval` panel shows a stale mark once its result is older than one interval, the same window. The two-interval rule in the first draft is gone.
  - A `Manual` or `OnEvent` panel has no interval. It shows "updated 3 min ago" and no time-based stale mark.
  - Any panel whose last run failed is marked stale.
- **`as_of`.**
  - **Default:** the oldest fetch time among the sources the run used. A run answered from a source cache entry fetched earlier therefore never looks newly sourced just because the run finished now.
  - **A pure result** (from params only, with no source and no event) has `as_of` equal to the run's finish time.
  - **An event-only result** (it read events and no source) has `as_of` equal to the time of the newest event it read. That can be earlier than the run's finish.
  - **Override:** a loader may set an older `as_of`, never a newer one.
  - **Display:** the header shows "updated <n> ago" from `as_of`.

## 7. Errors, empty and partial results

- **A run that throws, times out or returns invalid output** is an error on the panel:
  - **Codes:** `loader_error`, `time_limit`, `memory_limit`, `invalid_output` (with the record index and JSON pointer) or `not_approved`.
  - **The last good result stays, greyed** (SPEC), but only while the panel's input is still authorized.
  - **Hiding on revocation wins.** If the panel's approval was revoked, its manifest changed, its space changed or its trust changed, the last good result is hidden at once. That holds even while a new run hasn't published anything, and over section 9's "keep showing the last complete result".
- **An empty result with errors is a failure,** not an empty table. Zero records plus a non-empty `errors` list is shown as an error, and the last good result stays.
- **A partial result** is records plus a non-empty `errors` list.
  - It replaces the last good result.
  - The panel shows a one-line notice naming the failed sources. The codes are `source_failed`, `source_timeout`, `auth_required`, `rate_limited` and `not_found`.
  - **Backoff stays per source key.** The run counts as a success for the panel, and the failed sources back off on their own (SPEC "Backoff after a timeout or failure").
  - So a loader correlating `gh` with Jira shows its PRs while Jira is down.
- **No logging of untrusted text.** The daemon logs none of these:
  - record text;
  - error `message`s;
  - exception text or stacks;
  - CLI stderr;
  - validation snippets;
  - MCP and `panel_status` output.

- **The redaction boundary: daemon codes and safe summaries, not source text.** SPEC has no loader-diagnostic redactor, and a CLI's stderr or an MCP error can hold a credential. So:
  - **Source failures.** A failed source call reaches the client and agents only as a daemon-owned code plus a summary the daemon writes from facts it controls, such as `gh exited with status 1` or `jira.search timed out after 10 s`. Never the source's stderr, error text or stack.
  - **This starts at `ctx`.** The error that `ctx.cli.run` or `ctx.mcp.call` rejects with already holds only that code and summary. The raw CLI or MCP diagnostic never reaches the loader, so a loader that rethrows it, or copies it into `errors`, can't route around the summaries.
  - **Loader `errors[].message`.** The loader wrote this text, so it is the loader's claim. It is capped at 1 KiB, shown as text and never logged. A loader author is responsible for not copying source diagnostics into it.
  - **Exceptions.** A loader exception shows its message and the loader's own stack line, capped at 1 KiB, as `run_loader` already does. It is never logged.

## 8. Restart: no disk cache in M3 (owner, 2026-11-29)

- **No loader result is written to disk in M3.**
  - The daemon keeps each panel's last good result in memory only, so it can be shown greyed while a refresh runs.
  - After a daemon restart, panels come back with their config (`panel.json`, parameters, space settings) and show "Loading…" while their loaders run again.
- **What "survives a daemon restart" means.** The M3 done criterion becomes: the panels and their config return, and reload by themselves.
- **One initial load after a start.** Every panel gets one load when the daemon starts, whatever its refresh policy. Otherwise a `Manual` or `OnEvent` panel would sit at "Loading…" until a click or an event.
  - The load runs only if the panel's manifest is approved on this host and its effective inputs are available, resolve and validate. A panel that fails any of these shows that state instead.
  - In M4, a client-dependent panel waits for its client's input, or an agent's explicit input, as SPEC's Background refresh says.
  - It is admitted like a background refresh, last in the queue.
- **Audience is kept in memory, not only on disk.** A result in memory carries its audience, and every way out checks it before serving anything. There are two checks, one for each kind of caller:
  - **An app connection** gets a result, through announcements and the chunk pull (section 9), only while it watches the result's space.
  - **An MCP caller** doesn't watch a layout: `mcp_open` fixes its space. `panel_status` and `run_loader` may sample a result only for their resolved caller space and the explicit input the caller is allowed to pass (SPEC Background refresh).
  - **For both:** a result derived from another client's E4 group-local event is never served. A group-local event's result goes only to the connection and group instance the event belonged to (`space-event-bus.md`).
- **E3's cursors stay in the effective input.** The triggering event's cursor and the `ctx.events.recent` read-through cursor are part of the run's effective input, as E3 says. Runs from different events therefore never share a result.
- **No E3 event text is persisted.** That includes agent payloads, `msg` and titles.
  - A run that read an event holds whatever it copied from the event only in memory, like any result.
  - With no result cache on disk, there is no persistence rule to get wrong.
- **What this changes in SPEC (a proposal note).**
  - SPEC's `<daemon cache>/sources/` ("last good data per source key") is not used in M3.
  - The per-source cache entries, freshness and in-flight dedup described under Refresh and cache stay, held in memory.
  - A later milestone that wants results on disk needs a durable result identity: the plugin bytes, config, schema, space, effective parameters, source approval and cursor. It also needs a trust recheck before serving.

## 9. Getting a result to the client: bounded pull (owner, 2026-11-29: results over 1 MiB are paged over the wire)

> **Superseded by SPEC rev 63 (#157).** The chunked pull is dropped: a client pulls a result with `get_panel_result` and gets one `panel_result` frame, and `result_gone` stays as an error code. See SPEC's Version 11 messages.

A result is cached whole in the daemon, up to 8 MiB. The client pulls it in chunks, so a large result can't crowd out terminal output:

- **Announce.** A panel's new result is announced, never pushed in full. The announcement goes inside the existing panel push, carrying:
  - `result_id`, `bytes` and `chunks`;
  - the panel revision and the request generation it belongs to (SPEC Loader runs);
  - the descriptor hash (section 4).
- **The current generation and revision rule holds at every step.** A result is announced only if its run is still the connection's current generation and revision. A chunk is served only for that current result. The client draws only a result whose generation and revision are still current when its last chunk arrives.
- **A result ID isn't a bearer key.**
  - The daemon keeps, for each (connection, panel), the one `result_id` that connection is currently authorized to see.
  - A chunk request naming any other ID, even a valid one held for another connection, gets `result_gone`.
- **Pull.** The client asks for `get_result_chunk { panel, result_id, index }`. The reply carries `{ result_id, index, chunks, bytes }` and one slice of the encoded result.
  - **The 256 KiB cap is on the frame.** It covers the whole encoded reply, including the frame header, the metadata and the escaping added by carrying the slice inside a JSON string. The daemon sizes each slice so the finished frame fits before it reaches the writer.
  - SPEC's 32 MiB decoded-frame bound still holds.
- **Terminal output isn't queued behind chunks.** Request counts alone don't bound the bytes ahead of terminal output on the shared writer, so the writer gets an explicit rule:
  - Chunk replies go in their own low-priority queue on the connection's writer, never in the batch that terminal output follows.
  - On each flush the writer first sends everything else, in SPEC's usual order: control messages, then terminal output. Only then does it send at most one chunk frame.
  - An in-progress frame can't be preempted. So terminal output waits at most one whole chunk frame of at most 256 KiB, not four 1 MiB replies.
  - Each connection also has at most 4 chunk requests in flight, and each panel at most one. The focused tile goes first.
- **Completion.**
  - The client reassembles chunks in index order and draws only when `index = chunks − 1` has arrived and the bytes match.
  - Until then it keeps showing the last complete result, unless section 7's hide-on-revocation rule applies.
  - It holds at most one partial result per panel, and at most 16 MiB of partial results in all. Past that, it drops the oldest partial and pulls that panel again later.
- **`result_gone`** answers a chunk request for a result that is:
  - superseded by a newer run;
  - invalidated by a change to its inputs, its space or its trust;
  - evicted (section 5);
  - or not this connection's current result.

  The client then abandons the partial result and waits for the next announcement.
  - A panel the client is showing always gets one, because an evicted visible result is re-run at once (section 5).
- **Cancel and reconnect.**
  - Cancelling is just not pulling.
  - After a reconnect the client starts again from chunk 0 of the current `result_id`.
  - Result IDs don't survive a daemon restart, which is consistent with section 8.
- **Protocol.** These messages land in M3's protocol bump, bundled with E3's client messages. E4's emits stay separate.

## 10. Config parameters of a panel type (#141)

**What a parameter is for (owner, 2026-11-29).** Loaders run their CLIs in the space's own directory (SPEC Data sources: a fixed cwd, the project), so `gh` finds the repository from its git remote. Parameters are only for what the space doesn't imply: a Jira project key, a query, a different repo, a limit. There is no git-remote default.

A plugin's manifest declares each panel type:

```json
{
  "name": "jira",
  "version": "1.0.0",
  "panels": {
    "issue-list": {
      "title": "Issues",
      "produces": "combine/issue@1",
      "loader": "panels/issue-list/loader.js",
      "refresh": { "interval_secs": 120 },
      "paging": { "mode": "snapshot", "key": "/ref" },
      "params": {
        "type": "object",
        "additionalProperties": false,
        "required": ["project"],
        "properties": {
          "project": { "type": "string", "title": "Jira project", "pattern": "^[A-Z][A-Z0-9_]{0,31}$", "x-combine-setting": "jira.project" },
          "jql":     { "type": "string", "title": "Filter (JQL)", "maxLength": 1024, "default": "statusCategory != Done" },
          "limit":   { "type": "integer", "title": "How many", "minimum": 1, "maximum": 500, "default": 100 }
        }
      }
    }
  }
}
```

**The schema subset** applies to parameter schemas, to the record schemas Combine ships and, since #177, to E3's `agent/` trigger schemas, checked in Rust when `emit_event` takes the payload; E4's declared event schemas are `space-event-bus.md`'s. It is bounded and works offline, and the daemon checks a plugin's parameter schemas when the plugin is installed.
- **Allowed keywords:**
  - `type`, `properties`, `required`, `additionalProperties: false`;
  - `enum`, `const`, `default`, `title`, `description`;
  - `minLength`, `maxLength`, `minimum`, `maximum`, `pattern`, `format`;
  - for parameters, `x-combine-setting` (section 11);
  - for records, `items`, `minItems` and `maxItems`.
- **Nothing that reaches outside the schema:** no `$ref`, no remote anything.
- **Parameter properties** are scalars only: string, integer, number or boolean.
- **`pattern`** is compiled with a linear-time regex engine, Rust's `regex`. A pattern it can't compile, such as one with lookaround or backreferences, is refused at install.
- **`format`** is enforced as a rule, not ignored. Only `date-time` and `uri` are allowed, and `uri` admits `https` and `http` only.

**What the keywords express, and what Combine checks beside them.** Some rules in this proposal can't be written in the subset. The daemon checks those in code, after schema validation, with the same `invalid_output` error and JSON pointer:

| Rule | Where |
| --- | --- |
| Field types, required fields, closed objects, enums, string lengths, numeric ranges, `pattern`, `format` | the schema keywords |
| A link has `ref` or `url`; `type` is required with `ref`; `state` only with `type` and `ref`, and valid for that type | Combine check |
| `row` cells match the manifest's columns and column types; `tags` lists only in `tags` columns | Combine check, against the descriptor |
| `ext` holds only the producing plugin's key, and that block matches the plugin's own `ext` schema if it ships one | Combine check (`ext` itself is an open object in the schema) |
| `key` and `ref` unique within a result | Combine check |
| `series`: `x` matches `x_axis`, one unit per series, no duplicate (`series`, `x`) | Combine check, against the descriptor |
| Caps measured on the JSON-escaped form; the per-result and per-panel byte limits | Combine check |
| Case normalization of `Ref` | the loader, through `ref()`; the daemon compares as given |

**Resolving a value.** Each parameter takes, in order:
1. the panel's own value;
2. for a panel added by applying a group, the group's value (M4);
3. the space setting named by its `x-combine-setting` (section 11);
4. the schema's `default`.

- **The form.** The app draws a form only for required parameters still unresolved, plus any the user opens to override.
- **Invalid values don't fall through.** A value that fails the schema at its own level is `invalid_params` naming where it came from (the panel, the group or the setting). It never silently falls back to a lower level.
- **Revalidation.** The daemon validates the resolved values again when it stores the panel and before every run.
- **Delivery to the loader.** The loader reads the resolved values as `ctx.params`. They are part of the run's effective input.
- **Storage.** A panel's own values live in `panel.json` `params`. A value from a setting isn't copied into the panel: it is read at run time.
- **No secrets.** Parameters are never secrets. Tokens belong to the CLI's own sign-in (`gh auth`, `acli`) or to the approved MCP server.

## 11. Space settings (owner, 2026-11-29)

A space has one settings file of plain, non-secret, shareable values that its panels default from, such as `jira.project = "PROJ"`. It is `.workspace/settings.json`:

```json
{ "version": 1, "settings": { "jira.project": "PROJ", "linear.team": "ENG" } }
```

**Contents.**
- **Keys** are `<namespace>.<name>`, lower-case, at most 128 bytes.
  - The namespace names the service the value is about (`jira.project`), not a plugin.
  - Any installed plugin's parameter may bind any key. A Jira plugin and a release-dashboard plugin can both read `jira.project`, and each validates the value against its own schema.
- **One rule decides what's ignored and what's refused.**
  - **Refused:** the namespace `combine.` is reserved, and a key in it makes the whole file unusable. Allowlists, approvals and limits aren't settings keys at all (they live only in the host's `settings.json`), so there is nothing else to refuse.
  - **Ignored:** any other key that no installed plugin binds is kept in the file but does nothing.
- **A key binds only if a parameter declares it** through `x-combine-setting`. That makes the plugin's declaration the place where "this is shareable" is decided. No schema can reliably detect a secret in an arbitrary string, so plugin authors and the install review own that.
- **Values:** strings, integers, numbers or booleans.
- **Size:** the file is at most 16 KiB.
- **Missing key:** a key that isn't present is simply unset. The parameter falls to its default, or is asked for.
- **Invalid values:** a value that fails a binding parameter's schema is `invalid_params` naming the setting.
- **A file that can't be used:** any of these makes the whole file unusable:
  - a duplicate key in the JSON (refused because JSON parsers disagree on which one wins);
  - bad JSON;
  - unknown top-level fields;
  - another `version`;
  - a `combine.` key.
  - Every panel that defaults from it then shows `the space settings can't be used: <reason>`.
  - The daemon never overwrites the file.

**Committed and shared (owner, 2026-11-29).**
- SPEC should recommend committing `.workspace/settings.json`, while `layout.json` and the panel folders stay uncommitted.
- It's the first `.workspace/` file meant to be committed. It holds nothing host-specific, unlike `layout.json`, which names one host's terminals.
- Combine still writes no `.gitignore`.

**Approval: SPEC's repo-origin trust, nothing new (owner, 2026-11-29).** Settings feed loader parameters, and parameters are in SPEC's execution manifest. So:
- **Values from a repo are approved once on each host.**
  - The first time a space's committed settings are used on a host, the panels that read them are `untrusted` until the host approves.
  - The prompt shows the values and the panels that read them.
  - This is the repo-origin approval SPEC already defines, applied to the manifest that now includes the resolved values.
- **The user's own later edits need nothing.**
  - **A save through the app approves only the values it writes.** It approves exactly the keys and values the user saved, and only against the panels' other inputs that were already approved: their code, their other parameters, and their other settings.
  - **Values that are still pending stay pending.** Suppose an outside edit changed `jira.project` and is waiting for approval, and the user then saves `linear.team` in the same file. The save approves `linear.team` only. Panels that read `jira.project` stay `untrusted` until the host approves that value. The compare-before-replace check passing against the last read doesn't approve what that read found.
  - **The same goes for code.** A pending plugin update is never approved by a settings save.
  - **Approval and refresh bind to a snapshot.** They bind to the exact validated settings snapshot the save produced (its hash). In-flight runs that used the old inputs are superseded, by SPEC's generation rule.
  - **An edit made outside Combine** (an editor, `git pull`) can't be told apart from repo content, so it is approved once, like any other outside change to the manifest.
  - **Saving through MCP is a future path,** not in M3. M3 saves settings only through the app's client request. An MCP tool for it would follow SPEC's rule that a local agent's MCP writes need no prompt.
- **What approval covers.**
  - **Installing a plugin** approves its code and declared capabilities.
  - **CLI allowlist entries and MCP server launch and tool approvals** stay exactly as SPEC has them, in the host's `<daemon config>/settings.json`.
  - **A space setting** can only choose a value for an already approved loader's parameter, inside its `pattern` or `enum`. It can never make a new command, server or tool runnable.
  - **A changed value is a changed manifest.** After a `git pull`, the affected panels wait for the host's approval before they run with the new value, as SPEC's "a different repo param" rule already says.
- **Not the host's `settings.json`.** The space file is distinct from `<daemon config>/settings.json`, which holds the allowlists, approvals and limits.
  - None of those has a key in the space file's format.
  - The reserved `combine.` namespace makes sure none ever will.
- **Never secrets.** Credentials stay with the CLI's own sign-in or the approved MCP server's.

**Using a setting.**
- If the space has it, the add-panel form is prefilled, or skipped when nothing else is missing.
- If not, the app asks once and offers "Save for this space".
- A panel can still override it with its own value.

**A changed setting refreshes at once (owner, 2026-11-29).**
- When a setting changes (saved, or approved after an outside edit), every panel whose resolved parameters change is refreshed immediately, whatever its refresh policy, `Manual` and `Interval` included.
- This is the owner's choice over admitting the refresh through the refresh policy. It is a deliberate **new admission path** in SPEC's scheduler, beside manual refreshes and agent calls.
  - It jumps the queue like a manual refresh.
  - It still runs within the run-time and memory caps, the per-host and per-space concurrency limits and the queue bound.
  - **Rapid saves.** The latest approved snapshot replaces any older one still queued for a panel, so a burst of saves causes at most one queued refresh per panel. There is no obligation to run each intermediate snapshot.
  - **Inputs first.** The refresh runs once the panel's effective inputs are available. In M4, a client-dependent panel waits for its client's input, as at startup (section 8).
  - It doesn't reset a source's backoff.

**Writing it.**
- **The daemon writes the file** through a client request that comes with M3's protocol bump.
- **It reuses SPEC's contained project write and compare-before-replace discipline:**
  - it reads and hashes the file before replacing it;
  - an outside edit since the last read wins, and the save is refused as a conflict;
  - the write is atomic.
- **Read-only means Combine can't write the project's files,** because they're in another user's folder or on a read-only disk or mount. It has nothing to do with git.
  - Saving a setting then fails with an error naming the reason.
  - There is no fallback location, unlike `layout.json`'s. A fallback would stop seeing the project's own file, which is a bad default for a shared one.

**Save and placement are separate.**
- Saving a setting from the add-panel form, and creating and placing the panel, are two steps.
- If the save succeeds and the placement fails, the setting stays saved, since it's a fact about the space. The panel's error is shown, and trying again won't ask for the setting.

## 12. Plugins, groups and the M3 scope (owner, 2026-11-29)

**In M3:**
- installing a plugin;
- adding one of its panels from the picker (#141) with the parameter form;
- space settings.

**Picking a panel** needs a create-and-place request that the client protocol lacks today. It comes in M3's protocol bump. Manual terminal spawning stays as it is, and a panel whose plugin isn't installed shows a placeholder naming it.

**In M4, as SPEC plans:** saving and applying groups.
- **Applying a group** means opening its saved layout of terminals and plugin panels in a space.
- **How a group's panels resolve parameters:**
  - the panel's own values, then the group's, then the space settings, then the defaults;
  - the group may fix some values, and the app asks only for what's still missing, in one form for the whole group;
  - the form has one field per setting key, so two panels that read the same key share one answer and can't conflict;
  - if two panel types' schemas disagree on a key's value, the form shows the error.
- **Group values from a repo are approved once on each host,** exactly like settings.

**Resolving `plugin@major`.**
- A plugin is installed at most once per scope: once for the host and once for the project.
- When both satisfy a reference, the project's install wins, since it's the one the project pinned.
- There is never a choice between two versions in one scope: installing a plugin replaces the earlier version, after showing the change for approval.

**What a repo lockfile does and doesn't do.**
- A project's lockfile pins which plugin versions and content hashes the project expects, so a team runs identical code.
- It doesn't install anything, and it confers no approval.
- A host still installs and approves each plugin itself.
- A plugin installed on a host but differing from the lockfile's hash shows as unavailable, naming the mismatch.

## 13. Versioning and compatibility

- **Type names** are `combine/<name>@<major>`.
- **Lockstep, enforced by the protocol version.** The registry ships with the daemon and the app.
  - Shipping both doesn't make every host upgrade. The handshake checks only the protocol version (SPEC Wire protocol).
  - So any registry change that alters which results the wire accepts bumps the protocol version, under SPEC's rule that every wire change does. That covers a new field, a new enum value and a changed cap.
  - A client and a daemon that connect therefore always share one registry, and strict validation never meets a field the other side doesn't know.
  - A plugin's manifest names the type and the lowest minor it needs, for example `combine/issue@1` with `"min_minor": 2`. Installing it on an older registry is refused.
  - There is no disk cache to revalidate (section 8).
- **A breaking change is a new major.** The daemon keeps shipping the old major's schema until no installed plugin produces it.
- **M4 and files-only kinds.** SPEC's M4 criterion, that a new kind added as files only renders, still holds.
  - An M4 kind may name a registry type (`"record": "combine/issue@1"`).
  - Or it may embed its own record schema, in the same subset, named `<plugin>/<name>@<major>`.
  - M3 itself produces only the six registry types.
- **E3's `Events { topics, keep }` source: a bounded projection onto `log`.**
  - E3 lets a panel show event facts from the space's ring while the ring holds them, with agent progress from `agent.status` as its example. Section 2's rule is about relationships, which belong in loader results. It doesn't stop a panel showing that an event happened.
  - With no loader, the daemon projects each kept event onto one `combine/log@1` line:
    - `at` is the event's time;
    - `source` is the topic;
    - `level` is `info`, or `warn` for an `agent.status` whose state is `blocked` or `error`;
    - `text` is a fixed projection per topic, built only from validated payload fields and cut to 4 KiB as text.

    For `agent.status` the projection is the state word, then `progress` as a percentage when present, then `msg`. For example, `working 40% — Building Z`. The terminal's title and other fields are left out.
  - A topic with no defined projection shows only its name.
  - **`keep`.** 1 to 200, default 50 (#177, owner 2026-12-01), so 200 lines of 4 KiB fit the result cap; it replaces the 256 first proposed.
  - **Ring only.** The projection reads only the space's ring.
  - **E4 group-local events never enter that ring,** so they never appear in `Events`. The connection and group restriction applies to the loader results such events trigger (section 8), not to this view.
  - **Memory only.** The projection lives only in memory and follows section 8's no-persistence rule.
  - The exact list of projections is part of E3's brief.
  - E4's custom topic declarations and emits stay behind plugin approval and outside this contract.

## 14. Decided (owner, 2026-11-29)

1. **The M3 types** are `row`, `issue`, `pull_request`, `check`, `log` and `series`.
2. **Plugin fields** go under `ext.<plugin>`, and only the producing plugin's key is allowed.
3. **Links carry a short summary only,** with no nested records. Relationships are data in the loader's result. Events say that something happened: they may trigger a refresh, and E3's `Events` view may show their facts while the ring holds them.
4. **A row click opens the record's URL in M3.**
5. **Log records have no id;** their order is enough.
6. **There is no git-remote default.** Parameters cover only what the space doesn't imply.
7. **Space settings live in `.workspace/settings.json`.** Parameters default from it, the app asks once, and a panel can override.
8. **Applying a group** resolves parameters through the space settings. The group may fix values, and the app asks only for what's missing. This ships in M4.
9. **Results over 1 MiB are paged over the wire,** by bounded client pull (section 9). *(Superseded by SPEC rev 63 (#157): a result is at most 960 KiB and crosses in one frame.)*
10. **Approval reuses SPEC's repo-origin approval,** with no per-space scope system.
    - Committed settings and group values are approved once on each host.
    - A save through the app approves only the values it writes; pending outside values and code changes stay unapproved.
    - Saving settings through MCP is a future path, not M3.
    - Installing a plugin approves its code and capabilities.
    - CLI and MCP approvals are unchanged.
11. **There is no disk cache of results in M3.** Panels come back with their config after a restart and reload, the last good result is kept in memory only, and event text is never persisted.
12. **A setting change refreshes the affected panels at once,** whatever their refresh policy.
13. **Read-only means Combine can't write the project's files.** A save then fails with an error, and there is no fallback location.
14. **M3 scope:** plugin install, the picker with the parameter form, and space settings. Saving and applying groups is M4.
15. **SPEC recommends committing `.workspace/settings.json`;** `layout.json` and the panel folders stay uncommitted.

**Still open:**
- **Starting values.** The exact field lists, the state enums, the default columns and the cap values, to settle before they go into SPEC with the M3 slices.
- **Message shapes.** Settled by SPEC rev 65 (#158): `create_and_place`, `save_setting` and the `space_plugins` listing; the chunk pull was dropped in rev 63.
