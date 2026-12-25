// @vitest-environment jsdom
// Comments while the connection drops: a host that keeps one comment per key, behind a port that
// can lose any request or reply.
import { describe, expect, it } from 'vitest';
import type { PanelPort } from '../../src/ipc/port';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import {
  COMMENT_TARGET, type DiffAnchor, type NewPanelDraft, type NewPanelRequest, type PanelThread, type StoredThreadEntry,
  type ThreadAction,
} from '../../src/model/panelThreads';
import type { SpaceKey } from '../../src/model/space';
import { ThreadStore } from '../../src/shell/usePanelThreads';

const SPACE: SpaceKey = { hostId: 'host-1' as HostId, path: '/work' };
const T8 = 'hc:t8' as TermId;
const ANCHOR: DiffAnchor = {
  type: 'diff', path: 'src/retry.ts', side: 'new', section: 0, start: 12, end: 12, blob: '1a2b3c4',
  lines: [{ text: 'retry()', changed: true, cut: false }], subject: null, lost: false,
};
const session = { connectionNumber: '1' as DecimalU64, instance: 'core-a' };

/** How one call ends: it arrives and is answered, or its request or its reply is lost. */
type Drop = 'ok' | 'request' | 'reply';
const DROPS: Drop[] = ['ok', 'request', 'reply'];
/** When the thread's push comes: before the reply, after it, only with the next watch, or not at all. */
type Push = 'before' | 'after' | 'late' | 'never';
const PUSHES: Push[] = ['before', 'after', 'late', 'never'];

interface Comment { id: DecimalU64; key: string; text: string }

class Host {
  drafts: Comment[] = [];
  sent: Comment[] = [];
  /** How often a comment was made into a request. */
  sends = 0;
  private ids = 0;
  private waiting: { apply: () => unknown; resolve: (value: unknown) => void; reject: (cause: Error) => void }[] = [];
  readonly store: ThreadStore;

  constructor() {
    const call = <T>(apply: () => T): Promise<T> => new Promise<T>((resolve, reject) => {
      this.waiting.push({ apply, resolve: resolve as (value: unknown) => void, reject });
    });
    this.store = new ThreadStore({
      savePanelDraft: (_: HostId, draft: NewPanelDraft) => call(() => this.save(draft)),
      actOnPanelThread: (_: HostId, __: string, ___: string, action: ThreadAction) => call(() => this.act(action)),
      sendPanelRequest: (_: HostId, request: NewPanelRequest) => call(() => this.ask(request)),
    } as unknown as PanelPort);
    this.store.mounted(SPACE, 'p', () => session);
  }

  private save(draft: NewPanelDraft): StoredThreadEntry {
    const same = (comment: Comment) => (draft.id === undefined ? comment.key === draft.key : comment.id === draft.id);
    const sent = this.sent.find(same);
    if (sent !== undefined) return { id: sent.id, differs: sent.text !== draft.text };
    let stored = this.drafts.find(same);
    if (stored === undefined) {
      if (draft.id !== undefined) throw new Error(`there is no draft ${draft.id}`);
      stored = { id: String(++this.ids) as DecimalU64, key: draft.key, text: draft.text };
      this.drafts.push(stored);
    }
    stored.text = draft.text;
    return { id: stored.id, differs: false };
  }

  private ask(request: NewPanelRequest): StoredThreadEntry {
    const known = this.sent.find((made) => made.key === request.key);
    if (known !== undefined) return { id: known.id, differs: known.text !== request.text };
    const id = String(++this.ids) as DecimalU64;
    this.sent.push({ id, key: request.key!, text: request.text });
    this.sends += 1;
    return { id, differs: false };
  }

  private act(action: ThreadAction): void {
    if (action.type !== 'send_drafts') throw new Error(action.type);
    for (const { id } of action.drafts) {
      if (this.sent.some((comment) => comment.id === id)) continue;
      const at = this.drafts.findIndex((comment) => comment.id === id);
      if (at === -1) throw new Error(`there is no draft ${id}`);
      this.sent.push(...this.drafts.splice(at, 1));
      this.sends += 1;
    }
  }

  push(): void {
    const thread: PanelThread = {
      agent: null, hold: null, otherApp: null,
      drafts: this.drafts.map(({ id, text }) => ({ id, text, anchor: ANCHOR, createdMs: 1, updatedMs: 1 })),
      requests: this.sent.map(({ id, text }) => ({
        id, origin: 'user', reached: false, phase: 'open', progress: null, createdMs: 1, updatedMs: 1, anchor: ANCHOR,
        messages: [{ from: 'user', text, atMs: 1, queuedMs: 1, delivery: 'queued' }],
      })),
    };
    this.store.receive({ kind: 'thread', hostId: 'host-1', nativeSession: '1' as DecimalU64, space: '/work', panel: 'p', thread });
  }

