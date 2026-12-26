import { ok } from "@combine/loader";

const TYPE = "combine/diff@1";
const SOURCE = "github-pr-diff";
const SITE = "github.com";
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;
const PULL_URL = /^https:\/\/([A-Za-z.]+)\/([^/]+\/[^/]+)\/pull\/([1-9][0-9]*)$/;
const HEADER = "diff --git ";
const PATCH_BYTES = 196608;
const RECORD_BYTES = 262144;
const RESULT_BYTES = 983040;
const MAX_FILES = 1000;
const THREADS_SOURCE = "github-pr-review";
const BRANCH_SOURCE = "github-branch-pr";
// A file's threads take at most this, and never more than its record leaves beside the patch.
const THREADS_BYTES = 60000;
const THREADS_KEY_BYTES = ',"threads":'.length;
// A run has 10 s. No request for threads starts later than this, so there is time to attach them.
const THREADS_START_MS = 5000;
// After this the threads are left out, even fetched ones: the rest of the run is for the diff.
const THREADS_END_MS = 7000;
const THREADS_MAX = 100;
const COMMENTS_MAX = 10;
const COMMENT_BYTES = 4000;
const AUTHOR_BYTES = 256;
const QUOTE_LINES = 20;
const CONTEXT_LINES = 3;
const QUOTE_LINE_BYTES = 400;
const QUOTE_BYTES = 2000;
// Git's SHA-1 and SHA-256 object IDs for the empty blob.
const EMPTY_BLOBS = [
  "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
  "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
];

// Every offered cursor has the same encoded size.
const ANY_CURSOR = "d1.00000000.0000001";
const FINAL_BYTES = compactBytes(pageOf([], null));
const MORE_BYTES = compactBytes(pageOf([], ANY_CURSOR));

export default async function load(ctx) {
  const started = Date.now();
  // This loader also fills `branch-review`, whose kind has no paging, so its ctx has no page.
  if (!("page" in ctx)) return branchReview(ctx, started);
  const selected = selectionOf(ctx);
  if (selected === null) return pageOf([], null);
  const { scope, id } = selected;
  let data;
  try {
    data = await ctx.cli.run(SOURCE, { number: Number(id), repo: `${SITE}/${scope}` });
  } catch (error) {
    return sourceFailure(error);
  }
  let page;
  try {
    requireDiff(typeof data?.text === "string");
    page = diffPage(data.text, scope, id, ctx.page.cursor);
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return failed("source_failed", "gh pr diff returned an unsupported or malformed diff.");
  }
  if (page === null) {
    return failed("source_failed", "Diff continuation is no longer valid; refresh to load the first page.");
  }
  // Let go of the patch text before asking for the threads: both can be 2,000,000 bytes. The
  // call that answered `data` still holds the object, so the text has to leave the object.
  data.text = "";
  if (page.records.length === 0) return pageOf([], null);
  // From here a failure costs the threads only. (Running out of memory can't be caught.)
  const inTime = () => {
    if (Date.now() - started >= THREADS_END_MS) throw new TooLate();
  };
  try {
    const connection = await reviewOf(ctx, scope, id, started);
    inTime();
    const result = withThreads(page, threadsOf(connection, inTime), inTime);
    // The daemon refuses a whole result for one bad value, and the diff with it: ask it first.
    requireDiff(ctx.check(result) === null);
    inTime();
    return result;
  } catch (error) {
    for (const record of page.records) delete record.threads;
    return fitted(page, [], [threadsFailure(error)]);
  }
}

// The review threads of the open pull request of the branch checked out in the space's folder:
// records for the files with threads, without their patches. `gh` finds the pull request. The
// kind has no paging, so the result has no page.
async function branchReview(ctx, started) {
  let status;
  try {
    status = await ctx.cli.run(BRANCH_SOURCE, {});
  } catch (error) {
    if (error?.name !== "SourceError" || error.code === "not_approved") throw error;
    const { code, message } = problemOf(error, "gh couldn't find the branch's pull request");
    return ok(TYPE, [], { errors: [{ source: BRANCH_SOURCE, code, message }] });
  }
  let match;
  try {
    const pull = object(status).currentBranch ?? null;
    if (pull === null || object(pull).state !== "OPEN") return ok(TYPE, []);
    match = PULL_URL.exec(string(pull.url));
    requireDiff(match !== null && asciiEquals(match[1], SITE) && SCOPE.test(match[2]));
    requireDiff(pull.number === Number(match[3]));
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    const message = "gh pr status returned unusable data, or a pull request that isn't on github.com.";
    return ok(TYPE, [], { errors: [{ source: BRANCH_SOURCE, code: "source_failed", message }] });
  }
  try {
    const connection = await reviewOf(ctx, match[2].toLowerCase(), match[3], started);
    const files = { records: [], sizes: [], paths: new Set(), moved: new Map(), first: 0, next: null };
    const result = ok(TYPE, withThreads(files, threadsOf(connection, () => {}), () => {}).records);
    requireDiff(ctx.check(result) === null);
    return result;
  } catch (error) {
    return ok(TYPE, [], { errors: [threadsFailure(error)] });
  }
}

