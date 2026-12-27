// The jira plugin's Issue detail panel: the Jira work item behind the selected issue or pull
// request, from `acli jira workitem view`, as one combine/issue_detail@1 record for the shared
// combine@1/issue-detail kind. The panel follows both selections (see "followed"): a selected
// Jira issue of the panel's site shows as it is, and a selected github.com pull request shows
// the first Jira key in its title, branch name or body, read with `gh pr view`.
//
// acli exits with status 1 for a work item the site doesn't hold and for every real failure, and
// the daemon never reads its error text. So the loader runs the sign-in check
// (`acli jira auth status`) before each lookup: a lookup that exits with status 1 right after a
// successful check means Jira refused the key, and the panel shows nothing for it. The lookup's
// allowlist entry declares that exit as a not-found exit with the check as its check, so the
// daemon doesn't back it off (SPEC.md, "Refresh and cache"). A failed check is an error, and the
// lookup doesn't run.
//
// The description and the comments are Atlassian Document Format. The converter below turns them
// into Markdown with no HTML: it escapes text, links only http and https URLs, and is bounded in
// depth, node count and output size. Every string read from acli or gh goes through `str`, so a
// lone surrogate becomes U+FFFD before anything is counted or written.
import { ok, ref } from "@combine/loader";

const TYPE = "combine/issue_detail@1";
const LOOKUP = "jira-issue-detail";
const SIGN_IN = "jira-auth-status";
const PR_READ = "jira-pr-view";
const GITHUB = "github.com";
const READS = ["selected_issue", "selected_pr"];
const NOT_HELD = LOOKUP + ": the command exited with status 1";

const KEY = /^[A-Z][A-Z0-9_]{1,9}-[1-9][0-9]{0,15}$/;
const COMMENT_ID = /^[0-9]{1,32}$/;
const PR_NUMBER = /^[1-9][0-9]{0,9}$/;
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;

const TITLE_BYTES = 512;
const TEXT_BYTES = 1024;
const TAGS_MAX = 16;
const TAG_BYTES = 64;
const AUTHOR_BYTES = 256;
const BODY_BYTES = 65536;
const COMMENT_BYTES = 16384;
const COMMENTS_MAX = 100;
const DETAIL_BYTES = 262144;
const ISSUE_BYTES = 8192;
const DEPTH_MAX = 32;
const NODES_MAX = 10000;
const URL_BYTES = 2048;
const MARKER = "\n\n… (truncated)";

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

// plugin.json's parameter patterns and maxLength bounds (bytes of JSON text, as the daemon
// counts them), checked again here so a run_loader run with no manifest behind it gets the same
// refusals.
const PROJECT = /^[A-Z][A-Z0-9_]{1,9}$/;
const PROJECT_MAX = 10;
const SITE = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$/;
const SITE_MAX = 253;

const BAD_PARAMS =
  "the panel's site or project can't be used: the site is a host name of at most 253 bytes, " +
  "such as your-company.atlassian.net, and the project a Jira project key such as PROJ";

export default async function load(ctx) {
  const params = ctx.params && typeof ctx.params === "object" ? ctx.params : {};
  const site = paramOf(params, "site", SITE, SITE_MAX, true);
  const project = paramOf(params, "project", PROJECT, PROJECT_MAX, false);
  if (site === null || project === null) return failed(LOOKUP, "source_failed", BAD_PARAMS);

  const target = followed(ctx);
  if (target === null) return ok(TYPE, []);
  if (target.name === "selected_issue") {
    const key = issueKeyOf(target.value, site);
    return key === null ? ok(TYPE, []) : lookup(ctx, key, site);
  }

  const pr = prOf(target.value);
  if (pr === null) return ok(TYPE, []);
  let data;
  try {
    data = await ctx.cli.run(PR_READ, pr);
  } catch (error) {
    return prFailure(error);
  }
  const valid =
    data !== null &&
    typeof data === "object" &&
    !Array.isArray(data) &&
    data.number === pr.number &&
    typeof data.title === "string" &&
    typeof data.headRefName === "string" &&
    (data.body === undefined || data.body === null || typeof data.body === "string");
  if (!valid) return failed(PR_READ, "source_failed", "gh returned invalid pull request data");
  const key = firstKey([str(data.title), str(data.headRefName), str(data.body ?? "")], project);
  if (key === null || !KEY.test(key)) return ok(TYPE, []);
  return lookup(ctx, key, site);
}

// --- Selection.

