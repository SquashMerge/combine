import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import type { DiffAnchor, PanelDraft, PanelThread } from '../../src/model/panelThreads';
import type { PanelContent, PanelResultContent, PanelSummary } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import '../../src/renderers/records/render';
import { locate } from '../../src/renderers/view/diffComments';
import { App } from '../../src/shell/App';
import { file, type FileRecord, files, layOut, lineAt, row, settle } from '../support/diffPanel';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { reviewed, REVIEWED, thread, unplaced } from '../support/reviewThreads';
import { agent, HOST_A, host, snapshot, space, terminal } from '../support/snapshots';

// Counted: the list of comments looks for one where its path is there twice.
vi.mock('../../src/renderers/view/diffComments', async (original) => {
  const actual = await original<typeof import('../../src/renderers/view/diffComments')>();
  return { ...actual, locate: vi.fn(actual.locate) };
});

const PATH = '/src/alpha';
const HASH = 'ab'.repeat(32);
const KIND = {
  record: { type: 'object', properties: { path: { type: 'string' } } }, paging: { mode: 'append', key: '/path' },
  view: REVIEWED,
} satisfies JsonObject;
const SUBJECT = { id: 'pr/1', label: 'acme/widgets#1' };

let layout: ReturnType<typeof layOut>;

function summary(id: string, resultId: string, subject = SUBJECT): PanelSummary {
  return {
    id, title: id, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null,
    createdBy: null, lifetime: 'persistent',
    plugin: {
      reference: 'a@1/list', kind: { id: 'a/list', hash: HASH }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null },
      announcement: {
        resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 2, errors: 0,
        recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true, subject,
      },
    },
  };
}

class Daemon extends MemoryPanelPort {
  records: FileRecord[] = files(3, 30);
  /** A cursor says there are pages still to load. */
  more = false;
  /** What the diff is of. */
  subject = SUBJECT;
  lifetime: PanelSummary['lifetime'] = 'persistent';
  kind: JsonObject = KIND;

  override fetchResult(_host: HostId, spacePath: string, panel: string, resultId: DecimalU64): Promise<PanelResultContent> {
    return Promise.resolve({
      space: spacePath, panel, resultId, descriptorHash: 'descriptor', kindHash: HASH,
      descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
      result: parseResult({
        records: this.records, page: { next_cursor: this.more ? 'next' : null, truncated: false },
      })!,
      appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    });
  }

  override fetchKind(): Promise<JsonObject> {
    return Promise.resolve(this.kind);
  }
}

const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0]! });
const TABS = [{ id: 'main', name: 'Main', root: tile('t1', ['rec', 'other']) }, { id: 'lt-1', name: 'Review', root: tile('t2', ['spare']) }];

const flush = async () => {
  for (let i = 0; i < 6; i += 1) await act(async () => { await vi.advanceTimersByTimeAsync(0); });
};

async function mount({ records = files(3, 30), more = false, lifetime = 'persistent' as PanelSummary['lifetime'], kind = KIND as JsonObject } = {}) {
  layout = layOut();
  const daemon = new Daemon();
  daemon.records = records;
  daemon.more = more;
  daemon.lifetime = lifetime;
  daemon.kind = kind;
  daemon.autoAnswer((panel): PanelContent => ({
    space: PATH, id: panel, revision: '1' as DecimalU64, renderer: 'records', source: '', state: 'validated',
    error: null, descriptor: parseDescriptor({ record_type: 'combine/row@1', columns: [] })!, result: parseResult({ records: [] })!,
  }));
  const layouts = new MemoryLayoutPort();
  layouts.onWatch = (_host, _space, request) => { daemon.watchRequest = request; };
  const hosts = new MemoryHostsPort(snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH, [terminal('term-1', 'codex', 'codex', 'running', agent('working'))])],
    { id: 'herdr-core', instance: 'core-a' })]));
  const state: ClientState = {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: { [PATH]: emptySpaceState(PATH) },
  };
  render(
    <App terminalPort={new MemoryTerminalPort()} port={hosts}
      clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, state]]))} layoutPort={layouts}
      panelPort={daemon} newTileId={() => 't-new'} />,
  );
  await flush();
  let revision = 0;
  let resultId = 10;
  const app = {
    daemon, hosts,
    async layout(tabs = TABS) {
      revision += 1;
      act(() => layouts.push(HOST_A, {
        space: PATH, layoutRevision: String(revision) as DecimalU64, tabs, readOnly: false, error: null, dropped: null,
      }));
      await flush();
    },
    async list() {
      act(() => daemon.emit({
        kind: 'list', nativeSession: daemon.nativeSession, hostId: HOST_A, request: daemon.watchRequest,
        list: {
          space: PATH, panels: ['rec', 'other', 'spare'].map((id) => ({ ...summary(id, String(resultId), daemon.subject), lifetime: daemon.lifetime })),
          closedPanels: [], skipped: [], error: null,
        },
      }));
      await flush();
      settle(layout);
      await flush();
    },
    /** A newer result in place, with these files. */
    async refresh(next: FileRecord[]) {
      resultId += 1;
      daemon.records = next;
      await app.list();
    },
    async push(thread: PanelThread, panel = 'rec') {
      act(() => daemon.emit({
        kind: 'thread', nativeSession: daemon.nativeSession, hostId: HOST_A, space: PATH, panel, thread,
      }));
      await flush();
    },
  };
  await app.layout();
  await app.list();
  return app;
}

