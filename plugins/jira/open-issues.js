// The jira plugin's Open issues panel: a Jira project's work items that aren't done, most
// recently updated first, from `acli jira workitem search`. An argument-template word is a
// literal or exactly one slot, so the whole JQL query is the one slot of the allowlist entry
// jira-issues. This loader builds it from the panel's project and assignee, and refuses a value
// it can't quote safely before anything runs; the entry's slot pattern admits only the queries
// built here.
import { ok } from "@combine/loader";

const TYPE = "combine/row@1";
const LABEL = "jira-issues";
const TEXT_BYTES = 1024;

// The same patterns as plugin.json's parameters. Neither admits a quote, a backslash, a space
// or a newline, so a value can sit between JQL's double quotes as it is.
const PROJECT = /^[A-Z][A-Z0-9_]{1,9}$/;
const SITE = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$/;
const USER =
  /^([A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(\.[A-Za-z0-9-]{1,63}){1,8}|[0-9a-f]{24}|[0-9]{1,10}:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/;
// A work item's key, as Jira writes it.
const ITEM_KEY = /^[A-Z][A-Z0-9_]*-[1-9][0-9]*$/;

export default async function load(ctx) {
  const site = stringParam(ctx.params, "site");
  const jql = jqlOf(ctx.params);
  if (jql === null || site === null || !SITE.test(site)) return badParams();
  let items;
  try {
    items = await ctx.cli.run(LABEL, { jql });
  } catch (error) {
    return failed(error);
  }
  if (!Array.isArray(items)) return notAList();
  return items.filter((item) => item && typeof item === "object").map((item) => rowOf(item, site));
}

// The JQL for the panel's params, or null when one can't be used:
//   project = "PROJ" AND [assignee clause AND ]statusCategory != Done ORDER BY updated DESC
// where the assignee clause is `assignee = currentUser()` for @me, `assignee is EMPTY` for none,
// and `assignee = "<email or account id>"` for one user.
function jqlOf(params) {
  const project = stringParam(params, "project");
  const assignee = stringParam(params, "assignee");
  if (project === null || assignee === null || !PROJECT.test(project)) return null;
  let who;
  if (assignee === "") who = "";
  else if (assignee === "@me") who = "assignee = currentUser() AND ";
  else if (assignee === "none") who = "assignee is EMPTY AND ";
  else if (USER.test(assignee)) who = 'assignee = "' + assignee + '" AND ';
  else return null;
  return 'project = "' + project + '" AND ' + who + "statusCategory != Done ORDER BY updated DESC";
}

function rowOf(item, site) {
  const fields = item.fields && typeof item.fields === "object" ? item.fields : {};
  const key = text(item.key);
  const link = ITEM_KEY.test(key) ? "https://" + site + "/browse/" + key : null;
  const row = {
    key: key !== "" ? cut(key, TEXT_BYTES) : "id-" + cut(text(item.id), TEXT_BYTES),
    cells: {
      key: cut(key, TEXT_BYTES),
      type: nameOf(fields.issuetype, "name"),
      summary: cut(text(fields.summary), TEXT_BYTES),
      status: nameOf(fields.status, "name"),
      priority: nameOf(fields.priority, "name"),
      assignee: nameOf(fields.assignee, "displayName"),
      link,
    },
  };
  if (link !== null) row.url = link;
  return row;
}

// A field's name, cut to fit, or null when Jira gave none (no priority, nobody assigned).
function nameOf(value, field) {
  const name = value && typeof value === "object" ? text(value[field]) : "";
  return name === "" ? null : cut(name, TEXT_BYTES);
}

// A parameter's string, "" when it is absent, or null when it isn't a string.
function stringParam(params, name) {
  const value = params && typeof params === "object" ? params[name] : undefined;
  if (value === undefined || value === null) return "";
  return typeof value === "string" ? value : null;
}

function badParams() {
  return ok(TYPE, [], {
    errors: [
      {
        source: LABEL,
        code: "source_failed",
        message:
          "the panel's project, site or assignee can't be used: the project is a Jira project key " +
          "such as PROJ, the site a host name, and the assignee empty, @me, none, an email address " +
          "or an account id",
      },
    ],
  });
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
      "the allowlist entry refused the query built from the project and assignee: check that its " +
      "jql pattern is the one in the plugin's README";
  } else if (said.indexOf("couldn't be started") >= 0) {
    message =
      "acli couldn't be started: check that the entry's program is where acli is installed on this host";
  } else {
    message =
      "acli failed: check that it is signed in to Jira on this host (acli jira auth status) and " +
      "that the project exists and you can see it";
  }
  if (said !== "") message += " (" + said + ")";
  return ok(TYPE, [], { errors: [{ source: LABEL, code, message: cut(message, 1024) }] });
}

function notAList() {
  return ok(TYPE, [], {
    errors: [{ source: LABEL, code: "source_failed", message: "acli's output isn't a list" }],
  });
}

function text(value) {
  return typeof value === "string" ? value : value === undefined || value === null ? "" : String(value);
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
