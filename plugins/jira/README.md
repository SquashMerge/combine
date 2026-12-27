# The jira plugin

On the host that will run the panels, install `acli` and `gh`, sign in with `acli jira auth login` and `gh auth login`, then run `combine plugin setup jira` from your terminal. Review the bundled release and its source definitions for both programs. Set `jira.site` and `jira.project` in the space, then place the panels and review their first-use approvals separately.

A first-party Combine plugin with two panels: the open work items of a Jira project, and the detail of the Jira issue behind the selected issue or pull request. It runs `acli`, the Atlassian CLI, on the space's host (and `gh`, for a pull request's text) and refreshes every 60 seconds.

| Panel type | Reference | Shows | Columns |
| --- | --- | --- | --- |
| `issue-list` | `jira@2/issue-list` | Open work items of one project, most recently updated first | ID, Title, State, Assignees, Labels, Updated |
| `issue-detail` | `jira@2/issue-detail` | The Jira issue behind the selected issue or pull request | Issue fields, description, comments with coverage |

The Open issues panel fills the shared issue-list kind (`combine@1/issue-list`), the kind the GitHub plugin's Issues panel fills, so it is drawn the same way. Clicking a row selects the work item (`selected_issue`); the URL stays in the record and the row doesn't open it. The panel asks `acli` only for the fields it needs.

- **Hidden:** work items whose status is in the Done category (`statusCategory != Done`), whatever the status is called.
- **Order:** most recently updated first (`ORDER BY updated DESC`). The Updated column is blank: `acli` refuses `updated` (and `created`) in `--fields` ("field 'updated' is not allowed"), in 1.3.17 and 1.3.42 alike, so it can't report the time. Records carry no `updated_at`, and the table keeps the order acli gave.
- **State** comes from the status category, not the status name: To Do (`new`) is Open, In Progress (`indeterminate`) is InProgress, Done (`done`) is Closed. The status name stays as the native state. Any other category, such as a legacy "No Category" status, fails the whole list; see "When acli fails".
- **Priority** maps by name, ignoring case: Highest and Blocker are Urgent; High and Critical are High; Medium and Major are Medium; Low, Minor, Lowest and Trivial are Low; any other name is None. The Jira name stays as the native priority. A work item with no priority is None.
- **Issue type** is kept in the record's `ext.jira.issue_type`; it isn't a column.
- **Assignees** is the assignee's display name as one chip, none when nobody is assigned. **Labels** are chips, at most 16 of up to 64 bytes each.

## Issue detail

The Issue detail panel fills the shared issue-detail kind (`combine@1/issue-detail`) from `acli jira workitem view`. It follows both selections, `selected_issue` and `selected_pr`, whichever was selected last. After a reconnect, when neither was selected since, a selected issue wins over a selected pull request. Clearing the key it follows leaves the panel empty; it never falls back to the other key.

