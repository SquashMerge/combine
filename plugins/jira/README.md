# The jira plugin

A first-party Combine plugin with one table panel: the open work items of a Jira project. It runs `acli`, the Atlassian CLI, on the space's host and refreshes every 60 seconds.

| Panel type | Reference | Shows | Columns |
| --- | --- | --- | --- |
| `open-issues` | `jira@1/open-issues` | Work items of one project that aren't done, most recently updated first | Key, Type, Summary, Status, Priority, Assignee, Link |

The panel asks `acli` for 50 work items at most, and only for the fields it shows. Clicking a row opens the work item on the Jira site.

- **Hidden:** work items whose status is in the Done category (`statusCategory != Done`), whatever the status is called.
- **Order:** most recently updated first (`ORDER BY updated DESC`). There is no Updated column: `acli` refuses `updated` (and `created`) in `--fields` ("field 'updated' is not allowed"), in 1.3.17 and 1.3.42 alike, so it can't report the time.
- **Assignee** is the assignee's display name, empty when nobody is assigned. **Priority** is empty when the work item has none.

## Space settings

The panel reads three parameters, each bound to a space setting:

| Parameter | Setting | Required | Value |
| --- | --- | --- | --- |
| `project` | `jira.project` | yes | The project key, such as `PROJ`: an upper-case letter, then 1 to 9 upper-case letters, digits or `_`. |
| `site` | `jira.site` | yes | The Jira site's host name, such as `your-company.atlassian.net`. It is used only for each row's link: `https://<site>/browse/<key>`. `acli`'s output doesn't name the site (its `self` URLs point at an internal host), so the panel needs it. |
| `assignee` | `jira.assignee` | no | Whose work items to show (below). |

The assignee filter runs in Jira's query, so the 50 work items are 50 of the matching ones:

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

with the assignee clause and its `AND` left out when `assignee` is empty. A value the manifest refuses is refused before anything runs: the daemon refuses the panel's parameters (`invalid_params`), and the loader checks each one again (a string matching its pattern within its `maxLength`: 10 bytes for `project`, 253 for `site`, 254 for `assignee`; an explicit `null` is refused, not taken for an absent value), so a `run_loader` run reports one error with no records too. No accepted value holds a quote, a backslash, a space or a newline, so nothing can end the quoted value or add a clause.

Set them for the whole space in its `.workspace/settings.json`, which holds the space's settings, not the host's allowlist:

```
{ "version": 1, "settings": { "jira.project": "PROJ", "jira.site": "your-company.atlassian.net", "jira.assignee": "@me" } }
```

If the file already exists, add the keys to its `settings` and keep the rest. The daemon picks up the change, and each panel of the space that now reads a new value has a new execution manifest, so it is untrusted until you approve it (Review and approve in its header, or `combine trust approve <manifest hash>`). Approving a manifest also approves the setting values it reads.

For one panel, a panel's own value wins over the space setting: ask the space's agent to make the panel with the `create_panel` tool, `plugin` `jira@1/open-issues` and `params` such as `{ "project": "OPS", "site": "your-company.atlassian.net", "assignee": "none" }`. That call approves the panel's first manifest (recorded as the agent's) when every setting value it reads is already approved; no tool can approve the allowlist entry it calls.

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
               "--fields", "key,issuetype,summary,status,priority,assignee",
               "--limit", "50", "--json"],
      "slots": {
        "jql": { "type": "string", "pattern": "project = \"[A-Z][A-Z0-9_]{1,9}\" AND (assignee = currentUser\\(\\) AND |assignee is EMPTY AND |assignee = \"([A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(\\.[A-Za-z0-9-]{1,63}){1,8}|[0-9a-f]{24}|[0-9]{1,10}:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\" AND )?statusCategory != Done ORDER BY updated DESC" }
      },
      "output": "json",
      "timeout_ms": 8000
    }
  ]
}
```

If the file already has a `cli` list, add the entry to it and keep the rest of the file. The label must be exactly `jira-issues`: the plugin's `capabilities` name it, and the loader can call no other.

An argument-template word is a literal or exactly one `{slot}`, so the whole query is the one slot `jql`. Its pattern, which the daemon matches against the whole value, admits only queries of the shape the loader builds: one project key, one of the four assignee forms with the same alphabets as the `assignee` parameter, and the fixed rest. A query with another clause, another order, a quote inside a value or a newline is refused (`bad_args`) before `acli` runs. The pattern holds the query's structure, not every bound: a regular expression can't cap an email address at 254 bytes cleanly, so that limit is the manifest's and the loader's.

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

In the app, open the panel picker (or the tile chooser's Plugin option) and pick **Open issues** under `jira`. `project` and `site` are required, so the picker asks for them when the space's settings don't give them, and places the panel at once when they do.

Placing a panel from the picker approves it when every space setting value it reads is one you have approved. Otherwise the panel is untrusted until you approve its execution manifest: use **Review and approve** in its header, or `combine trust list` and `combine trust approve <manifest hash>` in your terminal.

## When acli fails

When the panel's `acli` call fails, the loader reports it as one loader error with no records. The panel shows that the run failed (the daemon's summary, `the loader returned no records and 1 errors`) and keeps its last good rows; it doesn't show the error itself (#206). The error names the entry, one of the codes below, and a message that says what to check, with the daemon's own words in brackets. To read it, run the panel's loader with `run_loader`.

| Code | Cause |
| --- | --- |
| `source_failed` | `acli` couldn't be started (check `program`), or it exited with a nonzero status. `acli` exits with status 1 for every failure it reports: when it isn't signed in (`unauthorized: use 'acli [product] auth login' to authenticate`), when the project doesn't exist or you can't see it, and when Jira refuses the query. The daemon never reads `acli`'s error text, so these can't be told apart, and there is no `auth_required`: run `acli jira auth status` on the host. The same code reports parameters the loader refuses. |
| `source_timeout` | `acli` took longer than `timeout_ms` (8 s, the most an entry may set; a search of 50 work items takes 2 to 3 s). |
| `rate_limited` | The call failed recently and waits out its backoff (10 s, doubling up to 10 min). |

An assignee email address that matches no Jira user isn't an error: Jira answers with no work items. A panel whose entry isn't approved fails with the run code `not_approved` instead, and its header says the loader called a CLI source that isn't approved on this host.
