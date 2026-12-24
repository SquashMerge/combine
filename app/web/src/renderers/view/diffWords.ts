/** Marks the characters that differ between the two lines of a changed pair. */

/** UTF-16 offsets into a line's text, `end` excluded. */
export interface Mark {
  start: number;
  end: number;
}

export interface WordMarks {
  old: Mark[];
  new: Mark[];
}

const MAX_CHARACTERS = 1000;
const MAX_TOKENS = 200;
const MIN_SIMILARITY = 0.4;
/** Word runs, whitespace runs, and every other code point alone. */
const TOKEN = /[\p{L}\p{N}\p{M}_]+|\s+|./gsu;

const inked = (text: string): number => text.replace(/\s+/g, '').length;

/** Which tokens of each side are outside the longest common subsequence. */
function differing(a: readonly string[], b: readonly string[]): { old: boolean[]; new: boolean[] } {
  const old = a.map(() => true);
  const fresh = b.map(() => true);
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) {
    old[head] = false;
    fresh[head] = false;
    head += 1;
  }
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) {
    old[a.length - 1 - tail] = false;
    fresh[b.length - 1 - tail] = false;
    tail += 1;
  }
  const rows = a.length - head - tail;
  const columns = b.length - head - tail;
  // length[i][j] is the longest common subsequence of the middles from i and from j.
  const width = columns + 1;
  const length = new Uint16Array((rows + 1) * width);
  const at = (i: number, j: number): number => length[i * width + j] ?? 0;
  for (let i = rows - 1; i >= 0; i -= 1) {
    for (let j = columns - 1; j >= 0; j -= 1) {
      length[i * width + j] = a[head + i] === b[head + j] ? at(i + 1, j + 1) + 1 : Math.max(at(i + 1, j), at(i, j + 1));
    }
  }
  for (let i = 0, j = 0; i < rows && j < columns;) {
    if (a[head + i] === b[head + j]) {
      old[head + i] = false;
      fresh[head + j] = false;
      i += 1;
      j += 1;
    } else if (at(i + 1, j) >= at(i, j + 1)) {
      i += 1;
    } else {
      j += 1;
    }
  }
  return { old, new: fresh };
}

/** The differing tokens as ranges, joined where only whitespace separates them. */
function ranges(text: string, tokens: readonly string[], differs: readonly boolean[]): Mark[] {
  const marks: Mark[] = [];
  let offset = 0;
  tokens.forEach((token, index) => {
    const end = offset + token.length;
    if (differs[index]) {
      const previous = marks[marks.length - 1];
      if (previous && /^\s*$/.test(text.slice(previous.end, offset))) previous.end = end;
      else marks.push({ start: offset, end });
    }
    offset = end;
  });
  return marks;
}

/** No marks for lines too long or too unlike to compare. */
export function wordMarks(before: string, after: string): WordMarks {
  const none: WordMarks = { old: [], new: [] };
  if (before.length > MAX_CHARACTERS || after.length > MAX_CHARACTERS) return none;
  const a: string[] = before.match(TOKEN) ?? [];
  const b: string[] = after.match(TOKEN) ?? [];
  if (a.length > MAX_TOKENS || b.length > MAX_TOKENS) return none;
  const differs = differing(a, b);
  const total = inked(before) + inked(after);
  const common = inked(a.filter((_, index) => !differs.old[index]).join(''));
  if (total > 0 && (2 * common) / total < MIN_SIMILARITY) return none;
  return { old: ranges(before, a, differs.old), new: ranges(after, b, differs.new) };
}
