import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { type PanelSummary, PanelRequestError, type ResultChanges, type Worktree } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import type { PageAttempts } from '../../src/panels/laterPages';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import {
  IN_SIGHT_MS, LIST_AGAIN_MS, LOOK_AGAIN_MS, MISSING_MAX, type Look, type LookFor, type Resident, kept, matching, newestFirst, nextLook,
  residentsOf, shortFolder,
} from '../../src/panels/WorktreePicker';
import { type ShellThreads, ThreadStore } from '../../src/shell/usePanelThreads';
import { file } from '../support/diffPanel';
import { installIntersectionObserver } from '../support/fakeIntersectionObserver';
import { CHANGES_PANEL, DIFF_KIND, changesAnnouncement, changesPage, changesSummary } from '../support/localChanges';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const SPACE = '/work/app';
const ONE = '/work/app-one';
const TWO = '/private/tmp/app-two';
const NOW = 10 * 3_600_000;
const HOUR = 3_600_000;

const tree = (path: string, over: Partial<Worktree> = {}): Worktree => ({
  path, branch: path.split('/').at(-1)!, commit: '1a2b3c4d5e6f', changedMs: NOW - HOUR, locked: false, own: false, ...over,
});
const OWN = tree(SPACE, { branch: 'main', own: true });
const ALL = [OWN, tree(ONE, { branch: 'feat/one' }), tree(TWO, { branch: null, locked: true, changedMs: NOW - 5 * HOUR })];

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  forgetPanelView(HOST, SPACE, CHANGES_PANEL);
});

/** A Local changes panel made to show `worktree`, with a result of it unless `changes` is null. */
function summaryOf(worktree: string | null, resultId = '10', changes: Partial<ResultChanges> | null = {}): PanelSummary {
  const at = worktree === null ? {} : { worktree };
  const announcement = changes === null ? null : changesAnnouncement(resultId, { ...at, ...changes });
  if (announcement !== null && worktree !== null) {
    announcement.subject = { id: worktree === ONE ? '1111111111111111' : '2222222222222222', label: `local changes in ${worktree}`, worktree };
  }
  const summary = changesSummary(announcement);
  return { ...summary, plugin: { ...summary.plugin!, ...at } };
}

function mount(first: Partial<DataPanelProps> & { summary?: PanelSummary | undefined; port?: MemoryPanelPort } = {}) {
  const port = first.port ?? new MemoryPanelPort();
  let shown = { connected: true, residents: [] as readonly Resident[], summary: summaryOf(null), ...first };
  const pageAttempts = {
    canAuto: () => false, startAuto: () => false, startButton: () => true, isLive: () => true,
    currentFirstPage: () => shown.summary?.plugin?.announcement ?? null,
  } as unknown as PageAttempts;
  const element = () => {
    const { summary, port: _port, ...rest } = shown as typeof shown & { port?: unknown };
    return (
      <DataPanel hostId={HOST} space={SPACE} panelId={CHANGES_PANEL} focused={false} session={1} nativeSession={'7' as DecimalU64}
        port={port} pageAttempts={pageAttempts} settings={{ state: 'loaded', values: new Map(), reason: null }} storedView={null}
        now={() => NOW} entry={{ kind: 'listed', summary: summary! }} {...rest} />
    );
  };
  const rendered = render(element());
  return {
    port,
    unmount: rendered.unmount,
    container: rendered.container,
    show(next: Partial<typeof shown>) {
      shown = { ...shown, ...next };
      rendered.rerender(element());
    },
    async pull(records: JsonObject[]) {
      const resultId = shown.summary!.plugin!.announcement!.resultId;
      const send = await waitFor(() => {
        const found = port.resultSends.find((each) => each.resultId === resultId);
        expect(found).toBeDefined();
        return found!;
      });
      await act(async () => send.resolve(changesPage(SPACE, resultId, records)));
      await act(async () => port.kindSends.at(-1)?.resolve(DIFF_KIND));
    },
  };
}

const button = () => screen.getByRole('button', { name: /^Worktree: / });
const menu = () => screen.queryByRole('dialog', { name: 'Show the changes in' });
const field = () => screen.getByRole<HTMLInputElement>('combobox', { name: 'Find a worktree' });
const rows = () => screen.queryAllByRole('option');
const names = () => rows().map((row) => row.querySelector('.worktree-name')!.textContent);
const row = (name: string) => rows()[names().indexOf(name)]!;
const countOf = (name: string) => row(name).querySelector('.worktree-count')!.textContent;

