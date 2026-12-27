/** The texts of an issue or a pull request, as comments are placed in them (#515). */
import { type DrawnTexts, itemText, placeInTexts, type TextCoverage } from '../model/itemTexts';
import { type CommentAnchor, type DiffSubject, type PassageAnchor, textName } from '../model/panelThreads';
import type { ViewText, ViewTexts } from '../renderers/view/viewTexts';
import { type Drawing, MarkdownDrawing, type Spot } from './drawing';
import { revealRange } from './revealRange';

/** By its element, which a text has for as long as its words are the same. */
const documents = new WeakMap<Element, MarkdownDrawing>();
function documentOf({ root, lines }: ViewText): MarkdownDrawing {
  let drawing = documents.get(root);
  if (drawing === undefined) documents.set(root, drawing = new MarkdownDrawing(root, lines, null, ''));
  return drawing;
}

/** The lists around an element that scroll on their own, from the inside. */
function listsAround(element: Element): Element[] {
  const lists: Element[] = [];
  for (let at = element.closest('[data-view-rows]'); at !== null; at = at.parentElement?.closest('[data-view-rows]') ?? null) lists.push(at);
  return lists;
}

/** What the lists around `root` leave of the page; `null` where it isn't in the page. */
export function viewOf(root: Element): { top: number; bottom: number } | null {
  if (!root.isConnected) return null;
  let [top, bottom] = [-Infinity, Infinity];
  for (const list of listsAround(root)) {
    const from = list.getBoundingClientRect().top;
    [top, bottom] = [Math.max(top, from), Math.min(bottom, from + list.clientHeight)];
  }
  return { top, bottom };
}

let drawings = 0;

/** One result's texts. Those whose rows aren't drawn are in it too. */
export class TextsDrawing implements Drawing {
  readonly what = 'record';
  readonly key = String(drawings += 1);
  private placed: DrawnTexts | undefined;

  constructor(
    /** The page the View is drawn in. */
    readonly root: Element,
    private readonly holder: ViewTexts,
    private readonly texts: readonly ViewText[],
    private readonly subject: DiffSubject,
    private readonly complete: TextCoverage,
  ) {}

  get drawn(): DrawnTexts {
    return this.placed ??= {
      type: 'texts', subject: this.subject, complete: this.complete,
      texts: this.texts.map((text) => ({ part: text.about.part, id: text.about.id, note: text.known ? documentOf(text).drawn : null })),
    };
  }

  /** The text a selection starts in. The page never has the element of one that takes no comment. */
  textAt(node: Node): { document: MarkdownDrawing; anchor: (start: number, end: number) => PassageAnchor | null } | null {
    const text = this.texts.find(({ root }) => root.contains(node));
    if (text === undefined) return null;
    const document = documentOf(text);
    return {
      document,
      anchor: (start, end) => {
        const anchor = document.anchor(start, end);
        return anchor === null ? null : { ...anchor, of: itemText(this.subject, text.about) };
      },
    };
  }

  find(anchor: CommentAnchor): Spot | null {
    if (anchor.type !== 'passage' || anchor.of === undefined) return null;
    const place = placeInTexts(anchor, this.drawn);
    if (!('first' in place)) return null;
    const text = this.texts[place.text]!;
    const { root } = text;
    const document = documentOf(text);
    const spot = document.spotAt(anchor, place, place.at === 'changed');
    return {
      ...spot,
      name: textName(anchor.of),
      top: () => {
        const view = viewOf(root);
        const box = view === null ? null : spot.top();
        // In a folded section it has no box, and past the edge of its list it isn't seen.
        return view === null || box === null || box.height === 0 || box.bottom <= view.top || box.top >= view.bottom ? null : box;
      },
      bottom: () => {
        const view = viewOf(root);
        const bottom = view === null ? null : spot.bottom();
        return view === null || bottom === null ? null : Math.min(bottom, view.bottom);
      },
      ranges: () => (root.isConnected ? spot.ranges() : []),
      reveal: (scroller) => {
        if (!root.isConnected) this.holder.bring(text);
        const range = document.character(place.start);
        if (range === null || !root.isConnected) return;
        for (const list of listsAround(root)) revealRange(range, list);
        revealRange(range, scroller);
      },
    };
  }
}
