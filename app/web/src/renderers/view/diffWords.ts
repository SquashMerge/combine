/** Marks the characters that differ between the two lines of a changed pair. */
import { differing } from '../../model/sequences';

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
  const differs = differing(a, b, MAX_TOKENS ** 2);
  if (differs === null) return none;
  const total = inked(before) + inked(after);
  const common = inked(a.filter((_, index) => !differs.old[index]).join(''));
  if (total > 0 && (2 * common) / total < MIN_SIMILARITY) return none;
  return { old: ranges(before, a, differs.old), new: ranges(after, b, differs.new) };
}
