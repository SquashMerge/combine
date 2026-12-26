/** The nodes and groups of a drawn Mermaid diagram: what in it can be commented on, and where that is. */
import { startOf } from '../model/commentPrompt';
import type { DrawnDiagram } from '../model/passage';
import { TEXT_MAX_BYTES } from '../model/passage';
import { type CommentAnchor, type PartAnchor, lowerFirst, linesLabel } from '../model/panelThreads';
import { OPEN_URL_ATTRIBUTE } from '../renderers/links';
import type { Drawing, Spot } from './drawing';
import { revealBox } from './revealRange';

/** As Pele marks them. Each has its ID in the source as `data-id`. */
const PARTS = '.pele-node, .pele-cluster';
/** Where a diagram starts and ends, and its notes. They have an ID that isn't in the source. */
const NAMELESS = '.pele-state-start, .pele-state-end, .pele-note';
/** The number Pele gives a group without an ID. It changes when a group is added. */
const NUMBERED = /^(subGraph|id-)\d+$/;
/** A group's title that an edge runs through is drawn above the edge, outside its group, and not in it. */
const TITLE = '.pele-cluster-title';
/** A participant of a sequence diagram is drawn again under it. */
const AGAIN = 'pele-actor-footer';

type Named = Pick<PartAnchor, 'kind' | 'id'>;

interface Part extends Named {
  text: string;
  cut: boolean;
  elements: Element[];
}

/** A part the user points at, and which of its drawings. */
export interface PickedPart extends Named {
  nth: number;
  /** Which of a document's diagrams it is in. */
  of?: DiagramDrawing;
}

/** Where parts can be picked: a diagram, or a document with some. */
export interface Parts {
  /** What the pointer is followed in. */
  readonly root: Element;
  /** Whether the pointer is in a diagram. */
  holds(target: EventTarget | null): boolean;
  partAt(target: EventTarget | null): PickedPart | null;
  boxOf(part: PickedPart): DOMRect | null;
  anchorOf(part: PickedPart): PartAnchor | null;
}

const partOf = (element: Element): Element | null => element.closest(PARTS);
const nameOf = ({ kind, id }: Named): string => `${kind} ${id}`;

/** Its label, in which Pele draws each line and each change of style as a piece of its own. */
function labelOf(part: Element, titles: readonly Element[]): string {
  const inside = [...part.querySelectorAll('text')].filter((text) => partOf(text) === part);
  const own = inside.length > 0 || !part.matches('.pele-cluster') ? inside
    : titles.filter((title) => title.getAttribute('data-id') === part.getAttribute('data-id'))
      .flatMap((title) => [...title.querySelectorAll('text')]);
  const label = own.find((text) => text.matches('.pele-label, .pele-cluster-label')) ?? own[0];
  if (label === undefined) return '';
  const pieces = label.children.length === 0 ? [label.textContent ?? '']
    : [...label.children].map((piece) => (piece.hasAttribute('x') ? ' ' : '') + piece.textContent);
  return pieces.join('').replace(/\s+/g, ' ').trim();
}

function partsOf(root: Element): Map<string, Part> {
  const parts = new Map<string, Part>();
  const titles = [...root.querySelectorAll(TITLE)];
  for (const element of root.querySelectorAll(PARTS)) {
    const given = element.getAttribute('data-id');
    if (given === null || element.matches(NAMELESS)) continue;
    const kind = element.matches('.pele-cluster') ? 'group' : 'node';
    const label = labelOf(element, titles);
    // A group without an ID goes by its title, which is what its source has.
    const numbered = kind === 'group' && NUMBERED.test(given);
    const id = numbered ? label : given;
    if (id === '') continue;
    const text = numbered ? '' : startOf(label, TEXT_MAX_BYTES);
    const part: Part = { kind, id, text, cut: !numbered && text.length < label.length, elements: [] };
    const known = parts.get(nameOf(part));
    (known ?? part).elements.push(element);
    if (known === undefined) parts.set(nameOf(part), part);
  }
  // Two parts with one ID can't be told apart, by the agent either.
  for (const [name, { elements }] of parts) {
    if (elements.filter((element) => !element.classList.contains(AGAIN)).length > 1) parts.delete(name);
  }
  return parts;
}

/** One drawn revision of a Mermaid diagram. Its parts are read when first needed. */
export class DiagramDrawing implements Drawing, Parts {
  readonly what = 'diagram';
  private read: Map<string, Part> | undefined;

  constructor(readonly root: Element, readonly revision: string) {}

  get key(): string {
    return `diagram ${this.revision}`;
  }

  private get parts(): Map<string, Part> {
    return this.read ??= partsOf(this.root);
  }

  get drawn(): DrawnDiagram {
    return { type: 'part', parts: [...this.parts.values()].map(({ kind, id, text }) => ({ kind, id, text })) };
  }

  holds(target: EventTarget | null): boolean {
    return target instanceof Node && this.root.contains(target);
  }

  /** The part an event in the diagram is on. A link is for opening. */
  partAt(target: EventTarget | null): PickedPart | null {
    if (!(target instanceof Element) || target.closest(`[${OPEN_URL_ATTRIBUTE}]`) !== null) return null;
    const title = target.closest(TITLE)?.getAttribute('data-id');
    const element = title == null ? partOf(target)
      : [...this.root.querySelectorAll('.pele-cluster')].find((group) => group.getAttribute('data-id') === title);
    if (element == null) return null;
    for (const { kind, id, elements } of this.parts.values()) {
      const nth = elements.indexOf(element);
      if (nth >= 0) return { kind, id, nth };
    }
    return null;
  }

  /** Where the picked part is on the page; `null` when the diagram has it no more. */
  boxOf(part: PickedPart): DOMRect | null {
    const elements = this.parts.get(nameOf(part))?.elements;
    return (elements?.[part.nth] ?? elements?.[0])?.getBoundingClientRect() ?? null;
  }

  anchorOf(part: Named): PartAnchor | null {
    const found = this.parts.get(nameOf(part));
    return found === undefined ? null
      : { type: 'part', kind: found.kind, id: found.id, text: found.text, cut: found.cut, lost: false };
  }

  find(anchor: CommentAnchor): Spot | null {
    return anchor.type === 'part' && anchor.note === undefined ? this.spotOf(anchor) : null;
  }

  spotOf(anchor: PartAnchor): Spot | null {
    const part = this.parts.get(nameOf(anchor));
    if (part === undefined) return null;
    const boxes = () => part.elements.map((element) => element.getBoundingClientRect());
    const top = () => boxes().reduce((first, box) => (box.top < first.top ? box : first));
    return {
      name: lowerFirst(linesLabel(anchor)),
      changed: false,
      now: part.text === anchor.text ? null : part.text,
      top,
      bottom: () => top().bottom,
      ranges: () => [],
      boxes,
      reveal: (scroller) => revealBox(this.root, top, scroller),
    };
  }
}