// One page's records without threads, or null for a cursor that doesn't fit the patch. `sizes`
// are the records' compact bytes, `paths` and `moved` cover every file of the patch.
function diffPage(text, scope, id, cursor) {
  let hash;
  let first = 0;
  if (cursor !== null) {
    const match = /^d1\.([0-9a-f]{8})\.([0-9]{7})$/.exec(cursor);
    if (!match || (first = Number(match[2])) === 0) return null;
    hash = fingerprint(scope, id, text);
    if (match[1] !== hash) return null;
  }

  const page = { records: [], sizes: [], paths: new Set(), moved: new Map(), hash, first, next: null };
  let count = 0;
  let bytes = 0;
  for (const { file, last } of files(text)) {
    const index = count++;
    file.path = copied(file.path);
    if (file.old_path !== undefined) file.old_path = copied(file.old_path);
    page.paths.add(file.path);
    if (file.status === "Renamed") page.moved.set(file.old_path, file.path);
    if (index < first || page.next !== null) continue;
    if (page.records.length === MAX_FILES) {
      page.next = index;
      continue;
    }
    const record = recordOf(text, file);
    const size = compactBytes(record);
    if (bytes + size + (page.records.length ? 1 : 0) + (last ? FINAL_BYTES : MORE_BYTES) > RESULT_BYTES) {
      page.next = index;
    } else {
      bytes += size + (page.records.length ? 1 : 0);
      record.patch = copied(record.patch);
      page.records.push(record);
      page.sizes.push(size);
    }
  }
  if (cursor !== null && first >= count) return null;
  // Threads can still move all files but the first to the next page, when the text is gone.
  if (page.next !== null || page.records.length > 1) page.hash ??= fingerprint(scope, id, text);
  return page;
}

// The page's result. Threads or an error take room too, so the last files may have to go to the
// next page; `extras`, records for files outside the patch, come after the patch's last file only.
function fitted(page, extras, errors) {
  const more = errors === undefined ? MORE_BYTES : compactBytes(pageOf([], ANY_CURSOR, errors));
  const final = errors === undefined ? FINAL_BYTES : compactBytes(pageOf([], null, errors));
  let bytes = 0;
  let kept = 0;
  for (; kept < page.records.length; kept += 1) {
    const last = page.next === null && kept === page.records.length - 1;
    const size = page.sizes[kept] + threadsBytes(page.records[kept]) + (kept ? 1 : 0);
    if (bytes + size + (last ? final : more) > RESULT_BYTES) break;
    bytes += size;
  }
  const next = kept < page.records.length ? page.first + kept : page.next;
  const records = page.records.slice(0, kept);
  if (next === null) {
    bytes += final;
    for (const extra of extras) {
      if (records.length === MAX_FILES) break;
      const record = extra(RESULT_BYTES - bytes - 1);
      if (record === null) continue;
      bytes += compactBytes(record) + 1;
      records.push(record);
    }
  }
  const offer = next === null ? null : `d1.${page.hash}.${String(next).padStart(7, "0")}`;
  return pageOf(records, offer, errors);
}

function threadsBytes(record) {
  return record.threads === undefined ? 0 : compactBytes(record.threads) + THREADS_KEY_BYTES;
}

function fingerprint(scope, id, text) {
  let hash = 0x811c9dc5;
  for (const part of [scope, "\0", id, "\0", text]) {
    for (let i = 0; i < part.length; i += 1) {
      hash = Math.imul(hash ^ part.charCodeAt(i), 0x01000193);
    }
  }
  return (hash >>> 0).toString(16).padStart(8, "0");
}

