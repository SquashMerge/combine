import type { TerminalActionPort } from '../../src/ipc/port';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import {
  type ActionSession,
  type ItemAction,
  type SubscriptionTarget,
  TerminalActionError,
} from '../../src/model/terminalActions';

export interface TerminalActionCall {
  method: 'endTerminal' | 'removeTerminal' | 'renameTerminal' | 'endSubscription';
  hostId: HostId;
  space: string;
  /** The terminal named, or for `endSubscription` the session. */
  terminal: SubscriptionTarget;
  /** For `renameTerminal`. */
  name?: string;
  expected: ActionSession;
}

export interface ItemCall {
  hostId: HostId;
  item: DecimalU64;
  action: ItemAction;
  expected: ActionSession;
}

export interface QuestionCall {
  hostId: HostId;
  space: string;
  panel: string;
  question: DecimalU64;
  asking: number;
  terminal: TermId;
  text: string;
  expected: ActionSession;
}

interface Deferred {
  resolve: () => void;
  reject: (error: Error) => void;
}

type Script = { kind: 'ok' } | { kind: 'error'; error: Error } | { kind: 'defer' };

export class MemoryTerminalActionPort implements TerminalActionPort {
  readonly calls: TerminalActionCall[] = [];
  readonly itemCalls: ItemCall[] = [];
  readonly questionCalls: QuestionCall[] = [];
  private script: Script = { kind: 'ok' };
  private readonly pending: Deferred[] = [];
  private ended = true;

  /** Every later call rejects with this message, as the host's refusal when `code` is given. */
  fail(message: string, code: string | null = null): void {
    this.script = { kind: 'error', error: new TerminalActionError(code, message) };
  }

  /** Every later `endSubscription` that succeeds resolves with this value. */
  setEnded(value: boolean): void {
    this.ended = value;
  }

  /** Every later call waits for `resolve` or `reject`. */
  defer(): void {
    this.script = { kind: 'defer' };
  }

  pendingCount(): number {
    return this.pending.length;
  }

  resolve(index = 0): void {
    this.take(index).resolve();
  }

  reject(message: string, index = 0, code: string | null = null): void {
    this.take(index).reject(new TerminalActionError(code, message));
  }

  endTerminal(hostId: HostId, space: string, terminal: TermId, expected: ActionSession): Promise<void> {
    this.calls.push({ method: 'endTerminal', hostId, space, terminal, expected });
    return this.answer();
  }

  removeTerminal(
    hostId: HostId,
    space: string,
    terminal: TermId,
    expected: ActionSession,
  ): Promise<void> {
    this.calls.push({ method: 'removeTerminal', hostId, space, terminal, expected });
    return this.answer();
  }

  renameTerminal(hostId: HostId, space: string, terminal: TermId, name: string, expected: ActionSession): Promise<void> {
    this.calls.push({ method: 'renameTerminal', hostId, space, terminal, name, expected });
    return this.answer();
  }

  endSubscription(
    hostId: HostId,
    space: string,
    target: SubscriptionTarget,
    expected: ActionSession,
  ): Promise<boolean> {
    this.calls.push({ method: 'endSubscription', hostId, space, terminal: target, expected });
    return this.answer().then(() => this.ended);
  }

  actOnItem(hostId: HostId, item: DecimalU64, action: ItemAction, expected: ActionSession): Promise<void> {
    this.itemCalls.push({ hostId, item, action, expected });
    return this.answer();
  }

  answerQuestion(hostId: HostId, space: string, panel: string, question: DecimalU64, asking: number, terminal: TermId, text: string, expected: ActionSession): Promise<void> {
    this.questionCalls.push({ hostId, space, panel, question, asking, terminal, text, expected });
    return this.answer();
  }

  private answer(): Promise<void> {
    switch (this.script.kind) {
      case 'ok':
        return Promise.resolve();
      case 'error':
        return Promise.reject(this.script.error);
      case 'defer':
        return new Promise<void>((resolve, reject) => {
          this.pending.push({ resolve, reject });
        });
    }
  }

  private take(index: number): Deferred {
    const [entry] = this.pending.splice(index, 1);
    if (entry === undefined) throw new Error(`no waiting call at index ${index}`);
    return entry;
  }
}