const numberOf = (line: number, file = 0) =>
  [...lineAt(file, line)!.querySelectorAll<HTMLElement>('.combine-view__diff-num')].at(-1)!;
async function pick(line: number, init: MouseEventInit = {}) {
  const cell = numberOf(line);
  const clientY = cell.closest('.combine-view__diff-row')!.getBoundingClientRect().top + 9;
  fireEvent.mouseDown(cell, { button: 0, buttons: 1, clientY, ...init });
  fireEvent.mouseUp(cell, { button: 0, ...init });
  fireEvent.click(cell, { detail: 1, ...init });
  await flush();
}
const field = () => screen.getByTestId('thread-text') as HTMLTextAreaElement;
const box = () => screen.queryByTestId('thread-text');
const type = (text: string) => fireEvent.change(field(), { target: { value: text } });
const escape = async () => { fireEvent.keyDown(field(), { key: 'Escape' }); await flush(); };
const click = async (element: HTMLElement) => { fireEvent.click(element, { detail: 1 }); await flush(); };
const resolve = async (run: () => void) => { await act(async () => { run(); }); await flush(); };

const anchor = (path: string, over: Partial<DiffAnchor> = {}): DiffAnchor => ({
  type: 'diff', path, side: 'new', section: 0, start: 2, end: 2, blob: 'b1b1b1b',
  lines: [{ text: 'line 2', changed: false, cut: false }], subject: SUBJECT, lost: false, ...over,
});
const drafts = (...anchors: DiffAnchor[]): PanelThread => ({
  agent: { terminal: 'term-1' as TermId, app: 'codex' }, hold: null, otherApp: null, requests: [],
  drafts: anchors.map((each, at): PanelDraft => ({
    id: String(at + 1) as DecimalU64, text: `draft ${at + 1}`, anchor: each, createdMs: 1, updatedMs: 1,
  })),
});

/** The places a send of every draft of this diff named. */
async function sentPlaces(app: Awaited<ReturnType<typeof mount>>) {
  await click(screen.getByRole('button', { name: /^Send \d/ }));
  const action = app.daemon.threadActions.at(-1)!.action;
  await resolve(() => app.daemon.threadActions.at(-1)!.resolve());
  return action.type === 'send_drafts' ? action.drafts.map((draft) => draft.place.type) : [];
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const id of ['rec', 'other', 'spare']) forgetPanelView(HOST_A, PATH, id);
});

