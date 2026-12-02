# The github plugin

A first-party Combine plugin with three table panels for a space's GitHub repository. Each one runs `gh`, the GitHub CLI, on the space's host and refreshes every 60 seconds.

| Panel type | Reference | Shows | Columns |
| --- | --- | --- | --- |
| `issues` | `github@1/issues` | Open issues | #, Title, Labels, Assignees, Updated, Link |
| `pull-requests` | `github@1/pull-requests` | Open pull requests | #, Title, Author, Assignees, Draft, Review, Checks, Updated, Link |
| `action-runs` | `github@1/action-runs` | The latest GitHub Actions workflow runs | Workflow, Branch, Event, Status, Started, Link |

Each panel asks `gh` for 50 items at most, and only for the fields it shows. Clicking a row opens it on GitHub. Issues and Pull requests can show only the items of one assignee (see Filtering by assignee).

- **Draft** is `Draft` or `Ready`.
- **Review** is the review decision: `Approved`, `Changes requested`, `Review required` or `None`.
- **Checks** is `Failing` when any check failed (including cancelled and timed out), else `Pending` when any check isn't known to pass (still running, stale, or with an unknown or missing conclusion), else `Passing`: every check run succeeded, was neutral or was skipped, and every commit status succeeded. It is `None` when there are no checks. This follows `gh pr checks`, except that a run that couldn't start (`STARTUP_FAILURE`) counts as failing.
- **Status** is a finished run's conclusion (`Success`, `Failure`, `Cancelled`, `Skipped` and so on), else its status (`Queued`, `In progress`, `Waiting`).

## Which repository

By default `gh` runs in the space's folder, so each space shows its own repository with no setup. That folder must be a git checkout whose remote is on GitHub. If it has several remotes, run `gh repo set-default` there once.

To show another repository, give the panels `owner/name` in one of two ways. Either way, the panel then calls the `-repo` allowlist entries below, which need their own approval.

- **For the whole space: the `github.repo` space setting.** Every `repo` parameter reads it, so it applies to all three panel types in the space. The panel picker doesn't ask for it, because `repo` is optional and the picker opens a form only for a required parameter with no value. Write it into the space's `.workspace/settings.json`, which holds the space's settings, not the host's allowlist:

  ```
  { "version": 1, "settings": { "github.repo": "owner/name" } }
  ```

  If the file already exists, add the key to its `settings` and keep the rest. The daemon picks up the change, and each panel of the space that now reads the value has a new execution manifest, so it is untrusted until you approve it (Review and approve in its header, or `combine trust approve <manifest hash>`). Approving a manifest also approves the setting values it reads. After that, a panel you place from the picker that reads the same value is approved by placing it. Setting the value to `""` shows the space's own repository again, and a value you haven't approved before needs approval again.
- **For one panel: its `repo` parameter.** Ask the space's agent to make the panel with the `create_panel` tool, `plugin` `github@1/issues` (or `github@1/pull-requests`, `github@1/action-runs`) and `params` `{ "repo": "owner/name" }`. A panel's own value wins over the space setting. Such a panel reads no setting, so the agent's call approves its first manifest (recorded as the agent's); no tool can approve the `-repo` allowlist entries it calls.

## Filtering by assignee

Issues and Pull requests take an optional `assignee` parameter, bound to the `github.assignee` space setting:

| Value | Shows | `gh` gets | Entries |
| --- | --- | --- | --- |
| empty (the default) | everyone's items | no filter | `github-issues`, `github-prs` |
| `@me` | items assigned to the account `gh` is signed in as | `--assignee @me` | `github-issues-assigned`, `github-prs-assigned` |
| a GitHub login, such as `octocat` | items assigned to that user | `--assignee octocat` | the same `-assigned` entries |
| `none` | unassigned items | `--search no:assignee` | `github-issues-unassigned`, `github-prs-unassigned` |

The filter runs in `gh`'s query, so the 50 items are 50 of the matching ones. Each entry has a `-repo` form too, for a panel that also names a repository. A login is 1 to 39 letters, digits and hyphens, not starting with a hyphen; a user whose login is `none` can't be picked, because `none` means unassigned. With a login that doesn't exist, `gh issue list` fails (`source_failed`) and `gh pr list` shows no rows. The Action runs panel has no assignee.

Set it for the whole space in `.workspace/settings.json`, as with `github.repo` (it applies to both panel types), or for one panel with `create_panel`'s `params`, such as `{ "assignee": "@me" }`:

```
{ "version": 1, "settings": { "github.assignee": "@me" } }
```

## Install

