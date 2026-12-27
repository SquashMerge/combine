# The github plugin

On the host that will run the panels, install `gh`, sign in with `gh auth login`, then run `combine plugin setup github` from your terminal. Review the bundled release and its GitHub CLI definitions. Setup installs or updates the host plugin and grants only the new or changed source definitions you accept. Set `github.repo` if needed, then place the panels and review any first-use approvals separately.

A first-party Combine plugin with eight panel types: three tables for a space's GitHub repository, a detail panel for the selected GitHub.com issue, three panels for the selected GitHub.com pull request, and the source of Reviews in Local changes: the review threads of your own branch's pull request. Each one runs `gh`, the GitHub CLI, on the space's host and refreshes every 60 seconds.

| Panel type | Reference | Shows | Fields |
| --- | --- | --- | --- |
| `issues` | `github@2/issues` | Open issues | ID, Title, State, Assignees, Labels, Updated |
| `pull-requests` | `github@2/pull-requests` | Open pull requests | ID, Title, State, Author, Assignees, Checks, Review, Updated |
| `action-runs` | `github@2/action-runs` | The latest GitHub Actions workflow runs | Workflow, Branch, Event, Status, Started, Link |
| `issue-detail` | `github@2/issue-detail` | The selected GitHub.com issue | Issue fields, Markdown body and comments, comment coverage |
| `pr-detail` | `github@2/pr-detail` | The selected GitHub.com pull request | Pull request fields, Markdown body, reviews and comments |
| `checks` | `github@2/checks` | Checks on the selected PR | Name, State, Subject, Finished |
| `diff` | `github@2/diff` | Changed files on the selected PR | Per-file patch, with its review threads in the data; Load more for additional files |
| `branch-review` | `github@2/branch-review` | The review threads of the open pull request of the branch checked out in the space's folder, or in the worktree Local changes shows | Threads under their file, without patches |

Issues, Pull requests and Issue detail fill the shared `combine@1/issue-list`, `combine@1/pr-list` and `combine@1/issue-detail` kinds. Clicking a list row selects the issue (`selected_issue`) or pull request (`selected_pr`) for other panels; the GitHub URL stays in the record but the row doesn't open it. Assignees and Labels appear as chips. Action runs has no kind or paging, opens its rows on GitHub and fetches at most 50 runs.

- **State** shows `Draft` for a draft pull request.
- **Review** shows the PR review decision: `Approved`, `ChangesRequested`, `ReviewRequired` or `None`.
- **Checks** is `Failing` when any check failed (including cancelled and timed out), else `Pending` when any check isn't known to pass (still running, stale, or with an unknown or missing conclusion), else `Passing`: every check run succeeded, was neutral or was skipped, and every commit status succeeded. It is `None` when there are no checks. This follows `gh pr checks`, except that a run that couldn't start (`STARTUP_FAILURE`) counts as failing.
- **Status** is a finished run's conclusion (`Success`, `Failure`, `Cancelled`, `Skipped` and so on), else its status (`Queued`, `In progress`, `Waiting`).

## Which repository

For Issues, Pull requests and Action runs, `gh` runs in the space's folder by default. That folder must be a git checkout whose remote is on GitHub. If it has several remotes, run `gh repo set-default` there once.

To show another repository, give the panels `owner/name` in one of two ways. Either way, the panel then calls the `-repo` allowlist entries below, which need their own approval.

- **For the whole space: the `github.repo` space setting.** Every `repo` parameter reads it, so it applies to all three panel types in the space. The panel picker doesn't ask for it, because `repo` is optional and the picker opens a form only for a required parameter with no value. Write it into the space's `.workspace/settings.json`, which holds the space's settings, not the host's allowlist:

  ```
  { "version": 1, "settings": { "github.repo": "owner/name" } }
  ```

  If the file already exists, add the key to its `settings` and keep the rest. The daemon picks up the change, and each panel of the space that now reads the value has a new execution manifest, so it is untrusted until you approve it (Review and approve in its header, or `combine trust approve <manifest hash>`). Approving a manifest also approves the setting values it reads. After that, a panel you place from the picker that reads the same value is approved by placing it. Setting the value to `""` shows the space's own repository again, and a value you haven't approved before needs approval again.