// The selected value the panel follows, as { name, value }, or null for nothing to show. `last`
// names the key selected most recently; a selection that was restored has none, and then the
// first of READS that is held wins. A followed key with no value shows nothing: the other key is
// never used in its place.
function followed(ctx) {
  let state;
  try {
    state = ctx.state;
  } catch (error) {
    if (error instanceof TypeError && error.message.startsWith("ctx.state isn't available:")) {
      return null;
    }
    throw error;
  }
  const last = ctx.selection ? ctx.selection.last : null;
  let name = null;
  if (last === null || last === undefined) {
    name = READS.find((read) => state[read] !== undefined && state[read] !== null) ?? null;
  } else if (READS.includes(last)) {
    name = last;
  }
  if (name === null) return null;
  const value = state[name];
  return value === undefined || value === null ? null : { name, value };
}

function isObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function asciiEquals(value, lower) {
  return typeof value === "string" && /^[A-Za-z.]+$/.test(value) && value.toLowerCase() === lower;
}

// The key of a selected Jira issue of this panel's site, of any project, or null.
function issueKeyOf(value, site) {
  if (!isObject(value) || !asciiEquals(value.backend, "jira")) return null;
  const { id, scope } = value;
  if (typeof value.site !== "string" || !/^[A-Za-z0-9.-]{1,253}$/.test(value.site)) return null;
  if (value.site.toLowerCase() !== site) return null;
  if (typeof id !== "string" || !KEY.test(id)) return null;
  return scope === id.slice(0, id.indexOf("-")) ? id : null;
}

// The number and the `gh` repository argument of a selected github.com pull request, or null.
function prOf(value) {
  if (!isObject(value)) return null;
  if (!asciiEquals(value.backend, "github") || !asciiEquals(value.site, GITHUB)) return null;
  const { scope, id } = value;
  if (typeof scope !== "string" || !SCOPE.test(scope)) return null;
  if (typeof id !== "string" || !PR_NUMBER.test(id) || Number(id) > 2147483647) return null;
  return { number: Number(id), repo: GITHUB + "/" + scope.toLowerCase() };
}

// The first key in the texts, in order and left to right in each. With a project, the first key
// of that project, and none when there isn't one.
function firstKey(texts, project) {
  for (const text of texts) {
    for (const key of keysOf(text)) {
      if (project === "" || key.slice(0, key.indexOf("-")) === project) return key;
    }
  }
  return null;
}

// The matches of /[A-Z][A-Z0-9_]+-[0-9]+/g, in one pass: the regular expression backtracks
// quadratically on a long run of capitals.
function* keysOf(text) {
  const n = text.length;
  let i = 0;
  while (i < n) {
    if (!isUpper(text.charCodeAt(i))) {
      i += 1;
      continue;
    }
    let e = i + 1;
    while (e < n && isWord(text.charCodeAt(e))) e += 1;
    if (e > i + 1 && text.charCodeAt(e) === 0x2d && e + 1 < n && isDigit(text.charCodeAt(e + 1))) {
      let d = e + 1;
      while (d < n && isDigit(text.charCodeAt(d))) d += 1;
      yield text.slice(i, d);
      i = d;
      continue;
    }
    i = e;
  }
}

function isUpper(c) {
  return c >= 0x41 && c <= 0x5a;
}

function isDigit(c) {
  return c >= 0x30 && c <= 0x39;
}

function isWord(c) {
  return isUpper(c) || isDigit(c) || c === 0x5f;
}

// --- The lookup.

// The sign-in check first, then the lookup. See the file's comment for why this order.
async function lookup(ctx, key, site) {
  try {
    await ctx.cli.run(SIGN_IN);
  } catch (error) {
    if (!isSourceError(error)) throw error;
    return signInFailure(error, key);
  }
  let data;
  try {
    data = await ctx.cli.run(LOOKUP, { key });
  } catch (error) {
    if (!isSourceError(error)) throw error;
    if (error.code === "source_failed" && error.message === NOT_HELD) return ok(TYPE, []);
    return lookupFailure(error, key);
  }
  try {
    return ok(TYPE, [detailOf(data, key, site)]);
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return failed(LOOKUP, "source_failed", "acli returned an invalid work item: " + error.message);
  }
}

// A SourceError the loader reports. Anything else, and a refusal of an unapproved entry, is
// thrown again: the run then fails, and a refusal names not_approved.
function isSourceError(error) {
  return Boolean(error) && error.name === "SourceError" && error.code !== "not_approved";
}

function said(error) {
  return typeof error.message === "string" ? error.message : "";
}

