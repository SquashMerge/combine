import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import type { DiffAnchor, PanelThread } from '../../src/model/panelThreads';
import type { PanelSummary, ResultAnnouncement, ScalarValue } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { App } from '../../src/shell/App';
import { sameDiff } from '../../src/shell/usePanelThreads';
import {
  type Layout, file, files, foldButton, isOpen, layOut, lineAt, offsetOf, read, row, settle,
} from '../support/diffPanel';
import { fakeXtermFactory } from '../support/fakeXterm';
import {
  CHANGES, CHANGES_PANEL, DIFF_KIND, changesAnnouncement, changesPage, changesSubject, changesSummary,
} from '../support/localChanges';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { agent, HOST_A, host, snapshot, space, terminal } from '../support/snapshots';

const PATH = '/src/alpha';
const NATIVE = '7' as DecimalU64;

const layoutOf = (panels: string[], revision = '1'): LayoutSnapshot => ({
  space: PATH, layoutRevision: revision as DecimalU64, readOnly: false, error: null, dropped: null,
  tabs: oneTab({ type: 'tile', id: 'left', panels, active: panels[0] ?? null }),
});

const saved = (): ClientState => ({
  ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '1' as DecimalU64 },
  spaces: { [PATH]: emptySpaceState(PATH) },
});

let sized: Layout;
beforeEach(() => { sized = layOut(); });
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST_A, PATH, CHANGES_PANEL);
});

async function mount(panels: string[]) {
  const port = new MemoryPanelPort();
  const layouts = new MemoryLayoutPort();
  let request = '0' as DecimalU64;
  layouts.onWatch = (_host, _space, id) => { request = id; };
  render(<App port={new MemoryHostsPort(snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH, [
    terminal('term-1', 'codex', 'codex', 'running', agent('working')),
  ])], { id: 'herdr-core', instance: 'core-a' })]))}
    clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, saved()]]))} layoutPort={layouts} panelPort={port}
    terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory} />);
  await waitFor(() => expect(layouts.calls.filter((call) => call.kind === 'watch')).toHaveLength(1));
  act(() => layouts.push(HOST_A, layoutOf(panels)));
  const list = (entries: PanelSummary[]) => act(() => port.emit({
    kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request,
    list: { space: PATH, panels: entries, closedPanels: [], skipped: [], error: null },
  }));
  const settings = (base?: ScalarValue) => act(() => port.emitSpacePlugins(HOST_A, {
    space: PATH, plugins: [], skipped: [],
    settings: { state: 'loaded', values: new Map(base === undefined ? [] : [['git.base', base]]), reason: null },
  }));
  /** The daemon read the folder again and announces the result. */
  const publish = async (announcement: ResultAnnouncement, records: JsonObject[]) => {
    list([changesSummary(announcement)]);
    const sent = () => port.resultSends.find((send) => send.resultId === announcement.resultId);
    await waitFor(() => expect(sent()).toBeDefined());
    await act(async () => sent()!.resolve(changesPage(PATH, announcement.resultId, records)));
    if (port.kindSends.length === 1) await act(async () => port.kindSends[0]!.resolve(DIFF_KIND));
    settle(sized);
  };
  const push = (thread: PanelThread) => act(() => port.emit({
    kind: 'thread', nativeSession: NATIVE, hostId: HOST_A, space: PATH, panel: CHANGES_PANEL, thread,
  }));
  return { port, layouts, list, settings, publish, push };
}

const viewedButton = (index: number) => within(row(index)).getByRole('button', { name: 'Viewed' });
const isViewed = (index: number) => viewedButton(index).getAttribute('aria-pressed') === 'true';
const base = () => screen.getByRole('button', { name: /^Compared with/ });

