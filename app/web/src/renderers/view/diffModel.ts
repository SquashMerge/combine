/** Parses one file's patch text into sections and hunks, and lays them out as display rows. */

export type Eol = 'lf' | 'crlf' | 'none';
export type Side = 'old' | 'new';
export type Columns = 'one' | 'two';

export interface DiffLine {
  n: number | null;
  text: string;
  eol: Eol;
  noNewline: boolean;
}

export type Entry =
  | { kind: 'context'; old: DiffLine; new: DiffLine }
  /** The first `pairs` lines of each side are changed pairs, by position. */
  | { kind: 'block'; old: DiffLine[]; new: DiffLine[]; pairs: number }
  /** Text the grammar doesn't place: drawn whole, with no number, sign or tint. */
  | { kind: 'plain'; text: string };

/** Text outside any hunk and before the first one is held by a hunk whose ranges are all 0. */
export interface Hunk {
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  heading: string;
  /** Unchanged lines between the previous hunk and this one, or null where the ranges don't say. */
  skipped: number | null;
  entries: Entry[];
}

export interface Section {
  oldId: string | null;
  newId: string | null;
  oldMode: string | null;
  newMode: string | null;
  binary: boolean;
  change: 'renamed' | 'copied' | null;
  notes: string[];
  hunks: Hunk[];
}

export interface DiffFile {
  /** Equal for the same diff: the blob IDs, or a fingerprint of the patch. */
  id: string;
  sections: Section[];
  /** Physical lines of the patch. */
  lines: number;
  /** The width of the longest line number. */
  digits: number;
  cut: boolean;
}

export interface DiffAddress {
  path: string | null;
  section: number;
  side: Side;
  line: number;
  oldId: string | null;
  newId: string | null;
}

export type LineKind = 'context' | 'added' | 'removed' | 'changed';

export interface LineRow {
  type: 'line';
  section: number;
  kind: LineKind;
  /** The sides this row draws. In one column a changed pair is two rows with one side each. */
  old: DiffLine | null;
  new: DiffLine | null;
  /** Both lines of a changed pair, on every row that draws either. */
  pair: { old: DiffLine; new: DiffLine } | null;
  /** Says why a pair that looks equal differs. Set only on a row that draws the new line. */
  chip: string | null;
}

export type DisplayRow =
  | LineRow
  | { type: 'fold'; section: number; skipped: number | null; heading: string }
  /** `side` is null for a note about the file, or about the lines on both sides. */
  | { type: 'note'; section: number; side: Side | null; text: string }
  | { type: 'plain'; section: number; text: string }
  | { type: 'cut'; text: string };

export const LARGE_LINES = 500;
/** Display rows a large file opens at a time. */
export const STEP_ROWS = 500;
/** Display rows mounted or unmounted together. */
export const CHUNK_ROWS = 100;
/**
 * The characters highlighted in one task: a longer side of a hunk is coloured in pieces. The limit
 * bounds the time of a match that runs on across lines, as a long word before many blank lines does in
 * TypeScript and C.
 */
export const COLOUR_PIECE_CHARACTERS = 4_096;
/** A longer line stays plain: some grammars take time by the square of an unbroken run. */
export const COLOUR_LINE_CHARACTERS = 1_000;

