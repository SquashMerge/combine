/**
 * What the user writes in the answer box of the Tracker's popup (#546). The window keeps it for each item
 * and question, also while the popup is closed or shows another one, until it is sent or its item goes.
 */
import { useLayoutEffect, useState, useSyncExternalStore } from 'react';
import type { TerminalActionPort } from '../ipc/port';
import { REQUEST_MAX_BYTES } from '../model/panelThreads';
import { TerminalActionError } from '../model/terminalActions';
import { type TrackerEntry, type TrackerView, asSeen, askedNow, isGone, isQuestion, sameWords, sentPress } from '../model/tracker';

export interface AnswerDraft {
  text: string;
  /** It is on its way to the host. */
  out: boolean;
  /** Why it wasn't sent. */
  error: string | null;
  /** What the text was written for, by `askedNow`. */
  asked: string | null;
  /** The words of a send that got no reply: the host may have them. */
  lost: string | null;
  /** The question the host took an answer to, by `askedNow`. */
  answered: string | null;
}

export interface TrackerAnswers {
  /** The popup listens, so that a key typed in it doesn't draw the whole window. */
  subscribe: (listener: () => void) => () => void;
  draftOf: (row: TrackerEntry) => AnswerDraft;
  write: (row: TrackerEntry, text: string) => void;
  send: (row: TrackerEntry) => void;
}

type Port = Pick<TerminalActionPort, 'actOnItem' | 'answerQuestion'>;

interface Seen {
  /** Every item there is. */
  view: TrackerView;
  /** The key of the entry in the popup, which keeps its text when it goes. */
  shown: string | null;
  port: Port | undefined;
}

const EMPTY: AnswerDraft = { text: '', out: false, error: null, asked: null, lost: null, answered: null };

export const answerTooLong = (text: string): boolean => new TextEncoder().encode(text).length > REQUEST_MAX_BYTES;

class AnswerStore implements TrackerAnswers {
  /** Why an answer wasn't sent, by its row's key. The same map until one changes. */
  errors: ReadonlyMap<string, string> = new Map();
  private drafts: ReadonlyMap<string, AnswerDraft & { row: TrackerEntry }> = new Map();
  private readonly listeners = new Set<() => void>();
  private seen: Seen | null = null;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  readonly draftOf = ({ key }: TrackerEntry): AnswerDraft => this.drafts.get(key) ?? EMPTY;

  readonly write = (row: TrackerEntry, text: string): void => {
    const { text: before, asked } = this.draftOf(row);
    this.change(row, { text, error: null, asked: before === '' ? askedNow(row) : asked });
  };

  readonly send = (row: TrackerEntry): void => {
    const { text, out } = this.draftOf(row);
    const { session } = row;
    const port = this.seen?.port;
    if (port === undefined || out || session === null || row.answer?.off !== null || text.trim() === '' || answerTooLong(text)) return;
    let call: Promise<void>;
    if (isQuestion(row)) {
      const { space, panel, request, asking, agent } = row.question;
      if (agent === null) return;
      call = port.answerQuestion(row.hostId, space, panel, request, asking, agent.terminal, text, session);
    } else {
      const seen = asSeen(row.item);
      const { wait, answer, answerPress } = row.item;
      if (seen === null || wait === null) return;
      const replaces = sentPress(answer, answerPress);
      call = port.actOnItem(row.hostId, row.item.id, { type: 'answer', ...seen, wait, text, ...(replaces && { replaces }) }, session);
    }
    const asked = askedNow(row);
    this.change(row, { out: true, error: null, asked, lost: null });
    call.then(
      () => this.change(row, { text: '', out: false, answered: isQuestion(row) ? asked : null }),
      (cause: unknown) => this.change(row, {
        out: false,
        error: cause instanceof Error ? cause.message : String(cause),
        lost: cause instanceof TerminalActionError && cause.code !== null ? null : text,
      }),
    );
  };

  look(seen: Seen): void {
    this.seen = seen;
    if (this.drafts.size > 0) this.set(this.drafts);
  }

  private change(row: TrackerEntry, patch: Partial<AnswerDraft>): void {
    this.set(new Map(this.drafts).set(row.key, { ...EMPTY, ...this.drafts.get(row.key), ...patch, row }));
  }

  /** Without the drafts of what has gone, and without the text of an answer the host has though its reply was lost. */
  private set(next: typeof this.drafts): void {
    const { view, shown } = this.seen!;
    const rows = new Map(view.groups.flatMap((group) => group.rows.map((row) => [row.key, row] as const)));
    const kept = [...next].flatMap(([key, draft]) => {
      const now = rows.get(key);
      if (draft.out) return [[key, draft] as const];
      if (now === undefined) return key !== shown && isGone(view, draft.row) ? [] : [[key, draft] as const];
      const has = !isQuestion(now) && now.answered !== null && draft.lost === draft.text
        && now.item.answerTo === draft.asked && sameWords(now.answered, draft.lost);
      return has ? [] : [[key, draft] as const];
    });
    if (next === this.drafts && kept.length === next.size) return;
    this.drafts = new Map(kept);
    const errors = kept.flatMap(([key, { error }]) => (error === null ? [] : [[key, error] as const]));
    if (errors.length !== this.errors.size || errors.some(([key, error]) => this.errors.get(key) !== error)) this.errors = new Map(errors);
    for (const listener of [...this.listeners]) listener();
  }
}

export function useTrackerAnswers({ view, shown, port }: Seen): { answers: TrackerAnswers; errors: ReadonlyMap<string, string> } {
  const [store] = useState(() => new AnswerStore());
  useLayoutEffect(() => store.look({ view, shown, port }), [store, view, shown, port]);
  return { answers: store, errors: useSyncExternalStore(store.subscribe, () => store.errors) };
}
