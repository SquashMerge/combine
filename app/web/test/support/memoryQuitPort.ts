import type { Leaving, QuitPort, Unsubscribe } from '../../src/ipc/port';

export class MemoryQuitPort implements QuitPort {
  readonly counts: number[] = [];
  readonly answers: ('shown' | 'leave')[] = [];
  /** While set, a count waits on its way until `release`. */
  held = false;
  failing = false;
  private readonly waiting: (() => void)[] = [];
  private readonly listeners = new Set<(leave: Leaving) => void>();

  async setUnsentComments(count: number): Promise<void> {
    this.counts.push(count);
    if (this.held) await new Promise<void>((resolve) => this.waiting.push(resolve));
    if (this.failing) throw new Error('refused');
  }

  release(): void {
    this.held = false;
    for (const resolve of this.waiting.splice(0)) resolve();
  }

  answerQuit(answer: 'shown' | 'leave'): Promise<void> {
    this.answers.push(answer);
    return this.failing ? Promise.reject(new Error('refused')) : Promise.resolve();
  }

  onQuitRequested(listener: (leave: Leaving) => void): Promise<Unsubscribe> {
    this.listeners.add(listener);
    return Promise.resolve(() => void this.listeners.delete(listener));
  }

  quits = 0;

  quit(): Promise<void> {
    this.quits += 1;
    return this.failing ? Promise.reject(new Error('refused')) : Promise.resolve();
  }

  request(leave: Leaving): void {
    for (const listener of this.listeners) listener(leave);
  }
}
