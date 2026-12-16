import { ok } from "@combine/loader";

const TYPE = "combine/diff@1";
const SOURCE = "github-pr-diff";
const SITE = "github.com";
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;
const HEADER = "diff --git ";
const PATCH_BYTES = 196608;
const RECORD_BYTES = 262144;
const RESULT_BYTES = 983040;
const MAX_FILES = 1000;
// Git's SHA-1 and SHA-256 object IDs for the empty blob.
const EMPTY_BLOBS = [
  "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
  "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
];

export default async function load(ctx) {
  const selected = selectionOf(ctx);
  if (selected === null) return pageOf([], null);
  const { scope, id } = selected;
  let data;
  try {
    data = await ctx.cli.run(SOURCE, { number: Number(id), repo: `${SITE}/${scope}` });
  } catch (error) {
    return sourceFailure(error);
  }
  try {
    requireDiff(typeof data?.text === "string");
    return diffPage(data.text, scope, id, ctx.page.cursor);
  } catch (error) {
    if (!(error instanceof Malformed)) throw error;
    return failed("source_failed", "gh pr diff returned an unsupported or malformed diff.");
  }
}

function diffPage(text, scope, id, cursor) {
  const invalidCursor = () =>
    failed("source_failed", "Diff continuation is no longer valid; refresh to load the first page.");
  let hash;
  let first = 0;
  if (cursor !== null) {
    const match = /^d1\.([0-9a-f]{8})\.([0-9]{7})$/.exec(cursor);
    if (!match || (first = Number(match[2])) === 0) return invalidCursor();
    hash = fingerprint(scope, id, text);
    if (match[1] !== hash) return invalidCursor();
  }

  const records = [];
  let count = 0;
  let next = null;
  const finalBytes = compactBytes(pageOf([], null));
  // Every offered cursor has the same encoded size. Use null only for the last record.
  const moreBytes = compactBytes(pageOf([], "d1.00000000.0000001"));
  let bytes = 0;
  for (const { file, last } of files(text)) {
    const index = count++;
    if (index < first || next !== null) continue;
    if (records.length === MAX_FILES) {
      next = index;
      continue;
    }
    const record = recordOf(text, file);
    const size = compactBytes(record) + (records.length ? 1 : 0);
    if (bytes + size + (last ? finalBytes : moreBytes) > RESULT_BYTES) {
      next = index;
    } else {
      records.push(record);
      bytes += size;
    }
  }
  if (cursor !== null && first >= count) return invalidCursor();
  const offer = next === null ? null
    : `d1.${hash ?? fingerprint(scope, id, text)}.${String(next).padStart(7, "0")}`;
  return pageOf(records, offer);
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
  if (error.code === "source_timeout") return failed("source_timeout", "gh didn't answer in time");
  if (error.code === "rate_limited") return failed("rate_limited", "gh is waiting out its backoff");
  if (error.code === "source_failed" && error.message.endsWith("exited with status 4")) {
    return failed("auth_required", "gh isn't signed in to GitHub on this host: run gh auth login");
  }
  if (error.code === "source_failed") return failed("source_failed", error.message);
  return failed("source_failed", "gh couldn't fetch pull request diff");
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