// Hold one section back until we know whether its successor replaces its file type.
// The offsets remain contiguous even when both sections become one result.
function* files(text) {
  const seen = new Set();
  const lines = new Lines(text);
  let file = lines.done ? null : section(lines);
  while (file !== null) {
    requireDiff(!seen.has(file.path));
    seen.add(file.path);
    let next = lines.done ? null : section(lines);
    if (next?.path === file.path) {
      requireDiff(file.status === "Deleted" && next.status === "Added" &&
        file.mode !== undefined && next.mode !== undefined &&
        (file.mode & 0o170000) !== (next.mode & 0o170000));
      file.end = next.end;
      file.status = "Modified";
      file.binary ||= next.binary;
      file.additions += next.additions;
      file.deletions += next.deletions;
      next = lines.done ? null : section(lines);
    }
    yield { file, last: next === null };
    file = next;
  }
}

function section(lines) {
  const start = lines.start;
  requireDiff(lines.starts(HEADER));
  const header = lines.short().slice(HEADER.length);
  lines.advance();
  const meta = metadata(lines);
  const hasMarkers = meta.before !== undefined;
  const binary = lines.starts("Binary files ") || lines.is("GIT binary patch");
  const paths = pairOf(header, " ", meta.from ?? meta.before ?? meta.after ?? undefined,
    meta.to ?? meta.after ?? meta.before ?? undefined);
  if (lines.starts("Binary files ")) {
    requireDiff(!hasMarkers);
    const line = lines.short();
    requireDiff(line.endsWith(" differ"));
    const pair = line.slice("Binary files ".length, -" differ".length);
    [meta.before, meta.after] = pairOf(pair, " and ", paths[0], paths[1], true);
    lines.advance();
  } else if (binary) {
    requireDiff(!hasMarkers);
    binaryBlocks(lines);
  }

  const { path, old_path, status, mode } = identity(paths, meta);
  let additions = 0;
  let deletions = 0;
  const hasHunks = lines.starts("@@ ");
  if (hasHunks) {
    requireDiff(hasMarkers && !binary);
    [additions, deletions] = hunks(lines, status);
  }
  requireDiff(!hasMarkers || hasHunks);
  requireDiff(binary || hasHunks || headerOnly(status, meta));
  requireDiff(lines.done || lines.starts(HEADER));
  return { path, old_path, status, mode, binary, additions, deletions, start, end: lines.start };
}

function headerOnly(status, { index, oldMode, similarity = 100, dissimilarity = 0 }) {
  if (similarity < 100 || dissimilarity > 0) return false;
  if (status === "Added" || status === "Deleted") {
    const oid = status === "Added" ? index?.after : index?.before;
    return oid !== undefined && EMPTY_BLOBS.some((empty) => empty.startsWith(oid));
  }
  return (status !== "Modified" || oldMode !== undefined) &&
    (index === undefined || index.before === index.after);
}

function metadata(lines) {
  const meta = {};
  while (!lines.done && !lines.starts(HEADER) && !lines.starts("@@ ") &&
         !lines.starts("Binary files ") && !lines.is("GIT binary patch")) {
    const line = lines.short();
    let match;
    if ((match = /^(old mode|new mode|new file mode|deleted file mode) ([0-7]{6})$/.exec(line))) {
      const key = { "old mode": "oldMode", "new mode": "newMode",
        "new file mode": "created", "deleted file mode": "deleted" }[match[1]];
      once(meta, key, parseInt(match[2], 8));
    } else if ((match = /^index ([0-9a-f]{4,64})\.\.([0-9a-f]{4,64})(?: ([0-7]{6}))?$/.exec(line))) {
      once(meta, "index", { before: match[1], after: match[2],
        mode: match[3] === undefined ? null : parseInt(match[3], 8) });
    } else if ((match = /^(similarity|dissimilarity) index (100|[0-9]{1,2})%$/.exec(line))) {
      once(meta, match[1], Number(match[2]));
    } else if ((match = /^(rename|copy) (from|to) /.exec(line))) {
      requireDiff(meta.move === undefined || meta.move === match[1]);
      meta.move = match[1];
      once(meta, match[2], gitPath(line.slice(match[0].length)));
    } else if (line.startsWith("--- ")) {
      once(meta, "before", marker(line.slice(4), "a/"));
      lines.advance();
      requireDiff(lines.starts("+++ "));
      once(meta, "after", marker(lines.short().slice(4), "b/"));
      lines.advance();
      break;
    } else {
      throw new Malformed();
    }
    lines.advance();
  }
  return meta;
}

