/** Draws the Mermaid blocks of a Markdown document, each in a figure beside its source (`figure.ts`). */
import type { BlockLines, DiagramOutcome, RenderError } from '../model/render';
import {
  MAX_BLOCK_BYTES, MAX_NOTE_DIAGRAMS, MAX_NOTE_SOURCE_BYTES, MAX_NOTE_SVG_CHARACTERS,
} from '../renderers/outcome';
import { COVERED, FIGURE_CLASS, FIGURE_EVENT, isFigure } from './figure';
import { isBlock } from './findInText';

/** How long the document waits for its drawings before it is shown without the rest. */
export const DRAW_BUDGET_MS = 100;
/** A drawing wider than its tile gets no smaller than this part of its size, and scrolls sideways then. */
const SMALLEST = 0.6;

interface Block {
  pre: Element;
  source: string;
  bytes: number;
  /** The document's line on which its source starts. */
  line: number;
}

type Drawn = { ok: true; drawing: Element; size: number } | Extract<DiagramOutcome, { ok: false }>;

interface Figure {
  element: HTMLElement;
  /** What it says in place of a drawing; `null` for a drawing. */
  said: string | null;
  button: HTMLButtonElement;
  /** The source is shown in place of the drawing. */
  open: boolean;
  nth: number;
}

const count = (n: number): string => n.toLocaleString('en-US');

const isMermaid = (code: Element): boolean =>
  [...code.classList].some((name) => name.toLowerCase() === 'language-mermaid');

/** The Mermaid blocks of a drawn document, whose block elements `lines` has in the same order. */
function blocksOf(root: Element, lines: readonly BlockLines[]): Block[] {
  const found: Block[] = [];
  let at = 0;
  const visit = (parent: Element): void => {
    for (const child of parent.children) {
      if (isFigure(child)) continue;
      if (isBlock(child)) at += 1;
      if (child.nodeName !== 'CODE' || parent.nodeName !== 'PRE' || !isMermaid(child)) visit(child);
      else {
        const source = child.textContent ?? '';
        found.push({ pre: parent, source, bytes: new TextEncoder().encode(source).byteLength, line: lines[at - 1]?.[0] ?? 1 });
      }
    }
  };
  if (root.querySelector('pre > code[class]') !== null) visit(root);
  return found;
}

/**
 * What a message of Pele's says, in one line, as the daemon tells an agent (`core/note_diagrams.rs`). A
 * syntax error's starts with a line number within the block and quotes the source with a pointer below
 * it, and says what is wrong after that. A lexical error says it before.
 */
export function reasonOf(message: string): string {
  const lines = message.split('\n').map((line) => line.trim());
  const pointer = lines.map((line) => /^-*\^$/.test(line)).lastIndexOf(true);
  const said = lines.slice(pointer + 1).filter((line) => line !== '').join(' ');
  if (said !== '' || pointer === -1) return said;
  const first = lines[0]!;
  return /^.*? on line [\d.:]*(.*)$/.exec(first)?.[1]!.trim() || first;
}

function failed({ message, line }: RenderError, first: number): string {
  return `Couldn't draw this diagram${line === undefined ? '' : `, line ${first + line - 1}`}: ${reasonOf(message)}`;
}

/** Another task, so that the page can be painted and the user is heard between two drawings. */
const nextTask = (): Promise<void> => new Promise((done) => { setTimeout(done, 0); });

export class NoteDiagrams {
  /** By its `pre`, which stays through the revisions that don't change it: nothing is drawn twice. */
  private readonly drawn = new WeakMap<Element, Drawn>();
  private readonly drawing = new WeakMap<Element, Promise<void>>();
  private readonly figures = new WeakMap<Element, Figure>();
  /** Those of the document on screen. */
  private blocks: readonly Block[] = [];
  private deadline = 0;
  /** What `prepare` started, which can outlast it. */
  private preparing: Promise<void> = Promise.resolve();

  constructor(
    private readonly draw: (source: string) => Promise<DiagramOutcome>,
    /** Runs a change of the document's height with the reader's place kept. */
    private readonly inPlace: (change: () => void) => void,
  ) {}

