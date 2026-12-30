import { act, cleanup, createEvent, fireEvent, render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { ConnectionState, HostsSnapshot, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import type { DetailView, PanelResultContent, PanelSummary } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import type { ViewEvent } from '../../src/renderers/view/viewEvents';
import { forgetPanelView, forgetPopupDiffs } from '../../src/panels/panelViewMemory';
import { App } from '../../src/shell/App';
import { file, files, layOut, settle } from '../support/diffPanel';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { type HeldDetail, holdDetailActivations, MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryPluginManagementPort } from '../support/memoryPluginManagementPort';
import { MemoryPromptPort } from '../support/memoryPromptPort';
import { MemoryQuitPort } from '../support/memoryQuitPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { reviewed, REVIEWED, thread, unplaced } from '../support/reviewThreads';
import { agent, HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { chooseIn } from '../support/select';

const trusted = vi.hoisted(() => new WeakSet<Event>());
vi.mock(import('../../src/renderers/view/viewEvents'), async (original) => {
  const events = await original();
  // jsdom cannot create trusted input.
  return { ...events, isTrustedViewInput: (event: ViewEvent) => trusted.has(event) || events.isTrustedViewInput(event) };
});

const PATH = '/src/alpha';
const BETA = '/src/beta';
const HASHES = ['ab', 'cd', 'ef'].map((pair) => pair.repeat(32));
const LINKED = { backend: 'github', site: 'github.com', scope: 'acme/widgets', id: '99' };
const KINDS: Record<string, JsonObject> = {
  list: {
    record: { type: 'object' }, selection: { sets: 'selected_pr', value: '/ref' },
    view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'select', value: '/ref' }] } },
  },
  [HASHES[0]!]: JSON.parse(readFileSync(resolve(
    import.meta.dirname, '../../../../crates/combined/src/core/kinds/issue-detail.json',
  ), 'utf8')) as JsonObject,
  [HASHES[1]!]: { record: { type: 'object' }, view: { node: 'list', item: { node: 'text', value: '/title' } } },
  [HASHES[2]!]: { record: { type: 'object' }, view: REVIEWED },
};
const AGENTS = [terminal('term-1', 'claude', 'claude', 'running', agent('working')), terminal('term-2', 'codex', 'codex', 'running', agent('working'))];

/** What the popup's checks and diff have. */
const DRAWN = { checks: [{ title: 'All green' }] as object[], files: files(2, 30) as object[] };

let layout: ReturnType<typeof layOut>;
const flush = async () => {
  for (let i = 0; i < 8; i += 1) await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  settle(layout);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
};

const content = (panel: string, resultId: DecimalU64, kindHash: string, records: JsonObject[]): PanelResultContent => ({
  space: PATH, panel, resultId, descriptorHash: 'descriptor', kindHash,
  descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!, result: parseResult({ records })!,
  appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
});
const plugin = (kind: string, hash: string, resultId: string, id?: string): NonNullable<PanelSummary['plugin']> => ({
  reference: `github@2/${kind}`, kind: { id: `combine/${kind}`, hash }, manifestHash: 'manifest',
  refresh: { policy: 'manual', intervalSecs: null },
  announcement: {
    resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
    descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 2, errors: 0, recordsCapped: false,
    asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
    ...(id === undefined ? {} : { subject: { id: `pr/${id}`, label: `acme/widgets#${id}` } }),
  },
});
const listed = (panel: string): PanelSummary => ({
  id: panel, title: panel, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null,
  lifetime: 'persistent', plugin: plugin('pr-list', 'list', '10'),
});
const viewsOf = (id: string): DetailView[] => ['pr-detail', 'checks', 'diff'].map((kind, at) => ({
  panel: `@detail/${id}/${at}`, title: `Pull request ${id}`, error: null, state: 'validated',
  plugin: plugin(kind, HASHES[at]!, `${id}${at}`, id),
}));

class Daemon extends MemoryPanelPort {
  override fetchResult(_host: HostId, _space: string, panel: string, resultId: DecimalU64): Promise<PanelResultContent> {
    return Promise.resolve(content(panel, resultId, 'list', ['12', '13'].map((id) => ({ title: `Pull request ${id} in ${panel}`, ref: { ...LINKED, id } }))));
  }
  override fetchKind(): Promise<JsonObject> { return Promise.resolve(KINDS.list!); }
}
function answer(owner: HeldDetail): void {
  owner.port.fetchResult = (_host, _space, panel, resultId) => {
    const at = Number(panel.at(-1));
    return Promise.resolve(content(panel, resultId, HASHES[at]!, [
      [{
        issue: {
          ref: { ...LINKED, id: '12' }, title: 'Linked from', state: 'Open', assignees: [], labels: [],
          updated_at: '2026-01-01T00:00:00Z', url: 'https://github.com/acme/widgets/pull/12',
        },
        body_markdown: '', comments: [], links: [{ label: 'Next', rel: 'implements', type: 'pull_request', ref: LINKED }],
      }], DRAWN.checks, DRAWN.files,
    ][at]! as JsonObject[]));
  };
  owner.port.fetchKind = (_host, hash) => Promise.resolve(KINDS[hash]!);
}

