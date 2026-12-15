// The github plugin's Pull requests panel: first-N open PRs from `gh pr list`.
import { ok, ref } from "@combine/loader";

const PASSING = ["SUCCESS", "NEUTRAL", "SKIPPED"];
const FAILING = ["FAILURE", "ERROR", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE"];

export default function load(ctx) {
  return loadList(ctx, "combine/pull_request@1", "github-prs", "pull", (pr) => ({
    state: stateOf(pr),
    author: authorOf(pr.author),
    head: requiredString(pr.headRefName, "headRefName"),
    base: requiredString(pr.baseRefName, "baseRefName"),
    review: { state: reviewOf(pr.reviewDecision) },
    checks: checksOf(pr.statusCheckRollup),
  }));
}

function stateOf(pr) {
  if (typeof pr.isDraft !== "boolean") throw new Malformed("expected a boolean for isDraft");
  switch (requiredString(pr.state, "state").toUpperCase()) {
    case "OPEN": return pr.isDraft ? "Draft" : "Open";
    case "MERGED": return "Merged";
    case "CLOSED": return "Closed";
    default: throw new Malformed("unknown pull request state");
  }
}

function authorOf(author) {
  if (author == null) return "";
  requireObject(author, "author");
  return cut(optionalString(author.login, "author.login"), 1024);
}

function reviewOf(decision) {
  switch (optionalString(decision, "reviewDecision").toUpperCase()) {
    case "APPROVED": return "Approved";
    case "CHANGES_REQUESTED": return "ChangesRequested";
    case "REVIEW_REQUIRED": return "ReviewRequired";
    default: return "None";
  }
}

function checksOf(rollup) {
  let total = 0;
  let failed = 0;
  let pending = false;
  if (rollup != null) {
    if (!Array.isArray(rollup)) throw new Malformed("expected a list for statusCheckRollup");
    for (const check of rollup) {
      if (check == null) continue;
      requireObject(check, "check");
      const status = optionalString(check.status, "check.status").toUpperCase();
      const conclusion = optionalString(check.conclusion, "check.conclusion").toUpperCase();
      const state = optionalString(check.state, "check.state").toUpperCase();
      const word = status === "COMPLETED" ? conclusion : status || state;
      total += 1;
      if (FAILING.includes(word)) failed += 1;
      else if (!PASSING.includes(word)) pending = true;
    }
  }
  return { state: failed ? "Failing" : pending ? "Pending" : total ? "Passing" : "None", total, failed };
}

// --- The same helpers in both list loaders: a loader may import only
// @combine/loader, so they can't be shared. tests/github_plugin.rs keeps the copies equal.

const LIMIT_MAX = 200;
const TAGS_MAX = 16;
const TAG_BYTES = 64;
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;
const DNS_LABEL = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/;
const ITEM_URL = /^https:\/\/([^/]+)\/([^/]+\/[^/]+)\/(issues|pull)\/([1-9][0-9]*)$/;

async function loadList(ctx, type, base, itemPath, fieldsOf) {
  const params = ctx.params;
  const { label, slots } = entryOf(base, params);
  const sizes = [params.page_size, params.github_page_size, params.shared_page_size]
    .filter((size) => size !== undefined);
  if (sizes.some((size) => !Number.isInteger(size) || size < 1 || size > LIMIT_MAX)) {
    return listError(type, label, "source_failed", "a page size isn't an integer from 1 to 200");
  }
  const size = sizes[0] ?? 20;
  const limit = limitOf(size, ctx.page.cursor);
  if (limit === null) return listError(type, label, "source_failed", "invalid snapshot cursor");
  slots.limit = limit;

  let items;
  try {
    items = await ctx.cli.run(label, slots);
  } catch (error) {
    return failed(type, label, error);
  }
  if (!Array.isArray(items)) return listError(type, label, "source_failed", "gh's output isn't a list");
  if (items.length > limit) return listError(type, label, "source_failed", "gh returned more items than requested");

  const records = [];
  try {
    const scope = slots.repo?.toLowerCase();
    for (const item of items) {
      const identity = itemRef(item, itemPath);
      const first = records[0]?.ref;
      if ((scope !== undefined && scope !== identity.scope) ||
          (first && (first.site !== identity.site || first.scope !== identity.scope))) {
        throw new Malformed("items don't belong to the same requested repository");
      }
      if (typeof item.title !== "string") throw new Malformed("expected a string for title");
      records.push({
        ref: identity,
        title: cut(item.title, 512),
        url: item.url,
        updated_at: requiredString(item.updatedAt, "updatedAt"),
        assignees: tags(item.assignees, "login", "assignees"),
        ...fieldsOf(item),
      });
    }
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return listError(type, label, "source_failed", "gh returned an invalid item: " + error.message);
  }
  const full = records.length === limit;
  return ok(type, records, {
    page: {
      next_cursor: full && limit < LIMIT_MAX ? String(Math.min(limit + size, LIMIT_MAX)) : null,
      truncated: full && limit === LIMIT_MAX,
    },
  });
}

// A later cursor is a canonical first-N limit reachable by repeated growth from size.
function limitOf(size, cursor) {
  if (cursor === null) return size;
  if (!/^[1-9][0-9]{0,2}$/.test(cursor)) return null;
  const limit = Number(cursor);
  return limit > size && limit <= LIMIT_MAX && (limit === LIMIT_MAX || limit % size === 0)
    ? limit
    : null;
}

function entryOf(base, params) {
  const repo = stringParam(params, "repo");
  const assignee = stringParam(params, "assignee");
  const slots = {};
  let label = base;
  if (assignee === "none") {
    label += "-unassigned";
  } else if (assignee !== "") {
    label += "-assigned";
    slots.assignee = assignee;
  }
  if (repo !== "") {
    label += "-repo";
    slots.repo = repo;
  }
  return { label, slots };
}

function stringParam(params, name) {
  return params && typeof params[name] === "string" ? params[name] : "";
}

// A gh failure as the loader contract reports one: no records and one error, so the panel
// shows the failure and keeps its last good result. A refusal of an unapproved entry is thrown
// again: the run then fails with not_approved, which the panel names.
function failed(type, label, error) {
  if (!error || error.name !== "SourceError") throw error;
  if (error.code === "not_approved") throw error;
  const said = typeof error.message === "string" ? error.message : "";
  let code = "source_failed";
  let message;
  if (error.code === "source_timeout") {
    code = "source_timeout";
    message = "gh didn't answer in time";
  } else if (error.code === "rate_limited") {
    code = "rate_limited";
    message = "gh failed recently, so the call waits out its backoff before it runs again";
  } else if (error.code === "bad_args") {
    message = "the repository isn't owner/name, the assignee isn't @me or a GitHub login, or the limit isn't an integer from 1 to 200, so the allowlist entry refused it";
  } else if (said.indexOf("couldn't be started") >= 0) {
    message = "gh couldn't be started: check that the entry's program is where gh is installed on this host";
  } else if (said.endsWith("exited with status 4")) {
    code = "auth_required";
    message = "gh isn't signed in to GitHub on this host: run gh auth login";
  } else {
    message =
      "gh failed: check that it is signed in (gh auth status), that the space's folder is a " +
      "GitHub repository or the github.repo space setting is owner/name, and that an assignee " +
      "login names a GitHub user";
  }
  if (said !== "") message += " (" + said + ")";
  return listError(type, label, code, message);
}

function listError(type, label, code, message) {
  return ok(type, [], {
    page: { next_cursor: null, truncated: false },
    errors: [{ source: label, code, message: cut(message, 1024) }],
  });
}

class Malformed extends Error {}

function isDottedHost(host) {
  const labels = host.split(".");
  return host.length <= 253 && labels.length > 1 && labels.every((label) => DNS_LABEL.test(label))
    && !/^[0-9]+(?:\.[0-9]+){3}$/.test(host);
}

function itemRef(item, itemPath) {
  requireObject(item, "item");
  if (!Number.isSafeInteger(item.number) || item.number < 1 || typeof item.url !== "string") {
    throw new Malformed("invalid item identity");
  }
  const match = ITEM_URL.exec(item.url);
  if (!match) throw new Malformed("invalid item URL");
  const [, host, scope, path, id] = match;
  if (path !== itemPath || id !== String(item.number) || !SCOPE.test(scope)
      || !isDottedHost(host) || !/^[A-Za-z]/.test(host.slice(host.lastIndexOf(".") + 1))) {
    throw new Malformed("invalid item URL");
  }
  return ref("github", host, scope, item.number);
}

function requireObject(value, field) {
  if (value == null || typeof value !== "object" || Array.isArray(value)) {
    throw new Malformed("expected an object for " + field);
  }
}

function optionalString(value, field) {
  if (value == null) return "";
  if (typeof value !== "string") throw new Malformed("expected a string for " + field);
  return value;
}

function requiredString(value, field) {
  const text = optionalString(value, field);
  if (text === "") throw new Malformed("missing " + field);
  return text;
}

// Validate every entry, including the ones beyond the display cap.
function tags(values, key, field) {
  if (values == null) return [];
  if (!Array.isArray(values)) throw new Malformed("expected a list for " + field);
  const out = [];
  for (const entry of values) {
    if (entry == null) continue;
    requireObject(entry, field);
    const value = optionalString(entry[key], field);
    if (value !== "" && out.length < TAGS_MAX) out.push(cut(value, TAG_BYTES));
  }
  return out;
}

// The bytes a character takes between the quotes of its JSON text, as the daemon counts them.
function charBytes(code) {
  if (code < 0x20) return 6;
  if (code === 0x22 || code === 0x5c) return 2;
  if (code < 0x80) return 1;
  if (code < 0x800) return 2;
  if (code >= 0xd800 && code <= 0xdfff) return 6;
  if (code < 0x10000) return 3;
  return 4;
}

// The longest prefix of `value`, in whole characters, whose JSON text fits `max` bytes; a cut
// one ends with an ellipsis.
function cut(value, max) {
  let used = 0;
  let end = 0;
  const chars = Array.from(value);
  for (const c of chars) {
    used += charBytes(c.codePointAt(0));
    if (used > max) break;
    end += 1;
  }
  if (end === chars.length) return value;
  let kept = chars.slice(0, end);
  let size = used - charBytes(chars[end].codePointAt(0));
  while (kept.length > 0 && size + 3 > max) {
    size -= charBytes(kept.pop().codePointAt(0));
  }
  return kept.join("") + "…";
}
