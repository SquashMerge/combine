/** What a drawn log shows of the pause: it redraws its control when told. */
export interface LogPauseView {
  update(): void;
}

interface Drawn<T> {
  lines: number;
  view: LogPauseView;
  payload: T | null;
}

/**
 * The pause of one panel's log, kept outside the drawn log because each result draws a new one.
 * Pausing by the button and by scrolling up are this one state. While paused, a newly drawn result
 * is held instead of shown, and resuming shows the latest held one. `T` is what a drawn result is
 * shown as.
 */
export class LogPause<T> {
  private shown: Drawn<T> | null = null;
  private held: Drawn<T> | null = null;
  private pending: Drawn<T> | null = null;
  private bound = new WeakMap<object, Drawn<T>>();
  private showHeld: ((payload: T) => void) | null = null;
  private paused = false;

  /** Told what to show when a held result is resumed. */
  onResume(show: (payload: T) => void): void {
    this.showHeld = show;
  }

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
    this.pending = { lines, view, payload: null };
  }

  /** Ties the log just drawn to `payload`, so `arrive` of it shows or holds that log. Call it right after `drawn`. */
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

  /** Unfreezes: shows the held result, if any, and follows the tail. */
  resume(): void {
    if (!this.paused) return;
    this.paused = false;
    const held = this.held;
    this.held = null;
    if (held === null || held.payload === null || this.showHeld === null) {
      this.shown?.view.update();
      return;
    }
    this.shown = held;
    this.showHeld(held.payload);
    held.view.update();
  }

  /** A result is ready to show. Returns it to show now, or null when it is held. */
  arrive(payload: T): T | null {
    const drawn = typeof payload === 'object' && payload !== null ? this.bound.get(payload) : undefined;
    if (drawn === undefined) {
      this.clear();
      return payload;
    }
    drawn.payload = payload;
    if (this.paused && this.shown !== null) {
      this.held = drawn;
      this.shown.view.update();
      return null;
    }
    this.shown = drawn;
    this.held = null;
    this.paused = false;
    return payload;
  }

  /** What was shown is gone. */
  clear(): void {
    this.shown = null;
    this.held = null;
    this.paused = false;
  }
}