const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0]! });
const MAIN = { id: 'main', name: 'Main', root: tile('t1', ['prs']) };
const REVIEW = { id: 'lt-1', name: 'Review', root: tile('t2', ['spare']) };

async function mount(sizes?: Parameters<typeof layOut>[0], spawn?: MemorySpawnPort) {
  layout = layOut(sizes);
  const daemon = new Daemon();
  const owners = holdDetailActivations(daemon);
  const layouts = new MemoryLayoutPort();
  layouts.onWatch = (_host, _space, request) => { daemon.watchRequest = request; };
  let hostState: { connection: ConnectionState; terminals: TerminalSummary[]; spaces: string[]; instance: string; number: string } = {
    connection: { kind: 'connected' }, terminals: AGENTS, spaces: [PATH, BETA], instance: 'core-a', number: '1',
  };
  let revision = 1;
  const view = (): HostsSnapshot => snapshot([{
    ...host('mac', HOST_A, hostState.connection, hostState.spaces.map((path) => space(HOST_A, path, path === PATH ? hostState.terminals : [])),
      { id: 'herdr-core', instance: hostState.instance }),
    connectionNumber: hostState.number as DecimalU64,
  }], String(revision += 1));
  const hosts = new MemoryHostsPort(view());
  const prompts = new MemoryPromptPort();
  const quit = new MemoryQuitPort();
  const plugins = new MemoryPluginManagementPort();
  const state: ClientState = {
    ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 }, spaces: { [PATH]: emptySpaceState(PATH) },
  };
  render(<App terminalPort={new MemoryTerminalPort()} port={hosts} promptPort={prompts} quitPort={quit} pluginManagementPort={plugins}
    {...(spawn === undefined ? {} : { spawnPort: spawn })}
    clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, state]]))} layoutPort={layouts} panelPort={daemon} />);
  await flush();
  let layoutRevision = 0;
  const app = {
    daemon, owners, prompts, quit, hosts,
    async layout(tabs = [MAIN, REVIEW], path = PATH) {
      act(() => layouts.push(HOST_A, {
        space: path, layoutRevision: String(layoutRevision += 1) as DecimalU64, tabs, readOnly: false, error: null, dropped: null,
      }));
      await flush();
    },
    async list(path = PATH) {
      act(() => daemon.emit({
        kind: 'list', nativeSession: daemon.nativeSession, hostId: HOST_A, request: daemon.watchRequest,
        list: { space: path, panels: path === PATH ? [listed('prs'), listed('spare')] : [], closedPanels: [], skipped: [], error: null },
      }));
      await flush();
    },
    async host(change: Partial<typeof hostState>) {
      hostState = { ...hostState, ...change };
      act(() => hosts.push(view()));
      await flush();
    },
    /** Opens the popup of this pull request from the list. */
    async open(id = '12', views = viewsOf(id), tab: string | null = 'Diff') {
      fireEvent.click(screen.getByText(`Pull request ${id} in prs`).closest('[role="listitem"]')!);
      await flush();
      const owner = owners.at(-1)!;
      answer(owner);
      owner.update(views);
      act(() => daemon.emit({ ...owner.mutation!, kind: 'selection_reply', outcome: 'applied' }));
      await act(async () => owner.adoption?.());
      await flush();
      if (tab !== null) await click(screen.getByRole('tab', { name: tab }));
      return owner;
    },
    async go(name: string) {
      await click(screen.getByRole('button', { name }));
      await app.layout(undefined, name === 'alpha' ? PATH : BETA);
      await app.list(name === 'alpha' ? PATH : BETA);
    },
    /** Follows the link in the Detail tab. */
    async follow() {
      await click(screen.getByRole('tab', { name: 'Detail' }));
      // Its Markdown is loaded when first drawn.
      await act(async () => { await vi.dynamicImportSettled(); });
      await flush();
      const link = screen.getByRole('link', { name: 'Open Next detail' });
      const event = createEvent.click(link);
      trusted.add(event);
      fireEvent(link, event);
      await flush();
      const owner = owners.at(-1)!;
      expect(owner.relatedMutation).toBeDefined();
      answer(owner);
      act(() => daemon.emit({
        ...owner.relatedMutation!, kind: 'selection_reply', key: 'selected_pr', outcome: 'applied', valueJson: JSON.stringify(LINKED),
      }));
      return owner;
    },
  };
  await app.layout();
  await app.list();
  return app;
}