const CUT_TEXT = "Patch cut here. The rest of this file wasn't loaded.";
const NO_NEWLINE_NOTE = 'No newline at end of file';
const NO_NEWLINE = '\\ No newline at end of file';
const SECTION = 'diff --git ';
const HUNK_HEADER = /^@@ -([0-9]+)(?:,([0-9]+))? \+([0-9]+)(?:,([0-9]+))? @@(?: (.*))?$/s;
const MODE = /^(old mode|new mode|new file mode|deleted file mode) ([0-7]{6})$/;
const INDEX = /^index ([0-9a-f]{4,64})\.\.([0-9a-f]{4,64})(?: [0-7]{6})?$/;
const SIMILARITY = /^(similarity|dissimilarity) index (?:100|[0-9]{1,2})%$/;
const MOVE = /^(rename|copy) (from|to) ./s;
const BINARY_FILES = /^Binary files .* differ$/s;
const BINARY_PATCH = 'GIT binary patch';
const BINARY_BLOCK = /^(?:literal|delta) [0-9]+$/;
const BINARY_DATA = /^[A-Za-z][0-9A-Za-z!#$%&()*+\-;<=>?@^_`{|}~]+$/;
// One string: a quoted entry ending in "from " reads as an import to test/dependencies.test.ts.
const HEADER_STARTS = (
  'index |old mode |new mode |new file mode |deleted file mode |similarity index |dissimilarity index |' +
  'rename from |rename to |copy from |copy to |--- |+++ |Binary files |GIT binary patch'
).split('|');
const SPECIAL_MODES: Record<string, string> = { '120000': 'Symbolic link.', '160000': 'Submodule.' };
const INVISIBLE = /(?!\t)[\p{Cc}\p{Cf}]/gu;

interface Range {
  next: number;
  remaining: number;
}

/** What the parser knows of a section beyond what it keeps. */
interface Draft {
  section: Section;
  header: string | null;
  seen: Set<string>;
  index: string | null;
  added: boolean;
  deleted: boolean;
  /** Where the last hunk's ranges ended, on each side. */
  oldEnd: number;
  newEnd: number;
}

interface OpenHunk {
  hunk: Hunk;
  old: Range;
  new: Range;
}

/** The patch's physical lines, by newline count. */
export function lineCount(patch: string): number {
  let count = 0;
  let start = 0;
  for (let lf = patch.indexOf('\n'); lf !== -1; lf = patch.indexOf('\n', start)) {
    count += 1;
    start = lf + 1;
  }
  return start < patch.length ? count + 1 : count;
}

/** Whether the file starts folded. Counts lines and parses nothing. */
export function isLarge(patch: string): boolean {
  return lineCount(patch) > LARGE_LINES;
}

function readRange(startText: string | undefined, countText = '1'): Range | null {
  const start = Number(startText);
  const count = Number(countText);
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(count)) return null;
  if (count > 0 && (start === 0 || !Number.isSafeInteger(start + (count - 1)))) return null;
  return { next: start, remaining: count };
}

function takeLine(range: Range): number {
  const line = range.next;
  range.remaining -= 1;
  if (range.remaining > 0) range.next += 1;
  return line;
}

/** The last line before a range: an empty range is anchored after its start line. */
const pointOf = (range: Range): number => (range.remaining > 0 ? range.next - 1 : range.next);

/** Whether a line the loader cut off may be the start of a header, hunk or marker line. */
function isCutStructure(text: string, inHeader: boolean): boolean {
  const starts = inHeader ? [SECTION, '@@ ', ...HEADER_STARTS] : [SECTION, '@@ '];
  return NO_NEWLINE.startsWith(text) || starts.some((start) => start.startsWith(text) || text.startsWith(start));
}

function fnv1a(text: string, seed: number): string {
  let hash = seed;
  for (let i = 0; i < text.length; i += 1) hash = Math.imul(hash ^ text.charCodeAt(i), 0x01000193);
  return (hash >>> 0).toString(16).padStart(8, '0');
}

function fileId(patch: string, drafts: readonly Draft[]): string {
  // Zeros where a file was changed stand for an ID the source doesn't know.
  const ids = drafts.map(({ index, section, added, deleted }) =>
    (added || deleted || (section.oldId !== null && section.newId !== null) ? index : null));
  if (ids.length > 0 && ids.every((id) => id !== null)) return ids.join('+');
  return `f:${patch.length}:${fnv1a(patch, 0x811c9dc5)}${fnv1a(patch, 0x050c5d1f)}`;
}

/** The header lines that say what a file was and is, each at the start of a line of the patch. */
const IDENTITY = new RegExp('(?:^|\\n)(?:index ([0-9a-f]{4,64})\\.\\.([0-9a-f]{4,64})((?: [0-7]{6})?)'
  + '|((?:old|new|new file|deleted file) mode [0-7]{6}))(?=\\r?(?:\\n|$))', 'g');
/** Git prints longer IDs as a repository grows. */
const MARK_ID_CHARACTERS = 7;

/** What a viewed mark is made from. */
export interface Markable {
  path?: string | undefined;
  patch: string;
  status?: string | undefined;
  additions?: number | undefined;
  deletions?: number | undefined;
}

const marks = new WeakMap<Markable, string>();

/**
 * Stands for this diff of this file: a hash of the path and the blob IDs and modes. A patch without
 * IDs, or with zeros for one its source doesn't know, counts as a whole, with its status and counts. Nothing is parsed.
 */
