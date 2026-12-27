import type { PromptPort } from '../../src/ipc/port';
import type { HostId, TermId } from '../../src/model/ids';
import { type ActionSession, type PromptOutcome, TerminalActionError } from '../../src/model/terminalActions';

export interface PromptCall {
  hostId: HostId;
  terminal: TermId;
  text: string;
  expected: ActionSession;
}

interface Deferred {
  resolve: (outcome: PromptOutcome) => void;
  reject: (error: Error) => void;
}

type Script = { kind: 'ok'; outcome: PromptOutcome } | { kind: 'error'; error: Error } | { kind: 'defer' };

export class MemoryPromptPort implements PromptPort {
  readonly calls: PromptCall[] = [];
  private script: Script = { kind: 'ok', outcome: 'sent' };
  private readonly pending: Deferred[] = [];

  /** Every later call answers with this outcome. */
  setOutcome(outcome: PromptOutcome): void {
    this.script = { kind: 'ok', outcome };
  }

  /** Every later call rejects with this message, as the host's refusal when `code` is given. */
  fail(message: string, code: string | null = null): void {
    this.script = { kind: 'error', error: new TerminalActionError(code, message) };
  }

  /** Every later call waits for `resolve` or `reject`. */
  defer(): void {
    this.script = { kind: 'defer' };
  }

  pendingCount(): number {
    return this.pending.length;
  }

  resolve(outcome: PromptOutcome, index = 0): void {
    this.take(index).resolve(outcome);
  }

  reject(message: string, index = 0, code: string | null = null): void {
    this.take(index).reject(new TerminalActionError(code, message));
  }

  sendPrompt(
    hostId: HostId,
    terminal: TermId,
    text: string,
    expected: ActionSession,
  ): Promise<PromptOutcome> {
    this.calls.push({ hostId, terminal, text, expected });
    switch (this.script.kind) {
      case 'ok':
        return Promise.resolve(this.script.outcome);
      case 'error':
        return Promise.reject(this.script.error);
      case 'defer':
        return new Promise<PromptOutcome>((resolve, reject) => {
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