const row = (at: number) => modal()!.querySelector<HTMLElement>(`[data-view-index="${at}"]`)!;
const lineAt = (at: number, n: number) => row(at).querySelector<HTMLElement>(`.combine-view__diff-row[data-new-line="${n}"]`);
async function click(element: HTMLElement) { fireEvent.click(element, { detail: 1 }); await flush(); }
const button = (name: string | RegExp, where: HTMLElement = document.body) => within(where).getByRole('button', { name });
const modal = () => screen.queryByTestId('detail-modal');
const box = () => screen.queryByTestId<HTMLTextAreaElement>('detail-comment-text');
const write = (text: string) => fireEvent.change(box()!, { target: { value: text } });
async function pick(line: number) {
  const cell = [...lineAt(0, line)!.querySelectorAll<HTMLElement>('.combine-view__diff-num')].at(-1)!;
  const clientY = cell.closest('.combine-view__diff-row')!.getBoundingClientRect().top + 9;
  fireEvent.mouseDown(cell, { button: 0, buttons: 1, clientY });
  fireEvent.mouseUp(cell, { button: 0 });
  await click(cell);
}
async function comment(line: number, text: string) {
  await pick(line);
  write(text);
  await click(button('Add comment'));
}
const strip = () => within(modal()!).getByTestId('detail-comments');
const state = () => within(modal()!).queryByTestId('detail-comments-state')?.textContent;
/** The lines in the space that say what is left. */
const left = () => [...document.querySelectorAll<HTMLElement>('.layout > .detail-comments-left > section')];
const says = () => left().map((line) => line.querySelector('[data-testid="detail-comments-state"]')!.textContent);
const choose = async (id = 'term-1') => { chooseIn(screen.getByRole('combobox', { name: 'Agent' }), id); await flush(); };
const cards = () => [...document.querySelectorAll('[data-comment]')].map((card) => card.querySelector('p + div p, .combine-view__diff-comment-text')!.textContent);

beforeEach(() => { vi.useFakeTimers({ now: 1_000_000 }); vi.spyOn(document, 'hasFocus').mockReturnValue(true); });
afterEach(() => {
  cleanup();
  DRAWN.files = files(2, 30);
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const id of ['prs', 'spare']) forgetPanelView(HOST_A, PATH, id);
  forgetPopupDiffs();
});

describe('57: a popup that goes without being closed', () => {
  it('leaves its drafts and the box’s text to the space, through a related link and back again', async () => {
    const app = await mount();
    await app.open();
    await comment(3, 'Drafted');
    await pick(8);
    write('é'.repeat(5_000));
    const next = await app.follow();
    next.update(viewsOf('99'));
    await act(async () => { next.admit('opened'); });
    await flush();
    expect(within(modal()!).getByRole('heading', { name: 'Pull request 99' })).toBeTruthy();
    expect(state()).toBeUndefined();
    await click(button('Close'));
    expect(modal()).toBeNull();
    expect(says()).toEqual(["2 comments on acme/widgets#12 aren't sent."]);
    await app.open();
    expect(left()).toHaveLength(0);
    expect(state()).toBe('2 comments not sent');
    expect(cards()).toEqual(['Drafted', 'é'.repeat(5_000)]);
    expect(strip().textContent).toContain('new line 8 is too long');
  });

  it('leaves them where the link ends in no popup', async () => {
    const app = await mount();
    const owner = await app.open();
    await pick(3);
    write('Being written');
    const next = await app.follow();
    act(() => owner.retire());
    act(() => next.admit('unavailable'));
    await flush();
    expect(modal()).toBeNull();
    expect(says()).toEqual(["1 comment on acme/widgets#12 isn't sent."]);
  });

  it('leaves them through Review sources', async () => {
    const app = await mount();
    const views = viewsOf('12');
    views[1] = {
      ...views[1]!, state: 'failed', error: { code: 'not_approved', message: 'gh is not approved', line: null, column: null, snippet: null },
      plugin: { ...views[1]!.plugin, announcement: null, sourceApproval: { name: 'github', scope: { type: 'host' } } },
    };
    await app.open('12', views);
    await comment(3, 'Drafted');
    await pick(8);
    write('Being written');
    await click(screen.getByRole('tab', { name: 'Checks' }));
    await click(button('Review sources'));
    expect([modal(), screen.queryByTestId('detail-close-question')]).toEqual([null, null]);
    expect(says()).toEqual(["2 comments on acme/widgets#12 aren't sent."]);
  });

  it('leaves them through another space, whose own line says nothing of them', async () => {
    const app = await mount();
    await app.open();
    await comment(3, 'Drafted');
    await pick(8);
    write('Being written');
    // The rail is out of reach behind the popup, but a space can be chosen by what arrives.
    fireEvent.click(screen.getByRole('button', { name: 'beta', hidden: true }));
    await app.layout(undefined, BETA);
    expect(modal()).toBeNull();
    expect(left()).toHaveLength(0);
    await app.go('alpha');
    expect(says()).toEqual(["2 comments on acme/widgets#12 aren't sent."]);
    await app.open('13');
    expect(state()).toBeUndefined();
    await click(button('Close'));
    await app.open('12');
    expect(cards()).toEqual(['Drafted', 'Being written']);
  });
});

