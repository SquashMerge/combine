import { ok } from "@combine/loader";

const TYPE = "combine/diff@1";
const SOURCE = "github-pr-diff";
const FILES_SOURCE = "github-pr-files";
const SITE = "github.com";
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;
const PULL_URL = /^https:\/\/([A-Za-z.]+)\/([^/]+\/[^/]+)\/pull\/([1-9][0-9]*)$/;
const HEADER = "diff --git ";
const PATCH_BYTES = 196608;
const RECORD_BYTES = 262144;
const RESULT_BYTES = 983040;
const MAX_FILES = 1000;
// GitHub lists at most this many files of a pull request.
const LISTED_FILES = 3000;
// The witness of a cursor when every file so far was deleted; no file's place in the list.
const NO_WITNESS = 0xfff;
// Files asked for at once, and again when their patches are too large together. GitHub leaves out
// patches once an answer has some 20,000 changed lines, so it isn't asked for its most, 100.
const FILES_AT_ONCE = [50, 10];
// A second request for files starts only while there is time for it in a run's 10 s.
const FILES_RETRY_MS = 4500;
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
  if (ctx.page.cursor?.startsWith("f1.")) return listedFiles(ctx, scope, id, started);
  let data;
  try {
    data = await ctx.cli.run(SOURCE, { number: Number(id), repo: `${SITE}/${scope}` });
  } catch (error) {
    if (ctx.page.cursor === null && mayBeTooLarge(error)) return listedFiles(ctx, scope, id, started);
    if (error?.name !== "SourceError" || error.code === "not_approved") throw error;
    return failed(...diffProblem(error, scope, id));
  }
  let page;
  try {
    requireDiff(typeof data?.text === "string");
    page = diffPage(data.text, scope, id, ctx.page.cursor);
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return failed("source_failed", "gh pr diff returned an unsupported or malformed diff.");
  }
  if (page === null) return stale(SOURCE);
  // Let go of the patch text before asking for the threads: both can be 2,000,000 bytes. The
  // call that answered `data` still holds the object, so the text has to leave the object.
  data.text = "";
  return withReviews(ctx, scope, id, started, page);
}

