/**
 * Where the user reads when only cards are in sight, a reviewer's thread or a comment of their own:
 * one opened can be taller than the panel, and several can be under one line or a file's header.
 */
import type { CardPlace, LinePlace } from '../../model/panelView';
import type { BoundDiff } from './binder';
import type { FileCards } from './diffComments';
import { parsedFile } from './diffList';
import type { SeenLine } from './diffList';
import { placeThreads } from './reviewThreads';
import type { CardFocus } from './viewSites';

const CARDS = '.combine-view__diff-thread, .combine-view__diff-comment';
/** What a card's height is made of: one of them is held, so the text stays where a width or an edit moves the rest. */
const PARTS = 'p, li, pre, tr, h1, h2, h3, h4, h5, h6, button';

const replyOf = (part: Element) => part.closest<HTMLElement>('[data-reply]')?.dataset.reply;
/** Those of one reply, or the card's own, which are in none. */
const partsOf = (card: Element, reply: string | undefined) =>
  [...card.querySelectorAll(PARTS)].filter((part) => replyOf(part) === reply);

const topOf = (element: Element, hostTop: number) => element.getBoundingClientRect().top - hostTop;
const edgeOf = (file: Element) => file.querySelector('h3')?.getBoundingClientRect().height ?? 0;

/** Names a card among all of a file's. */
function idOf(card: HTMLElement): string {
  const { thread, comment } = card.dataset;
  return thread === undefined ? `comment:${comment}` : `thread:${thread}`;
}

/** The line the card is under; line 0, which no file has, for one under its file's header. */
function lineOf(file: HTMLElement, card: HTMLElement): Pick<LinePlace, 'id' | 'side' | 'n' | 'section'> {
  const line = card.closest('[data-cards]')?.previousElementSibling;
  const { oldLine, newLine, section } = line instanceof HTMLElement ? line.dataset : {};
  return {
    id: file.dataset.id ?? '', side: newLine === undefined && oldLine !== undefined ? 'old' : 'new',
    n: Number(newLine ?? oldLine ?? 0), section: Number(section ?? 0),
  };
}

/** The first card in sight under its file's header, for a row with no line in sight. */
export function cardOnScreen(row: Element, hostTop: number, hostBottom: number): SeenLine | null {
  for (const file of row.querySelectorAll<HTMLElement>('.combine-view__diff')) {
    const { key } = file.dataset;
    const cards = [...file.querySelectorAll<HTMLElement>(CARDS)];
    const edge = edgeOf(file);
    const below = (each: Element) => each.getBoundingClientRect().bottom - hostTop > edge + 0.5;
    const at = cards.findIndex(below);
    const card = cards[at];
    if (key === undefined || card === undefined || card.getBoundingClientRect().top >= hostBottom) continue;
    const part = [...card.querySelectorAll(PARTS)].find(below);
    const reply = part === undefined ? undefined : replyOf(part);
    const next = cards[at + 1];
    const line = lineOf(file, card);
    const above = card.closest('[data-cards]')?.previousElementSibling;
    return {
      ...line, key, offset: above == null ? 0 : topOf(above, hostTop),
      card: {
        id: idOf(card), offset: topOf(card, hostTop),
        ...(part === undefined ? {} : {
          part: partsOf(card, reply).indexOf(part), at: topOf(part, hostTop), ...(reply === undefined ? {} : { reply }),
        }),
        ...(next === undefined ? {} : { next: idOf(next) }),
      },
    };
  }
  return null;
}