describe('58–60: what ends under an open popup', () => {
  it.each(['selection', 'space', 'tab'] as const)('58, 60: keeps the strip as the %s goes', async (what) => {
    const app = await mount();
    const owner = await app.open();
    await comment(3, 'Drafted');
    await choose();
    if (what === 'selection') act(() => owner.retire());
    else if (what === 'space') await app.host({ spaces: [BETA] });
    else await app.layout([REVIEW]);
    await flush();
    // The daemon ends the views of a list it no longer has.
    if (what !== 'selection') act(() => owner.retire());
    await flush();
    expect(modal()!.textContent).toContain('This detail is no longer available.');
    expect(state()).toBe('1 comment not sent');
    await click(button(/^Send 1/));
    if (what === 'space') {
      expect(screen.getByRole<HTMLButtonElement>('combobox', { name: 'Agent' }).textContent).toBe('Choose an agent');
      expect(app.prompts.calls).toHaveLength(0);
    } else expect(app.prompts.calls[0]!.text).toContain('new line 3 (file version b1b1b1b):');
  });

  it('60: another layout tab closed elsewhere changes nothing', async () => {
    const app = await mount();
    await app.open();
    await comment(3, 'Drafted');
    await app.layout([MAIN]);
    expect(cards()).toEqual(['Drafted']);
    expect(state()).toBe('1 comment not sent');
  });

  it('59: sends nothing while the host is offline, then on the new connection, but to no agent of another backend', async () => {
    const app = await mount();
    await app.open();
    await comment(3, 'Drafted');
    await choose();
    await app.host({ connection: { kind: 'reconnecting', attempt: 1 } });
    await click(button(/^Send 1/));
    expect(app.prompts.calls).toHaveLength(0);
    await app.host({ connection: { kind: 'connected' }, number: '2' });
    app.prompts.setOutcome('held');
    await click(button('Send 1 to claude'));
    expect(app.prompts.calls.map(({ expected }) => expected)).toEqual([{ connectionNumber: '2', instance: 'core-a' }]);
    await app.host({ number: '3', instance: 'core-b' });
    expect(screen.getByRole<HTMLButtonElement>('combobox', { name: 'Agent' }).textContent).toBe('Choose an agent');
  });
});

/** Two drafts whose popup is gone. */
async function leave(app: Awaited<ReturnType<typeof mount>>) {
  const owner = await app.open();
  await comment(3, 'First');
  await comment(8, 'Second');
  return owner;
}

describe('65b: the space’s line', () => {
  it('shows, edits, deletes and sends what is left, with places unchecked', async () => {
    const app = await mount();
    await leave(app);
    await app.go('beta');
    await app.go('alpha');
    const line = () => left()[0]!;
    expect(within(line()).queryByRole('combobox')).toBeNull();
    await click(button('Show comments', line()));
    await click(within(line()).getAllByRole('button', { name: 'Edit' })[0]!);
    write('First, better');
    fireEvent.keyDown(box()!, { key: 'Escape' });
    await flush();
    expect(box()).toBeNull();
    expect(line().textContent).toContain('First, better');
    expect(document.activeElement).toBe(button('Hide comments', line()));
    await choose();
    await click(button('Send 2 to claude', line()));
    expect(app.prompts.calls[0]!.text).toContain('new line 3 (file version b1b1b1b):\n|   3   line 3\nThe comment: First, better');
    expect(left()).toHaveLength(0);
  });

  it('discards them, one by one or all', async () => {
    const app = await mount();
    await leave(app);
    await app.go('beta');
    await app.go('alpha');
    await click(button('Show comments', left()[0]));
    await click(within(left()[0]!).getAllByRole('button', { name: 'Delete' })[0]!);
    expect(says()).toEqual(["1 comment on acme/widgets#12 isn't sent."]);
    const discard = button('Discard', left()[0]);
    act(() => discard.focus());
    fireEvent.click(discard, { detail: 0 });
    await flush();
    expect(left()).toHaveLength(0);
    expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'prs' }));
  });

  it('69: comes without taking the focus', async () => {
    const app = await mount();
    await leave(app);
    fireEvent.click(screen.getByRole('button', { name: 'beta', hidden: true }));
    await flush();
    const before = screen.getByRole('button', { name: 'alpha' });
    before.focus();
    await app.go('alpha');
    expect(left()).toHaveLength(1);
    expect(left()[0]!.contains(document.activeElement)).toBe(false);
  });
});