async function open(panel: ReturnType<typeof mount>, worktrees = ALL, leftOut = 0) {
  fireEvent.click(button());
  await act(async () => panel.port.worktreeLists.at(-1)!.resolve({ worktrees, leftOut }));
}

describe('what the menu says', () => {
  it('names everything before anything is counted, the space first', async () => {
    const panel = mount({ residents: [{ name: 'claude', cwd: '/tmp/app-two/src' }, { name: 'codex', cwd: '/work/app-one' }] });
    expect(button().textContent).toBe("Space's folder");
    fireEvent.click(button());
    expect(menu()!.textContent).toContain('Reading the worktrees…');
    expect(document.activeElement).toBe(field());
    await act(async () => panel.port.worktreeLists[0]!.resolve({ worktrees: ALL, leftOut: 0 }));
    expect(names()).toEqual(['main', 'feat/one', '1a2b3c4 (no branch)']);
    expect(rows().map((each) => each.getAttribute('aria-selected'))).toEqual(['true', 'false', 'false']);
    expect(row('main').textContent).toContain("space's folder");
    expect(row('1a2b3c4 (no branch)').textContent).toContain('locked');
    expect(row('1a2b3c4 (no branch)').textContent).toContain('/tmp/app-two');
    expect(row('1a2b3c4 (no branch)').textContent).toContain('claude');
    expect(row('1a2b3c4 (no branch)').textContent).toContain('5 h ago');
    expect(row('1a2b3c4 (no branch)').title).toContain(TWO);
    expect(row('feat/one').textContent).toContain('codex');
  });

  it('says so when there are no others, and when some were left out', async () => {
    const panel = mount();
    await open(panel, [OWN]);
    expect(menu()!.textContent).toContain('This repository has no other worktrees.');
    fireEvent.click(button());
    await open(panel, ALL, 3);
    expect(menu()!.textContent).toContain("3 older worktrees aren't listed. Type a whole path to show one.");
    fireEvent.change(field(), { target: { value: '/work/old' } });
    expect(names()).toEqual(['Show /work/old']);
    fireEvent.keyDown(field(), { key: 'Enter' });
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual(['/work/old']);
  });

  it('says why nothing could be listed, and offers a way on', async () => {
    const panel = mount({ summary: summaryOf(ONE) });
    fireEvent.click(button());
    await act(async () => panel.port.worktreeLists[0]!.reject(new PanelRequestError('changes_failed', "git here is too old to list worktrees; 2.36 can.")));
    expect(screen.getByRole('alert').textContent).toBe('git here is too old to list worktrees; 2.36 can.');
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(panel.port.worktreeLists).toHaveLength(2);
    await act(async () => panel.port.worktreeLists[1]!.reject(new PanelRequestError('changes_failed', 'no')));
    fireEvent.click(screen.getByRole('button', { name: "Show the space's folder" }));
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual([null]);
  });
});

