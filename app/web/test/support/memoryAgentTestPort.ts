import type { AgentTestPort } from '../../src/ipc/port';
import type { AgentTest, AgentTests, TestLook, TestPicture, TestPlace } from '../../src/model/agentTests';
import type { TermId } from '../../src/model/ids';
import { HOST_A } from './snapshots';

export const agentTest = (patch: Partial<AgentTest> = {}): AgentTest => ({
  id: 1, hostId: HOST_A, space: '/src/widgets', connection: '3', agent: '9', terminal: 'term-1' as TermId, agentName: 'builder',
  page: { kind: 'panel', panel: 'board' }, title: 'Board', width: 400, height: 300, live: false, state: 'working', step: null,
  clicked: null, since: 0, ...patch,
});

/** Says what tests there are, and hands out a picture when the test that runs it does. */
export class MemoryAgentTestPort implements AgentTestPort {
  /** What was asked for, and how to answer it. */
  readonly asked: { test: number; seen: number; give: (picture: TestPicture | null) => void; answer: (look: TestLook) => void; fail: () => void }[] = [];
  /** What was to be shown live, the newest last. */
  readonly watched: { test: number | null; place: TestPlace | null }[] = [];
  /** While this is a list, the app answers what is to be shown only when a test says what, in this order. */
  held: ((isThere: boolean) => void)[] | null = null;
  private now: AgentTests;
  private readonly listeners = new Set<(tests: AgentTests) => void>();

  constructor(tests: readonly AgentTest[] = []) {
    this.now = { number: 0, tests };
  }
  async tests(): Promise<AgentTests> { return this.now; }
  async onTests(listener: (tests: AgentTests) => void): Promise<() => void> {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  look(test: number, seen: number): Promise<TestLook> {
    return new Promise((answer, fail) => this.asked.push({
      test, seen, answer, fail: () => fail('no answer'),
      give: (picture) => answer({ kind: picture === null ? 'same' : 'picture', again: 50, picture }),
    }));
  }
  watch(test: number | null, place: TestPlace | null): Promise<boolean> {
    this.watched.push({ test, place });
    return new Promise((answer) => {
      if (this.held !== null) this.held.push(answer);
      else answer(this.now.tests.some(({ id, live }) => id === test && live));
    });
  }
  push(...tests: AgentTest[]): void {
    this.now = { number: this.now.number + 1, tests };
    for (const listener of this.listeners) listener(this.now);
  }
}
