// The github plugin's Action runs panel: the repository's latest GitHub Actions workflow runs,
// from `gh run list`. Without a repo parameter gh runs in the space's folder and shows that
// folder's repository (allowlist entry github-runs); with one it shows that repository
// (github-runs-repo).
import { ok } from "@combine/loader";

const TYPE = "combine/row@1";
const LABEL = "github-runs";
const NAME_BYTES = 1024;

export default async function load(ctx) {
  const { label, slots } = entryOf(LABEL, ctx.params, false);
  let runs;
  try {
    runs = await ctx.cli.run(label, slots);
  } catch (error) {
    return failed(label, error);
  }
  if (!Array.isArray(runs)) return notAList(label);
  return runs.map((run) => ({
    key: "run-" + run.databaseId,
    url: run.url,
    cells: {
      workflow: cut(text(run.workflowName), NAME_BYTES),
      branch: cut(text(run.headBranch), NAME_BYTES),
      event: cut(text(run.event), NAME_BYTES),
      status: statusOf(run),
      started: startedOf(run.startedAt),
      link: run.url,
    },
  }));
}

// A finished run's conclusion, else its status, as words: `in_progress` is `In progress`.
function statusOf(run) {
  const word = text(run.status) === "completed" && text(run.conclusion) !== "" ? run.conclusion : run.status;
  const spaced = text(word).split("_").join(" ");
  return spaced === "" ? "Unknown" : spaced.charAt(0).toUpperCase() + spaced.slice(1);
}

// gh writes the zero time for a run that hasn't started.
function startedOf(value) {
  return typeof value === "string" && value !== "" && !value.startsWith("0001-") ? value : null;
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
