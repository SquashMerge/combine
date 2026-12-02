/** What a drawn log shows of the pause: it redraws its control when told. */
export interface LogPauseView {
  update(): void;
}

interface Drawn {
  lines: number;
  view: LogPauseView;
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

  get isPaused(): boolean {
    return this.paused;
  }

  /** Lines in the held result beyond those on screen; 0 when nothing is held. */
  get newLines(): number {
    return this.held === null || this.shown === null ? 0 : Math.max(0, this.held.lines - this.shown.lines);
  }

  get hasHeld(): boolean {
    return this.held !== null;
  }

  /** A log drew `lines` lines; `bind` ties it to what it is shown as. */
  drawn(lines: number, view: LogPauseView): void {
    this.pending = { lines, view, release: null };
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
    this.held = null;
    if (held?.release == null) {
      this.shown?.view.update();
      return;
    }
    held.release();
    held.view.update();
  }

  /**
   * Offers a drawn result while paused. Returns true when it is held, to be presented by `release`
   * on resume (a newer held result replaces it); false when it should be presented now.
   */
  hold(payload: T, release: () => void): boolean {
    const drawn = typeof payload === 'object' && payload !== null ? this.bound.get(payload) : undefined;
    if (drawn === undefined || !this.paused || this.shown === null) return false;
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
  }

  /** What was shown is gone. */
  clear(): void {
    this.shown = null;
    this.held = null;
    this.paused = false;
  }
}