// The page with the review threads on its files, or with a note why they are missing.
async function withReviews(ctx, scope, id, started, page) {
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

// Whether gh may have failed because GitHub or the broker refuses a diff this large. GitHub's
// refusal is told only on stderr, which the daemon doesn't read, so any exit with status 1 counts,
// and the wait that one earns: the list of files then has the changes, or the reason there are none.
function mayBeTooLarge(error) {
  if (error?.name !== "SourceError") return false;
  return error.code === "rate_limited" || isTooLarge(error) ||
    (error.code === "source_failed" && /exited with status 1( \(HTTP [0-9]{3}\))?$/.test(error.message));
}

// One page of the pull request's files as GitHub lists them, each with its own patch. The cursor
// holds a hash of the head commit, the place of the page's first file in that list in four digits,
// and in three hexadecimal ones that of a file that names the head commit: the witness.
async function listedFiles(ctx, scope, id, started) {
  const { cursor } = ctx.page;
  const match = cursor === null ? null : /^f1\.([0-9a-f]{8})\.([0-9]{4})([0-9a-f]{3})$/.exec(cursor);
  const first = match === null ? 0 : Number(match[2]);
  if (cursor !== null && (match === null || first === 0 || first >= LISTED_FILES)) return stale(FILES_SOURCE);
  const before = match === null ? { hash: fingerprint(scope, id, ""), witness: NO_WITNESS }
    : { hash: match[1], witness: parseInt(match[3], 16) };
  let page;
  try {
    const { files, count } = await filesFrom(ctx, scope, id, started, first);
    page = filesPage(files, first, count, (file) => listedRecord(file, scope, id));
    if (!await sameHead(ctx, scope, id, files, page, before)) return stale(FILES_SOURCE);
  } catch (error) {
    if (error instanceof Malformed) {
      return failed("source_failed", "gh api returned an unusable list of files.", FILES_SOURCE);
    }
    if (error?.name !== "SourceError" || error.code === "not_approved") throw error;
    return failed(...diffProblem(error, scope, id, `gh api repos/${scope}/pulls/${id}/files`), FILES_SOURCE);
  }
  // A list whose length is a multiple of the page's ends with an empty page.
  if (page.records.length === 0) return pageOf([], null);
  return withReviews(ctx, scope, id, started, page);
}

// Whether `page` is of the head commit the pages before it are of, as far as that can be told, and
// what its own cursor holds about it. A deleted file names a commit of the base, so where a page
// has nothing else, or no file at all, the witness is asked for again.
async function sameHead(ctx, scope, id, files, page, before) {
  Object.assign(page, before);
  const unknown = fingerprint(scope, id, "");
  if (before.witness === NO_WITNESS && before.hash !== unknown) return false;
  const own = files.findIndex((file) => file.status !== "removed");
  if (own !== -1) {
    page.hash = fingerprint(scope, id, headOf(files[own]));
    if (before.witness !== NO_WITNESS) return page.hash === before.hash;
    page.witness = page.first + own;
    return true;
  }
  if (before.witness === NO_WITNESS) {
    // So far there are only deleted files. The list still has to reach to this page.
    return page.first === 0 || files.length > 0 || await listedAt(ctx, scope, id, page.first - 1) !== undefined;
  }
  const file = await listedAt(ctx, scope, id, before.witness);
  return file !== undefined && file.status !== "removed" &&
    fingerprint(scope, id, headOf(file)) === before.hash;
}

// The file at `index` of the list now, if there is one.
async function listedAt(ctx, scope, id, index) {
  const count = FILES_AT_ONCE.at(-1);
  const files = await ctx.cli.run(FILES_SOURCE, {
    path: `repos/${scope}/pulls/${id}/files?per_page=${count}&page=${Math.floor(index / count) + 1}`,
  });
  requireDiff(Array.isArray(files) && files.length <= count);
  return files[index % count] === undefined ? undefined : object(files[index % count]);
}

// The files of GitHub's page that holds the file at `first`, from that file on.
async function filesFrom(ctx, scope, id, started, first) {
  let failure = null;
  for (const count of FILES_AT_ONCE) {
    if (failure !== null && Date.now() - started >= FILES_RETRY_MS) break;
    const page = Math.floor(first / count) + 1;
    try {
      const files = await ctx.cli.run(FILES_SOURCE, {
        path: `repos/${scope}/pulls/${id}/files?per_page=${count}&page=${page}`,
      });
      requireDiff(Array.isArray(files) && files.length <= count);
      return { files: files.splice(first % count), count: count - first % count };
    } catch (error) {
      if (!isTooLarge(error) && error?.code !== "rate_limited") throw error;
      failure = error;
    }
  }
  throw failure;
}

function filesPage(files, first, count, recordFrom) {
  const page = { tag: "f1", records: [], sizes: [], paths: new Set(), moved: new Map(), first, next: null, part: true };
  const after = files.length === count && first + count < LISTED_FILES ? first + count : null;
  let bytes = 0;
  files.forEach((raw, index) => {
    const file = object(raw);
    if (page.next !== null) return;
    const record = recordFrom(file);
    file.patch = undefined;
    const size = compactBytes(record);
    const last = after === null && index === files.length - 1;
    if (bytes + size + (index ? 1 : 0) + (last ? FINAL_BYTES : MORE_BYTES) > RESULT_BYTES) {
      page.next = first + index;
      return;
    }
    bytes += size + (index ? 1 : 0);
    page.records.push(record);
    page.sizes.push(size);
    page.paths.add(record.path);
    if (record.status === "Renamed") page.moved.set(record.old_path, record.path);
  });
  page.next ??= after;
  if (page.next === null && first + files.length === LISTED_FILES) {
    page.note = { source: FILES_SOURCE, code: "source_failed",
      message: "GitHub lists at most 3,000 files of a pull request; any more aren't shown" };
  }
  // Only a page with every file can say that a thread's file isn't in the diff.
  page.part = first > 0 || page.next !== null;
  return page;
}

// The head commit, from the link to the contents of a file that wasn't deleted.
function headOf(file) {
  const match = /[?&]ref=([0-9a-f]{40}|[0-9a-f]{64})$/.exec(string(file.contents_url));
  requireDiff(match !== null);
  return match[1];
}

const LISTED_STATUS = {
  added: "Added", removed: "Deleted", modified: "Modified", renamed: "Renamed", copied: "Copied",
  changed: "Modified", unchanged: "Modified",
};

function listedRecord(file, scope, id) {
  const status = string(file.status);
  requireDiff(Object.hasOwn(LISTED_STATUS, status) && isCount(file.additions) && isCount(file.deletions));
  const listed = {
    path: checkedPath(string(file.filename)), status: LISTED_STATUS[status], binary: false,
    additions: file.additions, deletions: file.deletions,
  };
  if (status === "renamed" || status === "copied") listed.old_path = checkedPath(string(file.previous_filename));
  const patch = file.patch ?? "";
  // GitHub's patch starts at its first hunk. It sends none for a binary or large file, for a mere
  // rename or change of mode, and for an empty file, which only its blob ID tells apart.
  if (string(patch) !== "") {
    const text = `${indexLine(file)}${patch}${patch.endsWith("\n") ? "" : "\n"}`;
    const record = recordOf(text, { ...listed, start: 0, end: text.length });
    record.patch = copied(record.patch);
    return record;
  }
  const empty = EMPTY_BLOBS.includes(file.sha) && file.additions + file.deletions === 0;
  const record = recordOf("", { ...listed, start: 0, end: 0 });
  if (empty) return record;
  record.truncated = true;
  record.url = `https://${SITE}/${scope}/pull/${id}/files#diff-${sha256(listed.path)}`;
  return record;
}

// Git's line with the blob IDs, by which the app finds a comment's lines again. GitHub tells only the
// ID after the change, or that of a deleted file before it. Zeros stand for the other.
function indexLine(file) {
  if (typeof file.sha !== "string" || !/^([0-9a-f]{40}|[0-9a-f]{64})$/.test(file.sha)) return "";
  const none = "0".repeat(file.sha.length);
  return file.status === "removed" ? `index ${file.sha}..${none}\n` : `index ${none}..${file.sha}\n`;
}

// Why the changes, or the list of files with them, couldn't be had, in plain words. The last resort
// names the command that failed.
function diffProblem(error, scope, id, command = `gh pr diff ${id} --repo ${SITE}/${scope}`) {
  const http = Number(/ \(HTTP ([0-9]{3})\)$/.exec(error.message)?.[1]);
  if (isTooLarge(error)) return ["source_failed", "the changes are too large to load at once"];
  if (error.code !== "source_failed" || !/exited with status (?!4$)/.test(error.message)) {
    const { code, message } = problemOf(error, "gh couldn't fetch pull request diff");
    return [code, message];
  }
  if (http === 401) return ["auth_required", "GitHub no longer accepts gh's sign-in on this host: run gh auth login"];
  if (http === 404) return ["source_failed", "GitHub has no such pull request, or gh's account on this host can't see it"];
  if (http === 403) {
    return ["source_failed", "GitHub refused: its rate limit is used up for now, or gh's account on this host has no access"];
  }
  if (http === 429) return ["rate_limited", "GitHub's rate limit is used up for now"];
  if (http >= 500) return ["source_failed", `GitHub had a problem (HTTP ${http}); try again later`];
  return ["source_failed",
    `gh couldn't get the pull request's changes. To see why, run on this host: ${command}`];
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

  const page = { tag: "d1", records: [], sizes: [], paths: new Set(), moved: new Map(), hash, first, next: null };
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
function fitted(page, extras, problems) {
  const errors = page.note === undefined ? problems : [page.note, ...(problems ?? [])];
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
  const place = page.witness === undefined ? String(next).padStart(7, "0")
    : `${String(next).padStart(4, "0")}${page.witness.toString(16).padStart(3, "0")}`;
  const offer = next === null ? null : `${page.tag}.${page.hash}.${place}`;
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
  if (page.part) return fitted(page, extras);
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

function failed(code, message, source = SOURCE) {
  return pageOf([], null, [{ source, code, message }]);
}

function stale(source) {
  return failed("source_failed", "Diff continuation is no longer valid; refresh to load the first page.", source);
}

// SHA-256 of the text's UTF-8 bytes in hex: GitHub's page names a file's place by that of its path.
function sha256(text) {
  const bytes = [];
  for (const scalar of text) {
    const code = scalar.codePointAt(0);
    const more = utf8Bytes(code) - 1;
    bytes.push(more === 0 ? code : ((0xff00 >> (more + 1)) & 0xff) | (code >> (6 * more)));
    for (let i = more - 1; i >= 0; i -= 1) bytes.push(0x80 | ((code >> (6 * i)) & 0x3f));
  }
  const bits = bytes.length * 8;
  bytes.push(0x80);
  while (bytes.length % 64 !== 56) bytes.push(0);
  // A path is at most 4,096 bytes, so its length in bits fits the last word.
  bytes.push(0, 0, 0, 0, bits >>> 24, (bits >>> 16) & 0xff, (bits >>> 8) & 0xff, bits & 0xff);
  const roots = (count, power) => {
    const words = [];
    for (let n = 2; words.length < count; n += 1) {
      let prime = true;
      for (let d = 2; d * d <= n; d += 1) prime &&= n % d !== 0;
      if (prime) words.push(((n ** power % 1) * 2 ** 32) | 0);
    }
    return words;
  };
  const k = roots(64, 1 / 3);
  const state = roots(8, 1 / 2);
  const turn = (word, by) => (word >>> by) | (word << (32 - by));
  for (let at = 0; at < bytes.length; at += 64) {
    const w = [];
    for (let i = 0; i < 64; i += 1) {
      if (i < 16) {
        const from = at + i * 4;
        w.push((bytes[from] << 24) | (bytes[from + 1] << 16) | (bytes[from + 2] << 8) | bytes[from + 3]);
        continue;
      }
      const [x, y] = [w[i - 15], w[i - 2]];
      w.push((w[i - 16] + (turn(x, 7) ^ turn(x, 18) ^ (x >>> 3)) + w[i - 7] +
        (turn(y, 17) ^ turn(y, 19) ^ (y >>> 10))) | 0);
    }
    let [a, b, c, d, e, f, g, h] = state;
    for (let i = 0; i < 64; i += 1) {
      const one = (h + (turn(e, 6) ^ turn(e, 11) ^ turn(e, 25)) + ((e & f) ^ (~e & g)) + k[i] + w[i]) | 0;
      const two = ((turn(a, 2) ^ turn(a, 13) ^ turn(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
      [a, b, c, d, e, f, g, h] = [(one + two) | 0, a, b, c, (d + one) | 0, e, f, g];
    }
    [a, b, c, d, e, f, g, h].forEach((word, i) => { state[i] = (state[i] + word) | 0; });
  }
  return state.map((word) => (word >>> 0).toString(16).padStart(8, "0")).join("");
}

function requireDiff(condition) {
  if (!condition) throw new Malformed();
}

class Malformed extends Error {}

class TooLate extends Error {}
