import { ok, ref } from "@combine/loader";

const TYPE = "combine/issue_detail@1";
const SOURCE = "github-issue-detail";
const SITE = "github.com";
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;
const ISSUE_URL = /^https:\/\/([A-Za-z.]+)\/([^/]+\/[^/]+)\/issues\/([1-9][0-9]*)$/;
// What a comment is known by. One without them is still shown, but can't be commented on in Combine.
const COMMENT_ID = /^[A-Za-z0-9_=-]{1,512}$/;
// A comment's link, at most as long as Combine types one. Any other that the record's check might
// refuse is left out: it must not cost the user the whole detail.
const LINK_MAX = 300;
const LINK_REST = /^(?:[A-Za-z0-9._~\/?#=&+:@!$'()*,;-]|%[A-Fa-f0-9]{2})+$/;
const LINK_START = "https://github.com/";
const ISSUE_BYTES = 8192;
const DETAIL_BYTES = 262144;

export default async function load(ctx) {
  const selected = selectionOf(ctx);
  if (selected === null) return ok(TYPE, []);
  const { scope, id } = selected;
  let data;
  try {
    data = await ctx.cli.run(SOURCE, { number: Number(id), repo: `${SITE}/${scope}` });
  } catch (error) {
    return sourceFailure(error);
  }
  try {
    return ok(TYPE, [detailOf(data, scope, id)]);
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return failed("source_failed", "gh returned invalid issue detail data");
  }
}

function selectionOf(ctx) {
  let state;
  try {
    state = ctx.state;
  } catch (error) {
    if (error instanceof TypeError && error.message.startsWith("ctx.state isn't available:")) {
      return null;
    }
    throw error;
  }
  const selected = state.selected_issue;
  if (!selected || !asciiEquals(selected.backend, "github") || !asciiEquals(selected.site, SITE)) {
    return null;
  }
  const { scope, id } = selected;
  if (typeof scope !== "string" || !SCOPE.test(scope) ||
      typeof id !== "string" || !/^[1-9][0-9]{0,9}$/.test(id) || Number(id) > 2147483647) {
    return null;
  }
  return { scope: scope.toLowerCase(), id };
}

function asciiEquals(value, lower) {
  return typeof value === "string" && /^[A-Za-z.]+$/.test(value) && value.toLowerCase() === lower;
}

function detailOf(data, scope, id) {
  const issue = issueOf(object(data), scope, id);
  const body_markdown = clip(data.body, 65536);
  const source = array(data.comments);
  const candidates = [];
  for (const raw of source) {
    const comment = commentOf(raw);
    if (comment !== null && candidates.length < 100) {
      candidates.push({ comment, bytes: compactBytes(comment) });
    }
  }

  const detail = { issue, body_markdown, comments: [], comments_coverage: "All comments shown" };
  const allBytes = candidates.reduce((bytes, candidate, index) =>
    bytes + candidate.bytes + (index === 0 ? 0 : 1), compactBytes(detail));
  if (candidates.length === source.length && allBytes <= DETAIL_BYTES) {
    detail.comments = candidates.map(({ comment }) => comment);
    return detail;
  }
  // The total itself takes space. Budget it before choosing a prefix of intact comments.
  delete detail.comments_coverage;
  detail.comments_total = source.length;
  let bytes = compactBytes(detail);
  for (const { comment, bytes: size } of candidates) {
    bytes += size + (detail.comments.length === 0 ? 0 : 1);
    // A total must exceed the comments beside it, though it is shorter than the coverage it replaced.
    if (bytes > DETAIL_BYTES || detail.comments.length + 1 === source.length) break;
    detail.comments.push(comment);
  }
  return detail;
}

function issueOf(data, scope, id) {
  const url = typeof data.url === "string" && ISSUE_URL.exec(data.url);
  if (data.number !== Number(id) || !url || !asciiEquals(url[1], SITE) ||
      !SCOPE.test(url[2]) || url[2].toLowerCase() !== scope || url[3] !== id) {
    throw new Malformed();
  }
  const native_state = data.state;
  const state = asciiEquals(native_state, "open") ? "Open"
    : asciiEquals(native_state, "closed") ? "Closed" : null;
  if (state === null) throw new Malformed();
  const issue = {
    ref: ref("github", SITE, scope, id),
    title: clip(data.title, 512),
    state,
    native_state,
    url: data.url,
    updated_at: timestamp(data.updatedAt),
    assignees: [],
    labels: [],
  };
  let bytes = compactBytes(issue);
  if (bytes > ISSUE_BYTES) throw new Malformed();
  bytes = retainTags(array(data.assignees), "login", issue.assignees, bytes);
  retainTags(array(data.labels), "name", issue.labels, bytes);
  return issue;
}

function retainTags(source, key, tags, bytes) {
  let full = false;
  for (const entry of source) {
    const value = clip(object(entry)[key], 4096);
    if (value === "") throw new Malformed();
    if (full || tags.length === 64) continue;
    const next = bytes + compactBytes(value) + (tags.length === 0 ? 0 : 1);
    if (next > ISSUE_BYTES) {
      full = true;
    } else {
      tags.push(value);
      bytes = next;
    }
  }
  return bytes;
}

function commentOf(raw) {
  const data = object(raw);
  const login = object(data.author).login;
  const created_at = timestamp(data.createdAt);
  const author = login === "" ? "Unknown author" : login;
  const body_markdown = data.body;
  const authorFits = fits(author, 4096);
  const bodyFits = fits(body_markdown, 16384);
  return authorFits && bodyFits ? { author, created_at, body_markdown, ...namesOf(data) } : null;
}

function namesOf({ id, url }) {
  return {
    ...(typeof id === "string" && COMMENT_ID.test(id) ? { id } : {}),
    ...linkOf(url),
  };
}

function linkOf(value) {
  if (typeof value !== "string" || value.length > LINK_MAX) return {};
  const rest = value.slice(LINK_START.length);
  return value.slice(0, LINK_START.length).toLowerCase() === LINK_START && LINK_REST.test(rest)
    ? { url: LINK_START + rest } : {};
}

function object(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw new Malformed();
  return value;
}

function array(value) {
  if (value === null) return [];
  if (!Array.isArray(value)) throw new Malformed();
  return value;
}

function timestamp(value) {
  const date = typeof value === "string" &&
    /^([0-9]{4})-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](?:\.[0-9]{1,9})?(?:Z|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])$/.exec(value);
  if (!date || value === "0001-01-01T00:00:00Z") throw new Malformed();
  const [, year, month, day] = date.map(Number);
  const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  if (day > days[month - 1]) throw new Malformed();
  return value;
}

