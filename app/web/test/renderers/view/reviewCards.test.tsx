import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../../src/model/ids';
import { forgetPanelView, forgetPopupDiffs, PopupSites } from '../../../src/panels/panelViewMemory';
import { attachRenderedLinks } from '../../../src/panels/renderedLinks';
import type { BoundThread } from '../../../src/renderers/view/binder';
import { DiffCommentsContext } from '../../../src/renderers/view/diffComments';
import type { DiffAnchor, DiffCard, DiffComments } from '../../../src/renderers/view/diffComments';
import { openedThreads } from '../../../src/renderers/view/diffList';
import { View } from '../../../src/renderers/view/View';
import type { ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import type { ViewSites } from '../../../src/renderers/view/viewSites';
import { file, files, foldButton, header, layOut, lineAt, popupTab, remembered, row, settle, viewport } from '../../support/diffPanel';
import type { FileRecord, Layout } from '../../support/diffPanel';
import { absent, reviewed, REVIEWED, said, thread, unplaced } from '../../support/reviewThreads';

/** One a test: two on one page would each read the other's. */
let layout: Layout | undefined;

const own = (id: number, n: number): DiffCard => ({
  id: String(id) as DecimalU64, text: `comment ${id}`, label: 'Not sent', said: null, note: null, buttons: [], finished: false, waiting: false,
  anchor: { type: 'diff', path: 'src/file-0.ts', side: 'new', section: 0, start: n, end: n, blob: 'b1b1b1b',
    lines: [{ text: `line ${n}`, changed: false, cut: false }], subject: null, lost: false },
});

/** Lets the texts be rendered, which waits for nothing but the module. */
async function texts() {
  await act(async () => { await vi.dynamicImportSettled(); });
  settle(layout!);
}

interface Options {
  comments?: Partial<DiffComments>; width?: number; view?: unknown; cards?: readonly DiffCard[]; sites?: ViewSites | undefined; interaction?: ViewInteraction;
}
async function mount(records: readonly object[], options: Options = {}) {
  layout ??= layOut({ width: options.width ?? 640 });
  const tree = (drawn: readonly object[]) => (
    <DiffCommentsContext.Provider value={{ subject: null, picked: null, pick: () => {}, cards: options.cards ?? [], ...options.comments }}>
      <View view={options.view ?? REVIEWED} records={drawn} nowMs={0} zone={0} sites={options.sites} interaction={options.interaction} />
    </DiffCommentsContext.Provider>
  );
  const drawn = render(tree(records));
  settle(layout!);
  await texts();
  return {
    ...drawn,
    async draw(next: readonly object[]) {
      drawn.rerender(tree(next));
      settle(layout!);
      await texts();
    },
  };
}

const card = (id: string) => document.querySelector<HTMLElement>(`[data-thread="${id}"]`);
const ids = (within_: ParentNode = document) => [...within_.querySelectorAll<HTMLElement>('[data-thread]')].map((each) => each.dataset.thread);
/** The line the card is under; null at the top of its file. */
const lineOf = (id: string) => card(id)!.closest('[data-cards]')?.previousElementSibling ?? null;
const turn = (id: string) => within(card(id)!).queryByRole('button');
async function press(id: string) {
  fireEvent.click(turn(id)!);
  settle(layout!);
  await texts();
}
const tool = () => screen.queryByRole('button', { name: /^Reviews/ });
const one = (...items: BoundThread[]) => [reviewed(file(0, 30), items)];

beforeEach(() => {
  layout = undefined;
  vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval'], now: new Date('2026-01-04T03:04:05Z') });
});
afterEach(() => {
  vi.useRealTimers();
  openedThreads.clear();
  forgetPopupDiffs();
  forgetPanelView('host' as HostId, '/work', 'panel');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('26: a thread under its line', () => {
  it.each([['one column', 640], ['two', 1_000]])('is under the last line of its range in %s', async (_name, width) => {
    await mount(one(thread('t', 9, { start: 7 }), thread('u', 8, { side: 'old' })), { width });
    expect(lineOf('t')).toBe(lineAt(0, 9));
    expect((lineOf('u') as HTMLElement).dataset.oldLine).toBe('8');
    expect([card('t')!.dataset.on, card('u')!.dataset.on]).toEqual(['new', 'old']);
  });

  it('says who, when, where and how it stands, with its words as Markdown', async () => {
    await mount(one(thread('t', 9, { start: 7, comments: [said('alice', 'Use **max** here.'), said('bob', 'Yes.')] })));
    expect(card('t')!.getAttribute('aria-label')).toBe('Review thread by alice on new lines 7 to 9, open, 2 comments');
    expect(card('t')!.querySelector('.combine-view__diff-thread-head')!.textContent).toBe('Review · alice2 d agonew lines 7–9Open');
    expect(card('t')!.querySelector('strong + *, .combine-markdown strong')!.textContent).toBe('max');
    expect(card('t')!.querySelector('.combine-view__diff-thread-reply')!.textContent).toBe('bob2 d agoYes.\n');
    expect(lineAt(0, 9)!.getAttribute('aria-label')).toMatch(/, 1 review thread$/);
  });

  it('shows the first comment and the latest reply, and opens to all that is loaded', async () => {
    const comments = ['a', 'b', 'c', 'd'].map((author) => said(author, `Words of ${author}.`));
    await mount(one(thread('t', 9, { comments, comments_total: 16 })));
    expect(card('t')!.textContent).toMatch(/Words of a\.\s*14 more replies.*Words of d\./);
    expect(card('t')!.textContent).not.toContain('Words of b');
    await press('t');
    expect(card('t')!.textContent).toMatch(/Words of a\.\s*12 more in the browser.*Words of b\..*Words of c\..*Words of d\./s);
    expect(turn('t')!.textContent).toBe('Show less');
    await press('t');
    expect(card('t')!.textContent).not.toContain('Words of b');
    expect(turn('t')!.textContent).toBe('Show all');
  });

  /** As the style sheet has it: a text with `long` in it is cut unless its card is open. */
  const cutLong = () => vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
    return this.matches('.combine-view__diff-thread-text:not([data-whole])') && this.textContent!.includes('long') ? 400 : 0;
  });

  it('offers to show all of one comment only when it is cut', async () => {
    cutLong();
    await mount(one(thread('t', 9, { comments: [said('a', 'short')] }), thread('u', 10, { comments: [said('a', 'long')] })));
    expect(turn('t')).toBeNull();
    expect(turn('u')!.textContent).toBe('Show all');
    await press('u');
    expect(turn('u')!.textContent).toBe('Show less');
  });

  it.each([1, 2])('keeps the focus on the button as a long thread of %i is opened and closed, and after it was away', async (count) => {
    cutLong();
    const records = one(thread('t', 9, { comments: [said('a', 'long'), said('b', 'long too')].slice(0, count) }));
    const focusStays = async (says: string) => {
      turn('t')!.focus();
      await press('t');
      expect(turn('t')!.textContent).toBe(says);
      expect(document.activeElement).toBe(turn('t'));
    };
    const shown = await mount(records);
    await focusStays('Show less');
    await focusStays('Show all');
    await focusStays('Show less');
    shown.unmount();
    await mount(records);
    await focusStays('Show all');
  });

  it('grows once as it opens: every text is rendered by then', async () => {
    const comments = ['first', 'middle', 'last'].map((each) => said('a', `The ${each} words, **rendered** only once open.`));
    await mount(one(thread('t', 9, { comments })));
    const plain: number[] = [];
    const watch = new MutationObserver(() => {
      if (turn('t')!.textContent === 'Show less') plain.push(card('t')!.querySelectorAll('[data-plain]').length);
    });
    watch.observe(card('t')!, { subtree: true, childList: true, characterData: true });
    fireEvent.click(turn('t')!);
    plain.push(turn('t')!.textContent === 'Show less' ? card('t')!.querySelectorAll('[data-plain]').length : 0);
    await texts();
    watch.disconnect();
    expect(turn('t')!.textContent).toBe('Show less');
    expect(card('t')!.querySelectorAll('strong').length).toBe(4);
    expect(plain.every((count) => count === 0)).toBe(true);
  });

  it('has no tab stop on a link that is cut off, until the thread is open', async () => {
    cutLong();
    const words = 'A long text with [a first](https://example.com/1) and [a last](https://example.com/2) link.';
    layout = layOut({ width: 640 });
    const laid = vi.mocked(HTMLElement.prototype.getBoundingClientRect).getMockImplementation()!;
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.matches('.combine-view__diff-thread-text')) return new DOMRect(0, 0, 400, 144);
      if (this.matches('.combine-view__diff-thread-text a')) return new DOMRect(0, this.textContent === 'a last' ? 200 : 20, 40, 18);
      return laid.call(this);
    });
    await mount(one(thread('t', 9, { comments: [said('a', words)] })));
    await act(async () => row(0).focus());
    settle(layout);
    const stops = () => [...card('t')!.querySelectorAll<HTMLElement>('.combine-view__diff-thread-text a')].map((link) => link.tabIndex);
    expect(stops()).toEqual([0, -1]);
    await press('t');
    expect(stops()).toEqual([0, 0]);
  });

  it('gives the focus to the link when the thread closed has nothing more to show', async () => {
    cutLong();
    const shown = await mount(one(thread('t', 9, { comments: [said('a', 'long')] })));
    await press('t');
    await shown.draw(one(thread('t', 9, { comments: [said('a', 'short')] })));
    turn('t')!.focus();
    await press('t');
    expect(turn('t')).toBeNull();
    expect(document.activeElement).toBe(within(card('t')!).getByRole('link', { name: 'Open in browser' }));
  });

  it('takes the button away when a refresh hides, empties or drops the long comment', async () => {
    cutLong();
    const long = one(thread('t', 9, { comments: [said('a', 'short'), said('b', 'long')] }));
    const shown = await mount(long);
    for (const comments of [[said('a', 'short'), said('b', 'long', { hidden: true })], [said('a', 'short'), said('b', '')], [said('a', 'short')]]) {
      expect(turn('t')!.textContent).toBe('Show all');
      await shown.draw(one(thread('t', 9, { comments })));
      expect(turn('t')).toBeNull();
      await shown.draw(long);
      expect(card('t')!.textContent).toContain('long');
    }
  });

  it('shows a hidden comment without its text, and says where the rest of a cut one is', async () => {
    await mount(one(thread('t', 9, { comments: [said('ghost', '', { hidden: true }), said('bob', 'Start', { cut: true })] })));
    expect(card('t')!.textContent).toContain('Review · ghost');
    expect(card('t')!.textContent).toContain('Hidden by the project');
    await press('t');
    expect(within(card('t')!).getByRole('link', { name: 'The rest is in the browser' }).dataset.combineOpenUrl).toBe('https://example.com/pull/12#bob');
  });
});

