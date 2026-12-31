# Writing a Combine plugin

A Combine plugin is a folder containing `plugin.json`, JavaScript loaders, and optional kind JSON files and web pages. Installing a plugin adds new panel types and kinds to a host without rebuilding the app or the daemon.

If you are an agent using Combine over MCP, the same rules are also served built-in as `skill://combine/plugins/SKILL.md`, `skill://combine/loaders/SKILL.md`, `skill://combine/loaders/references/streaming.md`, `skill://combine/plugins/references/view-language.md` and `skill://combine/plugins/references/pages.md`.

## Folder layout and limits

```
my-plugin/
  plugin.json          # manifest (<= 64 KiB)
  sources.json         # optional source definitions for the operator
  items.js             # loader ES module
  detail.js            # loader ES module
  kinds/
    my-item.json       # optional custom kind definition
  pages/
    board/             # optional web page that draws a panel
      index.html
```

Plugin limits enforced at install and load:

- At most **16 panel types** and **16 kinds**, with at least one of either.
- At most **64 files** (including `plugin.json` and `kinds/*.json`), each at most **204,800 bytes**, **1 MiB** total. The files of [pages](#pages-draw-a-panel-with-your-own-html) have limits of their own.
- Paths are 1–512 bytes, at most 8 segments deep; each segment is 1–128 bytes of `[A-Za-z0-9_.-]` and can't start with `.`. Dotfiles and dot-directories are skipped at install; symlinks and non-regular files are refused.
- At most **64 capabilities** (`capabilities.cli` and `capabilities.mcp` combined) and **32 parameters** per panel type.
- Strict JSON: repeated object keys are refused, and nesting is capped at 32 levels.

## `plugin.json`

```json
{
  "version": 1,
  "name": "tracker",
  "release": "1.0.0",
  "description": "Open work items and details for our issue tracker",
  "capabilities": {
    "cli": ["tracker-list"],
    "mcp": ["tracker/get_item"]
  },
  "kinds": ["work-item"],
  "detail_panels": [
    { "source": "list", "targets": ["detail"] }
  ],
  "events": {
    "synced": {
      "description": "Emitted after the list loader refreshes",
      "schema": {
        "type": "object",
        "additionalProperties": false,
        "required": ["count"],
        "properties": { "count": { "type": "integer", "minimum": 0 } }
      },
      "emitters": ["loader"]
    }
  },
  "panels": {
    "list": {
      "title": "Work items",
      "kind": "combine@1/issue-list",
      "loader": "items.js",
      "refresh": { "interval_secs": 60 },
      "params": {
        "type": "object",
        "additionalProperties": false,
        "required": ["project"],
        "properties": {
          "project": {
            "type": "string",
            "title": "Project key",
            "pattern": "^[A-Z][A-Z0-9_]{1,9}$",
            "x-combine-setting": "tracker.project"
          }
        }
      }
    },
    "detail": {
      "title": "Work item detail",
      "kind": "combine@1/issue-detail",
      "reads": ["combine@1/issue-list"],
      "loader": "detail.js",
      "refresh": { "interval_secs": 60 }
    }
  }
}
```

Key fields:

- **`version`**: always `1` (the manifest format version).
- **`name`**: `[a-z][a-z0-9-]{0,31}`. `combine` is reserved.
- **`release`**: `MAJOR.MINOR.PATCH` (your plugin's version). Panel and kind references use the major number: `<name>@<major>/<panel-type>`.
- **`capabilities`**: optional `{ "cli": [...], "mcp": [...] }`. Narrowing declarations only — loaders cannot call undeclared labels or tools, and declaring one here never grants host approval. MCP entries are exact, case-sensitive `server/tool` strings.
- **`kinds`**: optional list of 0–16 kind names (an empty list is fine when the plugin declares at least one panel type). Each name `<k>` maps to `kinds/<k>.json` inside the plugin folder.
- **`detail_panels`**: optional list of 1–16 `{ "source": "<panel-type>", "targets": ["<panel-type>", ...] }` associations (1–3 targets, in tab order). When a user clicks a row in `source` and no placed panel follows its selection, Combine opens `targets` in the detail popup. Both `source` and `targets` must be co-declared panel types that fill kinds, and the association alone isn't enough:
  - The source's kind must set its key from `/ref` with the shared Ref schema, as `combine@1/issue-list` and `combine@1/pr-list` do, and its View's row `click` must select that Ref with a single `select` action (as in `{ "type": "select", "value": "/ref" }`).
  - Each target's kind must have a View, set no key and not be a log; the target must not use `refresh.on_event`, and must follow the source's key: by default through its kind's `selection.reads`, or with explicit `reads` naming a kind whose setter sets that key from `/ref` with the source's schema.
  - Otherwise no popup opens.
- **`events`**: optional map of 1–16 plugin event topics (`plugin/<name>/<event-name>`). Each entry declares `description` (1–512 bytes), an object-rooted `schema`, and `emitters` (1–3 of `"loader"`, `"agent"`, `"view"`).

## Panels

Each entry under `panels.<type>` defines a panel type that users place from the panel picker or agents create with `create_panel`, in a tile the user names:

- **Kind-backed panel type (`"kind"`):** set `"kind": "<plugin>@<major>/<kind>"` (for example `combine@1/issue-list` or your own `tracker@1/work-item`). You get that kind's record contract, paging, selection and View. Do not set `produces`, `min_minor`, `paging`, `columns`, `x_axis` or `y_axis`.
  - **`reads`**: optional array of 1–4 distinct setter kind references (not raw key names), such as `["combine@1/issue-list", "combine@1/pr-list"]`. Replaces the kind's default `selection.reads`. Cannot be combined with `refresh.on_event`.
- **Direct record panel type (`"produces"`):** set `"produces"` to a shipped record type. The app draws seven of them with its built-in records renderer: `combine/row@1`, `combine/issue@1`, `combine/pull_request@1`, `combine/check@1`, `combine/log@1`, `combine/series@1` and `combine/object@1`. `combine/issue_detail@1`, `combine/pull_request_detail@1` and `combine/diff@1` are accepted too but have no default renderer; to display them, fill a kind with a View instead.
  - `combine/row@1` requires `columns` (1–32 `{ id, label, type }` objects, where `type` is `text`, `number`, `time`, `url`, `state`, `user` or `tags`).
    - A column can also have `"highlight": true`. The app then marks a value in it for 2 seconds when it changes after it stood for 30 seconds, with a tint that doesn't move. A value that changes all the time is never marked, and neither is anything when more than 20 marks would be on screen together. Give it to the few columns whose change matters, such as a state. A row is known by its `key`: without one it is never marked, so give it one and keep it the same from run to run. Combine 0.3 and earlier refuse a plugin with this field.
  - `combine/series@1` requires `x_axis` (`"time"` or `"category"`). With `"time"`, each `x` is an RFC 3339 time with `Z` or an offset; a time without one is refused. The app shows times in the reader's time zone, so any offset will do. For one value per day, give every point at midnight in one offset, such as `2026-12-30T00:00:00Z`: the app then shows the dates as you gave them.
  - `combine/log@1`: each `at` is an RFC 3339 time with `Z` or an offset. The app shows it in the reader's time zone, and as you gave it on hover and in copied lines.
  - `combine/series@1` can also declare `y_axis`, for example `"y_axis": { "min": 0, "max": 100 }` for a percentage. It is the least range the value axis shows: a value outside extends the axis, so nothing is cut off. Both numbers are required, from -10^15 to 10^15, with `min` below `max`. Without `y_axis` the range follows the values.
  - `combine/object@1` shows one thing that isn't a row, such as a deployment's facts: `{ title?, fields: [{ label, value }] }`. The fields keep their order, a label may repeat, and a `value` is any JSON: at most 8 levels deep, each text and name in it up to 4 KiB. Several records are drawn one under the other. The app rounds whole numbers above 9,007,199,254,740,991, so send a longer ID as text.
  - Table types may declare `paging`: `{ "mode": "append" | "snapshot", "key": ... }`, with `key` `/key` for `combine/row@1` and `/ref` for issue, pull request and check tables (note: only kind panels with a View currently draw Load more in the app).
- **Page panel type (`"page"`):** your own web page draws what the loader returns. See [Pages](#pages-draw-a-panel-with-your-own-html).

### Refresh policies

Every runnable panel loads once on startup and when approved or when its manifest changes. Omit `refresh` for manual-only refreshes after that, or set exactly one of:

- **`{ "interval_secs": N }`**: periodic refresh, `N` from `10` to `86400`. A loader may ask for its next run sooner with `retry_in` (see Output caps and error handling).
- **`{ "on_event": [{ "topic": "...", "schema"?: {...} }] }`**: 1–16 triggers matching built-in topics, `agent/<name>`, `plugin/<plugin>/<name>`, or prefixes ending in `.*` or `/*`. A trigger on `agent/` topics must give `schema`, an object-rooted JSON Schema its payloads must pass; a built-in or `plugin/` trigger must not give one. Either mistake refuses the plugin. Event-triggered panels do not follow selection keys.

### Time limit

A loader's run gets 10 seconds. For a slow source, set `"time_limit_secs"` on the panel type, from `10` to `30`; over 10, the run gets that and 2 seconds more. A source with a longer `timeout_ms` needs the panel type's `time_limit_secs` too, or the run's 10 seconds cut its call short. A host makes one run over 10 seconds at a time, whichever plugin or agent asked for it. Meanwhile another panel's long run waits, and a long `run_loader` call is refused with `busy` at once; runs with the usual limit don't wait for it. In a detail popup the loader still gets 10 seconds. A Combine version from before this field refuses the plugin.

### Parameters and space settings

`params` is a closed JSON Schema object (`"type": "object"`, `"additionalProperties": false`, `"properties": { ... }`, optional `"required"`). Each property is a scalar (`string`, `integer`, `number` or `boolean`) and may add `"x-combine-setting": "<namespace>.<name>"` (lower-case, never `combine.*`).

Parameter resolution order:

1. The panel's own explicit `params` value.
2. The space setting named by `x-combine-setting` in `<project>/.workspace/settings.json`.
3. The property's `default`.

Resolved parameters are capped at 16,384 bytes of JSON. A missing required parameter or a value failing its schema stops the panel with `invalid_params`.

## Kinds

Reuse one of Combine's six built-in starter kinds (`combine@1/issue-list`, `combine@1/issue-detail`, `combine@1/pr-list`, `combine@1/pr-detail`, `combine@1/checks`, `combine@1/diff`) whenever your data fits — that gives you cross-plugin selection automatically. Detail popups for your own lists still need a `detail_panels` association: Combine's built-in popup routes cover only the three starter plugins. Agents can inspect all available kinds in a space with `list_kinds` and `get_kind`.

A seventh built-in kind, `combine@1/branch-review`, is for the review threads of the checked-out branch: `combine/diff@1` records with `threads` and no patch. An installed panel type that fills it and follows no selection is offered under **Reviews** in the Local changes panel, as GitHub's **Branch reviews** is.

To ship a custom kind, list its name in `plugin.json`'s `kinds` array and add `kinds/<name>.json` (at most 64 KiB):

```json
{
  "version": 1,
  "title": "Work items",
  "description": "Custom work items table",
  "record": {
    "type": "object",
    "additionalProperties": false,
    "required": ["id", "title", "status"],
    "properties": {
      "id": { "type": "string", "minLength": 1, "maxLength": 64 },
      "title": { "type": "string", "minLength": 1, "maxLength": 512 },
      "status": { "type": "string", "enum": ["open", "done"] }
    }
  },
  "selection": {
    "sets": "selected_work_item",
    "value": "/id",
    "schema": { "type": "string", "minLength": 1, "maxLength": 64 }
  },
  "paging": { "mode": "append", "key": "/id" },
  "view": {
    "node": "table",
    "columns": [
      { "label": "ID", "cell": { "node": "text", "value": "/id" }, "sort": "/id" },
      { "label": "Title", "cell": { "node": "text", "value": "/title" }, "sort": "/title" },
      { "label": "Status", "cell": { "node": "badge", "value": "/status", "tones": { "done": "success" } } }
    ],
    "on": { "click": [{ "type": "select", "value": "/id" }] },
    "empty": { "node": "empty", "text": "No work items." }
  }
}
```

Rules for `kinds/<name>.json`:

- **`record`**: either a shipped registry type name (except `combine/row@1` and `combine/series@1`, which require `columns` / `x_axis`) or an object-rooted JSON Schema (≤ 16 KiB, ≤ 16 subschemas deep, ≤ 64 properties per object, ≤ 64 enum values, patterns ≤ 1,024 bytes compiled with Rust's linear-time `regex` — no lookaround or backreferences).
  - Combine's schema subset accepts 18 keywords: `type`, `properties`, `required`, `additionalProperties`, `enum`, `const`, `default`, `title`, `description`, `minLength`, `maxLength`, `minimum`, `maximum`, `pattern`, `format` (`date-time` or `uri`), `items`, `minItems`, `maxItems`. No `$ref`.
  - For a kind-defined record schema, loaders return envelope `type` as `"<plugin>/<kind>@<major>"`.
- **`selection`**: optional. Set `{ "sets": "<key>", "value": "<pointer>", "schema": {...} }` for a setter, or `{ "reads": "<key>" }` for a default reader. The example's `selected_work_item` from `/id` works for panels that follow `tracker@1/work-item`, but it can't be a detail popup source, which must set its key from `/ref` with the shared Ref schema.
- **`paging`**: optional `{ "mode": "append" | "snapshot", "key": "<pointer>" }`. A `snapshot` cursor must stay valid across refreshes (see [`ctx.page`](#what-ctx-provides)).
- **`view`**: a declarative View tree (see [Views](#views)), or `{}` to fall back to the record type's default renderer if one exists.

## Loaders

A loader is an ES module whose default export is a function `load(ctx)`, `async` or not. It runs in a QuickJS isolate inside `combined` with **no filesystem, network, process or timer APIs**, capped at **10 seconds** (or the panel type's [`time_limit_secs`](#time-limit) plus 2) and a **16 MiB heap**. Its only allowed import is `@combine/loader`:

```js
import { ok, ref, link, issueKeys } from "@combine/loader";

export default async function load(ctx) {
  const rows = await ctx.cli.run("tracker-list", { project: ctx.params.project });
  const records = rows.map((item) => ({
    ref: ref("tracker", "tracker.example.com", ctx.params.project, String(item.id)),
    title: item.title,
    state: item.closed ? "Closed" : "Open",
    native_state: item.status,
    url: item.url,
    assignees: item.assignees ?? [],
    labels: item.labels ?? [],
    updated_at: item.updatedAt,
  }));
  return ok("combine/issue@1", records, {
    page: { next_cursor: null, truncated: false },
  });
}
```

### What `ctx` provides

- **`ctx.params`**: deep-frozen object of resolved scalar parameters.
- **`ctx.cli.run(label, args?)`**: runs an approved `run`-mode CLI allowlist entry declared in `capabilities.cli`, in the space's folder. Returns `{ text }` for `text` sources or the parsed value for `json` sources (2 MB stdout cap; stopped after the entry's `timeout_ms`, 8 s by default and at most 30 s, or shortly before the run's own time limit). Throws `SourceError` with `code`: `not_approved`, `bad_args`, `source_failed`, `source_timeout` or `rate_limited`.
- **`ctx.cli.stream(label, args?, options?)`**: for `combine/log@1` panels, and for charts (`combine/series@1`) and tables (`combine/row@1`) that have no `paging`, `kind` or `selection`; requests a `stream`-mode CLI entry once per `load`. Export `onLines(ctx, lines)`, `async` or not (100 ms cap, up to 100 `{ at, text }` lines per batch) to map incoming lines to `combine/log@1` records, or omit `onLines` to keep raw `{ at, text }` records. In a chart or a table `onLines` is required and gets up to 40 lines at most twice a second. For a chart with `x_axis` `time` it returns the new points, and `{ window_secs }` (10 to 86400) says how far back the chart goes. For any other chart or a table it returns all bars or rows, each time. `undefined` changes nothing.
- **`ctx.mcp.call(server, tool, args)`**: scheduled `load` only. Calls an approved MCP server and tool declared in `capabilities.mcp`. `args` must be an explicit JSON object (even `{}`). Returns `{ content, structuredContent }`. Throws `SourceError` (`not_approved`, `bad_args`, `auth_required`, `source_failed`, `source_timeout`, `rate_limited`).
- **`ctx.check(result)`**: what the daemon would refuse in the text or the records of `result`, as one line, or `null`. Nothing is returned or kept. Use it when a second source only adds to the records: one bad value fails the whole result, so if the check finds something, return the records without the addition. `null` also when `run_loader` is called without a record type.
- **`ctx.state` and `ctx.selection.last`**: present on panels that follow selection keys. `ctx.state` maps each followed key to its held value; `ctx.selection.last` names the most recently selected followed key (or `null` after a restore).
- **`ctx.page`**: present on paged panels (`{ cursor }`, where `cursor` is `null` on page 1 and the previous `next_cursor` on later pages). Paged panels must return an `ok(...)` envelope with `page: { next_cursor, truncated }`, and every record must have a unique paging key. A background refresh loads the first page again and then the pages the user had loaded (at most 16); any other refresh drops them. A snapshot cursor names how much of the list to return, so it must stay valid in later refreshes with the same parameters and selection. A loader that can't use a cursor must fail the run, not return a shorter list. A loader that emits an event on every page must catch `rate_limited`: one refresh can run its pages faster than a panel may emit (1 a second, burst of 5), and an uncaught refusal fails the run.
- **`ctx.event` and `ctx.events`**: `ctx.event` holds the triggering event plus `coalesced`, or `null` on a run with no triggering event, including an `on_event` panel's initial load. On `on_event` panels, `ctx.events.on(topic, handler)` calls `handler` with the current event when it matches `topic`, and `ctx.events.recent(topics, limit?)` reads the retained history of declared trigger topics. Shared scheduled `load` runs can also call `await ctx.events.emit(topic, payload)` for a plugin topic declared with `"loader"` in `emitters`.

### Output caps and error handling

- **Result envelope**: at most **960 KiB** (983,040 bytes) of JSON and 32 levels deep. Ask CLIs and APIs for one page and only the fields you show — oversized results are refused with `invalid_output`, never silently truncated.
- **Records**: at most **8 KiB** per record (**256 KiB** for `issue_detail`, `pull_request_detail` and `diff`); at most **1,000** records per table or diff result, **1,000** points per series result, **100** records of up to 256 fields per object result, and **1** record per detail result (0 without errors is a valid empty detail).
- **Run again**: `ok(type, records, { retry_in: 60 })` asks for the next run in 60 seconds, for example while the source is still working on the answer. It is a whole number from `1` to `86400`; anything else is refused with `invalid_output`. It only counts for a panel with `interval_secs`, and the wait is at least 10 seconds and at most that interval. It holds for one run: a newer run or another selection drops it. The result isn't marked as an error or as old. A CLI source still answers from its cache until its `ttl_ms` is over. A Combine version from before this option ignores it.
- **Errors**: return `ok(type, [], { errors: [{ source, code, message }] })` (with `page: { next_cursor: null, truncated: false }` if paged) when a source fails; the daemon treats zero records with errors as `empty_with_errors` and keeps the last good draw on screen. Let `not_approved` propagate uncaught so the panel clearly reports the unapproved source.

### Testing loaders

If you have an agent connected to `combine mcp`, use `run_loader` to iterate on a loader before installing it (pass `source`, `type`, optional `params`, `paging`, `columns`, `x_axis`, `y_axis`, `plugin`, or `lines` to test `onLines`). Note that `run_loader`:

- runs approved CLI commands for real in the space's folder;
- supports shipped registry types and `combine/page@1` only — test kind-defined records, View validation/binding, selection (`ctx.state`) and `ctx.mcp.call` by installing the plugin and placing a panel.

## Views

A kind's `view` is a declarative JSON tree rendered by the app. It runs no scripts.

### Nodes

- **Layout:** `stack` (`children`), `row` (`children`), `section` (`title`, `children`, optional `collapsible`), `empty` (`text`, allowed only inside another node's `empty` member).
- **Data:** `table` (`columns`, optional `items`, `paging`, `on`, `empty`), `list` (`item`, optional `items`, `paging`, `on`, `empty`), `fields` (`fields`), `markdown` (`value`, optional `about`), `diff` (`patch`, optional `truncated`, `path`, `old_path`, `status`, `additions`, `deletions`, `binary`, `threads`, `url`).
- **Pieces** (used in table cells, field values or layout children): `text` (`value`, optional `tone`), `badge` (`value`, optional `tones`, `tone`), `chips` (`value` pointer), `time` (`value` pointer, optional `format`: `relative` | `datetime` | `date`), `link` (`label`, plus either `url` pointer with optional `optional: true`, or `related_ref: true` for detail link lists).

Every node except `empty` and `link` also accepts `on` and `empty`; every node accepts `tooltip`, a pointer or template binding whose result is shown as plain text. A piece also accepts `"animate": { "change": "highlight" }`, which marks its value when it changes, as `highlight` does for a column of `combine/row@1`; in a list inside a list item nothing is marked. Combine 0.3 and earlier refuse it. Tones are `neutral`, `info`, `success`, `warning`, `danger` and `muted`.

Nodes `tabs`, `chart`, `log`, `avatar`, `image` and node members `timer` and `countdown` are recognized by the validator and refused as not yet supported, as is every other use of `animate`.

A `combine/diff@1` record may carry `threads`, the review threads on its file: `{ items, total, all? }`. Any plugin that fills `combine@1/diff` can set it, and a View of your own passes it on with `"threads": "/threads"` on its `diff` node. Each thread has an `id`, an https `url`, its `side` (`old` or `new`), the lines it is on now (`start`, `end`; leave both out when it is outdated or about the whole file), what it `was` written on (`start`, `end` and up to 20 `lines` of `{ text, changed, cut }`), `resolved`, `outdated`, 1 to 10 `comments` and `comments_total`. `total` counts the file's threads and `all` those of the whole diff, on a page's first record. A record with an empty `patch` and `threads` is a file that is no longer in the diff, unless its `status` is `Added` (an empty file) or it is `truncated` or `binary`. Combine draws a thread under its line when that line's text is still the last of `was`, so always give `was` for one that has a line; any other goes to the top of its file. If they come from a second source, return the diff without them when that source fails, and name it in `errors`: the panel's note shows the first error's message.

It may also carry `url`, an https link to the file's changes on the web. With `truncated: true` and an empty `patch`, Combine says that the changes weren't sent and offers that link. A View of your own passes it on with `"url": "/url"` on its `diff` node.

A `markdown` node's `about` says which text of an issue or a pull request it draws, so that people can comment on a passage of it: `{ "part": "comment", "id": "/id", "author": "/author", "url": "/url" }`, with `part` one of `description`, `comment` or `review`. A comment or review without a stable `id` can't be commented on. The built-in detail kinds do this already: give each of your `comments` an `id`, and an https `url` if it has one. Only panels that follow a selection take such comments.

### Bindings and formatters

- A string starting with `/` is an RFC 6901 JSON pointer (`/title`, `/issue/ref/id`).
- Any other string is a template: `"{/ref/id} · {/native_state|open}"` (escape a leading `/` as `\/`).
- Built-in formatters inside `{pointer:formatter(arg)|default}`: `time`, `time(date)`, `relative`, `number`, `number(0..6)`, `bytes`, `join`, `join(sep)` and `truncate(1..10000)`.
- Outside an item template, pointers read record `0`; inside a `list` item or `table` cell, pointers read the current item/row.

### Actions and triggers

`on` maps triggers to actions, each action list holding 1–8 actions. `click`, `double_click` and `context_menu` take an action list; `key` takes a map from key names (such as `Enter` or `Ctrl+c`) to action lists; `appear` and `disappear` take an object with `do` (an action list) and optional `threshold` and `dwell_ms`. Actions are:

- **Gesture-only** (`click`, `double_click`, `context_menu`, `key`): `select { value }`, `open_url { url }`, `copy { value }`, `emit { topic, payload }`.
- **Gesture or automatic** (`appear`, `disappear`): `set_state { key, value }` (view-local state; does not reload the loader) and `refresh` (automatic refresh obeys Interval deadlines only).

For the complete node, binding and action grammar, see [crates/combined/src/mcp_server/skills/plugins/references/view-language.md](../crates/combined/src/mcp_server/skills/plugins/references/view-language.md).

## Pages: draw a panel with your own HTML

A panel type can bring its own web page instead of a View. Your loader fetches the data as usual, and your HTML, CSS and JavaScript draw it. Use this when a table, a log, a chart or a View can't show it: a board, a map, a tree of layers. If a View can, prefer the View: it looks like the rest of Combine and needs no code of yours in the app.

The app shows pages on a Mac with **macOS 14 or later** and on Linux. On an older Mac it shows none, so also give a plain panel type for those, as `without_pages` does below. The plugin's host can be a Mac or Linux.

### A small example

```
layers/
  plugin.json
  layers.js              # the loader
  table.js               # the loader of the plain table
  pages/
    tree/
      index.html         # the page
      app.js
```

`plugin.json`:

```json
{
  "version": 1,
  "name": "layers",
  "release": "1.0.0",
  "panels": {
    "tree": {
      "title": "Layers",
      "page": "pages/tree",
      "loader": "layers.js",
      "refresh": { "interval_secs": 120 },
      "selects": ["layer"],
      "follows": ["layer"],
      "without_pages": "table"
    },
    "table": {
      "title": "Layer table",
      "produces": "combine/row@1",
      "loader": "table.js",
      "columns": [{ "id": "name", "label": "Name", "type": "text" }]
    }
  }
}
```

`layers.js` returns one value, which can be any JSON:

```js
import { ok } from "@combine/loader";

const layers = [
  { id: "app", name: "App" },
  { id: "core", name: "Core" },
  { id: "store", name: "Storage" },
];

export default function load() {
  return ok("combine/page@1", { layers });
}
```

`table.js` returns the same layers as rows, for where no page can be shown:

```js
import { ok } from "@combine/loader";

const layers = [
  { id: "app", name: "App" },
  { id: "core", name: "Core" },
  { id: "store", name: "Storage" },
];

export default function load() {
  return ok("combine/row@1", layers.map(({ id, name }) => ({ key: id, cells: { name } })));
}
```

`pages/tree/index.html`:

```html
<!doctype html>
<meta charset="utf-8">
<title>Layers</title>
<style>body { color: var(--combine-text, #222); background: var(--combine-background, #fff); }</style>
<p id="note" role="status"></p>
<div id="layers"></div>
<script type="module" src="app.js"></script>
```

`pages/tree/app.js` draws the layers. It keeps the buttons it has and changes only what is new, so a user who went to one with Tab doesn't lose their place when they press it or when new data comes:

```js
const note = document.querySelector("#note");
const list = document.querySelector("#layers");
const buttons = new Map(); // by the layer's id

function buttonOf(id) {
  if (!buttons.has(id)) {
    const button = document.createElement("button");
    button.onclick = () =>
      combine.selection.set("layer", { id }).catch((why) => { note.textContent = why.message; });
    buttons.set(id, button);
  }
  return buttons.get(id);
}

function draw() {
  const { value, stale, error } = combine.data;
  note.textContent = error ? error.message : stale ? "This may be out of date." : "";
  if (value === null) return;
  const selected = combine.selection.get("layer");
  const there = new Set(value.layers.map((layer) => layer.id));
  for (const [id, button] of buttons) {
    if (!there.has(id)) { button.remove(); buttons.delete(id); }
  }
  value.layers.forEach((layer, at) => {
    const button = buttonOf(layer.id);
    button.textContent = layer.name;
    button.setAttribute("aria-pressed", String(selected?.id === layer.id));
    // One that is in its place stays there, and keeps the keyboard.
    if (list.children[at] !== button) list.insertBefore(button, list.children[at] ?? null);
  });
}

combine.addEventListener("data", draw);
combine.selection.addEventListener("change", draw);
draw();
```

Install it with `combine plugin install layers`, add the panel **Layers** to a tile and approve it. The layers are written into the loaders here, so this works on any host. In a plugin of your own the loaders read them from a source: name it in `capabilities`, as in [`plugin.json`](#pluginjson) above, call it with `ctx.cli.run` or `ctx.mcp.call` ([What `ctx` provides](#what-ctx-provides)), and have the user [approve it](#3-approve-sources-and-panels).

### With React

Combine builds nothing, and a page can't load React from a site. Bundle it into the page's script yourself, with any bundler, and install the plugin with the result. Keep the sources and `node_modules` outside the plugin's folder. The page above needs only another `app.jsx`:

```jsx
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";

function Layers() {
  const [{ value, error }, setData] = useState(combine.data);
  useEffect(() => {
    const changed = () => setData(combine.data);
    combine.addEventListener("data", changed);
    changed();
    return () => combine.removeEventListener("data", changed);
  }, []);
  return (
    <>
      <p role="status">{error?.message}</p>
      <ul>{value?.layers.map(({ id, name }) => <li key={id}>{name}</li>)}</ul>
    </>
  );
}

createRoot(document.querySelector("#layers")).render(<Layers />);
```

In a folder beside `layers`, this puts React and your code into one file of about 220 KB, which replaces the example's `app.js`:

```sh
npm install react react-dom esbuild
npx esbuild app.jsx --bundle --minify --jsx=automatic --outfile=../layers/pages/tree/app.js
```

### The fields

A panel type has exactly one of `kind`, `produces` and `page`. With `page`:

- **`page`**: a folder of your plugin with an `index.html` in it. Two panel types may use the same folder. Keep loaders and kind files out of it.
- **`selects`** and **`follows`**: the selection keys your page may set, and those it is told of. At most 4 each, of lower-case letters, digits and `_`, starting with a letter.
- **`loads_for`**: those of `follows` for which your loader runs again when the user selects something else. The loader finds the values in `ctx.state`. It also runs with nothing selected, when `ctx.state` is `{}`: return something to choose from. Can't be combined with `refresh.on_event`.
- **`without_pages`**: another panel type of your plugin, one without `page`. Where Combine can't show pages, such as on a Mac before macOS 14, it offers that one with a button.
- `params`, `refresh` and `time_limit_secs` work as for any panel. `min_minor`, `paging`, `columns`, `x_axis`, `y_axis` and `reads` can't be used, and a page can't be a tab of the detail popup.

Sizes: at most **1 MiB** for one file of a page and **3 MiB** for all page files of the plugin. They count among its 64 files, but not against the limits for its other files. What the loader returns is at most **960 KiB**.

### What a page can't do

A plugin's page has **no network**. It loads its own files, and nothing from any site: no CDN, no web font, no `fetch` to an API. Copy what it needs into its folder, and fetch data in the loader. It can't open windows, download files, print or show `alert` either. A link shows its address, with a button that opens it in the browser.

### What Combine gives it

Your scripts find `window.combine`, with nothing to load:

- **`combine.data`** is `{ value, at, stale, error }`. `value` is what your loader returned, and `at` when, in milliseconds since 1970. Both are `null` until the first result, and can be while your script starts, so draw again at every `data` event of `combine`. When a run fails the old value stays, `stale` is true and `error` has a `code` and a `message`.
- **`combine.refresh()`** asks for newer data. After the user's click it is the panel's **Refresh**. Called by itself it runs the loader only once the panel's interval is over, so a timer in the page gains nothing.
- **`combine.selection.get(key)`** gives what is selected for a key in `follows`: `null` for nothing, `undefined` until the first `change` event of `combine.selection` and for other keys.
- **`combine.selection.set(key, value)`** selects something for all panels of the space that follow the key, and `null` clears it. A value has at most 4,096 bytes of JSON. If a kind sets the same key, the value has to fit that kind's `selection.schema`.
- **`combine.ask({ label, text })`** puts a label and a quoted text in the panel's request box. The user adds their question and sends it to an agent, or not. The label is one line of at most 128 bytes, the text at most 20 lines and 4,096 bytes. An `@` or `$` that an agent could take for a file or a skill is written `\u0040` or `\u0024` in the box, and counts as those 6 bytes.
- **`combine.save(value)`** and **`combine.load()`** keep one JSON value of up to 1 MB with the panel. `load` gives `undefined` when nothing was saved. It is a file in the project, so save no secrets.
- **`combine.theme`** has `mode`, `colors` and a `change` event. The same colours are the CSS variables `--combine-background`, `-surface`, `-raised`, `-text`, `-muted`, `-border`, `-accent`, `-accent-text`, `-red`, `-green`, `-yellow` and `-blue`.

### Only after a click or a key

`selection.set` and `ask` work only within a second after the user clicked in the page or pressed a key in it. So does a refresh at once. Call them straight from your event handler, not after a slow `await`: a click or a key elsewhere in Combine, or another window that takes the keyboard, ends the second early. A page can't select or ask by itself, for example when it loads or from a timer. A touch on a touchscreen doesn't count as a click yet.

One click can set two keys, but it gives only one `ask`, and nothing after that. Scrolling, moving the pointer and holding a key down don't count.

When a call is refused, its promise rejects with an `Error` that has a `code`, and the page's console, the line under the page, says so:

| `code` | Meaning |
| --- | --- |
| `no_gesture` | The user didn't click or press a key in the page in the last second. |
| `not_declared` | The key isn't in `selects`. |
| `too_large` | The value, the label or the text is too long. |
| `empty` | An ask without a label. |
| `refused` | Combine or the host said no. The message says why, such as a value that doesn't fit the key. |
| `busy` | The user has something open or unsent in the panel's request box, or went on to something else, such as a terminal. |
| `dropped` | The page was closed or loaded again before its turn came. |
| `offline`, `unsettled`, `unknown` | The host isn't connected, can't say now whether the page may run, or didn't answer in time. After `unknown` a selection may have been made all the same. |
| `copy` | An ask in the hidden copy that an agent tests. |

`save` and `load` fail in the same way, with `offline`, `too_large`, `too_many`, `not_allowed`, `failed` or `ended`. A `load` that failed doesn't mean that nothing was saved, so don't save over it.

### Make it work without a mouse

Use real controls: `<button>`, `<a href>`, `<input>`, `<select>`. They can be reached with Tab, and Space or Enter on them counts as the user's input. If you build a control of other elements, give it `tabindex="0"`, a `role`, a name, and a key handler for Space and Enter.

With VoiceOver, its own press command (VO-Space) presses a control, but doesn't count as the user's input yet: a button that selects or asks then gets `no_gesture`. Moving the keyboard's focus to the control and pressing Space does work. So never make something that can only be clicked, and show the message of a refused call where a screen reader hears it, as the example does with `role="status"`.

### Approval and updates

A page is your code running in Combine, so the user sees that when they add or approve the panel. The approval is for the exact files that were installed. After an update the open page closes, and starts again once the panel is approved.

What a page saved stays with the panel when you publish a new release, as long as the plugin's name, its major version and the panel type stay the same. Keep reading what an older release saved.

### Test a page

Files in your folder change nothing until you install the plugin again with `combine plugin install <dir>`. Then approve the panel if it asks for it.

An agent connected to `combine mcp` can try the page for you:

- `run_loader` with `type` `combine/page@1` runs the loader alone.
- `page_check` opens a hidden copy of the page and answers with its errors, its console and a picture. `page_read` and `page_act` with `"target": "test"` read that copy and click in it:

  ```
  page_check {"panel": "panel-3"}
  page_read {"panel": "panel-3", "target": "test"}
  page_act {"panel": "panel-3", "target": "test", "steps": [{"do": "click", "on": "Core"}]}
  ```

- For `page_check` the panel's space has to be open in Combine, since a page gets its data there; otherwise the agent gets `space_not_open`. Once there is a copy, `page_read` and `page_act` go on in it when you open another space.
- The copy has the data your panel has now and starts with what you have selected. It changes nothing outside: what it selects, asks and saves stays in the copy, and no loader runs. So try what `loads_for` does by hand.

## Declaring sources in `sources.json`

You can ship a `sources.json` beside `plugin.json` to give operators machine-readable source definitions. This example matches the `tracker-list` and `tracker/get_item` capabilities in the example manifest:

```json
{
  "version": 1,
  "cli": [
    {"label": "tracker-list", "program": "gh", "args": ["issue", "list", "--json", "number,title"], "output": "json"}
  ],
  "mcp": [
    {
      "server": {
        "label": "tracker",
        "transport": "http",
        "url": "https://tracker.example/mcp",
        "bearer_env": "TRACKER_API_KEY",
        "timeout_ms": 8000,
        "ttl_ms": 0
      },
      "tools": ["get_item"]
    }
  ]
}
```

The starter format is strict v1 JSON (up to 64 KiB and 32 nesting levels). Both arrays are required but can be empty. No unknown or duplicate keys, explicit `null`, repeated labels within a source type or repeated tools. CLI labels and MCP `server/tool` pairs must match the manifest's `capabilities` exactly.

- A CLI entry requires `label`, logical `program` (`gh` or `acli`) and ordered string `args`. It may also declare typed `slots`, empty `env`, `mode: "run"`, `output` (`text` or `json`), `timeout_ms`, `ttl_ms`, and `not_found`. A `not_found` check must refer to a distinct slot-free run entry in the same sidecar, with no `not_found` of its own.
- An MCP entry has a `server` with exactly the six fields shown and a nonempty list of exact `tools`. Only `transport: "http"` with an HTTPS URL is supported here. `bearer_env` names a variable in the daemon's environment; never put a key, authorization header or other credential in the sidecar.

`combine plugin install` hashes and stores the sidecar as an ordinary file; it doesn't interpret it or grant access. `combine plugin setup` reads source declarations only for the three shipped starters, not for an arbitrary plugin, and the same is true of the app's Plugins screen. For third-party plugins, document how operators add definitions to the host's `settings.json` (using absolute executable paths for CLI entries), configure any service credentials, and [approve sources and panels manually](#3-approve-sources-and-panels). The manual host configuration can use supported sources outside the starter format.

## Installing, the lockfile and approvals

### 1. Install the plugin

In the app, click **Plugins…**, choose the host, enter the folder's full path under **Install from a folder**, click **Review**, then **Install**. This installs for the whole host and approves no source. If the plugin needs sources, click **Review sources** afterwards.

Or use the command line on the host, which you need for a new install for one project:

```sh
# Host-wide install:
combine plugin install ./my-plugin

# Or scoped to a single project:
combine plugin install ./my-plugin --project ~/projects/your-repo
```

`combine plugin install` checks the manifest, files and kind schemas, then prints a summary: the panels, the sources and whether each is approved, the number of files and the overall **plugin hash**. Add `--show-files` to also see, on a first install, every file's SHA-256, panel types, kinds, event declarations and declared capabilities, or on a reinstall with changes, what changed in files and declarations from the installed copy. It asks `Approve? [y/N]` on `/dev/tty`. Reinstalling the release and bytes already installed in that scope doesn't ask and leaves approvals as they are; if the stored copy no longer verifies, it is written again. Approved bytes are copied into `~/.config/combine/plugins/<plugin hash>/` and recorded in `~/.config/combine/trust.json`.

To remove a plugin, click **Uninstall** on the Plugins screen, or run `combine plugin uninstall <name> [--project <dir>]`. Both show what stays first: sources, approvals and placed panels are kept.

### 2. Pin the plugin in `.workspace/plugins.lock.json` (optional)

Commit `<project>/.workspace/plugins.lock.json` when you want every host opening the project to require the exact release and content hash:

```json
{
  "version": 1,
  "plugins": {
    "tracker": {
      "release": "1.0.0",
      "hash": "<64 lowercase hex digits from combine plugin install>"
    }
  }
}
```

If an installed plugin does not match the pin, its own panels stop with `lockfile_mismatch`, and panels of other plugins that fill or follow its kinds stop with `kind_missing`, until the matching release is installed or the pin is updated.

### 3. Approve sources and panels

Remember that approvals are separate:

1. **CLI entries / MCP servers & tools:** add definitions to `~/.config/combine/settings.json` and approve them with **Review sources** in the app, or in your terminal (`combine approvals approve <label>`, or `combine approvals mcp approve <label>` + `combine approvals mcp approve-tool <label> <tool>`).
2. **Panel execution manifest and space-setting values:** after placing a panel, if it says **Needs your approval** (`untrusted` in the MCP tools), approve it with **Review and approve** in the panel header or `combine trust list` / `combine trust approve <manifest hash>`. A manifest approval covers the space-setting values it reads. Saving a setting in the picker approves that value; the picker auto-approves a new manifest only if the values it reads are already approved.

What requires re-approval:

- Reinstalling changed plugin files (new plugin hash).
- Changing panel parameters or space settings to values not yet user-approved.
- Changing declared CLI/MCP capabilities, a kind's contract (`record`, `selection`, `paging`), or which keys a panel follows (`reads`).

What does **not** require re-approval:

- Renaming a panel title, moving it between tiles, or selecting a different row.
- Editing a kind's `view`, `title` or `description` alone (that re-runs affected panels with the new kind hash without making them `untrusted`, except that reinstalling the kind's own plugin still changes that plugin's hash).

## Where to look for examples in the repo

| What you want to see | Path |
| --- | --- |
| CLI plugin filling all 6 built-in kinds, snapshot & append paging, cross-plugin Jira links, and a direct `combine/row@1` table | [`plugins/github/`](../plugins/github/) |
| CLI plugin (`acli` + `gh`) with multi-key `reads`, `not_found` exit check, and ADF-to-Markdown conversion | [`plugins/jira/`](../plugins/jira/) |
| MCP-backed plugin calling `ctx.mcp.call` over Streamable HTTP with `bearer_env` | [`plugins/linear/`](../plugins/linear/) |
| Built-in starter kind definitions (`issue-list`, `issue-detail`, `pr-list`, `pr-detail`, `checks`, `diff`) | [`crates/combined/src/core/kinds/`](../crates/combined/src/core/kinds/) |
| Exact JSON Schemas for all shipped record types and `envelope.json` | [`crates/combined/src/core/records/schemas/`](../crates/combined/src/core/records/schemas/) |
| Generated View-language reference and built-in agent skills | [`crates/combined/src/mcp_server/skills/`](../crates/combined/src/mcp_server/skills/) |
| Minimal direct-`produces` fixture joining two CLI sources | [`crates/combined/tests/fixtures/plugins/pr-issues/`](../crates/combined/tests/fixtures/plugins/pr-issues/) |