describe('66: a popup closed while its comments are being sent', () => {
  it.each([['sent', []], ['held', ["2 comments on acme/widgets#12 aren't sent."]], ['unsure', ['2 comments on acme/widgets#12 may have been sent already.']]] as const)(
    'asks nothing and leaves what %s leaves', async (outcome, lines) => {
      const app = await mount();
      await leave(app);
      await choose();
      app.prompts.defer();
      await click(button('Send 2 to claude'));
      await click(button('Close'));
      expect(modal()).toBeNull();
      expect(says()).toEqual(["2 comments on acme/widgets#12 aren't sent."]);
      await click(button('Show comments', left()[0]));
      for (const name of ['Send 2 to claude', 'Discard']) await click(button(name, left()[0]));
      for (const name of ['Edit', 'Delete']) await click(within(left()[0]!).getAllByRole('button', { name })[0]!);
      expect(box()).toBeNull();
      await app.open();
      expect(state()).toBe('2 comments not sent');
      await click(button('Send 2 to claude'));
      expect(app.prompts.calls).toHaveLength(1);
      await click(button('Close'));
      await act(async () => { if (outcome === 'unsure') app.prompts.reject('lost'); else app.prompts.resolve(outcome); });
      await flush();
      expect(says()).toEqual(lines);
      if (lines.length > 0) expect(left()[0]!.textContent).toContain(outcome === 'held' ? 'claude is waiting for an answer' : 'They may have arrived.');
      await app.open();
      expect(state()).toBe(outcome === 'sent' ? undefined : outcome === 'held' ? '2 comments not sent' : '2 comments, may have been sent already');
    },
  );
});

it('69: the popup’s strip and its outcome leave the focus where the user is', async () => {
  const app = await mount();
  await app.open();
  await comment(3, 'Drafted');
  act(() => row(1).focus());
  await choose();
  app.prompts.defer();
  await click(button('Send 1 to claude'));
  await act(async () => { app.prompts.resolve('sent'); });
  await flush();
  expect(strip().textContent).toBe('Sent 1 comment to claude. The answer comes in its terminal.');
  expect(document.activeElement).toBe(row(1));
});