describe('finding and choosing', () => {
  it('filters by branch, folder and agent, and chooses with the keyboard', async () => {
    const panel = mount({ residents: [{ name: 'claude', cwd: ONE }] });
    await open(panel);
    fireEvent.change(field(), { target: { value: 'TMP two' } });
    expect(names()).toEqual(['1a2b3c4 (no branch)']);
    fireEvent.change(field(), { target: { value: 'claude' } });
    expect(names()).toEqual(['feat/one']);
    fireEvent.change(field(), { target: { value: 'nothing' } });
    expect(menu()!.textContent).toContain('No worktree matches.');
    fireEvent.change(field(), { target: { value: '' } });
    fireEvent.keyDown(field(), { key: 'ArrowDown' });
    expect(field().getAttribute('aria-activedescendant')).toBe(row('feat/one').id);
    fireEvent.keyDown(field(), { key: 'Enter' });
    expect(panel.port.worktreeChoices).toMatchObject([{ panel: CHANGES_PANEL, space: SPACE, path: ONE }]);
    expect(countOf('feat/one')).toBe('opening…');
    // A second press sends nothing.
    fireEvent.click(row('main'));
    expect(panel.port.worktreeChoices).toHaveLength(1);
    await act(async () => panel.port.worktreeChoices[0]!.resolve());
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(button());
  });

  it('goes back to the space with no path, and leaves what is shown alone', async () => {
    const panel = mount({ summary: summaryOf(ONE) });
    await open(panel);
    fireEvent.click(row('feat/one'));
    expect(menu()).toBeNull();
    expect(panel.port.worktreeChoices).toEqual([]);
    await open(panel);
    fireEvent.click(row('main'));
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual([null]);
  });

  it('keeps the menu open over a refusal and lists again', async () => {
    const panel = mount();
    await open(panel);
    fireEvent.click(row('feat/one'));
    await act(async () => panel.port.worktreeChoices[0]!.reject(new PanelRequestError('changes_failed', 'This worktree is gone. Choose another one.')));
    expect(screen.getByRole('alert').textContent).toBe('This worktree is gone. Choose another one.');
    expect(panel.port.worktreeLists).toHaveLength(2);
    await act(async () => panel.port.worktreeLists[1]!.resolve({ worktrees: [OWN, ALL[2]!], leftOut: 0 }));
    expect(countOf('feat/one')).toBe('gone');
    fireEvent.click(row('feat/one'));
    expect(panel.port.worktreeChoices).toHaveLength(1);
  });

  it('closes on Escape, on a press elsewhere, and beside the base menu', async () => {
    const panel = mount();
    await open(panel);
    fireEvent.keyDown(field(), { key: 'Escape' });
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(button());
    await open(panel);
    fireEvent.pointerDown(document.body);
    expect(menu()).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /^Compared with/ }));
    expect(screen.getByRole('menu', { name: 'Compare with' })).toBeDefined();
    fireEvent.click(button());
    expect(screen.queryByRole('menu', { name: 'Compare with' })).toBeNull();
    expect(menu()).not.toBeNull();
    fireEvent.pointerDown(screen.getByRole('button', { name: /^Compared with/ }));
    expect(menu()).toBeNull();
  });
});