function failed(source, code, message) {
  return ok(TYPE, [], { errors: [{ source, code, message: clip(message, TEXT_BYTES) }] });
}

function withSaid(error, message) {
  const text = said(error);
  return text === "" ? message : message + " (" + text + ")";
}

function signInFailure(error, key) {
  let code = "source_failed";
  let message;
  if (error.code === "source_timeout") {
    code = "source_timeout";
    message = "acli jira auth status didn't answer in time, so " + key + " wasn't read";
  } else if (error.code === "rate_limited") {
    code = "rate_limited";
    message =
      "acli jira auth status failed recently and waits out its backoff, so " + key + " wasn't read";
  } else if (error.code === "bad_args") {
    message =
      "the allowlist entry " + SIGN_IN + " doesn't match the plugin's README: it takes no slots";
  } else if (said(error).indexOf("couldn't be started") >= 0) {
    message =
      "acli couldn't be started: check that " +
      SIGN_IN +
      "'s program is where acli is installed on this host";
  } else {
    message =
      "acli isn't signed in to Jira on this host or can't reach it, so " +
      key +
      " wasn't read: run acli jira auth status";
  }
  return failed(SIGN_IN, code, withSaid(error, message));
}

function lookupFailure(error, key) {
  let code = "source_failed";
  let message;
  if (error.code === "source_timeout") {
    code = "source_timeout";
    message = "acli didn't answer in time while reading " + key;
  } else if (error.code === "rate_limited") {
    code = "rate_limited";
    message =
      "the lookup of " + key + " failed recently, so it waits out its backoff before it runs again";
  } else if (error.code === "bad_args") {
    message =
      "the allowlist entry refused the work item key: check that " +
      LOOKUP +
      "'s key slot is the one in the plugin's README";
  } else if (said(error).indexOf("couldn't be started") >= 0) {
    message =
      "acli couldn't be started: check that " +
      LOOKUP +
      "'s program is where acli is installed on this host";
  } else {
    message = "acli couldn't read " + key;
  }
  return failed(LOOKUP, code, withSaid(error, message));
}

function prFailure(error) {
  if (!isSourceError(error)) throw error;
  let code = "source_failed";
  let message;
  if (error.code === "source_timeout") {
    code = "source_timeout";
    message = "gh didn't answer in time";
  } else if (error.code === "rate_limited") {
    code = "rate_limited";
    message = "gh failed recently, so the pull request read waits out its backoff";
  } else if (error.code === "source_failed" && said(error).endsWith("exited with status 4")) {
    code = "auth_required";
    message = "gh isn't signed in to GitHub on this host: run gh auth login";
  } else if (error.code === "bad_args") {
    message =
      "the allowlist entry refused the pull request number or repository: check " +
      PR_READ +
      "'s slots against the plugin's README";
  } else if (said(error).indexOf("couldn't be started") >= 0) {
    message =
      "gh couldn't be started: check that " +
      PR_READ +
      "'s program is where gh is installed on this host";
  } else {
    message = "gh couldn't read the pull request";
  }
  return failed(PR_READ, code, withSaid(error, message));
}

// --- Parameters and text helpers.

// A parameter as plugin.json declares it: a string that matches its pattern within its
// maxLength. An absent optional one is "". Anything else is null, refused: an absent required
// one, a value that fails, and an explicit null.
function paramOf(params, name, pattern, max, required) {
  if (!Object.prototype.hasOwnProperty.call(params, name)) return required ? null : "";
  const value = params[name];
  if (typeof value !== "string" || escapedBytes(value) > max || !pattern.test(value)) return null;
  return value;
}

// `value` with each lone surrogate replaced by U+FFFD, in one pass over its UTF-16 units.
function wellFormed(value) {
  const parts = [];
  let from = 0;
  const n = value.length;
  for (let i = 0; i < n; i += 1) {
    const c = value.charCodeAt(i);
    if (c < 0xd800 || c > 0xdfff) continue;
    if (c <= 0xdbff && i + 1 < n) {
      const next = value.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        i += 1;
        continue;
      }
    }
    parts.push(value.slice(from, i), "�");
    from = i + 1;
  }
  if (parts.length === 0) return value;
  parts.push(value.slice(from));
  return parts.join("");
}

// Every string read from acli or gh goes through here, so no lone surrogate is ever counted or
// written. A value that isn't a string gives "".
function str(value) {
  return typeof value === "string" ? wellFormed(value) : "";
}

