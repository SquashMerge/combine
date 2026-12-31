import type { AgentState } from './hosts';
import { type JsonObject, type LogLine, type Tone, logLine } from './records';
import type { GlyphShape } from './glyphs';
import type { ZoneAt } from './localZone';

/** Words of a line. Another program's can hold nothing that looks like the marks drawn around them. */
export interface EventWords {
  text: string;
  theirs: boolean;
}

/** A line of the Events panel: Combine's own words apart from another program's text. */
export interface EventLine extends Pick<LogLine, 'at' | 'day' | 'time' | 'title'> {
  /** The terminal the line is about, the backend instance it is of if the line says, and its name at the time, which the text starts with. */
  who: { terminal: string; instance: string | null; name: string } | null;
  /** The rest of the line in order, with whose words each part is. */
  parts: readonly EventWords[];
  state: AgentState | null;
  /** The level of a line an older daemon wrote, which has only it to say what needs the user. */
  level: LogLine['level'];
  /** One about no agent's status or message: a panel, the layout or a terminal. */
  quiet: boolean;
}

/** What a state looks like in a line. What needs the user has a colour of its own; idle has none. */
export const EVENT_STATES: Readonly<Record<AgentState, { shape: GlyphShape; tone: Tone }>> = {
  blocked: { shape: 'bang', tone: 'amber' },
  error: { shape: 'cross', tone: 'danger' },
  done: { shape: 'check', tone: 'success' },
  working: { shape: 'half-ring', tone: 'neutral' },
  idle: { shape: 'ring', tone: 'muted' },
  unknown: { shape: 'dashed-ring', tone: 'muted' },
};

const QUIET = /^(panel|layout|terminal)\./;

const isObject = (value: unknown): value is JsonObject => typeof value === 'object' && value !== null && !Array.isArray(value);
const isState = (value: unknown): value is AgentState => typeof value === 'string' && Object.hasOwn(EVENT_STATES, value);

/** What the plain text has before another program's words, where the line has quotation marks. */
const BEFORE_QUOTE = / — (?:text from another program: )?$/;
/** Every character that looks like a double quotation mark. */
const DOUBLE_QUOTES = /[\u201c-\u201f\u2033\u2036\u275d\u275e\u2760\u301d-\u301f\uff02\u{1f676}-\u{1f678}]/gu;

/** The spans of another program's words, or null when they aren't in order within a text of `length`. */
function spans(theirs: unknown, length: number): [number, number][] | null {
  if (!Array.isArray(theirs)) return null;
  let from = 0;
  for (const span of theirs as unknown[]) {
    if (!Array.isArray(span) || span.length !== 2) return null;
    const [start, end] = span as unknown[];
    if (!Number.isInteger(start) || !Number.isInteger(end)) return null;
    if ((start as number) < from || (end as number) <= (start as number) || (end as number) > length) return null;
    from = end as number;
  }
  return theirs as [number, number][];
}

/**
 * A record of the Events panel as its line. The daemon says in `ext.combine` which words of the text
 * are another program's, in UTF-16 units. A record that says nothing is an older daemon's: all one
 * text, with its level. One whose spans don't fit its text is all another program's.
 */
export function eventLine(record: JsonObject, zone: ZoneAt): EventLine {
  const { level, text: _, ...when } = logLine(record, zone);
  const text = typeof record['text'] === 'string' ? record['text'] : '';
  const told = isObject(record['ext']) && isObject(record['ext']['combine']) ? record['ext']['combine'] : null;
  const quiet = typeof record['source'] === 'string' && QUIET.test(record['source']);
  if (told === null) {
    return { ...when, who: null, parts: text === '' ? [] : [{ text, theirs: false }], state: null, level, quiet };
  }
  const { terminal, instance, name, state, theirs = [] } = told;
  const foreign = spans(theirs, text.length) ?? (text === '' ? [] : [[0, text.length]]);
  const own = foreign[0]?.[0] ?? text.length;
  const who = typeof terminal === 'string' && terminal !== '' && typeof name === 'string' && name !== ''
    && name.length <= own && text.startsWith(name)
    ? { terminal, instance: typeof instance === 'string' && instance !== '' ? instance : null, name } : null;
  const parts: EventWords[] = [];
  let at = who === null ? 0 : who.name.length;
  for (const [start, end] of foreign) {
    const before = text.slice(at, start).replace(BEFORE_QUOTE, ' ');
    if (before !== '') parts.push({ text: before, theirs: false });
    parts.push({ text: text.slice(start, end).replace(DOUBLE_QUOTES, '"'), theirs: true });
    at = end;
  }
  if (at < text.length) parts.push({ text: text.slice(at), theirs: false });
  return { ...when, who, parts, state: who !== null && isState(state) ? state : null, level: null, quiet };
}

/** The record without what only draws its line, for the sheet of its fields. */
export function eventFields(record: JsonObject): JsonObject {
  const { ext: _, ...fields } = record;
  return fields;
}