function once(meta, key, value) {
  requireDiff(meta[key] === undefined);
  meta[key] = value;
}

function identity([oldPath, path], meta) {
  const { created, deleted, oldMode, newMode, index, move, from, to, before, after } = meta;
  const modes = oldMode !== undefined;
  requireDiff(modes === (newMode !== undefined) && (!modes || oldMode !== newMode));
  const added = created !== undefined || before === null;
  const removed = deleted !== undefined || after === null;
  requireDiff(!(added && removed) && (!(added || removed) || (!modes && !move)));
  if (before !== undefined) requireDiff((before === null) === added && (after === null) === removed);
  if (index !== undefined) {
    requireDiff(/^0+$/.test(index.before) === added && /^0+$/.test(index.after) === removed);
    requireDiff(index.mode === null || (!modes && index.mode === (created ?? deleted ?? index.mode)));
  }
  if (move) {
    requireDiff(from !== undefined && to !== undefined && from !== to &&
      (before === undefined || (before === from && after === to)));
  }
  requireDiff(meta.similarity === undefined || (move && meta.dissimilarity === undefined));
  requireDiff(meta.dissimilarity === undefined || (!added && !removed));

  if (move) return { path, old_path: oldPath, status: move === "rename" ? "Renamed" : "Copied" };
  requireDiff(oldPath === path);
  if (added) return { path, status: "Added", mode: created };
  if (removed) return { path: oldPath, status: "Deleted", mode: deleted };
  return { path, status: "Modified" };
}

function marker(raw, side) {
  return sidePath(raw.endsWith("\t") ? raw.slice(0, -1) : raw, side);
}

// Git doesn't quote ordinary spaces. Use quoted boundaries, known sides, or
// equal side lengths for a same-path header; never split at an arbitrary ' b/'.
function pairOf(raw, separator, oldPath, newPath, allowAbsent = false) {
  let split;
  if (raw.startsWith('"')) {
    split = quotedEnd(raw);
  } else if (raw.includes('"')) {
    split = raw.indexOf('"') - separator.length;
  } else if (allowAbsent && raw.startsWith(`/dev/null${separator}`)) {
    split = "/dev/null".length;
  } else if (oldPath !== undefined) {
    split = oldPath.length + 2;
  } else if (newPath !== undefined) {
    split = raw.length - separator.length - newPath.length - 2;
  } else {
    split = (raw.length - separator.length) / 2;
  }
  requireDiff(Number.isInteger(split) && split > 0 && raw.startsWith(separator, split));
  const left = sidePath(raw.slice(0, split), "a/");
  const right = sidePath(raw.slice(split + separator.length), "b/");
  requireDiff(allowAbsent || (left !== null && right !== null));
  requireDiff(left === null || oldPath === undefined || left === oldPath);
  requireDiff(right === null || newPath === undefined || right === newPath);
  return [left, right];
}

function sidePath(raw, prefix) {
  if (raw === "/dev/null") return null;
  const decoded = decodePath(raw);
  requireDiff(decoded.startsWith(prefix));
  return checkedPath(decoded.slice(prefix.length));
}

function gitPath(raw) {
  return checkedPath(decodePath(raw));
}

function checkedPath(path) {
  requireDiff(path.length > 0 && !path.includes("\0") && escapedLength(path) <= 4096);
  return path;
}

function quotedEnd(value) {
  for (let i = 1; i < value.length; i += 1) {
    if (value[i] === '"') return i + 1;
    if (value[i] === "\\") i += 1;
  }
  throw new Malformed();
}

const ESCAPES = { '"': '"', "\\": "\\", a: "\x07", b: "\b", t: "\t", n: "\n",
  v: "\v", f: "\f", r: "\r" };