  /**
   * Draws the blocks of a document that isn't on screen yet, until the time is up. `same` finds the block
   * on screen that a top-level one is: that one stays, with the drawing it has or gets here. A renderer that is slow to load holds
   * the document no longer than that either.
   */
  async prepare(
    root: Element, lines: readonly BlockLines[], same: (block: Element) => Element | null, isWanted: () => boolean,
  ): Promise<void> {
    const deadline = performance.now() + DRAW_BUDGET_MS;
    this.deadline = deadline;
    this.preparing = Promise.resolve();
    const found = new Map<Element, Element | null>();
    const staying = (pre: Element): Element => {
      let top = pre;
      while (top.parentElement !== null && top.parentElement !== root) top = top.parentElement;
      if (!found.has(top)) found.set(top, same(top));
      const stays = found.get(top) ?? null;
      if (stays === null || top === pre) return stays ?? pre;
      return stays.querySelectorAll('pre')[[...top.querySelectorAll('pre')].indexOf(pre as HTMLPreElement)] ?? pre;
    };
    const blocks = blocksOf(root, lines).map((block) => ({ ...block, pre: staying(block.pre) }));
    if (blocks.length === 0) return;
    this.preparing = this.fill(blocks, async () => isWanted() && performance.now() < deadline);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const late = new Promise<void>((done) => { timer = setTimeout(done, DRAW_BUDGET_MS); });
    await Promise.race([this.preparing, late]);
    clearTimeout(timer);
  }

  /** Puts the figures into the document, which is on screen now. */
  lay(root: Element, lines: readonly BlockLines[]): void {
    this.blocks = blocksOf(root, lines);
    this.apply();
  }

  /**
   * Draws what `prepare` didn't, with the page free between two drawings once its time is up. It waits
   * while a newer document is prepared, and goes on if that one is never shown.
   */
  async rest(): Promise<void> {
    const { blocks, deadline } = this;
    const isShown = () => this.blocks === blocks;
    const show = () => {
      if (!isShown()) return;
      let news: Element[] = [];
      this.inPlace(() => { news = this.apply(); });
      news.forEach(tell);
    };
    let seen = this.preparing;
    await seen;
    show();
    await this.fill(blocks, async () => {
      if (performance.now() >= deadline) await nextTask();
      while (seen !== this.preparing) {
        seen = this.preparing;
        await seen;
        // The newer one is shown now, if it is at all.
        await nextTask();
      }
      return isShown();
    }, show);
  }

  /** The document is gone, or the panel. */
  stop(): void {
    this.blocks = [];
  }

  private async fill(
    blocks: readonly Block[], mayGoOn: () => Promise<boolean>, each = () => {},
  ): Promise<void> {
    for (;;) {
      const refused = this.refusals(blocks);
      const next = blocks.find((block, i) => refused[i] === null && !this.drawn.has(block.pre));
      if (next === undefined || !(await mayGoOn())) return;
      await this.drawOnce(next);
      each();
    }
  }

  /** A block that stays can be asked for by two documents at once. */
  private drawOnce({ pre, source }: Block): Promise<void> {
    let drawing = this.drawing.get(pre);
    if (drawing === undefined) {
      drawing = this.draw(source).then((outcome) => { this.drawn.set(pre, outcome.ok ? asDrawn(outcome) : outcome); });
      this.drawing.set(pre, drawing);
    }
    return drawing;
  }