- **A selected issue** of the panel's `site`, of any project, shows. An issue of another site, or a GitHub, Linear or other backend's issue, shows empty, and nothing runs.
- **A selected pull request** shows the Jira issue its text names. Only github.com pull requests count: the loader reads the pull request with `gh pr view` (title, branch name and body), and one on another host shows empty with no call. Keys follow the pattern `[A-Z][A-Z0-9_]+-[0-9]+`, upper case only, and are searched in the title, then the branch, then the body, left to right. The first key found shows. With the `project` parameter set, only keys of that project count, and a pull request with none shows empty. A key that isn't a Jira key of the shape Jira allows (a project key of 2 to 10 characters, an item number from 1 without leading zeros) shows empty with no call.
- **`project`** is optional, and used only for pull requests. Setting it skips lookups of tokens such as `UTF-8`, `SHA-256` or `CVE-2024-1234`. Without it, those are looked up and show empty. When the space sets `jira.project`, the filter always applies to this panel; there is no per-panel way to switch it off.
- **A key the site doesn't hold** shows empty and isn't an error. acli exits with status 1 for such a key and for every real failure, and the daemon never reads its error text, so the loader runs the sign-in check (`acli jira auth status`) before each lookup, and reads an exit 1 right after a successful check as "the site doesn't hold the key". A key you aren't allowed to see counts the same way. The lookup's entry declares that exit as a not-found exit (`not_found`, see [the source reference](#1-add-the-allowlist-entries)), so it doesn't back off: the panel stays empty on every refresh and every quick re-selection. A failed sign-in check is an error and the lookup doesn't run; a failed lookup of another kind (a timeout, an exit other than 1, unusable output) is an error too.
- **Limits of that reading.** Any exit 1 of the lookup after a successful check reads as "not held", so these also show empty, with no error: acli refusing a field or flag of the lookup after an upgrade (see "Check the commands by hand"), a Jira-side error that fails one lookup, acli signed in to another Jira site than `site` (compare `acli jira auth status` with `jira.site`), and a network drop or lost sign-in between the check and the lookup. The next refresh or selection tries again. If another panel of the space makes the check fail between this panel's check and its lookup, the lookup's failure is counted and a re-selection within its backoff shows `rate_limited`.
- **Calls.** One run makes at most three calls in turn, within the run's 10 s: the pull request read, the sign-in check and the lookup. A call the run's budget cuts short is a `source_timeout` error, never empty.
- **Record.** The issue (title, state from the status category as in the list, status name, URL, assignees, labels, priority), the description as Markdown, and the comments with their authors and times. The record has no `ext`. The Updated time is `fields.updated`, with a colon put in an offset such as `+0530`.
- **Markdown.** The description and each comment are converted from Atlassian Document Format by a bounded converter: text is escaped, only `http` and `https` links are written, nothing is HTML, and unsupported marks and nodes keep their text. It reads at most 10,000 nodes to a depth of 32, and cuts the description at 64 KiB and each comment at 16 KiB (counted as JSON text), ending with `… (truncated)`. A cut inside a code fence or an emphasis leaves it open.
- **Comments.** acli embeds one page of a work item's comments. The panel shows up to 100 of them, in the order acli gave, and fewer when the record's size cap needs it. **Comment coverage** says `All comments shown` when the panel shows every comment Jira holds, and otherwise the total Jira reports. Where Jira reports no total, it is blank if the whole page is shown and `More comments not counted` if not. Comments beyond acli's page can't be shown.

## Space settings

The Open issues panel reads six parameters. These three are bound to space settings; the other three set the page size (see "Page size"):

| Parameter | Setting | Required | Value |
| --- | --- | --- | --- |
| `project` | `jira.project` | yes | The project key, such as `PROJ`: an upper-case letter, then 1 to 9 upper-case letters, digits or `_`. |
| `site` | `jira.site` | yes | The Jira site's host name, such as `your-company.atlassian.net`. It makes each row's link, `https://<site>/browse/<key>`, and is part of each record's `ref`, the identity `selected_issue` carries. `acli`'s output doesn't name the site (its `self` URLs point at an internal host), so the panel needs it. |
| `assignee` | `jira.assignee` | no | Whose work items to show (below). |

The assignee filter runs in Jira's query, so each snapshot is the first N matching work items (see "Page size"):

| `assignee` | Shows | JQL clause |
| --- | --- | --- |
| empty (the default) | everyone's work items | none |
| `@me` | work items assigned to the account `acli` is signed in as | `assignee = currentUser()` |
| `none` | unassigned work items | `assignee is EMPTY` |
| an email address, such as `jane@example.com` | that user's work items | `assignee = "jane@example.com"` |
| an account id, such as `5b10a2844c20165700ede21f` or `557058:f58131cb-b67d-43c7-b30d-6b58d40bd077` | that user's work items | `assignee = "<account id>"` |

The loader builds the query from these values:

```
project = "PROJ" AND assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC
```

with the assignee clause and its `AND` left out when `assignee` is empty. The limit is a separate argument, so the query stays the same at every page size. A value the manifest refuses is refused before anything runs: the daemon refuses the panel's parameters (`invalid_params`), and the loader checks each one again (a string matching its pattern within its `maxLength`: 10 bytes for `project`, 253 for `site`, 254 for `assignee`; an explicit `null` is refused, not taken for an absent value), so a `run_loader` run reports one error with no records too. No accepted value holds a quote, a backslash, a space or a newline, so nothing can end the quoted value or add a clause.

Set them for the whole space in its `.workspace/settings.json`, which holds the space's settings, not the host's allowlist:

```
{ "version": 1, "settings": { "jira.project": "PROJ", "jira.site": "your-company.atlassian.net", "jira.assignee": "@me" } }
```

If the file already exists, add the keys to its `settings` and keep the rest. The daemon picks up the change, and each panel of the space that now reads a new value has a new execution manifest, so it is untrusted until you approve it (Review and approve in its header, or `combine trust approve <manifest hash>`). Approving a manifest also approves the setting values it reads.

For one panel, a panel's own value wins over the space setting: ask the space's agent to make the panel with the `create_panel` tool, `plugin` `jira@2/issue-list` and `params` such as `{ "project": "OPS", "site": "your-company.atlassian.net", "assignee": "none" }`. That call approves the panel's first manifest (recorded as the agent's) when every setting value it reads is already approved; no tool can approve the allowlist entry it calls.

The Issue detail panel reads only `site` (required) and `project` (optional: the key filter for pull requests), bound to the same `jira.site` and `jira.project` settings. It reads no assignee or page-size setting. Approving its manifest approves the values it reads, as for the list.

## Page size

The panel fetches **20** work items at first unless you set a different page size. In order of precedence:

1. The panel's `page_size` parameter (for example, `create_panel` with `params` `{ "page_size": 30 }`).
2. The space's `jira.page_size` setting.
3. The space's `paging.page_size` setting, the shared convention other paged plugins use.
4. The default of 20.

Each size must be an integer from 1 through 200, but `acli` is asked for at most 50 work items, so a larger size acts as 50. Loading more grows the snapshot by the page size up to 50 and replaces it with the first N work items rather than appending. By default the limits are 20, 40, 50. A short or empty answer ends paging; a full 50 is marked truncated. Refresh starts again at the first limit.

All three bindings are read and checked even when a higher-priority size wins: a setting that is read still needs approval, and an invalid value still stops the run with `invalid_params`.

## Manual install and source reference

`acli` must be installed and signed in to the Jira site on each host whose spaces show these panels. Check with `acli jira auth status`; sign in with `acli jira auth login`. The daemon runs `acli` with only `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, `LANG` and `HOME`, so `acli` uses the credentials it stored under your home folder, not variables from your shell. `gh` must be installed and signed in to GitHub.com on a host whose Issue detail panel follows pull requests (`gh auth login`). It needs a Combine daemon and CLI with not-found exits (SPEC.md, "Refresh and cache"). Install the plugin only on such a host: elsewhere its panels fail with `source_failed` or `not_approved`.

### 1. Add the allowlist entries

Add these entries to the `cli` list of the host's `settings.json` (in the folder of the daemon's `daemon.json`, usually `~/.config/combine/settings.json`). `program` must be the absolute path of `acli` on that host. Run `which acli` to find it: it is `/opt/homebrew/bin/acli` on Apple silicon with Homebrew, which the entries below use, and `/usr/local/bin/acli` on an Intel Mac. The `gh` entry's `program` is `/opt/homebrew/bin/gh` on Apple silicon and `/usr/local/bin/gh` on an Intel Mac.

```json
{
  "version": 1,
  "cli": [
    {
      "label": "jira-issues",
      "program": "/opt/homebrew/bin/acli",
      "args": ["jira", "workitem", "search", "--jql", "{jql}",
               "--fields", "key,issuetype,summary,status,priority,assignee,labels",
               "--limit", "{limit}", "--json"],
      "slots": {
        "jql": { "type": "string", "pattern": "project = \"[A-Z][A-Z0-9_]{1,9}\" AND (assignee = currentUser\\(\\) AND |assignee is EMPTY AND |assignee = \"([A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(\\.[A-Za-z0-9-]{1,63}){1,8}|[0-9a-f]{24}|[0-9]{1,10}:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\" AND )?statusCategory != Done ORDER BY updated DESC" },
        "limit": { "type": "integer", "min": 1, "max": 50 }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "jira-issue-detail",
      "program": "/opt/homebrew/bin/acli",
      "args": ["jira", "workitem", "view", "{key}",
               "--fields", "summary,status,assignee,priority,labels,description,comment,updated",
               "--json"],
      "slots": {
        "key": { "type": "string", "pattern": "[A-Z][A-Z0-9_]{1,9}-[1-9][0-9]{0,15}" }
      },
      "output": "json",
      "timeout_ms": 8000,
      "ttl_ms": 0,
      "not_found": { "status": 1, "check": "jira-auth-status" }
    },
    {
      "label": "jira-auth-status",
      "program": "/opt/homebrew/bin/acli",
      "args": ["jira", "auth", "status"],
      "output": "text",
      "timeout_ms": 8000,
      "ttl_ms": 0
    },
    {
      "label": "jira-pr-view",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "view", "{number}", "--json", "number,title,headRefName,body", "--repo", "{repo}"],
      "slots": {
        "number": { "type": "integer", "min": 1, "max": 2147483647 },
        "repo": { "type": "string", "pattern": "github\\.com/[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000,
      "ttl_ms": 0
    }
  ]
}
```

If the file already has a `cli` list, add the entries to it and keep the rest of the file. The four labels must be exactly `jira-issues`, `jira-issue-detail`, `jira-auth-status` and `jira-pr-view`: the plugin's `capabilities` name them, and the loader can call no other.

An argument-template word is a literal or exactly one `{slot}`, so the whole query is the slot `jql` and the work item count the slot `limit`. Its pattern, which the daemon matches against the whole value, admits only queries of the shape the loader builds: one project key, one of the four assignee forms with the same alphabets as the `assignee` parameter, and the fixed rest. A query with another clause, another order, a quote inside a value or a newline is refused (`bad_args`) before `acli` runs. The pattern holds the query's structure, not every bound: a regular expression can't cap an email address at 254 bytes cleanly, so that limit is the manifest's and the loader's. The `limit` slot takes only an integer from 1 to 50; anything else is refused (`bad_args`) before `acli` runs.

The same holds for the detail entries. `jira-issue-detail`'s `key` slot takes one work item key: an upper-case letter, 1 to 9 upper-case letters, digits or `_`, a hyphen, and an item number from 1 to 16 digits with no leading zero. It can't start with `-`, so acli can't read it as a flag, and it can't hold a space or a comma, so it is never two keys. `jira-pr-view`'s `number` slot takes an integer from 1 to 2147483647, and its `repo` slot only `github.com/<owner>/<name>` with GitHub's own owner and repository name characters; the `github.com/` prefix makes `gh` use github.com whatever `GH_REPO` or its default host says. `jira-auth-status` takes no slots. The loader checks every slot's value itself first, so `bad_args` means the host's entry differs from this one. All three new entries have `ttl_ms` 0: nothing is cached, and each refresh asks again.

`jira-issue-detail` also declares `not_found`: `{ "status": 1, "check": "jira-auth-status" }`. acli exits with status 1 both for a work item the site doesn't hold and for every real failure, so the entry names `jira-auth-status` as its check. While that check is approved and has no failure on record, a lookup that exits with status 1 isn't counted toward the entry's backoff, and clears it. A failing check backs off as usual, and the panel shows its error. `not_found` adds no word to the command and is part of the entry's definition, so `combine approvals` shows it (`not found: exit status 1 doesn't back off while jira-auth-status has no failure on record`) and the entry needs your approval with it. Keep, merge or remove `jira-issue-detail` and `jira-auth-status` together as a pair: removing `jira-auth-status` while keeping `not_found` makes the daemon refuse the whole `settings.json` (it keeps its last good one), and `combine approvals` refuses the file.

### 2. Approve the entries

In your own terminal on that host, approve each entry. Each command shows the entry's definition and asks `Approve? [y/N]`; the one for `jira-issue-detail` shows its `not found:` line:

```sh
combine approvals approve jira-issues
combine approvals approve jira-issue-detail
combine approvals approve jira-auth-status
combine approvals approve jira-pr-view
```

`combine approvals list` shows its state. An entry you edit later is `changed` and runs again only once you approve it again.

### 3. Install the plugin

From a checkout of this repository:

```sh
combine plugin install plugins/jira
```

It shows every file with its SHA-256, the two panel types and the four capabilities, then asks `Approve? [y/N]`. Add `--project <path>` to install it for one project only, and `--config <daemon.json>` when the daemon uses another config. Installing again after the files change shows what changed and asks again.

### 4. Add the panel

In the app, open the panel picker (or the tile chooser's Plugin option) and pick **Open issues** under `jira` (`jira@2/issue-list`), or **Issue detail** (`jira@2/issue-detail`). `project` and `site` are required for Open issues, and only `site` for Issue detail, so the picker asks for what the space's settings don't give, and places the panel at once when they do.

Placing a panel from the picker approves it when every space setting value it reads is one you have approved. Otherwise the panel is untrusted until you approve its execution manifest: use **Review and approve** in its header, or `combine trust list` and `combine trust approve <manifest hash>` in your terminal.

## Check the commands by hand

Before setting up Jira on a host, and again after any `acli` or `gh` upgrade, run these four read-only commands once yourself, in your own terminal. They are not run by tests or agents. Each runs the program as the daemon does, with a minimal environment. Use the program paths of your entries, and a real key for `PROJ-123`, a key the site doesn't hold for `PROJ-999999` and a pull request you can see for `OWNER/NAME`:

```sh
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 HOME="$HOME" /opt/homebrew/bin/acli jira auth status; echo "exit $?"
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 HOME="$HOME" /opt/homebrew/bin/acli jira workitem view PROJ-123 --fields summary,status,assignee,priority,labels,description,comment,updated --json; echo "exit $?"
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 HOME="$HOME" /opt/homebrew/bin/acli jira workitem view PROJ-999999 --fields summary,status,assignee,priority,labels,description,comment,updated --json; echo "exit $?"
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 HOME="$HOME" /opt/homebrew/bin/gh pr view 1 --json number,title,headRefName,body --repo github.com/OWNER/NAME; echo "exit $?"
```

Expected results, in order:

1. `exit 0`.
2. `exit 0` with one JSON object that holds `fields.updated` and `fields.comment.total`.
3. `exit 1`.
4. `exit 0` with the four pull request fields.

Any other result means the entries don't fit this host's `acli` or `gh`. Resolve the mismatch before setting up Jira, and check that `acli jira auth status` names the panel's `site`.

## Upgrading the starter

After upgrading Combine, rerun `combine plugin setup jira`. With Jira 2.2.0, update a pin in `.workspace/plugins.lock.json` to the release and actual hash shown by setup if the space uses this host install. Same-major panel references stay valid; approve changed execution manifests at first use.

## Upgrading from 2.0.0 to 2.1.0

The 2.1.0 release added the Issue detail panel and three allowlist entries. These were the manual upgrade steps for that release.

| Labels | From 2.0.0 |
| --- | --- |
| `jira-issues` | Keep |
| `jira-issue-detail`, `jira-auth-status`, `jira-pr-view` | Add |

1. Update Combine, both `combined` and `combine`, to a release with not-found exits. An older daemon refuses a `settings.json` that holds `not_found` and keeps its last good allowlist; an older `combine approvals` refuses the file.
2. Merge `jira-issue-detail`, `jira-auth-status` and `jira-pr-view` by label from [the source reference](#1-add-the-allowlist-entries) into the host's `settings.json`, with this host's `acli` and `gh` paths. Keep `jira-issues` and its approval.
3. Approve the three new entries: `combine approvals approve jira-issue-detail`, `combine approvals approve jira-auth-status` and `combine approvals approve jira-pr-view`.
4. Check the commands by hand (see "Check the commands by hand").
5. Reinstall the plugin with `combine plugin install plugins/jira`, in the same scope as before. If a space pins the plugin in `.workspace/plugins.lock.json`, change the pin to `2.1.0` and the new hash, or the panel fails with `lockfile_mismatch`.
6. Approve the new execution manifests of existing `jira@2/issue-list` panels: the plugin's hash changed, so they are untrusted again (Review and approve in the panel's header, or `combine trust approve <manifest hash>`).
7. Add **Issue detail** (`jira@2/issue-detail`) from the panel picker.

From 1.x, do "Upgrading to 2.0.0" first.

## Upgrading to 2.0.0

2.0.0 moves the panel to the shared issue-list kind, so the allowlist entry and the panel type change. Update each host in this order.

| Labels | From 1.0.0 |
| --- | --- |
| `jira-issues` | Replace |

1. Replace the `jira-issues` entry in the host's `settings.json` with the one in [the source reference](#1-add-the-allowlist-entries). Replace it by label, never append a second one: a repeated label makes the file invalid and the daemon keeps its last good allowlist.
2. The old approval now reads `changed`, because the entry's words and slots differ. Run `combine approvals approve jira-issues` in your terminal.
3. Reinstall the plugin with `combine plugin install plugins/jira`, in the same scope as before.
4. Panels placed as `jira@1/open-issues` show `plugin_wrong_major` once no major-1 install remains. Don't edit panel files: place the panel again from the picker as `jira@2/issue-list` and approve its new execution manifest.
5. If a space pins the plugin in `.workspace/plugins.lock.json`, change the pin to `2.0.0` and the new hash, or the panel fails with `lockfile_mismatch`.

On screen, the columns are now ID, Title, State, Assignees, Labels and Updated. Type and Priority are no longer columns (they stay in the record), clicking a row selects it instead of opening Jira, and Load more goes up to 50.

## When acli fails

When the panel's `acli` call fails, the loader reports it as one loader error with no records, an empty page (`next_cursor` null, not truncated) and the entry's label as its source. The panel header shows the first error's code and message (#206) and keeps its last good rows; a failed Load more keeps its cursor. The message says what to check, with the daemon's own words in brackets. `run_loader` shows the full result, and needs `plugin` `jira` to admit records that carry `ext`.

| Code | Cause |
| --- | --- |
| `source_failed` | `acli` couldn't be started (check `program`), or it exited with a nonzero status. `acli` exits with status 1 for every failure it reports: when it isn't signed in (`unauthorized: use 'acli [product] auth login' to authenticate`), when the project doesn't exist or you can't see it, and when Jira refuses the query. The daemon never reads `acli`'s error text, so these can't be told apart, and there is no `auth_required`: run `acli jira auth status` on the host. The same code reports parameters the loader refuses, an invalid page size or cursor, an entry that refused the query or the limit, and unusable data from `acli`: a work item whose key isn't the project's, or whose status has no known status category, such as a legacy "No Category" status. The whole list fails rather than showing a partial one. |
| `source_timeout` | `acli` took longer than `timeout_ms` (8 s, the most an entry may set). A search of 20 work items usually takes 2 to 3 s, though searches have taken 15 to 25 s at times. |
| `rate_limited` | The call failed recently and waits out its backoff (10 s, doubling up to 10 min). |

The Issue detail panel reports its failures the same way, with the failing entry's label as the source:

| Source and code | Cause |
| --- | --- |
| `jira-auth-status`, `source_failed` | The sign-in check failed: `acli` isn't signed in to Jira on this host or can't reach it. The lookup didn't run. Run `acli jira auth status`. The same code reports an entry that doesn't match this README and an `acli` that couldn't be started. |
| `jira-auth-status`, `source_timeout` or `rate_limited` | The check took longer than 8 s, or failed recently and waits out its backoff. The panel keeps its last good result. |
| `jira-issue-detail`, `source_failed` | `acli` exited with a status other than 1, wasn't started, or gave output that isn't a work item (for example a status with no known category, a bad time or a malformed comment page). An exit 1 isn't an error: after a successful sign-in check it shows empty (see "Issue detail"). |
| `jira-issue-detail`, `source_timeout` or `rate_limited` | The lookup took longer than 8 s, or failed recently for a reason other than a not-found exit and waits out its backoff. |
| `jira-pr-view`, `auth_required` | `gh` exited with status 4: it isn't signed in to GitHub.com on this host. Run `gh auth login`. |
| `jira-pr-view`, `source_failed`, `source_timeout` or `rate_limited` | `gh` couldn't read the pull request, took too long, or failed recently, or its answer wasn't the pull request asked for. |

A key the site doesn't hold shows empty, not as an error.

An assignee email address that matches no Jira user isn't an error: Jira answers with no work items. A panel whose entry isn't approved fails with the run code `not_approved` instead, and its header says the loader called a CLI source that isn't approved on this host.
