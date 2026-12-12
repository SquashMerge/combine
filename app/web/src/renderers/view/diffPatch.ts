export interface DiffRow {
  kind: 'hunk' | 'context' | 'addition' | 'deletion' | 'literal';
  text: string;
  oldLine: number | null;
  newLine: number | null;
}

export type DiffBlock = DiffRow | { kind: 'unchanged'; rows: DiffRow[] };

export interface DiffPage {
  lineCount: number;
  pageCount: number;
  blocks: DiffBlock[];
}

const PAGE_LINES = 200;
const NO_NEWLINE = '\\ No newline at end of file';
const HUNK_HEADER = /^@@ -([0-9]+)(?:,([0-9]+))? \+([0-9]+)(?:,([0-9]+))? @@(?: .*)?$/s;

interface LineRange {
  next: number;
  remaining: number;
}

interface Hunk {
  old: LineRange;
  new: LineRange;
}

function readRange(startText: string | undefined, countText = '1'): LineRange | null {
  const start = Number(startText);
  const count = Number(countText);
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(count)) return null;
  if (count > 0 && (start === 0 || !Number.isSafeInteger(start + (count - 1)))) return null;
  return { next: start, remaining: count };
}

function readHunk(text: string): Hunk | null {
  const match = HUNK_HEADER.exec(text);
  if (!match) return null;
  const oldRange = readRange(match[1], match[2]);
  const newRange = readRange(match[3], match[4]);
  return oldRange && newRange ? { old: oldRange, new: newRange } : null;
}

function takeLine(range: LineRange): number {
  const line = range.next;
  range.remaining--;
  if (range.remaining > 0) range.next++;
  return line;
}

export function projectDiffPage(patch: string, pageIndex: number): DiffPage {
  const blocks: DiffBlock[] = [];
  let lineCount = 0;
  let hunk: Hunk | null = null;
  let contextCount = 0;
  let fragment: DiffRow[] = [];

  // Count the whole run but keep only its intersection with this page.
  function flushContext() {
    if (fragment.length > 0) {
      if (contextCount >= 4) blocks.push({ kind: 'unchanged', rows: fragment });
      else blocks.push(...fragment);
      fragment = [];
    }
    contextCount = 0;
  }

  for (let start = 0; start < patch.length;) {
    const lf = patch.indexOf('\n', start);
    const end = lf === -1 ? patch.length : lf;
    const text = patch.slice(start, lf !== -1 && end > start && patch[end - 1] === '\r' ? end - 1 : end);
    start = end + 1;

    let kind: DiffRow['kind'] = 'literal';
    let oldLine: number | null = null;
    let newLine: number | null = null;
    if (text.startsWith('@@')) {
      hunk = readHunk(text);
      if (hunk) kind = 'hunk';
    } else if (hunk && text !== NO_NEWLINE) {
      const prefix = text[0];
      const takesOld = prefix === ' ' || prefix === '-';
      const takesNew = prefix === ' ' || prefix === '+';
      if ((!takesOld && !takesNew)
        || (takesOld && hunk.old.remaining === 0)
        || (takesNew && hunk.new.remaining === 0)) {
        hunk = null;
      } else {
        if (takesOld) oldLine = takeLine(hunk.old);
        if (takesNew) newLine = takeLine(hunk.new);
        kind = prefix === ' ' ? 'context' : prefix === '+' ? 'addition' : 'deletion';
        if (hunk.old.remaining === 0 && hunk.new.remaining === 0) hunk = null;
      }
    }

    const onPage = Math.floor(lineCount / PAGE_LINES) === pageIndex;
    lineCount++;
    if (kind === 'context') {
      contextCount++;
      if (onPage) fragment.push({ kind, text, oldLine, newLine });
    } else {
      flushContext();
      if (onPage) blocks.push({ kind, text, oldLine, newLine });
    }
  }
  flushContext();

  return { lineCount, pageCount: Math.ceil(lineCount / PAGE_LINES), blocks };
}
