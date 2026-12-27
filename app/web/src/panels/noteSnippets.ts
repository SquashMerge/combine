/**
 * The lines a permalink names, shown below a link that stands alone in its block. The box is beside
 * the document's text (`figure.ts`), so comments, find and copying see the link alone.
 */
import type { SnippetResult } from '../model/panels';
import type { PluginTarget } from '../model/pluginManagement';
import { parsePermalink, type Permalink } from '../model/permalink';
import { loadDiffColour } from '../renderers/lazy';
import { OPEN_URL_ATTRIBUTE } from '../renderers/links';
import type { Run } from '../renderers/markdown/diffColour';
import { isBeside, SNIPPET_CLASS } from './figure';

/** The most boxes a document gets; further links stay links. */
export const MAX_SNIPPETS = 20;

/** How long after it the host is asked again for what an approval or a wait may give. */
export const RETRY_MS = 5_000;
/** The failures another call may not have. */
const TRIED_AGAIN: ReadonlySet<string> = new Set(['github_failed', 'github_timeout']);

interface Actions {
  /** Shows the sources the user has yet to approve; without it the box only says so. */
  review?: (target: PluginTarget, invoker: HTMLButtonElement) => void;
  again(url: string): void;
}

/** Characters that change how code reads without being seen: controls, line separators and whatever Unicode says to ignore. */
const HIDDEN = /([\u0000-\u0008\u000b-\u001f\u007f-\u009f\u2028\u2029\p{Default_Ignorable_Code_Point}])/u;

interface Target {
  link: Element;
  url: string;
  named: Permalink;
}

/** The link that is all there is in a paragraph or a list item. */
function aloneIn(block: Element): Element | null {
  let link: Element | null = null;
  for (const node of block.childNodes) {
    if (isBeside(node) || (block.nodeName === 'LI' && (node.nodeName === 'UL' || node.nodeName === 'OL'))) continue;
    if (node.nodeType === Node.TEXT_NODE && (node.textContent ?? '').trim() === '') continue;
    if (link !== null || node.nodeName !== 'A') return null;
    link = node as Element;
  }
  return link;
}

function targetsOf(root: Element): Target[] {
  const found: Target[] = [];
  for (const block of root.querySelectorAll('p, li')) {
    if (found.length === MAX_SNIPPETS) break;
    const link = aloneIn(block);
    const url = link?.getAttribute(OPEN_URL_ATTRIBUTE) ?? null;
    const named = url === null ? null : parsePermalink(url);
    let beside = false;
    for (let at: Element | null = block; at !== null && at !== root; at = at.parentElement) beside ||= isBeside(at);
    if (link !== null && url !== null && named !== null && !beside) found.push({ link, url, named });
  }
  return found;
}

function element<Tag extends keyof HTMLElementTagNameMap>(tag: Tag, name: string): HTMLElementTagNameMap[Tag] {
  const made = document.createElement(tag);
  made.className = name;
  return made;
}

/** Puts `text` into `parent` as text, each hidden character shown by its number. */
function write(parent: Element, text: string, classes = ''): void {
  text.split(HIDDEN).forEach((piece, index) => {
    if (piece === '') return;
    const hidden = index % 2 === 1;
    if (!hidden && classes === '') return void parent.append(piece);
    const span = element('span', hidden ? 'combine-snippet-hidden' : classes);
    span.textContent = hidden ? `U+${piece.codePointAt(0)!.toString(16).toUpperCase().padStart(4, '0')}` : piece;
    parent.append(span);
  });
}

async function colour(code: Element, lines: readonly string[], path: string): Promise<void> {
  let coloured: Run[][] | null;
  try {
    const { colourLines, languageOf } = await loadDiffColour();
    coloured = colourLines(lines.join('\n'), languageOf(path));
  } catch {
    return;
  }
  coloured?.forEach((runs, index) => {
    const line = code.children[index];
    if (line === undefined) return;
    line.textContent = '';
    for (const run of runs) write(line, run.text, run.classes);
  });
}

function button(name: string, words: string, act: (made: HTMLButtonElement) => void): HTMLButtonElement {
  const made = element('button', name);
  made.type = 'button';
  made.textContent = words;
  made.addEventListener('click', () => act(made));
  return made;
}

function box({ url, named }: Target, result: SnippetResult, actions: Actions): HTMLElement {
  const made = element('div', SNIPPET_CLASS);
  const head = element('div', 'combine-snippet-head');
  const link = element('a', 'combine-snippet-link');
  link.setAttribute(OPEN_URL_ATTRIBUTE, url);
  link.setAttribute('role', 'link');
  link.tabIndex = 0;
  const { owner, repo, path, first, last } = named;
  const range = first === last ? `line ${first}` : `lines ${first}–${last}`;
  write(link, `${owner}/${repo} · ${path} · ${range}`);
  head.append(link);
  made.append(head);
  if (result.type === 'problem') {
    const said = element('div', 'combine-snippet-note');
    said.textContent = result.message;
    made.append(said);
    const { target } = result;
    const { review } = actions;
    if (target !== undefined && review !== undefined) {
      made.append(button('combine-snippet-act', 'Review sources', (invoker) => review(target, invoker)));
    }
    if (TRIED_AGAIN.has(result.code)) {
      made.append(button('combine-snippet-act', 'Try again', () => actions.again(url)));
    }
    return made;
  }
  if (result.from === 'project') {
    const from = element('span', 'combine-snippet-from');
    from.textContent = 'from this project';
    head.append(from);
  }
  head.append(button('combine-snippet-copy', 'Copy', (copy) => {
    navigator.clipboard?.writeText(result.lines.join('\n')).then(
      () => { copy.textContent = 'Copied'; },
      () => { copy.textContent = 'Couldn’t copy'; },
    );
  }));
  const code = element('div', 'combine-snippet-code');
  result.lines.forEach((text, index) => {
    const line = element('div', 'combine-snippet-line');
    line.dataset['line'] = String(result.first + index);
    write(line, text);
    code.append(line);
  });
  made.append(code);
  const more = result.last - result.first + 1 - result.lines.length;
  if (more > 0) {
    const said = element('div', 'combine-snippet-note');
    said.textContent = `… ${more.toLocaleString('en-US')} more ${more === 1 ? 'line' : 'lines'}`;
    made.append(said);
  }
  void colour(code, result.lines, path);
  return made;
}

