# Proposal: loader output and standard record types

Status: **draft for the owner's review** (#107). No code. Based on SPEC rev 48 (main 5cfc914). Every shape, field and cap below is a proposal to react to, not a decision.

#107 left one thing open: the concrete shape of what a loader returns for the common record types, including the envelope, the fields each type requires, paging, freshness and errors. This draft proposes those, together with the config parameters a plugin panel type declares (#141).

It builds on decisions already taken:

- **MVC (owner, 2026-11-28).**
  - The loader is the controller.
  - The record types, defined as JSON Schemas, are the model.
  - The view is drawn automatically from the model for now.
  - Kinds and the view language stay in M4.
- **Plugins provide panel types; groups are layouts only (#107).**
  - A panel instance is a plugin's panel type plus its parameters, referenced as `plugin@major/panel`.
  - Groups resolve only against installed plugins, run nothing and need no approval.
  - Custom panels are plugins too.
- **Config parameters (#141).** Each panel type declares the config parameters it needs. The app asks for them when a panel of that type is added, and the loader receives them as input.
- **Already in SPEC:**
  - the loader `ctx` API, the isolate, run generations, refresh policies and the limits;
  - paging (`next_cursor`, `truncated`, append and snapshot modes, records keyed by a pointer);
  - the validation pipeline;
  - `IssueRef`, `IssueRow` and state normalization.

  This draft keeps all of them. Where it changes one, it says so.
- **Event bus.** It is a separate track (E1–E3, `space-event-bus.md`). Here the only link is that a loader re-run by an event reads `ctx.event`. Nothing in the output shape depends on the bus.

The short version:

- **A loader returns one envelope**, `{ type, records, page, as_of, errors }`. The daemon adds `provenance` itself, from the `ctx` calls it saw, so a loader can't misreport its sources.
- **Each record type is a versioned JSON Schema that Combine ships,** named `combine/<name>@<major>`. A plugin panel type declares the one type it produces, and the daemon validates every record against it.
- **There are six standard types for M3:** `row`, `issue`, `pull_request`, `check`, `log` and `series`. Detail records (issue detail, PR detail, diff, comments) wait for M4's kinds.
- **Identity and correlation use one `Ref` shape,** `{ backend, scope, id }`. It is SPEC's `IssueRef` generalised. Records link to records in other services through `links: [{ rel, ref, label, url }]`. Correlating is the loader's job, and the M3 done criterion (a `gh` PR linked to its Jira issue) is a `pull_request` with an `implements` link.
- **Auto-rendering is a fixed mapping:** `row`, `issue`, `pull_request` and `check` become a Table with default columns per type, `log` becomes the Log renderer, and `series` becomes a Chart.
- **Plugin-specific fields go under `ext.<plugin>`.** They are never at the top level, so two providers of one type stay interchangeable.
- **A panel type's config parameters are a small JSON Schema subset:** a flat object of scalar fields with a title, a default and a constraint. The app draws a form from it, and the loader reads the values as `ctx.params`.

## 1. The envelope

A loader's default export returns one object:

```js
// panels/pr-list/loader.js in the github plugin
import { ok } from "@combine/loader";

export default async function load(ctx) {
  const prs = await ctx.cli.run("gh-pr-list", { repo: ctx.params.repo, state: ctx.params.state });
  return ok("combine/pull_request@1", prs.map(toPullRequest), {
    as_of: new Date().toISOString(),
    page: { next_cursor: null, truncated: prs.length >= 100 },
  });
}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `type` | yes | The record type, exactly as the panel type's manifest declares it (`combine/pull_request@1`). A mismatch is `invalid_output`. |
| `records` | yes | The records, each valid against the type's schema. An empty list is allowed. |
| `page` | when the panel type declares `paging` | `{ next_cursor: string \| null, truncated: bool }`, exactly SPEC's paging. Without `paging` it must be absent. |
| `as_of` | no | RFC 3339 time: when the data was true at its source, if the loader knows (an API's response time, for example). It defaults to the run's finish time. |
| `errors` | no | Per-source problems that didn't stop the run: `[{ source, code, message }]`. A non-empty list with records means a partial result (section 5). |

- **A bare array is shorthand** for `{ type: <declared type>, records: [...] }`. It is allowed only when the panel type declares no `paging`, so simple loaders stay simple. SPEC already allows a bare array without paging.
- **Unknown top-level fields are refused** (`invalid_output`), as SPEC does for records.
- **The daemon adds `provenance`, never the loader.** It holds one entry per `ctx` call the run made: `{ kind: "cli" | "mcp" | "file" | "terminal", id, at, ok }`, where `id` is the allowlisted CLI id or `server.tool`. The daemon knows every call because `ctx` is the loader's only I/O. Provenance travels with the result to the client and to `panel_status`, never into the cache key.
- **What the client receives** is the envelope plus the daemon's own fields:
  - `run_at`: when the run finished;
  - `revision`: the panel revision it ran for;
  - `generation`;
  - `provenance`.

## 2. Identity, links and extensions

**`Ref`** is SPEC's `IssueRef`, made general:

```json
{ "backend": "github", "scope": "SquashMerge/combine", "id": "145" }
```

- **`backend`** is the service: `github`, `jira`, `linear`, `gitlab` and so on. It is lower-case, 1 to 32 bytes.
- **`scope`** is that service's namespace: `owner/name` for GitHub, the site plus project for Jira, the workspace plus team for Linear. It is 1 to 256 bytes.
- **`id`** is the service's own key (`145`, `PROJ-45`, `LIN-7`), 1 to 128 bytes.
- **Uniqueness:** the three together are globally unique for one record type. A record's `ref` is its identity, compared as canonical JSON. That makes it the paging key (`/ref`), the dedup key across pages and refreshes, and what a selection stores (M4).

**`links`** connect a record to records in other services. Each link is `{ rel, ref?, label, url? }`:

| `rel` | Meaning | Example |
| --- | --- | --- |
| `implements` | This change implements that issue | a PR implements `PROJ-45` |
| `fixes` | This change closes that issue | a PR with "Fixes #12" |
| `relates` | A weaker mention | a PR body mentions `LIN-7` |
| `blocks` / `blocked_by` | Dependency | issue to issue |
| `parent` | Containment | a sub-issue's epic |
| `checks` | Its CI runs | a PR's `check` records |

- **A link may carry a short summary** of what it points to, so a table can show the linked issue's state without a second panel: `{ rel, ref, label: "PROJ-45 Fix login", url, state: "InProgress" }`. That summary is all the "correlation" the client sees.
- **The loader does the joining.** The daemon joins nothing. `@combine/loader` provides small pure helpers for the common cases:
  - `issueKeys(text, patterns)`, which finds `PROJ-45` style keys in a branch, title or body;
  - `ref(backend, scope, id)`;
  - `link(rel, ref, label, url, state)`.

**`ext`** holds plugin-specific fields:

- **Shape:** an object keyed by plugin name, for example `ext: { "github": { "mergeable": "clean", "draft_reason": null } }`.
- **Validation:** the daemon checks only that `ext` is an object of objects and within the size caps. A plugin may ship a schema for its own `ext` block in its manifest. The daemon then validates against it, and refuses an unknown key under that plugin's name.
- **Why it changes SPEC:** this replaces SPEC's untyped `extra` on `IssueRow`. Two plugins producing `issue` can then never clash on a field name, and a group mixing GitHub and Jira issues knows whose fields are whose.

## 3. The standard record types (M3)

Combine ships these schemas. Each type lists only its required fields and the optional fields the default view uses. Times are RFC 3339 strings. Every string field has a cap (section 7).

### `combine/row@1`: a generic table row

This type is for anything that isn't one of the other types: a Trellis summary, a deploy list, a file listing.

```json
{ "key": "api-gateway", "cells": { "service": "api-gateway", "p95_ms": 182, "status": "Degraded", "dashboard": "https://…" } }
```

- **`key`:** a string, required, unique in the result. It is the paging key, `/key`.
- **`cells`:** an object of scalars (string, number, boolean or null), required. At most 32 cells.
- **Columns:** the panel type's manifest declares them, with an id, a label and a type: `text`, `number`, `time`, `url`, `state`, `user` or `tags`. The view needs no per-row hints.

### `combine/issue@1`

These are SPEC's `IssueRow` fields, kept unchanged except that `extra` becomes `ext`.

- **Required:**
  - `ref`
  - `title`
  - `state`: `Open`, `InProgress` or `Closed`, as SPEC's state normalization defines them
  - `native_state`
  - `url`
  - `assignees`: a list of strings
  - `labels`: a list of strings
  - `updated_at`
- **Optional:** `priority` (`Urgent`, `High`, `Medium`, `Low` or `None`, with `native_priority`), `links` and `ext`.

### `combine/pull_request@1`

- **Required:**
  - `ref`
  - `title`
  - `state`: `Open`, `Draft`, `Merged` or `Closed`
  - `author`
  - `url`
  - `head`: the branch
  - `base`
  - `updated_at`
- **Optional:**
  - `checks`: `{ state: "Passing" | "Failing" | "Pending" | "None", total, failed }`
  - `review`: `{ state: "Approved" | "ChangesRequested" | "ReviewRequired" | "None" }`
  - `additions` and `deletions`
  - `links`: this is where the Jira or Linear issue goes, as `implements` or `fixes`
  - `ext`

### `combine/check@1`: a CI run or check

- **Required:**
  - `ref`
  - `name`
  - `state`: `Queued`, `Running`, `Passed`, `Failed`, `Cancelled` or `Skipped`
  - `native_state`
  - `url`
- **Optional:**
  - `subject`: the `Ref` of the PR or commit it ran for
  - `started_at` and `finished_at`
  - `ext`

### `combine/log@1`: one log line

- **Required:** `at` and `text`, where `text` is at most one line of 4 KiB.
- **Optional:** `level` (`error`, `warn`, `info` or `debug`), `source` (a short label) and `ext`.
- **Rendering:** these feed the Log renderer, which keeps 5,000 lines (SPEC Limits).
- **Paging:** a log panel normally uses `paging.mode: "append"` keyed by a loader-chosen `/id`, which the type then requires. It is an open question below.

### `combine/series@1`: one data point

- **Required:**
  - `series`: the line or bar group
  - `x`: a time, or a category string
  - `y`: a number
- **Optional:** `unit` and `ext`.
- **Rendering:** the Chart renderer draws a line when every `x` is a time, and bars otherwise.

### Not in M3

The detail records wait for M4's kinds, since they need the view language to show more than a table:

- `issue_detail`, which SPEC already has as `IssueDetail` with its body and comments;
- `pull_request_detail`;
- `diff`;
- `commit`;
- `review`;
- `deployment`;
- `file`.

They join the registry with the same naming and the same `Ref`.

## 4. Auto-rendering (the view, for now)

The client draws a panel from its record type alone. Nothing in the panel describes the view.

| Type | Renderer | Default columns, or what's shown |
| --- | --- | --- |
| `row` | Table | The manifest's columns, in order |
| `issue` | Table | ID (from `ref.id`), title, state, assignees, updated; then a "linked" column when any record has `links` |
| `pull_request` | Table | Number, title, state, author, checks, review, updated; plus "linked", which shows each link's label and state, for example `PROJ-45 · In progress` |
| `check` | Table | Name, state, subject, finished |
| `log` | Log | `at`, `level`, then `text`; tail with pause |
| `series` | Chart | Line or bars by `x`, one series per `series` value |

- **States are drawn as a glyph plus the word,** with the same tokens and contrast rules as the rail.
- **URLs** open through `open_url`, exactly as rendered links do today: `https` and `http` only, from a click or Enter.
- **Text is text.** Every string from a record is drawn as text, never as markup. Markdown fields exist only in M4's detail types.
- **The Table renderer's existing promises apply:** sort, filter, copy, keyboard navigation, virtualisation, and at most 10,000 rows sent to a client (SPEC Limits).
- **Row clicks** open the record's `url` in M3. Setting group state from a row is M4's selection.

## 5. Freshness, errors and partial results

- **Freshness:**
  - The panel header shows "updated 2 min ago" from `as_of`.
  - It shows a stale mark once the result is older than twice the panel's refresh interval, or when the last run failed.
  - SPEC's refresh policy already makes `Interval(secs)` the cache freshness window. Nothing here changes it.
- **A run that throws, times out or returns invalid output** is an error on the panel, with the code and message:
  - **Codes:** `loader_error` (with a stack line, as `run_loader` already reports), `time_limit`, `memory_limit`, `invalid_output` (with the record index and JSON pointer, per the validation pipeline) or `not_approved`.
  - **The last good result stays, greyed,** as SPEC already says for a broken kind.
- **A partial result** is records plus a non-empty `errors` list. The panel shows the records and a one-line notice naming the sources that failed. The per-source codes are:
  - `source_failed`
  - `source_timeout`
  - `auth_required`: the CLI or server isn't signed in. Combine never signs in for a CLI.
  - `rate_limited`
  - `not_found`

  A loader that correlates `gh` with Jira can return its PRs when Jira is down, with one `source_failed` for `jira.search`. That is better for the user than an empty panel.
- **Untrusted text.** Error `message` text comes from a CLI or server. It is treated like record text: capped, drawn as text, and never logged by the daemon.

## 6. Config parameters of a panel type (#141)

A plugin's manifest declares each panel type it provides:

```json
{
  "name": "github",
  "version": "1.4.0",
  "panels": {
    "pr-list": {
      "title": "Pull requests",
      "produces": "combine/pull_request@1",
      "loader": "panels/pr-list/loader.js",
      "refresh": { "interval_secs": 60 },
      "paging": { "mode": "snapshot", "key": "/ref" },
      "params": {
        "type": "object",
        "required": ["repo"],
        "properties": {
          "repo":  { "type": "string", "title": "Repository", "description": "owner/name", "pattern": "^[^/\\s]+/[^/\\s]+$" },
          "state": { "type": "string", "title": "State", "enum": ["open", "closed", "all"], "default": "open" },
          "limit": { "type": "integer", "title": "How many", "minimum": 1, "maximum": 500, "default": 100 }
        }
      }
    }
  }
}
```

- **The parameter schema is a JSON Schema subset** that a form can always render:
  - The root is an object.
  - Properties may be `string` (with `enum`, `pattern`, `minLength` and `maxLength`), `integer` and `number` (with `minimum` and `maximum`), or `boolean`.
  - Each property has a `title`, plus an optional `description` and `default`.
  - `required` lists the properties that must be set.
  - Nothing is nested and there are no arrays in M3. A plugin that needs a list takes a comma-separated string, which the loader splits.
  - The daemon refuses anything outside the subset when the plugin is installed, so the app never meets a schema it can't draw.
- **The app draws the form from the schema** when a panel of that type is added (#141's picker). It pre-fills defaults and validates as the user types.
- **The daemon validates the values again** when it stores the panel instance, and before every run. Invalid values are `invalid_params`, and the panel shows which field failed.
- **The loader reads the values as `ctx.params`.** They are part of the run's effective input, as SPEC's params already are.
- **Where the values live:** in the panel instance, in `panel.json` `params`, the SPEC field that already exists.
- **No secrets.** Parameters are not secrets: they are stored in plain files that can be committed. A token belongs to the CLI's own sign-in (`gh auth`, `acli`), never to a parameter. The install review shows the parameter schema, so a plugin asking for a "token" parameter stands out.

## 7. Versioning, validation and caps

- **Type names** are `combine/<name>@<major>`.
  - Within a major, a schema may only gain optional fields or new enum values that old clients can show as text.
  - A breaking change is a new major, and the daemon keeps shipping the old major's schema until no installed plugin produces it.
  - A plugin's manifest pins the majors it produces. A type the daemon doesn't know is an install-time error, never a run-time surprise.
- **The schemas ship with the daemon** in a type registry, as JSON files generated into the binary. The client gets the same files, so both sides agree.
  - **What this changes in SPEC:** record schemas move out of the kind library. An M4 kind then names a record type instead of embedding one: `"record": "combine/issue@1"`. That is the one structural change this draft asks of SPEC's kinds.
- **The daemon validates every run's output in the isolate,** before it is cached or sent. This is step 1 of SPEC's validation pipeline, so the same check holds with no client attached.
- **Caps.** These are starting values, in line with SPEC Limits:

  | What | Cap |
  | --- | --- |
  | Records per result | 10,000, the Table row limit already in SPEC |
  | One record, encoded | 16 KiB |
  | A result, encoded | 8 MiB in the daemon's cache |
  | `title` | 512 bytes |
  | `label` in a link | 512 bytes |
  | Other strings | 4 KiB |
  | `links` per record | 32 |
  | `labels` and `assignees` | 64 entries each |
  | `ext` per plugin | 4 KiB |
  | `errors` | 32 entries |

  Text caps are measured on the JSON-escaped form, as E1 does for agent text. A string over its cap is `invalid_output`, not silently cut, so a loader learns about it during development.
- **Getting a result to the client.** An 8 MiB result can't fit one 1 MiB frame, so it has to be split. The wire shape for that belongs to M3's protocol bump, and is an open question below.

## 8. Open questions for the owner

1. **The set of standard types.** Is `row`, `issue`, `pull_request`, `check`, `log`, `series` the right starting set for M3? Does `commit` or `deployment` need to come earlier than M4?
2. **`ext` replacing SPEC's `extra`.** Fields are keyed by plugin name. Is that the trade you want, given that it makes columns from `ext` reference `ext.github.mergeable` rather than `extra.mergeable`?
3. **Links carrying a summary.** A link may carry a short summary of its target (label, state). Is that enough for the M3 done criterion's "correlating" panel, or do you want a second record type in one panel (a PR with its issue as a nested record)? This draft keeps one type per panel.
4. **Row clicks in M3.** They open the URL. Should a click instead set group state ahead of M4's selection, or should that wait?
5. **Log identity.** Should `combine/log@1` require an `id` so append paging can dedup, or should log panels be snapshot-only in M3?
6. **Parameter defaults that come from the space.** Should a panel type be able to say "default `repo` to this space's git remote" (a small fixed set of `x-combine-default` sources), or must the user always type it?
7. **Groups and parameters (from #141).** When a group is applied, are its panels' parameters fixed by the group, asked for, or a mix? The draft's suggestion is a mix: a group stores the values it has, and the app asks only for required parameters left blank.
8. **Chunking large results.** M3's protocol bump either sends results over 1 MiB in pages keyed by `ref`, or caps what a client receives at 1 MiB and shows "showing the first N". Which do you prefer?