describe('counting', () => {
  const looks = (panel: ReturnType<typeof mount>) => panel.port.worktreeCounts.map(({ path, files }) => (files ? path : `${path} time`));
  const answer = async (panel: ReturnType<typeof mount>, files: number | null, changedMs: number | null = NOW - 60_000) => {
    await act(async () => panel.port.worktreeCounts.at(-1)!.resolve({ type: 'count', files, changedMs }));
  };
  const sight = async (io: ReturnType<typeof installIntersectionObserver>, from: number, to: number) => {
    rows().forEach((each, at) => io.sample(each, at >= from && at < to ? 1 : 0));
    await act(async () => io.frame());
    await act(async () => vi.advanceTimersByTime(IN_SIGHT_MS));
  };

  it('one at a time, and dims those without changes', async () => {
    const panel = mount();
    await open(panel);
    // The space's folder comes last: it is on top whatever its time.
    expect(looks(panel)).toEqual([ONE]);
    await answer(panel, 0);
    await act(async () => panel.port.worktreeCounts.at(-1)!.resolve({ type: 'problem', code: 'changes_failed', message: 'git took too long.' }));
    expect(looks(panel)).toEqual([ONE, TWO, SPACE]);
    await answer(panel, 1);
    expect([countOf('main'), countOf('feat/one'), countOf('1a2b3c4 (no branch)')]).toEqual(['1 file', 'no changes', '—']);
    expect(rows().map((each) => each.dataset.clean)).toEqual([undefined, 'true', undefined]);
    expect(row('1a2b3c4 (no branch)').querySelector('.worktree-count')!.getAttribute('title')).toBe('git took too long.');
    expect(row('main').textContent).toContain('1 min ago');
    expect(looks(panel)).toHaveLength(3);
  });

  it('finds the one being edited though git\'s own files are old, and puts it on top', async () => {
    vi.useFakeTimers();
    const io = installIntersectionObserver();
    const panel = mount({ residents: [{ name: 'claude', cwd: '/w/12/src' }] });
    const many = [OWN, ...Array.from({ length: 15 }, (_, i) => tree(`/w/${i}`, { changedMs: NOW - (i + 2) * HOUR }))];
    fireEvent.click(button());
    await act(async () => panel.port.worktreeLists[0]!.resolve({ worktrees: many, leftOut: 0 }));
    await sight(io, 0, 3);
    // Where an agent is comes first, and needs no count while it is out of sight.
    expect(looks(panel)).toEqual(['/w/12 time']);
    expect(menu()!.textContent).toContain('Looking for the newest changes: 0 of 16');
    await answer(panel, null);
    expect(names().slice(0, 3)).toEqual(['main', '12', '0']);
    expect(row('12').textContent).toContain('1 min ago');
    expect(menu()!.textContent).toContain('1 of 16');
    // One in sight has its turn after three for the order, and then the order goes on.
    for (let i = 0; i < 6; i += 1) await answer(panel, 1, NOW - 9 * HOUR);
    expect(looks(panel).slice(1)).toEqual(['/w/0', '/w/1', SPACE, '/w/2 time', '/w/3 time', '/w/4 time', '/w/5 time']);
    for (let i = 0; i < 14; i += 1) await answer(panel, 1, NOW - 9 * HOUR);
    expect(new Set(looks(panel).map((each) => each?.split(' ')[0])).size).toBe(16);
    expect(menu()!.textContent).not.toContain('Looking for');
  });

  it('leaves the rows in place once the pointer moves over them, or something is typed', async () => {
    const start = async () => {
      const panel = mount();
      await open(panel, [OWN, tree('/w/a', { changedMs: 3 }), tree('/w/b', { changedMs: 2 }), tree('/w/c', { changedMs: 1 })]);
      await answer(panel, 0, 3);
      return panel;
    };
    let panel = await start();
    const list = screen.getByRole('listbox');
    // Told again of the same place, as a browser does when rows move under a pointer at rest.
    for (let i = 0; i < 2; i += 1) fireEvent.pointerMove(list, { clientX: 5, clientY: 5 });
    await answer(panel, 1, 9);
    expect(names()).toEqual(['main', 'b', 'a', 'c']);
    fireEvent.pointerMove(list, { clientX: 5, clientY: 6 });
    await answer(panel, 1, 20);
    expect(names()).toEqual(['main', 'b', 'a', 'c']);
    expect(countOf('c')).toBe('1 file');
    panel.unmount();
    for (const turn of [
      () => fireEvent.keyDown(field(), { key: 'ArrowDown' }),
      () => fireEvent.change(field(), { target: { value: '/w/' } }),
      () => fireEvent.pointerDown(screen.getByRole('listbox')),
      () => {
        Object.defineProperty(screen.getByRole('listbox'), 'scrollTop', { value: 20, configurable: true });
        fireEvent.scroll(screen.getByRole('listbox'));
      },
    ]) {
      panel = await start();
      turn();
      await answer(panel, 1, 9);
      expect(names().filter((name) => name !== 'main')).toEqual(['a', 'b', 'c']);
      panel.unmount();
    }
  });

  it('looks again at those in sight, so an edit shows without a commit', async () => {
    vi.useFakeTimers();
    const panel = mount();
    await open(panel, [OWN]);
    await answer(panel, 0);
    expect(countOf('main')).toBe('no changes');
    await act(async () => vi.advanceTimersByTime(LOOK_AGAIN_MS - 1));
    expect(looks(panel)).toHaveLength(1);
    await act(async () => vi.advanceTimersByTime(1));
    expect(looks(panel)).toHaveLength(2);
    expect(countOf('main')).toBe('no changes');
    await answer(panel, 2, NOW);
    expect(countOf('main')).toBe('2 files');
  });

  it('gets to every row though the ones in sight are always due again', async () => {
    vi.useFakeTimers();
    const io = installIntersectionObserver();
    const panel = mount();
    const many = [OWN, ...Array.from({ length: 199 }, (_, i) => tree(`/w/${i}`))];
    fireEvent.click(button());
    await act(async () => panel.port.worktreeLists[0]!.resolve({ worktrees: many, leftOut: 0 }));
    fireEvent.pointerDown(screen.getByRole('listbox'));
    await sight(io, 0, 4);
    for (let i = 0; i < 40; i += 1) {
      await act(async () => vi.advanceTimersByTime(4_000));
      await answer(panel, 1);
    }
    const asked = looks(panel).slice(0, 40);
    const others = asked.filter((each) => each?.endsWith(' time'));
    expect(new Set(others).size).toBeGreaterThanOrEqual(9);
    // Those in sight still have most of the turns.
    expect(others.length).toBeLessThanOrEqual(12);
  });

  it('only those in sight, and gives up one scrolled away', async () => {
    vi.useFakeTimers();
    const io = installIntersectionObserver();
    const panel = mount();
    const many = [OWN, ...Array.from({ length: 35 }, (_, i) => tree(`/w/${String(i).padStart(2, '0')}`))];
    fireEvent.click(button());
    await act(async () => panel.port.worktreeLists[0]!.resolve({ worktrees: many, leftOut: 0 }));
    expect(rows()).toHaveLength(36);
    expect(looks(panel)).toEqual([]);
    fireEvent.pointerDown(screen.getByRole('listbox'));
    await sight(io, 0, 3);
    expect(looks(panel)).toEqual([SPACE]);
    await sight(io, 20, 23);
    // The host stops the one before for this one.
    expect(looks(panel)).toEqual([SPACE, '/w/19']);
    await act(async () => panel.port.worktreeCounts[0]!.resolve({ type: 'stopped' }));
    for (let i = 0; i < 3; i += 1) await answer(panel, i);
    // Every fourth is for the time of another.
    expect(looks(panel)).toEqual([SPACE, '/w/19', '/w/20', '/w/00 time', '/w/21']);
    await sight(io, 0, 1);
    await answer(panel, null);
    expect(looks(panel).slice(5)).toContain(SPACE);
  });

  it('stops one that nobody sees any more when nothing takes its place', async () => {
    vi.useFakeTimers();
    const io = installIntersectionObserver();
    const panel = mount();
    fireEvent.click(button());
    await act(async () => panel.port.worktreeLists[0]!.resolve({ worktrees: ALL, leftOut: 0 }));
    await sight(io, 0, 3);
    expect(looks(panel)).toEqual([ONE]);
    fireEvent.change(field(), { target: { value: 'nothing like it' } });
    expect(looks(panel)).toEqual([ONE, 'null time']);
    fireEvent.change(field(), { target: { value: '' } });
    for (let i = 0; i < 2; i += 1) await answer(panel, 1);
    fireEvent.change(field(), { target: { value: 'app-one' } });
    await answer(panel, 1);
    const before = looks(panel).length;
    await act(async () => vi.advanceTimersByTime(LOOK_AGAIN_MS));
    expect(looks(panel).slice(before)).toEqual([ONE]);
    // Scrolled off, with nothing else in sight.
    rows().forEach((each) => io.sample(each, 0));
    await act(async () => io.frame());
    await act(async () => vi.advanceTimersByTime(IN_SIGHT_MS));
    expect(looks(panel).slice(before)).toEqual([ONE, 'null time']);
  });

  it('asks once more for a row that came back, however late the first answer is', async () => {
    vi.useFakeTimers();
    const io = installIntersectionObserver();
    const panel = mount();
    fireEvent.click(button());
    await act(async () => panel.port.worktreeLists[0]!.resolve({ worktrees: ALL, leftOut: 0 }));
    fireEvent.pointerDown(screen.getByRole('listbox'));
    await sight(io, 0, 1);
    await sight(io, 1, 2);
    await sight(io, 0, 1);
    expect(looks(panel)).toEqual([SPACE, ONE, SPACE]);
    for (const at of [0, 1]) await act(async () => panel.port.worktreeCounts[at]!.resolve({ type: 'stopped' }));
    expect(looks(panel)).toHaveLength(3);
    // Stopped by the host itself: not at once again.
    await act(async () => panel.port.worktreeCounts[2]!.resolve({ type: 'stopped' }));
    expect(looks(panel).filter((each) => each === SPACE)).toHaveLength(2);
  });

  it('stops with the menu, whatever closes it', async () => {
    const panel = mount();
    await open(panel);
    fireEvent.click(button());
    expect(panel.port.worktreeCounts.map(({ path }) => path)).toEqual([ONE, null]);
    await open(panel);
    panel.unmount();
    expect(panel.port.worktreeCounts.map(({ path }) => path)).toEqual([ONE, null, ONE, null]);
  });
});