function codeOf(answer: SnippetResult | undefined): string | undefined {
  return answer?.type === 'problem' ? answer.code : undefined;
}

export class NoteSnippets {
  /** By link. A commit's lines never change, so these are asked for once. */
  private readonly answers = new Map<string, SnippetResult>();
  /** The answer each box on the page was made from. */
  private readonly shown = new WeakMap<Element, SnippetResult>();
  /** Those of the document on screen. */
  private targets: readonly Target[] = [];
  private waiting: string[] = [];
  private asking = false;
  private retry: ReturnType<typeof setTimeout> | undefined;
  private root: Element | null = null;

  constructor(
    private readonly fetch: (url: string) => Promise<SnippetResult>,
    /** Runs a change of the document's height with the reader's place kept. */
    private readonly inPlace: (change: () => void) => void,
    private readonly review?: Actions['review'],
  ) {}

  /** Puts the boxes known into the document, which is on screen now, and asks for the others. */
  lay(root: Element): void {
    this.root = root;
    this.targets = targetsOf(root);
    // Only the document's own, so that a file followed through many links keeps no more.
    const linked = new Set(this.targets.map(({ url }) => url));
    for (const url of this.answers.keys()) if (!linked.has(url)) this.answers.delete(url);
    this.draw();
    this.again();
  }

  /** Asks again for what couldn't be shown, or never was: the host or the project may have changed. */
  again(): void {
    this.waiting = [...new Set(this.targets.map(({ url }) => url))]
      .filter((url) => this.answers.get(url)?.type !== 'lines');
    void this.ask();
  }

  /** The document is gone, or the panel. */
  stop(): void {
    clearTimeout(this.retry);
    this.root = null;
    this.targets = [];
    this.waiting = [];
  }

  /** One at a time: the host looks at one file at a time anyway. */
  private async ask(): Promise<void> {
    if (this.asking) return;
    this.asking = true;
    for (let url = this.waiting.shift(); url !== undefined; url = this.waiting.shift()) {
      let result: SnippetResult;
      try {
        result = await this.fetch(url);
      } catch {
        // No box; the next draw or connection asks again.
        continue;
      }
      // A drawing while the host looked has queued it again.
      this.waiting = this.waiting.filter((other) => other !== url);
      // The document may have lost the link while the host looked.
      if (this.root !== null && !this.targets.some((target) => target.url === url)) continue;
      const was = this.answers.get(url);
      this.answers.set(url, result);
      // The source may be approved now: the links that left it to this one ask.
      if (codeOf(was) === 'not_approved' && codeOf(result) !== 'not_approved') {
        this.waiting = [...new Set([...this.waiting, ...this.answered('not_approved')])];
      }
      const same = was?.type === 'problem' && result.type === 'problem'
        && was.code === result.code && was.message === result.message;
      if (same) this.answers.set(url, was);
      else if (this.targets.some((target) => target.url === url)) this.inPlace(() => this.draw());
    }
    this.asking = false;
    this.later();
  }

  /** The links on screen whose answer is the problem `code`. */
  private answered(code: string): string[] {
    return this.targets.map(({ url }) => url).filter((url) => codeOf(this.answers.get(url)) === code);
  }

  /** Asks again in a while, while a box waits on an approval or on the source. */
  private later(): void {
    clearTimeout(this.retry);
    // One link finds out whether the source is approved, as each ask costs the host a look.
    const waits = () => [...this.answered('rate_limited'), ...this.answered('not_approved').slice(0, 1)];
    if (waits().length === 0) return;
    this.retry = setTimeout(() => {
      this.waiting = [...new Set([...this.waiting, ...waits()])];
      void this.ask();
    }, RETRY_MS);
  }

  private ofBox(): Actions {
    return {
      ...(this.review === undefined ? {} : { review: this.review }),
      again: (url) => {
        this.waiting = [...new Set([...this.waiting, url])];
        void this.ask();
      },
    };
  }

  private draw(): void {
    const kept = new Set<Element>();
    for (const target of this.targets) {
      const answer = this.answers.get(target.url);
      // Not always the link's next sibling: the marks of what changed put pieces of the old text there too.
      const old = [...target.link.parentElement?.children ?? []].find((child) => child.classList.contains(SNIPPET_CLASS)) ?? null;
      // A link nothing can show stays a link.
      if (answer === undefined || (answer.type === 'problem' && answer.code === 'no_source')) continue;
      if (old !== null && this.shown.get(old) === answer) {
        kept.add(old);
        continue;
      }
      const made = box(target, answer, this.ofBox());
      this.shown.set(made, answer);
      kept.add(made);
      if (old === null) target.link.after(made);
      else old.replaceWith(made);
    }
    // A block that stayed may no longer have its link alone.
    for (const old of [...(this.root?.getElementsByClassName(SNIPPET_CLASS) ?? [])]) {
      if (!kept.has(old)) old.remove();
    }
  }
}
