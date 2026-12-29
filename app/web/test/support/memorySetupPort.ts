import type { SetupPort } from '../../src/ipc/port';
import type { SetupNow, SetupPlan, SetupState } from '../../src/model/setup';

export const PLAN: SetupPlan = {
  id: 'plan-1', plan: 'set_up', steps: ['programs', 'herdr_core', 'service_file', 'start', 'host'],
  found: [], herdrCore: 'bundled', log: [],
};

/** Stands in for the app's setup: it says what a test tells it to, and keeps what the page asked for. */
export class MemorySetupPort implements SetupPort {
  asked: string[] = [];
  refusal: string | null = null;
  /** What a look finds, right away; null leaves it looking. */
  finds: SetupNow | null = null;
  private current: SetupState;
  private listeners = new Set<(state: SetupState) => void>();
  private requests = new Set<() => void>();

  constructor(now: SetupNow = { kind: 'idle' }) {
    this.current = { revision: 1, now };
  }

  async state() {
    return this.current;
  }

  async look() {
    this.asked.push('look');
    this.refuse();
    this.say({ kind: 'looking' });
    if (this.finds !== null) this.say(this.finds);
  }

  async run(id: string) {
    this.asked.push(`run ${id}`);
    this.refuse();
  }

  async onState(listener: (state: SetupState) => void) {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  async onRequested(listener: () => void) {
    this.requests.add(listener);
    return () => { this.requests.delete(listener); };
  }

  /** The app menu's Set up this Mac. */
  request() {
    for (const listener of this.requests) listener();
  }

  say(now: SetupNow, revision = this.current.revision + 1) {
    const state = { revision, now };
    if (revision > this.current.revision) this.current = state;
    for (const listener of this.listeners) listener(state);
  }

  private refuse() {
    if (this.refusal !== null) throw this.refusal;
  }
}