describe('while the menu is open', () => {
  it('offers a new worktree, marks a gone one and follows a branch, with every row in its place', async () => {
    vi.useFakeTimers();
    const panel = mount();
    await open(panel);
    await act(async () => panel.port.worktreeCounts[0]!.resolve({ type: 'count', files: 2, changedMs: null }));
    fireEvent.pointerDown(screen.getByRole('listbox'));
    await act(async () => vi.advanceTimersByTime(LIST_AGAIN_MS));
    expect(panel.port.worktreeLists).toHaveLength(2);
    const next = [OWN, tree('/work/new', { branch: 'new' }), tree(ONE, { branch: 'feat/renamed' })];
    await act(async () => panel.port.worktreeLists[1]!.resolve({ worktrees: next, leftOut: 0 }));
    expect(names()).toEqual(['main', 'feat/renamed', '1a2b3c4 (no branch)']);
    expect(countOf('1a2b3c4 (no branch)')).toBe('gone');
    expect(countOf('feat/renamed')).toBe('2 files');
    fireEvent.click(screen.getByRole('button', { name: 'Show 1 new worktree' }));
    expect(names()).toEqual(['main', 'new', 'feat/renamed', '1a2b3c4 (no branch)']);
    // A list that fails keeps the one there.
    await act(async () => vi.advanceTimersByTime(LIST_AGAIN_MS));
    await act(async () => panel.port.worktreeLists[2]!.reject(new Error('busy')));
    expect(menu()!.textContent).toContain('This list may be out of date: busy');
    expect(rows()).toHaveLength(4);
  });

  it('leaves one that fell off a cut list to be chosen, under the same ID wherever it stands', async () => {
    vi.useFakeTimers();
    const panel = mount();
    await open(panel);
    const id = row('feat/one').id;
    await act(async () => vi.advanceTimersByTime(LIST_AGAIN_MS));
    const next = [OWN, tree('/work/new', { changedMs: NOW })];
    await act(async () => panel.port.worktreeLists[1]!.resolve({ worktrees: next, leftOut: 2 }));
    expect(names()).toEqual(['main', 'new', 'feat/one', '1a2b3c4 (no branch)']);
    expect(row('feat/one').id).toBe(id);
    expect(id).not.toMatch(/\s/);
    expect(rows().map((each) => each.querySelector('.worktree-count')!.textContent)).not.toContain('gone');
    expect(row('feat/one').textContent).toContain('not listed');
    fireEvent.click(row('feat/one'));
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual([ONE]);
  });

  it('says how many the list left out, also with some of them still here', async () => {
    vi.useFakeTimers();
    const panel = mount();
    await open(panel);
    await act(async () => vi.advanceTimersByTime(LIST_AGAIN_MS));
    await act(async () => panel.port.worktreeLists[1]!.resolve({ worktrees: [OWN], leftOut: 3 }));
    expect(names()).toEqual(['main', 'feat/one', '1a2b3c4 (no branch)']);
    expect(menu()!.textContent).toContain("3 older worktrees aren't listed.");
  });

  it('takes a new worktree in at its place while the rows still move', async () => {
    vi.useFakeTimers();
    const panel = mount();
    await open(panel);
    await act(async () => vi.advanceTimersByTime(LIST_AGAIN_MS));
    await act(async () => panel.port.worktreeLists[1]!.resolve({ worktrees: [...ALL, tree('/work/new', { changedMs: NOW })], leftOut: 0 }));
    expect(names()).toEqual(['main', 'new', 'feat/one', '1a2b3c4 (no branch)']);
    expect(screen.queryByRole('button', { name: /^Show 1 new/ })).toBeNull();
  });

  it('closes when the connection is lost, and opens again after', async () => {
    const panel = mount();
    await open(panel);
    panel.show({ connected: false });
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(button());
    expect(button().getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(button());
    expect(menu()).toBeNull();
    panel.show({ connected: true });
    await open(panel);
    expect(names()).toHaveLength(3);
  });

  it('follows a choice made in another window', async () => {
    const panel = mount();
    await open(panel);
    panel.show({ summary: summaryOf(ONE, '11', { branch: 'feat/one' }) });
    expect(row('feat/one').getAttribute('aria-selected')).toBe('true');
    expect(button().textContent).toBe('feat/one');
  });
});

describe('a panel whose worktree is gone', () => {
  const gone = () => {
    const summary = summaryOf(ONE, '10', null);
    return { ...summary, state: 'failed', error: { code: 'changes_failed', message: 'This worktree is gone. Choose another one.' } } as PanelSummary;
  };

  it('says so, names it still, and offers the others', async () => {
    const panel = mount({ summary: gone() });
    expect(screen.getByRole('alert').textContent).toContain('This worktree is gone. Choose another one.');
    expect(button().textContent).toBe('app-one');
    await open(panel, [OWN, ALL[2]!]);
    expect(menu()!.textContent).toContain('app-one, shown now, is gone. Choose another one.');
    fireEvent.click(row('1a2b3c4 (no branch)'));
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual([TWO]);
  });

  it('does not call one gone that the list may have by another name', async () => {
    const panel = mount({ summary: summaryOf('/tmp/app-two', '10', null) });
    await open(panel);
    expect(menu()!.textContent).not.toContain('is gone');
    expect(menu()!.textContent).not.toContain("isn't among those listed");
    fireEvent.click(row('1a2b3c4 (no branch)'));
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual([TWO]);
  });

  it('shows it again once it is made again', async () => {
    const panel = mount({ summary: gone() });
    await open(panel, [OWN]);
    panel.show({ summary: summaryOf(ONE, '12', { branch: 'again' }) });
    await panel.pull([file(1, 5)]);
    expect(button().textContent).toBe('again');
    expect(panel.container.textContent).toContain('file-1.ts');
  });
});

describe('what belongs to a worktree', () => {
  const marks = () => screen.getAllByRole('button', { name: 'Viewed' }).map((mark) => mark.getAttribute('aria-pressed'));

  it('keeps the viewed marks of each', async () => {
    const panel = mount();
    await panel.pull([file(1, 5)]);
    fireEvent.click(screen.getByRole('button', { name: 'Viewed' }));
    expect(marks()).toEqual(['true']);
    panel.show({ summary: summaryOf(ONE, '11') });
    await panel.pull([file(1, 5)]);
    expect(marks()).toEqual(['false']);
    panel.show({ summary: summaryOf(null, '12') });
    await panel.pull([file(1, 5)]);
    expect(marks()).toEqual(['true']);
  });

  it('shows nothing of the folder before while the new one is read', async () => {
    const panel = mount();
    await panel.pull([file(1, 5)]);
    expect(panel.container.textContent).toContain('file-1.ts');
    panel.show({ summary: summaryOf(ONE, '10', null) });
    expect(panel.container.querySelector('.data-panel-page')!.textContent).not.toContain('file-1.ts');
  });

  it('shows nothing of the folder before when the new result comes at once', async () => {
    const panel = mount();
    await panel.pull([file(1, 5)]);
    expect(panel.container.textContent).toContain('file-1.ts');
    panel.show({ summary: summaryOf(ONE, '11', { branch: 'feat/one' }) });
    expect(panel.container.querySelector('.data-panel-page')!.textContent).not.toContain('file-1.ts');
    await panel.pull([file(2, 5)]);
    expect(panel.container.textContent).toContain('file-2.ts');
    // Another result of the same folder leaves the one before until it is drawn.
    panel.show({ summary: summaryOf(ONE, '12', { branch: 'feat/one' }) });
    expect(panel.container.textContent).toContain('file-2.ts');
    panel.show({ summary: summaryOf(null, '13') });
    expect(panel.container.querySelector('.data-panel-page')!.textContent).not.toContain('file-2.ts');
  });

  it('names in a request the one in view, and the chosen one before anything is', async () => {
    const port = new MemoryPanelPort();
    const store = new ThreadStore(port);
    const session = { connectionNumber: '1' as DecimalU64, instance: 'core-a' };
    const threads = { store, space: () => ({ terminals: [], agents: [], session, instance: 'core-a', lastAgent: null }) } as ShellThreads;
    const ask = async () => {
      const space = { hostId: HOST, path: SPACE };
      act(() => {
        store.setDraft(space, CHANGES_PANEL, 'why?');
        void store.send(space, CHANGES_PANEL, null, session);
      });
      const { request, resolve } = port.threadRequests.at(-1)!;
      await act(async () => resolve('5' as DecimalU64));
      return request.worktree;
    };
    const panel = mount({ port, threads, summary: summaryOf(ONE, '10', null) });
    expect(await ask()).toBe(ONE);
    panel.show({ summary: summaryOf(null, '11') });
    await panel.pull([file(1, 5)]);
    expect(await ask()).toBeUndefined();
    panel.show({ summary: summaryOf(TWO, '12') });
    await panel.pull([file(1, 5)]);
    expect(await ask()).toBe(TWO);
  });
});

describe('two worktrees whose paths differ in /private only', () => {
  const TWIN = '/tmp/app-two';
  const both = [OWN, tree(TWO, { branch: 'real' }), tree(TWIN, { branch: 'twin' })];

  it('are two, and only the one shown is marked', async () => {
    const panel = mount({ summary: summaryOf(TWIN) });
    await open(panel, both);
    const marked = rows().filter((each) => each.getAttribute('aria-selected') === 'true');
    expect(marked.map((each) => each.querySelector('.worktree-name')!.textContent)).toEqual(['twin']);
    fireEvent.click(row('real'));
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual([TWO]);
  });

  it('are two also when the list has only the other', async () => {
    const panel = mount({ summary: summaryOf(TWIN) });
    await open(panel, [OWN, tree(TWO, { branch: 'real' })]);
    expect(row('real').getAttribute('aria-selected')).toBe('false');
    fireEvent.click(row('real'));
    expect(panel.port.worktreeChoices.map(({ path }) => path)).toEqual([TWO]);
  });
});

describe('the parts', () => {
  it('puts a terminal in the innermost worktree its folder is in', () => {
    const nested = tree(`${SPACE}/.trees/x`);
    const people = residentsOf([OWN, nested, tree(ONE)], [
      { name: 'a', cwd: `${SPACE}/src` }, { name: 'b', cwd: `${SPACE}/.trees/x/src` }, { name: 'c', cwd: '/work/app-one-more' }, { name: 'd', cwd: '' },
    ]);
    expect([...people]).toEqual([[SPACE, ['a']], [nested.path, ['b']]]);
    expect(matching([OWN, nested], people, 'b x')).toEqual([nested]);
  });

  it('shortens a folder to its end', () => {
    expect(shortFolder('/private/tmp/x')).toBe('/tmp/x');
    expect(shortFolder(`/Users/someone/projects/company/${'a'.repeat(12)}/feature-two`)).toBe('…/aaaaaaaaaaaa/feature-two');
    expect(shortFolder(`/w/${'a'.repeat(90)}`)).toHaveLength(44);
  });

  it('chooses what to look at next', () => {
    const [a, b, c] = ['/a', '/b', '/c'].map((path, i) => tree(path, { changedMs: 10 - i })) as [Worktree, Worktree, Worktree];
    const look = (at: number, over: Partial<Look> = {}): Look => ({ files: 1, problem: null, changedMs: 1, asked: true, at, ...over });
    const base: LookFor = {
      rows: [a, b, c], looks: new Map(), inSight: new Set(['/b']), people: new Map([['/c', ['claude']]]),
      still: false, filtered: false, passed: 0, now: 0,
    };
    expect(nextLook(base)).toEqual({ path: '/c', files: false });
    expect(nextLook({ ...base, still: true })).toEqual({ path: '/b', files: true });
    expect(nextLook({ ...base, still: true, passed: 3 })).toEqual({ path: '/c', files: false });
    expect(nextLook({ ...base, passed: 3 })).toEqual({ path: '/b', files: true });
    const some = new Map([['/c', look(0)]]);
    expect(nextLook({ ...base, looks: some })).toEqual({ path: '/a', files: false });
    expect(nextLook({ ...base, looks: some, filtered: true })).toEqual({ path: '/b', files: true });
    const all = new Map([['/a', look(0)], ['/b', look(5, { files: null, asked: false })], ['/c', look(0)]]);
    expect(nextLook({ ...base, looks: all })).toEqual({ path: '/b', files: true });
    all.set('/b', look(5));
    expect(nextLook({ ...base, looks: all, now: LOOK_AGAIN_MS })).toBeNull();
    expect(nextLook({ ...base, looks: all, now: LOOK_AGAIN_MS + 5 })).toEqual({ path: '/b', files: true });
    expect(nextLook({ ...base, rows: [{ ...b, gone: true }] })).toBeNull();
    expect(newestFirst([a, OWN, c], new Map([['/c', look(0, { changedMs: NOW * 2 })]])).map(({ path }) => path)).toEqual([SPACE, '/c', '/a']);
  });

  it('keeps every row in its place', () => {
    const [own, one, two] = [OWN, tree(ONE), tree(TWO)];
    const next = kept([own, one], [own, two], 0);
    expect(next.rows).toEqual([own, { ...one, gone: true }]);
    expect(next.fresh).toEqual([two]);
    expect(kept(next.rows, [own, one], 0).rows).toEqual([own, one]);
  });

  it('calls one that a cut list left out not listed, and keeps few of them', () => {
    const one = tree(ONE);
    const cut = kept([OWN, one], [OWN], 1).rows;
    expect(cut).toEqual([OWN, { ...one, unlisted: true }]);
    expect(kept(cut, [OWN], 0).rows).toEqual([OWN, { ...one, gone: true }]);
    let rows: Worktree[] = [OWN];
    for (let turn = 0; turn < 5; turn += 1) {
      const next = kept(rows, [OWN, ...Array.from({ length: 199 }, (_, i) => tree(`/w/${turn}/${i}`))], 900);
      rows = [...next.rows, ...next.fresh];
      expect(rows.length).toBeLessThanOrEqual(200 + MISSING_MAX);
    }
  });
});
