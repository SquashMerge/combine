import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import type { PanelDraft, PanelThread, PassageAnchor } from '../../src/model/panelThreads';
import type { PanelContent, PanelSummary } from '../../src/model/panels';
import { neighboursOf } from '../../src/model/passage';
import type { RendererName } from '../../src/model/render';
import { keepFileChanges } from '../../src/panels/fileBase';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { stubCanvas } from '../support/canvas';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { agent, HOST_A, host, snapshot, space, terminal } from '../support/snapshots';

const PATH = '/src/alpha';
const TEXT = '# Plan\n\nOne two three.\n\nFour five six.\n\nSeven eight nine.';
const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0]! });
const TABS = [{ id: 'main', name: 'Main', root: tile('t1', ['doc', 'other']) }, { id: 'lt-1', name: 'Review', root: tile('t2', ['spare']) }];

const flush = async () => {
  for (let i = 0; i < 4; i += 1) await act(async () => { await new Promise((done) => setTimeout(done, 0)); });
};

interface Shown {
  source: string;
  renderer: RendererName;
  file: string | null;
}

async function mount(first: Partial<Shown> = {}) {
  const daemon = new MemoryPanelPort();
  let revision = 1;
  let shown: Shown = { source: TEXT, renderer: 'markdown', file: 'docs/plan.md', ...first };
  daemon.autoAnswer((panel): PanelContent => ({
    space: PATH, id: panel, revision: String(panel === 'doc' ? revision : 1) as DecimalU64, state: 'validated', error: null,
    ...(panel === 'doc' ? { renderer: shown.renderer, source: shown.source, ...(shown.file === null ? {} : { path: shown.file }) }
      : { renderer: 'markdown', source: `The ${panel} panel.` }),
  }));
  const layouts = new MemoryLayoutPort();
  layouts.onWatch = (_host, _space, request) => { daemon.watchRequest = request; };
  const hosts = new MemoryHostsPort(snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH, [terminal('term-1', 'codex', 'codex', 'running', agent('working'))])],
    { id: 'herdr-core', instance: 'core-a' })]));
  const state: ClientState = {
    ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 }, spaces: { [PATH]: emptySpaceState(PATH) },
  };
  render(
    <App terminalPort={new MemoryTerminalPort()} port={hosts} clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, state]]))}
      layoutPort={layouts} panelPort={daemon} newTileId={() => 't-new'} />,
  );
  await flush();
  let layoutRevision = 0;
  const app = {
    daemon, hosts,
    async layout(tabs = TABS) {
      layoutRevision += 1;
      act(() => layouts.push(HOST_A, { space: PATH, layoutRevision: String(layoutRevision) as DecimalU64, tabs, readOnly: false, error: null, dropped: null }));
      await flush();
    },
    async list(ids = ['doc', 'other', 'spare']) {
      act(() => daemon.emit({
        kind: 'list', nativeSession: daemon.nativeSession, hostId: HOST_A, request: daemon.takeWatchRequest(),
        list: {
          space: PATH, closedPanels: [], skipped: [], error: null,
          panels: ids.map((id): PanelSummary => ({
            id, title: id, renderer: id === 'doc' ? shown.renderer : 'markdown', revision: String(id === 'doc' ? revision : 1) as DecimalU64,
            state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
            ...(id === 'doc' && shown.file !== null ? { file: { path: shown.file } } : {}),
          })),
        },
      }));
      await flush();
    },
    async draw(next: Partial<Shown>) {
      shown = { ...shown, ...next };
      revision += 1;
      await app.list();
      await drawn();
    },
    async push(thread: PanelThread) {
      act(() => daemon.emit({ kind: 'thread', nativeSession: daemon.nativeSession, hostId: HOST_A, space: PATH, panel: 'doc', thread }));
      await flush();
    },
  };
  const drawn = () => vi.waitFor(async () => {
    await flush();
    expect(document.querySelector('.view-panel')!.getAttribute('data-shown-revision')).toBe(String(revision));
  }, 5_000);
  await app.layout();
  await app.list();
  await drawn();
  return app;
}

const block = (words: string) => [...document.querySelectorAll('.combine-markdown p')].find((p) => p.textContent!.startsWith(words))!.firstChild!;
async function comment(words: string): Promise<void> {
  const text = block(words);
  act(() => {
    document.getSelection()!.setBaseAndExtent(text, 0, text, words.length);
    document.dispatchEvent(new Event('selectionchange'));
  });
  await click(document.querySelector<HTMLElement>('.panel-comments-add')!);
}
const click = async (element: HTMLElement) => { fireEvent.click(element, { detail: 1 }); await flush(); };
const button = (name: string | RegExp) => screen.getByRole('button', { name });
const box = () => screen.queryByTestId('thread-text') as HTMLTextAreaElement | null;
const type = (text: string) => fireEvent.change(box()!, { target: { value: text } });
const escape = async () => { fireEvent.keyDown(document.activeElement!, { key: 'Escape' }); await flush(); };
const resolve = async (run: () => void) => { await act(async () => { run(); }); await flush(); };
const marks = () => [...document.querySelectorAll<HTMLElement>('.panel-comments-mark')];

