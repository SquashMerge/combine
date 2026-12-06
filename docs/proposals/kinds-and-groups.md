# Proposal: kinds, groups and the M4 decisions

Status: decided (owner, 2026-12-03 and 2026-12-05; #214). Based on SPEC rev 78 (main bd1780e); its SPEC changes landed in SPEC rev 80. No code. Superseded in part by SPEC rev 88 (the M4 re-plan, owner, 2026-12-06): there are no panel groups or group instances, a selection is held per connection and per space and reaches every panel in the space that follows its key, a panel type declares the keys it follows (several if it likes, its kind's read being the default), and S4 #232 is dropped. The text it replaces is the short version's group and selection bullets, section 2's `group` naming S4 (D7), section 5's groups as a plugin's panel types applied together and group instances (D16, D17), section 6's per-instance group state, schema rule and one read per kind (D19, D20), section 12's S4 row and `group` payload field, the S4 rows of sections 1 and 14, and section 15's milestone paragraph.

**Starting values.** Every number, bound, rate, limit and behaviour below is a starting value, as in the earlier proposals. The owner's decisions fix the design; the numbers are tuned in practice, and a change to one is an ordinary SPEC change, not a new design. Where a choice goes beyond what the owner decided, section 18 labels it "A0, starting value", and the owner may overrule it.

The short version:

- **Kinds come from two places.** Built-in `combine/` kinds are JSON data compiled into the daemon. Plugin kinds are `kinds/<kind>.json` files inside a plugin. There is no host kind library and no `<daemon config>/kinds/`.
- **A `KindId` is `<plugin>/<kind>`.** A plugin panel type names the kind it fills as `<plugin>@<major>/<kind>`, and `combine/` is reserved.
- **Only plugin panel types fill kinds in M4.** A panel type may fill a `combine/` kind or any installed plugin's kind.
- **Approval follows the contract.** Plugin B's execution manifest (version 2) records plugin A's kind contract and contract hash. A view-only edit by A keeps B's manifest hash, so B re-runs without approval. A contract change makes B `untrusted`. If A is uninstalled, B's panel shows `kind_missing` and keeps its last good result, greyed.
- **A kind may define its own record schema.** It is checked in the isolate: the run harness calls the daemon's Rust `Schema` validator as a host function (the host validator), because QuickJS's RegExp backtracks and Rust's `regex` does not.
- **Groups are plugins.** There is no group library, no `lib.js`, no `ctx.lib`, no `create_group` and no `list_groups`. A group instance is an entry of `layout.json` `groups`.
- **Selection is per connection.** A client message sets one key of one group instance for that connection. A `Ref` is never a param; the loader reads `ctx.state.<key>`.
- **Kinds cross the wire by hash.** A `panels` entry carries `kind: { id, hash }`, a result carries `kind_hash`, and the definition travels in its own `get_kind` and `kind` pair.
- **New record types:** `combine/issue_detail@1`, `combine/pull_request_detail@1` and `combine/diff@1`. `updated_at` becomes optional in `combine/issue@1`.
- **`ctx.mcp` uses `rmcp`, with explicit caps** on both transports and a hand-written fallback. Servers are stored definitions that only `combine approvals` writes; discovery only proposes. Remote servers need an environment-variable bearer; there is no OAuth in the daemon.
- **Plugin topics and `emit` (E4 #245) are part of M4.** Loaders, the views a plugin ships and, when declared, agents emit them. There are no group-local events.
- **#187's record events fold into S1 to S4:** `issue.selected`, `issue.refreshed`, `pull_request.selected` and `pull_request.refreshed`.
- **One protocol rule.** P_M4 is shared by every M4 ticket that changes the wire, by rule R (section 14).
- **The MCP server is out of scope.** Whether it moves to `rmcp` is spike #271.

## 1. Context

#176 (MCP Events) has merged, and the M3 prerequisites (#206, #211, #213) are merged or closed. #187 (record events), #188 (`combine/object@1`), #107, #265 and spike #271 are in the M4 milestone. #238 (the acli spike) and #222 (the Linear MCP spike) supplied the findings used in sections 8 and 10. The M4 tickets, each with its role:

| Ticket | Role |
|---|---|
| A0 #214 | This proposal and the SPEC revision (no code) |
| K1 #215 | The kind model and the built-in `combine/` kinds; the host validator and the harness step |
| K2 #216 | Kinds in plugins, cross-plugin references, execution manifest v2 |
| V1 #217 | The view-language core (pure TypeScript) and the binder source |
| V2 #218 | The binder and the view check in the isolate |
| R1 #219 | Detail record types |
| S1 #220 | Selection bindings and canonical values (core) |
| S2 #221 | Per-client runs in the scheduler (core only) |
| M0 #222 | Spike on Linear's official MCP server (a gate; done) |
| M1 #223 | MCP server proposals and approvals |
| M2 #224 | The MCP client and `ctx.mcp.call` |
| V3 #225 | The View renderer (drawing) |
| V4 #226 | The action dispatcher and keyboard collections |
| K3 #227 | Kinds on the wire |
| S3 #228 | Selection on the wire and in the app |
| P1 #229 | Paging in the daemon |
| P2 #230 | Paging on the wire and in the app |
| V5 #231 | Visibility actions |
| S4 #232 | Group instances |
| V6 #233 | The `diff` node |
| K4 #234 | The first-party starter kinds |
| G1 #235 | Migrate the github plugin to the kinds and the group |
| G2 #236 | GitHub issue detail |
| G3 #237 | GitHub PR detail, checks and diff |
| J0 #238 | Spike on acli (a gate; done) |
| J1 #239 | Migrate the jira plugin to the kinds and the group |
| J2 #240 | Jira issue detail |
| LN1 #241 | The Linear plugin (new) |
| D1 #242, D2 #243, D3 #244 | Done criteria 1 and 2, 3, and 4 |
| E4 #245 | Plugin event topics and the `emit` action |
| V7 #246, V8 #247, V9 #248 | Tooltips, timers, animations (may slip to M6) |
| V10 #249, K5 #250 | View state persistence; kinds for agents (after the done criteria; may slip) |
| D4 #251 | Skills and the agent guide |

## 2. Kinds

A **kind** is a data contract that several plugins fill, made of `record`, `selection`, `paging` and `view`. A **built-in kind** is a `combine/` kind compiled into the daemon; a **plugin kind** is declared by a plugin.

- **Where kinds live (D1).** Built-in kinds are JSON data compiled into the daemon (K1 #215), planned at `crates/combined/src/core/kinds/<kind>.json`. Plugin kinds are `kinds/<kind>.json` inside a plugin (K2 #216). There is no host kind library, no `<daemon config>/kinds/` and no watch for one.
- **Names (D2).** A `KindId` is `<plugin>/<kind>`, with `<kind>` matching `[a-z][a-z0-9-]{0,31}` (`combine/issue-list`, `jira/sprint`). `combine/` is reserved, as the plugin name `combine` already is. A **kind reference** is `<plugin>@<major>/<kind>`, the same form as panel references; built-ins are `combine@1/<kind>`, and a reference to the plugin's own kind uses its own major.
- **The kind file (D3).** `{ "version": 1, "title", "description"?, "record", "selection"?, "paging"?, "view" }`, at most 65,536 bytes and 32 levels, repeated keys refused. `selection` is `{ "sets"?, "value"?, "schema"?, "reads"? }`, where `sets`, `value` and `schema` go together. A kind sets at most one key and reads at most one; keys match `[a-z][a-z0-9_]{0,63}`. `paging` is `{ "mode": "append" | "snapshot", "key": <pointer> }`.
- **No Rust names a kind's fields (D5).** Rust reserves the namespace and checks kinds generically. Built-in kinds change only with a daemon release.
- **Plugin caps and install (D6).** A plugin has 0 to 16 panel types and 0 to 16 kinds, at least one of either, so kind-only plugins are allowed. Kind files count toward the 64 files and 1 MiB. The install confirmation counts and shows each kind (id, record type or "own schema", selection, paging, contract hash) and each panel type's kind reference. A reinstall marks every kind whose contract changed: "panels of other plugins that fill it need approval again". An install refuses a plugin whose own kinds set one key with different `selection.schema`s (section 6).
- **Which kinds a panel may fill (D7).** Only plugin panel types fill kinds in M4, and a panel fills its type's kind. A panel type's `kind` excludes `produces`, `paging`, `columns` and `x_axis`. It may name a `combine/` kind or any installed plugin's kind (owner, 2026-12-03, decision 3). A kind panel's descriptor is `{ record_type: <the kind's record type>, columns: null, x_axis: null }`. There is no `kind` on a non-plugin panel, and `View { kind?: KindId }` is removed from the data model. `create_panel`'s `kind` is refused for good from K2 #216 with `invalid_arguments`, and `group` names S4 #232. K5 #250's "kinds for agents" means `list_kinds` and `get_kind` only.
- **No descriptor-dependent registry types (D47).** `combine/row@1` needs `columns` and `combine/series@1` needs `x_axis`, and D7 leaves a kind panel's descriptor with both `null` and lets neither the kind nor its panel type declare them. So in M4 a kind's `record` may not name either type: it is a kind error, refused at install (exit 1) and, for a daemon loading such a plugin, `plugin_unavailable` naming the kind, as for the view check (D12), with the text `the kind <plugin>/<kind> names <record type>, which needs columns or x_axis that a kind can't declare in M4`. No built-in or planned M4 kind names either type (the starter kinds below use the issue, pull request, check, detail and diff types, and a `produces` panel type such as github's `action-runs` still declares its own `columns`), and a kind that wants rows of its own defines its record schema (section 4). Kind-level `columns` and `x_axis`, which would join the contract and its hash, are an open follow-up.
- **The view check (D12).** The isolate checks a kind's view when the daemon loads the kind. A plugin kind whose view fails makes its plugin `plugin_unavailable`, naming the kind, and the other plugins' panels that fill it get `kind_missing`. Rust (the daemon and `combine`) checks the rest at install.

An example plugin kind that defines its own schema, `jira/sprint`, in the plugin `jira` (all names are examples; the `view` value, including its node syntax, is illustrative only, and V1 #217 defines the view language's form):

```json
{
  "version": 1,
  "title": "Sprint",
  "record": {
    "type": "object",
    "properties": {
      "key": { "type": "string" },
      "name": { "type": "string" },
      "state": { "enum": ["future", "active", "closed"] },
      "goal": { "type": "string" }
    },
    "required": ["key", "name", "state"]
  },
  "paging": { "mode": "snapshot", "key": "/key" },
  "selection": {
    "sets": "selected_sprint",
    "value": "/key",
    "schema": { "type": "string", "pattern": "^[0-9]+$" }
  },
  "view": { "node": "table", "columns": ["name", "state", "goal"] }
}
```

The `selection.schema` here has a string root: the object root of section 4 applies to record schemas, and a `selection.schema` may have a string or other scalar root. A plugin panel type then says `"kind": "jira@2/sprint"`.

The starter kinds (built in, compiled into the daemon; K1 #215, K4 #234):

| Kind | Record | View | Selection |
|---|---|---|---|
| `combine/issue-list` | `combine/issue@1` | Table: ID, title, state, assignees, updated; paged (snapshot, `/ref`) | Sets `selected_issue` = `/ref` |
| `combine/issue-detail` | `combine/issue_detail@1` | Fields, body as Markdown, comments (marked partial when `comments_total` is larger), links | Reads `selected_issue` |
| `combine/pr-list` | `combine/pull_request@1` | Table; paged (snapshot, `/ref`) | Sets `selected_pr` = `/ref` |
| `combine/pr-detail` | `combine/pull_request_detail@1` | Fields, body, comments, links | Reads `selected_pr` |
| `combine/checks` | `combine/check@1` | Table | Reads `selected_pr` |
| `combine/diff` | `combine/diff@1` | Diff, one section per file; paged (append, `/path`) | Reads `selected_pr` |

The two list kinds' `selection.schema` is the record type registry's `Ref` schema (the one `combine/issue@1` and `combine/pull_request@1` give `ref`), so `selected_issue` and `selected_pr` hold a `Ref`, or `null` when cleared (D45, D46).

## 3. Approving kinds

Decision 1 of 2026-12-03 says a plugin kind sits inside its plugin's hash, and that plugin B's manifest records plugin A's kind.

- **Plugin edits (D8).** Any edit to a plugin kind, a view edit included, is a reinstall: a new plugin hash, so that plugin's own panels need approval again. Built-in kinds change only with a daemon release. The manifest holds the contract, not the view, and the kind hash is in the effective input.
- **A0 deviation (owner review):** `record` joins `selection` and `paging` in the contract, because a kind-defined record schema is part of what a filling plugin was approved to produce and what `select` extracts. The owner's wording named `selection` and `paging`.
- **Hashes (D4).** Canonical JSON is the manifest's: compact, keys in byte order at every level, serde_json strings, `float_roundtrip` numbers. The **kind hash** is the lowercase hex SHA-256 of the whole definition. The **contract hash** is the lowercase hex SHA-256 of `{"paging":P,"record":R,"selection":S}`, with absent members `null`.
- **Execution manifest v2 (D9; Q6).** K2 #216 sets `EXECUTION_MANIFEST_VERSION` to 2. The exact text:

  ```
  {"capabilities":{"cli":[CLI],"mcp":[MCP]},"kind":KIND,"paging":PAGING,"panel_type":STR,"params":OBJ,"plugin":{"hash":HEX,"name":STR,"release":STR,"scope":STR},"settings":OBJ,"space":STR,"version":2}
  ```

  - `CLI` is the plugin's CLI labels in byte order. `MCP` is its `capabilities.mcp` entries `"<server>/<tool>"` in byte order, `[]` if none.
  - `KIND` is `null` for a `produces` type, else `{"contract":HEX,"id":"<plugin>/<kind>","major":INT,"paging":PAGING,"record":RECORD,"selection":SELECTION}`. `RECORD` is the registry name string, or the kind's schema as canonical JSON. `SELECTION` is `null`, or the kind's `selection` as canonical JSON with absent members left out.
  - `PAGING` is `null` or `{"key":STR,"mode":STR}`. The top-level `paging` is the panel type's own, so it is `null` for a type that fills a kind.
  - v1's top-level `selection` key is gone. The full kind hash is in the effective input, not the manifest, and comparison is by manifest hash, so a view-only edit keeps the hash.

  ```
  {"capabilities":{"cli":["gh-issues"],"mcp":[]},"kind":{"contract":"<64 hex>","id":"combine/issue-list","major":1,"paging":{"key":"/ref","mode":"snapshot"},"record":"combine/issue@1","selection":{"schema":{…},"sets":"selected_issue","value":"/ref"}},"paging":null,"panel_type":"issues","params":{"state":"open"},"plugin":{"hash":"<64 hex>","name":"github","release":"2.0.0","scope":"host"},"settings":{},"space":"/Users/me/src/app","version":2}
  ```

- **Across plugins (D10).** B's manifest records A's kind id, major, record, selection, paging and contract hash. This contract hash is decision 1's "hash". The comparison is B's manifest hash. A contract change makes B `untrusted`. A view, title or description change keeps B's manifest hash but changes the kind hash in B's effective input, so B re-validates and re-runs.
- **`kind_missing` (D11).** When A is not installed at the pinned major, is unusable, doesn't match the lockfile, or lacks the kind, B's panel shows `kind_missing`, with the reason in its message. The panel runs nothing and keeps its last good result greyed (`mark: failed`). The daemon keeps that result's definition for `get_kind` while it holds the result; a restart drops both. The app header reads: "Kind missing: This panel fills <kind reference>, which isn't installed on this host."

A worked example. Plugin `acme-boards` declares the kind `acme-boards/sprint`, and plugin B's panel type says `"kind": "acme-boards@1/sprint"`.

1. A changes only the view of `acme-boards/sprint` and releases a new plugin version. A's own panels need approval again (A's plugin hash changed). B's manifest records the contract, which did not change, so B's manifest hash is unchanged and B needs no approval. The kind hash in B's effective input changed, so B re-validates and re-runs.
2. A changes the kind's `paging` key. The contract hash changes, so B's manifest hash changes and B is `untrusted` until approved again. The reinstall confirmation marks "panels of other plugins that fill it need approval again".
3. A is uninstalled. A's removal neither revokes nor changes B's manifest, so B is not revoked. B's panel shows `kind_missing`, runs nothing and keeps its last good result greyed.

## 4. Kind-defined record schemas

Owner, 2026-12-05, decision 1: a kind may define its own record schema, patterns must not backtrack, and this replaces "registry types only".

- **Subset and limits (D13).** The daemon's Rust `Schema` (`core/records/schema.rs`) has an 18-keyword subset, no `$ref`, and `format` limited to `date-time` and `uri`. A record schema's root is object-typed (E4 event schemas are object-rooted too; a `selection.schema` may have a string or other scalar root, as the example in section 2 shows), and each schema is at most 16 KiB of JSON text, subschema depth at most 16 (the root is 1, and each schema under `properties` or `items` adds 1), 64 properties per object, `pattern` at most 1,024 bytes, `enum` at most 64 values. A kind definition is at most 64 KiB and 32 levels. The same limits apply to `selection.schema` and E4 event schemas. `pattern` is compiled by Rust's `regex`, so lookaround and backreferences don't compile and are refused at install.
- **Where the check runs (Q2, D14).** Step 1 of the validation pipeline runs in the isolate. After `load` returns, the daemon's run harness calls the **host validator**, the isolate's host function that runs the Rust `Schema` validator, with the Q1 limits. K1 #215 builds the host validator and the harness step; V2 #218 runs steps 2 and 3 in the isolate. There is no JavaScript or TypeScript validator.
- **Why.** QuickJS's RegExp (libregexp) backtracks, while Rust's `regex` is linear-time, so only a Rust matcher keeps "patterns must not backtrack". One implementation then serves every schema. This is the literal reading of the owner's decision; the alternative, a Rust-only check after the run, stays available if the owner prefers it.
- **Integrity rule.** The harness captures the host validator before the loader module evaluates, so loader code can't reach it. The text it validates is the text the run returns to the daemon, so the loader can't change it after the check.
- **Registry types.** A registry type's result is also checked in Rust after the run, as today, together with Combine's own checks. That check stays out of the runtime the untrusted loader just ran in.
- **Called directly.** The Rust validator is also called outside any run for `selection.schema` on arrival, plugin parameters, `agent/` trigger payloads and E4 payloads.
- **Records (D15; Q1).** Kind-defined records are at most 8 KiB each, 1,000 per table result, 960 KiB per result, depth 32. They get only the caps, plus a unique key when the kind pages; there are no `links` or `ext` rules. The record type is named `<plugin>/<kind>@<major>` (a **kind-defined record type**), and it is the envelope `type` and the descriptor's `record_type`. A schema change changes both the kind hash and the contract hash.

## 5. Groups are plugins

Owner, 2026-12-03, decision 2.

- **No library (D16).** A **group** is a plugin's panel types, applied together. There is no group definition or library, no `lib.js`, no `ctx.lib`, and no `create_group` or `list_groups`.
- **Group instances (D17, S4 #232).** A **group instance** is `{ id, plugin: "<plugin>@<major>", params? }` in `layout.json` `groups`; its ID is 1 to 256 bytes with no control characters. Applying a plugin adds one panel per panel type, as tabs of one tile. A panel joins at most one instance through `panel.json` `group`, and any plugin panel of the space may join, subject to the one-schema-per-key rule of section 6. Instance `params` resolve between the panel's own value and the space setting, at level `group` (loader-output-shapes decision 8 is kept). From S4, `group` also joins the closed `from` of resolved params, in the wire's `execution_manifest.params` and in MCP's plugin panel result, so the approval sheet shows a value's group provenance.

## 6. Selection and per-connection runs

- **Client (Q4, D18).** A **client** is one client connection to the daemon, an app window's connection to that host's daemon. MCP callers are not clients and pass group state explicitly; S2 #221 adds it to `refresh_panel` and `run_loader`.
- **The selection message (D19).** S3 #228 adds a client message that sets one key of one instance's state for its connection: `{ group, key, value, reason }`. The **selection reason** is one of:
  - `gesture`: a `select` or an Escape clear, from a click or key the host's dispatcher saw;
  - `cleared`: the selected record left a refreshed list (value `null`);
  - `restore`: a reconnect resend.

  The host stamps `reason`; view content never sets it. `GroupRef` is gone, a `Ref` is never a param, and params stay scalars. The loader reads `ctx.state.<key>`, deep-frozen, holding only the key its kind reads. A client-dependent panel doesn't run for a connection that has no value for that key, and its view shows `empty`. A value is at most 4,096 bytes of canonical JSON. Before S4, every panel of a space shares one implicit instance, with `group` `null`.
- **Group state.** The **group state** is the selection values held per (connection, group instance). On a reconnect the app is a new client and resends its group state from `ClientSpaceState.group_state` with reason `restore`, which appends no event.
- **One schema per key per instance (D20).** Every kind among an instance's panels that sets a key gives the same `selection.schema` (canonical JSON equal).
  - At install, a plugin whose own kinds set one key with different schemas is refused.
  - At join, `create_panel`, `create_and_place` and applying a group refuse a join that would make setters disagree: `invalid_field` for MCP, `invalid_request` on the wire, with the text `the group instance <id> already has a kind that sets <key> with another schema`.
  - If a disagreement arises later (an outside edit or a reinstall), the daemon refuses non-null values for that key in that instance with the same text until the setters agree.
  - Rust checks each non-null value on arrival against the key's one schema, and refuses a key no kind of the instance sets (`null` is D45's clear). A refused value leaves the state unchanged, and the client shows the panel's "selection dropped" notice.
- **Clearing is `null` (D45).** `null` is a clear sentinel outside every kind's value schema. The daemon accepts `null` for any key a kind of the instance sets, with the key and instance checks still applying, and checks only a non-null value against the schema. So the `jira/sprint` example's string-rooted key clears with Escape or a vanished record like any other, and a schema that admits `null` changes nothing, since `null` always means cleared. A clear is accepted even while the setters of a key disagree, as it needs no schema. A record whose `value` pointer resolves to nothing or to `null` can't be selected; a click on it sends nothing. A cleared key counts as no value, so a client-dependent panel that reads it doesn't run for that connection and shows `empty`.
- **Per-client runs (D21).** A client-dependent panel's generation is per (space, panel, connection). Each connection's `panels` entry announces its own `result_id` and `generation`, with no new field. The scheduler side is S2 #221 and the wire side S3 #228. Canonical values join the effective input, so equal inputs share a cache entry, and a result is published only to its own connection. Client-independent panels are unchanged. Per-connection generations keep "a late PR 123 never replaces PR 456".

## 7. Kinds on the wire

K3 #227 (a wire change under rule R, section 14) delivers kinds (D22; Q5):

- The `panels` entry's `plugin` gains `kind: { id, hash }` or `null`.
- The announcement and `panel_result` carry only `kind_hash`.
- The definition comes in its own pair: `get_kind { request, space, kind_hash }`, answered by `kind { request, space, kind_hash, kind, definition }`.
- The client caches up to 64 definitions per host session, least recently used out. K3 #227 fixes the error codes.

The reason is the frame. `panel_result` is already up to 1,028,077 bytes; `kind_hash` adds about 80, so it is at most about 1,028,157 bytes against the 1 MiB frame of 1,048,576 bytes, which leaves about 20,419 bytes to spare. A definition is up to 64 KiB of raw JSON and can't ride in it, so it travels in its own frame.

## 8. Detail and diff types; optional `updated_at`

- **Detail record types (D23).** R1 #219 fixes the schemas; these are starting values. `combine/issue_detail@1` and `combine/pull_request_detail@1` are the **detail record types**, with shape `{ issue | pull_request: <the list record>, body_markdown, comments: [{ author, created_at, body_markdown }], comments_total?, links?, ext? }`. `body_markdown` is up to 64 KiB; there are up to 100 comments of 16 KiB each; `comments_total` is set when the source returned fewer comments (#238); `links` are record links. A detail is one record of at most 256 KiB per result.
- **Diff record type.** `combine/diff@1` is one record per file, `{ path, old_path?, status, binary, additions, deletions, patch }`, with `status` one of `Added`, `Modified`, `Deleted`, `Renamed`, `Copied`. Each file record is at most 256 KiB, `patch` at most 192 KiB, and a result holds at most 1,000 records within 960 KiB. A kind pages by its own key (`combine/diff` by `/path`, append); loader-output-shapes' "paging is for tables only" is scoped to `produces` panel types.
- **Sketch retired.** The `IssueDetail` sketch and its `{ kind, label, url }` links are retired. `combine/object@1` (#188) joins the registry in R1 #219.
- **Optional `updated_at` (D24, Q9).** #238 (`docs/m4-j0-acli.md`, acli 1.3.42) gave the verdict: "**`updated_at` must become optional in `combine/issue@1`** (owner decision 6; M4-J1 #239)". `workitem search` refuses `updated` in `--fields`, and only a per-item `view` returns it. So `updated_at` is optional in `combine/issue@1`, which stays `@1` as registry minor 1 (`min_minor` up to 1 is accepted). A table shows a blank cell and sorts such records last, in load order; freshness still comes from `as_of`. `combine/pull_request@1` is unchanged. J1 #239 changes the wire and follows rule R.

## 9. The binder

D25. The binder's source is `app/web/src/renderers/view/binder.ts`, one file with no imports (V1 #217). `tools/build-binder` compiles it with `app/web`'s TypeScript compiler into `crates/combined/src/adapters/loader/vendor/binder.js`. The output is committed like Pele and embedded by the loader adapter (V2 #218), so the daemon never reads `app/web/`. `tools/build-binder --check` runs in `./tools/verify`. The fixtures live in `app/web/test/fixtures/binder/`, read by the web tests and, as data, by a daemon test.

## 10. `ctx.mcp` and MCP servers

- **Client (Q3, D26; owner, 2026-12-05, decision 2).** The client is `rmcp`, pinned exactly (`=x.y.z`, at least 3.6.0), with the version chosen by #224. Servers are user-approved, and a hostile server is out of the threat model, so the caps guard against bugs and runaway output. The rmcp facts: 3.12.1 is current; `with_max_line_length` exists since 3.6.0 (rust-sdk#1049); `TokioChildProcess` has no setter for it; the HTTP defaults are 16 MiB.
  - **stdio.** Combine spawns the child itself and uses `AsyncRwTransport::new(stdout, stdin).with_max_line_length(1_048_576)`, never `TokioChildProcess`.
  - **HTTP.** `max_sse_event_size` and `StreamableHttpResponseLimits.max_json_response_size` are both 1 MiB; error responses keep the 64 KiB default.
  - **Result cap.** A decoded tool result (`content` plus `structuredContent`, as compact JSON) is at most 983,040 bytes and 32 levels, else `source_failed`. serde's recursion limit stays at 128.
  - **Over-long stdio line.** rmcp drops it and logs it, so the call gets no reply and fails `source_timeout` at its deadline (at most 8 s, before the run's own limit). After any `source_timeout` on a stdio server, the daemon kills that server's process group and starts a fresh process for the next call; calls still waiting on the old process fail `source_timeout` too.
  - **Over-cap HTTP reply.** The call fails `source_failed`, and the session is set up again on the next call.
- **Fallback (D27).** #224 first confirms the caps on the pinned version. If either transport's cap can't be set, `ctx.mcp` uses a hand-written client on the bounded parser (1 MiB, 64 levels). Adding `rmcp` is a reviewed architecture-table, `guard.toml` and trellis change in #224. The client lives in `adapters/sources/`.
- **Approved servers (D28, Q8; owner, 2026-12-03, decision 4).** `settings.json` gains `"mcp": { "servers": [...], "approvals": {...} }`.
  - stdio: `{ label, transport: "stdio", program, args?, env?, cwd, timeout_ms?, ttl_ms? }`; HTTP: `{ label, transport: "http", url, bearer_env?, timeout_ms?, ttl_ms? }`; `approvals`: `{ "<label>": { "hash", "tools": [...] } }`.
  - Labels match `[a-z0-9][a-z0-9-]{0,63}`; `program` and `cwd` are absolute; `url` is `https`; `bearer_env` matches `[A-Z_][A-Z0-9_]{0,63}`; `timeout_ms` and `ttl_ms` take the CLI ranges; at most 16 servers and 64 approved tools each.
  - The hash is the SHA-256 of the server's canonical JSON; it covers the variable's name, never its value.
  - **Discovery only proposes.** The agents' configs (`.mcp.json`, `~/.claude.json`, opencode config) yield proposals; M1 #223 decides whether the daemon or `combine approvals` reads them. Accepting a proposal in `combine approvals` copies its definition into `mcp.servers` under a label, with its approval. The daemon launches and calls only stored definitions. A discovered definition that differs from the stored one under the same label changes nothing that runs; it shows as a changed proposal until accepted, which replaces the stored definition and asks for its tools again. A stored definition edited by hand no longer matches its approval hash, so it and its tools are suspended until approved again, like a CLI entry's `changed`.
  - **Writer.** Only `combine approvals`, in the user's terminal, writes approvals. There is no MCP path; the daemon only reads the file.
  - **Bearer.** Read from the daemon's environment at each call (under launchd, the plist's `EnvironmentVariables`). Unset or empty gives `auth_required` with nothing sent, and a 401 gives `auth_required`. The value is never written, logged, traced or shown.
  - Example: `{ "label": "linear", "transport": "http", "url": "https://mcp.linear.app/mcp/readonly", "bearer_env": "LINEAR_API_KEY" }`.
- **OAuth (D29).** A remote HTTP server is reachable only with an environment-variable bearer. The daemon has no OAuth, stores no tokens, opens no browser or redirect listener, and borrows no agent tokens. An OAuth-only server isn't reachable.
- **`ctx.mcp.call(server, tool, args)` (D31).** It resolves to `{ content, structuredContent }`. The plugin must declare `capabilities.mcp` `<server>/<tool>`. A tool error is `source_failed`, with the daemon's summary and never the server's text; an undeclared or unapproved server or tool is `not_approved`; a call can also fail with `bad_args`, `source_timeout`, `rate_limited` or `auth_required`. Calls are traced as `mcp` `<server>/<tool>` and share the 8-permit source pool, with backoff per source key as for CLI. #224 decides the stdio process lifetime beyond the restart rule.
- **The agents' MCP server (D30, D44; owner, 2026-12-05, decision 4).** This is out of scope. The SPEC reason that the server refused `rmcp` is reworded; the server stays hand-written. Whether it moves to `rmcp` is not decided here: it is spike #271.

## 11. Plugin topics and `emit` (E4)

Owner, 2026-12-03, decision 7: E4 #245 covers plugin topics and the `emit` action, and is not deferred past M4. A **plugin topic** is `plugin/<plugin>/<name>`. E4 is a wire change (client `emit_event`) under rule R.

- **Declaration (D32).** `plugin.json` gains `"events": { "<name>": { "description", "schema", "emitters": [...] } }`. A plugin has 1 to 16 topics; `description` is 1 to 512 bytes; `schema` is object-rooted, in the D13 subset and limits; `emitters` is required, with 1 to 3 distinct values from `loader`, `view` and `agent`. There is no `to` field: every plugin topic is a space topic.
- **Who may emit (D33).**
  - **Loaders:** the plugin's loaders, through `ctx.events.emit`, if `loader` is listed. Client-independent runs only (else `client_dependent`), at most 1 a second (burst 5) and 16 per run.
  - **Views:** the views the plugin ships (for a kind's view, the kind's plugin), through `emit`, if `view` is listed. A built-in kind's view emits nothing.
  - **Agents (MCP callers):** through `emit_event`, if `agent` is listed. This keeps space-event-bus decision 8 (owner, 2026-11-28). The payload is checked against the declared schema; `source` is `{ "type": "agent", "terminal" }`, provenance `agent`, cause `null`; the channel's existing rate applies (10 a second, burst 20). No further guard is proposed; whether one is needed is an open item for the owner.
- **Trigger rules (D34).** `emit` is gesture-only: a timer, countdown or visibility trigger naming it is a validation error. The view rate is 10 a second per panel and connection. CustomHtml can't emit until a gesture check passes (M6).
- **There are no group-local events.** This is an A0 deviation from space-event-bus's `to: group` and its legacy local path, for owner review. The reasons: no done criterion needs it; groups share state through selection; and it would add a per-connection event-run path.
- **Source and provenance (D35).**

  | Emitter | `source` | Provenance | Cause |
  |---|---|---|---|
  | View | `{type: panel, panel, connection}` | `gesture` | `null` |
  | Loader | `{type: loader, panel}` | `automatic` | inherited (section 12's rule) |
  | Agent | `{type: agent, terminal}` | `agent` | `null` |

  View emits travel in the client `emit_event { request, space, panel, topic, payload }`, answered `event_emitted { request, space, cursor }`. The message carries no provenance field: the daemon stamps `gesture`.
- **`emit_event` text (D36).** A reserved dotted topic is `forbidden_topic`. Before E4, a `plugin/` topic is `unknown_topic`. From E4, a `plugin/` topic that no installed plugin of the space declares is `unknown_topic`; one whose declaration doesn't list `agent` is `forbidden_topic`; one whose declaration lists `agent` is accepted and schema-checked (`invalid_payload`). Any other topic with `/` that isn't `agent/<name>` is `unknown_topic`.
- **Topic lists and `list_changed` (D37; Q7).** `list_event_topics` adds plugin topics after the built-ins, with `owner` `<plugin>@<major>`, `to` `space` and the declared `emitters`; past 768 KiB, `agent/` topics drop first, then plugin topics from the end. `events/list` is per space, lists built-ins, then plugin topics, then `space.agent_events`, reads through the server loop, has no `ttlMs` or `cacheScope`, and pages with an opaque `nextCursor` past 768 KiB. The extension advertises list changes: `notifications/events/list_changed` goes to a space's modern channels when its declared topics change (an install, update or removal it sees, or a lockfile change), at most one per channel per flush, never queued. #176 is the basis.
- **Plugin topics in `events/poll` and `events/stream` (D48).** From E4, a plugin topic that `events/list` lists for the space is an event type named by its topic, and `events/poll` and `events/stream` accept it by name under the built-ins' input rules: `input` absent, `null` or any object, members ignored, a non-object `-32602`. A plugin topic the space doesn't list is `-32023`, as any unknown name. Its occurrences use the built-in envelope `{ eventId, name, timestamp, data, _meta }`, with `data` the payload's exact text, shaped by the topic's declared schema (its `payloadSchema`), and untrusted. The exact fields stay with E4 #245.

## 12. Record events (#187)

Owner, 2026-12-05, decision 3: #187's record events (`issue.selected`, `issue.refreshed` and the rest) are part of M4's selection work, S1 to S4, and are not deferred. The **record events** are `issue.selected`, `issue.refreshed`, `pull_request.selected` and `pull_request.refreshed`.

| Ticket | Part | Source | Provenance | Cause |
|---|---|---|---|---|
| S1 #220 | Reserves the `issue` and `pull_request` namespaces; defines the payloads below, the cause rule and the self rule | n/a | n/a | n/a |
| S2 #221 | `issue.refreshed`, `pull_request.refreshed` | `{type: daemon}` | `automatic` | the publishing run's |
| S3 #228 | `issue.selected`, `pull_request.selected` | `{type: client, connection}` | `gesture` (reason `gesture`), `automatic` (reason `cleared`); none for `restore` | `null` |
| S4 #232 | Fills `group` with the instance ID | n/a | n/a | n/a |

- **`issue.refreshed` and `pull_request.refreshed` fire** when a run of a panel whose record type is `combine/issue@1` or `combine/pull_request@1` publishes a new result: once per publication, so once per connection for a client-dependent panel. This depends only on the publishing panel's record type, whatever its kind selects: every such record has a `ref`, so `refs` is always `Ref`s. The payload is `{ panel, count, as_of, refs, truncated }`: `count` is the result's records, `refs` the first 20 records' `ref` in result order, and `truncated` is true when `count` is over 20. It never carries records. Worst case: 20 refs of 712 bytes, plus a panel ID of 512 bytes, plus about 110, is about 14.9 KiB, under the 16,384-byte cap. They follow the `panel.rendered` precedent and are stamped `automatic`.
- **`issue.selected` and `pull_request.selected` fire** when a connection's value changes for a `Ref` key of that type, and only when the value changes (D46). A key of a group instance is a `Ref` key of issues when its one `selection.schema` is the registry's `Ref` schema and every kind of the instance that sets it has record `combine/issue@1` and `selection.value` `/ref`; likewise of pull requests with `combine/pull_request@1`. The starter list kinds' `selected_issue` and `selected_pr` are such keys. Any other key emits no record event: a plugin kind on those same records that selects another value (`/title` as a string), a key whose setters mix the two record types, and a kind with its own record schema. The payload is `{ group, key, value }`: `group` is the instance ID (`null` before S4); `value` is the `Ref`, or `null` when cleared. Worst case: 4,096 + 512 + 64 + about 30 is about 4.7 KiB.
- **Cause rule (S2 introduces it; E4 applies it to loader emits).** For a run with a `ctx.event`, `cause` is `{ hops: h + 1, chain: c + [{ seq, topic }] }`, where `h` is that event's hops (0 for a root) and `c` its chain. For any other run, `cause` is `null`. An event whose hops would exceed 4 is not appended; it is logged once (`combined: event loop dropped space=… topic=… chain=…`). Agents' and views' emits are roots.
- **Self rule.** A panel is never triggered by a `*.refreshed` event whose `panel` is itself (from E4, also not by its own loader's emits).
- **Loops.** The refreshed events are `automatic`, so they are dropped within 2 s of a panel's last event run and while one is queued or running. A clear fires only on a non-null to null change, so a list re-run caused by a clear can't clear again. Restores append nothing, and only user gestures set non-null values.

## 13. Plugins and data sources

- **Versions (D39; owner, 2026-12-03, decision 5).** The github and jira plugins go to 2.0.0, each in its own ticket (G1 #235, J1 #239), with README migration notes. `@1` panels show `plugin_wrong_major` until they name `@2`. linear is a new plugin (LN1 #241). github 2.0.0's list entries take a `{limit}` slot (1 to 200) for snapshot paging (G1 #235); 1.x keeps `--limit 50`.
- **Data sources (D40).** Issue backends are plugins: github through `gh`, jira through `acli`, and linear through Linear's official MCP server via `ctx.mcp`. Both Jira and Linear ship (owner, issue body). #222 found that Linear's MCP accepts a bearer API key, so LN1 stays in M4; its first step is a live check with a real read-only key. The approved definition is the example in section 10 (`https://mcp.linear.app/mcp/readonly`, bearer from `LINEAR_API_KEY`, a key with Read only). The daemon has no OAuth, so an OAuth-only server would not be reachable.

## 14. Protocol

SPEC never claimed protocol 13 for #199; protocols 13 to 16 are taken (#194, #195, #199, #262). **Rule R (P_M4), quoted verbatim wherever it appears:** "P_M4 is the next free protocol number after 16 (17 at rev 78). The first M4 ticket that changes the wire takes it, and each later M4 wire change joins it while no host runs it; once a host runs it, the next M4 wire change takes the next free number, and later ones join that bump by the same rule."

The M4 tickets that change the wire (D41):

| Ticket | Wire change |
|---|---|
| K2 #216 | manifest v2 in `execution_manifest`, which the app parses |
| K3 #227 | kinds |
| R1 #219 | new record types in results |
| S3 #228 | selection, per-connection announcements |
| S4 #232 | group instances |
| P2 #230 | paging |
| V5 #231 | visibility |
| J1 #239 | optional `updated_at` |
| E4 #245 | client `emit_event` |

Any other ticket found to change the wire follows the same rule. Each ticket owns its exact fields and error codes within the shapes fixed here.

## 15. The milestone

D42 (owner, 2026-12-03, decision 8, and the view-language split). This is a summary of SPEC's milestone text: it shortens rule R to a reference, and SPEC states rule R (section 14) in full there.

> 4. **M4: Panel groups, kinds and the view language** (`docs/proposals/kinds-and-groups.md`). Built-in `combine/` kinds compiled into the daemon and kinds plugins declare (no host kind library); groups are plugins (no group library); per-connection selection and group instances; paging; the view language's core; the starter issue and PR kinds with the detail and diff record types; `ctx.mcp` through approved MCP servers; the github and jira plugins at 2.0.0 and a new linear plugin, so GitHub, Jira (through `acli`) and Linear (through its MCP server) fill the same issue kinds. Tickets marked (wire) change the wire, by rule R.
> - **Core:** A0 #214; K1 #215, K2 #216 (wire), K3 #227 (wire), K4 #234; V1 #217, V2 #218, V3 #225, V4 #226, V5 #231 (visibility actions, wire), V6 #233; R1 #219 (wire; with `combine/object@1`, #188); S1 #220, S2 #221, S3 #228 (wire), S4 #232 (wire), which also emit #187's record events; P1 #229, P2 #230 (wire); M1 #223, M2 #224; G1 #235, G2 #236, G3 #237; J1 #239 (wire), J2 #240; LN1 #241; D1 #242, D2 #243, D3 #244; D4 #251 (skills and the agent guide).
> - **Later group,** sequenced after the core: E4 #245 (wire; plugin topics and the `emit` action; part of M4, not deferred), and V7 #246 (tooltips), V8 #247 (timers) and V9 #248 (animations), which may slip to M6.
> - **After the done criteria,** and may slip: V10 #249 (view state persistence) and K5 #250 (kinds for agents).
> - M4 closes when the done criteria hold and E4 has landed. Done when:
>   - clicking a PR in the list updates its detail, checks and diff panels;
>   - clicking an issue updates its issue detail panel;
>   - the same issue panels show GitHub, Jira and Linear issues;
>   - a new kind that arrives as plugin files, installed with `combine plugin install` and with no build of the app or the daemon, renders, pages and selects correctly.

M3's "MCP server proposals and approvals" moves to M1 #223. **D43:** the open questions on the second backend, the kind library and the group library are closed. A new block lists what is still open: #224's caps, spike #271, and LN1's live check.

## 16. What this supersedes

This proposal supersedes these statements; the old text is history. Line numbers for `loader-output-shapes.md` are those of the file after this change, which adds one bullet at line 6; those for `space-event-bus.md` are unchanged, because its edit is in line 3.

**`space-event-bus.md`:**
- line 16 (groups are layouts; the group-local default);
- the section 5 table row (line 214), for its `to` and group delivery;
- line 217's reason;
- in lines 226 to 240, the declaration field `to` and draft 2020-12 (the `agent` emitter is kept);
- lines 278 to 297 (`to: group`, the legacy local path, group-state transport);
- lines 307 and 308 (group-local timer emits);
- line 493 (group-local trust);
- line 547 (the wire `provenance` field);
- the E4 phase (lines 686 to 694), in its group-local parts;
- decisions 5, 16 and 19, in part;
- section 13 "With E4" (lines 1088 to 1146);
- lines 111, 244, 306 and 605 (group-local emits, group-local delivery before the scheduler, the group-state message and `to: "group"`).

Decision 8 and line 355 are kept.

**`loader-output-shapes.md`:**
- lines 20 to 23 (groups are layouts only);
- lines 237 to 243 (refined by section 8);
- lines 608 to 611 (the criterion wording, and the record-type naming);
- lines 579 to 584 (applying a group opens a saved layout);
- line 182 (`updated_at` is required, optional in the kinds model);
- lines 365 and 624 (E4 group-local events and their restriction to a connection and group instance; there are none).

Decision 8 and lines 472 to 477 are kept.

**SPEC's rev 14 changelog entry** is left as history.

## 17. Checked against each other

Each pair below was checked, and what decides it is named.

1. **Kind schemas and no backtracking:** patterns match in Rust's `regex` through the host validator, which is linear-time and doesn't compile lookaround or backreferences.
2. **Kind delivery and the frame:** section 7's arithmetic; a definition travels in its own frame.
3. **Manifest v2 and view-only edits:** B's manifest holds A's contract and contract hash, never A's plugin hash or kind hash.
4. **Manifest v2 and size:** the kind block adds at most about 200 KiB, escaped twice, well under 1 MiB.
5. **`rmcp` and arch-guard:** not decidable here; #224 checks with client-only features, then makes a reviewed change or falls back.
6. **`rmcp`'s 16 MiB defaults and 1 MiB:** both transports have setters; stdio avoids `TokioChildProcess`; serde's 128 is above Combine's 32 levels.
7. **`ctx.mcp` result and the 16 MiB heap:** a 960 KiB result is under the 2 MB of CLI JSON whose measured peak was 7 MiB.
8. **`emit` and loops:** gesture-only; view and agent emits are roots; agents' emits are dropped within 2 s of a panel's last event run and limited to 10 a second per channel; loader chains stop at 4 hops, with no self-trigger.
9. **Dynamic `events/list` and the frame:** 64 installs of 16 topics of 16 KiB is about 16 MiB, so `nextCursor` applies past 768 KiB.
10. **Per-connection selection and the cache:** canonical values join the effective input; per-connection generations.
11. **Scalar params and `Ref` selection:** `ctx.state` carries the value (at most 4 KiB), and params stay at most 16,384 bytes of scalars.
12. **8 KiB records and detail and diff caps:** a detail is one 256 KiB record; a diff holds at most 1,000 files within 960 KiB.
13. **`kind_missing` and hide-on-revocation:** uninstalling A neither revokes nor changes B's manifest; a contract change does.
14. **Optional `updated_at`, sort and freshness:** freshness comes from `as_of`; `/ref` paging is unaffected.
15. **The `combine/` namespace and plugin names:** `combine` is already a reserved plugin name.
16. **Environment bearer and launchd:** the variable is set in the plist's `EnvironmentVariables`; unset means `auth_required` and nothing is sent.
17. **E4 not deferred and the later group:** M4 closes only when E4 has landed; V7 to V9 alone may move to M6.
18. **Binder artifact and architecture rules:** the vendored JS lives in the loader adapter, the JS-engine home, as Pele does.
19. **Host validator and layering:** `adapters/loader` calling `core`'s `Schema` is allowed; core never references an adapter.
20. **Host validator, integrity and deadline:** captured before loader code runs; the validated text is the result; linear over at most 960 KiB inside the 10 s run, with the 1 s watchdog covering a stall.
21. **`*.refreshed` and trigger loops:** section 12's drop window, self rule and hop limit.
22. **`*.selected` and loops:** section 12's clear rule.
23. **Record-event payloads and 16 KiB:** section 12's arithmetic.
24. **One schema per key and cross-plugin instances:** checked at install and at join, and refused on arrival if setters drift apart.
25. **Rule R and landing order:** one rule fixes every wire ticket's bump whatever order the tickets land in.
26. **Over-long stdio line and the call deadline:** the call ends at `timeout_ms`; the restart clears the stuck channel; backoff limits retries.
27. **Clearing and scalar selection schemas:** `null` is a clear outside the value schema (D45), so a string-rooted key such as `jira/sprint`'s clears.
28. **`*.selected` and non-`Ref` selections:** only a `Ref` key emits a record event (D46), so its `value` is always a `Ref` or `null`.
29. **Kind descriptors and the row and series types:** a kind can't name them in M4 (D47), so every valid kind yields a valid descriptor with `columns` and `x_axis` `null`.
30. **Dynamic `events/list` and poll and stream:** a listed plugin topic is accepted by name with the built-ins' input rules and envelope (D48).
31. **S4's `group` level and provenance:** `group` joins the closed `from` of resolved params on the wire and in MCP (D17).

## 18. Decided

Sources: "owner, DATE, decision N" is an owner decision recorded in #214; "owner, 2026-11-28, space-event-bus decision 8, kept" is an earlier decision this proposal keeps; "A0, starting value" is a choice made here for owner review; "A0, PR review" is a choice settled in the review of this proposal's pull request (#276), also for owner review.

1. **D1**, where kinds live: owner, 2026-12-03, decision 1.
2. **D2**, names and references: owner, 2026-12-03, decisions 1 and 3; the name patterns are A0, starting value.
3. **D3**, the kind file: A0, starting value.
4. **D4**, hashes: owner, 2026-12-03, decision 1 (the kind hash and contract hash); the encoding is A0, starting value.
5. **D5**, no Rust names a kind's fields: owner, 2026-12-03, decision 1 (built-in kinds are compiled in); "no Rust names a kind's fields" is the resolution of conflict AC2-K4.
6. **D6**, plugin caps and install: A0, starting value.
7. **D7**, which kinds a panel may fill: owner, 2026-12-03, decision 3; that only plugin panel types fill kinds is A0, starting value.
8. **D8**, approval of edits: owner, 2026-12-03, decision 1. A0 deviation, labelled: `record` joins the contract.
9. **D9**, manifest v2: owner, 2026-12-03, decision 1; the exact text is A0, starting value.
10. **D10**, across plugins: owner, 2026-12-03, decision 1.
11. **D11**, `kind_missing`: owner, 2026-12-03, decision 1.
12. **D12**, the view check: A0, starting value.
13. **D13**, schema subset and limits: owner, 2026-12-05, decision 1; the limits are A0, starting values.
14. **D14**, where the check runs: owner, 2026-12-05, decision 1. A0 deviation, labelled: the host validator is the literal reading of that decision.
15. **D15**, Combine's own checks: A0, starting value.
16. **D16**, groups are plugins: owner, 2026-12-03, decision 2.
17. **D17**, group instances: A0, starting value (instance `params` included, for owner review); `group` in the `from` of resolved params: A0, PR review.
18. **D18**, clients: A0, starting value.
19. **D19**, the selection message: A0, starting value (the `reason` field, for owner review); `null` as the clear is settled by D45.
20. **D20**, one schema per key: A0, starting value.
21. **D21**, per-client runs: A0, starting value.
22. **D22**, kind delivery: A0, starting value.
23. **D23**, detail and diff types: A0, starting value.
24. **D24**, optional `updated_at`: owner, 2026-12-03, decision 6, with #238's verdict.
25. **D25**, the binder: A0, starting value.
26. **D26**, the MCP client: owner, 2026-12-05, decision 2.
27. **D27**, fallback and ownership: owner, 2026-12-05, decision 2.
28. **D28**, approved servers: owner, 2026-12-03, decision 4; the format and the discovery rule are A0, starting values.
29. **D29**, OAuth: owner, 2026-12-03, decision 4.
30. **D30**, the SPEC reason reworded: owner, 2026-12-05, decision 4 (the server is out of scope; spike #271).
31. **D31**, `ctx.mcp.call`: owner, 2026-12-05, decision 2; the error codes are A0, starting values.
32. **D32**, declarations: owner, 2026-12-03, decision 7; the fields are A0, starting values.
33. **D33**, who may emit: owner, 2026-12-03, decision 7; agents per owner, 2026-11-28, space-event-bus decision 8, kept.
34. **D34**, trigger rules: owner, 2026-12-03, decision 7 (E4 covers `emit`). A0 deviation, labelled: no group-local events.
35. **D35**, source and provenance: A0, starting value.
36. **D36**, `emit_event` text: owner, 2026-11-28, space-event-bus decision 8, kept; the codes are A0, starting values.
37. **D37**, topic lists and `list_changed`: A0, starting value: `list_changed` is based on #176 (merged), and the paging is A0 as well; the topics themselves come from owner, 2026-12-03, decision 7.
38. **D38**, record events: owner, 2026-12-05, decision 3; the payloads and provenance are A0, starting values; which keys emit `*.selected` is settled by D46.
39. **D39**, github and jira at 2.0.0: owner, 2026-12-03, decision 5, and the earlier decision that each plugin migrates in its own ticket.
40. **D40**, data sources: owner, earlier decision (both Jira and Linear ship).
41. **D41**, protocol (rule R): A0, starting value, replacing the plan's claim of protocol 13.
42. **D42**, the milestone: owner, 2026-12-03, decision 8, and the earlier view-language split.
43. **D43**, open questions closed: owner, earlier decisions (both backends ship; kinds are hybrid) and 2026-12-03, decisions 1 and 2.
44. **D44**, the MCP server is out of scope: owner, 2026-12-05, decision 4; spike #271 decides whether it moves to `rmcp`.
45. **D45**, `null` is a clear outside the value schema: A0, PR review.
46. **D46**, only `Ref` keys emit `*.selected`: A0, PR review.
47. **D47**, no kind names `combine/row@1` or `combine/series@1` in M4: A0, PR review; kind-level `columns` and `x_axis` are an open follow-up.
48. **D48**, listed plugin topics in `events/poll` and `events/stream`: A0, PR review; the fields are E4 #245's.

## 19. SPEC changes

The SPEC revision carries these changes, grouped by area:

- the Panel kinds section (kind sources, names, references, kind-defined schemas, selection, delivery, starter kinds);
- Issue records (the detail type, optional `updated_at`) and the new diff and detail types;
- the view language (`emit` as a gesture-only action);
- Panel groups (groups are plugins);
- `ctx.mcp` and the MCP client, approved servers, OAuth and the server's reworded reason;
- the plugin topics, `emit_event`, topic lists, `list_changed` and the record events;
- the event provenance and cause text;
- the manifest version and the plugin and tool surface that name kinds and groups;
- the milestone text, the open questions and the constants outside SPEC.md that carry the revision number.

## 20. Out of scope

- Any code, test logic or protocol change.
- A host kind library; the group library, `lib.js` and `ctx.lib`.
- Daemon OAuth, the `mcp-remote` bridge, the `curl` and community-CLI fallbacks, and a hostile-server threat model.
- The MCP server's move to `rmcp` (spike #271).
- The arch-guard and trellis change for `rmcp` (#224).
- Code strings for E4.
- V10 and K5 (may slip past the done criteria); V7 to V9 (may slip to M6).
- #265, #267 and #268.
- The exact fields and error codes of the wire tickets in section 14: each owns them, within the shapes fixed here.
