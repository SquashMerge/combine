import { ok, ref } from "@combine/loader";

const TYPE = "combine/issue@1";
const SOURCE = "linear/list_issues";
const LIMIT_MAX = 20;
const DEPTH_MAX = 3;

export default async function load(ctx) {
  const params = ctx.params;
  const sizes = [params.page_size, params.linear_page_size, params.shared_page_size]
    .filter((size) => size !== undefined);
  if (!matches(WORKSPACE, params.workspace) || !matches(TEAM, params.team)
      || sizes.some((size) => !Number.isInteger(size) || size < 1 || size > 200)) {
    return listError("source_failed", "Linear panel parameters are invalid");
  }
  const workspace = params.workspace.toLowerCase();
  const team = params.team.toUpperCase();
  const limit = Math.min(sizes[0] ?? LIMIT_MAX, LIMIT_MAX);
  const requested = ctx.page.cursor;
  if (requested !== null && requested !== "2" && requested !== "3") {
    return listError("source_failed", "Linear snapshot cursor is invalid");
  }
  const depth = requested === null ? 1 : Number(requested);

  // A Combine page replaces the draw with a whole prefix, so replay from the start.
  const records = [];
  const ids = new Set();
  const keys = new Set();
  const cursors = new Set();
  let cursor = null;
  for (let page = 1; page <= depth; page++) {
    const args = { team, limit, orderBy: "updatedAt" };
    if (cursor !== null) args.cursor = cursor;
    try {
      const response = payloadOf(await ctx.mcp.call("linear", "list_issues", args));
      const { issues, hasNextPage } = response;
      if (!Array.isArray(issues) || issues.length > limit || typeof hasNextPage !== "boolean") {
        throw new Malformed();
      }
      for (const issue of issues) {
        const { id, record } = mapIssue(issue, workspace, team);
        if (ids.has(id) || keys.has(record.ref.id)) throw new Malformed();
        ids.add(id);
        keys.add(record.ref.id);
        records.push(record);
      }
      if (!hasNextPage) return snapshot(records, null, false);
      cursor = boundedString(response.cursor, 2048);
      if (issues.length === 0 || cursors.has(cursor)) throw new Malformed();
      cursors.add(cursor);
    } catch (error) {
      if (error instanceof Malformed) {
        return listError("source_failed", "Linear returned a malformed response");
      }
      const failure = sourceFailure(error);
      return listError(failure.code, failure.message);
    }
  }
  return snapshot(records, depth < DEPTH_MAX ? String(depth + 1) : null, depth === DEPTH_MAX);
}

function snapshot(records, next, truncated) {
  return ok(TYPE, records, { page: { next_cursor: next, truncated } });
}

function listError(code, message) {
  return ok(TYPE, [], {
    page: { next_cursor: null, truncated: false },
    errors: [{ source: SOURCE, code, message }],
  });
}

// --- Receipt and issue mapping, also needed by the detail loader. A loader can import
// only @combine/loader, so the two loaders can't share a module.

const WORKSPACE = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/;
const TEAM = /^[A-Za-z][A-Za-z0-9_]{0,15}$/;
const KEY = /^[A-Za-z][A-Za-z0-9_]{0,15}-[1-9][0-9]{0,15}$/;
const UUID = /^[A-Fa-f0-9]{8}-[A-Fa-f0-9]{4}-[A-Fa-f0-9]{4}-[A-Fa-f0-9]{4}-[A-Fa-f0-9]{12}$/;
const STATES = new Map([
  ["triage", "Open"], ["backlog", "Open"], ["unstarted", "Open"],
  ["started", "InProgress"], ["completed", "Closed"], ["canceled", "Closed"], ["duplicate", "Closed"],
]);
const PRIORITIES = ["None", "Urgent", "High", "Medium", "Low"];
const PAYLOAD_MAX = 256 * 1024;
const ISSUE_MAX = 8 * 1024;

class Malformed extends Error {}

function sourceFailure(error) {
  if (error?.name !== "SourceError") throw error;
  switch (error.code) {
    case "auth_required":
      return { code: error.code, message: "MCP server authentication is required" };
    case "source_timeout":
      return { code: error.code, message: "MCP source timed out" };
    case "rate_limited":
      return { code: error.code, message: "MCP source is backing off" };
    case "source_failed":
      return { code: "source_failed", message: "MCP source failed" };
    case "bad_args":
      return { code: "source_failed", message: "Invalid MCP call arguments" };
    case "cancelled":
      return { code: "source_failed", message: "MCP call was cancelled" };
    default:
      throw error; // Includes not_approved, which the host reports as a run refusal.
  }
}

function payloadOf(reply) {
  object(reply);
  if (reply.structuredContent != null) {
    const payload = object(reply.structuredContent);
    if (utf8Bytes(JSON.stringify(payload)) > PAYLOAD_MAX) throw new Malformed();
    return payload;
  }
  if (!Array.isArray(reply.content)) throw new Malformed();
  const text = reply.content.find((entry) => entry?.type === "text")?.text;
  if (typeof text !== "string" || utf8Bytes(text) > PAYLOAD_MAX) throw new Malformed();
  try {
    return object(JSON.parse(text));
  } catch (error) {
    if (error instanceof SyntaxError) throw new Malformed();
    throw error;
  }
}