export function viewedMark(node: Markable): string {
  let mark = marks.get(node);
  if (mark === undefined) {
    let ids = false;
    let made = false;
    let unknown = false;
    const identity = [...node.patch.matchAll(IDENTITY)].map(([, before, after, mode, line]) => {
      if (before === undefined || after === undefined) {
        made ||= /^(?:new|deleted) file/.test(line ?? '');
        return line;
      }
      ids = true;
      unknown ||= blobId(before) === null || blobId(after) === null;
      return `${before.slice(0, MARK_ID_CHARACTERS)}..${after.slice(0, MARK_ID_CHARACTERS)}${mode}`;
    });
    mark = fnv1a(JSON.stringify([node.path, ...(ids && (made || !unknown) ? identity
      : [node.status ?? null, node.additions ?? null, node.deletions ?? null, node.patch])]), 0x811c9dc5);
    marks.set(node, mark);
  }
  return mark;
}

const blobId = (id: string): string | null => (/^0+$/.test(id) ? null : id);

/** Reads a header line into the section. A line that is unknown, or repeats one, is refused. */
function readHeader(draft: Draft, text: string): boolean {
  const { section, seen } = draft;
  const once = (key: string): boolean => {
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  };
  let match: RegExpExecArray | null;
  if ((match = MODE.exec(text))) {
    const [, name = '', mode = ''] = match;
    if (!once(name)) return false;
    if (name === 'old mode' || name === 'deleted file mode') section.oldMode = mode;
    else section.newMode = mode;
    if (name === 'new file mode') draft.added = true;
    if (name === 'deleted file mode') draft.deleted = true;
    return true;
  }
  if ((match = INDEX.exec(text))) {
    const [, before = '', after = ''] = match;
    if (!once('index')) return false;
    section.oldId = blobId(before);
    section.newId = blobId(after);
    draft.index = `${before}..${after}`;
    return true;
  }
  if ((match = SIMILARITY.exec(text))) return once(match[1] ?? '');
  if ((match = MOVE.exec(text))) {
    const [, move = '', end = ''] = match;
    const change = move === 'rename' ? 'renamed' : 'copied';
    if ((section.change !== null && section.change !== change) || !once(`move ${end}`)) return false;
    section.change = change;
    return true;
  }
  if (text.startsWith('--- ')) return !seen.has('+++') && once('---');
  if (text.startsWith('+++ ')) return seen.has('---') && once('+++');
  return false;
}

function isBinaryBody(text: string): boolean {
  if (text === '' || BINARY_BLOCK.test(text)) return true;
  if (!BINARY_DATA.test(text)) return false;
  const tag = text.charCodeAt(0);
  const bytes = tag <= 90 ? tag - 64 : tag - 70;
  return text.length === 1 + 5 * Math.ceil(bytes / 4);
}

function addNotes(draft: Draft, cut: boolean): void {
  const { section, added, deleted } = draft;
  const { oldMode, newMode, binary, change } = section;
  // A cut or unread section can't be said to have no contents.
  const bare = section.hunks.length === 0 && !binary && !cut;
  if (!added && !deleted && oldMode !== null && newMode !== null && oldMode !== newMode) {
    section.notes.push(`File mode changed: ${oldMode} → ${newMode}.`);
  }
  if (binary) section.notes.push('Binary file, contents not shown.');
  const mode = added ? newMode : deleted ? oldMode : null;
  const special = mode === null ? undefined : SPECIAL_MODES[mode];
  if (special !== undefined) section.notes.push(special);
  else if (bare && (added || deleted)) section.notes.push('Empty file.');
  if (bare && change !== null) {
    section.notes.push(`${change === 'renamed' ? 'Renamed' : 'Copied'}, contents unchanged.`);
  }
}

const fileType = (mode: string): number => Number.parseInt(mode, 8) & 0o170000;

/** Git writes a type change as a deletion and an addition of one path. */
function describeTypeChanges(drafts: readonly Draft[]): void {
  drafts.forEach((draft, index) => {
    const next = drafts[index + 1];
    if (!next || !draft.deleted || !next.added || draft.header === null || draft.header !== next.header) return;
    const before = draft.section.oldMode;
    const after = next.section.newMode;
    if (before === null || after === null || fileType(before) === fileType(after)) return;
    draft.section.notes.unshift(`File type changed: ${before} → ${after}.`);
  });
}

/**
 * Parses a patch. It never throws, and text it can't place becomes `plain` entries. With
 * `truncated`, the loader cut the patch: an unfinished header, `@@` or marker line is dropped.
 */
