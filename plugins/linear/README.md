# Linear plugin for Combine

On the host that will run the panels, run `combine plugin setup linear` from your terminal. Review the bundled release and its Linear MCP server and three tools. Give the daemon a Linear API key in `LINEAR_API_KEY` separately; setup does not read or store it. Set `linear.workspace` and `linear.team` in the space before placing panels and reviewing their first-use approvals.

**Linear issues** (`linear@1/issue-list`) shows a team's issues in the same issue-list View as GitHub and Jira. **Linear issue detail** (`linear@1/issue-detail`) follows the selected issue and shows its description and comments in the same detail View as GitHub. Place the panels independently.

## Manual install and source reference

1. Give the `combined` process a Linear API key in its environment. Prefer a read-only, team-restricted key. In the host's `settings.json` (next to `daemon.json`), add this definition to `mcp.servers`, preserving any other entries:

   ```json
   {"label":"linear","transport":"http","url":"https://mcp.linear.app/mcp","bearer_env":"LINEAR_API_KEY","timeout_ms":8000,"ttl_ms":0}
   ```

   This is the official Streamable HTTP `/mcp` endpoint. Put the variable **name** in the host definition, not the key itself. The panel does not read the environment, choose the URL or see the bearer.
2. Approve the server definition and then the exact list tool:

   ```sh
   combine approvals mcp approve linear
   combine approvals mcp approve-tool linear list_issues
   ```

   For detail, approve these tools separately:

   ```sh
   combine approvals mcp approve-tool linear get_issue
   combine approvals mcp approve-tool linear list_comments
   ```

   The definition hash binds the URL, bearer variable name, timeout and TTL, not the variable's value. Changing the definition requires server approval again and clears its tool grants. Both execution manifests declare all three tools, but declarations and read-only hints are not grants. The list needs only `list_issues`; detail needs only `get_issue` and `list_comments`.
3. From a checkout, run `combine plugin install plugins/linear` and review the install. Set the workspace and team as below, then choose **Linear issues** or **Linear issue detail** in the panel picker. If a panel is untrusted, choose **Review and approve** in its header, or use `combine trust list` and `combine trust approve <manifest hash>`.

   Installing plugin bytes, approving a panel's execution manifest and its space-setting values, and approving the MCP definition and tool are separate decisions. A new or changed setting value read by the panel may require approval even if it loses page-size precedence. Reinstalling changed plugin files also changes the execution manifest.

After upgrading Combine, rerun `combine plugin setup linear`. Version 1.0.1 reviews the change from the old 2250 ms definition to 8000 ms if you used the old value; the two detail calls still share one loader run budget. Update an applicable project pin to the release and actual hash shown by setup, and review changed execution manifests separately.

## Workspace, team and page size

In the space's `.workspace/settings.json`, set the workspace slug from issue URLs and the team key from issue identifiers:

```json
{"version":1,"settings":{"linear.workspace":"acme","linear.team":"ENG","linear.page_size":20}}
```

`workspace` and `team` are required on both panels. The slug is 1–63 ASCII letters, digits or hyphens, starting and ending with a letter or digit. The team key is 1–16 ASCII letters, digits or underscores, starting with a letter. A panel's explicit parameter overrides only that parameter's binding. Workspace is compared lowercase and team uppercase. Only the list sends the team to Linear; workspace is never a tool argument. The bearer determines the provider workspace; every returned issue must match the configured workspace and team, and an empty list cannot confirm either. The issue key in `id` must match the issue URL and is used in the panel's `Ref`; the separate `uuid` must be valid and is also checked for duplicates in list snapshots.

The list uses the first available size: explicit `page_size`, `linear_page_size` (bound to `linear.page_size`), `shared_page_size` (bound to `paging.page_size`), or 20. All supplied sizes must be integers from 1 to 200, even when unused. The effective provider limit is at most 20.

The panel loads initially and on input changes or a manual refresh. **Load more** replays from the start with the same limit and replaces the previous list with the current snapshot, up to three provider pages (60 issues). A refresh starts again at page one. If the third page has a valid continuation, the list is marked truncated. A malformed reply fails the entire read; a failed Load more keeps the last good list and lets you retry. `ttl_ms:0` disables completed-result caching but not in-flight sharing or backoff.

## Issue detail

Select an issue in **Linear issues** to open its detail. The panel follows the held selection, including on restore. An unset, cleared or incompatible selection does not call Linear. For a matching selection, `get_issue` must return the selected issue before `list_comments` runs. A malformed reply or failed comments fetch fails the whole detail read.

The panel shows up to 20 comments from one source page of up to 100, in source order. It never follows a comment cursor. A terminal page proves its count, so the panel shows **All comments shown** when all comments fit, or the exact count when some were left out. A continuing page must provide a valid cursor and a total greater than the number fetched. If a valid continuing page omits the total, the loader reports how many comments it fetched as a lower bound (for example, **Linear has more than 100 comments and did not report a total**) and keeps the previous detail if there is one. Until [#368](https://github.com/SquashMerge/combine/issues/368) adds explicit coverage, publishing the incomplete page would make the shared View say **All comments shown**.

## Verification and evidence

**Observed live on 2026-12-15 with a read-only key and Linear MCP 1.0.2:** the calls returned JSON in text content without `structuredContent`. Both `list_issues` and `get_issue` returned the issue key in `id`, a separate `uuid`, and no `identifier`. The check also confirmed the Linear issue URL, `statusType`, `{value,name}` priority, millisecond UTC timestamps, and list paging metadata with no cursor on a terminal page. Team keys were accepted case-insensitively; an unknown team returned an empty list. An assigned issue had an `assignee` display-name string and a separate `assigneeId` UUID; `assignee` was absent on unassigned issues. `labels` was an array of name strings. Empty and nonempty terminal `list_comments` replies returned `comments` and `hasNextPage` without `totalCount`. Comment objects had the `author.name`, `createdAt` and `body` fields the loader uses. The panel displays comments in the flat source order, including any entries with `parentId`.

The tests use synthetic data through an HTTPS stand-in. The live checks did not cover multi-page comment responses or verify whether they include `totalCount`. `structuredContent` support is also tested synthetically. The earlier [Linear MCP spike](../../docs/m4-m0-linear-mcp.md) established the bearer route.