describe('77: quitting', () => {
  const asks = () => screen.queryByRole('alertdialog', { name: /^Quit and drop/ });
  const ask = async (app: Awaited<ReturnType<typeof mount>>) => { act(() => app.quit.request('quit')); await flush(); };

  it('asks over the popup, and Escape there goes back to the text being written', async () => {
    const app = await mount();
    await app.open();
    await pick(3);
    write('Half a thought');
    await ask(app);
    expect(asks()).not.toBeNull();
    expect(document.activeElement).toBe(button('Keep open'));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    await flush();
    expect(asks()).toBeNull();
    expect(document.activeElement).toBe(box());
    expect(box()!.value).toBe('Half a thought');
    expect(app.quit.answers).toEqual(['shown']);
  });

  it('asks for a draft left in a space, from a terminal and back to it, and no shortcut opens a thing over it', async () => {
    const app = await mount();
    await leave(app);
    await app.go('beta');
    await app.go('alpha');
    // Stands for xterm's own field.
    const terminal = document.createElement('textarea');
    document.querySelector('.tile-body')!.append(terminal);
    act(() => terminal.focus());
    await ask(app);
    expect(document.activeElement).toBe(button('Keep open'));
    for (const key of [',', 'k']) fireEvent.keyDown(document.activeElement!, { key, metaKey: true });
    await flush();
    expect(screen.queryByRole('dialog')).toBeNull();
    // The palette is no exception.
    expect(document.querySelector('.palette-backdrop')).toBeNull();
    // Its Tab stays in the question.
    fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Quit anyway'));
    await click(button('Keep open'));
    expect(document.activeElement).toBe(terminal);
    expect(left()).toHaveLength(1);
  });

  it('lets nothing in a menu under it be pressed, also once a refused pick could be made again', async () => {
    const spawn = new MemorySpawnPort();
    const app = await mount(undefined, spawn);
    await leave(app);
    await app.go('beta');
    await app.go('alpha');
    spawn.deferSpawn();
    await click(button('Add terminal'));
    // As a browser: what is inert hears no press.
    const press = async () => {
      const item = document.querySelector<HTMLElement>('.spawn-menu [role="menuitem"]')!;
      if (item.closest('[inert]') === null) await click(item);
    };
    await press();
    expect(spawn.spawnCalls()).toHaveLength(1);
    await ask(app);
    await act(async () => spawn.rejectSpawn('no'));
    expect(screen.getByText("Couldn't add the terminal: no")).toBeTruthy();
    await press();
    expect(spawn.spawnCalls()).toHaveLength(1);
    expect(asks()).not.toBeNull();
    await click(button('Keep open'));
    await press();
    expect(spawn.spawnCalls()).toHaveLength(2);
  });

  it('has every key and all of the page under it to itself, also with the focus nowhere', async () => {
    const app = await mount();
    const views = viewsOf('12');
    views[1] = {
      ...views[1]!, state: 'failed', error: { code: 'not_approved', message: 'gh is not approved', line: null, column: null, snippet: null },
      plugin: { ...views[1]!.plugin, announcement: null, sourceApproval: { name: 'github', scope: { type: 'host' } } },
    };
    await app.open('12', views);
    await comment(3, 'Drafted');
    await click(screen.getByRole('tab', { name: 'Checks' }));
    await click(button('Review sources'));
    const plugins = () => document.querySelector<HTMLElement>('.plugins');
    expect([plugins() !== null, plugins()!.closest('[inert]')]).toEqual([true, null]);
    await ask(app);
    expect([...document.querySelectorAll('.shell, .plugins')].map((layer) => layer.parentElement!.closest('[inert]') !== null)).toEqual([true, true]);
    expect(asks()!.closest('[inert]')).toBeNull();
    // As after a click on the question's text.
    act(() => (document.activeElement as HTMLElement).blur());
    fireEvent.keyDown(document.body, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Keep open'));
    act(() => (document.activeElement as HTMLElement).blur());
    fireEvent.keyDown(document.body, { key: 'Escape' });
    await flush();
    expect([asks(), plugins() !== null, plugins()!.closest('[inert]')]).toEqual([null, true, null]);
  });

  it('takes Escape and Tab from the popup with the focus nowhere', async () => {
    const app = await mount();
    await app.open();
    await comment(3, 'Drafted');
    await ask(app);
    expect(modal()!.closest('.shell-layers[inert]')).not.toBeNull();
    act(() => (document.activeElement as HTMLElement).blur());
    fireEvent.keyDown(document.body, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Keep open'));
    act(() => (document.activeElement as HTMLElement).blur());
    fireEvent.keyDown(document.body, { key: 'Escape' });
    await flush();
    expect([asks(), modal() !== null, screen.queryByTestId('detail-close-question')]).toEqual([null, true, null]);
  });

  it('lies over another dialog, and only the question goes', async () => {
    const app = await mount();
    await leave(app);
    await app.go('beta');
    await app.go('alpha');
    fireEvent.keyDown(document.body, { key: ',', metaKey: true });
    await flush();
    const settings = screen.getByRole('dialog');
    const before = document.activeElement;
    expect(settings.contains(before)).toBe(true);
    await ask(app);
    expect(settings.compareDocumentPosition(asks()!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    await flush();
    expect([asks(), screen.getByRole('dialog'), document.activeElement]).toEqual([null, settings, before]);
  });
});

describe('a review thread in the popup', () => {
  const card = (id: string) => within(document.querySelector<HTMLElement>(`[data-thread="${id}"]`)!);
  const gone = { start: 40, end: 40, lines: [{ text: 'gone', changed: false, cut: false }] };

  it('40, 41: is handed over as a draft, which is counted and asked about when the popup closes', async () => {
    DRAWN.files = [reviewed(file(0, 30), [thread('t', 9), unplaced('u', { outdated: true, was: gone })]), file(1, 30)];
    const app = await mount();
    await app.open();
    await click(card('t').getByRole('button', { name: 'Address this' }));
    expect(document.activeElement).toBe(box());
    expect([box()!.value, box()!.selectionEnd]).toEqual(['Address this comment.', 21]);
    await click(button('Add comment'));
    await click(card('u').getByRole('button', { name: 'Address this' }));
    await click(button('Add comment'));
    expect([...document.querySelectorAll<HTMLElement>('[data-thread], [data-comment]')].map(({ dataset }) => dataset.thread ?? 'own'))
      .toEqual(['u', 'own', 't', 'own']);
    expect(state()).toBe('2 comments not sent');
    await click(button('Show comments'));
    const rows = screen.getAllByTestId('detail-draft');
    expect(rows.map((each) => within(each).queryByRole('button', { name: "About alice's comment" }) !== null)).toEqual([true, true]);
    expect(rows.map((each) => each.textContent!.includes('Outdated'))).toContain(true);
    await click(button('Close'));
    expect(screen.getByTestId('detail-close-question').textContent).toContain('2 comments');
  });
});

describe('#529: a diff in the popup that reloads', () => {
  const header = (at: number) => within(row(at)).getByRole('button', { name: new RegExp(`^src/file-${at}\\.ts`) });
  const isOpen = (at: number) => header(at).getAttribute('aria-expanded') === 'true';
  const wrapped = () => button('Wrap long lines').getAttribute('aria-pressed') === 'true';
  const tree = () => screen.queryByRole('tree', { name: 'Changed files' });
  const list = () => within(modal()!).getByTestId('view-list');
  const topOf = (at: number, n: number) => lineAt(at, n)!.getBoundingClientRect().top;
  /** Puts the line just under its file's header. */
  async function read(at: number, n: number) {
    for (let pass = 0; pass < 4; pass += 1) {
      const line = row(at) === null ? null : lineAt(at, n);
      list().scrollTop = line === null ? (row(at) === null ? at * 1_100 : parseFloat(row(at).style.top) + n * 19) : list().scrollTop + line.getBoundingClientRect().top - 28;
      fireEvent.scroll(list());
      await flush();
    }
    expect(topOf(at, n)).toBe(28);
  }
  /** Delivers the next result of the popup's diff, which is drawn as a new list. */
  async function reload(owner: HeldDetail, id = '12', result = '900') {
    const before = list();
    const [detail, checks, diff] = viewsOf(id);
    const announcement = { ...diff!.plugin.announcement!, resultId: result as DecimalU64 };
    act(() => owner.update([detail!, checks!, { ...diff!, plugin: { ...diff!.plugin, announcement } }]));
    await flush();
    expect(before.isConnected).toBe(false);
  }

  beforeEach(() => { DRAWN.files = files(4, 40); });

  it('keeps wrap, folds, the tree and the line, through a reload and through another tab and back', async () => {
    const app = await mount({ box: 1_300 });
    const owner = await app.open();
    expect([wrapped(), isOpen(0), tree() === null]).toEqual([false, true, false]);
    await click(button('Wrap long lines'));
    await click(button('Changed files'));
    await click(header(0));
    await read(2, 25);
    const same = () => {
      expect([wrapped(), tree()]).toEqual([true, null]);
      expect(topOf(2, 25)).toBe(28);
    };
    same();
    await reload(owner);
    same();
    await reload(owner, '12', '901');
    same();
    await click(screen.getByRole('tab', { name: 'Checks' }));
    await click(screen.getByRole('tab', { name: 'Diff' }));
    same();
    list().scrollTop = 0;
    fireEvent.scroll(list());
    await flush();
    expect([0, 1].map(isOpen)).toEqual([false, true]);
  });

  it('starts another pull request with that wrap and tree, and with no folds or place', async () => {
    const app = await mount({ box: 1_300 });
    await app.open();
    await click(button('Wrap long lines'));
    await click(button('Changed files'));
    await click(header(0));
    await read(2, 25);
    await click(button('Close'));
    for (const id of ['13', '12']) {
      await app.open(id);
      expect([wrapped(), tree(), list().scrollTop, isOpen(0)]).toEqual([true, null, 0, true]);
      await click(button('Close'));
    }
    await app.open();
    await click(button('Wrap long lines'));
    await click(button('Changed files'));
    await click(button('Close'));
    await app.open('13');
    expect([wrapped(), tree() === null]).toEqual([false, false]);
  });

  it('keeps fold all, the viewed marks and hidden threads', async () => {
    DRAWN.files = [reviewed(file(0, 30), [thread('t', 9)]), file(1, 30), file(2, 30)];
    const app = await mount();
    const owner = await app.open();
    await click(within(row(1)).getByRole('button', { name: 'Viewed' }));
    await click(button(/^Reviews/));
    await click(button('Fold all files'));
    await click(header(2));
    await reload(owner);
    expect([0, 1, 2].map(isOpen)).toEqual([false, false, true]);
    expect(within(row(1)).getByRole('button', { name: 'Viewed' }).getAttribute('aria-pressed')).toBe('true');
    expect(button(/^Reviews/).getAttribute('aria-pressed')).toBe('false');
  });

  it('keeps the lines picked, the open box with its words, and the focus in it', async () => {
    const app = await mount();
    const owner = await app.open();
    await pick(3);
    write('Being written');
    act(() => box()!.focus());
    const before = box();
    const chosen = () => [3, 4].map((n) => lineAt(0, n)!.querySelector('[data-picked]') !== null);
    expect(chosen()).toEqual([true, false]);
    await reload(owner);
    expect(box()).toBe(before);
    expect([box()!.value, document.activeElement]).toEqual(['Being written', before]);
    expect(chosen()).toEqual([true, false]);
  });

  it('keeps the focus on a line, and how far its file is scrolled sideways', async () => {
    const lefts = new WeakMap<Element, number>();
    vi.spyOn(Element.prototype, 'scrollLeft', 'get').mockImplementation(function (this: Element) { return lefts.get(this) ?? 0; });
    vi.spyOn(Element.prototype, 'scrollLeft', 'set').mockImplementation(function (this: Element, value: number) { lefts.set(this, value); });
    const long = ` ${'x'.repeat(300)}\n`.repeat(60);
    DRAWN.files = [file(0, 40), { path: 'src/file-1.ts', patch: `index a1a1a1a..b1b1b1b 100644\n@@ -1,60 +1,60 @@\n${long}` }];
    const app = await mount();
    const owner = await app.open();
    await read(1, 20);
    const strip = () => row(1).querySelector<HTMLElement>('.combine-view__diff-scroll')!;
    strip().scrollLeft = 80;
    fireEvent.scroll(strip());
    act(() => lineAt(1, 22)!.focus());
    await flush();
    await reload(owner);
    expect(document.activeElement).toBe(lineAt(1, 22));
    expect([topOf(1, 20), strip().scrollLeft]).toEqual([28, 80]);
  });
});

describe('#529: a table or list in the popup that reloads', () => {
  const LIST = KINDS[HASHES[1]!]!;
  const CHECKS = JSON.parse(readFileSync(resolve(
    import.meta.dirname, '../../../../crates/combined/src/core/kinds/checks.json',
  ), 'utf8')) as JsonObject;
  const check = (n: number, system = n % 3 === 0 ? 'mac' : 'linux') => ({
    name: `${system} ${String(n).padStart(3, '0')}`, state: n % 2 === 0 ? 'failure' : 'success',
    subject: { type: 'pull_request', ref: LINKED },
  });
  const checks = (count: number) => Array.from({ length: count }, (_, n) => check(n));
  const field = () => screen.getByLabelText<HTMLInputElement>('Filter rows');
  const scroller = (selector: string) => modal()!.querySelector<HTMLElement>(selector)!;
  const sorted = () => within(modal()!).getByRole('columnheader', { name: /^State/ }).getAttribute('aria-sort');
  const seen = () => [...modal()!.querySelectorAll('.records-table [role="row"][data-position]')].map((each) => each.querySelector('[role="gridcell"]')!.textContent!);
  async function scroll(selector: string, to: number) {
    scroller(selector).scrollTop = to;
    fireEvent.scroll(scroller(selector));
    await flush();
  }
  async function filter(text: string) {
    fireEvent.input(field(), { target: { value: text } });
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    await flush();
  }
  async function reload(owner: HeldDetail, result: string) {
    const [detail, tab, diff] = viewsOf('12');
    const announcement = { ...tab!.plugin.announcement!, resultId: result as DecimalU64 };
    act(() => owner.update([detail!, { ...tab!, plugin: { ...tab!.plugin, announcement } }, diff!]));
    await flush();
  }
  const open = async (kind: JsonObject, records: object[]) => {
    KINDS[HASHES[1]!] = kind;
    DRAWN.checks = records;
    const app = await mount();
    const owner = await app.open('12', viewsOf('12'), 'Checks');
    // The table is loaded when first drawn.
    await act(async () => { await vi.dynamicImportSettled(); });
    await flush();
    return { app, owner };
  };
  afterEach(() => {
    KINDS[HASHES[1]!] = LIST;
    DRAWN.checks = [{ title: 'All green' }];
  });

  it('keeps the sort, the filter in its field and the position of the checks, through another tab too', async () => {
    const { app, owner } = await open(CHECKS, checks(90));
    await click(within(modal()!).getByRole('columnheader', { name: /^State/ }));
    await filter('linux');
    await scroll('.records-scroller', 300);
    const before = seen();
    const same = () => {
      expect([sorted(), field().value, scroller('.records-scroller').scrollTop]).toEqual(['ascending', 'linux', 300]);
      expect(seen()).toEqual(before);
    };
    expect(before.every((name) => name.startsWith('linux'))).toBe(true);
    same();
    await reload(owner, '900');
    same();
    await click(screen.getByRole('tab', { name: 'Diff' }));
    await click(screen.getByRole('tab', { name: 'Checks' }));
    await reload(owner, '901');
    same();
    await click(button('Close'));
    await app.open('12', viewsOf('12'), 'Checks');
    expect([sorted(), field().value, scroller('.records-scroller').scrollTop]).toEqual(['none', '', 0]);
  });

  it('says so when the filter it kept hides every row', async () => {
    const { owner } = await open(CHECKS, checks(9));
    await filter('linux');
    DRAWN.checks = [check(1, 'mac'), check(2, 'mac')];
    await reload(owner, '900');
    expect([seen(), field().value]).toEqual([[], 'linux']);
    expect(modal()!.textContent).toMatch(/0 of 2/);
    await filter('');
    expect(seen()).toHaveLength(2);
  });

  it('keeps the position of a list', async () => {
    const { app, owner } = await open(LIST, Array.from({ length: 90 }, (_, n) => ({ title: `Check ${n}` })));
    await scroll('[data-testid="view-list"]', 300);
    await reload(owner, '900');
    expect(scroller('[data-testid="view-list"]').scrollTop).toBe(300);
    await click(screen.getByRole('tab', { name: 'Diff' }));
    await click(screen.getByRole('tab', { name: 'Checks' }));
    expect(scroller('[data-testid="view-list"]').scrollTop).toBe(300);
    await click(button('Close'));
    await app.open('12', viewsOf('12'), 'Checks');
    expect(scroller('[data-testid="view-list"]').scrollTop).toBe(0);
  });
});
