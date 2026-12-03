# M4-M0 spike: Linear's official MCP server

The spike for issue #222, run on 2026-12-03. The result is **go**. Linear's official server is a remote streamable HTTP server at `https://mcp.linear.app/mcp`. Linear documents that it takes a Linear API key or an OAuth access token as `Authorization: Bearer <token>`, as well as interactive OAuth. So Combine can reach it through M4's supported route: HTTP with a bearer token from an env var named in the approved definition (owner decision 4, #214). M4-LN1 #241 stays in M4.

- **Method:** read only, from public sources. There is no Linear account, so nothing was authenticated and no `tools/call` was made. The probes were plain HTTP requests with no credentials, plus one request with the literal placeholder `Bearer invalid` to see the rejection. No user data was sent anywhere.
- **Sources:** Linear's docs and changelog, the official MCP registry, Linear's GitHub organisation, Linear's GraphQL schema, and three third-party captures of the live server's `tools/list` (see Sources).
- **Evidence labels:** every answer below says which kind of evidence it rests on.
  - **Documented** means Linear's own docs, schema or registry entry say it.
  - **Observed** means this spike's probe saw it.
  - **Third-party** means someone else's published capture of the live server shows it. Combine hasn't checked it.
  - **Inferred** means a conclusion drawn from the other kinds.

## Answers