function decodePath(raw) {
  requireDiff(raw.length <= (4096 + 2) * 4);
  if (!raw.startsWith('"')) {
    requireDiff(!/["\\\x00-\x1f\x7f]/.test(raw));
    return raw;
  }
  requireDiff(quotedEnd(raw) === raw.length);
  return raw.slice(1, -1).replace(/(?:\\[0-3][0-7]{2})+|\\.|[\\\x00-\x1f\x7f]/g, (token) => {
    if (token.length === 2 && Object.hasOwn(ESCAPES, token[1])) return ESCAPES[token[1]];
    requireDiff(token.startsWith("\\") && token.length >= 4);
    const encoded = token.replace(/\\([0-3][0-7]{2})/g,
      (_, octal) => "%" + parseInt(octal, 8).toString(16).padStart(2, "0"));
    try {
      return decodeURIComponent(encoded);
    } catch (error) {
      if (!(error instanceof URIError)) throw error;
      throw new Malformed();
    }
  });
}

function hunks(lines, status) {
  let additions = 0;
  let deletions = 0;
  let oldEnded = false;
  let newEnded = false;
  let oldThrough = 0;
  let newThrough = 0;
  while (lines.starts("@@ ")) {
    const match = /^@@ -([0-9]+)(?:,([0-9]+))? \+([0-9]+)(?:,([0-9]+))? @@(?: [\s\S]*)?$/.exec(lines.short());
    requireDiff(match !== null);
    const oldStart = Number(match[1]);
    const newStart = Number(match[3]);
    let old = Number(match[2] ?? 1);
    let fresh = Number(match[4] ?? 1);
    requireDiff(validRange(oldStart, old) && validRange(newStart, fresh) && (old || fresh));
    // Nonempty ranges start on a line; empty ranges are anchored after that line.
    const oldAt = old ? oldStart - 1 : oldStart;
    const newAt = fresh ? newStart - 1 : newStart;
    requireDiff(oldAt >= oldThrough && newAt >= newThrough);
    oldThrough = oldAt + old;
    newThrough = newAt + fresh;
    requireDiff(status !== "Added" || (oldStart === 0 && old === 0));
    requireDiff(status !== "Deleted" || (newStart === 0 && fresh === 0));
    lines.advance();
    while (old || fresh) {
      requireDiff(!lines.done);
      const tag = lines.tag;
      requireDiff(tag === " " || tag === "-" || tag === "+");
      if (tag !== "+") {
        requireDiff(old > 0 && !oldEnded);
        old -= 1;
      }
      if (tag !== "-") {
        requireDiff(fresh > 0 && !newEnded);
        fresh -= 1;
      }
      if (tag === "+") additions += 1;
      if (tag === "-") deletions += 1;
      lines.advance();
      if (lines.is("\\ No newline at end of file")) {
        if (tag !== "+") { requireDiff(old === 0); oldEnded = true; }
        if (tag !== "-") { requireDiff(fresh === 0); newEnded = true; }
        lines.advance();
      }
    }
  }
  return [additions, deletions];
}

function validRange(start, count) {
  return Number.isSafeInteger(start) && Number.isSafeInteger(count) &&
    (!count || (start > 0 && start <= Number.MAX_SAFE_INTEGER - (count - 1)));
}

function binaryBlocks(lines) {
  lines.advance();
  for (let blocks = 0; blocks < 2; blocks += 1) {
    const header = /^(literal|delta) ([0-9]+)$/.exec(lines.short());
    requireDiff(header !== null && Number.isSafeInteger(Number(header[2])));
    lines.advance();
    let payload = false;
    while (!lines.done && !lines.is("") && !lines.starts(HEADER)) {
      const line = lines.short();
      const tag = line.charCodeAt(0);
      const bytes = tag <= 90 ? tag - 64 : tag - 70;
      requireDiff(line.length === 1 + 5 * Math.ceil(bytes / 4) &&
        /^[A-Za-z][0-9A-Za-z!#$%&()*+\-;<=>?@^_`{|}~]+$/.test(line));
      payload = true;
      lines.advance();
    }
    requireDiff(payload);
    if (lines.is("")) lines.advance();
    if (lines.done || lines.starts(HEADER)) return;
  }
}

// Scan by offset. Data lines can be as large as the source cap; only bounded
// metadata is sliced while validating, and only on-page patches are copied out.
class Lines {
  constructor(text) {
    this.text = text;
    this.start = 0;
    this.read();
  }

  get done() { return this.start === this.text.length; }
  get tag() { return this.text[this.start]; }

  read() {
    const lf = this.text.indexOf("\n", this.start);
    this.next = lf < 0 ? this.text.length : lf + 1;
    this.end = lf < 0 ? this.next : lf - (this.text[lf - 1] === "\r" ? 1 : 0);
  }

  advance() {
    this.start = this.next;
    this.read();
  }

  starts(prefix) {
    return this.end - this.start >= prefix.length && this.text.startsWith(prefix, this.start);
  }

  is(value) {
    return !this.done && this.end - this.start === value.length && this.starts(value);
  }

  short() {
    requireDiff(this.end - this.start <= 2 * (4096 + 2) * 4 + 64);
    return this.text.slice(this.start, this.end);
  }
}

function recordOf(text, file) {
  const { path, old_path, status, binary, additions, deletions } = file;
  const record = { path, status, binary, additions, deletions, patch: "", truncated: false };
  if (old_path !== undefined) record.old_path = old_path;
  const limit = Math.min(PATCH_BYTES, RECORD_BYTES - compactBytes(record));
  let bytes = 0;
  let end = file.start;
  while (end < file.end) {
    const code = text.codePointAt(end);
    bytes += escapedBytes(code);
    if (bytes > limit) break;
    end += code > 0xffff ? 2 : 1;
  }
  record.patch = text.slice(file.start, end);
  record.truncated = end < file.end;
  return record;
}

// Asks for the latest 100 threads, then once for 30: when the answer was too large, or when that
// request is waiting out the backoff an earlier too large answer earned it.
async function reviewOf(ctx, scope, id, started) {
  const [owner, name] = scope.split("/");
  let failure = null;
  for (const threads of ["threads=100", "threads=30"]) {
    if (Date.now() - started >= THREADS_START_MS) throw failure ?? new TooLate();
    try {
      const data = await ctx.cli.run(THREADS_SOURCE, {
        owner: `owner=${owner}`, name: `name=${name}`, number: `number=${id}`, threads, reviews: "reviews=0",
      });
      const pull = object(object(object(data).data).repository).pullRequest;
      requireDiff(isSelected(object(pull).url, scope, id));
      return pull.reviewThreads;
    } catch (error) {
      if (!isTooLarge(error) && error?.code !== "rate_limited") throw error;
      failure = error;
    }
  }
  throw failure;
}

function isTooLarge(error) {
  return error?.name === "SourceError" && error.code === "source_failed" &&
    error.message.endsWith("its output was refused");
}

function isSelected(url, scope, id) {
  const match = PULL_URL.exec(string(url));
  return match !== null && asciiEquals(match[1], SITE) && match[2].toLowerCase() === scope && match[3] === id;
}

// The fetched threads, oldest first, each with its path. `total` counts the pull request's.
function threadsOf(connection, inTime) {
  const { totalCount, nodes } = object(connection);
  requireDiff(isCount(totalCount) && Array.isArray(nodes) && totalCount >= nodes.length);
  const threads = [];
  for (const node of nodes) {
    inTime();
    const thread = threadOf(object(node));
    if (thread !== null) threads.push(thread);
  }
  const written = ({ item }) => Date.parse(item.comments[0].created_at);
  threads.sort((a, b) => written(a) - written(b));
  return { threads, total: totalCount - (nodes.length - threads.length) };
}

function threadOf(node) {
  const { totalCount, nodes } = object(node.first);
  requireDiff(isCount(totalCount) && Array.isArray(nodes) && Array.isArray(object(node.latest).nodes));
  const seen = new Set();
  const comments = [];
  let unsent = 0;
  for (const raw of [...nodes, ...node.latest.nodes]) {
    const comment = object(raw);
    if (seen.has(string(comment.id))) continue;
    seen.add(comment.id);
    // The reader's own comment that isn't submitted yet is left out.
    if (comment.state !== "SUBMITTED") unsent += 1;
    else if (comments.length < COMMENTS_MAX) comments.push(commentOf(comment));
  }
  if (comments.length === 0) return null;
  const side = node.diffSide === "LEFT" ? "old" : "new";
  const item = {
    id: string(node.id), url: comments[0].url, side,
    resolved: node.isResolved === true, outdated: node.isOutdated === true,
    comments, comments_total: Math.max(totalCount - unsent, comments.length),
  };
  if (node.subjectType !== "FILE") {
    const crossed = node.startDiffSide != null && node.startDiffSide !== node.diffSide;
    if (!item.outdated && isLine(node.line)) {
      item.end = node.line;
      if (!isLine(node.startLine)) item.start = item.end;
      else if (!crossed && node.startLine <= item.end) item.start = node.startLine;
    }
    const was = nodes.length === 0 ? null : quoteOf(string(nodes[0].diffHunk), side, crossed, node);
    if (was !== null) item.was = was;
  }
  return { path: string(node.path), item };
}

function commentOf(comment) {
  const hidden = comment.isMinimized === true;
  const body = hidden ? "" : string(comment.body);
  const body_markdown = cutText(body, COMMENT_BYTES);
  const login = comment.author === null ? "" : string(object(comment.author).login);
  return {
    author: cutText(login, AUTHOR_BYTES) || "ghost", created_at: string(comment.createdAt), url: string(comment.url),
    body_markdown, cut: body_markdown.length < body.length, hidden,
  };
}

// The lines a thread was written on, from the hunk GitHub keeps with its first comment. The hunk
// ends at the commented line, so numbers count back from there. Only the last lines are kept.
function quoteOf(hunk, side, crossed, { originalLine, originalStartLine }) {
  if (!isLine(originalLine)) return null;
  const lines = hunk.replace(/\n$/, "").split("\n").filter((line) => !line.startsWith("\\"));
  const other = side === "old" ? "+" : "-";
  const last = lines.length - 1;
  if (last < 1 || !/^[ +-]/.test(lines[last]) || lines[last][0] === other) return null;
  let count = 1;
  let from = 1;
  if (isLine(originalStartLine)) {
    if (crossed) from = crossedFrom(lines, side, originalStartLine) ?? last;
    count = crossed ? QUOTE_LINES : Math.max(originalLine - originalStartLine + 1, 1);
  }
  const quoted = [];
  const before = [];
  let left = QUOTE_BYTES;
  let at = last;
  for (; at >= from && quoted.length < Math.min(count, QUOTE_LINES); at -= 1) {
    if (!/^[ +-]/.test(lines[at])) break;
    if (lines[at][0] === other) continue;
    const line = quotedLine(lines[at]);
    left -= escapedLength(line.text);
    if (left < 0) break;
    quoted.push(line);
  }
  // The lines just above, on the same side: a reader tells the quote from its twins by them.
  for (; at >= 1 && before.length < CONTEXT_LINES && left >= 0; at -= 1) {
    if (!/^[ +-]/.test(lines[at])) break;
    if (lines[at][0] === other) continue;
    const line = quotedLine(lines[at]);
    left -= escapedLength(line.text);
    if (left >= 0) before.push(line);
  }
  const start = originalLine - quoted.length + 1;
  return start < 1 ? null : { start, end: originalLine, lines: quoted.reverse(), before: before.reverse() };
}

function quotedLine(line) {
  const whole = line.slice(1).replace(/\r$/, "");
  const text = cutText(whole, QUOTE_LINE_BYTES);
  return { text, changed: /^[+-]/.test(line), cut: text.length < whole.length };
}

// Where a range that starts on the other side starts in the hunk, by that side's own numbers.
function crossedFrom(lines, side, start) {
  const header = /^@@ -([0-9]+)(?:,[0-9]+)? \+([0-9]+)/.exec(lines[0]);
  if (header === null) return null;
  let number = Number(header[side === "old" ? 2 : 1]);
  for (let at = 1; at < lines.length; at += 1) {
    if (lines[at][0] === (side === "old" ? "-" : "+")) continue;
    if (number === start) return at;
    number += 1;
  }
  return null;
}

// Puts each thread on its file's record: under its path, or on the file that path was renamed to.
function withThreads(page, { threads, total }, inTime) {
  if (total === 0) return fitted(page, []);
  const byPath = new Map();
  for (const { path, item } of threads) {
    const at = page.paths.has(path) ? path : page.moved.get(path) ?? path;
    if (!byPath.has(at)) byPath.set(at, []);
    byPath.get(at).push(item);
  }
  const all = { total, loaded: threads.length };
  page.records.forEach((record, index) => {
    const items = byPath.get(record.path) ?? [];
    if (index > 0 && items.length === 0) return;
    inTime();
    record.threads = threadsWithin(items, RECORD_BYTES - page.sizes[index], index ? undefined : all);
  });
  const extras = [];
  // With no file of a patch to say it on, the first record of an absent one gives the whole count.
  let unsaid = page.records.length === 0 ? all : undefined;
  for (const [path, items] of byPath) {
    if (page.paths.has(path)) continue;
    extras.push((room) => {
      inTime();
      const record = absentFile(path, items, room, unsaid);
      if (record !== null) unsaid = undefined;
      return record;
    });
  }
  return fitted(page, extras);
}

// A file that isn't in the patch: no patch text, only the threads that fit. Null if none does.
function absentFile(path, items, room, all) {
  if (path === "" || path.includes("\0") || escapedLength(path) > 4096) return null;
  const record = { path, status: "Modified", binary: false, additions: 0, deletions: 0, patch: "", truncated: false };
  record.threads = threadsWithin(items, room - compactBytes(record), all);
  return record.threads.items.length === 0 ? null : record;
}

// A file's threads: at most 100, within `room` bytes. First resolved threads keep only their first comment,
// then whole threads go: resolved ones, then open ones, each time the oldest.
function threadsWithin(items, room, all) {
  const threads = { items: [], total: items.length };
  if (all !== undefined) threads.all = all;
  const limit = Math.min(THREADS_BYTES, room - THREADS_KEY_BYTES);
  let bytes = compactBytes(threads);
  let count = items.length;
  const kept = items.map((item) => {
    const size = compactBytes(item) + 1;
    bytes += size;
    return { item, size };
  });
  for (const entry of kept) {
    if (bytes <= limit) break;
    if (!entry.item.resolved || entry.item.comments.length === 1) continue;
    entry.item = { ...entry.item, comments: entry.item.comments.slice(0, 1) };
    const size = compactBytes(entry.item) + 1;
    bytes -= entry.size - size;
    entry.size = size;
  }
  for (const resolved of [true, false]) {
    for (const entry of kept) {
      if (bytes <= limit && count <= THREADS_MAX) break;
      if (entry.item.resolved !== resolved) continue;
      count -= 1;
      bytes -= entry.size;
      entry.size = 0;
    }
  }
  threads.items = kept.filter(({ size }) => size > 0).map(({ item }) => item);
  return threads;
}

function threadsFailure(error) {
  const [code, message] = threadsProblem(error);
  return { source: THREADS_SOURCE, code, message };
}

function threadsProblem(error) {
  const say = (code, text) => [code, `Reviewers' comments: ${text}`];
  if (error instanceof TooLate) return say("source_timeout", "gh didn't answer in time");
  if (error?.name !== "SourceError") {
    return say("source_failed", error instanceof Malformed
      ? "gh api graphql returned unusable data." : "they couldn't be read.");
  }
  if (error.code === "not_approved") {
    return ["source_failed", "Reviewers' comments need the new source github-pr-review: run combine plugin setup github on this host, or approve it in Plugins"];
  }
  const { code, message } = problemOf(error, "gh couldn't fetch the review threads");
  return say(code, message);
}

function object(value) {
  requireDiff(value !== null && typeof value === "object" && !Array.isArray(value));
  return value;
}

function string(value) {
  requireDiff(typeof value === "string");
  return value;
}

function isCount(value) {
  return Number.isSafeInteger(value) && value >= 0;
}

function isLine(value) {
  return Number.isSafeInteger(value) && value > 0;
}

// The start of `text` that takes at most `max` bytes as JSON text.
function cutText(text, max) {
  let bytes = 0;
  let end = 0;
  for (const scalar of text) {
    bytes += escapedBytes(scalar.codePointAt(0));
    if (bytes > max) break;
    end += scalar.length;
  }
  return end === text.length ? text : copied(text.slice(0, end));
}

// QuickJS keeps the whole text alive behind any longer slice of it. A copy lets it go.
function copied(slice) {
  return slice.length > 500 ? JSON.parse(JSON.stringify(slice)) : slice;
}

function utf8Bytes(code) {
  requireDiff(code < 0xd800 || code > 0xdfff);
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

function escapedLength(text) {
  let bytes = 0;
  for (const scalar of text) bytes += escapedBytes(scalar.codePointAt(0));
  return bytes;
}

function compactBytes(value) {
  let bytes = 0;
  for (const scalar of JSON.stringify(value)) bytes += utf8Bytes(scalar.codePointAt(0));
  return bytes;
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

function sourceFailure(error) {
  if (!error || error.name !== "SourceError" || error.code === "not_approved") throw error;
  const { code, message } = problemOf(error, "gh couldn't fetch pull request diff");
  return failed(code, message);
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

function pageOf(records, next_cursor, errors) {
  return ok(TYPE, records, { page: { next_cursor, truncated: false }, errors });
}

function failed(code, message) {
  return pageOf([], null, [{ source: SOURCE, code, message }]);
}

function requireDiff(condition) {
  if (!condition) throw new Malformed();
}

class Malformed extends Error {}

class TooLate extends Error {}