function mapIssue(value, workspace, team) {
  const issue = object(value);
  if (!matches(UUID, issue.id)) throw new Malformed();
  const identity = issueRef(issue, workspace, team);
  const state = STATES.get(issue.statusType);
  if (state === undefined) throw new Malformed();
  const record = {
    ref: identity,
    title: cut(issue.title, 512),
    state,
    native_state: cut(issue.status, 256, true),
    url: issue.url,
    assignees: issue.assignee == null ? [] : [cut(issue.assignee, 64, true)],
    labels: labelsOf(issue.labels),
    updated_at: dateTime(issue.updatedAt),
  };
  if (issue.priority != null) {
    const { value, name } = object(issue.priority);
    if (!Number.isInteger(value) || value < 0 || value >= PRIORITIES.length) throw new Malformed();
    record.priority = PRIORITIES[value];
    record.native_priority = cut(name, 256, true);
  }
  if (utf8Bytes(JSON.stringify(record)) > ISSUE_MAX) throw new Malformed();
  return { id: issue.id.toLowerCase(), record };
}

function issueRef(issue, workspace, team) {
  const url = boundedString(issue.url, 4096);
  // Match the authority before parsing the path. Query and fragment aren't path segments.
  if (!/^[Hh][Tt][Tt][Pp][Ss]:\/\/linear\.app\//.test(url)
      || /[\u0000-\u0020\u007f-\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\\]/.test(url)
      || /%(?![A-Fa-f0-9]{2})/.test(url)) {
    throw new Malformed();
  }
  const path = url.slice("https://linear.app/".length).split(/[?#]/, 1)[0].split("/");
  if (path.some((segment) => /^\.{1,2}$/.test(segment.replace(/%2e/gi, ".")))) throw new Malformed();
  const [slug, kind, identifier] = path;
  if (!matches(WORKSPACE, slug) || slug.toLowerCase() !== workspace || kind !== "issue"
      || !matches(KEY, identifier)) {
    throw new Malformed();
  }
  const key = identifier.toUpperCase();
  if (key.split("-", 1)[0] !== team
      || (issue.identifier !== undefined
        && (!matches(KEY, issue.identifier) || issue.identifier.toUpperCase() !== key))) {
    throw new Malformed();
  }
  return ref("linear", "linear.app", workspace + "/" + team, key);
}

function object(value) {
  if (value == null || typeof value !== "object" || Array.isArray(value)) throw new Malformed();
  return value;
}

function matches(pattern, value) {
  return typeof value === "string" && pattern.test(value);
}

function labelsOf(labels) {
  if (labels == null) return [];
  if (!Array.isArray(labels)) throw new Malformed();
  const out = [];
  for (const label of labels) {
    const text = cut(label, 64, true);
    if (out.length < 16) out.push(text);
  }
  return out;
}

function utf8Width(code) {
  if (code < 0x80) return 1;
  if (code < 0x800) return 2;
  if (code >= 0xd800 && code <= 0xdfff) throw new Malformed();
  return code < 0x10000 ? 3 : 4;
}

function utf8Bytes(text) {
  let bytes = 0;
  for (const char of text) bytes += utf8Width(char.codePointAt(0));
  return bytes;
}

// The registry's string budgets count JSON escapes, with six bytes for any C0 control.
function escapedWidth(code) {
  if (code < 0x20) return 6;
  if (code === 0x22 || code === 0x5c) return 2;
  return utf8Width(code);
}

function boundedString(value, max) {
  if (typeof value !== "string" || value === "") throw new Malformed();
  let bytes = 0;
  for (const char of value) {
    bytes += escapedWidth(char.codePointAt(0));
    if (bytes > max) throw new Malformed();
  }
  return value;
}

function cut(value, max, nonempty = false) {
  if (typeof value !== "string" || (nonempty && value === "")) throw new Malformed();
  let bytes = 0;
  let end = 0;
  for (const char of value) {
    bytes += escapedWidth(char.codePointAt(0));
    if (bytes <= max - 3) end += char.length;
  }
  return bytes <= max ? value : value.slice(0, end) + "…";
}

function daysInMonth(year, month) {
  if (month === 2) return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0) ? 29 : 28;
  return month === 4 || month === 6 || month === 9 || month === 11 ? 30 : 31;
}

const DATE_TIME = /^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:[Zz]|([+-])(\d{2}):(\d{2}))$/;

function dateTime(text) {
  if (typeof text !== "string" || text.length > 4096) throw new Malformed();
  const match = DATE_TIME.exec(text);
  if (!match) throw new Malformed();
  const [hour, minute, second] = match.slice(4, 7).map(Number);
  let [year, month, day] = match.slice(1, 4).map(Number);
  const offsetHour = Number(match[8] ?? 0);
  const offsetMinute = Number(match[9] ?? 0);
  if (month < 1 || month > 12 || day < 1 || day > daysInMonth(year, month)
      || hour > 23 || minute > 59 || second > 60 || offsetHour > 23 || offsetMinute > 59) {
    throw new Malformed();
  }
  if (second === 60) {
    // The registry checks leap seconds at the UTC month end, not the local date.
    const offset = (match[7] === "-" ? -1 : 1) * (offsetHour * 60 + offsetMinute);
    const utc = hour * 60 + minute - offset;
    if ((utc + 1440) % 1440 !== 1439) throw new Malformed();
    day += Math.floor(utc / 1440);
    if (day === 0) {
      month--;
      if (month === 0) {
        month = 12;
        year--;
      }
      day = daysInMonth(year, month);
    }
    if (day !== daysInMonth(year, month)) throw new Malformed();
  }
  return text;
}