- **For one panel: its `repo` parameter.** Ask the space's agent to make the panel with the `create_panel` tool, `plugin` `github@2/issues` (or `github@2/pull-requests`, `github@2/action-runs`) and `params` `{ "repo": "owner/name" }`. A panel's own value wins over the space setting, so such a panel doesn't read `github.repo`. Its other bindings still apply: `github.assignee` and both page-size settings for the lists, and the two Jira settings for Issues. The agent's call approves the panel's first manifest (recorded as the agent's) only when every setting value it reads is already approved; otherwise the panel waits for your approval. Approve the `-repo` CLI entries separately.

## Issue detail

Issue detail follows its kind's default `selected_issue` read, including a restored selection. It has no `repo` parameter and reads no space settings. A GitHub.com issue opens from the repository in its selected Ref, even when that differs from the space's repository. The explicit `--repo github.com/owner/name` overrides `GH_REPO` and avoids default-host routing. No selection, a different backend or an unsupported site gives an empty panel without calling `gh`.

For this panel, use **`gh 2.106.1`** at the absolute path in the `github-issue-detail` entry. With these JSON fields, [that version fetches all comment pages before exporting](https://github.com/cli/cli/blob/v2.106.1/pkg/cmd/issue/view/view.go#L116-L164) and fails the command if a page fails. The flat JSON array doesn't say whether pagination completed; the coverage guarantee is for that verified version. The other panels' setup is unchanged.

The detail keeps the issue URL and displays the body and comments as Markdown. Long titles and issue bodies are clipped; a comment is kept whole or omitted. The panel shows the source comment count when local size or count limits omit comments, and “All comments shown” otherwise. A failed fetch is not an empty detail: the last good draw stays.

## Pull request detail, checks and diff

Place any of these panels independently. They fill `combine@1/pr-detail`, `combine@1/checks` and `combine@1/diff` and follow `selected_pr`, including after a restore. They read no parameters or space settings: the selected Ref's `owner/name` supplies the repository even if the space is in another checkout. The explicit `--repo github.com/owner/name` overrides `GH_REPO`. A selection from another backend or site shows the kind's empty view without calling `gh`. A failed fetch or an unusable response is an error and keeps the last good draw; a CLI approval refusal remains `not_approved`.

- **Pull request detail** uses `gh pr view --json` and verifies the returned number and URL against the selection. It keeps the accepted URL, clips display strings and the Markdown body, and keeps comments whole in export order. Deleted authors appear as `ghost`: the 2.106.1 PR author sentinel is `{"is_bot":true,"login":"app/"}`, not a real `app/<login>`. For comments, a null actor or empty login still means `ghost`. The comment count, when present, is the number exported by `gh` before Combine's local omissions. The 2.106.1 PR exporter provides a flat array of the returned nodes, not a server total; Combine doesn't fetch more PR comments.
- **Checks** uses `gh pr checks --json`. In 2.106.1, the JSON exporter can return pending and failing checks successfully. A nonzero exit, including when `gh` finds no checks before reaching the exporter, is a source failure. Only a successful `[]` is an empty export. The exporter has no check ID, so refs use the check's position in the response, not a stable GitHub ID. A blank check link points back to the PR.
- **Diff** uses `gh pr diff --color never`. The CLI broker accepts up to **2,000,000 bytes** of stdout. Beyond that it refuses the entire output: no partial patch or Load more offer. The loader rejects a missing patch body when blob IDs or similarity metadata show changed content, and rejects overlapping or reversed hunks on either side. Git's empty-blob index still allows a header-only empty addition or deletion. Each file's patch is clipped at a Unicode scalar boundary to fit **196,608 encoded bytes** and the **262,144-byte** record cap. The file shows its truncation marker; its line counts are still for the full text section. A Git file-type replacement at the same path (adjacent delete then add with different file-type bits, such as a regular file replaced by a symlink) is one `Modified` result with both sections in order. Binary sections contribute zero line counts.
- **Load more** returns the next consecutive files, up to **1,000 files** or **960 KiB (983,040 compact JSON bytes)** per result including its cursor. It does not shorten a file to fit a page or split a file-type replacement. A page may offer more files even when an individual patch is clipped. Loading more re-fetches the approved diff; if it has changed, refresh to start again. The cursor's FNV-1a fingerprint is a change detector, not collision-proof or an approval boundary.

### Reviewers' comments

Diff and Pull request detail ask a second source, `github-pr-review`, for what reviewers wrote: one read-only GraphQL query with fixed words, which can't change anything on GitHub. The plugin never posts, replies or resolves there. The words come from anyone who can comment on the pull request, so treat them as untrusted.

- **Diff** puts each review thread in the record of its file: the lines it is about, whether it is resolved or outdated, and up to ten comments (the first and the latest nine). Combine draws each under its line, or at the top of its file when the diff no longer has that line. **Address this** hands one to an agent. It asks for the latest 100 threads, or 30 if that answer is too large. A thread of a renamed file goes to the new path; files that are no longer in the diff come after the last file, without a patch. Threads never shorten a patch: they get at most 60,000 bytes of a file's record, and then lose replies, resolved threads first, then whole threads, resolved and oldest first. Totals say how many there are.
- **Branch reviews** is what fills Reviews in the Local changes panel with the same threads for the branch you have checked out; opened alone it lists them without the pull request's diff: a second source, `github-branch-pr` (`gh pr status`), finds the branch's open pull request, forks included. Without one, or when it is merged or closed, the panel is empty. It follows a branch switch at its next refresh. It takes no parameter and needs no selection.
- **Pull request detail** lists the latest 50 reviews with their verdict and text, oldest first. A review with only line comments, no verdict and no text, is left out.
- A deleted account shows as `ghost`. A comment the project hid comes without its text, and a comment or review you haven't submitted yet is left out.
- If the source isn't approved, fails or is slow, the diff and the details still show, and a note says what is missing. Each request costs one point of GitHub's 5,000 an hour.

## Large pull requests

GitHub refuses the whole diff of a pull request with more than 20,000 changed lines, and Combine one of more than 2,000,000 bytes. **Diff** then asks for the pull request's list of files instead, through `github-pr-files` (`gh api`, a read-only `GET`), 50 files at a time, or 10 when those are too large together. Files look the same, with line numbers, line comments and reviewers' threads. **Load more** gets the next ones.

- A file GitHub sends no changes for says so and links to them on GitHub: a binary or very large file, a file over the lines GitHub puts in one answer, or one with only its name or mode changed. GitHub doesn't say which it is.
- GitHub lists at most 3,000 files of a pull request. A note says when that many are shown.
- When a pull request takes several pages, reviewers' comments on files that aren't in its diff any more aren't shown.
- `gh pr diff` says why it failed only in words that Combine doesn't read, so the list of files is asked for after any such failure. If that fails too, the panel says why: no such pull request, `gh` not signed in, or GitHub's rate limit.

A pull request within the limits is fetched as before, with one request for the diff and one for the threads.

## Filtering by assignee

Issues and Pull requests take an optional `assignee` parameter, bound to the `github.assignee` space setting:

| Value | Shows | `gh` gets | Entries |
| --- | --- | --- | --- |
| empty (the default) | everyone's items | no filter | `github-issues`, `github-prs` |
| `@me` | items assigned to the account `gh` is signed in as | `--assignee @me` | `github-issues-assigned`, `github-prs-assigned` |
| a GitHub login, such as `octocat` | items assigned to that user | `--assignee octocat` | the same `-assigned` entries |
| `none` | unassigned items | `--search no:assignee` | `github-issues-unassigned`, `github-prs-unassigned` |

The filter runs in `gh`'s query, so each snapshot is the first N matching items. Each entry has a `-repo` form too, for a panel that also names a repository. A login is 1 to 39 letters, digits and hyphens, not starting with a hyphen; a user whose login is `none` can't be picked, because `none` means unassigned. With a login that doesn't exist, `gh issue list` fails (`source_failed`) and `gh pr list` shows no rows. The Action runs panel has no assignee.

Set it for the whole space in `.workspace/settings.json`, as with `github.repo` (it applies to both panel types), or for one panel with `create_panel`'s `params`, such as `{ "assignee": "@me" }`. A panel that gives its own `assignee` doesn't read the setting; one that gives only its own `repo` still does. Approving works as for `github.repo`: a panel that reads a newly set value is untrusted until you approve its manifest.

```
{ "version": 1, "settings": { "github.assignee": "@me" } }
```

## Page size and Jira links

Issues and Pull requests fetch **20** items at first unless you set a different page size. In order of precedence:

1. The panel's `page_size` parameter (for example, `create_panel` with `params` `{ "page_size": 75 }`).
2. The space's `github.page_size` setting.
3. The space's `paging.page_size` setting, the shared convention other paged plugins can use.
4. The default of 20.

Each size must be an integer from **1 through 200**, inclusive, matching the list CLI entries' `{limit}` slot. Loading more increases the limit by the effective page size up to 200 and replaces the snapshot with the first N items, rather than appending duplicates. For size 75 the limits are 75, 150, 200. A successful short or empty response ends paging; a full 200 is marked truncated. Refresh starts again at the first limit. Action runs reads neither page-size setting.

Both configured page-size bindings are read and validated even if a higher-priority size wins. A setting that is read still requires approval, and an invalid value still stops the run with `invalid_params`. An explicit value for a bound parameter bypasses that parameter's setting under the normal binding rules; use `page_size` for the panel override.

Issues can relate keys in the original GitHub issue title to Jira issues when the space sets both `jira.project` (an uppercase project key such as `PROJ`) and `jira.site` (a plain DNS hostname such as `example.atlassian.net`, not a URL). Only distinct keys for that project are linked, up to 32 in title order. No body is fetched. Missing or semantically invalid strings mean no links; a value of the wrong type is an `invalid_params` error. These settings still need approval if read, even if they produce no links. Pull requests and Action runs do not read them.

## Manual install and source reference

You need `gh` installed and signed in on each host whose spaces show these panels: run `gh auth status` there. The daemon runs `gh` with only `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, `LANG` and `HOME`, so `gh` uses the credentials it stored under your home folder or in the keychain, not a `GH_TOKEN` from your shell.

### 1. Add the allowlist entries

Add these entries to the `cli` list of the host's `settings.json` (in the folder of the daemon's `daemon.json`, usually `~/.config/combine/settings.json`). Before approval, change each `program` to the actual absolute path of `gh` on that host. Run `which gh` to find it: the example uses `/opt/homebrew/bin/gh` (Apple silicon with Homebrew); an Intel Mac may use `/usr/local/bin/gh`. The selection panels use the verified version above.

The default entries are `github-issues`, `github-prs` and `github-runs` for the tables. Issue detail, Pull request detail, Checks and Diff use `github-issue-detail`, `github-pr-detail`, `github-pr-checks` and `github-pr-diff` respectively; Pull request detail and Diff also use `github-pr-review` for the reviews and review threads, and show the rest without it; Diff uses `github-pr-files` for a pull request whose whole diff can't be had (see Large pull requests); Branch reviews uses `github-branch-pr` and `github-pr-review`. No panel uses `github-file`: the daemon calls it for a permalink in a Markdown panel (see Lines below a permalink). The `-repo` entries are needed only when a table names a repository, the `-assigned` entries only for an `@me` or login assignee, and the `-unassigned` entries only for `none`. A panel whose entry is missing or unapproved fails with `not_approved`, and the others keep working.

```json
{
  "version": 1,
  "cli": [
    {
      "label": "github-issues",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,labels,assignees,updatedAt,url"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,labels,assignees,updatedAt,url",
               "--repo", "{repo}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-assigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,labels,assignees,updatedAt,url",
               "--assignee", "{assignee}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-assigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,labels,assignees,updatedAt,url",
               "--assignee", "{assignee}",
               "--repo", "{repo}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" },
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-unassigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,labels,assignees,updatedAt,url",
               "--search", "no:assignee"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-issues-unassigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,labels,assignees,updatedAt,url",
               "--search", "no:assignee",
               "--repo", "{repo}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,author,assignees,isDraft,reviewDecision,statusCheckRollup,headRefName,baseRefName,updatedAt,url"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,author,assignees,isDraft,reviewDecision,statusCheckRollup,headRefName,baseRefName,updatedAt,url",
               "--repo", "{repo}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-assigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,author,assignees,isDraft,reviewDecision,statusCheckRollup,headRefName,baseRefName,updatedAt,url",
               "--assignee", "{assignee}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-assigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,author,assignees,isDraft,reviewDecision,statusCheckRollup,headRefName,baseRefName,updatedAt,url",
               "--assignee", "{assignee}",
               "--repo", "{repo}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
        "assignee": { "type": "string", "pattern": "@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}" },
        "repo": { "type": "string", "pattern": "[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-unassigned",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,author,assignees,isDraft,reviewDecision,statusCheckRollup,headRefName,baseRefName,updatedAt,url",
               "--search", "no:assignee"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 }
      },
      "output": "json",
      "timeout_ms": 8000
    },
    {
      "label": "github-prs-unassigned-repo",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "list", "--state", "open", "--limit", "{limit}",
               "--json", "number,title,state,author,assignees,isDraft,reviewDecision,statusCheckRollup,headRefName,baseRefName,updatedAt,url",
               "--search", "no:assignee",
               "--repo", "{repo}"],
      "slots": {
        "limit": { "type": "integer", "min": 1, "max": 200 },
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
    },
    {
      "label": "github-issue-detail",
      "program": "/opt/homebrew/bin/gh",
      "args": ["issue", "view", "{number}", "--json", "number,title,state,assignees,labels,updatedAt,url,body,comments", "--repo", "{repo}"],
      "slots": {
        "number": { "type": "integer", "min": 1, "max": 2147483647 },
        "repo": {
          "type": "string",
          "pattern": "github\\.com/[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})"
        }
      },
      "output": "json",
      "timeout_ms": 8000,
      "ttl_ms": 0
    },
    {
      "label": "github-pr-detail",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "view", "{number}", "--json", "number,title,state,isDraft,author,url,headRefName,baseRefName,updatedAt,assignees,reviewDecision,statusCheckRollup,additions,deletions,body,comments", "--repo", "{repo}"],
      "slots": {
        "number": { "type": "integer", "min": 1, "max": 2147483647 },
        "repo": {
          "type": "string",
          "pattern": "github\\.com/[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})"
        }
      },
      "output": "json",
      "timeout_ms": 8000,
      "ttl_ms": 0
    },
    {
      "label": "github-pr-checks",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "checks", "{number}", "--json", "name,state,link,startedAt,completedAt,bucket", "--repo", "{repo}"],
      "slots": {
        "number": { "type": "integer", "min": 1, "max": 2147483647 },
        "repo": {
          "type": "string",
          "pattern": "github\\.com/[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})"
        }
      },
      "output": "json",
      "timeout_ms": 8000,
      "ttl_ms": 0
    },
    {
      "label": "github-pr-diff",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "diff", "{number}", "--color", "never", "--repo", "{repo}"],
      "slots": {
        "number": { "type": "integer", "min": 1, "max": 2147483647 },
        "repo": {
          "type": "string",
          "pattern": "github\\.com/[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})"
        }
      },
      "output": "text",
      "timeout_ms": 8000,
      "ttl_ms": 0
    },
    {
      "label": "github-pr-files",
      "program": "/opt/homebrew/bin/gh",
      "args": ["api", "--hostname", "github.com", "--method", "GET", "{path}"],
      "slots": {
        "path": {
          "type": "string",
          "pattern": "repos/[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})/pulls/[1-9][0-9]{0,9}/files\\?per_page=(10|50)&page=[1-9][0-9]{0,2}"
        }
      },
      "output": "json",
      "timeout_ms": 5000,
      "ttl_ms": 0
    },
    {
      "label": "github-pr-review",
      "program": "/opt/homebrew/bin/gh",
      "args": ["api", "graphql", "--hostname", "github.com",
               "-f", "query=query($owner: String!, $name: String!, $number: Int!, $threads: Int!, $reviews: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { url reviews(last: $reviews) { totalCount nodes { state body submittedAt url author { login } comments { totalCount } } } reviewThreads(last: $threads) { totalCount nodes { id isResolved isOutdated subjectType path line startLine originalLine originalStartLine diffSide startDiffSide first: comments(first: 1) { totalCount nodes { id url diffHunk body createdAt state isMinimized author { login } } } latest: comments(last: 9) { nodes { id url body createdAt state isMinimized author { login } } } } } } } }",
               "-f", "{owner}", "-f", "{name}", "-F", "{number}", "-F", "{threads}", "-F", "{reviews}"],
      "slots": {
        "owner": { "type": "string", "pattern": "owner=[A-Za-z0-9][A-Za-z0-9-]{0,38}" },
        "name": { "type": "string", "pattern": "name=([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})" },
        "number": { "type": "string", "pattern": "number=[1-9][0-9]{0,9}" },
        "threads": { "type": "one_of", "values": ["threads=0", "threads=30", "threads=100"] },
        "reviews": { "type": "one_of", "values": ["reviews=0", "reviews=50"] }
      },
      "output": "json",
      "timeout_ms": 4000,
      "ttl_ms": 0
    },
    {
      "label": "github-branch-pr",
      "program": "/opt/homebrew/bin/gh",
      "args": ["pr", "status", "--json", "number,url,state"],
      "slots": {},
      "output": "json",
      "timeout_ms": 4000,
      "ttl_ms": 0
    },
    {
      "label": "github-file",
      "program": "/opt/homebrew/bin/gh",
      "args": [
        "api",
        "graphql",
        "--hostname",
        "github.com",
        "-f",
        "query=query($owner: String!, $name: String!, $oid: GitObjectID!, $path: String!) { repository(owner: $owner, name: $name, followRenames: false) { object(oid: $oid) { ... on Commit { file(path: $path) { object { ... on Blob { text byteSize isBinary isTruncated } } } } } } }",
        "-f",
        "{owner}",
        "-f",
        "{name}",
        "-f",
        "{oid}",
        "-f",
        "{path}"
      ],
      "slots": {
        "owner": {
          "type": "string",
          "pattern": "owner=[A-Za-z0-9][A-Za-z0-9-]{0,38}"
        },
        "name": {
          "type": "string",
          "pattern": "name=([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})"
        },
        "oid": {
          "type": "string",
          "pattern": "oid=[0-9a-f]{40}"
        },
        "path": {
          "type": "string",
          "pattern": "path=[^/\\x00-\\x1f\\x7f][^\\x00-\\x1f\\x7f]*"
        }
      },
      "output": "json",
      "timeout_ms": 8000,
      "ttl_ms": 3600000
    }
  ]
}
```

For a fresh install, add these twenty-two entries to the file's `cli` list and keep the rest of the file. On upgrade, merge by label instead of appending the block. Each label may appear only once: duplicates make the file invalid. The daemon then keeps its last good allowlist (empty at start) and `combine approvals` refuses the file. The labels must be exactly these: the plugin's `capabilities` name them, and a loader can call no other.

### 2. Approve the entries

In your own terminal on that host, approve each entry. Each command shows the entry's definition and asks `Approve? [y/N]`:

```sh
combine approvals approve github-issues
combine approvals approve github-prs
combine approvals approve github-runs
combine approvals approve github-issue-detail
combine approvals approve github-pr-detail
combine approvals approve github-pr-checks
combine approvals approve github-pr-diff
combine approvals approve github-pr-files
combine approvals approve github-pr-review
combine approvals approve github-branch-pr
# for the lines below permalinks to commits the project does not have:
combine approvals approve github-file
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