it('it opens from the picker', async () => {
  const app = await mount([]);
  app.list([]);
  app.settings();
  fireEvent.click(screen.getByRole('button', { name: 'Add panel' }));
  fireEvent.click(document.querySelector('[data-chooser-option="plugin"]')!, { detail: 1 });
  fireEvent.click(screen.getByRole('button', { name: /^Local changes/ }), { detail: 1 });
  expect(screen.queryByRole('textbox')).toBeNull();
  expect(app.port.creates).toMatchObject([
    { hostId: HOST_A, space: PATH, plugin: 'combine@1/changes', params: {}, title: 'Local changes', tile: 'left' },
  ]);
  await act(async () => app.port.creates[0]!.resolve(CHANGES_PANEL));
  act(() => app.layouts.push(HOST_A, layoutOf([CHANGES_PANEL], '2')));
  await app.publish(changesAnnouncement('10'), files(2, 5));
  expect(base().textContent).toBe('Compared with origin/main');
  expect(row(1)).not.toBeNull();
});

it('the base comes from the space\'s settings and is saved to them', async () => {
  const app = await mount([CHANGES_PANEL]);
  await app.publish(changesAnnouncement('10', { base: 'release/2' }), files(2, 5));
  expect(base().getAttribute('aria-disabled')).toBe('true');
  app.settings('release/2');
  expect(base().getAttribute('aria-disabled')).toBeNull();
  fireEvent.click(base());
  fireEvent.click(screen.getByRole('menuitemradio', { name: /Last commit/ }));
  expect(app.port.saves).toMatchObject([
    { hostId: HOST_A, space: PATH, key: 'git.base', value: 'HEAD', expected: 'release/2' },
  ]);
  await act(async () => app.port.saves[0]!.resolve({ approved: true }));
  app.settings('HEAD');
  expect(base().textContent).toBe('Compared with the last commit');
});

it('a save keeps my place', async () => {
  const app = await mount([CHANGES_PANEL]);
  app.settings();
  await app.publish(changesAnnouncement('10'), files(5));
  fireEvent.click(foldButton(0));
  settle(sized);
  for (const index of [1, 2]) {
    fireEvent.click(viewedButton(index));
    settle(sized);
  }
  expect([isViewed(1), isViewed(2)]).toEqual([true, true]);
  read(sized, 3, 42);
  base().focus();

  // The agent saves the second viewed file, and a merge starts.
  await app.publish(changesAnnouncement('20', { doing: 'merge', conflicts: 1 }), [
    file(0), file(1), file(2, 100, 'a1a1a1a..c2c2c2c'), file(3), file(4),
  ]);
  expect(screen.getByText(/Merge under way, 1 conflict/)).toBeTruthy();
  expect(offsetOf(lineAt(3, 42))).toBe(28);
  expect(document.activeElement).toBe(base());
  read(sized, 3, 1);
  expect([isOpen(0), isOpen(1), isOpen(3)]).toEqual([false, false, true]);
  expect([isViewed(1), isViewed(2)]).toEqual([true, false]);
});

const SUBJECT = changesSubject(CHANGES);
const field = () => screen.getByTestId('thread-text') as HTMLTextAreaElement;
const click = async (element: HTMLElement) => { await act(async () => { fireEvent.click(element, { detail: 1 }); }); };

/** Picks line `n` of one side of a file by its line number. */
async function pick(fileAt: number, side: 'old' | 'new', n: number) {
  const numbers = row(fileAt).querySelector(`.combine-view__diff-row[data-${side}-line="${n}"]`)!
    .querySelectorAll<HTMLElement>('.combine-view__diff-num');
  const cell = numbers[side === 'old' ? 0 : numbers.length - 1]!;
  const clientY = cell.closest('.combine-view__diff-row')!.getBoundingClientRect().top + 9;
  await act(async () => {
    fireEvent.mouseDown(cell, { button: 0, buttons: 1, clientY });
    fireEvent.mouseUp(cell, { button: 0 });
    fireEvent.click(cell, { detail: 1 });
  });
}

