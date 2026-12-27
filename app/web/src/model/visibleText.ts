const HIDDEN = /[\p{Cc}\p{Cf}\p{Cs}\p{Co}\p{Zl}\p{Zp}\u115F\u1160\u3164\uFFA0\u2800]|(?! )\p{Zs}/gu;

/** `value` with its control, direction-changing and blank characters written out. */
export function visible(value: string, multiline = false): string {
  return value.replace(HIDDEN, (ch) => {
    if (ch === '\n') return multiline ? ch : '\\n';
    if (ch === '\r') return '\\r';
    if (ch === '\t') return '\\t';
    return `\\u{${(ch.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')}}`;
  });
}

/** Words that would read as a value of another type, or as the sheet's word for an empty text. */
const LITERAL = /^(?:true|false|null|empty|\d[\d.]*(?:e[+-]?\d+)?)$/i;

/** Text that came from elsewhere, as a sentence of Combine's can hold it. */
export interface QuotedText {
  text: string;
  /** How many characters the whole text has, when `text` holds only its start; else null. */
  cutFrom: number | null;
}

/**
 * `value` on one line, cut to `max` characters as drawn. A plain word stands bare unless `always`; anything
 * else, and a word that would read as a number, true, false, null or empty, is in quotes that it can't close
 * itself, so it never reads as part of the sentence around it.
 */
export function quoted(value: string, max: number, always = false): QuotedText {
  const start = shownStart(value, max);
  const cut = start.length < value.length;
  const end = cut ? '…' : '';
  const cutFrom = cut ? Array.from(value).length : null;
  const plain = /^[A-Za-z0-9@/][A-Za-z0-9@/_.:+-]*$/.test(start) && !LITERAL.test(start);
  if (plain && !always) return { text: start + end, cutFrom };
  return { text: `“${escaped(start)}${end}”`, cutFrom };
}

const escaped = (text: string): string => visible(text.replace(/[\\"“”]/gu, '\\$&'));

/** The start of `value` that {@link quoted} shows: `max` characters as drawn, escapes written out. */
export function shownStart(value: string, max: number): string {
  let start = '';
  let drawn = 0;
  for (const ch of value) {
    drawn += Array.from(escaped(ch)).length;
    if (drawn > max) break;
    start += ch;
  }
  return start;
}

/** A value's JSON text on one line, cut like {@link quoted}, without quotes: no text looks like it. */
export function written(json: string, max: number): QuotedText {
  const chars = Array.from(json);
  return chars.length <= max ? { text: visible(json), cutFrom: null }
    : { text: `${visible(chars.slice(0, max).join(''))}…`, cutFrom: chars.length };
}
