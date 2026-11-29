# Proposal: loader output and standard record types

Status: **draft, revised with the owner's decisions of 2026-11-29** (#107, section 8). No code. Based on SPEC rev 48 (main 5cfc914). The decisions in section 8 are settled. The shapes, fields and caps elsewhere are starting values, still open to the owner's reaction before they go into SPEC.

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
- **A panel type's config parameters are a small JSON Schema subset:** a flat object of scalar fields with a title, a default and a constraint. The app draws a form from it, and the loader reads the values as `ctx.params`. Parameters cover only what the space doesn't imply, since loaders run their CLIs in the space's directory.
- **A space has its own settings file,** `.workspace/settings.json`, holding plain, non-secret, shareable values such as `jira.project`. Parameters default from it, so the app asks for a value once per space. Applying a group resolves parameters the same way.
- **Results over 1 MiB are paged over the wire.**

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
- **Links are data in the loader's result, not events.**
  - A relationship such as "this PR implements PROJ-45" lives in the record that holds it. It is cached with the rest of the result, so it is there again after a daemon restart without anything being re-sent.
  - Events (`space-event-bus.md`) say that something happened. One can trigger a loader to refresh, through E3's `OnEvent`, and the refreshed result then carries the new links. An event never holds a relationship.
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
- **No id; order is the identity (owner, 2026-11-29).** A log result lists lines in the order the source gave them. A refresh replaces the panel's lines with the new result, up to the 5,000-line retention. A log panel type declares no `paging`.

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
- **Row clicks open the record's `url` in M3 (owner, 2026-11-29).** Setting group state from a row is M4's selection.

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

**What a parameter is for.** Loaders run their CLIs in the space's own directory (SPEC Data sources: a fixed cwd, the project). `gh` therefore picks up the repository from the git remote itself, and a GitHub panel needs no `repo` parameter for the space's own repo. Parameters are only for what the space doesn't imply: a Jira project key, a search query, a different repo, a limit.

A plugin's manifest declares each panel type it provides:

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
        "required": ["project"],
        "properties": {
          "project": { "type": "string", "title": "Jira project", "description": "The project key, for example PROJ", "pattern": "^[A-Z][A-Z0-9_]{0,31}$", "x-combine-setting": "jira.project" },
          "jql":     { "type": "string", "title": "Filter (JQL)", "maxLength": 1024, "default": "statusCategory != Done" },
          "limit":   { "type": "integer", "title": "How many", "minimum": 1, "maximum": 500, "default": 100 }
        }
      }
    }
  }
}
```

The GitHub plugin's `pr-list` would declare only `state` and `limit`, and perhaps an optional `repo` for a repository other than the space's own.

- **The parameter schema is a JSON Schema subset** that a form can always render:
  - The root is an object.
  - Properties may be `string` (with `enum`, `pattern`, `minLength` and `maxLength`), `integer` and `number` (with `minimum` and `maximum`), or `boolean`.
  - Each property has a `title`, plus an optional `description`, `default` and `x-combine-setting` (section 7).
  - `required` lists the properties that must be set.
  - Nothing is nested and there are no arrays in M3. A plugin that needs a list takes a comma-separated string, which the loader splits.
  - The daemon refuses anything outside the subset when the plugin is installed, so the app never meets a schema it can't draw.
- **Resolving a value.** When a panel of that type is added (#141's picker), each parameter takes, in order:
  1. a value the panel itself sets;
  2. the space setting its `x-combine-setting` names, when the space has one (section 7);
  3. the schema's `default`.

  The app draws a form only for required parameters still unresolved, plus any the user opens to override. When nothing is missing it adds the panel without a form.
- **The daemon validates the values again** when it stores the panel instance, and before every run. Invalid values are `invalid_params`, and the panel shows which field failed.
- **The loader reads the resolved values as `ctx.params`.** They are part of the run's effective input, as SPEC's params already are. So a change to a space setting re-runs the panels that read it.
- **Where the values live:** a panel's own values are stored in the panel instance, in `panel.json` `params`, the SPEC field that already exists. A value that comes from a space setting isn't copied into the panel. It is read at run time, so changing the setting changes every panel that uses it.
- **No secrets.** Parameters are not secrets. A token belongs to the CLI's own sign-in (`gh auth`, `acli`) or to the approved MCP server, never to a parameter. The install review shows the parameter schema, so a plugin asking for a "token" parameter stands out.

## 7. Space settings (owner, 2026-11-29)

A space has a small settings file of plain, non-secret values that its panels default from. For example, `jira.project = "PROJ"` is set once for the space instead of once per Jira panel.

**The file.** It is `.workspace/settings.json`, next to `layout.json` and the panel folders:

```json
{ "version": 1, "settings": { "jira.project": "PROJ", "linear.team": "ENG" } }
```

- **Keys** are `<plugin>.<name>`, lower-case, at most 128 bytes, and owned by the plugin they name.
- **Values** are strings, integers, numbers or booleans: the same scalars parameters allow.
- **Size:** the file is capped at 16 KiB.
- **Malformed files:** unknown top-level keys, another `version` or bad JSON make the whole file unusable. Then every panel that defaults from it shows `the space settings can't be used: <reason>`, and the daemon never overwrites the file.