describe('comments on a diff in the window', () => {
  it('31: picking a line opens the box on it, and a Shift-click keeps its text and takes the range', async () => {
    const app = await mount();
    await pick(3);
    expect(screen.getByText('src/file-0.ts, new line 3')).toBeTruthy();
    expect(document.activeElement).toBe(field());
    type('Why?');
    await pick(6, { shiftKey: true });
    expect(screen.getByText('src/file-0.ts, new lines 3–6')).toBeTruthy();
    expect(field().value).toBe('Why?');
    expect(app.daemon.threadDrafts).toHaveLength(0);
    await click(screen.getByRole('button', { name: 'Add comment' }));
    expect(app.daemon.threadDrafts[0]!.draft).toMatchObject({
      panel: 'rec', text: 'Why?', anchor: { path: 'src/file-0.ts', start: 3, end: 6, subject: SUBJECT },
    });
  });

  it('looks for a comment among files of one path once, not at each letter typed', async () => {
    // Unpaged: a key of the path would take the two for one.
    const app = await mount({ records: [file(0, 30), file(1, 30), file(0, 30, 'c1c1c1c..d1d1d1d')], kind: { record: KIND.record, view: KIND.view } });
    vi.mocked(locate).mockClear();
    await app.push(drafts(anchor('src/file-0.ts', { blob: 'd1d1d1d' }), anchor('src/file-1.ts')));
    await click(screen.getByRole('button', { name: 'Show requests' }));
    await pick(3);
    type('W');
    const looked = vi.mocked(locate).mock.calls.length;
    for (const text of ['Wh', 'Why', 'Why?']) type(text);
    expect([looked, vi.mocked(locate).mock.calls.length]).toEqual([1, 1]);
  });

  it('25: a panel tab switched with text in the box saves it as a draft', async () => {
    const app = await mount();
    await pick(3);
    type('Later');
    await click(screen.getByRole('tab', { name: 'other' }));
    expect(app.daemon.threadDrafts.map((call) => call.draft.text)).toEqual(['Later']);
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
    await click(screen.getByRole('tab', { name: 'rec' }));
    expect(box()).toBeNull();
  });

  it('35: a closed box gives the focus back to the row of the file a pointer picked on', async () => {
    await mount();
    await pick(3);
    await escape();
    expect(box()).toBeNull();
    expect(document.activeElement).toBe(row(0));
  });

  it('35: a closed box gives the focus back to the line a key picked, or the row once it is gone', async () => {
    const app = await mount();
    const press = async () => {
      const line = lineAt(0, 3)!;
      act(() => line.focus());
      fireEvent.keyDown(line, { key: 'c' });
      await flush();
    };
    await press();
    await escape();
    expect(document.activeElement).toBe(lineAt(0, 3));
    await press();
    await app.refresh(files(3, 30).map((file) => ({ ...file, patch: '' })));
    await escape();
    expect(document.activeElement).toBe(row(0));
  });

  it('36: an offline host takes no pick', async () => {
    const app = await mount();
    act(() => app.hosts.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
    act(() => app.daemon.emit({ kind: 'disconnected', nativeSession: app.daemon.nativeSession, hostId: HOST_A }));
    await flush();
    await pick(3);
    fireEvent.keyDown(row(0), { key: 'c' });
    await flush();
    expect(box()).toBeNull();
  });

  it('28a: drafts of another pull request and of files not loaded yet are sent unchecked, a gone one lost', async () => {
    const app = await mount({ more: true });
    await app.push(drafts(anchor('src/file-0.ts'), anchor('src/later.ts')));
    expect(await sentPlaces(app)).toEqual(['at', 'unchecked']);
    app.daemon.more = false;
    await app.refresh(files(3, 30));
    expect(await sentPlaces(app)).toEqual(['at', 'lost']);
    await app.push(drafts(anchor('src/file-0.ts', { subject: { id: 'pr/11', label: 'acme/widgets#11' } })));
    await click(screen.getByRole('button', { name: 'Show requests' }));
    expect(screen.getByText('acme/widgets#11')).toBeTruthy();
    await click(screen.getByRole('button', { name: /^Send 1/ }));
    expect(app.daemon.threadActions.at(-1)!.action).toMatchObject({ drafts: [{ id: '1', place: { type: 'unchecked' } }] });
  });

  it('28a: once the diff gave way to an empty panel, a draft is sent unchecked', async () => {
    const app = await mount();
    await app.push(drafts(anchor('src/file-0.ts')));
    await app.refresh([]);
    expect(await sentPlaces(app)).toEqual(['unchecked']);
  });

  it('29: a push while the user types elsewhere moves no focus and opens nothing', async () => {
    const app = await mount();
    const elsewhere = document.createElement('textarea');
    document.body.append(elsewhere);
    act(() => elsewhere.focus());
    const list = screen.getByTestId('view-list');
    list.scrollTop = 40;
    await app.push(drafts(anchor('src/file-0.ts')));
    expect(document.activeElement).toBe(elsewhere);
    expect(list.scrollTop).toBe(40);
    expect(box()).toBeNull();
    expect(screen.getByRole('button', { name: 'Show requests' }).getAttribute('aria-expanded')).toBe('false');
    expect(within(screen.getByTestId('thread-summary')).getByRole('status').textContent).toBe('1 comment not sent');
    elsewhere.remove();
  });

  it('51: a layout tab switched with text in the box keeps it as a draft and takes no focus', async () => {
    const app = await mount();
    await pick(3);
    type('Kept');
    const review = within(screen.getByRole('tablist', { name: 'Tabs of this space' })).getByRole('tab', { name: 'Review' });
    act(() => review.focus());
    await click(review);
    expect(app.daemon.threadDrafts.map((call) => call.draft)).toMatchObject([
      { panel: 'rec', text: 'Kept', anchor: { start: 3 } },
    ]);
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
    expect(document.activeElement?.closest('[role="tabpanel"], .tile')?.querySelector('[data-testid="thread-text"]') ?? null)
      .toBeNull();
  });

  it('51: a layout tab closed with text in the box keeps it as a draft', async () => {
    const app = await mount();
    await pick(3);
    type('Kept');
    await app.layout([TABS[1]!]);
    expect(app.daemon.threadDrafts.map((call) => call.draft.text)).toEqual(['Kept']);
  });

  const sent = (id: string, at: DiffAnchor, over: Partial<PanelThread['requests'][number]> = {}): PanelThread['requests'][number] => ({
    id: id as DecimalU64, origin: 'user', reached: true, phase: 'open', progress: null, createdMs: 1, updatedMs: 1, anchor: at,
    messages: [{ from: 'user', text: `sent ${id}`, atMs: 1, queuedMs: 1, delivery: 'sent' }], ...over,
  });
  const cards = () => [...document.querySelectorAll<HTMLElement>('[data-comment]')].map((each) => each.dataset.comment);
  const listRow = (id: string) => document.querySelector<HTMLElement>(`.request-list [data-request="${id}"]`)!;

  it('39: a sent comment on a review thread says whose it is, on its card and in the list', async () => {
    const about = { url: 'https://git.example/r1', said: [{ author: 'alice', text: 'Why?', cut: false }], left: 0 };
    const app = await mount();
    await app.push({ ...drafts(anchor('src/file-0.ts')), requests: [sent('7', anchor('src/file-0.ts', { about }))] });
    const card = (id: string) => document.querySelector(`[data-comment="${id}"]`)!;
    expect(card('7').textContent).toContain("About alice's comment");
    expect(card('1').textContent).not.toContain('About');
    await click(screen.getByRole('button', { name: 'Show requests' }));
    expect(listRow('7').textContent).toContain("About alice's comment");
    await click(within(listRow('1')).getByRole('button', { name: 'Edit' }));
    expect(screen.queryAllByText("About alice's comment")).toHaveLength(2);
  });

  describe('a review thread', () => {
    const under = (id: string) => [...document.querySelector(`[data-thread="${id}"]`)!.parentElement!.children]
      .map((each) => (each as HTMLElement).dataset.thread ?? (each as HTMLElement).dataset.comment);
    const address = (id: string) =>
      within(document.querySelector<HTMLElement>(`[data-thread="${id}"]`)!).getByRole('button', { name: 'Address this' });
    const on = (...threads: Parameters<typeof reviewed>[1]) => [reviewed(file(0, 30), threads), ...files(3, 30).slice(1)];

    it('39: is handed over from its card, and the comment is under it once it is sent', async () => {
      const app = await mount({ records: on(thread('t', 9, { start: 7 }), thread('u', 9)) });
      await app.push(drafts(anchor('src/file-0.ts', { start: 9, end: 9, lines: [{ text: 'line 9', changed: false, cut: false }] })));
      // A click just after a card came is meant for what was there before.
      await click(address('t'));
      expect(box()).toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(500); });
      await click(address('t'));
      expect(document.activeElement).toBe(field());
      expect([field().value, field().selectionStart, field().selectionEnd]).toEqual(['Address this comment.', 0, 21]);
      expect(screen.getByText('src/file-0.ts, new lines 7–9')).toBeTruthy();
      expect(screen.getByText("About alice's comment")).toBeTruthy();
      await click(screen.getByRole('button', { name: 'Send now' }));
      const { draft } = app.daemon.threadDrafts[0]!;
      expect(draft).toMatchObject({ text: 'Address this comment.', anchor: {
        path: 'src/file-0.ts', start: 7, end: 9, blob: 'b1b1b1b', subject: SUBJECT,
        about: { url: 'https://example.com/pull/12#t', said: [{ author: 'alice', text: 'Words of t.', cut: false }], left: 0 },
      } });
      await resolve(() => app.daemon.threadDrafts[0]!.resolve('7' as DecimalU64));
      expect(app.daemon.threadActions.at(-1)!.action).toMatchObject({ type: 'send_drafts', drafts: [{ id: '7' }] });
      await resolve(() => app.daemon.threadActions.at(-1)!.resolve());
      await app.push({ ...drafts(anchor('src/file-0.ts', { start: 9, end: 9, lines: [{ text: 'line 9', changed: false, cut: false }] })),
        requests: [sent('7', draft.anchor as DiffAnchor)] });
      expect(under('t')).toEqual(['t', '7', 'u', '1']);
      expect(document.querySelector('[data-comment="7"]')!.textContent).toContain("About alice's comment");
      // Again, which is another comment.
      await act(async () => { await vi.advanceTimersByTimeAsync(500); });
      await click(address('t'));
      expect(field().value).toBe('Address this comment.');
      // Left as it is, it was never written.
      const saves = app.daemon.threadDrafts.length;
      await escape();
      expect([box(), app.daemon.threadDrafts.length]).toEqual([null, saves]);
    });

    it('41: one whose line is gone is handed over with the lines it was written on', async () => {
      const app = await mount({ records: on(unplaced('t', { outdated: true,
        was: { start: 40, end: 41, lines: [{ text: 'gone', changed: false, cut: false }, { text: 'too', changed: true, cut: false }] } })) });
      await app.push(drafts());
      await click(address('t'));
      type('Do it');
      await escape();
      const at = app.daemon.threadDrafts[0]!.draft.anchor as DiffAnchor;
      expect(at).toMatchObject({ start: 40, end: 41, blob: null, lines: [{ text: 'gone' }, { text: 'too' }] });
      await resolve(() => app.daemon.threadDrafts[0]!.resolve('7' as DecimalU64));
      const [draft] = drafts(at).drafts;
      await app.push({ ...drafts(), drafts: [{ ...draft!, id: '7' as DecimalU64 }] });
      expect(under('t')).toEqual(['t', '7']);
      expect(document.querySelector('[data-comment="7"]')!.textContent).toContain('Outdated');
      expect(await sentPlaces(app)).toEqual(['lost']);
    });

    it('41a: a range is cut to what is in the diff, and its last line is always in the quote', async () => {
      const app = await mount({ records: on(thread('u', 24, { start: 2, was: { ...thread('u', 24, { start: 5 }).was!, start: 2 } })) });
      await click(address('u'));
      type('Do it');
      await escape();
      const at = app.daemon.threadDrafts[0]!.draft.anchor as DiffAnchor;
      expect([at.start, at.end, at.lines.length, at.lines.at(-1)!.text]).toEqual([5, 24, 20, 'line 24']);
    });

    it('42: text on other lines is kept as a draft first', async () => {
      const app = await mount({ records: on(thread('t', 9)) });
      await pick(3);
      type('Not done');
      await click(address('t'));
      expect(app.daemon.threadDrafts.map(({ draft }) => [draft.text, (draft.anchor as DiffAnchor).start])).toEqual([['Not done', 3]]);
      await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
      expect([field().value, screen.queryByText('src/file-0.ts, new line 9') !== null]).toEqual(['Address this comment.', true]);
    });

    it('43: the comment stays when the thread is gone, and there is no way to it then', async () => {
      const app = await mount({ records: on(thread('t', 20)) });
      const about = { url: 'https://example.com/pull/12#t', said: [{ author: 'alice', text: 'Why?', cut: false }], left: 0 };
      await app.push({ ...drafts(), requests: [sent('7', anchor('src/file-0.ts', { about }))] });
      await click(screen.getByRole('button', { name: 'Show requests' }));
      const ways = () => screen.queryAllByRole('button', { name: "About alice's comment" });
      expect(ways()).toHaveLength(2);
      const way = within(listRow('7')).getByRole('button', { name: "About alice's comment" });
      await click(way);
      expect(document.activeElement).toBe(way);
      await app.refresh(on(thread('t', 20, { resolved: true })));
      expect(ways()).toHaveLength(2);
      await app.refresh(files(3, 30));
      expect(ways()).toHaveLength(0);
      expect(cards()).toEqual(['7']);
      expect(screen.getAllByText("About alice's comment")).toHaveLength(2);
    });

    it('gives the focus back to its button when a key pressed it, and is not offered offline', async () => {
      const app = await mount({ records: on(thread('t', 9)) });
      act(() => address('t').focus());
      fireEvent.click(address('t'), { detail: 0 });
      await flush();
      expect(document.activeElement).toBe(field());
      type('');
      await escape();
      await flush();
      expect(document.activeElement).toBe(address('t'));
      act(() => app.hosts.push(snapshot([host('mac', HOST_A, { kind: 'reconnecting', attempt: 1 }, [space(HOST_A, PATH, [])])], '9')));
      await flush();
      expect(screen.queryByRole('button', { name: 'Address this' })).toBeNull();
    });
  });

  it('43: the list goes to a comment’s lines and keeps the focus, and says why it can’t', async () => {
    const app = await mount({ records: files(6, 100) });
    const far = anchor('src/file-4.ts', { start: 60, end: 60, lines: [{ text: 'line 60', changed: false, cut: false }] });
    await app.push(drafts(far, anchor('src/nowhere.ts')));
    await click(screen.getByRole('button', { name: 'Show requests' }));
    const go = within(listRow('1')).getByRole('button', { name: 'src/file-4.ts, new line 60' });
    expect(lineAt(4, 60)?.getBoundingClientRect().top).not.toBe(64);
    await click(go);
    await flush();
    settle(layout);
    expect(lineAt(4, 60)!.getBoundingClientRect().top).toBe(64);
    expect(document.activeElement).toBe(go);
    expect(listRow('2').textContent).toContain('This file is no longer in the diff');
    expect(listRow('2').querySelector('.request-place button')).toBeNull();
    app.daemon.more = true;
    await app.refresh(files(6, 100));
    expect(listRow('2').textContent).toContain("This file isn't loaded yet");
  });

  it('41: a card sends, opens the box on its question and shows its row in the list', async () => {
    const app = await mount();
    const question = sent('9', anchor('src/file-0.ts'), { phase: 'waiting', messages: [
      { from: 'user', text: 'Why?', atMs: 1, queuedMs: 1, delivery: 'sent' },
      { from: 'agent', text: 'Which one?', atMs: 2, kind: 'question', by: { terminal: 'term-1' as TermId, app: 'codex' } },
    ] });
    await app.push({ ...drafts(anchor('src/file-0.ts')), requests: [question] });
    expect(cards()).toEqual(['1', '9']);
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    const card = (id: string) => within(document.querySelector<HTMLElement>(`[data-comment="${id}"]`)!);
    await click(card('9').getByRole('button', { name: 'Answer' }));
    expect(document.activeElement).toBe(field());
    await escape();
    await click(card('1').getByText(/^Send to /));
    expect(app.daemon.threadActions.at(-1)!.action).toMatchObject({ type: 'send_drafts', drafts: [{ id: '1', place: { type: 'at', start: 2, end: 2 } }] });
    await resolve(() => app.daemon.threadActions.at(-1)!.resolve());
    const said = card('9').getByText('codex: Which one?');
    Object.defineProperty(said, 'scrollHeight', { value: 200 });
    settle(layout);
    await flush();
    await click(card('9').getByRole('button', { name: 'Show all' }));
    expect(listRow('9')).not.toBeNull();
  });

  it('29: an answer moves no focus, and is announced by the line under the panel alone', async () => {
    const app = await mount();
    const at = anchor('src/file-0.ts');
    await app.push({ ...drafts(), requests: [sent('9', at)] });
    act(() => lineAt(0, 6)!.focus());
    await app.push({ ...drafts(), requests: [sent('9', at, { phase: 'waiting' })] });
    expect(document.activeElement).toBe(lineAt(0, 6));
    expect(box()).toBeNull();
    expect(document.querySelector('[data-comment]')!.closest('[aria-live], [role="status"]')).toBeNull();
  });

  it('47: a refresh keeps the text and caret of the open box, and marks its lines where they are now', async () => {
    const app = await mount();
    await pick(3);
    type('Why this?');
    field().setSelectionRange(3, 5);
    const before = field();
    const [first, ...rest] = files(3, 30);
    const lines = first!.patch.split('\n');
    // Two lines more above it, in a new blob.
    const moved = ['index a1a1a1a..c2c2c2c 100644', '@@ -1,30 +1,32 @@', '+top', '+top too', ...lines.slice(2)].join('\n');
    await app.refresh([{ ...first!, patch: moved }, ...rest]);
    expect(field()).toBe(before);
    expect([field().value, field().selectionStart, field().selectionEnd]).toEqual(['Why this?', 3, 5]);
    expect(document.activeElement).toBe(field());
    const marked = [...document.querySelectorAll('.combine-view__diff-row')]
      .filter((each) => each.querySelector('[data-picked]') !== null).map((each) => (each as HTMLElement).dataset.newLine);
    expect(marked).toEqual(['5']);
  });

  it('48: the cards of a pull request go with it and come back, and another has none of them', async () => {
    const app = await mount();
    await app.push(drafts(anchor('src/file-0.ts')));
    expect(cards()).toEqual(['1']);
    app.daemon.subject = { id: 'pr/2', label: 'acme/widgets#2' };
    await app.refresh(files(3, 30));
    expect(cards()).toEqual([]);
    expect(document.querySelector('.combine-view__diff-commented')).toBeNull();
    app.daemon.subject = SUBJECT;
    await app.refresh(files(3, 30));
    expect(cards()).toEqual(['1']);
  });
});