// The bytes a character takes as the daemon counts a field's length: its JSON text between the
// quotes, so a control character is 6, a quote or a backslash 2 and the rest their UTF-8 length.
function charBytes(code) {
  if (code < 0x20) return 6;
  if (code === 0x22 || code === 0x5c) return 2;
  if (code < 0x80) return 1;
  if (code < 0x800) return 2;
  if (code < 0x10000) return 3;
  return 4;
}

function escapedBytes(text) {
  let used = 0;
  for (const c of text) used += charBytes(c.codePointAt(0));
  return used;
}

// The longest prefix of `text`, in whole characters, that fits `max` bytes with an ellipsis; a
// text that fits is unchanged.
function clip(text, max) {
  if (escapedBytes(text) <= max) return text;
  let used = 0;
  let end = 0;
  for (const c of text) {
    used += charBytes(c.codePointAt(0));
    if (used + 3 > max) break;
    end += c.length;
  }
  return text.slice(0, end) + "…";
}

// The bytes of `value`'s compact JSON text in UTF-8.
function compactBytes(value) {
  let used = 0;
  for (const c of JSON.stringify(value)) {
    const code = c.codePointAt(0);
    used += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
  }
  return used;
}

class Malformed extends Error {}

function requireObject(value, field) {
  if (!isObject(value)) throw new Malformed("expected an object for " + field);
}

function optionalString(value, field) {
  if (value === null || value === undefined) return "";
  if (typeof value !== "string") throw new Malformed("expected a string for " + field);
  return wellFormed(value);
}

function requiredString(value, field) {
  const text = optionalString(value, field);
  if (text === "") throw new Malformed("missing " + field);
  return text;
}

// --- The record.

function detailOf(data, requested, site) {
  requireObject(data, "work item");
  let key = requested;
  if (data.key !== undefined) {
    if (typeof data.key !== "string" || !KEY.test(data.key)) {
      throw new Malformed("invalid work item key");
    }
    key = data.key;
  }
  requireObject(data.fields, "fields");
  const fields = data.fields;
  const issue = issueOf(fields, key, site);
  const detail = {
    issue,
    body_markdown: markdownOf(fields.description, BODY_BYTES),
    comments: [],
    comments_coverage: "All comments shown",
  };

  const { page, total } = commentPageOf(fields.comment);
  // Without a total, a page that fits says nothing about coverage.
  if (total === null) delete detail.comments_coverage;
  const candidates = [];
  for (const raw of page.slice(0, COMMENTS_MAX)) {
    const comment = commentOf(raw, issue.url);
    candidates.push({ comment, bytes: compactBytes(comment) });
  }
  const all = candidates.reduce(
    (bytes, candidate, index) => bytes + candidate.bytes + (index === 0 ? 0 : 1),
    compactBytes(detail),
  );
  if (candidates.length === (total ?? page.length) && all <= DETAIL_BYTES) {
    detail.comments = candidates.map(({ comment }) => comment);
    return detail;
  }
  // The total or coverage takes space itself: budget it before choosing a prefix of whole comments.
  delete detail.comments_coverage;
  if (total === null) detail.comments_coverage = "More comments not counted";
  else detail.comments_total = total;
  let bytes = compactBytes(detail);
  for (const { comment, bytes: size } of candidates) {
    bytes += size + (detail.comments.length === 0 ? 0 : 1);
    // A total must exceed the comments beside it, though it is shorter than the coverage it replaced.
    if (bytes > DETAIL_BYTES || detail.comments.length + 1 === total) break;
    detail.comments.push(comment);
  }
  return detail;
}

function issueOf(fields, key, site) {
  if (typeof fields.summary !== "string") throw new Malformed("expected a string for summary");
  requireObject(fields.status, "status");
  requireObject(fields.status.statusCategory, "statusCategory");
  const category = fields.status.statusCategory.key;
  const state = typeof category === "string" ? STATES.get(category) : undefined;
  if (state === undefined) throw new Malformed("unknown status category");
  const nativeState = requiredString(fields.status.name, "status name");

  const issue = {
    ref: ref("jira", site, key.slice(0, key.indexOf("-")), key),
    title: clip(str(fields.summary), TITLE_BYTES),
    state,
    native_state: clip(nativeState, TEXT_BYTES),
    url: "https://" + site + "/browse/" + key,
    updated_at: timeOf(fields.updated, "updated"),
    assignees: assigneesOf(fields.assignee),
    labels: labelsOf(fields.labels),
    priority: "None",
  };
  const priority = nameOf(fields.priority, "name", "priority");
  if (priority !== "") {
    issue.priority = PRIORITIES.get(priority.toLowerCase()) ?? "None";
    issue.native_priority = clip(priority, TEXT_BYTES);
  }
  if (compactBytes(issue) > ISSUE_BYTES) throw new Malformed("the work item's summary is too large");
  return issue;
}