**How it's used.**
- **Naming a setting.** A parameter names its setting with `x-combine-setting`.
- **Prefill.** If the space has that setting, the add-panel form is prefilled with it, or skipped entirely when nothing else is missing.
- **Asking once.** If the space doesn't have it, the app asks once and offers "Save for this space". Accepting writes the setting through the daemon, and the next panel of any type that reads that key won't ask.
- **Overrides.** A panel can still override with its own value. The override is stored in its `params` and wins over the setting.

**Who writes it.**
- **The daemon writes it,** through a new client request in M3's protocol bump, with the same self-write detection and conflict rules as `layout.json`: hash before write, and an outside edit wins.
- **Agents and editors may edit it directly,** like any `.workspace/` file. The daemon watches it, and a change re-runs the panels whose resolved parameters it changes.

**Where it fits with SPEC's state files.**
- **Not the host's `settings.json`.** It is distinct from `<daemon config>/settings.json`, which holds the CLI allowlist, the approved MCP servers and tools, and the limits.
  - Those are host decisions, and SPEC says the allowlist "never lives in the repo, so a repo can't widen its own allowlist".
  - The space file holds none of them, and the daemon refuses an allowlist, approval or limit key in it.
  - So a space setting can choose a value for an approved loader (which Jira project to read). It can never make a new command or server runnable.
- **Shareable, unlike the rest of `.workspace/`.**
  - SPEC says `.workspace/` "isn't meant to be committed" because `layout.json` names one host's terminals.
  - The settings file holds nothing host-specific, so a team can commit and share it like plugin panels and group layouts. This is the first `.workspace/` file designed to be committed.
  - Whether to ask projects to commit `.workspace/settings.json` while ignoring `layout.json` is a SPEC detail for the M3 slice. Combine writes no `.gitignore`, so a project chooses.
- **Repo-origin trust still decides whether a loader runs.** A settings file that arrives with a clone is data, like a cloned `panel.json` with `params`.
  - It can't run anything: a loader runs only from an installed, approved plugin, and only through its allowlisted, typed sources.
  - What it can change is which approved query runs. The parameter schema's `pattern` and `enum` bound that, as they bound panel values.
- **Never secrets.** Credentials stay with the CLI's own sign-in, or with the approved MCP server's own sign-in. The file is plain text, and a plugin should never name a secret as a setting.

## 8. Applying a panel group (owner, 2026-11-29)

Applying a group means opening its saved layout of terminals and plugin panels in a space.

- **Each panel's parameters resolve as in section 6:** the group's own values, then the space's settings, then the defaults.
- **A group may fix some values.** For example, a "Release" group could fix `jql` to `fixVersion = next`, while the project comes from the space.
- **The app asks only for what's still missing,** in one form for the whole group, and offers to save new answers as space settings.
- **Groups still run nothing and need no approval (#107).** A group that references a plugin that isn't installed shows that panel as unavailable.

## 9. Versioning, validation and caps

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
- **Results over 1 MiB are paged over the wire (owner, 2026-11-29).**
  - A result is cached whole in the daemon, up to 8 MiB.
  - It reaches a client in pages of at most one frame each. The client shows the panel once every page of that result has arrived. A page from an older generation or revision is dropped, as whole results are today.
  - The message shapes land with M3's protocol bump. They are a SPEC detail for that slice, not part of this proposal.
  - This is separate from a panel type's `paging`, which pages the source through `ctx.page.cursor`.

## 10. Decided (owner, 2026-11-29)

1. **The M3 types** are `row`, `issue`, `pull_request`, `check`, `log` and `series`. Detail types wait for M4's kinds.
2. **Plugin fields** go under `ext.<plugin>`, replacing SPEC's untyped `extra`.
3. **Links carry a short summary only,** with no nested records. Links are data in the loader's cached result, so they survive a daemon restart. Events say that something happened and can trigger a refresh (E3's `OnEvent`). They never hold relationships.
4. **A row click opens the record's URL in M3.** Selection from a row is M4's.
5. **Log records have no id;** their order is enough.
6. **No git-remote default.** Loaders run their CLIs in the space's directory, so `gh` finds the repo itself. Parameters are only for what the space doesn't imply.
7. **Space settings:** `.workspace/settings.json` holds plain, non-secret, shareable values that parameters default from, through `x-combine-setting` (section 7). The app asks once for a missing setting and offers to save it, and a panel can override it.
8. **Applying a group resolves parameters through the space settings.** The group may fix some values, and the app asks only for what's still missing (section 8).
9. **Results over 1 MiB are paged over the wire** (section 9).

**Still open:**
- **The exact shapes and caps.** The field lists, the state enums, the default columns and the cap values are starting values. They need the owner's reaction before they go into SPEC with the M3 slices.
- **The new client messages.** These are the request that saves a space setting and the paged result delivery. They are specified with M3's protocol bump.
- **Committing the settings file.** Should SPEC recommend committing `.workspace/settings.json` while leaving `layout.json` uncommitted?
