/**
 * Syntax colour for the lines of a diff. Each side of a hunk is highlighted in pieces of whole
 * lines, one piece per timer task and only those with lines asked for, and comes back as runs of
 * text with classes, which the diff draws as text: the highlighter's markup is never put on the page.
 */
import { COLOUR_LINE_CHARACTERS, COLOUR_PIECE_CHARACTERS } from '../view/diffModel';
import type { DiffFile, DiffLine, Side } from '../view/diffModel';
import { sanitize } from '../sanitize/sanitize';
import { highlightCode } from './highlight';

export interface Run {
  text: string;
  /** The highlighter's classes for the run, or '' for plain text. */
  classes: string;
}

export type Colours = ReadonlyMap<DiffLine, readonly Run[]>;

/**
 * The language of each file extension that is coloured. C++, Java and HTML/XML aren't: a piece of any
 * of them can take the highlighter over 50 ms (test/manual/diff.tsx times the others).
 */
export const LANGUAGES: Readonly<Record<string, string>> = {
  sh: 'bash', bash: 'bash', zsh: 'bash', json: 'json', rs: 'rust',
  ts: 'typescript', tsx: 'typescript', mts: 'typescript', cts: 'typescript',
  js: 'javascript', jsx: 'javascript', mjs: 'javascript', cjs: 'javascript',
  py: 'python', pyi: 'python', yml: 'yaml', yaml: 'yaml', diff: 'diff', patch: 'diff', toml: 'toml',
  c: 'c', h: 'c', css: 'css', dockerfile: 'dockerfile', go: 'go', md: 'markdown', markdown: 'markdown',
  sql: 'sql', swift: 'swift',
};

/** The language of a path by its name, or '' for one that stays plain. */
export function languageOf(path: string): string {
  const name = path.slice(path.lastIndexOf('/') + 1);
  if (name === 'Cargo.lock') return 'toml';
  if (name === 'Dockerfile' || name.startsWith('Dockerfile.')) return 'dockerfile';
  const dot = name.lastIndexOf('.');
  const extension = dot < 0 ? '' : name.slice(dot + 1).toLowerCase();
  return Object.hasOwn(LANGUAGES, extension) ? LANGUAGES[extension]! : '';
}

/** The runs of each line of `source`, or null where it can't be coloured without changing it. */
export function colourLines(source: string, language: string): Run[][] | null {
  const markup = highlightCode(source, language);
  if (markup === '') return null;
  let fragment: DocumentFragment;
  try {
    fragment = sanitize(markup, 'html');
  } catch {
    return null;
  }
  if (fragment.textContent !== source) return null;
  const lines: Run[][] = [[]];
  const walk = (node: Node, classes: string) => {
    if (node.nodeType === Node.TEXT_NODE) {
      (node.textContent ?? '').split('\n').forEach((text, index) => {
        if (index > 0) lines.push([]);
        if (text !== '') lines[lines.length - 1]!.push({ text, classes });
      });
      return;
    }
    const own = node instanceof Element
      ? [...node.classList].filter((name) => name.startsWith('hljs-')).join(' ') : '';
    for (const child of node.childNodes) walk(child, own || classes);
  };
  walk(fragment, '');
  return lines;
}

/** Pieces already coloured, by language and text, so a refresh doesn't flash plain. */
const cache = new Map<string, Run[][] | null>();
const CACHE_ENTRIES = 64;

function remember(key: string, runs: Run[][] | null): void {
  cache.set(key, runs);
  if (cache.size > CACHE_ENTRIES) cache.delete(cache.keys().next().value!);
}

/** Lines of one side of one hunk that are highlighted together. */
interface Piece {
  lines: readonly DiffLine[];
  language: string;
  done: boolean;
}

/**
 * Cuts a side into texts of at most the limit, between lines, at a blank line near the end of the
 * piece where there is one. A line over the line limit is in no piece, and ends one.
 */
function cut(lines: readonly DiffLine[]): DiffLine[][] {
  const pieces: DiffLine[][] = [];
  for (let from = 0; from < lines.length;) {
    let size = -1;
    let end = from;
    let blank = 0;
    for (; end < lines.length && lines[end]!.text.length <= COLOUR_LINE_CHARACTERS
      && size + lines[end]!.text.length + 1 <= COLOUR_PIECE_CHARACTERS; end += 1) {
      size += lines[end]!.text.length + 1;
      if (size > COLOUR_PIECE_CHARACTERS * 0.75 && lines[end]!.text.trim() === '') blank = end + 1;
    }
    if (end === from) {
      from += 1;
      continue;
    }
    if (end < lines.length && blank > from) end = blank;
    pieces.push(lines.slice(from, end));
    from = end;
  }
  return pieces;
}

/** The piece of each line of a file in a language that is coloured. */
function piecesOf(file: DiffFile, paths: Record<Side, string>): Map<DiffLine, Piece> {
  const pieces = new Map<DiffLine, Piece>();
  for (const section of file.sections) {
    for (const hunk of section.hunks) {
      for (const side of ['old', 'new'] as const) {
        const language = languageOf(paths[side]);
        if (language === '') continue;
        const lines = hunk.entries.flatMap((entry) => (
          entry.kind === 'context' ? [entry[side]] : entry.kind === 'block' ? entry[side] : []));
        for (const part of cut(lines)) {
          const piece = { lines: part, language, done: false };
          for (const line of part) pieces.set(line, piece);
        }
      }
    }
  }
  return pieces;
}

export interface Colourer {
  /** The lines to colour now, those nearest the view first; it may be called again at any time. */
  near(lines: readonly DiffLine[]): void;
  /** Nothing is highlighted or published after this. */
  stop(): void;
}

/**
 * Colours a file's lines as they are asked for, publishing all coloured so far: at once what is
 * remembered, then after each further piece.
 */
export function colourFile(file: DiffFile, paths: Record<Side, string>, publish: (colours: Colours) => void): Colourer {
  const pieces = piecesOf(file, paths);
  const colours = new Map<DiffLine, readonly Run[]>();
  let waiting: Piece[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  let stopped = false;
  const add = (piece: Piece, runs: Run[][] | null) => {
    piece.done = true;
    if (runs === null) return false;
    piece.lines.forEach((line, index) => colours.set(line, runs[index] ?? []));
    return true;
  };
  const keyOf = (piece: Piece) => `${piece.language}\n${piece.lines.map((line) => line.text).join('\n')}`;
  const schedule = () => {
    if (timer === undefined && waiting.length > 0) timer = setTimeout(step);
  };
  const step = () => {
    timer = undefined;
    const piece = waiting.shift();
    if (piece === undefined) return;
    const key = keyOf(piece);
    let runs: Run[][] | null = null;
    try {
      runs = colourLines(key.slice(piece.language.length + 1), piece.language);
    } catch {
      // The piece stays plain.
    }
    remember(key, runs);
    // Scheduled first, so a publish that stops the work stops this too.
    schedule();
    if (add(piece, runs)) publish(new Map(colours));
  };
  return {
    near(lines) {
      if (stopped) return;
      const wanted = new Set<Piece>();
      for (const line of lines) {
        const piece = pieces.get(line);
        if (piece !== undefined && !piece.done) wanted.add(piece);
      }
      let remembered = false;
      waiting = [...wanted].filter((piece) => {
        const key = keyOf(piece);
        if (!cache.has(key)) return true;
        remembered = add(piece, cache.get(key)!) || remembered;
        return false;
      });
      schedule();
      if (remembered) publish(new Map(colours));
    },
    stop() {
      stopped = true;
      waiting = [];
      clearTimeout(timer);
    },
  };
}