it('local lines take comments', async () => {
  const app = await mount([CHANGES_PANEL]);
  app.settings();
  const added = { path: 'src/new.ts', patch: 'index 0000000..c3c3c3c 100644\n@@ -0,0 +1,2 @@\n+one\n+two\n' };
  await app.publish(changesAnnouncement('10'), [file(0, 8), added]);

  const comment = async (fileAt: number, side: 'old' | 'new', n: number) => {
    await pick(fileAt, side, n);
    fireEvent.change(field(), { target: { value: `about ${side} ${n}` } });
    await click(screen.getByRole('button', { name: 'Add comment' }));
    await act(async () => app.port.threadDrafts.at(-1)!.resolve(String(app.port.threadDrafts.length) as DecimalU64));
  };
  await comment(1, 'new', 2);
  await comment(0, 'new', 5);
  await comment(0, 'old', 5);

  expect(app.port.threadDrafts.map((call) => call.draft.anchor)).toMatchObject([
    { path: 'src/new.ts', side: 'new', start: 2, blob: 'c3c3c3c', subject: SUBJECT },
    { path: 'src/file-0.ts', side: 'new', start: 5, blob: 'b1b1b1b', subject: SUBJECT },
    { path: 'src/file-0.ts', side: 'old', start: 5, blob: 'a1a1a1a', subject: SUBJECT },
  ]);
  expect(SUBJECT.label).toBe('local changes since origin/main (1a2b3c4)');
});

it('selected words have no button and no marks, which are for Markdown and diagrams', async () => {
  const app = await mount([CHANGES_PANEL]);
  app.settings();
  await app.publish(changesAnnouncement('10'), [file(0, 8)]);
  act(() => {
    document.getSelection()!.selectAllChildren(row(0).querySelector('.combine-view__diff-row[data-new-line="3"]')!);
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(document.getSelection()!.toString()).toContain('line 3');
  expect(document.querySelector('[class^="panel-comments"]')).toBeNull();
  act(() => { document.getSelection()!.removeAllRanges(); });
});

it('comments follow a changing folder', async () => {
  const app = await mount([CHANGES_PANEL]);
  app.settings();
  const first = file(0, 8);
  const other = file(1, 8);
  await app.publish(changesAnnouncement('10'), [first, other]);
  const anchor: DiffAnchor = {
    type: 'diff', path: first.path, side: 'new', section: 0, start: 3, end: 3, blob: 'b1b1b1b',
    lines: [{ text: 'line 3', changed: false, cut: false }], subject: SUBJECT, lost: false,
  };
  app.push({
    agent: null, hold: null, otherApp: null, requests: [],
    drafts: [{ id: '1' as DecimalU64, text: 'Why?', anchor, createdMs: 1, updatedMs: 1 }],
  });
  const card = () => document.querySelector('[data-comment="1"]');
  /** Where a send would say the draft's lines are now. */
  const place = async () => {
    await click(screen.getByRole('button', { name: /^Send 1/ }));
    const sent = app.port.threadActions.at(-1)!;
    await act(async () => sent.resolve());
    return sent.action.type === 'send_drafts' ? sent.action.drafts[0]!.place : null;
  };
  await click(screen.getByRole('button', { name: 'Show requests' }));
  expect(card()).not.toBeNull();

  // Two lines more above it, in a new blob.
  const lines = first.patch.split('\n').slice(2);
  const moved = ['index a1a1a1a..c2c2c2c 100644', '@@ -1,8 +1,10 @@', '+top', '+top too', ...lines].join('\n');
  await app.publish(changesAnnouncement('20'), [{ ...first, patch: moved }, other]);
  expect(await place()).toMatchObject({ type: 'at', start: 5, end: 5 });

  // The line itself changes.
  const edited = first.patch.replace(' line 3', '+line three').replace('a1a1a1a..b1b1b1b', 'a1a1a1a..d4d4d4d');
  await app.publish(changesAnnouncement('30'), [{ ...first, patch: edited }, other]);
  expect(await place()).toEqual({ type: 'lost' });
  expect(screen.getAllByText('Outdated').length).toBeGreaterThan(0);
  expect(screen.getAllByText(/line 3/).length).toBeGreaterThan(0);

  // The file goes back to the base's.
  await app.publish(changesAnnouncement('40'), [other]);
  expect(screen.getByText(/This file is no longer in the diff/)).toBeTruthy();

  // Another base: the same subject, so the draft is still here.
  await app.publish(changesAnnouncement('50', { base: 'HEAD' }), [first, other]);
  expect(card()).not.toBeNull();
  expect(await place()).toMatchObject({ type: 'at', start: 3 });

  // The folder changes under an open box.
  await pick(1, 'new', 2);
  fireEvent.change(field(), { target: { value: 'still typing' } });
  const box = field();
  await app.publish(changesAnnouncement('60'), [first, file(1, 8, 'a1a1a1a..e5e5e5e')]);
  expect(field()).toBe(box);
  expect(box.value).toBe('still typing');
  expect(document.activeElement).toBe(box);
});

it('188: all fields of a changed file, by Cmd+I and from the palette', async () => {
  vi.stubGlobal('navigator', Object.create(navigator, { platform: { value: 'MacIntel' } }));
  const app = await mount([CHANGES_PANEL]);
  app.settings();
  await app.publish(changesAnnouncement('10'), files(2, 5));
  const press = (key: string, more = {}) => fireEvent.keyDown(document.activeElement!, { key, ...more });
  const sheet = () => screen.queryByTestId('record-sheet');
  act(() => row(1).focus());
  press('i', { metaKey: true });
  expect([sheet()!.getAttribute('aria-label'), document.activeElement]).toEqual(['src/file-1.ts', row(1)]);
  press('Escape');
  // The bar is in the panel but about no file, and its base and terminals keep the key.
  act(() => base().focus());
  press('i', { metaKey: true });
  const terminal = document.querySelector<HTMLElement>('[data-terminal-id], .terminal-entry')!;
  fireEvent.keyDown(terminal, { key: 'i', metaKey: true });
  expect(sheet()).toBeNull();

  act(() => row(1).focus());
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'all fields' } });
  press('Enter');
  expect([screen.queryByRole('combobox'), sheet()!.getAttribute('aria-label'), document.activeElement]).toEqual([null, 'src/file-1.ts', row(1)]);
  press('Escape');

  // The palette can't know that nothing is left to show.
  await app.publish(changesAnnouncement('20'), []);
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'all fields' } });
  press('Enter');
  expect(sheet()).toBeNull();
  expect(screen.getByText('The panel has no record to show more of now.')).toBeTruthy();
});