describe('closing a panel with a comment in the box', () => {
  type App_ = Awaited<ReturnType<typeof mount>>;
  const ask = async (confirm: string) => {
    await click(screen.getByRole('button', { name: 'Close panel rec' }));
    const question = screen.getByRole('alertdialog');
    const said = question.textContent;
    await click(within(question).getByRole('button', { name: confirm }));
    return said;
  };
  const closes = (app: App_) => app.daemon.actions.filter((action) => action.kind === 'close');
  /** The daemon takes the panel out of its list and the layout. */
  async function gone(app: App_, closed: boolean) {
    act(() => app.daemon.emit({
      kind: 'list', nativeSession: app.daemon.nativeSession, hostId: HOST_A, request: null,
      list: {
        space: PATH, panels: ['other', 'spare'].map((id) => summary(id, '10')), skipped: [], error: null,
        closedPanels: closed ? [{ id: 'rec', title: 'rec', renderer: 'records' }] : [],
      },
    }));
    await flush();
    await app.layout([{ id: 'main', name: 'Main', root: tile('t1', ['other']) }, TABS[1]!]);
  }
  async function write() {
    const app = await mount();
    await pick(3);
    type('Why?');
    return app;
  }

  it('a persistent one stores the comment first, once', async () => {
    const app = await write();
    await ask('Close');
    expect(app.daemon.threadDrafts.map((call) => call.draft)).toMatchObject([{ panel: 'rec', text: 'Why?' }]);
    expect(closes(app)).toHaveLength(0);
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
    expect(closes(app)).toHaveLength(1);
    await resolve(() => closes(app)[0]!.resolve());
    await gone(app, true);
    expect(app.daemon.threadDrafts).toHaveLength(1);
    expect(box()).toBeNull();
  });

  it('waits for a save already out, and makes no second one', async () => {
    const app = await write();
    await click(screen.getByRole('button', { name: 'Add comment' }));
    await ask('Close');
    expect(closes(app)).toHaveLength(0);
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
    expect(closes(app)).toHaveLength(1);
    expect(app.daemon.threadDrafts).toHaveLength(1);
  });

  it('keeps the text to copy when it can’t be stored', async () => {
    const app = await write();
    await ask('Close');
    await resolve(() => app.daemon.threadDrafts[0]!.reject(new Error('no')));
    await resolve(() => closes(app)[0]!.resolve());
    await gone(app, true);
    expect(field().value).toBe('Why?');
    expect(screen.getByRole('button', { name: 'Copy text' })).toBeTruthy();
    expect(app.daemon.threadDrafts).toHaveLength(1);
  });

  it('a scratch one counts it among what is lost, and stores nothing', async () => {
    const app = await mount({ lifetime: 'scratch' });
    await pick(3);
    type('Why?');
    expect(await ask('Close and delete')).toContain('It also drops 1 comment you haven\'t sent.');
    await resolve(() => closes(app)[0]!.resolve());
    await gone(app, false);
    expect(app.daemon.threadDrafts).toHaveLength(0);
  });
});