| Question | Answer | Evidence |
| --- | --- | --- |
| 1. Transport | Streamable HTTP at `https://mcp.linear.app/mcp`, read-write. A read-only endpoint, `https://mcp.linear.app/mcp/readonly`, "only ever exposes read tools". The SSE endpoint `/sse` is deprecated and now answers 404. Linear publishes no stdio package. | Documented (docs, changelog 2026-02-05, registry `app.linear/linear` 1.0.2); observed (the 401s and the `/sse` 404) |
| 2. Auth | Interactive OAuth 2.1 with dynamic client registration, **and** "OAuth token and API keys directly in the `Authorization: Bearer <yourtoken>` header". API keys can be limited to the `Read` permission and to particular teams. | Documented (MCP FAQ, API and Webhooks page); observed (metadata: `bearer_methods_supported: ["header"]`; a 401 with `WWW-Authenticate: Bearer`); third-party (a personal API key sent as a bearer worked live) |
| 3. Tools | `list_issues`, `get_issue` (`id`, required) and `list_comments` (`issueId`). `list_issues` filters by `assignee` (`"me"`, or `null` for unassigned), `team`, `state` (a state type, name or ID), `priority`, `label`, `project`, `cycle`, `updatedAt` and more. | Third-party (two captures of the live `tools/list`, July 2026); the names are also in Linear's gemini plugin skill and third-party catalogues |
| 4. Output shape | The payload is JSON: the issue list is `{ issues: [...], hasNextPage, cursor }`. The current wire envelope is not known: text content, `structuredContent`, or both. No tool declares an `outputSchema`, but MCP lets a server send `structuredContent` without one, next to text. LN1's first live check settles the envelope. | Third-party (the July 2026 capture confirms the payload; its capture code accepts either envelope, so it doesn't show which one came back; in November 2025 Fiberplane saw JSON inside a text item) |
| 5. Pagination | Cursor based. Input: `limit` (default 50, maximum 250), `cursor` ("Next page cursor"), `orderBy` (`createdAt` or `updatedAt`, default `updatedAt`). Output: `hasNextPage` and `cursor`. | Third-party (schemas and captured output); documented in general terms ("List results are paged", Linear's gemini plugin skill) |
| 6. Fields | `updatedAt`: yes. The state type: yes, as `statusType`, with the state name in `status`. Priority: yes, as `priority: { value, name }`. One caveat: the captured list item has no `identifier` (such as `ENG-123`) and no assignee field. | Third-party (a captured `list_issues` shape); documented (the state type values and the priority scale) |

## 1. Transport

**Documented.**
- The docs' setup section says: "Our MCP server uses Streamable HTTP as the primary transport, accessible at the following address." The address for read-write access is `https://mcp.linear.app/mcp`.
- The docs give three ways to get read-only access. One of them is `https://mcp.linear.app/mcp/readonly`, "which only ever exposes read tools".
- The server "follows the authenticated remote MCP spec" (2025-03-26) and "is centrally hosted and managed".
- The SSE endpoint `https://mcp.linear.app/sse` "is a deprecated fallback for clients that do not support Streamable HTTP". The changelog of 2026-02-05 says "Linear MCP is fully removing SSE support", with errors rolled out over two months.
- For clients without remote MCP support, the docs suggest the third-party `mcp-remote` bridge: `npx -y mcp-remote https://mcp.linear.app/mcp`. That bridge is the only stdio route. Owner decision 4 rules it out, and Linear ships no stdio server of its own.
- The official registry entry, `app.linear/linear` version 1.0.2, lists two `streamable-http` remotes (`/mcp` and `/mcp/readonly`) and no packages.
- Linear's own plugins (`linear/gemini-plugin`, `linear/cursor-plugin`, `linear/antigravity-plugin`) all point at `https://mcp.linear.app/mcp` as an `http` server.

**Observed** on 2026-12-03:
- `POST /mcp` and `POST /mcp/readonly` with an `initialize` body and no credentials both answer `401`, with an empty body.
- A `GET /mcp` with `Accept: text/event-stream` also answers `401`.
- `GET /sse` answers `404 Not Found`. So SSE is gone, not just deprecated.

**Inferred.**
- Combine's HTTP MCP client must speak streamable HTTP. It must send `Accept: application/json, text/event-stream` and handle either a JSON or an SSE response to a POST, because the spec lets the server choose.
- Which one Linear sends, and whether it issues an `Mcp-Session-Id`, could not be seen without a token. M4-M2 #224 should handle both cases anyway.

## 2. Auth

**Documented** in [the MCP page](https://linear.app/docs/mcp), setup and FAQ:
- "The interactive setup flow uses OAuth 2.1 with dynamic client registration. You can also authenticate directly with a bearer token or Linear API key — see the FAQ for details."
- The FAQ entry "Can I authenticate with my own API keys or OAuth access tokens?" answers: "The MCP server supports passing OAuth token and API keys directly in the `Authorization: Bearer <yourtoken>` header instead of using the interactive authentication flow. You can use this to interact with the MCP server as an `app` user, provide read-only access through a restricted API key, or integrate with an existing Linear OAuth application without an extra authentication hop."
- The same entry adds: "For an alternative read-only approach with your own API key, create a Linear API key with only the `Read` permission enabled."
- The [API and Webhooks](https://linear.app/docs/api-and-webhooks) page covers creating keys. Personal API keys are created in Settings > Account > Security & Access. Each one can have full access or be restricted to "Read, Write, Admin, Create issues, Create comments", and "You can also limit an API key's access to specific teams". Workspace admins decide whether members may create keys.
- Two header forms differ, and the difference matters:
  - Linear's GraphQL API takes a personal key as `Authorization: <API_KEY>` with no `Bearer` ([GraphQL docs](https://linear.app/developers/graphql)).
  - The MCP server documents `Authorization: Bearer <key>`.
  - Combine's definition should send the `Bearer` form, the one the MCP docs give.
- Expiry: "If the MCP server returns HTTP `401` with `error="invalid_token"` in the `WWW-Authenticate` header, the token is no longer valid." Combine can map that to its auth error.

**Observed.** The OAuth metadata needed no credentials.

`GET https://mcp.linear.app/.well-known/oauth-protected-resource/mcp` answered 200:

```json
{"resource":"https://mcp.linear.app/mcp","authorization_servers":["https://mcp.linear.app"],"scopes_supported":["read","write"],"bearer_methods_supported":["header"]}
```

- `/.well-known/oauth-protected-resource` (the root) is the same, with `resource` `https://mcp.linear.app`.
- `/.well-known/oauth-protected-resource/mcp/readonly` is the same, with `scopes_supported: ["read"]`.

`GET https://mcp.linear.app/.well-known/oauth-authorization-server` answered 200 with these fields:
- `registration_endpoint`: `https://mcp.linear.app/register`. This is dynamic client registration.
- `client_id_metadata_document_supported`: `true`.
- `code_challenge_methods_supported`: `["S256"]`.
- `grant_types_supported`: `authorization_code`, `refresh_token`, and `urn:ietf:params:oauth:grant-type:jwt-bearer`.
- `token_endpoint_auth_methods_supported`: `client_secret_basic`, `client_secret_post` and `none`.
- `scopes_supported`: `read`, `write`, `openid` and `email`.

Responses to MCP requests:
- An unauthenticated `POST /mcp` answered `401` with this header:

  ```
  www-authenticate: Bearer realm="OAuth", resource_metadata="https://mcp.linear.app/.well-known/oauth-protected-resource/mcp", scope="read write"
  ```

  `/mcp/readonly` answers the same, with its own `resource_metadata`. It also says `scope="read write"`, though its metadata lists only `read`.
- `POST /mcp` with the placeholder `Authorization: Bearer invalid` answered `401`, with the body `{"error":"invalid_token","error_description":"Invalid access token"}`. The header gained `error="invalid_token"`. So the server reads a bearer header and checks it as a token, as the FAQ says.

**Third-party.** Chain-React's live-run narrative is `docs/providers/linear/live-capture-evidence.md` in `Chain-React-Org/chainreact-app`, at 8d6961b (2026-07-23). It has two runs against `https://mcp.linear.app/mcp`, both dated 2026-07-23.
- The CS-6C run used a bearer from an env var, `MCP_IMPORT_BEARER`, and reports "server reachable; bearer valid".
- In that run, `save_issue` and `save_comment` were refused: "the connected token lacks write permission". The doc's fix is to "re-mint `MCP_IMPORT_BEARER` with **Read & write** scope in Linear (Settings → API)".
- The CS-6D run used the re-made Read & write bearer, and the writes went through.
- The narrative calls the credential "the dev PAT (`MCP_IMPORT_BEARER`), a different credential path than the app's OAuth integration". So the bearer was a personal API key, and its permissions limited what it could do, as Linear's docs describe.

The earlier revision, b063b69, confirms an authenticated read but doesn't say what kind of credential was used.

**Inferred.** The bearer route needs no browser, no redirect listener and no token store in the daemon. That fits M4's rules, which allow no OAuth in the daemon and no listening port.

Three things are still unseen:
- whether `/mcp/readonly` accepts an API key too (the docs don't say otherwise, and its metadata advertises header bearers);
- how a team-restricted key filters results;
- the rate limits.

## 3. Tool names and inputs

**Documented.**
- Linear's docs name no tools. They say only that there are tools "for finding, creating, and updating objects in Linear like issues, projects, and comments".
- Linear's own `linear-workspace` skill is in `linear/gemini-plugin`, at `skills/linear-workspace/SKILL.md`. It says "The Linear MCP server's tool descriptions and input schemas are the source of truth for tool names, parameters, and behavior. They change as Linear adds tools."
- The same skill says that list results are paged, and that "Getting an issue does not return its discussion. Read its comments separately."

**Third-party.** The schemas below are from two independent captures of the live server's `tools/list`:
- `Chain-React-Org/chainreact-app`, `integrations/linear/mcp-snapshot.json`, captured 2026-07-23 from `https://mcp.linear.app/mcp`, 52 tools;
- `henrikkvamme/linear-axi`, `docs/official-linear-mcp-tools.json`, observed 2026-07-20, 47 tools.

The two snapshots agree on all three tools' `inputSchema`s. The tool descriptions of `list_issues` and `get_issue` differ slightly: the later one adds a mention of Triage Intelligence. Only `list_issues` also has a captured result in Chain-React's evidence file. Its schema hash there, `f2ec4a94…`, matches the snapshot. Glama's schema changelog for the connector shows the same `list_comments` parent parameters arriving on 2026-05-14 and 2026-07-08, and `release` on `list_issues` on 2026-06-29. All three tools are annotated `readOnlyHint: true`, and every schema sets `additionalProperties: false`.

**`list_issues`**, "List issues in the user's Linear workspace … For my issues, use "me" as the assignee. Use "null" for no assignee." Every input is optional.

| Input | Type | Description (as captured) |
| --- | --- | --- |
| `limit` | number, maximum 250, default 50 | "Max results (default 50, max 250)" |
| `cursor` | string | "Next page cursor" |
| `orderBy` | `createdAt` \| `updatedAt`, default `updatedAt` | "Sort: createdAt \| updatedAt" |
| `query` | string | "Search issue title or description" |
| `team` | string | "Team name or ID" |
| `state` | string | "State type, name, or ID" |
| `assignee` | string or null | "User ID, name, email, or "me"" |
| `priority` | number | "0=None, 1=Urgent, 2=High, 3=Medium, 4=Low" |
| `label`, `project`, `cycle`, `release`, `delegate`, `parentId` | string | name or ID filters |
| `createdAt`, `updatedAt` | string | "Created after" / "Updated after": an ISO-8601 date or duration (`-P1D`) |
| `includeArchived` | boolean, default `true` | "Include archived items" |

**`get_issue`**, "Retrieve detailed information about an issue by ID, including attachments, git branch name, and active Triage Intelligence suggestions when the issue is in triage".

| Input | Type | Description |
| --- | --- | --- |
| `id` | string, required | "Issue ID or identifier (e.g., LIN-123)" |
| `includeRelations` | boolean, default `false` | "Include blocking/related/duplicate relations" |
| `includeCustomerNeeds` | boolean, default `false` | "Include associated customer needs" |
| `includeReleases` | boolean, default `false` | "Include associated releases" |

**`list_comments`**, "List comments on a Linear issue, project, initiative, document, project milestone, or project/initiative status update. Provide exactly one of `issueId`, `projectId`, … For issues, projects, and initiatives this returns both top-level discussion threads and inline description comments."

| Input | Type | Description |
| --- | --- | --- |
| `issueId` | string | "Issue ID or identifier (e.g., LIN-123) (provide exactly one parent)" |
| `limit`, `cursor`, `orderBy` | as for `list_issues` | |
| `projectId`, `initiativeId`, `documentId`, `milestoneId`, `statusUpdateId`, `statusUpdateType` | | the other parents; Combine uses only `issueId` |

Two other read tools matter for LN1.
- `list_issue_statuses` takes a required `team`. Its result, `[{ id, type, name }]`, is in Chain-React's evidence file at 8d6961b, not at b063b69.
- `list_teams` takes no required input.

**The schemas change.** The September 2025 snapshot is `vercel-labs/mcp-to-ai-sdk`, `mcps/mcp.linear.app/sse/`. In it, `list_issues` paged with `before`/`after`, `list_comments` took only `issueId`, and `get_issue` took only `id`. Because `additionalProperties` is `false`, a parameter the server later drops fails the call. The `limit`/`cursor` form has held since then, through July 2026 at least.

## 4. Output shape

The payload is known. The wire envelope that carries it today is not.

**Third-party.**
- Neither July 2026 snapshot has an `outputSchema` on any tool. Chain-React records `"outputSchema": null` for all 52.
- Chain-React's capture code turns either envelope into the same payload. That is `structuredPayload` in `integrations/_shared/mcp/evidence.ts` at b063b69:
  - it returns `structuredContent` when that is an object or an array;
  - otherwise it parses the first text item as JSON.

  So its capture confirms the issue-list payload, `{ issues, hasNextPage, cursor }`, but not which envelope carried it. Its `resultKind: "structured"` covers both.
- Fiberplane analysed the server on 2025-11-04. It saw "a nested structure where the actual content is stringified JSON inside a "text" field", and found that the server didn't use `structuredContent`.

**From the MCP spec.**
- `outputSchema` is optional.
- A server may send `structuredContent` without declaring an `outputSchema`.
- A tool that returns structured content should also return it as serialized JSON in a text item, so the two can appear together.

So a missing `outputSchema` doesn't show that the results are text only.

**Left to LN1.**
- The current authenticated envelope is for LN1's first live check to record: text, `structuredContent`, or both.
- Until that check, the loader should accept either form. It should use `structuredContent` if it is present, and otherwise parse the first text item as JSON, as Chain-React's code does.
- Supporting that needs `ctx.mcp.call` (M4-M2 #224) to hand the loader both `content` and `structuredContent`.

## 5. Pagination

**Third-party.**
- The input side is as in the table above: `limit` (default 50, maximum 250), an opaque `cursor`, and `orderBy`. The default order is `updatedAt`.
- In the captured `list_issues` output, `hasNextPage` and `cursor` sit at the top level, next to `issues`. Chain-React's tool detected the pagination with `cursorField: "cursor"`.
- `list_comments` takes the same `limit`, `cursor` and `orderBy`. Its output shape was not captured.

**Inferred.** This fits SPEC's paging model:
- the next request passes back the `cursor` it was given;
- `hasNextPage: false` ends the list;
- a page is at most 250 issues.

## 6. Fields

**Third-party.** Chain-React's `mcp-evidence.json`, at b063b69, records the type-only shape of a live `list_issues` item. It is scrubbed of values.

```
{ id, title, description, priority: { value, name }, url, gitBranchName,
  createdAt, updatedAt, archivedAt, completedAt, startedAt, canceledAt, dueDate,
  slaStartedAt, slaMediumRiskAt, slaHighRiskAt, slaBreachesAt, slaType,
  status, statusType, labels: [], team, teamId }
```

The capture's own note says "list_issues does NOT return a human `identifier` (e.g. LIN-123) — it has `id` (UUID) + `url`".

- **`updatedAt`: present**, a string. `combine/issue@1`'s required `updated_at` can be filled.
- **The state type: present**, as `statusType`. `status` holds the state's name.
  - The values are documented in Linear's GraphQL schema (`linear/linear`, `packages/sdk/src/schema.graphql`, `WorkflowState.type`): "One of "triage", "backlog", "unstarted", "started", "completed", "canceled", "duplicate"".
  - SPEC's normalization table has no `duplicate` row. LN1 should map it to `Closed`, as SPEC's note on duplicate outcomes implies, and keep it in `native_state`.
- **Priority: present**, as `{ value, name }`.
  - The `list_issues` schema documents the scale: "0=None, 1=Urgent, 2=High, 3=Medium, 4=Low". It maps directly to `combine/issue@1`'s `Urgent`/`High`/`Medium`/`Low`/`None`.
  - `name` can fill `native_priority`.

The captures leave four things open for LN1, and its first live run must confirm them.
- **No `identifier`.** `ref()` for Linear wants the issue key (`ENG-123`) as `id`, with the team in `scope`.
  - Inferred: the key and the workspace slug can be read from `url` (`https://linear.app/<workspace>/issue/<KEY>/<slug>`).
  - `get_issue`'s captured schema accepts an identifier as `id`.
  - Whether its output carries `identifier` was not captured.
- **No assignee in the item.** The captured item shows null fields such as `dueDate`, but no `assignee` key. The likeliest cause is that the issue was unassigned and the server leaves out a null assignee. That is inferred, not confirmed.
- **`get_issue` output.** Not captured. Its description promises attachments and the git branch name.
- **`list_comments` output.** Not captured. `save_comment`'s result was captured in Chain-React's evidence file at 8d6961b, not at b063b69. Its shape is `{ id, body, createdAt, updatedAt, parentId, resolvedAt, quotedText, author: { id, name } }`, and the list items are probably the same. That is inferred.

## Probe commands

Each was run once, with no credentials, from a scratch directory on 2026-12-03. The User-Agent was generic.

```sh
curl -sS -D - https://mcp.linear.app/.well-known/oauth-authorization-server
curl -sS -D - https://mcp.linear.app/.well-known/oauth-protected-resource
curl -sS -D - https://mcp.linear.app/.well-known/oauth-protected-resource/mcp
curl -sS -D - https://mcp.linear.app/.well-known/oauth-protected-resource/mcp/readonly
curl -sS -D - -X POST -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}}' \
  https://mcp.linear.app/mcp          # and /mcp/readonly; then again with -H 'Authorization: Bearer invalid'
curl -sS -D - -H 'Accept: text/event-stream' https://mcp.linear.app/mcp
curl -sS -D - -H 'Accept: text/event-stream' https://mcp.linear.app/sse
```

## Sources

Linear, first party:
- MCP server docs: https://linear.app/docs/mcp, and the Markdown copy https://linear.app/docs/mcp.md (setup and FAQ)
- Changelog, 2026-02-05: https://linear.app/changelog/2026-02-05-linear-mcp-for-product-management
- API keys and permissions: https://linear.app/docs/api-and-webhooks.md and https://linear.app/docs/security-and-access.md
- GraphQL API auth headers: https://linear.app/developers/graphql
- The GraphQL schema (`WorkflowState.type`): https://github.com/linear/linear/blob/master/packages/sdk/src/schema.graphql
- Linear's plugins: https://github.com/linear/gemini-plugin (`.mcp.json`, `skills/linear-workspace/SKILL.md`, at e014d9c), https://github.com/linear/cursor-plugin and https://github.com/linear/antigravity-plugin

The registry:
- https://registry.modelcontextprotocol.io/v0/servers?search=linear (`app.linear/linear` 1.0.0 to 1.0.2)

Third party: captures and analyses of the live server, not checked by Combine:
- https://github.com/Chain-React-Org/chainreact-app, at two revisions:
  - b063b69 (2026-07-23), for the input-schema snapshot, the `list_issues` result shape and the capture code: `integrations/linear/mcp-snapshot.json`, `integrations/linear/mcp-evidence.json` and `integrations/_shared/mcp/evidence.ts`;
  - 8d6961b (2026-07-23), for the personal API key and permission test, the `list_issue_statuses` shape and the `save_comment` shape:
    - https://github.com/Chain-React-Org/chainreact-app/blob/8d6961b53939b3d87a089f4a9202f96906cc3e71/docs/providers/linear/live-capture-evidence.md
    - https://github.com/Chain-React-Org/chainreact-app/blob/8d6961b53939b3d87a089f4a9202f96906cc3e71/integrations/linear/mcp-evidence.json
- The MCP spec on tool results and `structuredContent` (2025-06-18): https://modelcontextprotocol.io/specification/2025-06-18/server/tools#structured-content
- https://github.com/henrikkvamme/linear-axi: `docs/official-linear-mcp-tools.json`, at 5e0fa61 (2026-07-20)
- https://github.com/vercel-labs/mcp-to-ai-sdk: `mcps/mcp.linear.app/sse/` (2025-09-18; an older schema)
- Glama's connector page and its schema changelog: https://glama.ai/mcp/connectors/app.linear/linear
- Fiberplane, "The Linear Team Made a Good MCP" (2025-11-04): https://blog.fiberplane.com/blog/mcp-server-analysis-linear/

## Verdict

**Combine can reach Linear's official MCP server through a supported route: HTTP with a bearer token from an env var.**
- Linear documents that the server at `https://mcp.linear.app/mcp` accepts a Linear API key or an OAuth access token as `Authorization: Bearer <token>`, in place of the OAuth flow.
- The server's metadata advertises header bearers.
- A bearer it doesn't know gets `401 invalid_token`.
- A third party has used a personal API key this way against the live server, and its permissions limited what the key could do (Chain-React at 8d6961b).

The server is not OAuth only, and there is no stdio route (Linear ships no stdio package, and `mcp-remote` is ruled out). So the approved definition for LN1 is an HTTP server with an env-var bearer. As a suggestion:
- the URL `https://mcp.linear.app/mcp/readonly`;
- `Authorization: Bearer ${LINEAR_API_KEY}`;
- a personal key with only the `Read` permission, limited to the teams the panel shows.

**M4-LN1 #241 stays in M4.** The gate in owner decision 4 doesn't trigger, so M4-D2 #243's done check doesn't have to drop to GitHub and Jira only.

LN1 should make its first step a live check with a real read-only key. That check confirms:
- that a key is accepted on `/mcp/readonly`;
- the result envelope: text, `structuredContent`, or both;
- the issue key (no `identifier` in list items);
- the assignee field;
- the `get_issue` and `list_comments` outputs.

LN1 then records the fixtures from that run.