export function parseDiff(patch: string, truncated: boolean): DiffFile {
  const drafts: Draft[] = [];
  let draft: Draft | null = null;
  let open: OpenHunk | null = null;
  /** The hunk that later text outside any range joins. */
  let last: Hunk | null = null;
  let block: Extract<Entry, { kind: 'block' }> | null = null;
  /** The lines a following "no newline" marker belongs to. */
  let marked: DiffLine[] = [];
  let state: 'header' | 'binary' | 'body' | 'plain' = 'header';
  let lines = 0;
  let longest = 0;

  const startSection = (header: string | null): Draft => {
    const section: Section = {
      oldId: null, newId: null, oldMode: null, newMode: null,
      binary: false, change: null, notes: [], hunks: [],
    };
    const next: Draft = {
      section, header, seen: new Set(), index: null, added: false, deleted: false, oldEnd: 0, newEnd: 0,
    };
    drafts.push(next);
    open = null;
    last = null;
    block = null;
    state = 'header';
    return next;
  };

  const addPlain = (into: Draft, text: string): void => {
    if (last === null) {
      last = { oldStart: 0, oldCount: 0, newStart: 0, newCount: 0, heading: '', skipped: null, entries: [] };
      into.section.hunks.push(last);
    }
    last.entries.push({ kind: 'plain', text });
    open = null;
    block = null;
    state = 'plain';
  };

  /** Takes a line of the open hunk, or returns false for a line that doesn't fit its ranges. */
  const readBody = (current: OpenHunk, text: string, eol: Eol): boolean => {
    // Git's diff.suppressBlankEmpty leaves out the space before a blank context line.
    const blank = text === '' && current.old.remaining > 0 && current.new.remaining > 0;
    const prefix = blank ? ' ' : text[0];
    const takesOld = prefix === ' ' || prefix === '-';
    const takesNew = prefix === ' ' || prefix === '+';
    if (!takesOld && !takesNew) return false;
    if ((takesOld && current.old.remaining === 0) || (takesNew && current.new.remaining === 0)) return false;
    const content = text.slice(1);
    const take = (range: Range): DiffLine => {
      const n = takeLine(range);
      longest = Math.max(longest, n);
      return { n, text: content, eol, noNewline: false };
    };
    if (takesOld && takesNew) {
      const entry = { kind: 'context' as const, old: take(current.old), new: take(current.new) };
      current.hunk.entries.push(entry);
      block = null;
      marked = [entry.old, entry.new];
      return true;
    }
    // A removal after an addition starts another block.
    if (block === null || (takesOld && block.new.length > 0)) {
      block = { kind: 'block', old: [], new: [], pairs: 0 };
      current.hunk.entries.push(block);
    }
    const line = take(takesOld ? current.old : current.new);
    (takesOld ? block.old : block.new).push(line);
    block.pairs = Math.min(block.old.length, block.new.length);
    marked = [line];
    return true;
  };

  const startHunk = (into: Draft, match: RegExpExecArray): boolean => {
    const oldRange = readRange(match[1], match[2]);
    const newRange = readRange(match[3], match[4]);
    if (!oldRange || !newRange) return false;
    const oldPoint = pointOf(oldRange);
    const newPoint = pointOf(newRange);
    const gap = oldPoint - into.oldEnd;
    const hunk: Hunk = {
      oldStart: Number(match[1]),
      oldCount: oldRange.remaining,
      newStart: Number(match[3]),
      newCount: newRange.remaining,
      heading: match[5] ?? '',
      skipped: gap === newPoint - into.newEnd && gap >= 0 ? gap : null,
      entries: [],
    };
    into.oldEnd = oldPoint + oldRange.remaining;
    into.newEnd = newPoint + newRange.remaining;
    into.section.hunks.push(hunk);
    open = { hunk, old: oldRange, new: newRange };
    last = hunk;
    block = null;
    state = 'body';
    return true;
  };

  for (let start = 0; start < patch.length;) {
    const lf = patch.indexOf('\n', start);
    const end = lf === -1 ? patch.length : lf;
    // A patch cut between CR and LF, or without a final LF, keeps the CR as its line ending.
    const crlf = end > start && patch[end - 1] === '\r';
    const text = patch.slice(start, crlf ? end - 1 : end);
    const eol: Eol = crlf ? 'crlf' : lf === -1 ? 'none' : 'lf';
    start = end + 1;
    lines += 1;

    const marks = marked;
    marked = [];
    const partial = truncated && lf === -1;

    // The casts keep TypeScript from narrowing what the closures above assign.
    const current = open as OpenHunk | null;
    if (current && (current.old.remaining > 0 || current.new.remaining > 0)) {
      if (draft && readBody(current, text, eol)) continue;
    }
    if (partial) {
      const at = state as 'header' | 'binary' | 'body' | 'plain';
      if (at === 'binary' || (at !== 'plain' && isCutStructure(text, at === 'header'))) continue;
    }
    if (text === NO_NEWLINE && marks.length > 0) {
      for (const line of marks) line.noNewline = true;
      continue;
    }
    if (text.startsWith(SECTION)) {
      draft = startSection(text);
      continue;
    }
    draft ??= startSection(null);
    const hunkHeader = HUNK_HEADER.exec(text);
    if (hunkHeader && startHunk(draft, hunkHeader)) continue;
    const at = state as 'header' | 'binary' | 'body' | 'plain';
    if (at === 'header') {
      if (BINARY_FILES.test(text) || text === BINARY_PATCH) {
        draft.section.binary = true;
        state = 'binary';
        if (text !== BINARY_PATCH) draft.seen.add('binary files');
        continue;
      }
      if (readHeader(draft, text)) continue;
    } else if (at === 'binary' && !draft.seen.has('binary files') && isBinaryBody(text)) {
      continue;
    }
    addPlain(draft, text);
  }

  drafts.forEach((each, index) => addNotes(each, truncated && index === drafts.length - 1));
  describeTypeChanges(drafts);
  return {
    id: fileId(patch, drafts),
    sections: drafts.map((each) => each.section),
    lines,
    digits: String(longest).length,
    cut: truncated,
  };
}