/** What the drawn document has around the words, if it has them. */
const around = (words: string): { before: string; after: string } => {
  const drawn = TEXT.replaceAll('\n\n', '\n').replace('# ', '');
  const at = drawn.indexOf(words);
  return at < 0 ? { before: '', after: '' } : neighboursOf(drawn, at, at + words.length);
};
const on = (text: string, line: number, file: string | null = 'docs/plan.md'): PassageAnchor =>
  ({ type: 'passage', file, start: line, end: line, text, ...around(text), cut: false, only: { text: true, before: true, after: true, both: true, gap: true }, lost: false });
const thread = (...anchors: PassageAnchor[]): PanelThread => ({
  agent: { terminal: 'term-1' as TermId, app: 'codex' }, hold: null, otherApp: null, requests: [],
  drafts: anchors.map((anchor, at): PanelDraft => ({ id: String(at + 1) as DecimalU64, text: `draft ${at + 1}`, anchor, createdMs: 1, updatedMs: 1 })),
});
async function sentPlaces(app: Awaited<ReturnType<typeof mount>>) {
  // Comments on another text are sent from the list.
  const list = screen.queryByRole('button', { name: 'Show requests' });
  if (list !== null) await click(list);
  // With the keyboard: a click on rows that just moved does nothing.
  fireEvent.click(button(/^Send \d/), { detail: 0 });
  await flush();
  const { action } = app.daemon.threadActions.at(-1)!;
  await resolve(() => app.daemon.threadActions.at(-1)!.resolve());
  return action.type === 'send_drafts' ? action.drafts.map((draft) => draft.place.type) : [];
}

beforeEach(() => {
  const none = { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 } as DOMRect;
  Range.prototype.getBoundingClientRect = () => none;
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockReturnValue(200);
});
afterEach(() => {
  act(() => { document.getSelection()?.removeAllRanges(); });
  cleanup();
  keepMarkdownPlaces(HOST_A, PATH, new Set());
  keepFileChanges(HOST_A, PATH, new Set());
  vi.restoreAllMocks();
  Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
});