  /** Ends the oldest call that is out; says whether there was one. */
  async settle(drop: Drop, push: Push): Promise<boolean> {
    const next = this.waiting.shift();
    if (next === undefined) return false;
    let end: () => void;
    if (drop === 'request') end = () => next.reject(new Error('connection lost'));
    else {
      try {
        const value = next.apply();
        end = drop === 'reply' ? () => next.reject(new Error('connection lost')) : () => next.resolve(value);
      } catch (cause) {
        end = () => next.reject(cause as Error);
      }
    }
    if (push === 'before' && drop !== 'request') this.push();
    end();
    await new Promise((done) => setTimeout(done));
    if (push === 'after' && drop !== 'request') this.push();
    return true;
  }

  get entry() {
    return this.store.entry(SPACE, 'p');
  }

  write(text: string): void {
    if (this.entry.comment === null) this.store.pick(SPACE, 'p', ANCHOR, 'pointer', false, { terminal: T8, seen: null, instance: 'core-a' }, session);
    this.store.setDraft(SPACE, 'p', text);
  }
}

type Way = 'save' | 'send now' | 'close';

/** The user's press, and for a close the save that its wait makes. */
function press(host: Host, way: Way): void {
  if (way === 'save') void host.store.saveComment(SPACE, 'p', session);
  else if (way === 'send now') void host.store.saveComment(SPACE, 'p', session, { terminal: T8 });
  else {
    void host.store.saveComment(SPACE, 'p', session);
    void host.store.saveForClose(SPACE, 'p');
  }
}

const drops = DROPS.flatMap((first) => DROPS.flatMap(
  (second) => PUSHES.flatMap((push) => [false, true].map((more) => ({ first, second, push, more }))),
));
const cases = (['save', 'send now', 'close'] as Way[]).flatMap((way) => drops.map((drop) => ({ way, ...drop })));

describe('a comment while the connection drops', () => {
  it.each(cases)('$way, $first then $second, push $push, more words $more', async ({ way, first, second, push, more }) => {
    const host = new Host();
    const run = async () => {
      while (await host.settle('ok', push));
    };
    host.write('first words');
    press(host, way);
    for (const drop of [first, second]) await host.settle(drop, push);
    // Whatever the close still had to do.
    await run();
    // The next watch brings the thread, and the user presses again if the box is still there.
    if (push !== 'never') host.push();
    const words = more && host.entry.comment !== null ? 'more words' : 'first words';
    if (host.entry.comment !== null) {
      host.write(words);
      press(host, way);
      await run();
    }
    // Sent already with other words: the box keeps these, says so, and the next press stores them.
    const again = host.entry.comment !== null;
    if (again) {
      expect(host.sent.map((comment) => comment.text)).toEqual(['first words']);
      expect(host.entry.error).toContain('already sent');
      expect(host.entry.drafts[COMMENT_TARGET]).toBe(words);
      press(host, way);
      await run();
    }
    const all = [...host.drafts, ...host.sent];
    expect(all.map((comment) => comment.text)).toEqual(again ? ['first words', words] : [words]);
    expect(host.entry.comment).toBeNull();
    expect(host.entry.error).toBeNull();
    expect(host.sends).toBe(way === 'send now' ? all.length : host.sent.length);
  });

  it.each(drops)('ask, $first then $second, push $push, more words $more', async ({ first, second, push, more }) => {
    const host = new Host();
    const ask = async (drop: Drop) => {
      void host.store.send(SPACE, 'p', T8, session);
      await host.settle(drop, push);
    };
    const box = () => host.entry.drafts[''] ?? '';
    host.store.open(SPACE, 'p', { terminal: T8, seen: null, instance: 'core-a' }, null);
    host.store.setDraft(SPACE, 'p', 'first words');
    await ask(first);
    if (box() !== '') await ask(second);
    const words = more && box() !== '' ? 'more words' : box();
    for (let tries = 0; tries < 2 && box() !== ''; tries += 1) {
      host.store.setDraft(SPACE, 'p', words);
      await ask('ok');
    }
    expect(box()).toBe('');
    expect(host.sent.map((made) => made.text)).toEqual(
      words === 'more words' && host.sent.length === 2 ? ['first words', words] : [words === '' ? 'first words' : words],
    );
  });
});
