# M4-J0 spike: what acli can supply

Issue #238, 2026-12-03. acli 1.3.42 (`acli version 1.3.42-stable`, `/opt/homebrew/bin/acli`) on the work MacBook, signed in with an API token to the owner's Jira Cloud site (`<site>.atlassian.net`). Read-only: only `search`, `view`, `list`, `--count` and `--help` ran; nothing was created, edited, transitioned, commented, assigned or deleted, and no `auth` command that changes state ran. Site, keys, names and text are redacted: `PROJ` is a project, `PROJ-123` a work item.

## Answers

| Question | Answer |
| --- | --- |
| `updated_at` from the list call | **No.** `workitem search` refuses `updated` (and `created`, `*all`, `*navigable`) in `--fields`. `sprint list-workitems` accepts it but drops it silently |
| `updated_at` at all | Only per work item: `acli jira workitem view PROJ-123 --fields updated --json` gives `fields.updated`. One key per call; the issue rules out a `view` per row |
| Description format | ADF JSON (`{"type":"doc","version":1,"content":[...]}`) in `--json` output, from both `search` and `view` |
| Comment format | `workitem comment list --json`: plain text, flattened, with no timestamps. `workitem view --fields comment --json`: ADF bodies with `created` and `updated` |
| Comment command | `acli jira workitem comment list --key PROJ-123 --json` |
| Search paging | Default 30 work items; no maximum: acli pages internally and prints one JSON array. `--paginate` fetches everything |
| Comment paging | Default and page maximum 50; past one page acli prints one JSON object per page, back to back |
| Failure modes | Exit 1 for every failure, stdout empty, one line `✗ Error: <message>` on stderr; see "Failure modes" |
| **Verdict** | **`updated_at` must become optional in `combine/issue@1`** (owner decision 6; M4-J1 #239) |

## 1. `updated_at`

### `workitem search`

`--fields` is checked against a fixed list before any request is sent. Each call below is `acli jira workitem search --jql 'project = PROJ ORDER BY updated DESC' --fields <f> --limit 1 --json`:

| `--fields` | Exit | stderr |
| --- | --- | --- |
| `key,updated`, `updated`, `key,summary,updated`, `key, updated` | 1 | `✗ Error: field 'updated' is not allowed` |
| `Updated`, `UPDATED`, `-updated`, `updatedDate`, `lastUpdated` | 1 | `✗ Error: field '<f>' is not allowed` |
| `key,created` | 1 | `✗ Error: field 'created' is not allowed` |
| `*all`, `*navigable` | 1 | `✗ Error: field '*all' is not allowed` (likewise `*navigable`) |
| `key,statuscategorychangedate`, `key,resolutiondate`, `key,lastViewed`, `key,duedate` | 1 | `field '<f>' is not allowed` |

Fields search accepts, probed one at a time: `key`, `summary`, `issuetype`, `status`, `priority`, `assignee`, `reporter`, `creator`, `labels`, `description`. Everything else tried is refused, including `comment`, `components`, `fixVersions`, `parent`, `project`, `resolution`, `sprint`, `subtasks`, `issuelinks`, `statusCategory`, `id`, `changelog` and custom fields. No date field is on the list.

The JSON item carries the REST envelope's other keys (`changelog`, `renderedFields`, `versionedRepresentations`, `names`, `schema`, `properties`, `transitions`, `operations`, `editmeta`, `fieldsToInclude`), all `null`; `expand` is a string, and `id`, `key` and `self` are set. None of them holds a time.

Quirk: `--fields key` alone answers `[null]` per item (exit 0). Add a second field.

JQL can still *sort* by `updated` (`ORDER BY updated DESC` works), so the list's order is right; only the value is missing.

### `workitem view`

`view` takes any field, `*all` included:

| Command | Exit | `fields` |
| --- | --- | --- |
| `acli jira workitem view PROJ-123 --json` | 0 | `summary`, `issuetype`, `status`, `assignee`, `description` (the default set) |
| `... view PROJ-123 --fields updated --json` | 0 | `updated` |
| `... view PROJ-123 --fields key,updated,created --json` | 0 | `created`, `updated` |
| `... view PROJ-123 --fields '*all' --json` | 0 | 48 fields: `updated`, `created`, `statuscategorychangedate`, `resolutiondate`, `lastViewed`, `comment`, ... |
| `... view PROJ-123 --fields '*navigable' --json` | 0 | 44 fields: as `*all` without `comment`, `attachment`, `worklog`, `timetracking` |

The output is one object (not a list), with `fields.updated` a string such as `"2022-12-06T08:14:56.083-0800"`. That is not RFC 3339: the offset has no colon, so a loader would have to rewrite it as `-08:00`.

`view` takes one key. `view PROJ-1,PROJ-2` answers `Issue does not exist or you do not have permission to see it.`, and `view PROJ-1 PROJ-2` answers `argument [key] is required`. So `updated_at` for a list of 50 would cost 50 more `view` calls, which #238 rules out.

### `sprint list-workitems`

`acli jira sprint list-workitems --board <id> --sprint <id> --fields key,updated --limit 2 --json` exits 0 with `{issues, maxResults, startAt, total}`, but each issue's `fields` is `{}`: `updated` and `created` are dropped without an error. `--fields '*all'` gives only `issuetype`, `priority`, `status` and `summary`. It is also scoped to a sprint, not a project.

## 2. Description and comment format

**Description:** ADF in every `--json` output. `fields.description` is `{"type":"doc","version":1,"content":[...]}`, or `null` when empty. Node types seen: `paragraph`, `heading`, `bulletList`, `listItem`, `text`, with marks `em` and `link`. `search --fields key,description` returns the same ADF. The text output of `view` (no `--json`) renders it as plain text.

**Comments, two ways:**

| | `acli jira workitem comment list --key PROJ-123 --json` | `acli jira workitem view PROJ-123 --fields comment --json` |
| --- | --- | --- |
| Envelope | `{comments, startAt, maxResults, total, isLast}` | `fields.comment`: `{comments, startAt, maxResults, total, self}` |
| A comment | `{id, author, body, visibility}`, all strings | `{id, self, author, updateAuthor, body, created, updated, jsdPublic}` |
| `author` | the display name, a string | an object: `accountId`, `displayName`, `emailAddress`, `active`, `accountType`, `avatarUrls`, `timeZone`, `self` |
| `body` | plain text, ADF flattened to one line (no newlines) | ADF, `{"type":"doc","version":1,"content":[...]}` |
| Times | none | `created`, `updated`, as `"2026-12-02T13:57:00.058-0800"` |
| `visibility` | `"public"` for an unrestricted comment | not present |

Example `comment list --json`, trimmed:

```json
{ "comments": [ { "id": "10001", "author": "<name>", "body": "<text>", "visibility": "public" } ],
  "isLast": false, "maxResults": 50, "startAt": 0, "total": 2 }
```

`comment list --order` accepts `+created` (the default) and `-created`; `+updated`, `-updated` and anything else exit 1 with `✗ Error: command execution failed`, although `--help` lists `updated`.

For the issue detail (`IssueDetail` needs `body_markdown` and each comment's `created_at`), `comment list` is not enough: it has no times. One call gives everything: `acli jira workitem view PROJ-123 --fields summary,status,assignee,priority,labels,description,comment,updated --json`, with the loader converting ADF to Markdown. That is one `view` per selected item, not per row, and it also gives the selected row's `updated`.

## 3. Pagination

| Command | Default | Flags | What happens |
| --- | --- | --- | --- |
| `workitem search` | 30 (no `--limit`, or `--limit 0`) | `--limit N`, `--paginate` | Any `--limit` is honoured: `--limit 5000` on a 1,302-item query returned all 1,302 in one JSON array. `--paginate` returns everything (1,302); `--paginate --limit 10` returns 10, so `--limit` still caps it. The output is always one JSON array |
| `workitem comment list` | 50 | `--limit N`, `--paginate` | `--limit` 1 to 50 is one page and one JSON object. `--limit` over 50, or `--paginate`, prints one JSON object per page of 50, concatenated, so stdout is not one JSON value (with 2 comments: the page, then an empty page with `startAt` 50 and `isLast` true). `--limit 0` or `-1` means 50. `isLast` is `false` on a single page that holds every comment |
| `view --fields comment` | the work item's comments | none | `maxResults` equalled `total` (2) in the sample |
| `project list` | 30 | `--limit N`, `--paginate` (ignores `--limit`) | |
| `sprint list-workitems` | 50 per page | `--limit`, `--paginate` | One `{issues, maxResults, startAt, total}` |

**Fetching everything:** `workitem search --jql ... --paginate --json` (or a large `--limit`) gives one array. `--count` gives the total first (`✓ Number of work items in the search: 1302`, text only). For comments, use `view --fields comment --json` (one object), or read `comment list --paginate --json` as a stream of JSON objects. A loader's `output: "json"` entry can't parse the latter.

**Time.** Fetching everything is slow: on 2026-12-03 `--limit 5000` took 274 s and `--paginate` 449 s for 1,302 items. Search times varied widely during the spike: one item or 50 took 15 to 25 s in the later runs (`acli --version` and `auth status` took under 1 s, so the time is in the Jira requests), while the jira plugin's README measured 2 to 3 s for 50. At 15 s, the jira-issues entry's 8 s `timeout_ms` (the most an entry may set) would time out. This was not investigated further; it is worth re-measuring before M4-J1.

## 4. Failure modes

Every failure exits 1. stdout is empty (one exception: `comment list`) and stderr is one line, `✗ Error: <message>`, with no ANSI colour codes when stderr isn't a terminal. A query with no matches is not a failure: exit 0, stdout `[]`.

| Case | How it was simulated | Exit | stderr |
| --- | --- | --- | --- |
| Not signed in | `env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 HOME=<empty dir> acli jira workitem search ... --json` (the daemon's environment with a home that holds no credentials; nobody was logged out) | 1 | `✗ Error: unauthorized: use 'acli [product] auth login' to authenticate` |
| Not signed in, `auth status` | same, `acli jira auth status` | 1 | `✗ Error: unauthorized: use 'acli jira auth login' to authenticate` |
| Control | same `env -i`, real `HOME` | 0 | (none) |
| Bad JQL syntax | `--jql 'project = = PROJ'` | 1 | `✗ Error: failed to parse JQL query: error in jql query: expecting either a value, list or function but got '='. ... (line 1, character 11)` |
| Unknown JQL field | `--jql 'nosuchfield = 1'` | 1 | `✗ Error: failed to parse JQL query: field 'nosuchfield' does not exist or you do not have permission to view it.` |
| Project doesn't exist (or isn't visible) | `--jql 'project = "ZZQX" AND statusCategory != Done ORDER BY updated DESC'` | 1 | `✗ Error: failed to parse JQL query: the value 'zzqx' does not exist for the field 'project'.` |
| Project exists, no matches | `--jql 'project = PROJ'` on an empty project | 0 | (none); stdout `[]` |
| Refused field | `--fields key,updated` | 1 | `✗ Error: field 'updated' is not allowed` |
| Key doesn't exist | `workitem view ZZQX-1 --json`, `view PROJ-999999`, `view not-a-key` | 1 | `✗ Error: Issue does not exist or you do not have permission to see it.` |
| Key doesn't exist, comments | `workitem comment list --key ZZQX-1 --json` | 1 | `✗ Error: command execution failed`; stdout `✗ Issue does not exist or you do not have permission to see it.` |
| Unknown flag | `workitem search --bogus` | 1 | `✗ Error: unknown flag: --bogus` |
| Network failure | `HTTPS_PROXY=http://127.0.0.1:9` (a closed port), and `HTTPS_PROXY=http://nonexistent.invalid:3128` (no DNS) | 1 | search: `✗ Error: failed to parse JQL`; view: `✗ Error: failed to fetch work item details`; auth status: `✗ Error: failed to retrieve authenticated status` |

Notes:
- The exit code never tells failures apart, so the plugin's current single `source_failed` is right unless the daemon passes stderr through. The stderr text does tell them apart: `unauthorized:` is a missing sign-in, `failed to parse JQL query:` is a bad query or unknown project, and a network failure is the bare `failed to parse JQL` (no `query:`) or `failed to fetch ...`.
- A network failure's message is misleading: search says `failed to parse JQL` when it never reached Jira.
- An unknown project and one the user can't see give the same message.

## Verdict

**`updated_at` must become optional in `combine/issue@1`** (owner decision 6). acli 1.3.42 can't put it in a list: `workitem search` refuses `updated` and every wildcard, and `sprint list-workitems` drops it. The only source is `acli jira workitem view PROJ-123 --fields updated --json`, one call per work item, which #238 rules out. M4-J1 #239 makes the change; the jira list keeps `ORDER BY updated DESC` and leaves `updated_at` out. The issue detail can still show the selected item's `updated`, from the one `view` call it makes for the description and comments.