describe('after a commit', () => {
  const first = file(0, 8);
  /** The commit has the line, and its text is now on another one, which is new. */
  const edited = { ...first, patch: 'index b1b1b1b..f6f6f6f 100644\n@@ -40,2 +40,3 @@\n above\n+line 3\n below\n' };
  const COMMITTED = { base: 'HEAD', commit: 'c0c0c0c5e6f1a2b3c4d5e6f1a2b3c4d5e6f1a2b3' };
  const BEFORE = { base: 'HEAD' };
  const anchor: DiffAnchor = {
    type: 'diff', path: first.path, side: 'new', section: 0, start: 3, end: 3, blob: 'b1b1b1b',
    lines: [{ text: 'line 3', changed: false, cut: false }], subject: changesSubject({ ...CHANGES, ...BEFORE }), lost: false,
  };
  const request = (id: string, over: Partial<PanelThread['requests'][number]> = {}): PanelThread['requests'][number] => ({
    id: id as DecimalU64, origin: 'user', reached: true, phase: 'open', progress: null, createdMs: 1, updatedMs: 1, anchor,
    messages: [{ from: 'user', text: `sent ${id}`, atMs: 1, queuedMs: 1, delivery: 'sent' }], ...over,
  });
  const card = (id: string) => document.querySelector(`[data-comment="${id}"]`);
  const listed = (id: string) => document.querySelector(`.request-list [data-request="${id}"]`)!;

  it('a comment in any state is outdated, and is back on its line with its base', async () => {
    const app = await mount([CHANGES_PANEL]);
    app.settings('HEAD');
    await app.publish(changesAnnouncement('10', BEFORE), [first]);
    app.push({
      agent: { terminal: 'term-1' as TermId, app: 'codex' }, hold: null, otherApp: null,
      drafts: [{ id: '1' as DecimalU64, text: 'Why?', anchor, createdMs: 1, updatedMs: 1 }],
      requests: [request('2'), request('3', { phase: 'waiting', messages: [
        ...request('3').messages, { from: 'agent', text: 'Which?', atMs: 2, kind: 'question', by: null },
      ] }), request('4', { phase: 'done' })],
    });
    await click(screen.getByRole('button', { name: 'Show requests' }));
    const there = () => ['1', '2', '3', '4'].map((id) => card(id)?.textContent.includes('Outdated'));
    expect(there()).toEqual([false, false, false, false]);

    await app.publish(changesAnnouncement('20', COMMITTED), [edited]);
    // A finished one is only in the list then.
    expect(there()).toEqual([true, true, true, undefined]);
    for (const id of ['1', '2', '3', '4']) {
      expect(listed(id).textContent).toContain('new line 3');
      expect(listed(id).textContent).toContain('Outdated');
      expect(listed(id).querySelector('.request-diff, [class*="quote"]')?.textContent).toContain('line 3');
    }
    await click(screen.getByRole('button', { name: /^Send 1/ }));
    const sent = app.port.threadActions.at(-1)!;
    expect(sent.action).toMatchObject({ type: 'send_drafts', drafts: [{ id: '1', place: { type: 'lost' } }] });
    await act(async () => sent.resolve());

    await app.publish(changesAnnouncement('30', BEFORE), [{ ...first, patch: first.patch.replace('b1b1b1b', 'e5e5e5e') }]);
    expect(there()).toEqual([false, false, false, false]);
  });

  it('a new base with the same files is told apart too', async () => {
    const app = await mount([CHANGES_PANEL]);
    app.settings('HEAD');
    app.push({ agent: null, hold: null, otherApp: null, requests: [],
      drafts: [{ id: '1' as DecimalU64, text: 'Why?', anchor, createdMs: 1, updatedMs: 1 }] });
    await app.publish(changesAnnouncement('10', BEFORE), [edited]);
    await click(screen.getByRole('button', { name: 'Show requests' }));
    expect(listed('1').textContent).not.toContain('Outdated');
    await app.publish(changesAnnouncement('20', COMMITTED), [edited]);
    expect(listed('1').textContent).toContain('Outdated');
  });

  it('the same files compared with another base are another diff', () => {
    const drawn = { files: [], subject: SUBJECT, complete: true };
    expect(sameDiff(drawn, { ...drawn, subject: { ...SUBJECT } })).toBe(true);
    expect(sameDiff(drawn, { ...drawn, subject: changesSubject({ ...CHANGES, ...COMMITTED }) })).toBe(false);
  });

  it.each(['send', 'close'])('a comment being written keeps its words and is on no line: %s', async (then) => {
    const app = await mount([CHANGES_PANEL]);
    app.settings('HEAD');
    await app.publish(changesAnnouncement('10', BEFORE), [first]);
    const line = row(0).querySelector<HTMLElement>('.combine-view__diff-row[data-new-line="3"]')!;
    act(() => line.focus());
    await act(async () => { fireEvent.keyDown(line, { key: 'c' }); });
    fireEvent.change(field(), { target: { value: 'Why?' } });
    expect(document.querySelector('[data-picked]')).not.toBeNull();
    const box = field();
    await app.publish(changesAnnouncement('20', COMMITTED), [edited]);
    expect(field()).toBe(box);
    expect(box.value).toBe('Why?');
    expect(document.activeElement).toBe(box);
    expect(document.querySelector('[data-picked]')).toBeNull();

    if (then === 'close') {
      app.list([changesSummary(changesAnnouncement('20', COMMITTED), { lifetime: 'scratch' })]);
      fireEvent.click(screen.getByRole('button', { name: 'Close panel Local changes' }), { detail: 1 });
      expect(screen.getByRole('alertdialog').textContent).toMatch(/1 comment/);
      return;
    }
    await click(screen.getByRole('button', { name: 'Add comment' }));
    const { draft, resolve } = app.port.threadDrafts[0]!;
    expect(draft).toMatchObject({ text: 'Why?', anchor });
    await act(async () => resolve('1' as DecimalU64));
    // Not to the line that only has the same text.
    expect(document.activeElement).toBe(row(0));
    app.push({ agent: null, hold: null, otherApp: null, requests: [],
      drafts: [{ id: '1' as DecimalU64, text: 'Why?', anchor, createdMs: 1, updatedMs: 1 }] });
    expect(card('1')!.textContent).toContain('Outdated');
  });
});