describe('27 and 28: a thread without a line', () => {
  it('is at the top of its file, above the lines, with the code it was about and why', async () => {
    const was = { start: 40, end: 50, lines: Array.from({ length: 11 }, (_, at) => ({ text: `was ${at}`, changed: false, cut: false })) };
    await mount(one(
      unplaced('old', { outdated: true, was }), unplaced('done', { outdated: true, resolved: true, was }), unplaced('all'),
      thread('gone', 200), thread('on', 3),
    ));
    expect(ids(row(0))).toEqual(['old', 'done', 'all', 'gone', 'on']);
    expect(['old', 'done', 'all', 'gone'].map(lineOf)).toEqual([null, null, null, null]);
    const quoted = [...card('old')!.querySelectorAll('.combine-view__diff-quote > span')].map((each) => each.textContent);
    expect(quoted).toEqual(Array.from({ length: 8 }, (_, at) => `was ${at + 3}`));
    expect(card('old')!.getAttribute('aria-label')).toBe('Review thread by alice on new lines 40 to 50, outdated, 1 comment');
    expect(card('done')!.dataset.finished).toBe('true');
    expect(card('done')!.textContent).toBe('Review · alicenew lines 40–50Words of done.Resolved, outdated');
    expect(card('all')!.getAttribute('aria-label')).toBe('Review thread by alice, on the file, open, 1 comment');
    expect(card('gone')!.getAttribute('aria-label')).toBe('Review thread by alice on new line 200, not in the diff shown, open, 1 comment');
  });

  it('says how many threads the record left out', async () => {
    await mount([reviewed(file(0, 10), [thread('t', 3)], undefined, 3)]);
    expect(row(0).textContent).toContain('2 more review threads aren’t loaded.');
  });
});

