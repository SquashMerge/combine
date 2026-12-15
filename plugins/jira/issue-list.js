// The jira plugin's Open issues panel: a Jira project's work items that aren't done, most
// recently updated first, from `acli jira workitem search`, as combine/issue@1 records for the
// shared combine@1/issue-list kind. An argument-template word is a literal or exactly one slot,
// so the whole JQL query is one slot of the allowlist entry jira-issues and the limit another.
// This loader builds the query from the panel's project and assignee, and refuses a parameter
// plugin.json would refuse before anything runs; the entry's slot pattern admits only queries
// of the shape built here.
//
// A snapshot is the first N matching work items. N is the page size (page_size, then the
// jira.page_size setting, then paging.page_size, else 20) on the first load, and grows by that
// size on each later page up to LIMIT_MAX, because one acli call is bounded by the entry's
// 8 s timeout. Acli can't report when a work item was updated, so records carry no updated_at.
// A work item that can't make a record refuses the whole snapshot: a partial list would hide it.
//
// State comes from the status category (new, indeterminate, done), not the status name, which
// workflows rename. Priority names map case-insensitively; any other name is None.
import { ok, ref } from "@combine/loader";

const TYPE = "combine/issue@1";
const LABEL = "jira-issues";
const SIZE_MAX = 200;
const LIMIT_MAX = 50;
const SIZE_DEFAULT = 20;
const TEXT_BYTES = 1024;
const TITLE_BYTES = 512;
const TAGS_MAX = 16;
const TAG_BYTES = 64;

const STATES = new Map([
  ["new", "Open"],
  ["indeterminate", "InProgress"],
  ["done", "Closed"],
]);
const PRIORITIES = new Map([
  ["highest", "Urgent"],
  ["blocker", "Urgent"],
  ["high", "High"],
  ["critical", "High"],
  ["medium", "Medium"],
  ["major", "Medium"],
  ["low", "Low"],
  ["minor", "Low"],
  ["lowest", "Low"],
  ["trivial", "Low"],
]);
const ITEM_NUMBER = /^[1-9][0-9]{0,15}$/;