You need `gh` installed and signed in on each host whose spaces show these panels: run `gh auth status` there. The daemon runs `gh` with only `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, `LANG` and `HOME`, so `gh` uses the credentials it stored under your home folder or in the keychain, not a `GH_TOKEN` from your shell.

### 1. Add the allowlist entries

Add these entries to the `cli` list of the host's `settings.json` (in the folder of the daemon's `daemon.json`, usually `~/.config/combine/settings.json`). `program` must be the absolute path of `gh` on that host. Run `which gh` to find it: it is `/opt/homebrew/bin/gh` on Apple silicon with Homebrew, which the entries below use, and `/usr/local/bin/gh` on an Intel Mac. Change all fourteen `program` values on a host where it differs.

Only `github-issues`, `github-prs` and `github-runs` are needed for the defaults. The `-repo` entries are needed only when a panel sets a repository, the `-assigned` entries only for an `@me` or login assignee, and the `-unassigned` entries only for `none`. A panel whose entry is missing or unapproved fails with `not_approved`, and the others keep working.

```json
{
  "version": 1,
  "cli": [
    {
      "label": "github-issues",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,labels,assignees,updatedAt,url"],
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,labels,assignees,updatedAt,url",
               "--repo", "{repo}"],
      "slots": {
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-assigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,labels,assignees,updatedAt,url",
               "--assignee", "{assignee}"],
      "slots": {
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-assigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,labels,assignees,updatedAt,url",
               "--assignee", "{assignee}",
               "--repo", "{repo}"],
      "slots": {
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" },
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-unassigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,labels,assignees,updatedAt,url",
               "--search", "no:assignee"],
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-unassigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,labels,assignees,updatedAt,url",
               "--search", "no:assignee",
               "--repo", "{repo}"],
      "slots": {
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,author,assignees,isDraft,reviewDecision,statusCheckRollup,updatedAt,url"],
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,author,assignees,isDraft,reviewDecision,statusCheckRollup,updatedAt,url",
               "--repo", "{repo}"],
      "slots": {
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-assigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,author,assignees,isDraft,reviewDecision,statusCheckRollup,updatedAt,url",
               "--assignee", "{assignee}"],
      "slots": {
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-assigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,author,assignees,isDraft,reviewDecision,statusCheckRollup,updatedAt,url",
               "--assignee", "{assignee}",
               "--repo", "{repo}"],
      "slots": {
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" },
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-unassigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,author,assignees,isDraft,reviewDecision,statusCheckRollup,updatedAt,url",
               "--search", "no:assignee"],
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-unassigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "50",
               "--json", "number,title,author,assignees,isDraft,reviewDecision,statusCheckRollup,updatedAt,url",
               "--search", "no:assignee",
               "--repo", "{repo}"],
      "slots": {
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-runs",
      "program": "/opt/homebrew/bin/gh",
      "args": ["run", "list", "--limit", "50",
               "--json", "databaseId,workflowName,headBranch,event,status,conclusion,startedAt,url"],
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-runs-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["run", "list", "--limit", "50",
               "--json", "databaseId,workflowName,headBranch,event,status,conclusion,startedAt,url",
               "--repo", "{repo}"],
      "slots": {
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    }
  ]
}
```

If the file already has a `cli` list, add the fourteen entries to it and keep the rest of the file. The labels must be exactly these: the plugin's `capabilities` name them, and a loader can call no other.

### 2. Approve the entries

In your own terminal on that host, approve each entry. Each command shows the entry's definition and asks `Approve? [y/N]`:

```sh
combine approvals approve github-issues
combine approvals approve github-prs
combine approvals approve github-runs
# only if a panel sets a repository:
combine approvals approve github-issues-repo
combine approvals approve github-prs-repo
combine approvals approve github-runs-repo
# only for an @me or login assignee (and the -repo forms with a repository):
combine approvals approve github-issues-assigned
combine approvals approve github-prs-assigned
combine approvals approve github-issues-assigned-repo
combine approvals approve github-prs-assigned-repo
# only for the assignee none (and the -repo forms with a repository):
combine approvals approve github-issues-unassigned
combine approvals approve github-prs-unassigned
combine approvals approve github-issues-unassigned-repo
combine approvals approve github-prs-unassigned-repo
```

`combine approvals list` shows each entry's state. An entry you edit later is `changed` and runs again only once you approve it again.

Upgrading from release 1.0.0: the `github-prs` and `github-prs-repo` entries now also ask for `assignees`, so replace them with the ones above and approve them again.

### 3. Install the plugin

From a checkout of this repository:

```sh
combine plugin install plugins/github
```

It shows every file with its SHA-256, the three panel types and the fourteen capabilities, then asks `Approve? [y/N]`. Add `--project <path>` to install it for one project only, and `--config <daemon.json>` when the daemon uses another config. Installing again after the files change shows what changed and asks again.

### 4. Add the panels

In the app, open the panel picker (or the tile chooser's Plugin option) and pick **Issues**, **Pull requests** or **Action runs** under `github`. There is no form: `repo` and `assignee` are optional, so the picker places the panel at once.

Placing a panel from the picker approves it when every space setting value it reads is one you have approved, which is always the case before `github.repo` or `github.assignee` is set. Otherwise the panel is untrusted until you approve its execution manifest: use **Review and approve** in its header, or `combine trust list` and `combine trust approve <manifest hash>` in your terminal.

## When gh fails

When a panel's `gh` call fails, the loader reports it as one loader error with no records. The panel shows that the run failed (the daemon's summary, `the loader returned no records and 1 errors`) and keeps its last good rows; it doesn't show the error itself (#206). The error names the entry, one of the codes below, and a message that says what to check, with the daemon's own words in brackets. To read it, run the panel's loader with `run_loader`.

| Code | Cause |
| --- | --- |
| `auth_required` | `gh` isn't signed in on this host (it exited with status 4): run `gh auth login`. |
| `source_failed` | `gh` couldn't be started (check `program`), or it failed: the folder isn't a GitHub repository, a token expired, the repository named doesn't exist, or (for issues) the assignee login doesn't. |
| `source_timeout` | `gh` took longer than `timeout_ms`. |
| `rate_limited` | The call failed recently and waits out its backoff (10 s, doubling up to 10 min). |

A panel whose entry isn't approved fails with the run code `not_approved` instead, and its header says the loader called a CLI source that isn't approved on this host.
