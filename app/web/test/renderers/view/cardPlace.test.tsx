import { act, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../../src/model/ids';
import { forgetPanelView } from '../../../src/panels/panelViewMemory';
import type { BoundThread } from '../../../src/renderers/view/binder';
import { DiffCommentsContext } from '../../../src/renderers/view/diffComments';
import type { DiffCard } from '../../../src/renderers/view/diffComments';
import { openedThreads } from '../../../src/renderers/view/diffList';
import { View } from '../../../src/renderers/view/View';
import type { FocusPlace, ViewSites } from '../../../src/renderers/view/viewSites';
import { file, foldButton, layOut, lineAt, offsetOf, placeOf, remembered, scroll, settle, viewport } from '../../support/diffPanel';
import type { FileRecord, Layout } from '../../support/diffPanel';
import { reviewed, REVIEWED, said, thread, unplaced } from '../../support/reviewThreads';

let layout: Layout;
beforeEach(() => { layout = layOut(); });
afterEach(() => {
  openedThreads.clear();
  forgetPanelView('host' as HostId, '/work', 'panel');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const card = (id: string) => document.querySelector<HTMLElement>(`[data-thread="${id}"], [data-comment="${id}"]`);
const at = (id: string) => offsetOf(card(id));

/** One panel whose results come as the daemon sends them: each with a token of its own, so a new list. */
async function panel(first: readonly { path: string }[], cards: readonly DiffCard[] = []) {
  const focused = new Map<string, FocusPlace>();
  const kept: ViewSites = { ...remembered(first).kept, focused };
  let token = 0;
  const tree = (records: readonly object[], own: readonly DiffCard[]) => (
    <DiffCommentsContext.Provider value={{ subject: null, picked: null, pick: () => {}, cards: own }}>
      <View key={token} view={REVIEWED} records={records} nowMs={0} zone={0} sites={kept} />
    </DiffCommentsContext.Provider>
  );
  const drawn = render(tree(first, cards));
  const rest = async () => {
    settle(layout);
    await act(async () => { await vi.dynamicImportSettled(); });
    settle(layout);
  };
  await rest();
  return {
    rest,
    async refresh(records: readonly object[], own = cards) {
      token += 1;
      drawn.rerender(tree(records, own));
      await rest();
    },
    async redraw(records: readonly object[], own = cards) {
      drawn.rerender(tree(records, own));
      await rest();
    },
    async to(top: number) {
      for (let pass = 0; pass < 3; pass += 1) {
        scroll(top);
        await rest();
      }
      expect(viewport().scrollTop).toBe(top);
    },
  };
}

const replies = (count: number) => Array.from({ length: count }, (_, n) => said('bob', `Reply ${n}.`, { url: `https://example.com/pull/12#r${n}` }));
const long = (id: string, line: number) => thread(id, line, { comments: replies(10) });
const pair = (...items: BoundThread[]) => [file(0, 30), reviewed(file(1, 60), items)];
/** Twelve outdated ones above the first line: 1,080px of them. */
const stack = (skip?: string) => Array.from({ length: 12 }, (_, n) => unplaced(`s${n}`, { outdated: true })).filter(({ id }) => id !== skip);
const own = (id: number, line: number): DiffCard => ({
  id: String(id) as DecimalU64, text: `comment ${id}`, label: 'Not sent', said: null, note: null, buttons: [], finished: false, waiting: false,
  anchor: { type: 'diff', path: 'src/file-1.ts', side: 'new', section: 0, start: line, end: line, blob: 'b1b1b1b',
    lines: [{ text: `line ${line}`, changed: false, cut: false }], subject: null, lost: false },
});
const lost = (id: number): DiffCard => {
  const { anchor, ...rest } = own(id, 9);
  return { ...rest, anchor: { ...anchor, blob: 'c2c2c2c', lines: [{ text: 'nowhere', changed: false, cut: false }] } };
};

/** Reads `down` px into a thread of ten comments, 450px opened, on line 20 of the second file. */
async function inside(down: number) {
  layout.dimensions.height = 240;
  openedThreads.add('t');
  const records = pair(long('t', 20), thread('u', 20));
  const shown = await panel(records);
  await shown.to(placeOf(1) + 400);
  await shown.to(viewport().scrollTop + at('t') + down);
  expect(card('t')!.getBoundingClientRect().height).toBe(450);
  expect(at('t')).toBe(-down);
  return { ...shown, records };
}

describe('a refresh while only threads are in sight', () => {
  it.each([60, 200])('keeps the place %i px into a thread taller than the panel', async (down) => {
    const { refresh, records } = await inside(down);
    await refresh(records);
    expect(at('t')).toBe(-down);
    // And again, from what the first one kept.
    await refresh(records);
    expect(at('t')).toBe(-down);
  });

  it('keeps it as lines and threads come above, and as the diff itself changes', async () => {
    const { refresh } = await inside(200);
    await refresh([file(0, 90), reviewed(file(1, 60), [unplaced('new', { outdated: true }), long('v', 3), long('t', 20)])]);
    expect(at('t')).toBe(-200);
    await refresh([file(0, 90), reviewed(file(1, 80, 'a1a1a1a..d4d4d4d'), [long('t', 41)])]);
    expect(at('t')).toBe(-200);
  });

  it('keeps the reply it reads as the thread gets new ones, and older ones aren’t sent any more', async () => {
    const { refresh } = await inside(200);
    const reading = () => offsetOf([...card('t')!.querySelectorAll('p')].find((each) => each.textContent === 'Reply 4.')!);
    expect(reading()).toBe(30);
    const now = (count: number) => replies(count).filter((_, n) => n === 0 || n > count - 10);
    await refresh(pair(thread('t', 20, { comments: now(11), comments_total: 11 }), thread('u', 20)));
    expect([reading(), at('t')]).toEqual([30, -160]);
    await refresh(pair(thread('t', 20, { comments: now(13), comments_total: 13 }), thread('u', 20)));
    expect([reading(), at('t')]).toEqual([30, -80]);
  });

  it('shows a thread that is shorter by now from its top', async () => {
    const { refresh } = await inside(200);
    await refresh(pair(thread('t', 20, { comments: replies(2) }), thread('u', 20)));
    expect(at('t')).toBe(28);
  });

  it('keeps it in the list drawn on, and at another width', async () => {
    const { redraw, rest } = await inside(200);
    await redraw([file(0, 90), ...pair(thread('v', 3), long('t', 20)).slice(1)]);
    expect(at('t')).toBe(-200);
    layout.dimensions.width = 1_000;
    await rest();
    expect(at('t')).toBe(-200);
  });

  it('keeps the place among the threads at the top of a file', async () => {
    const records = pair(...stack());
    const { to, refresh } = await panel(records);
    await to(placeOf(1) + 28 + 4 * 90 + 10);
    const before = at('s4');
    expect([before, lineAt(1, 1) === null || offsetOf(lineAt(1, 1)) > 600]).toEqual([-10, true]);
    await refresh(records);
    expect(at('s4')).toBe(before);
    // One it doesn't read goes: the one it reads stays.
    await refresh(pair(...stack('s1')));
    expect(at('s4')).toBe(before);
  });

  it('goes to the thread after one that is gone, then to the line it was under', async () => {
    const { refresh } = await inside(200);
    await refresh(pair(thread('u', 20)));
    expect(at('u')).toBe(28);
    // Nothing is lost by a second one: a line is in sight now.
    await refresh(pair(thread('u', 20)));
    expect(at('u')).toBe(28);
  });

  it('goes to the line a thread was under when no other comes after it', async () => {
    const { refresh } = await inside(200);
    await refresh(pair());
    expect(offsetOf(lineAt(1, 20))).toBe(28);
  });

  it('shows the file from its top when nothing of the place is left', async () => {
    const { to, refresh } = await panel(pair(...stack()));
    await to(placeOf(1) + 28 + 4 * 90);
    await refresh(pair());
    expect(viewport().scrollTop).toBe(placeOf(1));
  });

  it('keeps the place among the user’s own comments, under a line and at the top of a file', async () => {
    const under = Array.from({ length: 12 }, (_, n) => own(n + 1, 20));
    const shown = await panel(pair(), under);
    await shown.to(placeOf(1) + 400);
    await shown.to(viewport().scrollTop + at('5') + 10);
    await shown.refresh(pair());
    expect(at('5')).toBe(-10);
    await shown.refresh(pair(), under.map(({ id }) => lost(Number(id))));
    expect(at('5')).toBe(-10);
    await shown.refresh(pair());
    expect(at('5')).toBe(-10);
  });

  it('follows the scroll, and ends with the file folded', async () => {
    const { to, refresh, rest, records } = await inside(200);
    await to(viewport().scrollTop + 5);
    await refresh(records);
    expect(at('t')).toBe(-205);
    fireEvent.click(foldButton(1));
    await rest();
    const top = viewport().scrollTop;
    await refresh(records);
    expect(viewport().scrollTop).toBe(top);
  });

  it('is stored by the card, its offset and the one after it', async () => {
    const { records } = await inside(200);
    const memory = remembered(records as unknown as FileRecord[]);
    expect(memory.site().read()?.place?.line).toMatchObject({ n: 20, card: { id: 'thread:t', offset: -200, next: 'thread:u' } });
  });
});

describe('a refresh with the focus in a thread', () => {
  it('leaves it on a button that is there only once the words are measured', async () => {
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.matches('.combine-view__diff-thread-text') ? 400 : 0;
    });
    const records = pair(thread('t', 9));
    const { to, refresh } = await panel(records);
    await to(placeOf(1));
    const button = () => card('t')!.querySelector('button')!;
    act(() => button().focus());
    await refresh([...records]);
    expect([button().textContent, document.activeElement]).toEqual(['Show all', button()]);
  });

  const links = [said('alice', 'See [one](https://example.com/1) and [two](https://example.com/2).'), said('bob', 'Yes.'), said('carol', 'No.')];
  it.each([['a link in its words', 'a', 1], ['its button', 'button', 0], ['its own link', 'a', 2]])('leaves it on %s', async (_name, kind, nth) => {
    const records = pair(thread('t', 9, { comments: links }), thread('u', 9, { comments: links }));
    const { to, refresh } = await panel(records);
    await to(placeOf(1));
    const target = () => card('u')!.querySelectorAll<HTMLElement>(kind)[nth]!;
    act(() => target().focus());
    const old = target();
    const top = viewport().scrollTop;
    await refresh([...records]);
    expect(target()).not.toBe(old);
    expect(document.activeElement).toBe(target());
    expect(viewport().scrollTop).toBe(top);
    // Its thread is gone: the file's row, as for a line.
    await refresh(pair(thread('t', 9)));
    expect(document.activeElement?.matches('li[data-view-index="1"]')).toBe(true);
  });
});