// An object field's name, or "" when the field or its name is null or absent. Anything else
// that isn't an object with a string name is refused.
function nameOf(value, name, field) {
  if (value === null || value === undefined) return "";
  requireObject(value, field);
  return optionalString(value[name], field);
}

function assigneesOf(assignee) {
  const name = nameOf(assignee, "displayName", "assignee");
  return name === "" ? [] : [clip(name, TAG_BYTES)];
}

// Validate every entry, including the ones beyond the display cap.
function labelsOf(values) {
  if (values === null || values === undefined) return [];
  if (!Array.isArray(values)) throw new Malformed("expected a list for labels");
  const out = [];
  for (const entry of values) {
    if (entry === null || entry === undefined) continue;
    const value = optionalString(entry, "labels");
    if (value !== "" && out.length < TAGS_MAX) out.push(clip(value, TAG_BYTES));
  }
  return out;
}

// An RFC 3339 time with its fields in range, as `±HHMM` offsets are written with a colon.
function timeOf(value, field) {
  const parts =
    typeof value === "string" &&
    /^([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2}):([0-9]{2}):([0-9]{2})(\.[0-9]{1,9})?(Z|[+-]([0-9]{2}):?([0-9]{2}))$/.exec(
      value,
    );
  if (!parts) throw new Malformed("invalid " + field);
  const [, year, month, day, hour, minute, second] = parts.map(Number);
  const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  const zone = parts[9] === undefined ? [0, 0] : [Number(parts[9]), Number(parts[10])];
  if (
    month < 1 || month > 12 || day < 1 || day > days[month - 1] || hour > 23 || minute > 59 ||
    second > 59 || zone[0] > 23 || zone[1] > 59
  ) {
    throw new Malformed("invalid " + field);
  }
  const fraction = parts[7] === undefined ? "" : parts[7];
  const offset = parts[8] === "Z" ? "Z" : parts[8].slice(0, 1) + parts[9] + ":" + parts[10];
  return value.slice(0, 19) + fraction + offset;
}

// The comments page acli embeds, and the total Jira holds, or null where it doesn't say.
function commentPageOf(raw) {
  if (raw === null || raw === undefined) return { page: [], total: null };
  requireObject(raw, "comment");
  const list = raw.comments;
  if (list !== null && list !== undefined && !Array.isArray(list)) {
    throw new Malformed("expected a list for comments");
  }
  const page = list ?? [];
  let total = null;
  if (raw.total !== undefined) {
    if (
      !Number.isSafeInteger(raw.total) || raw.total < page.length
    ) {
      throw new Malformed("invalid comment total");
    }
    total = raw.total;
  }
  return { page, total };
}

function commentOf(raw, issueUrl) {
  requireObject(raw, "comment");
  let author = "";
  if (raw.author !== null && raw.author !== undefined) {
    requireObject(raw.author, "author");
    author = optionalString(raw.author.displayName, "author name");
  }
  return {
    author: author === "" ? "Unknown author" : clip(author, AUTHOR_BYTES),
    created_at: timeOf(raw.created, "created"),
    body_markdown: markdownOf(raw.body, COMMENT_BYTES),
    // Without an ID it is still shown, but can't be commented on in Combine.
    ...(typeof raw.id === "string" && COMMENT_ID.test(raw.id)
      ? { id: raw.id, url: issueUrl + "?focusedCommentId=" + raw.id } : {}),
  };
}

// --- The converter: Atlassian Document Format to Markdown.
//
// Pure and bounded: it reads nothing but its argument, walks at most NODES_MAX nodes to a depth
// of DEPTH_MAX, and never throws for a node's shape. It never writes HTML. Text is escaped
// outside code spans and code blocks, and only http and https links are written.

function markdownOf(adf, budget) {
  if (adf === null || adf === undefined) return "";
  if (!isObject(adf)) throw new Malformed("expected a document for the text");
  const walk = { nodes: 0, stopped: false, truncated: false };
  const text = blocksOf(adf.content, 1, walk)
    .map((block) => block.text)
    .join("\n\n");
  return bounded(text, walk.truncated, budget);
}