it('29: threads come first on a line, in the order given, then own comments', async () => {
  await mount(one(thread('b', 9), thread('a', 9)), { cards: [own(1, 9), own(2, 9)] });
  const under = card('b')!.closest('[data-cards]')!;
  expect([...under.children].map((each) => (each as HTMLElement).dataset.thread ?? (each as HTMLElement).dataset.comment)).toEqual(['b', 'a', '1', '2']);
  expect(lineAt(0, 9)!.getAttribute('aria-label')).toMatch(/, 2 review threads, 2 comments$/);
});

describe('29: a comment made from a thread', () => {
  const about = (id: string, over: Partial<DiffAnchor> = {}): Partial<DiffAnchor> => ({
    about: { url: `https://example.com/pull/12#${id}`, said: [{ author: 'alice', text: 'Why?', cut: false }], left: 0 }, ...over,
  });
  const from = (id: number, over: Partial<DiffAnchor>, n = 9): DiffCard => {
    const card = own(id, n);
    return { ...card, anchor: { ...card.anchor, ...over } };
  };
  const inOrder = (within_: Element) => [...within_.children].map((each) => (each as HTMLElement).dataset.thread ?? (each as HTMLElement).dataset.comment);
  const way = (id: string) => document.querySelector<HTMLButtonElement>(`[data-comment="${id}"] .combine-view__diff-comment-head button`);

  it('is directly under it, before the others of the line', async () => {
    await mount(one(thread('b', 9), thread('a', 9)), { cards: [own(1, 9), from(2, about('a')), from(3, about('b')), from(4, about('a')), from(5, about('gone'))] });
    expect(inOrder(card('b')!.closest('[data-cards]')!)).toEqual(['b', '3', 'a', '2', '4', '1', '5']);
  });

  it('is under it at the top of the file too', async () => {
    const lost = { blob: 'c9c9c9c', lines: [{ text: 'no such line', changed: false, cut: false }] };
    await mount(one(unplaced('b', { outdated: true }), unplaced('a', { outdated: true })), { cards: [from(1, lost), from(2, about('b', lost))] });
    expect(inOrder(card('b')!.parentElement!)).toEqual(['b', '2', 'a', '1']);
  });

  it('43: brings it into view for as long as it is there, and shows the threads for that', async () => {
    const far = [reviewed(file(0, 200), [thread('t', 150)]), ...files(3, 30)];
    const drawn = await mount(far, { cards: [from(1, about('t'), 5)] });
    fireEvent.click(tool()!);
    settle(layout!);
    expect(card('t')).toBeNull();
    fireEvent.click(way('1')!);
    settle(layout!);
    await texts();
    expect(lineOf('t')).toBe(lineAt(0, 150));
    const { top } = card('t')!.getBoundingClientRect();
    expect(top).toBeGreaterThan(0);
    expect(top).toBeLessThan(600);
    viewport().scrollTop = 0;
    fireEvent.scroll(viewport());
    settle(layout!);
    await drawn.draw([file(0, 200), ...files(3, 30)]);
    expect(document.querySelector('[data-comment="1"]')!.textContent).toContain("About alice's comment");
    expect(way('1')).toBeNull();
  });

  it('brings one at the top of its file under the header, past the threads over it, and opens a folded file', async () => {
    const above = Array.from({ length: 12 }, (_, at) => unplaced(`t${at}`, { outdated: true }));
    const records = [file(1, 30), reviewed(file(0, 30), above), ...files(3, 30).slice(2)];
    const cards = [{ ...own(1, 5), anchor: { ...own(1, 5).anchor, path: 'src/file-1.ts', ...about('t11') } }];
    const panel = remembered(records as unknown as FileRecord[], null);
    const drawn = await mount(records, { cards, sites: panel.kept });
    fireEvent.click(foldButton(1));
    settle(layout!);
    fireEvent.click(way('1')!);
    settle(layout!);
    await texts();
    const edge = header(1).getBoundingClientRect().height;
    expect(card('t11')!.getBoundingClientRect().top).toBe(edge);
    // A new result has a list of its own, which goes on there.
    drawn.unmount();
    await mount(records, { cards, sites: panel.kept });
    expect(card('t11')!.getBoundingClientRect().top).toBe(edge);
  });
});

