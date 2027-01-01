import type { SetupPort } from '../../src/ipc/port';
import type { SetupLook, SetupNow, SetupPlan, SetupState, SetupTask } from '../../src/model/setup';

export const PLAN: SetupPlan = {
  id: 'plan-1', plan: 'set_up', steps: ['programs', 'herdr_core', 'service_file', 'start', 'host'],
  found: [], herdrCore: 'bundled', log: [], version: '0.4.0', installed: null, entries: [],
};

/** Stands in for the app's setup: it says what a test tells it to, and keeps what the page asked for. */
export class MemorySetupPort implements SetupPort {
  /** `look` for a setup or an update, `look removal`, and `run` with the plan's ID. */
  asked: string[] = [];
  /** What the states are about from now on. A look for a removal, and one for the rest, change it as the app does. */
  task: SetupTask = 'set_up';
  refusal: string | null = null;
  /** What a look finds, right away; null leaves it looking. */
  finds: SetupNow | null = null;
  private current: SetupState;
  private listeners = new Set<(state: SetupState) => void>();
  private requests = new Set<() => void>();

  constructor(now: SetupNow = { kind: 'idle' }) {
    this.current = { revision: 1, task: 'set_up', now };
  }

  async state() {
    return this.current;
  }

  async look(look: SetupLook) {
    this.asked.push(look === 'removal' ? 'look removal' : 'look');
    this.refuse();
    if (look === 'removal') this.task = 'remove';
    else if (this.task === 'remove') this.task = 'set_up';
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
    const state = { revision, task: this.task, now };
    if (revision > this.current.revision) this.current = state;
    for (const listener of this.listeners) listener(state);
  }

  private refuse() {
    if (this.refusal !== null) throw this.refusal;
  }
}