/** The line the card is under now, 0 as above. Undefined for one that isn't drawn. */
function cardLine(node: BoundDiff, id: string, cards: FileCards | undefined, reviewsHidden: boolean) {
  const top = { side: 'new' as const, n: 0, section: 0 };
  const under = ({ side, section, end }: { side: LinePlace['side']; section: number; end: number }) => ({ side, n: end, section });
  if (id.startsWith('comment:')) {
    const own = ({ card }: { card: { id: string } }) => `comment:${card.id}` === id;
    const placed = cards?.placed.find(own);
    return placed !== undefined ? under(placed) : cards?.lost.some(own) ? top : undefined;
  }
  if (reviewsHidden) return undefined;
  const threads = placeThreads(node);
  const placed = threads.placed.find(({ thread }) => `thread:${thread.id}` === id);
  return placed !== undefined ? under(placed) : threads.listed.some(({ thread }) => `thread:${thread.id}` === id) ? top : undefined;
}

/**
 * Where the place is in the file as it is now. A card is looked for in any diff of the file, since
 * it has a name; for one that is gone the next one stands in, else the line it was under, where the
 * card was or just under the header, `edge` high. A line is looked for only in the diff it was read in.
 */
export function placeNow(
  node: BoundDiff, place: LinePlace, cards: FileCards | undefined, reviewsHidden: boolean, edge: number,
): LinePlace | null {
  const { id } = parsedFile(node);
  const { card, ...line } = place;
  if (card === undefined) return id === line.id ? place : null;
  const own = cardLine(node, card.id, cards, reviewsHidden);
  if (own !== undefined) return { ...place, id, ...own };
  const offset = Math.max(edge, card.offset);
  const next = card.next === undefined ? undefined : cardLine(node, card.next, cards, reviewsHidden);
  if (next !== undefined) return { ...line, id, ...next, card: { id: card.next!, offset } };
  return id === line.id && line.n > 0 ? { ...line, offset } : null;
}

/** The place with everything in it moved, as by a scroll. */
export function moved(line: LinePlace, by: number): LinePlace {
  const { card } = line;
  return {
    ...line, offset: line.offset + by,
    ...(card === undefined ? {} : { card: movedCard(card, by) }),
  };
}

const movedCard = (card: CardPlace, by: number): CardPlace =>
  ({ ...card, offset: card.offset + by, ...(card.at === undefined ? {} : { at: card.at + by }) });

const fileIn = (row: Element, key: string) =>
  [...row.querySelectorAll<HTMLElement>('.combine-view__diff')].find((each) => each.dataset.key === key);

const cardIn = (file: Element | undefined, id: string) =>
  [...file?.querySelectorAll<HTMLElement>(CARDS) ?? []].find((each) => idOf(each) === id);

/** How far the card is from its place. Null where it isn't mounted. */
export function cardMoved(row: Element, key: string, card: CardPlace, hostTop: number): number | null {
  const file = fileIn(row, key);
  const element = cardIn(file, card.id);
  if (file === undefined || element === undefined) return null;
  const part = card.part === undefined || card.at === undefined ? undefined : partsOf(element, card.reply)[card.part];
  const by = part === undefined ? topOf(element, hostTop) - card.offset : topOf(part, hostTop) - card.at!;
  // One that is shorter by now, as a thread resolved since, isn't left out of sight.
  const edge = edgeOf(file);
  const box = element.getBoundingClientRect();
  return box.bottom - hostTop - by > edge ? by : box.top - hostTop - edge;
}

/** The control of a card that has the focus, to be found again in the next draw. */
export function cardFocus(focused: Element, file: HTMLElement): { card: CardFocus; line: LinePlace } | null {
  const card = focused.closest<HTMLElement>(CARDS);
  const kind = focused.matches('button') ? 'button' : 'a';
  const nth = card === null ? -1 : [...card.querySelectorAll<Element>(kind)].indexOf(focused);
  return card === null || nth < 0 ? null : { card: { id: idOf(card), kind, nth }, line: { ...lineOf(file, card), offset: 0 } };
}

export const focusedAgain = (row: Element | null, key: string, { id, kind, nth }: CardFocus): HTMLElement | null =>
  (row === null ? undefined : cardIn(fileIn(row, key), id)?.querySelectorAll<HTMLElement>(kind)[nth]) ?? null;
