import type { JsonObject } from './records';

/** The most lines a drawn log keeps; the oldest go first. */
export const LOG_RETENTION_LINES = 5000;

/** Which result a drawn log shows, and how many appended records it has taken from the stream. */
export interface LogMark {
  resultId: number;
  appended: number;
}

/** What a drawn log shows of the pause: it redraws its control when told. */
export interface LogPauseView {
  update(): void;
}

interface Drawn {
  lines: number;
  view: LogPauseView;
  /** Draws appended records onto this log; null when it cannot take any. */
  appender: ((records: readonly JsonObject[]) => void) | null;
  mark: LogMark | null;
  /** Shows the held result: commits it as the one presented. */
  release: (() => void) | null;
}

/**
 * The pause of one panel's log, kept outside the drawn log because each result draws a new one.
 * Pausing by the button and by scrolling up are this one state. While paused, a result that is
 * drawn is held: the panel does not commit it as the one presented until `resume`. `T` is what a
 * drawn result is shown as.
 */
export class LogPause<T> {
  private shown: Drawn | null = null;
  private held: Drawn | null = null;
  private pending: Drawn | null = null;
  private bound = new WeakMap<object, Drawn>();
  private paused = false;
  private fromHeld = 0;
  private heldFor: number | null = null;
  private heldRecords: JsonObject[] = [];
  private heldCount = 0;
  private dropped = 0;

  /** `onResync` asks for the result to be pulled again when appends cannot be drawn onto what is shown. */
  constructor(private readonly onResync?: () => void) {}

  get isPaused(): boolean {
    return this.paused;
  }

  /** Lines held beyond those on screen: a held result's, plus appends held since; 0 when nothing is held. */
  get newLines(): number {
    return (this.held === null ? 0 : this.fromHeld) + this.heldCount;
  }

  /** Lines the stream could not show. */
  get linesDropped(): number {
    return this.dropped;
  }

  get hasHeld(): boolean {
    return this.held !== null;
  }

  /** A log drew `lines` lines; `bind` ties it to what it is shown as. `append` draws more records onto it. */
  drawn(lines: number, view: LogPauseView, append?: (records: readonly JsonObject[]) => void): void {
    this.pending = { lines, view, appender: append ?? null, mark: null, release: null };
  }

  /** Records which stream result `payload`'s log was drawn from, and how far. Call it before `hold` or `arrive`. */
  stamp(payload: T, mark: LogMark | null): void {
    const drawn = typeof payload === 'object' && payload !== null ? this.bound.get(payload) : undefined;
    if (drawn !== undefined) drawn.mark = mark === null ? null : { ...mark };
  }

  /**
   * Records appended to result `resultId`. Unpaused they are drawn onto the shown log when it shows
   * that result, else dropped and a re-pull is asked for. Paused they are held for `resume`.
   */
  append(resultId: number, records: readonly JsonObject[]): void {
    const n = records.length;
    if (n === 0) return;
    if (!this.paused) {
      const shown = this.shown;
      if (shown?.mark?.resultId === resultId && shown.appender !== null) {
        shown.appender(records);
        shown.lines = Math.min(LOG_RETENTION_LINES, shown.lines + n);
        shown.mark.appended += n;
      } else {
        this.onResync?.();
      }
      return;
    }
    if (this.heldFor === null || this.heldFor === resultId) {
      this.heldRecords.push(...records);
      this.heldCount += n;
    } else {
      this.heldRecords = [...records];
      this.heldCount = n;
    }
    this.heldFor = resultId;
    if (this.heldRecords.length > LOG_RETENTION_LINES) {
      this.heldRecords = this.heldRecords.slice(-LOG_RETENTION_LINES);
    }
    this.shown?.view.update();
  }

  /** The count of lines the stream could not show. */
  setLinesDropped(n: number): void {
    this.dropped = n;
    this.shown?.view.update();
  }

  private resetHeldAppendsKeepingFrom(mark: LogMark | null): void {
    this.heldRecords = [];
    this.heldCount = 0;
    this.heldFor = mark?.resultId ?? null;
  }

  private resetHeldAppends(): void {
    this.fromHeld = 0;
    this.heldFor = null;
    this.heldRecords = [];
    this.heldCount = 0;
  }

  /** Ties the log just drawn to `payload`, so `hold` and `arrive` of it find that log. Call it right after `drawn`. */
  bind(payload: T & object): void {
    if (this.pending !== null) this.bound.set(payload, this.pending);
    this.pending = null;
  }

  /** Freezes the view on screen. */
  pause(): void {
    if (this.paused || this.shown === null) return;
    this.paused = true;
    this.shown.view.update();
  }

  /** Unfreezes: presents the held result, if any, through its `release`, and follows the tail. */
  resume(): void {
    if (!this.paused) return;
    this.paused = false;
    const held = this.held;
    const records = this.heldRecords;
    const count = this.heldCount;
    const heldFor = this.heldFor;
    this.held = null;
    this.resetHeldAppends();
    if (held?.release != null) held.release();
    const shown = this.shown;
    if (count > 0) {
      if (shown?.mark?.resultId === heldFor && shown.appender !== null) {
        shown.appender(records);
        shown.lines = Math.min(LOG_RETENTION_LINES, shown.lines + records.length);
        shown.mark.appended += count;
      } else {
        this.onResync?.();
      }
    }
    (held ?? shown)?.view.update();
  }

  /**
   * Offers a drawn result while paused. Returns true when it is held, to be presented by `release`
   * on resume (a newer held result replaces it); false when it should be presented now.
   */
  hold(payload: T, release: () => void): boolean {
    const drawn = typeof payload === 'object' && payload !== null ? this.bound.get(payload) : undefined;
    if (drawn === undefined || !this.paused || this.shown === null) return false;
    const shownMark = this.shown.mark;
    const heldMark = drawn.mark;
    this.fromHeld =
      shownMark !== null && heldMark !== null && shownMark.resultId === heldMark.resultId
        ? Math.max(0, heldMark.appended - shownMark.appended)
        : Math.max(0, drawn.lines - this.shown.lines);
    this.resetHeldAppendsKeepingFrom(heldMark);
    drawn.release = release;
    this.held = drawn;
    this.shown.view.update();
    return true;
  }

  /** A result is now presented: it is the one on screen. */
  arrive(payload: T): void {
    const drawn = typeof payload === 'object' && payload !== null ? this.bound.get(payload) : undefined;
    if (drawn === undefined) {
      this.clear();
      return;
    }
    this.shown = drawn;
    this.held = null;
    this.paused = false;
    this.resetHeldAppends();
  }

  /** What was shown is gone. */
  clear(): void {
    this.shown = null;
    this.held = null;
    this.paused = false;
    this.resetHeldAppends();
  }
}