// The text when it is whole and within `budget`; otherwise its longest prefix that leaves room
// for the cut marker, ending where the text may be cut, plus the marker.
function bounded(text, truncated, budget) {
  if (!truncated && escapedBytes(text) <= budget) return text;
  const room = budget - escapedBytes(MARKER);
  let used = 0;
  let end = 0;
  for (const c of text) {
    used += charBytes(c.codePointAt(0));
    if (used > room) break;
    end += c.length;
  }
  const prefix = text.slice(0, end).trimEnd();
  return prefix === "" ? MARKER.slice(2) : prefix + MARKER;
}

// Counts a visit to one array element; false when the walk is over.
function visit(walk) {
  if (walk.stopped) return false;
  walk.nodes += 1;
  if (walk.nodes > NODES_MAX) {
    walk.stopped = true;
    walk.truncated = true;
    return false;
  }
  return true;
}

// Whether a node at `depth` may be rendered.
function inDepth(depth, walk) {
  if (depth <= DEPTH_MAX) return true;
  walk.truncated = true;
  return false;
}

function typeOf(node) {
  return isObject(node) && typeof node.type === "string" ? node.type : null;
}

const INLINE = new Set(["text", "hardBreak", "mention", "emoji", "inlineCard", "status", "mediaInline"]);

// A string attribute of a node, as plain text, or "" when it has none.
function attrOf(node, name) {
  return isObject(node.attrs) ? plain(node.attrs[name]) : "";
}

// Text with each control character replaced by a space.
function plain(value) {
  return str(value).replace(/[\u0000-\u001f\u007f]/g, " ");
}

