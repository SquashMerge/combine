# Linear plugin for Combine

**Linear issues** (`linear@1/issue-list`) shows a team's issues in the same issue-list View as GitHub. The issue-detail panel is not part of this install.

## Install and approve access

1. Give the `combined` process a Linear API key in its environment. Prefer a read-only, team-restricted key. In the host's `settings.json` (next to `daemon.json`), add this definition to `mcp.servers`, preserving any other entries:

   ```json
   {"label":"linear","transport":"http","url":"https://mcp.linear.app/mcp","bearer_env":"LINEAR_API_KEY","timeout_ms":2250,"ttl_ms":0}
   ```

   This is the official Streamable HTTP `/mcp` endpoint. Put the variable **name** in the host definition, not the key itself. The panel does not read the environment, choose the URL or see the bearer.
2. Approve the server definition and then the exact list tool:

   ```sh
   combine approvals mcp approve linear
   combine approvals mcp approve-tool linear list_issues
   ```

   The definition hash binds the URL, bearer variable name, timeout and TTL, not the variable's value. Changing the definition requires server approval again and clears its tool grants. The plugin's declaration is not a grant, and no other tool is needed for the list.
3. From a checkout, run `combine plugin install plugins/linear` and review the install. Set the workspace and team as below, then choose **Linear issues** in the panel picker. If the panel is untrusted, choose **Review and approve** in its header, or use `combine trust list` and `combine trust approve <manifest hash>`.

   Installing plugin bytes, approving a panel's execution manifest and its space-setting values, and approving the MCP definition and tool are separate decisions. A new or changed setting value read by the panel may require approval even if it loses page-size precedence. Reinstalling changed plugin files also changes the execution manifest.

## Workspace, team and page size

In the space's `.workspace/settings.json`, set the workspace slug from issue URLs and the team key from issue identifiers:

```json
{"version":1,"settings":{"linear.workspace":"acme","linear.team":"ENG","linear.page_size":20}}
```

`workspace` and `team` are required. The slug is 1–63 ASCII letters, digits or hyphens, starting and ending with a letter or digit. The team key is 1–16 ASCII letters, digits or underscores, starting with a letter. A panel's explicit parameter overrides only that parameter's binding. Workspace is compared lowercase and team uppercase. Only the team is sent to Linear. The bearer determines the provider workspace; every returned issue must match the configured workspace and team, and an empty response cannot confirm either.

The list uses the first available size: explicit `page_size`, `linear_page_size` (bound to `linear.page_size`), `shared_page_size` (bound to `paging.page_size`), or 20. All supplied sizes must be integers from 1 to 200, even when unused. The effective provider limit is at most 20.

The panel loads initially and on input changes or a manual refresh. **Load more** replays from the start with the same limit and replaces the previous list with the current snapshot, up to three provider pages (60 issues). A refresh starts again at page one. If the third page has a valid continuation, the list is marked truncated. A malformed reply fails the entire read; a failed Load more keeps the last good list and lets you retry. `ttl_ms:0` disables completed-result caching but not in-flight sharing or backoff.

## What has been verified

The [Linear MCP spike](../../docs/m4-m0-linear-mcp.md) observed the bearer route, not an authenticated tool response. The list was tested against a synthetic HTTPS stand-in. Team keys as `team` input, key extraction from issue URLs (and matching an optional `identifier`), the response envelope, label strings and assignee display strings are fixture assumptions, not verified live behavior. Unsupported shapes fail visibly rather than appearing as an empty list.