  /**
   * Why each block isn't to be drawn, by the limits; `null` for one that is. The daemon counts the same
   * way (`mcp_server/note_diagrams.rs`): in document order, up to the first block past one of the document's.
   */
  private refusals(blocks: readonly Block[]): (string | null)[] {
    let [bytes, size] = [0, 0];
    let ended: string | null = null;
    return blocks.map((block, i) => {
      if (i >= MAX_NOTE_DIAGRAMS) ended ??= `this document has more than ${count(MAX_NOTE_DIAGRAMS)} diagrams`;
      if (ended !== null) return ended;
      if (block.bytes > MAX_BLOCK_BYTES) return `its source is more than ${count(MAX_BLOCK_BYTES)} bytes`;
      bytes += block.bytes;
      if (bytes > MAX_NOTE_SOURCE_BYTES) ended = `this document's diagrams have more than ${count(MAX_NOTE_SOURCE_BYTES)} bytes of source`;
      const drawn = this.drawn.get(block.pre);
      if (drawn?.ok === true) size += drawn.size;
      if (size > MAX_NOTE_SVG_CHARACTERS) ended ??= `this document's diagrams are more than ${count(MAX_NOTE_SVG_CHARACTERS)} characters of SVG`;
      return ended;
    });
  }

  /** Gives each block the figure it should have now, and returns those whose figure is another one. */
  private apply(): Element[] {
    const news: Element[] = [];
    const refused = this.refusals(this.blocks);
    this.blocks.forEach((block, i) => {
      const drawn = this.drawn.get(block.pre);
      const reason = refused[i];
      const said = reason != null ? `Not drawn: ${reason}`
        : drawn === undefined || drawn.ok ? null
          : drawn.limit === true ? `Not drawn: ${drawn.error.message}` : failed(drawn.error, block.line);
      if (said === null && drawn === undefined) {
        // Still to be drawn. It can have been past a limit before.
        if (this.figures.get(block.pre) === undefined) return;
        this.figures.get(block.pre)!.element.remove();
        this.figures.delete(block.pre);
        news.push(block.pre);
        return;
      }
      if (this.show(block.pre, i + 1, said, drawn?.ok === true ? drawn.drawing : null)) news.push(block.pre);
    });
    return news;
  }

  /** Whether the figure is another one now. What it says can change without its block: a line, or a limit. */
  private show(pre: Element, nth: number, said: string | null, drawing: Element | null): boolean {
    let figure = this.figures.get(pre);
    const was = figure?.said;
    if (figure === undefined) {
      const element = document.createElement('div');
      element.className = FIGURE_CLASS;
      figure = { element, said, button: this.button(pre), open: false, nth };
      this.figures.set(pre, figure);
      pre.prepend(element);
    }
    figure.said = said;
    figure.nth = nth;
    label(figure);
    if (was === said) return false;
    if (said !== null || drawing === null) {
      const note = document.createElement('div');
      note.className = 'combine-figure-note';
      note.textContent = said;
      figure.element.replaceChildren(note);
      pre.removeAttribute(COVERED);
    } else {
      // Above the drawing, so that it stays under the pointer when the block's height changes.
      figure.element.replaceChildren(figure.button, drawing);
      pre.toggleAttribute(COVERED, !figure.open);
    }
    return true;
  }

  private button(pre: Element): HTMLButtonElement {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'combine-figure-source';
    button.addEventListener('click', () => {
      const figure = this.figures.get(pre);
      if (figure === undefined) return;
      this.inPlace(() => {
        figure.open = !figure.open;
        label(figure);
        pre.toggleAttribute(COVERED, !figure.open);
      });
      tell(pre);
    });
    return button;
  }
}

/** Says on the button what it shows. Its name has the word on it, for who presses it by voice. */
function label({ button, open, nth }: Figure): void {
  const [word, name] = open ? ['Diagram', `Show diagram ${nth}`] : ['Source', `Show source, diagram ${nth}`];
  if (button.textContent !== word) button.textContent = word;
  if (button.getAttribute('aria-label') !== name) button.setAttribute('aria-label', name);
}

/** Tells comments and find, which may have no other sign of it. */
const tell = (pre: Element): void => { pre.dispatchEvent(new CustomEvent(FIGURE_EVENT, { bubbles: true })); };

function asDrawn({ fragment, size }: Extract<DiagramOutcome, { ok: true }>): Drawn {
  const drawing = fragment.firstElementChild as Element;
  const svg = drawing.querySelector('svg');
  const width = Number(svg?.getAttribute('width'));
  if (svg != null && width > 0) svg.style.minWidth = `${Math.round(width * SMALLEST)}px`;
  return { ok: true, drawing, size };
}