it('stores the threads as shown when the way to one shows them in a folded file', async () => {
  const records = [file(1, 30), reviewed(file(0, 30), [unplaced('t', { outdated: true })])];
  const panel = remembered(records as unknown as FileRecord[], null);
  const card1 = own(1, 5);
  await mount(records, { sites: panel.kept, cards: [{ ...card1, anchor: { ...card1.anchor, path: 'src/file-1.ts',
    about: { url: 'https://example.com/pull/12#t', said: [{ author: 'alice', text: 'Why?', cut: false }], left: 0 } } }] });
  fireEvent.click(tool()!);
  fireEvent.click(foldButton(1));
  settle(layout!);
  expect(panel.site().read()!.diff).toMatchObject({ reviews: 'hidden' });
  fireEvent.click(screen.getByRole('button', { name: "About alice's comment" }));
  settle(layout!);
  await texts();
  expect([ids(), panel.site().read()!.diff?.reviews]).toEqual([['t'], undefined]);
});

describe('Address this', () => {
  const button = (id: string) => within(card(id)!).queryByRole('button', { name: 'Address this' });

  it('gives the thread’s lines and words, and says how it was pressed', async () => {
    const address = vi.fn();
    await mount(one(thread('t', 9, { start: 7 }), unplaced('u', { outdated: true })), { comments: { address } });
    expect(button('t')!.title).toBe("The reviewer's words go to the agent as a quote");
    fireEvent.click(button('t')!, { detail: 1 });
    fireEvent.click(button('t')!, { detail: 2 });
    expect(address).toHaveBeenCalledTimes(1);
    expect(address).toHaveBeenLastCalledWith(expect.objectContaining({
      path: 'src/file-0.ts', side: 'new', section: 0, start: 7, end: 9, blob: 'b1b1b1b',
      about: { url: 'https://example.com/pull/12#t', said: [{ author: 'alice', text: 'Words of t.', cut: false }], left: 0 },
    }), 'pointer');
    fireEvent.click(button('u')!, { detail: 0 });
    expect(address).toHaveBeenLastCalledWith(expect.objectContaining({ start: 7, end: 7, blob: null }), 'key');
  });

  it('is there on a resolved thread once it is opened, and not where all is hidden', async () => {
    await mount(one(thread('t', 9, { resolved: true }), thread('u', 9, { comments: [said('alice', '', { hidden: true })] })), { comments: { address: vi.fn() } });
    expect([button('t'), button('u')]).toEqual([null, null]);
    await press('t');
    expect(button('t')).not.toBeNull();
  });

  it('44: is not there offline, on a whole file, and in a View that gives no comments', async () => {
    const { unmount } = await mount(one(thread('t', 9)));
    expect([card('t') === null, button('t')]).toEqual([false, null]);
    unmount();
    const whole = unplaced('f');
    delete whole.was;
    const second = await mount(one(thread('t', 9), whole), { comments: { address: vi.fn() } });
    expect([button('t') === null, button('f')]).toEqual([false, null]);
    second.unmount();
    // Not a list that fills its panel, so the diff takes no comments.
    await mount(one(thread('t', 9)), { view: { node: 'stack', children: [REVIEWED] }, comments: { address: vi.fn() } });
    expect([card('t') === null, button('t')]).toEqual([false, null]);
  });

  it('waits while a comment is being sent', async () => {
    const address = vi.fn();
    await mount(one(thread('t', 9)), { comments: { address, cardsOff: true } });
    expect(button('t')!.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(button('t')!, { detail: 1 });
    expect(address).not.toHaveBeenCalled();
  });
});

describe('30: a resolved thread', () => {
  const records = () => [reviewed(file(0, 30), [thread('t', 9, { resolved: true, comments: [said('alice', 'Rename **it**.'), said('bob', 'Done.')] })])];
  it('is one line, and stays open once opened, through a refresh and a new panel, until the app quits', async () => {
    const sites = () => remembered(records(), null).kept;
    const shown = await mount(records(), { sites: sites() });
    expect(card('t')!.textContent).toBe('Review · alicenew line 9Rename **it**.Resolved');
    turn('t')!.focus();
    await press('t');
    expect(card('t')!.textContent).toContain('Done.');
    // The button is another one now, and the focus went along.
    expect(document.activeElement).toBe(turn('t'));
    await shown.draw(records());
    expect(turn('t')!.textContent).toBe('Show less');
    shown.unmount();
    const again = await mount(records(), { sites: sites() });
    expect(turn('t')!.textContent).toBe('Show less');
    again.unmount();
    openedThreads.clear();
    await mount(records(), { sites: sites() });
    expect(card('t')!.dataset.finished).toBe('true');
  });

  it('is open in a popup for as long as the popup, and in no panel', async () => {
    const popup = new PopupSites();
    const first = await mount(records(), { sites: popupTab(popup) });
    await press('t');
    first.unmount();
    const tab = await mount(records(), { sites: popupTab(popup) });
    expect(turn('t')!.textContent).toBe('Show less');
    tab.unmount();
    expect(openedThreads.size).toBe(0);
    await mount(records(), { sites: popupTab(new PopupSites()) });
    expect(card('t')!.dataset.finished).toBe('true');
  });

  it('is opened once by a double-click', async () => {
    await mount(records());
    fireEvent.click(turn('t')!, { detail: 1 });
    await texts();
    fireEvent.click(turn('t')!, { detail: 2 });
    await texts();
    expect(turn('t')!.textContent).toBe('Show less');
  });
});

describe('33: hidden and folded', () => {
  it('draws no thread while they are hidden, and still counts them, in the panel’s stored state too', async () => {
    const records = [reviewed(file(0, 30), [thread('t', 9), unplaced('u', { outdated: true })], { total: 2, loaded: 2 })];
    const panel = remembered(records as unknown as FileRecord[], null);
    const shown = await mount(records, { sites: panel.kept });
    expect(tool()!.getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(tool()!);
    settle(layout!);
    expect(ids()).toEqual([]);
    expect(panel.site().read()!.diff).toEqual({ reviews: 'hidden' });
    expect(header(0).querySelector('.combine-view__diff-reviewed')!.textContent).toBe('2');
    expect(tool()!.textContent).toBe('Reviews 2 open of 2');
    // Another choice keeps it.
    fireEvent.click(screen.getByRole('button', { name: 'Wrap long lines' }));
    expect(panel.site().read()!.diff).toEqual({ wrap: true, reviews: 'hidden' });
    shown.unmount();
    await mount(records, { sites: panel.kept });
    expect(ids()).toEqual([]);
    fireEvent.click(tool()!);
    settle(layout!);
    expect(ids()).toEqual(['u', 't']);
    expect(panel.site().read()!.diff).toEqual({ wrap: true });
  });

  it('draws none on a folded file, whose header, row and button say how many are open', async () => {
    await mount(one(thread('t', 9), thread('u', 10), thread('v', 11, { resolved: true })));
    fireEvent.click(foldButton(0));
    settle(layout!);
    expect(ids()).toEqual([]);
    expect(header(0).querySelector('.combine-view__diff-reviewed')!.textContent).toBe('2');
    expect(row(0).getAttribute('aria-label')).toBe('src/file-0.ts, 2 open review threads, folded');
    expect(foldButton(0).getAttribute('aria-label')).toBe('src/file-0.ts, 2 open review threads');
  });

  it('hides them in a popup for as long as the popup', async () => {
    const popup = new PopupSites();
    const first = await mount(one(thread('t', 9)), { sites: popupTab(popup) });
    fireEvent.click(tool()!);
    first.unmount();
    const tab = await mount(one(thread('t', 9)), { sites: popupTab(popup) });
    expect(ids()).toEqual([]);
    tab.unmount();
    await mount(one(thread('t', 9)), { sites: popupTab(new PopupSites()) });
    expect(ids()).toEqual(['t']);
  });
});

describe('35: a file that is there only for its threads', () => {
  const records = () => [reviewed(file(0, 10), [], { total: 2, loaded: 2 }), absent('src/gone.ts', [thread('t', 9), unplaced('u', { outdated: true })])];
  it('has its threads and nothing a changed file has', async () => {
    await mount(records());
    expect(header(1).textContent).toBe('src/gone.tsNot in the diff any more2');
    expect(within(header(1)).queryByRole('button', { name: 'Viewed' })).toBeNull();
    expect(row(1).querySelector('.combine-view__diff-body')).toBeNull();
    expect(row(1).textContent).not.toMatch(/No patch text|Modified|Not in the diff shown/);
    expect(ids(row(1))).toEqual(['t', 'u']);
    expect(row(1).getAttribute('aria-label')).toBe('src/gone.ts, not in the diff any more, 2 open review threads');
    expect(document.querySelector('.combine-view__diff-count')!.textContent).toBe('1 file');
    row(1).focus();
    fireEvent.keyDown(row(1), { key: 'v' });
    settle(layout!);
    expect(ids(row(1))).toEqual(['t', 'u']);
    expect(document.activeElement).toBe(row(1));
    fireEvent.click(foldButton(1));
    settle(layout!);
    expect(ids()).toEqual([]);
  });

  it('says so where the threads are hidden', async () => {
    await mount(records());
    fireEvent.click(tool()!);
    settle(layout!);
    expect(row(1).textContent).toContain('The reviewers’ comments are hidden.');
  });

  it('takes no comment of the user’s that lost its file', async () => {
    const lost = own(1, 3);
    await mount(records(), { cards: [{ ...lost, anchor: { ...lost.anchor, path: 'src/gone.ts' } }] });
    expect(document.querySelectorAll('[data-comment]')).toHaveLength(0);
  });
});

describe('36: the toolbar', () => {
  const pages = (all: { total: number; loaded: number }, pending: 'more' | null) =>
    mount([reviewed(file(0, 10), [thread('t', 3), thread('u', 4, { resolved: true })], all)], { sites: { site: () => undefined, pending: () => pending, keyAt: () => null } });
  it('counts the open ones of all, those of the files loaded, and of the threads loaded', async () => {
    (await pages({ total: 2, loaded: 2 }, null)).unmount();
    const says = async (...args: Parameters<typeof pages>) => {
      const shown = await pages(...args);
      const text = tool()!.textContent;
      const link = screen.queryByRole('link', { name: 'See all' })?.dataset.combineOpenUrl;
      shown.unmount();
      return [text, link];
    };
    expect(await says({ total: 2, loaded: 2 }, null)).toEqual(['Reviews 1 open of 2', undefined]);
    expect(await says({ total: 38, loaded: 38 }, 'more')).toEqual(['Reviews 1 open in the files loaded', undefined]);
    expect(await says({ total: 214, loaded: 100 }, 'more')).toEqual(['Reviews 100 of 214 loaded', 'https://example.com/pull/12']);
  });

  it('has nothing to say where there are no threads', async () => {
    await mount(files(2, 5));
    expect(tool()).toBeNull();
  });
});

describe('37: what a reviewer writes is only text', () => {
  const hostile = ['<script>window.hit = 1</script><img src="https://example.com/x.png" onerror="window.hit = 1">',
    '![a picture](https://example.com/y.png)', '[run](javascript:window.hit=1)', '[the notes](https://example.com/notes)'].join('\n\n');
  const copy = [{ type: 'copy', value: '/path' }];
  const on = { click: copy, double_click: copy, context_menu: copy, key: { v: copy, Enter: copy } };
  const view = { node: 'list', item: { ...REVIEWED.item, on }, on };

  it('runs nothing, loads nothing, and has a link only for an https address', async () => {
    await mount(one(thread('t', 9, { comments: [said('eve', hostile), said('eve', hostile)] })));
    expect(card('t')!.querySelectorAll('script, img, iframe, [onerror], [href], [src]')).toHaveLength(0);
    expect((window as { hit?: number }).hit).toBeUndefined();
    const links = [...card('t')!.querySelectorAll('.combine-markdown [role="link"]')].map((each) => (each as HTMLElement).dataset.combineOpenUrl);
    // The first is an address in the text the markup is shown as.
    expect(links).toEqual(['https://example.com/x.png', 'https://example.com/notes', 'https://example.com/x.png', 'https://example.com/notes']);
  });

  it('opens a link once through the app, by click and by Enter, and the row does nothing', async () => {
    const send = vi.fn();
    const openUrl = vi.fn(() => Promise.resolve());
    const shown = await mount(one(thread('t', 9, { comments: [said('eve', hostile)] })), { view, interaction: { enabled: () => true, send } as unknown as ViewInteraction });
    const detach = attachRenderedLinks(shown.container, { openUrl });
    const outside = vi.fn();
    shown.container.addEventListener('click', outside);
    const link = within(card('t')!).getByRole('link', { name: 'the notes' });
    // Whatever is selected.
    document.getSelection()!.setBaseAndExtent(lineAt(0, 3)!, 0, lineAt(0, 4)!, 1);
    fireEvent.click(link, { detail: 1 });
    expect(openUrl.mock.calls).toEqual([['https://example.com/notes']]);
    document.getSelection()!.removeAllRanges();
    fireEvent.keyDown(link, { key: 'Enter' });
    expect(openUrl).toHaveBeenCalledTimes(2);
    fireEvent.click(within(card('t')!).getByRole('link', { name: 'Open in browser' }));
    expect(openUrl.mock.calls[2]).toEqual(['https://example.com/pull/12#t']);
    expect(outside).toHaveBeenCalledTimes(2);
    fireEvent.click(card('t')!.querySelector('.combine-markdown')!);
    fireEvent.keyDown(link, { key: 'v' });
    fireEvent.contextMenu(link);
    expect(outside).toHaveBeenCalledTimes(2);
    expect(send).not.toHaveBeenCalled();
    expect(foldButton(0).getAttribute('aria-expanded')).toBe('true');
    detach();
  });

  it('shows a text it can’t render as it was written', async () => {
    const long = `# ${'x'.repeat(1_100_000)}`;
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.matches('[data-plain]:not([data-whole])') ? 400 : 0;
    });
    await mount(one(thread('t', 9, { comments: [said('eve', long)] })));
    const text = () => card('t')!.querySelector<HTMLElement>('[data-plain]')!;
    expect(text().textContent).toBe(long);
    // Cut like any other, with the button to show the rest.
    expect([text().dataset.cut, turn('t')!.textContent]).toEqual(['true', 'Show all']);
    await press('t');
    expect([text().dataset.whole, text().dataset.cut, turn('t')!.textContent]).toEqual(['true', undefined, 'Show less']);
  });
});

