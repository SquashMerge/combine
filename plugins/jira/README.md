# The jira plugin

A first-party Combine plugin with one issue-list panel: the open work items of a Jira project. It runs `acli`, the Atlassian CLI, on the space's host and refreshes every 60 seconds.

| Panel type | Reference | Shows | Columns |
| --- | --- | --- | --- |
| `issue-list` | `jira@2/issue-list` | Open work items of one project, most recently updated first | ID, Title, State, Assignees, Labels, Updated |

The panel fills the shared issue-list kind (`combine@1/issue-list`), the kind the GitHub plugin's Issues panel fills, so it is drawn the same way. Clicking a row selects the work item (`selected_issue`); the URL stays in the record and the row doesn't open it. The panel asks `acli` only for the fields it needs.

- **Hidden:** work items whose status is in the Done category (`statusCategory != Done`), whatever the status is called.
- **Order:** most recently updated first (`ORDER BY updated DESC`). The Updated column is blank: `acli` refuses `updated` (and `created`) in `--fields` ("field 'updated' is not allowed"), in 1.3.17 and 1.3.42 alike, so it can't report the time. Records carry no `updated_at`, and the table keeps the order acli gave.
- **State** comes from the status category, not the status name: To Do (`new`) is Open, In Progress (`indeterminate`) is InProgress, Done (`done`) is Closed. The status name stays as the native state. Any other category, such as a legacy "No Category" status, fails the whole list; see "When acli fails".
- **Priority** maps by name, ignoring case: Highest and Blocker are Urgent; High and Critical are High; Medium and Major are Medium; Low, Minor, Lowest and Trivial are Low; any other name is None. The Jira name stays as the native priority. A work item with no priority is None.
- **Issue type** is kept in the record's `ext.jira.issue_type`; it isn't a column.
- **Assignees** is the assignee's display name as one chip, none when nobody is assigned. **Labels** are chips, at most 16 of up to 64 bytes each.

## Space settings

The panel reads six parameters. These three are bound to space settings; the other three set the page size (see "Page size"):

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

## Page size

The panel fetches **20** work items at first unless you set a different page size. In order of precedence:

1. The panel's `page_size` parameter (for example, `create_panel` with `params` `{ "page_size": 30 }`).
2. The space's `jira.page_size` setting.
3. The space's `paging.page_size` setting, the shared convention other paged plugins use.
4. The default of 20.

Each size must be an integer from 1 through 200, but `acli` is asked for at most 50 work items, so a larger size acts as 50. Loading more grows the snapshot by the page size up to 50 and replaces it with the first N work items rather than appending. By default the limits are 20, 40, 50. A short or empty answer ends paging; a full 50 is marked truncated. Refresh starts again at the first limit.

All three bindings are read and checked even when a higher-priority size wins: a setting that is read still needs approval, and an invalid value still stops the run with `invalid_params`.

## Install

`acli` must be installed and signed in to the Jira site on each host whose spaces show this panel. Check with `acli jira auth status`; sign in with `acli jira auth login`. The daemon runs `acli` with only `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, `LANG` and `HOME`, so `acli` uses the credentials it stored under your home folder, not variables from your shell. Install the plugin only on such a host: elsewhere its panel fails with `source_failed` or `not_approved`.

### 1. Add the allowlist entry

Add this entry to the `cli` list of the host's `settings.json` (in the folder of the daemon's `daemon.json`, usually `~/.config/combine/settings.json`). `program` must be the absolute path of `acli` on that host. Run `which acli` to find it: it is `/opt/homebrew/bin/acli` on Apple silicon with Homebrew, which the entry below uses, and `/usr/local/bin/acli` on an Intel Mac.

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
    }
  ]
}
```

If the file already has a `cli` list, add the entry to it and keep the rest of the file. The label must be exactly `jira-issues`: the plugin's `capabilities` name it, and the loader can call no other.

An argument-template word is a literal or exactly one `{slot}`, so the whole query is the slot `jql` and the work item count the slot `limit`. Its pattern, which the daemon matches against the whole value, admits only queries of the shape the loader builds: one project key, one of the four assignee forms with the same alphabets as the `assignee` parameter, and the fixed rest. A query with another clause, another order, a quote inside a value or a newline is refused (`bad_args`) before `acli` runs. The pattern holds the query's structure, not every bound: a regular expression can't cap an email address at 254 bytes cleanly, so that limit is the manifest's and the loader's. The `limit` slot takes only an integer from 1 to 50; anything else is refused (`bad_args`) before `acli` runs.

### 2. Approve the entry

In your own terminal on that host, approve it. The command shows the entry's definition and asks `Approve? [y/N]`:

```sh
combine approvals approve jira-issues
```

`combine approvals list` shows its state. An entry you edit later is `changed` and runs again only once you approve it again.

### 3. Install the plugin

From a checkout of this repository:

```sh
combine plugin install plugins/jira
```

It shows every file with its SHA-256, the panel type and the capability, then asks `Approve? [y/N]`. Add `--project <path>` to install it for one project only, and `--config <daemon.json>` when the daemon uses another config. Installing again after the files change shows what changed and asks again.

### 4. Add the panel

In the app, open the panel picker (or the tile chooser's Plugin option) and pick **Open issues** under `jira` (`jira@2/issue-list`). `project` and `site` are required, so the picker asks for them when the space's settings don't give them, and places the panel at once when they do.

Placing a panel from the picker approves it when every space setting value it reads is one you have approved. Otherwise the panel is untrusted until you approve its execution manifest: use **Review and approve** in its header, or `combine trust list` and `combine trust approve <manifest hash>` in your terminal.

## Upgrading to 2.0.0

2.0.0 moves the panel to the shared issue-list kind, so the allowlist entry and the panel type change. Update each host in this order.

| Labels | From 1.0.0 |
| --- | --- |
| `jira-issues` | Replace |

1. Replace the `jira-issues` entry in the host's `settings.json` with the one in "Install" above. Replace it by label, never append a second one: a repeated label makes the file invalid and the daemon keeps its last good allowlist.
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

An assignee email address that matches no Jira user isn't an error: Jira answers with no work items. A panel whose entry isn't approved fails with the run code `not_approved` instead, and its header says the loader called a CLI source that isn't approved on this host.