describe('comments on a Markdown panel in the window', () => {
  it('19: Comment opens the box on the words, and on others keeps what was written first', async () => {
    const app = await mount();
    await comment('One two');
    expect(document.activeElement).toBe(box());
    expect(screen.getByText('docs/plan.md, line 3')).toBeTruthy();
    // Nothing written: it goes on to the next words.
    await comment('Four');
    expect(app.daemon.threadDrafts).toHaveLength(0);
    expect(document.querySelector('.request-words')!.textContent).toContain('Four');
    type('Why four?');
    await comment('Seven');
    expect(app.daemon.threadDrafts.map(({ draft }) => draft)).toMatchObject([
      { panel: 'doc', text: 'Why four?', anchor: { type: 'passage', file: 'docs/plan.md', start: 5, end: 5, text: 'Four' } },
    ]);
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
    expect([box()!.value, screen.queryByText('docs/plan.md, line 7') !== null]).toEqual(['', true]);
  });

  it('19: while a comment is on its way there is no button', async () => {
    const app = await mount();
    await comment('One');
    type('Why?');
    await click(button('Send now'));
    const text = block('Four');
    act(() => {
      document.getSelection()!.setBaseAndExtent(text, 0, text, 4);
      document.dispatchEvent(new Event('selectionchange'));
    });
    expect(document.querySelector('.panel-comments-add')).toBeNull();
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
  });

  it('a note names no file', async () => {
    await mount({ file: null });
    await comment('Seven');
    expect(screen.getByText('Line 7 of this note')).toBeTruthy();
  });

  it('16: a draft on another file, or in a panel that has text of its own now, is sent unchecked', async () => {
    const app = await mount();
    await app.push(thread(on('Four', 5), on('Gone words here', 9)));
    expect(marks()).toHaveLength(1);
    expect(await sentPlaces(app)).toEqual(['at', 'lost']);
    await app.draw({ file: 'docs/other.md' });
    expect(marks()).toHaveLength(0);
    expect(await sentPlaces(app)).toEqual(['unchecked', 'unchecked']);
    await app.draw({ file: null });
    expect(await sentPlaces(app)).toEqual(['unchecked', 'unchecked']);
    await app.draw({ file: 'docs/plan.md' });
    expect(marks()).toHaveLength(1);
    expect(await sentPlaces(app)).toEqual(['at', 'lost']);
  });

  it('23: an answer while the user types elsewhere moves no focus and opens nothing', async () => {
    const app = await mount();
    const elsewhere = document.createElement('textarea');
    document.body.append(elsewhere);
    act(() => elsewhere.focus());
    await app.push(thread(on('Four', 5)));
    expect([document.activeElement, marks().length, box(), document.querySelector('.panel-comments-card')]).toEqual([elsewhere, 1, null, null]);
    elsewhere.remove();
  });

  it('27: the find bar opens the box on its match, and the closed box gives it the focus back', async () => {
    await mount();
    act(() => document.querySelector<HTMLElement>('.view-panel')!.focus());
    fireEvent.keyDown(document.activeElement!, { key: 'f', metaKey: true });
    await flush();
    const find = screen.getByRole('textbox', { name: 'Find' });
    fireEvent.change(find, { target: { value: 'eight' } });
    await click(within(document.querySelector<HTMLElement>('.view-panel-find-bar')!).getByRole('button', { name: 'Comment' }));
    expect(document.activeElement).toBe(box());
    expect(document.querySelector('.request-words')!.textContent).toContain('eight');
    await escape();
    expect(box()).toBeNull();
    expect(document.activeElement).toBe(find);
  });

  it('a closed box gives the focus back to its comment\'s mark', async () => {
    const app = await mount();
    await app.push(thread(on('Four', 5)));
    await click(marks()[0]!);
    await click(within(document.querySelector<HTMLElement>('.panel-comments-card')!).getByRole('button', { name: 'Edit' }));
    expect(document.activeElement).toBe(box());
    await escape();
    expect(document.activeElement).toBe(marks()[0]);
  });

  it('31: a click on a node opens the box on it, and its comment is sent with where it stands now', async () => {
    stubCanvas();
    const FLOW = 'flowchart TD\n  A[Load] --> B[Save]';
    const app = await mount({ source: FLOW, renderer: 'mermaid', file: null });
    await app.push(thread());
    await click(document.querySelector<HTMLElement>('[data-id="B"] text')!);
    await click(document.querySelector<HTMLElement>('.panel-comments-add')!);
    expect(document.activeElement).toBe(box());
    expect(screen.getByText('Node B, "Save"')).toBeTruthy();
    type('Where to?');
    await click(button('Add comment'));
    const { anchor } = app.daemon.threadDrafts[0]!.draft;
    expect(anchor).toEqual({ type: 'part', kind: 'node', id: 'B', text: 'Save', cut: false, lost: false });
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
    await app.push({ ...thread(), drafts: [{ id: '1' as DecimalU64, text: 'Where to?', anchor: anchor!, createdMs: 1, updatedMs: 1 }] });
    expect(marks()).toHaveLength(1);
    // A part has no lines to name, found or not looked for.
    expect(await sentPlaces(app)).toEqual(['unchecked']);
    await app.draw({ source: 'flowchart TD\n  A[Load]' });
    expect(marks()).toHaveLength(0);
    expect(await sentPlaces(app)).toEqual(['lost']);
    await app.draw({ source: TEXT, renderer: 'markdown' });
    expect(await sentPlaces(app)).toEqual(['unchecked']);
  });

  it('28: a tab switched or closed with text in the box keeps it as a draft', async () => {
    const app = await mount();
    await comment('Four');
    type('Later');
    await click(screen.getByRole('tab', { name: 'other' }));
    expect(app.daemon.threadDrafts.map(({ draft }) => draft.text)).toEqual(['Later']);
    await resolve(() => app.daemon.threadDrafts[0]!.resolve('1' as DecimalU64));
    await click(screen.getByRole('tab', { name: 'doc' }));
    expect(box()).toBeNull();
    await vi.waitFor(async () => { await flush(); expect(document.querySelector('.combine-markdown')).not.toBeNull(); });
    await comment('One');
    type('Kept');
    await app.layout([TABS[1]!]);
    expect(app.daemon.threadDrafts.map(({ draft }) => draft.text)).toEqual(['Later', 'Kept']);
  });

  it('28: a draft from before a restart has its mark once the document is drawn', async () => {
    const app = await mount({ source: '' });
    await app.push(thread(on('Four', 5)));
    expect(marks()).toHaveLength(0);
    await app.draw({ source: TEXT });
    expect(marks()).toHaveLength(1);
  });
});

it('380, 23: Changes is in the bar of a tile that shows a project file, and is off again for one that was removed', async () => {
  const app = await mount();
  app.daemon.autoBase = () => ({ path: 'docs/plan.md', base: 'origin/main', commit: '9c1185a5c5e9', version: { type: 'text', blob: 'b', text: `Gone.\n\n${TEXT}` } });
  const bar = () => screen.queryByTestId('changes-bar');
  expect(bar()).toBeNull();
  await click(button('Changes'));
  await vi.waitFor(async () => { await flush(); expect(document.querySelector('.combine-removed')?.textContent).toBe('Gone.'); });
  expect([bar()!.textContent, button('Changes').getAttribute('aria-pressed')]).toEqual([expect.stringContaining('9c1185a · 1 change'), 'true']);
  // A panel's own text has no file in git.
  await click(screen.getByRole('tab', { name: 'other' }));
  expect([screen.queryByRole('button', { name: 'Changes' }), bar()]).toEqual([null, null]);
  await click(screen.getByRole('tab', { name: 'doc' }));
  await flush();
  expect([bar()!.textContent, document.querySelectorAll('.combine-removed').length]).toEqual([expect.stringContaining('1 change'), 1]);
  await app.layout([{ id: 'main', name: 'Main', root: tile('t1', ['other']) }]);
  await app.list(['other']);
  await app.layout();
  await app.list();
  expect(button('Changes').getAttribute('aria-pressed')).toBe('false');
  expect(bar()).toBeNull();
});