it('has its links and buttons among the tab stops of the active file only', async () => {
  const both = (n: number) => reviewed(file(n, 10), [thread(`t${n}`, 3, { comments: [said('a', '[x](https://example.com/x)'), said('b', 'b'), said('c', 'c')] })]);
  await mount([both(0), both(1)]);
  const stops = (id: string) => [...card(id)!.querySelectorAll<HTMLElement>('button, [role="link"]')].map((each) => each.tabIndex);
  expect(stops('t0')).toEqual([0, 0, 0]);
  expect(stops('t1')).toEqual([-1, -1, -1]);
  row(1).focus();
  settle(layout!);
  expect(stops('t1')).toEqual([0, 0, 0]);
});

it('leaves the side of a two-column diff that is selected alone when it is pressed', async () => {
  await mount(one(thread('t', 9)), { width: 1_000 });
  const side = () => document.documentElement.dataset.diffSide;
  fireEvent.mouseDown(lineAt(0, 3)!.querySelector('.combine-view__diff-code[data-side="old"] .combine-view__diff-text')!);
  expect(side()).toBe('old');
  fireEvent.mouseDown(card('t')!.querySelector('.combine-markdown')!);
  expect(side()).toBe('old');
  fireEvent.mouseDown(header(0));
});

it('keeps its age right while it is shown', async () => {
  await mount(one(thread('t', 9, { comments: [said('a', 'x', { created_at: '2026-01-04T03:03:35Z' })] })));
  const age = () => card('t')!.querySelector('time')!.textContent;
  expect(age()).toBe('just now');
  act(() => { vi.advanceTimersByTime(120_000); });
  expect(age()).toBe('2 min ago');
});

it('draws the threads of a diff that is in no list, or not alone in its row', async () => {
  const alone = await mount(one(thread('t', 9), unplaced('u')), { view: REVIEWED.item });
  expect(ids()).toEqual(['u', 't']);
  alone.unmount();
  await mount(one(thread('t', 9)), { view: { node: 'list', item: { node: 'stack', children: [REVIEWED.item, REVIEWED.item] } } });
  expect(ids(viewport())).toEqual(['t', 't']);
});
