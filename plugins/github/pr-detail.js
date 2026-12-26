import { ok, ref } from "@combine/loader";

const TYPE = "combine/pull_request_detail@1";
const SOURCE = "github-pr-detail";
const SITE = "github.com";
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;
const PR_URL = /^https:\/\/([A-Za-z.]+)\/([^/]+\/[^/]+)\/pull\/([1-9][0-9]*)$/;
const PR_BYTES = 8192;
// What a comment is known by. One without them is still shown, but can't be commented on in Combine.
const COMMENT_ID = /^[A-Za-z0-9_=-]{1,512}$/;
// A comment's link, at most as long as Combine types one. Any other that the record's check might
// refuse is left out: it must not cost the user the whole detail.
const LINK_MAX = 300;
const LINK_REST = /^(?:[A-Za-z0-9._~\/?#=&+:@!$'()*,;-]|%[A-Fa-f0-9]{2})+$/;
const LINK_START = "https://github.com/";
const DETAIL_BYTES = 262144;
const REVIEWS_SOURCE = "github-pr-review";
const REVIEWS_MAX = 50;
const REVIEWS_BYTES = 65536;
const REVIEW_BYTES = 16384;
// A run has 10 s. The reviews aren't asked for later than this, so a slow detail still arrives.
const REVIEWS_START_MS = 5000;
// After this the reviews are left out, even fetched ones: the rest of the run is for the details.
const REVIEWS_END_MS = 7000;
const VERDICTS = {
  APPROVED: "Approved", CHANGES_REQUESTED: "Changes requested",
  COMMENTED: "Commented", DISMISSED: "Dismissed",
};
const PASSING = ["SUCCESS", "NEUTRAL", "SKIPPED"];
const FAILING = ["FAILURE", "ERROR", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE"];

export default async function load(ctx) {
  const started = Date.now();
  const selected = selectionOf(ctx);
  if (selected === null) return ok(TYPE, []);
  const { scope, id } = selected;
  let data;
  try {
    data = await ctx.cli.run(SOURCE, { number: Number(id), repo: `${SITE}/${scope}` });
  } catch (error) {
    return sourceFailure(error);
  }
  let detail;
  try {
    detail = detailOf(object(data), scope, id);
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return failed("source_failed", "gh pr view returned unusable data.");
  }
  // From here the details are safe: whatever fails costs the reviews only.
  const inTime = () => {
    if (Date.now() - started >= REVIEWS_END_MS) throw new TooLate();
  };
  try {
    const connection = await reviewsOf(ctx, scope, id, started);
    const result = ok(TYPE, [detailOf(data, scope, id, reviewsFrom(connection, inTime))]);
    // The daemon refuses a whole result for one bad value, and the details with it: ask it first.
    if (ctx.check(result) !== null) throw new Malformed();
    inTime();
    return result;
  } catch (error) {
    return ok(TYPE, [detail], { errors: [reviewsFailure(error)] });
  }
}

async function reviewsOf(ctx, scope, id, started) {
  if (Date.now() - started >= REVIEWS_START_MS) throw new TooLate();
  const [owner, name] = scope.split("/");
  const answer = await ctx.cli.run(REVIEWS_SOURCE, {
    owner: `owner=${owner}`, name: `name=${name}`, number: `number=${id}`,
    threads: "threads=0", reviews: "reviews=50",
  });
  const pull = object(object(object(object(answer).data).repository).pullRequest);
  if (!isSelected(pull.url, scope, id)) throw new Malformed();
  return object(pull.reviews);
}

// The submitted reviews, oldest first. One that only carries line comments, with no verdict and
// no text, is left out: its comments are in the diff.
function reviewsFrom({ totalCount, nodes }, inTime) {
  if (!Number.isSafeInteger(totalCount) || !Array.isArray(nodes) || totalCount < nodes.length) {
    throw new Malformed();
  }
  const reviews = [];
  let left = 0;
  let bytes = 0;
  for (const raw of nodes) {
    inTime();
    const review = object(raw);
    const native = string(review.state);
    const body = string(review.body);
    if (native === "PENDING" || (native === "COMMENTED" && body.trim() === "")) {
      left += 1;
      continue;
    }
    if (!Object.hasOwn(VERDICTS, native)) throw new Malformed();
    reviews.push({
      author: clip(authorOf(review.author), 4096), state: VERDICTS[native],
      submitted_at: string(review.submittedAt), url: string(review.url), body_markdown: clip(body, REVIEW_BYTES),
    });
  }
  reviews.sort((a, b) => Date.parse(a.submitted_at) - Date.parse(b.submitted_at));
  // When they don't all fit, the oldest go.
  let from = reviews.length;
  while (from > 0 && reviews.length - from < REVIEWS_MAX) {
    bytes += compactBytes(reviews[from - 1]) + 1;
    if (bytes > REVIEWS_BYTES) break;
    from -= 1;
  }
  return { reviews: reviews.slice(from), total: totalCount - left };
}

function isSelected(value, scope, id) {
  const url = typeof value === "string" && PR_URL.exec(value);
  return Boolean(url) && asciiEquals(url[1], SITE) && SCOPE.test(url[2]) &&
    url[2].toLowerCase() === scope && url[3] === id;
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
  const selected = state?.selected_pr;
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

function detailOf(data, scope, id, reviewed) {
  const pull_request = pullOf(data, scope, id);
  const body_markdown = clip(data.body, 65536);
  const source = array(data.comments);
  const candidates = [];
  for (const raw of source) {
    const entry = object(raw);
    const author = authorOf(entry.author);
    const created_at = string(entry.createdAt);
    const body = string(entry.body);
    const authorFits = prefixEnd(author, 4096) === author.length;
    const bodyFits = prefixEnd(body, 16384) === body.length;
    if (authorFits && bodyFits && candidates.length < 100) {
      candidates.push({ author, created_at, body_markdown: body, ...namesOf(entry) });
    }
  }

  const detail = { pull_request, body_markdown, comments: candidates };
  if (reviewed !== undefined && reviewed.total > 0) {
    detail.reviews = reviewed.reviews;
    if (reviewed.total > reviewed.reviews.length) detail.reviews_total = reviewed.total;
  }
  if (candidates.length === source.length && compactBytes(detail) <= DETAIL_BYTES) return detail;
  // Reserve the coverage field before retaining any whole comments.
  detail.comments = [];
  detail.comments_total = source.length;
  let bytes = compactBytes(detail);
  for (const comment of candidates) {
    bytes += compactBytes(comment) + (detail.comments.length ? 1 : 0);
    if (bytes > DETAIL_BYTES) break;
    detail.comments.push(comment);
  }
  return detail;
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

function pullOf(data, scope, id) {
  if (data.number !== Number(id) || !isSelected(data.url, scope, id)) throw new Malformed();
  const { additions, deletions } = data;
  if (![additions, deletions].every((n) => Number.isSafeInteger(n) && n >= 0)) throw new Malformed();
  const display = {
    title: clip(nonempty(data.title), 512),
    author: clip(pullAuthorOf(data.author), 4096),
    head: clip(nonempty(data.headRefName), 4096),
    base: clip(nonempty(data.baseRefName), 4096),
  };
  const pull = {
    ref: ref("github", SITE, scope, id),
    ...display,
    url: data.url,
    state: stateOf(data),
    updated_at: string(data.updatedAt),
    review: { state: reviewOf(string(data.reviewDecision)) },
    checks: checksOf(data.statusCheckRollup),
    additions,
    deletions,
    assignees: [],
  };
  let remaining = PR_BYTES - compactBytes(pull);
  if (remaining < 0) {
    // Keep at least one scalar in every required display field before distributing space.
    for (const key of Object.keys(display)) pull[key] = display[key][Symbol.iterator]().next().value;
    remaining = PR_BYTES - compactBytes(pull);
    if (remaining < 0) throw new Malformed();
    for (const key of Object.keys(display)) {
      const first = pull[key];
      const suffix = display[key].slice(first.length);
      const extra = suffix.slice(0, prefixEnd(suffix, remaining, jsonScalarBytes));
      pull[key] += extra;
      remaining -= compactBytes(extra) - 2;
    }
  }
  let full = false;
  for (const raw of array(data.assignees)) {
    const login = clip(nonempty(object(raw).login), 4096);
    if (full || pull.assignees.length === 64) continue;
    const bytes = compactBytes(login) + (pull.assignees.length ? 1 : 0);
    if (bytes > remaining) {
      full = true;
    } else {
      pull.assignees.push(login);
      remaining -= bytes;
    }
  }
  return pull;
}

function stateOf(data) {
  if (typeof data.isDraft !== "boolean") throw new Malformed();
  switch (string(data.state).toUpperCase()) {
    case "OPEN": return data.isDraft ? "Draft" : "Open";
    case "CLOSED": return "Closed";
    case "MERGED": return "Merged";
    default: throw new Malformed();
  }
}

function reviewOf(word) {
  switch (word.toUpperCase()) {
    case "APPROVED": return "Approved";
    case "CHANGES_REQUESTED": return "ChangesRequested";
    case "REVIEW_REQUIRED": return "ReviewRequired";
    default: return "None";
  }
}

function checksOf(rollup) {
  const checks = array(rollup);
  let failed = 0;
  let pending = false;
  for (const raw of checks) {
    const check = object(raw);
    const status = check.status === undefined ? "" : string(check.status).toUpperCase();
    const conclusion = check.conclusion === undefined ? "" : string(check.conclusion).toUpperCase();
    const state = check.state === undefined ? "" : string(check.state).toUpperCase();
    if (status === "" && state === "") throw new Malformed();
    const word = status === "COMPLETED" ? conclusion : status || state;
    if (FAILING.includes(word)) failed += 1;
    else if (!PASSING.includes(word)) pending = true;
  }
  const total = checks.length;
  return { state: failed ? "Failing" : pending ? "Pending" : total ? "Passing" : "None", total, failed };
}

function pullAuthorOf(actor) {
  // gh marshals a missing PR actor as an app with an empty login suffix.
  return actor?.is_bot === true && actor.login === "app/" ? "ghost" : authorOf(actor);
}

function authorOf(actor) {
  return actor === null ? "ghost" : string(object(actor).login) || "ghost";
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

function string(value) {
  if (typeof value !== "string") throw new Malformed();
  return value;
}

function nonempty(value) {
  if (string(value) === "") throw new Malformed();
  return value;
}

function utf8Bytes(code) {
  if (code >= 0xd800 && code <= 0xdfff) throw new Malformed();
  if (code < 0x80) return 1;
  if (code < 0x800) return 2;
  if (code < 0x10000) return 3;
  return 4;
}

function escapedBytes(code) {
  if (code < 0x20) return 6;
  if (code === 0x22 || code === 0x5c) return 2;
  return utf8Bytes(code);
}

function jsonScalarBytes(code) {
  return code === 8 || code === 9 || code === 10 || code === 12 || code === 13 ? 2 : escapedBytes(code);
}

function prefixEnd(value, max, size = escapedBytes) {
  let bytes = 0;
  let end = 0;
  for (const scalar of value) {
    bytes += size(scalar.codePointAt(0));
    if (bytes <= max) end += scalar.length;
  }
  return end;
}

function clip(value, max) {
  return string(value).slice(0, prefixEnd(value, max));
}

function compactBytes(value) {
  let bytes = 0;
  for (const scalar of JSON.stringify(value)) bytes += utf8Bytes(scalar.codePointAt(0));
  return bytes;
}

function sourceFailure(error) {
  if (!error || error.name !== "SourceError" || error.code === "not_approved") throw error;
  const { code, message } = problemOf(error, "gh couldn't fetch pull request detail");
  return failed(code, message);
}

function reviewsFailure(error) {
  const say = (code, text) => ({ source: REVIEWS_SOURCE, code, message: `Reviewers' comments: ${text}` });
  if (error instanceof TooLate) return say("source_timeout", "gh didn't answer in time");
  if (error?.name !== "SourceError") {
    return say("source_failed", error instanceof Malformed
      ? "gh api graphql returned unusable data." : "they couldn't be read.");
  }
  if (error.code === "not_approved") {
    return { source: REVIEWS_SOURCE, code: "source_failed",
      message: "Reviewers' comments need the new source github-pr-review: run combine plugin setup github on this host, or approve it in Plugins" };
  }
  const { code, message } = problemOf(error, "gh couldn't fetch the reviews");
  return say(code, message);
}

function problemOf(error, other) {
  const { code, message } = error;
  if (code === "source_timeout") return { code, message: "gh didn't answer in time" };
  if (code === "rate_limited") return { code, message: "gh is waiting out its backoff" };
  if (code === "source_failed" && message.endsWith("exited with status 4")) {
    return { code: "auth_required", message: "gh isn't signed in to GitHub on this host: run gh auth login" };
  }
  return { code: "source_failed", message: code === "source_failed" ? message : other };
}

function failed(code, message) {
  return ok(TYPE, [], { errors: [{ source: SOURCE, code, message }] });
}

class Malformed extends Error {}

class TooLate extends Error {}