function utf8Bytes(code) {
  if (code >= 0xd800 && code <= 0xdfff) throw new Malformed();
  if (code < 0x80) return 1;
  if (code < 0x800) return 2;
  if (code < 0x10000) return 3;
  return 4;
}

// Field caps count escapes conservatively; aggregate caps count the compact JSON itself.
function escapedBytes(code) {
  if (code < 0x20) return 6;
  if (code === 0x22 || code === 0x5c) return 2;
  return utf8Bytes(code);
}

function prefixEnd(value, max) {
  if (typeof value !== "string") throw new Malformed();
  let bytes = 0;
  let end = 0;
  // Check Unicode even after the prefix stops fitting.
  for (const scalar of value) {
    bytes += escapedBytes(scalar.codePointAt(0));
    if (bytes <= max) end += scalar.length;
  }
  return end;
}

function clip(value, max) {
  const end = prefixEnd(value, max);
  return value.slice(0, end);
}

function fits(value, max) {
  return prefixEnd(value, max) === value.length;
}

function compactBytes(value) {
  let bytes = 0;
  for (const scalar of JSON.stringify(value)) bytes += utf8Bytes(scalar.codePointAt(0));
  return bytes;
}

function sourceFailure(error) {
  if (!error || error.name !== "SourceError" || error.code === "not_approved") throw error;
  if (error.code === "source_timeout") return failed("source_timeout", "gh didn't answer in time");
  if (error.code === "rate_limited") return failed("rate_limited", "gh is waiting out its backoff");
  if (error.code === "source_failed" && error.message.endsWith("exited with status 4")) {
    return failed("auth_required", "gh isn't signed in to GitHub on this host: run gh auth login");
  }
  return failed("source_failed", "gh couldn't fetch issue detail");
}

function failed(code, message) {
  return ok(TYPE, [], { errors: [{ source: SOURCE, code, message }] });
}

class Malformed extends Error {}
