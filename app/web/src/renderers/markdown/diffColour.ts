/**
 * Syntax colour for the lines of a diff. Each side of a hunk is highlighted as one text, one side
 * per timer task, and comes back as runs of text with classes, which the diff draws as text: the
 * highlighter's markup is never put on the page.
 */
import { COLOUR_FILE_CHARACTERS, COLOUR_SIDE_CHARACTERS } from '../view/diffModel';
import type { DiffFile, DiffLine, Side } from '../view/diffModel';
import { sanitize } from '../sanitize/sanitize';
import { highlightCode } from './highlight';

export interface Run {
  text: string;
  /** The highlighter's classes for the run, or '' for plain text. */
  classes: string;
}

export type Colours = ReadonlyMap<DiffLine, readonly Run[]>;

const LANGUAGES: Record<string, string> = {
  sh: 'bash', bash: 'bash', zsh: 'bash', json: 'json', rs: 'rust',
  ts: 'typescript', tsx: 'typescript', mts: 'typescript', cts: 'typescript',
  js: 'javascript', jsx: 'javascript', mjs: 'javascript', cjs: 'javascript',
  py: 'python', pyi: 'python', yml: 'yaml', yaml: 'yaml', diff: 'diff', patch: 'diff', toml: 'toml',
};

/** The language of a path by its name, or '' for one that stays plain. */
export function languageOf(path: string): string {
  const name = path.slice(path.lastIndexOf('/') + 1);
  if (name === 'Cargo.lock') return 'toml';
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

/** Sides already coloured, by language and text, so a refresh doesn't flash plain. */
const cache = new Map<string, Run[][] | null>();
const CACHE_ENTRIES = 64;

function remember(key: string, runs: Run[][] | null): void {
  cache.set(key, runs);
  if (cache.size > CACHE_ENTRIES) cache.delete(cache.keys().next().value!);
}

interface Job {
  lines: DiffLine[];
  language: string;
  source: string;
}

/** Each hunk side to colour, in reading order, up to the limits. */
function jobsOf(file: DiffFile, paths: Record<Side, string>): Job[] {
  const jobs: Job[] = [];
  let characters = 0;
  for (const section of file.sections) {
    for (const hunk of section.hunks) {
      for (const side of ['old', 'new'] as const) {
        const language = languageOf(paths[side]);
        if (language === '') continue;
        const lines = hunk.entries.flatMap((entry) => (
          entry.kind === 'context' ? [entry[side]] : entry.kind === 'block' ? entry[side] : []));
        const source = lines.map((line) => line.text).join('\n');
        if (source === '' || source.length > COLOUR_SIDE_CHARACTERS
          || characters + source.length > COLOUR_FILE_CHARACTERS) continue;
        characters += source.length;
        jobs.push({ lines, language, source });
      }
    }
  }
  return jobs;
}

/**
 * Colours a file's lines, publishing all coloured so far: at once what is remembered, then after
 * each further side. The returned function stops it, and nothing is published after that.
 */
export function colourFile(file: DiffFile, paths: Record<Side, string>, publish: (colours: Colours) => void): () => void {
  const colours = new Map<DiffLine, readonly Run[]>();
  const add = ({ lines }: Job, runs: Run[][] | null) => {
    if (runs === null) return false;
    lines.forEach((line, index) => colours.set(line, runs[index] ?? []));
    return true;
  };
  const waiting: Job[] = [];
  let remembered = false;
  for (const job of jobsOf(file, paths)) {
    const key = `${job.language}\n${job.source}`;
    if (!cache.has(key)) waiting.push(job);
    else remembered = add(job, cache.get(key)!) || remembered;
  }
  if (remembered) publish(new Map(colours));
  let timer: ReturnType<typeof setTimeout> | undefined;
  let next = 0;
  const step = () => {
    const job = waiting[next];
    if (job === undefined) return;
    next += 1;
    let runs: Run[][] | null = null;
    try {
      runs = colourLines(job.source, job.language);
    } catch {
      // The side stays plain.
    }
    remember(`${job.language}\n${job.source}`, runs);
    // Scheduled first, so a publish that stops the work stops this too.
    if (next < waiting.length) timer = setTimeout(step);
    if (add(job, runs)) publish(new Map(colours));
  };
  if (waiting.length > 0) timer = setTimeout(step);
  return () => {
    clearTimeout(timer);
    next = waiting.length;
  };
}
