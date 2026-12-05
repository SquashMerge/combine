import type { AppearanceQuery } from '../../src/shell/lookController';

/** A prefers-color-scheme query whose answer a test flips. */
export class FakeMediaQuery implements AppearanceQuery {
  private readonly listeners = new Set<() => void>();

  constructor(public matches: boolean) {}

  addEventListener(_type: 'change', listener: EventListenerOrEventListenerObject): void {
    this.listeners.add(listener as () => void);
  }

  removeEventListener(_type: 'change', listener: EventListenerOrEventListenerObject): void {
    this.listeners.delete(listener as () => void);
  }

  /** Sets `matches` and fires `change`. */
  flip(matches: boolean): void {
    this.matches = matches;
    for (const listener of [...this.listeners]) listener();
  }

  listenerCount(): number {
    return this.listeners.size;
  }
}