function escapeText(text) {
  return text.replace(/[\\`*_{}[\]<>()#+\-.!|~&=]/g, "\\$&");
}

// A block of Markdown, and what the list rules need to know about it.
function block(text, type, start) {
  return text === "" ? null : { text, type, start };
}

// The blocks of a container's children: consecutive inline children make an implicit paragraph.
function blocksOf(content, depth, walk) {
  const blocks = [];
  if (!Array.isArray(content)) return blocks;
  let run = [];
  const flush = () => {
    if (run.length === 0) return;
    const made = block(inlineOf(run, depth, walk, false), "paragraph");
    run = [];
    if (made !== null) blocks.push(made);
  };
  for (const node of content) {
    if (walk.stopped) break;
    if (INLINE.has(typeOf(node))) {
      run.push(node);
      continue;
    }
    flush();
    if (!visit(walk)) break;
    if (!inDepth(depth, walk)) continue;
    const made = blockOf(node, depth, walk);
    if (made !== null) blocks.push(made);
  }
  flush();
  return blocks;
}

function joined(blocks) {
  return blocks.map((made) => made.text).join("\n\n");
}

function blockOf(node, depth, walk) {
  switch (typeOf(node)) {
    case null:
      return null;
    case "paragraph":
      return block(inlineOf(node.content, depth + 1, walk, false), "paragraph");
    case "heading": {
      const level = isObject(node.attrs) ? node.attrs.level : undefined;
      const marks = "#".repeat(Number.isInteger(level) && level >= 1 && level <= 6 ? level : 1);
      const text = inlineOf(node.content, depth + 1, walk, true);
      return block(text === "" ? "" : marks + " " + text, "heading");
    }
    case "bulletList":
      return listOf(node, depth, walk, false);
    case "orderedList":
      return listOf(node, depth, walk, true);
    case "listItem":
      return listOf({ content: [node] }, depth - 1, walk, false, true);
    case "codeBlock":
      return codeOf(node, depth, walk);
    case "blockquote":
    case "panel": {
      const inner = joined(blocksOf(node.content, depth + 1, walk));
      if (inner === "") return null;
      const lines = inner.split("\n").map((line) => (line === "" ? ">" : "> " + line));
      return block(lines.join("\n"), "blockquote");
    }
    case "rule":
      return block("---", "rule");
    case "media":
      return block("\\[attachment\\]", "paragraph");
    case "blockCard":
    case "embedCard":
      return block(cardOf(node), "paragraph");
    default:
      if (Array.isArray(node.content)) {
        return block(joined(blocksOf(node.content, depth + 1, walk)), "other");
      }
      return block(escapeText(attrOf(node, "text")), "paragraph");
  }
}

// A bullet or ordered list. `preVisited` is for a list item outside a list, whose visit was
// already counted.
function listOf(node, depth, walk, ordered, preVisited) {
  let order = 1;
  if (ordered) {
    const given = isObject(node.attrs) ? node.attrs.order : undefined;
    order = Number.isInteger(given) && given >= 0 && given <= 99999 ? given : 1;
  }
  const items = [];
  for (const entry of Array.isArray(node.content) ? node.content : []) {
    if (!preVisited && !visit(walk)) break;
    if (!inDepth(depth + 1, walk)) continue;
    const type = typeOf(entry);
    if (type === null) continue;
    const blocks =
      type === "listItem"
        ? blocksOf(entry.content, depth + 2, walk)
        : [blockOf(entry, depth + 1, walk)].filter((made) => made !== null);
    const marker = ordered ? String(order + items.length) + ". " : "- ";
    items.push(itemOf(marker, blocks));
  }
  return block(items.join("\n"), ordered ? "orderedList" : "bulletList", ordered ? order : undefined);
}

// One list item: its blocks, then its marker and its indent. A list directly after a paragraph
// joins it with one line break only when Markdown would read it as a list, not as the
// paragraph's continuation or its setext underline.
function itemOf(marker, blocks) {
  let text = "";
  blocks.forEach((made, index) => {
    if (index > 0) text += tightAfter(blocks[index - 1], made) ? "\n" : "\n\n";
    text += made.text;
  });
  if (text === "") return marker.trimEnd();
  const pad = " ".repeat(marker.length);
  return text
    .split("\n")
    .map((line, index) => (index === 0 ? marker + line : line === "" ? "" : pad + line))
    .join("\n");
}

function tightAfter(previous, made) {
  if (previous.type !== "paragraph") return false;
  if (made.type !== "bulletList" && !(made.type === "orderedList" && made.start === 1)) {
    return false;
  }
  const first = made.text.split("\n", 1)[0];
  return first !== "-" && !/^[0-9]+\.$/.test(first);
}

function codeOf(node, depth, walk) {
  let code = "";
  for (const child of Array.isArray(node.content) ? node.content : []) {
    if (!visit(walk)) break;
    if (!inDepth(depth + 1, walk)) continue;
    if (typeOf(child) === "text") code += str(child.text);
  }
  code = code.replace(/\r\n?/g, "\n");
  if (code.endsWith("\n")) code = code.slice(0, -1);
  if (code === "") return null;
  const language = attrOf(node, "language");
  const info = /^[A-Za-z0-9_+#.-]{1,32}$/.test(language) ? language : "";
  const fence = "`".repeat(Math.max(3, longestRun(code) + 1));
  return block(fence + info + "\n" + code + "\n" + fence, "code");
}

// The length of the longest run of backticks in `text`.
function longestRun(text) {
  let longest = 0;
  let run = 0;
  for (let i = 0; i < text.length; i += 1) {
    run = text.charCodeAt(i) === 0x60 ? run + 1 : 0;
    if (run > longest) longest = run;
  }
  return longest;
}

// A link or a card's URL: at most URL_BYTES, http or https, and no space, control character,
// angle bracket, backslash or backtick.
function allowedUrl(url) {
  return (
    typeof url === "string" &&
    escapedBytes(url) <= URL_BYTES &&
    /^https?:\/\//i.test(url) &&
    !/[\u0000- \u007f<>\\`]/.test(url)
  );
}

function destination(url) {
  return url.replace(/[()]/g, "\\$&");
}

function cardOf(node) {
  const url = attrOf(node, "url");
  if (url === "") return "";
  return allowedUrl(url) ? "[" + escapeText(url) + "](" + destination(url) + ")" : escapeText(url);
}

const BREAK = { break: true };

// The inline Markdown of `content`. A hard break is a space in a heading. Leading and trailing
// breaks and spaces are removed.
function inlineOf(content, depth, walk, heading) {
  if (!Array.isArray(content)) return "";
  const items = [];
  for (const node of content) {
    if (!visit(walk)) break;
    if (!inDepth(depth, walk)) continue;
    const item = inlineItemOf(node, depth, walk);
    if (item === null) continue;
    const last = items[items.length - 1];
    if (item.marks && last && last.marks && sameMarks(last.marks, item.marks)) {
      last.text += item.text;
    } else {
      items.push(item);
    }
  }
  const parts = items.map((item) => {
    if (item.marks) return textOf(item);
    return item === BREAK && heading ? " " : item === BREAK ? BREAK : item.raw;
  });
  let from = 0;
  let to = parts.length;
  while (from < to && (parts[from] === BREAK || parts[from].trim() === "")) from += 1;
  while (to > from && (parts[to - 1] === BREAK || parts[to - 1].trim() === "")) to -= 1;
  if (from === to) return "";
  const pieces = parts.slice(from, to).map((part) => (part === BREAK ? "\\\n" : part));
  pieces[0] = pieces[0].trimStart();
  pieces[pieces.length - 1] = pieces[pieces.length - 1].trimEnd();
  return pieces.join("");
}

function sameMarks(a, b) {
  return (
    a.strong === b.strong && a.em === b.em && a.strike === b.strike && a.code === b.code &&
    a.link === b.link
  );
}

// An inline node as a marked text item, the hard break, or a raw piece of Markdown.
function inlineItemOf(node, depth, walk) {
  switch (typeOf(node)) {
    case null:
      return null;
    case "text":
      return { text: plain(node.text), marks: marksOf(node.marks) };
    case "hardBreak":
      return BREAK;
    case "mention": {
      const text = attrOf(node, "text");
      if (text === "") return { raw: "@user" };
      return { raw: "@" + escapeText(text.startsWith("@") ? text.slice(1) : text) };
    }
    case "emoji": {
      const text = attrOf(node, "text") || attrOf(node, "shortName");
      return text === "" ? null : { raw: escapeText(text) };
    }
    case "status": {
      const text = attrOf(node, "text");
      return text === "" ? null : { raw: escapeText(text) };
    }
    case "inlineCard": {
      const card = cardOf(node);
      return card === "" ? null : { raw: card };
    }
    case "mediaInline":
      return { raw: "\\[attachment\\]" };
    default: {
      const text = otherInline(node, depth, walk);
      return text === "" ? null : { raw: text };
    }
  }
}

// A node of another type where text is expected: its children's inline content joined with a
// space, else its string attrs.text.
function otherInline(node, depth, walk) {
  if (!Array.isArray(node.content)) {
    const text = attrOf(node, "text");
    return text === "" ? "" : escapeText(text);
  }
  const parts = [];
  for (const child of node.content) {
    if (!visit(walk)) break;
    if (!inDepth(depth + 1, walk)) continue;
    const type = typeOf(child);
    let text = "";
    if (type === "paragraph") {
      text = inlineOf(child.content, depth + 2, walk, false);
    } else if (INLINE.has(type)) {
      text = pieceOf(inlineItemOf(child, depth + 1, walk));
    } else if (type !== null) {
      text = otherInline(child, depth + 1, walk);
    }
    if (text !== "") parts.push(text);
  }
  return parts.join(" ");
}

// An inline item as Markdown, a hard break as a space.
function pieceOf(item) {
  if (item === null) return "";
  if (item === BREAK) return " ";
  return item.marks ? textOf(item) : item.raw;
}

// The supported marks of a text node: strong, em, strike, code and an allowed link. Any other
// mark, and a link that isn't allowed, is dropped with its text kept.
function marksOf(marks) {
  const set = { strong: false, em: false, strike: false, code: false, link: null };
  if (!Array.isArray(marks)) return set;
  for (const mark of marks) {
    switch (typeOf(mark)) {
      case "strong":
        set.strong = true;
        break;
      case "em":
        set.em = true;
        break;
      case "strike":
        set.strike = true;
        break;
      case "code":
        set.code = true;
        break;
      case "link": {
        const href = isObject(mark.attrs) ? str(mark.attrs.href) : "";
        if (allowedUrl(href)) set.link = href;
        break;
      }
      default:
        break;
    }
  }
  return set;
}

// A text item as Markdown: code innermost, then strike, em and strong, and the link outermost.
function textOf(item) {
  const { text, marks } = item;
  let out = marks.code ? codeSpan(text) : escapeText(text);
  if (marks.strike) out = delimited(out, "~~");
  if (marks.em) out = delimited(out, "*");
  if (marks.strong) out = delimited(out, "**");
  if (marks.link !== null) {
    out = "[" + (out === "" ? escapeText(marks.link) : out) + "](" + destination(marks.link) + ")";
  }
  return out;
}

function codeSpan(text) {
  if (text === "") return "";
  const fence = "`".repeat(longestRun(text) + 1);
  const pad = /^[` ]|[` ]$/.test(text) ? " " : "";
  return fence + pad + text + pad + fence;
}

// `text` between `mark`s, with its leading and trailing spaces outside them. Text of spaces
// only gets none.
function delimited(text, mark) {
  const core = text.trim();
  if (core === "") return text;
  const lead = text.slice(0, text.indexOf(core));
  return lead + mark + core + mark + text.slice(lead.length + core.length);
}