Only the host owner can approve a CLI source's actual definition hash. Installing the plugin, placing a panel, or approving its execution manifest does not approve the source.

### 3. Install the plugin

From a checkout of this repository:

```sh
combine plugin install plugins/github
```

It shows every file with its SHA-256, the eight panel types and the twenty-two CLI capabilities, then asks `Approve? [y/N]`. Add `--project <path>` to install it for one project only, and `--config <daemon.json>` when the daemon uses another config. Installing again after the files change shows what changed and asks again.

### 4. Add the panels

In the app, open the panel picker (or the tile chooser's Plugin option) and pick **Issues**, **Pull requests**, **Action runs**, **Issue detail**, **Pull request detail**, **Checks** or **Diff** under `github`. There is no form: the list and run parameters are optional and the selection panels have none.

Placing a panel from the picker approves its new execution manifest only when every space setting value it reads is one you have approved. Absent settings don't count; configured settings that lose page-size precedence or produce no Jira links still count. Otherwise the panel is untrusted until you approve its execution manifest: use **Review and approve** in its header, or `combine trust list` and `combine trust approve <manifest hash>` in your terminal. This does not approve CLI entries.

## Lines below a permalink

In a Markdown panel, a link to lines of a file at a full commit ID, alone in its paragraph or list item, shows those lines below it. A commit the project has is read from its own repository. For any other, the daemon calls `github-file`, one read-only GraphQL query with fixed words, and only once you have approved it: the box's **Review sources** button shows what it runs. The daemon calls the entry only while its program is `gh`, wherever it is installed, and its arguments and slots are exactly those the plugin ships, so an entry edited in any of them leaves the box asking for approval.

Whoever writes a Markdown panel or a followed file chooses which file is read: with the source approved, any file on github.com that the host's `gh` login can read can appear in your window. It goes nowhere else.

## Upgrading the starter

After upgrading Combine, rerun `combine plugin setup github`. With GitHub 2.5.0, update a pin in `.workspace/plugins.lock.json` to the release and actual hash shown by setup if the space uses this host install. Same-major panel references stay valid; approve changed execution manifests at first use.

2.5.0 adds one source, `github-pr-files`, and changes none of the other twenty-one, so their approvals stay valid: setup asks for the new one only. It needs the Combine daemon it ships with, since an older one refuses a file that links to its changes.

2.4.0 adds one source, `github-file`, and changes none of the other twenty, so their approvals stay valid.

2.3.0 adds two sources, `github-pr-review` and `github-branch-pr`, and changes none of the other eighteen, so their approvals stay valid: setup asks for the new ones only. It needs a daemon that knows review threads, since an older one refuses a diff with them. Setup installs the matching release; take care only when you install this folder by hand.

## Historical: upgrading from 2.1.0 to 2.2.0

1. Merge `github-pr-detail`, `github-pr-checks` and `github-pr-diff` by label into the host's `settings.json`. Use the actual absolute path to `gh` (the export behavior above is for 2.106.1). Keep all fifteen existing definitions and their approvals. Approve each new definition in your own terminal on that host with `combine approvals approve <label>`.
2. Reinstall with `combine plugin install plugins/github` in the same scope. Existing `github@2/...` references and panel layouts stay valid. If `.workspace/plugins.lock.json` pins `github`, set `release` to `2.2.0` and `hash` to the actual installed hash. A stale pin fails with `lockfile_mismatch`, without fallback.
3. Approve the new execution manifests with **Review and approve** or `combine trust approve <manifest hash>`, including for existing Action runs: the plugin hash changed even for panels whose code did not. Add the new panels from the picker.

For a direct upgrade from an older version, also merge the definitions called out in the historical steps below; reinstall and update the pin to 2.2.0 only once.

## Historical: upgrading from 2.0.0 to 2.1.0

1. Merge just `github-issue-detail` by label into the host's `settings.json`, with the actual absolute path to `gh 2.106.1`. Keep the other fourteen definitions and their approvals. In your own terminal on that host, run `combine approvals approve github-issue-detail` and review the definition and hash before confirming.
2. Reinstall with `combine plugin install plugins/github` in the same host or project scope. Existing `github@2/...` references stay valid. If `.workspace/plugins.lock.json` pins `github`, update its `release` to `2.1.0` and its `hash` to the actual installed hash. A stale pin fails with `lockfile_mismatch`, without fallback.
3. Approve the new execution manifests for existing panels, including Action runs, with **Review and approve** or `combine trust approve <manifest hash>`. The plugin hash changed even for panels whose loader did not. Add **Issue detail** from the picker.

## Historical: upgrading to 2.0.0

The 2.0.0 upgrade merged its fourteen CLI definitions by label into the host's `settings.json`, preserving unrelated entries. This table describes that upgrade; when installing 2.1.0 from an older release, apply the same changes to those fourteen definitions and add and approve `github-issue-detail` separately.

| Labels | From 1.0.0 | From 1.1.x |
| --- | --- | --- |
| `github-issues`, `github-issues-repo` | Replace | Replace |
| `github-issues-assigned`, `github-issues-assigned-repo` | Add | Replace |
| `github-issues-unassigned`, `github-issues-unassigned-repo` | Add | Replace |
| `github-prs`, `github-prs-repo` | Replace | Replace |
| `github-prs-assigned`, `github-prs-assigned-repo` | Add | Replace |
| `github-prs-unassigned`, `github-prs-unassigned-repo` | Add | Replace |
| `github-runs`, `github-runs-repo` | Keep | Keep |

The owner approved changed or new entries with `combine approvals approve <label>`. Replaced entries with an old approval were `changed` and new entries were `pending` until approved. Both Action runs definitions kept their approvals.

After reinstalling, without a matching major-1 install, existing `github@1/...` panels, including Action runs, reported `plugin_wrong_major`. The owner re-placed them individually from the picker as `github@2/...`, without rewriting panel files. Each needed its new execution manifest approved, independently of CLI entry approvals.

Pins in `.workspace/plugins.lock.json` had to name the installed 2.0.0 release and hash. For 2.1.0 use the actual installed release and hash as above.

### Historical: 1.0.0 → 1.1.0

The 1.1.0 upgrade kept `github-issues`, `github-issues-repo`, `github-runs` and `github-runs-repo`; it replaced `github-prs` and `github-prs-repo` to request assignees and added the eight filtered `-assigned` and `-unassigned` forms (with and without `-repo`).

## When gh fails

When a `gh` call fails, the loader reports one error with no records. The panel header shows the error's code and message in the daemon's summary, for example `the loader returned no records and 1 error; the first is auth_required: gh isn't signed in to GitHub on this host: run gh auth login (the command exited with status 4)`. `run_loader` can show the full error, including its CLI label. This is not a successful empty page: the panel keeps the last good draw, and a failed Load more leaves that cursor available to retry.

| Code | Cause |
| --- | --- |
| `auth_required` | `gh` isn't signed in on this host (it exited with status 4): run `gh auth login`. |
| `source_failed` | `gh` couldn't be started (check `program`), the entry refused the repo, assignee or limit, or `gh` failed or returned unusable data. Check the token, repository and assignee login. |
| `source_timeout` | `gh` took longer than `timeout_ms`. |
| `rate_limited` | The call failed recently and waits out its backoff (10 s, doubling up to 10 min). |

Diff doesn't fail when only `gh pr diff` does: see Large pull requests. If only `github-pr-review` fails or isn't approved, Diff and Pull request detail keep their records and add its error, which the panel shows as a note.

Any other panel whose entry isn't approved fails with the run code `not_approved` instead, and its header says the loader called a CLI source that isn't approved on this host.
