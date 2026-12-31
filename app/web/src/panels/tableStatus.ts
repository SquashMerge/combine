import { GLYPH_PARTS, type GlyphShape } from '../model/glyphs';
import type { TableToolbarSlot } from '../model/tableSession';
import { LOADED_ROWS_COPY, PENDING_COPY, RETRYING_COPY } from './dataPanelView';

const SVG_NS = 'http://www.w3.org/2000/svg';

/** What a table panel says on its table's toolbar line, right after the row count. */
export interface ToolbarStatus {
  glyph: GlyphShape | null;
  word: string;
  /** The glyph and the word stand before the row count, where they are never cut. */
  leads?: boolean;
  /** What follows the word, such as `· updated 3 min ago`. */
  detail: string | null;
  /** A newer result is being pulled or drawn. */
  pending: boolean;
  /** A Retry is sent or its run may still be going (#425): it says so in place of `pending`. */
  retrying?: boolean;
  /** The records loaded when more exist than are drawn: the count reads `first N loaded`. */
  loaded: number | null;
  /** What a stream left out or lost. */
  notice?: string | null;
}

interface Painted {
  lead: HTMLElement | undefined;
  separator: HTMLElement;
  loaded: HTMLElement;
  loadedText: Text;
  summary: HTMLElement;
  glyph: SVGSVGElement | null;
  shape: GlyphShape | null;
  word: HTMLElement;
  detail: HTMLElement;
  pending: HTMLElement;
  notice: HTMLElement;
}

function span(className: string, text?: string): HTMLSpanElement {
  const node = document.createElement('span');
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function separator(): HTMLSpanElement {
  const node = span('data-panel-separator', '· ');
  node.setAttribute('aria-hidden', 'true');
  return node;
}

/** The same decorative 12×12 shape `StateGlyph` draws in the header. */
function glyph(shape: GlyphShape): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, 'svg');
  const attrs: Record<string, string> = {
    class: 'state-glyph', 'data-glyph': shape, width: '12', height: '12', viewBox: '0 0 12 12',
    fill: 'currentColor', stroke: 'currentColor', 'aria-hidden': 'true', focusable: 'false',
  };
  for (const [name, value] of Object.entries(attrs)) svg.setAttribute(name, value);
  for (const part of GLYPH_PARTS[shape]) {
    const node = document.createElementNS(SVG_NS, part.tag);
    for (const [name, value] of Object.entries(part.attrs)) node.setAttribute(name, value);
    svg.append(node);
  }
  return svg;
}

/**
 * Builds the status in a table's slot: the paging part of the count, then the glyph, word, age and
 * pending note the header would show. The pending note is the same polite status as the header's:
 * always there, so a refresh changes only its text, and announced without taking the focus.
 */
function build(slot: HTMLElement, lead: HTMLElement | undefined): Painted {
  const loadedText = document.createTextNode('');
  const loaded = span('data-panel-loaded');
  loaded.title = slot.dataset.loadedCopy ?? LOADED_ROWS_COPY;
  loaded.append(separator(), loadedText);
  const summary = span('data-panel-toolbar-status');
  const word = span('data-panel-word');
  const detail = span('data-panel-detail');
  const pending = span('data-panel-pending');
  pending.setAttribute('role', 'status');
  pending.setAttribute('aria-live', 'polite');
  const notice = span('data-panel-notice');
  notice.dataset.testid = 'stream-notice';
  const before = separator();
  summary.append(before, word, detail, pending, notice);
  slot.replaceChildren(loaded, summary);
  return { lead, separator: before, loaded, loadedText, summary, glyph: null, shape: null, word, detail, pending, notice };
}

function setText(node: Node, text: string): void {
  if (node.textContent !== text) node.textContent = text;
}

/** Changes only what differs, so a live region is never redrawn with the text it already has. */
function paint(painted: Painted, status: ToolbarStatus | null): void {
  const loaded = status?.loaded ?? null;
  painted.loaded.hidden = loaded === null;
  setText(painted.loadedText, loaded === null ? '' : `first ${loaded.toLocaleString('en-US')} loaded`);
  painted.summary.hidden = status === null;
  const { lead } = painted;
  const leads = status?.leads === true;
  if (lead !== undefined && leads !== (painted.word.parentNode === lead)) {
    const moved = painted.glyph === null ? [painted.word] : [painted.glyph, painted.word];
    if (leads) lead.append(...moved);
    else painted.separator.after(...moved);
    painted.separator.hidden = leads;
  }
  const shape = status?.glyph ?? null;
  if (shape !== painted.shape) {
    painted.glyph?.remove();
    painted.glyph = shape === null ? null : glyph(shape);
    if (painted.glyph !== null) painted.word.before(painted.glyph);
    painted.shape = shape;
  }
  setText(painted.word, status?.word ?? '');
  setText(painted.detail, status?.detail ?? '');
  const note = status?.retrying === true ? RETRYING_COPY : status?.pending === true ? PENDING_COPY : null;
  if (note !== null) {
    if (painted.pending.textContent !== `· ${note}`) painted.pending.replaceChildren(separator(), note);
  } else if (painted.pending.firstChild !== null) {
    painted.pending.replaceChildren();
  }
  const notice = status?.notice ?? '';
  if (painted.notice.textContent === (notice === '' ? '' : `· ${notice}`)) return;
  painted.notice.replaceChildren(...(notice === '' ? [] : [separator(), notice]));
}

/**
 * The status of one table panel, shown on its table's toolbar line instead of a line above the
 * content. Each table the panel draws attaches its slot, and every slot shows the latest status.
 * `changed` is told, after the table that attached or detached is in place, that the slots changed.
 */
export class TableStatusHost implements TableToolbarSlot {
  private readonly slots = new Map<HTMLElement, Painted>();
  private status: ToolbarStatus | null = null;
  /** The slot attached last, which may not be in the document yet: its table is being shown. */
  private newest: HTMLElement | null = null;

  constructor(private readonly changed: () => void) {}

  attach(slot: HTMLElement, lead?: HTMLElement): () => void {
    const painted = build(slot, lead);
    this.slots.set(slot, painted);
    this.newest = slot;
    paint(painted, this.status);
    queueMicrotask(this.changed);
    return () => this.detach(slot);
  }

  private detach(slot: HTMLElement): void {
    const painted = this.slots.get(slot);
    if (painted === undefined) return;
    this.slots.delete(slot);
    painted.lead?.replaceChildren();
    if (this.newest === slot) this.newest = null;
    slot.replaceChildren();
    queueMicrotask(this.changed);
  }

  /** How many slots the host holds: those of the shown tables, and at most one being shown. */
  get size(): number {
    return this.slots.size;
  }

  /** Whether a drawn table shows the status: one of the slots is in the document. */
  get shown(): boolean {
    for (const slot of this.slots.keys()) if (slot.isConnected) return true;
    return false;
  }

  /**
   * Shows `status` in every slot. A slot out of the document, other than the one attached last,
   * belongs to a table that is no longer shown: the host lets it go.
   */
  show(status: ToolbarStatus | null): void {
    this.status = status;
    for (const slot of [...this.slots.keys()]) {
      if (!slot.isConnected && slot !== this.newest) this.detach(slot);
    }
    for (const painted of this.slots.values()) paint(painted, status);
  }
}
