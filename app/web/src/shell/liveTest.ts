/**
 * Where the app shows an agent's test copy itself (#563): under this document, seen through one hole. The
 * app moves it on its own time, so the hole goes by what the app said it did and never by what was asked:
 *
 * - It is open only where the page is, wherever of the places asked for that is by now.
 * - Where the page may still be, the hole of a user's page stays shut: it would show the test there.
 *
 * It outlives the window that shows the test, which is closed before the app hid the page.
 */
import type { AgentTestPort } from '../ipc/port';
import type { TestPlace } from '../model/agentTests';
import { cutThrough, type Rect } from '../panels/webCover';

/** After this the window has pictures, until the app answers. */
export const ANSWER_WITHIN_MS = 2_000;

interface Wish {
  test: number;
  place: TestPlace;
  /** The height of the document: the app measures from its lower edge. */
  height: number;
}

const rectOf = ({ x, y, width, height }: TestPlace): Rect => ({ left: x, top: y, right: x + width, bottom: y + height });
const isSame = (a: Wish | null, b: Wish | null): boolean => JSON.stringify(a) === JSON.stringify(b);

/** What is in all of them, if anything. */
function inAll(rects: readonly Rect[]): Rect | null {
  const all = rects.reduce((a, b) => ({
    left: Math.max(a.left, b.left), top: Math.max(a.top, b.top), right: Math.min(a.right, b.right), bottom: Math.min(a.bottom, b.bottom),
  }));
  return all.right > all.left && all.bottom > all.top ? all : null;
}

export class LiveTest {
  private wish: Wish | null = null;
  /** What was asked of the app last and isn't answered yet. */
  private asked: { wish: Wish | null; isLate: boolean } | null = null;
  /** What the app said last that it did. */
  private there: Wish | null = null;
  /** Where the page may be: where it was last, and everywhere it was asked to since. */
  private places: readonly Rect[] = [];
  /** Whether the app doesn't answer. */
  private isLate = false;
  /** What the list of tests says of the wished one. */
  private listed = false;
  /** Whether the page went, or came, while something was asked. */
  private isStale = false;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private wasLive = false;
  private readonly listeners = new Set<() => void>();

  constructor(private readonly port: AgentTestPort) {}

  /** A document before this one may have left a page. */
  readonly start = (): void => this.ask();

  /** Whether the window shows the page itself. */
  readonly isLive = (): boolean => {
    const test = this.wish?.test;
    // Not while another is asked for, which the app may show by now.
    return this.there !== null && this.there.test === test && !this.isLate && (this.asked === null || this.asked.wish?.test === test);
  };

  readonly onChange = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  /** Has the page of a test at a place from now on, or none. `listed` is its `live` in the list of tests. */
  want(next: { test: number; place: TestPlace; listed: boolean } | null): void {
    const wish = next === null ? null : { test: next.test, place: next.place, height: window.innerHeight };
    const isOther = wish?.test !== this.wish?.test;
    const turned = next !== null && !isOther && next.listed !== this.listed;
    this.listed = next?.listed ?? false;
    const isNew = !isSame(wish, this.wish);
    this.wish = wish;
    if (turned && this.asked !== null) this.isStale ||= this.asked.wish !== null;
    // It went by itself, or it is there only now: the app says anew which.
    const isLost = turned && !this.listed && this.there !== null;
    if (isLost) this.there = null;
    if (this.asked === null ? isNew || isLost || (turned && this.listed && this.there === null) : this.asked.isLate && isNew) this.ask();
    this.settle();
  }

  private ask(): void {
    const asked = { wish: this.wish, isLate: false };
    this.asked = asked;
    this.isStale = false;
    if (asked.wish !== null) this.places = [...this.places, rectOf(asked.wish.place)];
    const late = (): void => {
      if (this.asked !== asked) return;
      asked.isLate = true;
      this.isLate = true;
      if (!isSame(asked.wish, this.wish)) this.ask();
      this.settle();
    };
    clearTimeout(this.timer);
    this.timer = setTimeout(late, ANSWER_WITHIN_MS);
    this.port.watch(asked.wish?.test ?? null, asked.wish?.place ?? null).then(
      (isThere) => this.answered(asked, isThere),
      (cause: unknown) => {
        console.debug("an agent's test can't be shown live", cause);
        late();
      },
    );
  }

  private answered(asked: { wish: Wish | null }, isThere: boolean): void {
    // The app keeps the order: one that was asked later holds.
    if (this.asked !== asked) return;
    clearTimeout(this.timer);
    this.asked = null;
    this.isLate = false;
    this.there = isThere ? asked.wish : null;
    // One that isn't there now may yet come there by itself, once it has its view.
    this.places = asked.wish === null ? [] : [rectOf(asked.wish.place)];
    // What was said of the page meanwhile may be newer than this.
    const isOld = this.isStale && isThere !== this.listed;
    if (isOld) this.there = null;
    if (isOld || !isSame(asked.wish, this.wish)) this.ask();
    this.settle();
  }

  private settle(): void {
    const { there, wish, asked } = this;
    const isOpen = there !== null && wish !== null && this.isLive();
    const wanted = isOpen ? [there, wish, asked?.wish ?? there] : [];
    cutThrough(wanted.length === 0 ? null : inAll(wanted.map(({ place }) => rectOf(place))), this.places);
    const isLive = this.isLive();
    if (isLive === this.wasLive) return;
    this.wasLive = isLive;
    for (const listener of this.listeners) listener();
  }
}