/** Why the two lines of a pair look alike, or null when they visibly differ or don't differ. */
function chipFor(before: DiffLine, after: DiffLine): string | null {
  if (before.text === after.text) {
    if (before.eol === after.eol || before.eol === 'none' || after.eol === 'none') return null;
    return `line ending: ${before.eol.toUpperCase()} → ${after.eol.toUpperCase()}`;
  }
  return before.text.replace(INVISIBLE, '') === after.text.replace(INVISIBLE, '') ? 'invisible characters changed' : null;
}

function pushLine(rows: DisplayRow[], row: LineRow): void {
  rows.push(row);
  const oldLacks = row.old?.noNewline === true;
  const newLacks = row.new?.noNewline === true;
  if (!oldLacks && !newLacks) return;
  const side = oldLacks && newLacks ? null : oldLacks ? 'old' : 'new';
  rows.push({ type: 'note', section: row.section, side, text: NO_NEWLINE_NOTE });
}

function pushEntry(rows: DisplayRow[], section: number, entry: Entry, columns: Columns): void {
  if (entry.kind === 'plain') {
    rows.push({ type: 'plain', section, text: entry.text });
    return;
  }
  if (entry.kind === 'context') {
    pushLine(rows, { type: 'line', section, kind: 'context', old: entry.old, new: entry.new, pair: null, chip: null });
    return;
  }
  const row = (index: number, before: DiffLine | null, after: DiffLine | null): LineRow => {
    const changed = index < entry.pairs;
    const oldLine = entry.old[index];
    const newLine = entry.new[index];
    const pair = changed && oldLine && newLine ? { old: oldLine, new: newLine } : null;
    return {
      type: 'line',
      section,
      kind: changed ? 'changed' : before ? 'removed' : 'added',
      old: before,
      new: after,
      pair,
      chip: after && pair ? chipFor(pair.old, pair.new) : null,
    };
  };
  if (columns === 'one') {
    entry.old.forEach((line, index) => pushLine(rows, row(index, line, null)));
    entry.new.forEach((line, index) => pushLine(rows, row(index, null, line)));
    return;
  }
  for (let index = 0; index < Math.max(entry.old.length, entry.new.length); index += 1) {
    pushLine(rows, row(index, entry.old[index] ?? null, entry.new[index] ?? null));
  }
}

/** The file as the rows to draw, top to bottom, in one or two columns. */
export function displayRows(file: DiffFile, columns: Columns): DisplayRow[] {
  const rows: DisplayRow[] = [];
  file.sections.forEach((section, index) => {
    for (const text of section.notes) rows.push({ type: 'note', section: index, side: null, text });
    for (const hunk of section.hunks) {
      const { skipped, heading } = hunk;
      if (skipped === null ? heading !== '' : skipped > 0) {
        rows.push({ type: 'fold', section: index, skipped, heading });
      }
      for (const entry of hunk.entries) pushEntry(rows, index, entry, columns);
    }
  });
  if (file.cut) rows.push({ type: 'cut', text: CUT_TEXT });
  return rows;
}

/** The stable address of one side of a line row, or null where the row has no line on that side. */
export function addressOf(file: DiffFile, path: string | null, row: LineRow, side: Side): DiffAddress | null {
  const line = row[side]?.n ?? null;
  const section = file.sections[row.section];
  if (line === null || !section) return null;
  return { path, section: row.section, side, line, oldId: section.oldId, newId: section.newId };
}
