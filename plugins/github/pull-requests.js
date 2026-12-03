// The github plugin's Pull requests panel: the repository's open pull requests, from
// `gh pr list`. Without a repo parameter gh runs in the space's folder and shows that folder's
// repository (allowlist entry github-prs); with one it shows that repository (github-prs-repo).
// An assignee parameter filters in gh: @me or a login through --assignee (github-prs-assigned),
// none through --search no:assignee (github-prs-unassigned), each with a -repo form.
import { ok } from "@combine/loader";

const TYPE = "combine/row@1";
const LABEL = "github-prs";
const TITLE_BYTES = 1024;

const REVIEWS = {
  APPROVED: "Approved",
  CHANGES_REQUESTED: "Changes requested",
  REVIEW_REQUIRED: "Review required",
};

// A check's state is a check run's conclusion once it has completed, else its status, or a
// commit status context's state. As `gh pr checks` classifies them (api/queries_pr.go): these
// pass, these fail, and any other state, such as STALE, an unknown word or none, is pending.
// One difference: gh counts STARTUP_FAILURE as pending; a run that couldn't start fails here.
const PASSING = ["SUCCESS", "NEUTRAL", "SKIPPED"];
const FAILING = ["FAILURE", "ERROR", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE"];

export default async function load(ctx) {
  const { label, slots } = entryOf(LABEL, ctx.params, true);
  let prs;
  try {
    prs = await ctx.cli.run(label, slots);
  } catch (error) {
    return failed(label, error);
  }
  if (!Array.isArray(prs)) return notAList(label);
  return prs.map((pr) => ({
    key: "pr-" + pr.number,
    url: pr.url,
    cells: {
      number: pr.number,
      title: cut(text(pr.title), TITLE_BYTES),
      author: cut(text(pr.author && pr.author.login), TITLE_BYTES),
      assignees: tags((pr.assignees || []).map((one) => text(one && one.login))),
      draft: pr.isDraft ? "Draft" : "Ready",
      review: REVIEWS[pr.reviewDecision] || "None",
      checks: checksOf(pr.statusCheckRollup),
      updated: pr.updatedAt || null,
      link: pr.url,
    },
  }));
}

// One word for a pull request's checks: Failing when any failed, else Pending when any isn't
// known to pass, else Passing; None when it has none.
function checksOf(rollup) {
  if (!Array.isArray(rollup) || rollup.length === 0) return "None";
  let pending = false;
  for (const check of rollup) {
    if (!check) continue;
    const state = stateOf(check);
    if (FAILING.includes(state)) return "Failing";
    if (!PASSING.includes(state)) pending = true;
  }
  return pending ? "Pending" : "Passing";
}

// A check run has a status, and a conclusion once COMPLETED; a status context has a state.
function stateOf(check) {
  const status = text(check.status).toUpperCase();
  if (status === "") return text(check.state).toUpperCase();
  return status === "COMPLETED" ? text(check.conclusion).toUpperCase() : status;
}

// --- The same helpers in every loader of this plugin: a loader may import only
// @combine/loader, so they can't be shared. tests/github_plugin.rs keeps the copies equal.

const TAGS_MAX = 16;
const TAG_BYTES = 64;

// The allowlist entry a panel calls, and its slot values. `base` runs in the space's folder; a
// repo parameter adds -repo and the repo slot. For a panel type that filters by assignee
// (Issues and Pull requests, not Action runs, which has no such entries), an assignee
// parameter adds -unassigned for none, else -assigned and the assignee slot (@me or a login).
function entryOf(base, params, byAssignee) {
  const repo = stringParam(params, "repo");
  const assignee = byAssignee ? stringParam(params, "assignee") : "";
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
  return { label, slots: Object.keys(slots).length === 0 ? undefined : slots };
}

function stringParam(params, name) {
  return params && typeof params[name] === "string" ? params[name] : "";
}

// A gh failure as the loader contract reports one: no records and one error, so the panel
// shows the failure and keeps its last good result. A refusal of an unapproved entry is thrown
// again: the run then fails with not_approved, which the panel names.
function failed(label, error) {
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
    message = "the repository isn't owner/name, or the assignee isn't @me or a GitHub login, so the allowlist entry refused it";
  } else if (said.indexOf("couldn't be started") >= 0) {
    message = "gh couldn't be started: check that the entry's program is where gh is installed on this host";
  } else if (said.indexOf("exited with status 4") >= 0) {
    code = "auth_required";
    message = "gh isn't signed in to GitHub on this host: run gh auth login";
  } else {
    message =
      "gh failed: check that it is signed in (gh auth status), that the space's folder is a " +
      "GitHub repository or the github.repo space setting is owner/name, and that an assignee " +
      "login names a GitHub user";
  }
  if (said !== "") message += " (" + said + ")";
  return ok(TYPE, [], { errors: [{ source: label, code, message: cut(message, 1024) }] });
}

function notAList(label) {
  return ok(TYPE, [], {
    errors: [{ source: label, code: "source_failed", message: "gh's output isn't a list" }],
  });
}

function text(value) {
  return typeof value === "string" ? value : value === undefined || value === null ? "" : String(value);
}

// At most TAGS_MAX non-empty tags of at most TAG_BYTES each.
function tags(values) {
  const out = [];
  for (const value of values) {
    if (value === "" || out.length === TAGS_MAX) continue;
    out.push(cut(value, TAG_BYTES));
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