// plugin.json's parameter patterns and maxLength bounds (bytes of JSON text, as the daemon
// counts them), checked again here so a run_loader run with no manifest behind it gets the same
// refusals. No accepted value holds a quote, a backslash, a space or a newline, so it can sit
// between JQL's double quotes as it is.
const PROJECT = /^[A-Z][A-Z0-9_]{1,9}$/;
const PROJECT_MAX = 10;
const SITE = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$/;
const SITE_MAX = 253;
const ASSIGNEE =
  /^(|@me|none|[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(\.[A-Za-z0-9-]{1,63}){1,8}|[0-9a-f]{24}|[0-9]{1,10}:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/;
const ASSIGNEE_MAX = 254;

export default async function load(ctx) {
  const params = ctx.params && typeof ctx.params === "object" ? ctx.params : {};
  const project = paramOf(params, "project", PROJECT, PROJECT_MAX, true);
  const site = paramOf(params, "site", SITE, SITE_MAX, true);
  const assignee = paramOf(params, "assignee", ASSIGNEE, ASSIGNEE_MAX, false);
  if (project === null || site === null || assignee === null) return badParams();
  const sizes = [params.page_size, params.jira_page_size, params.shared_page_size].filter(
    (size) => size !== undefined,
  );
  if (sizes.some((size) => !Number.isInteger(size) || size < 1 || size > SIZE_MAX)) {
    return listError("source_failed", "a page size isn't an integer from 1 to 200");
  }
  const size = Math.min(sizes[0] ?? SIZE_DEFAULT, LIMIT_MAX);
  const limit = limitOf(size, ctx.page.cursor);
  if (limit === null) return listError("source_failed", "invalid snapshot cursor");

  let items;
  try {
    items = await ctx.cli.run(LABEL, { jql: jqlOf(project, assignee), limit });
  } catch (error) {
    return failed(error);
  }
  if (!Array.isArray(items)) return listError("source_failed", "acli's output isn't a list");
  if (items.length > limit) {
    return listError("source_failed", "acli returned more work items than requested");
  }

  let records;
  try {
    records = items.map((item) => recordOf(item, project, site));
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return listError("source_failed", "acli returned an invalid work item: " + error.message);
  }
  const full = records.length === limit;
  return ok(TYPE, records, {
    page: {
      next_cursor: full && limit < LIMIT_MAX ? String(Math.min(limit + size, LIMIT_MAX)) : null,
      truncated: full && limit === LIMIT_MAX,
    },
  });
}

// A later cursor is a canonical first-N limit reachable by repeated growth from size.
function limitOf(size, cursor) {
  if (cursor === null) return size;
  if (!/^[1-9][0-9]?$/.test(cursor)) return null;
  const limit = Number(cursor);
  return limit > size && limit <= LIMIT_MAX && (limit === LIMIT_MAX || limit % size === 0)
    ? limit
    : null;
}

// A parameter as plugin.json declares it: a string that matches its pattern within its
// maxLength. An absent optional one is "". Anything else is null, refused: an absent required
// one, a value that fails, and an explicit null, which the daemon refuses as "must be a string".
function paramOf(params, name, pattern, max, required) {
  if (!Object.prototype.hasOwnProperty.call(params, name)) return required ? null : "";
  const value = params[name];
  if (typeof value !== "string" || jsonLen(value) > max || !pattern.test(value)) return null;
  return value;
}

// The JQL for a checked project and assignee:
//   project = "PROJ" AND [assignee clause AND ]statusCategory != Done ORDER BY updated DESC
// where the assignee clause is `assignee = currentUser()` for @me, `assignee is EMPTY` for none,
// and `assignee = "<email or account id>"` for one user.
function jqlOf(project, assignee) {
  let who = "";
  if (assignee === "@me") who = "assignee = currentUser() AND ";
  else if (assignee === "none") who = "assignee is EMPTY AND ";
  else if (assignee !== "") who = 'assignee = "' + assignee + '" AND ';
  return 'project = "' + project + '" AND ' + who + "statusCategory != Done ORDER BY updated DESC";
}

function recordOf(item, project, site) {
  requireObject(item, "work item");
  const key = requiredString(item.key, "key");
  if (!key.startsWith(project + "-") || !ITEM_NUMBER.test(key.slice(project.length + 1))) {
    throw new Malformed("invalid work item key");
  }
  requireObject(item.fields, "fields");
  const fields = item.fields;
  if (typeof fields.summary !== "string") throw new Malformed("expected a string for summary");
  requireObject(fields.status, "status");
  requireObject(fields.status.statusCategory, "statusCategory");
  const category = fields.status.statusCategory.key;
  const state = typeof category === "string" ? STATES.get(category) : undefined;
  if (state === undefined) throw new Malformed("unknown status category");
  const native_state = requiredString(fields.status.name, "status name");

  const record = {
    ref: ref("jira", site, project, key),
    title: cut(fields.summary, TITLE_BYTES),
    state,
    native_state: cut(native_state, TEXT_BYTES),
    url: "https://" + site + "/browse/" + key,
    assignees: assigneesOf(fields.assignee),
    labels: labelsOf(fields.labels),
    priority: "None",
  };
  const priority = nameOf(fields.priority, "name", "priority");
  if (priority !== "") {
    record.priority = PRIORITIES.get(priority.toLowerCase()) ?? "None";
    record.native_priority = cut(priority, TEXT_BYTES);
  }
  const issueType = nameOf(fields.issuetype, "name", "issuetype");
  if (issueType !== "") record.ext = { jira: { issue_type: cut(issueType, TEXT_BYTES) } };
  return record;
}

// An object field's name, or "" when the field or its name is null or absent. Anything else
// that isn't an object with a string name is refused.
function nameOf(value, name, field) {
  if (value == null) return "";
  requireObject(value, field);
  return optionalString(value[name], field);
}

function assigneesOf(assignee) {
  const name = nameOf(assignee, "displayName", "assignee");
  return name === "" ? [] : [cut(name, TAG_BYTES)];
}

// Validate every entry, including the ones beyond the display cap.
function labelsOf(values) {
  if (values == null) return [];
  if (!Array.isArray(values)) throw new Malformed("expected a list for labels");
  const out = [];
  for (const entry of values) {
    if (entry == null) continue;
    const value = optionalString(entry, "labels");
    if (value !== "" && out.length < TAGS_MAX) out.push(cut(value, TAG_BYTES));
  }
  return out;
}

class Malformed extends Error {}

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

function listError(code, message) {
  return ok(TYPE, [], {
    page: { next_cursor: null, truncated: false },
    errors: [{ source: LABEL, code, message: cut(message, 1024) }],
  });
}

function badParams() {
  return listError(
    "source_failed",
    "the panel's project, site or assignee can't be used: the project is a Jira project key " +
      "such as PROJ, the site a host name of at most 253 bytes, and the assignee empty, @me, " +
      "none, an email address or an account id of at most 254 bytes",
  );
}

// An acli failure as the loader contract reports one: no records and one error, so the panel
// shows the failure and keeps its last good result. A refusal of an unapproved entry is thrown
// again: the run then fails with not_approved, which the panel names. acli exits with status 1
// for every failure, signed out included, and the daemon never reads its stderr, so a missing
// sign-in can't be told apart from a bad project: both are source_failed.
function failed(error) {
  if (!error || error.name !== "SourceError") throw error;
  if (error.code === "not_approved") throw error;
  const said = typeof error.message === "string" ? error.message : "";
  let code = "source_failed";
  let message;
  if (error.code === "source_timeout") {
    code = "source_timeout";
    message = "acli didn't answer in time";
  } else if (error.code === "rate_limited") {
    code = "rate_limited";
    message = "acli failed recently, so the call waits out its backoff before it runs again";
  } else if (error.code === "bad_args") {
    message =
      "the allowlist entry refused the query or the limit: check that its jql pattern and limit " +
      "slot are the ones in the plugin's README";
  } else if (said.indexOf("couldn't be started") >= 0) {
    message =
      "acli couldn't be started: check that the entry's program is where acli is installed on this host";
  } else {
    message =
      "acli failed: check that it is signed in to Jira on this host (acli jira auth status) and " +
      "that the project exists and you can see it";
  }
  if (said !== "") message += " (" + said + ")";
  return listError(code, message);
}

// The bytes of `value`'s JSON text between its quotes, as the daemon counts a parameter's length.
function jsonLen(value) {
  let used = 0;
  for (const c of value) used += charBytes(c.codePointAt(0));
  return used;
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
