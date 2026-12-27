import { act, createEvent, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';
import { defaultClientState } from '../../src/model/clientState';
import { parseDecimalU64 as id } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import type { DetailView, PanelSummary, SelectionReply } from '../../src/model/panels';
import { parseDescriptor, parseResult, type JsonObject } from '../../src/model/records';
import { giveBackFocus } from '../../src/renderers/view/viewEvents';
import type { ViewEvent } from '../../src/renderers/view/viewEvents';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { holdDetailActivations, MemoryPanelPort, type HeldDetail } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const trusted = vi.hoisted(() => new WeakSet<Event>());
vi.mock(import('../../src/renderers/view/viewEvents'), async (original) => {
  const events = await original();
  return {
    ...events,
    // jsdom cannot create trusted input. Mark only the events standing in for physical input.
    isTrustedViewInput: (event: ViewEvent) => trusted.has(event) || events.isTrustedViewInput(event),
  };
});

afterEach(() => vi.restoreAllMocks());

const PATH = '/src/alpha';
const NATIVE = id('7');
const REF = { backend: 'github', site: 'github.com', scope: 'acme/widget', id: '9' };
const URL = 'https://example.com/related';
const linkedIssue = { label: 'Next item', rel: 'implements', type: 'issue', ref: REF };
const issueKind = JSON.parse(readFileSync(resolve(
  import.meta.dirname, '../../../../crates/combined/src/core/kinds/issue-detail.json',
), 'utf8')) as JsonObject;
const listKind: JsonObject = {
  record: 'combine/issue@1',
  selection: { sets: 'selected_issue', value: '/ref' },
  view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'select', value: '/ref' }] } },
};
const sourceIssue = {
  ref: { ...REF, id: '1' }, title: 'Original issue', state: 'Open', assignees: [], labels: [],
  updated_at: '2026-01-01T00:00:00Z', url: 'https://github.com/acme/widget/issues/1',
};

function listed(panel: string, resultId: string, kind: 'issue-detail' | 'issue-list' = 'issue-detail'): PanelSummary {
  return {
    id: panel, title: panel, renderer: 'records', revision: id('1'),
    state: 'validated', error: null, lifetime: 'persistent', createdBy: null,
    plugin: {
      reference: `github@2/${kind}`,
      kind: { id: `combine/${kind}`, hash: (kind === 'issue-list' ? 'ab' : 'cd').repeat(32) },
      manifestHash: null, refresh: null,
      announcement: {
        resultId: id(resultId), generation: id('1'), targetGeneration: id('1'),
        descriptorHash: '1a'.repeat(32), recordType: kind === 'issue-list' ? 'combine/issue@1' : 'combine/issue_detail@1',
        bytes: 100, records: 1, errors: 0, recordsCapped: false, asOfMs: 1, finishedMs: 1,
        mark: 'current', freshPublication: true,
      },
    },
  };
}

function detail(view: PanelSummary, title: string): DetailView {
  return { panel: view.id, title, error: view.error, state: view.state, plugin: view.plugin! };
}

function record(link: JsonObject | null, title = sourceIssue.title, list: 'detail' | 'record' = 'detail'): JsonObject {
  const links = link === null ? [] : [{ label: 'Previous entry', rel: 'implements', url: 'https://example.com/first' }, link];
  return {
    issue: { ...sourceIssue, title, ...(list === 'record' ? { links } : {}) },
    body_markdown: '', comments: [], ...(list === 'detail' ? { links } : {}),
  };
}

async function draw(
  port: MemoryPanelPort, offered: PanelSummary, records: JsonObject[], definition: JsonObject | null = issueKind,
) {
  const plugin = offered.plugin!;
  const announcement = plugin.announcement!;
  const pull = () => port.resultSends.find(({ panel, resultId }) => panel === offered.id && resultId === announcement.resultId);
  const count = port.kindSends.length;
  await waitFor(() => expect(pull()).toBeDefined());
  await act(async () => pull()!.resolve({
    space: PATH, panel: offered.id, resultId: announcement.resultId,
    descriptorHash: announcement.descriptorHash, kindHash: plugin.kind!.hash,
    descriptor: parseDescriptor({ record_type: announcement.recordType })!,
    result: parseResult({ records })!, appended: id('0'), linesDropped: id('0'),
  }));
  if (definition === null) return; // A redraw of the same kind reuses its pulled definition.
  await waitFor(() => expect(port.kindSends[count]?.hash).toBe(plugin.kind!.hash));
  await act(async () => port.kindSends[count]!.resolve(definition));
}

function userInput(element: HTMLElement, via: 'click' | 'enter' = 'click') {
  const event = via === 'click' ? createEvent.click(element) : createEvent.keyDown(element, { key: 'Enter' });
  trusted.add(event);
  fireEvent(element, event);
}

const modal = () => screen.queryByTestId('detail-modal');
const linkControl = () => screen.getByRole('link', { name: 'Open Next item detail' });
const browserControl = () => screen.getByRole('link', { name: 'Open Next item in browser' });
const loadingView = (panel = '@detail/3/0', title = 'Related issue'): DetailView => {
  const view = listed(panel, '30');
  return { ...detail(view, title), state: 'fetching', plugin: { ...view.plugin!, announcement: null } };
};

async function mount(source: PanelSummary, other: readonly PanelSummary[] = [], otherTile = false) {
  // In a foreground window, removing the focused node resets activeElement, not window focus.
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  const panels = new MemoryPanelPort();
  const owners = holdDetailActivations(panels);
  const layout = new MemoryLayoutPort();
  const state = new MemoryClientStatePort(new Map([[HOST_A, {
    ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: id('1') },
  }]]));
  const openUrl = vi.fn(async (_url: string) => {});
  let request: ReturnType<typeof id> | null = null;
  layout.onWatch = (_host, _path, current) => { request = current; };
  const layoutSnapshot: LayoutSnapshot = {
    space: PATH, layoutRevision: id('1'), readOnly: false, error: null, dropped: null,
    tabs: oneTab(otherTile ? {
      type: 'split', dir: 'h', ratio: 0.5,
      a: { type: 'tile', id: 'main', panels: [source.id], active: source.id },
      b: { type: 'tile', id: 'other', panels: other.map(({ id }) => id), active: other[0]!.id },
    } : { type: 'tile', id: 'main', panels: [source.id, ...other.map(({ id }) => id)], active: source.id }),
  };
  render(<App port={new MemoryHostsPort(snapshot([
    host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH), space(HOST_A, '/src/beta')]),
  ]))} clientStatePort={state} layoutPort={layout} panelPort={panels} terminalPort={new MemoryTerminalPort()}
    openUrlPort={{ openUrl }} />);
  await waitFor(() => expect(request).not.toBeNull());
  const offer = (entries: readonly PanelSummary[], answer = false) => act(() => panels.emit({
    kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: answer ? request : null,
    list: { space: PATH, panels: [...entries], closedPanels: [], skipped: [], error: null },
  }));
  act(() => layout.push(HOST_A, layoutSnapshot));
  offer([source, ...other], true);
  const selection = () => state.stored(HOST_A).spaces[PATH]?.selectionState ?? {};
  const receipt = (reply: SelectionReply) => act(() => panels.emit(reply));
  function accept(owner: HeldDetail, value = REF, key = 'selected_issue') {
    expect(owner.relatedMutation).toEqual({
      hostId: HOST_A, nativeSession: NATIVE, space: PATH, mutation: expect.any(String), reason: 'gesture',
    });
    receipt({ ...owner.relatedMutation!, kind: 'selection_reply', key,
      outcome: 'applied', valueJson: JSON.stringify(value) });
  }
  const settle = async (owner: HeldDetail, views = [loadingView()]) => {
    await act(async () => {
      owner.update(views);
      owner.admit('opened');
    });
  };
  return { panels, owners, layout, offer, selection, openUrl, accept, settle, receipt };
}

async function placed(link: JsonObject | null, other: readonly PanelSummary[] = []) {
  const source = listed('placed', '10');
  const app = await mount(source, other);
  await draw(app.panels, source, [record(link)]);
  await screen.findByText(sourceIssue.title);
  const redraw = async (nextLink = link) => {
    const next = listed(source.id, '11');
    app.offer([next, ...other]);
    await draw(app.panels, next, [record(nextLink, 'Redrawn issue')], null);
    await screen.findByText('Redrawn issue');
  };
  return { ...app, source, redraw };
}

it('open after passive placed redraw', async () => {
  const app = await placed(linkedIssue);
  const control = linkControl();
  userInput(control);
  const [owner] = app.owners;
  expect(owner?.source).toEqual({
    sourcePanel: 'placed', firstResultId: '10', targetGeneration: '1', related: { list: 'detail', index: 1 },
    layoutTab: 'main', shownPanels: ['placed'],
  });
  expect(modal()).toBeNull();
  await app.redraw();
  expect(control.isConnected).toBe(false);
  expect(owner!.retired).toBe(false);
  app.accept(owner!);
  await app.settle(owner!);
  const heading = screen.getByRole('heading', { name: 'Related issue' });
  expect(document.activeElement).toBe(heading);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
  expect(app.panels.selections).toEqual([]);
  const mounted = modal();
  await act(async () => owner!.update([loadingView()]));
  expect(modal()).toBe(mounted);
  expect(document.activeElement).toBe(heading);
});

async function popup(link: JsonObject) {
  const list = listed('list', '5', 'issue-list');
  const app = await mount(list);
  await draw(app.panels, list, [sourceIssue], listKind);
  const row = (await screen.findByText(sourceIssue.title)).closest<HTMLElement>('[role="listitem"]')!;
  fireEvent.click(row);
  const [old] = app.owners;
  expect(old?.mutation).toBeDefined();
  app.receipt({ ...old!.mutation!, kind: 'selection_reply', outcome: 'applied' });
  const privateSource = listed('@detail/2/0', '20');
  await app.settle(old!, [detail(privateSource, 'Private source')]);
  await draw(old!.port, privateSource, [record(link, 'Private record', 'record')]);
  await screen.findByText('Private record');
  return { ...app, source: privateSource, old: old!, row };
}

const loadError = { code: 'loader_failed', message: 'That record could not be read.', line: null, column: null, snippet: null };
const failedView = (): DetailView => ({ ...loadingView(), state: 'failed', error: loadError });

async function loadDestination(owner: HeldDetail) {
  const destination = listed('@detail/3/0', '30');
  await act(async () => owner.update([detail(destination, 'Related issue')]));
  await draw(owner.port, destination, [record(null, 'Related record loaded')]);
  await screen.findByText('Related record loaded');
}

const navigationCases = [
  { name: 'url', url: true, proof: 'missing' },
  { name: 'ref/offered/loads', url: false, proof: 'valid', fails: false },
  { name: 'ref/offered/fails', url: false, proof: 'valid', fails: true },
  { name: 'ref/not-offered', url: false, proof: 'missing' },
  { name: 'ref/unsupported', url: false, proof: 'unsupported' },
  { name: 'both/offered/loads', url: true, proof: 'valid', fails: false },
  { name: 'both/offered/fails', url: true, proof: 'valid', fails: true },
  { name: 'both/not-offered', url: true, proof: 'missing' },
  { name: 'both/unsupported', url: true, proof: 'unsupported' },
] as const;

const matrix = (['placed', 'popup'] as const).flatMap((context) => navigationCases.flatMap(
  (scenario) => (['current', 'changed'] as const).map((activation) => ({
    ...scenario, context, activation, label: `${context}/${scenario.name}/${activation}`,
  })),
));

it.each(matrix)('$label', async ({ context, url, proof, activation, ...scenario }) => {
  const link = {
    label: linkedIssue.label, rel: linkedIssue.rel,
    ...(url ? { url: URL } : {}),
    ...(proof === 'valid' ? { type: linkedIssue.type, ref: REF }
      : proof === 'unsupported' ? { type: 'check', ref: REF } : {}),
  };
  const isPrivate = context === 'popup';
  const app = isPrivate ? await popup(link) : await placed(link);
  const original = modal();
  const startingOwners = app.owners.length;
  const startingSelection = app.selection();
  const initialFocus = document.activeElement;
  const browser = url ? browserControl() : null;
  const ref = proof === 'missing' ? null : linkControl();
  if (!url) expect(screen.queryByRole('link', { name: 'Open Next item in browser' })).toBeNull();
  if (ref === null) expect(screen.queryByRole('link', { name: 'Open Next item detail' })).toBeNull();
  expect(app.openUrl).not.toHaveBeenCalled();
  if (browser !== null) {
    userInput(browser);
    expect(app.openUrl.mock.calls).toEqual([[URL]]);
    expect(app.owners).toHaveLength(startingOwners);
    expect(app.selection()).toEqual(startingSelection);
    expect(modal()).toBe(original);
  }
  if (proof === 'unsupported') {
    expect(ref?.getAttribute('aria-disabled')).toBe('true');
    userInput(ref!);
    expect(document.activeElement).toBe(initialFocus);
  } else if (proof === 'valid') {
    expect(ref?.getAttribute('aria-disabled')).toBeNull();
    userInput(ref!);
    expect(document.activeElement).toBe(ref);
    expect(app.owners).toHaveLength(startingOwners + 1);
    expect(app.owners.at(-1)?.source).toEqual({
      sourcePanel: app.source.id, firstResultId: app.source.plugin!.announcement!.resultId, targetGeneration: '1',
      related: isPrivate ? { list: 'record', index: 1, sourceActivation: '2' } : { list: 'detail', index: 1 },
      layoutTab: 'main', shownPanels: [isPrivate ? 'list' : 'placed'],
    });
    expect(app.selection()).toEqual(startingSelection);
    expect(modal()).toBe(original);
  }
  expect(app.openUrl).toHaveBeenCalledTimes(url ? 1 : 0);

  if (activation === 'changed') {
    if ('redraw' in app) await app.redraw(null);
    else fireEvent.click(screen.getByTestId('detail-close'));
    const tab = screen.getByRole('tab', { name: isPrivate ? 'list' : 'placed' });
    act(() => tab.focus());
    expect(modal()).toBeNull();
    for (const obsolete of [ref, browser]) {
      if (obsolete !== null) {
        expect(obsolete.isConnected).toBe(false);
        userInput(obsolete);
      }
    }
    expect(app.openUrl).toHaveBeenCalledTimes(url ? 1 : 0);
    if (proof === 'valid') {
      const owner = app.owners.at(-1)!;
      expect(owner.retired).toBe(true);
      app.accept(owner);
      await app.settle(owner, ['fails' in scenario && scenario.fails ? failedView() : loadingView()]);
      expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
      expect(owner.port.resultSends).toEqual([]);
      expect(modal()).toBeNull();
    } else {
      expect(app.owners).toHaveLength(startingOwners);
      expect(app.selection()).toEqual(startingSelection);
    }
    expect(document.activeElement).toBe(tab);
  } else if (proof === 'valid') {
    const owner = app.owners.at(-1)!;
    app.accept(owner);
    await app.settle(owner);
    expect(modal()).not.toBe(original);
    const heading = screen.getByRole('heading', { name: 'Related issue' });
    expect(document.activeElement).toBe(heading);
    if ('fails' in scenario && scenario.fails) {
      await act(async () => owner.update([failedView()]));
      expect(within(modal()!).getByRole('alert').textContent).toContain(loadError.message);
    } else await loadDestination(owner);
    expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
    expect(document.activeElement).toBe(heading);
  } else {
    expect(app.owners).toHaveLength(startingOwners);
    expect(app.selection()).toEqual(startingSelection);
    expect(modal()).toBe(original);
    expect(document.activeElement).toBe(initialFocus);
  }
  expect(app.panels.selections).toHaveLength(isPrivate ? 1 : 0);
});

it('open', async () => {
  const app = await placed(linkedIssue);
  const control = linkControl();
  userInput(control);
  const [owner] = app.owners;
  app.accept(owner!);
  expect(modal()).toBeNull();
  await app.settle(owner!);
  expect(modal()).not.toBeNull();
  await loadDestination(owner!);
  fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
  expect(modal()).toBeNull();
  expect(document.activeElement).toBe(control);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
});

it('close falls back to the panel when the origin link was disabled in place', async () => {
  const app = await placed(linkedIssue);
  const control = linkControl();
  userInput(control);
  const [owner] = app.owners;
  app.accept(owner!);
  await app.settle(owner!);
  await loadDestination(owner!);
  const heading = screen.getByRole('heading', { name: 'Related issue' });
  // The source's refresh fails: the placed draw stays shown, greyed, and its offer is no longer current,
  // so the same link is disabled in place while the popup is open.
  const announcement = app.source.plugin!.announcement!;
  app.offer([{ ...app.source, plugin: { ...app.source.plugin!, announcement: { ...announcement, mark: 'failed' } } }]);
  const panel = control.closest<HTMLElement>('.data-panel[data-panel-id]')!;
  await waitFor(() => expect(control.getAttribute('aria-disabled')).toBe('true'));
  expect(control.isConnected).toBe(true);
  expect(control.hasAttribute('tabindex')).toBe(false);
  expect(panel.dataset.panelId).toBe(app.source.id);
  expect(screen.getByText(sourceIssue.title).isConnected).toBe(true);
  expect(modal()).not.toBeNull();
  expect(document.activeElement).toBe(heading);
  fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
  expect(modal()).toBeNull();
  expect(document.activeElement).toBe(panel);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
});

it('replace', async () => {
  const app = await popup({ ...linkedIssue, type: 'pull_request' });
  const original = modal();
  userInput(linkControl());
  const owner = app.owners[1]!;
  app.accept(owner, REF, 'selected_pr');
  expect(modal()).toBe(original);
  await app.settle(owner, [
    { ...loadingView('@detail/3/0', 'Pull request detail'), plugin: {
      ...loadingView().plugin, kind: { id: 'combine/pr-detail', hash: 'aa'.repeat(32) },
    } },
    { ...loadingView('@detail/3/1', 'Pull request checks'), plugin: {
      ...loadingView().plugin, kind: { id: 'combine/checks', hash: 'bb'.repeat(32) },
    } },
    { ...loadingView('@detail/3/2', 'Pull request diff'), plugin: {
      ...loadingView().plugin, kind: { id: 'combine/diff', hash: 'cc'.repeat(32) },
    } },
  ]);
  const replacement = modal()!;
  expect(replacement).not.toBe(original);
  const heading = within(replacement).getByRole('heading', { name: 'Pull request detail' });
  expect(document.activeElement).toBe(heading);
  expect(within(replacement).getByRole('tab', { name: 'Detail', selected: true })).toBeTruthy();
  expect(within(replacement).getByRole('tab', { name: 'Checks', selected: false })).toBeTruthy();
  act(() => app.old.retire());
  expect(modal()).toBe(replacement);
  expect(document.activeElement).toBe(heading);
  expect(app.selection()).toMatchObject({ selected_pr: JSON.stringify(REF), selected_issue: JSON.stringify(sourceIssue.ref) });
  fireEvent.click(screen.getByTestId('detail-close'));
  expect(document.activeElement).toBe(app.row);
});

it('replacement load failed', async () => {
  const app = await popup(linkedIssue);
  userInput(linkControl());
  const owner = app.owners[1]!;
  app.accept(owner);
  await app.settle(owner, [failedView()]);
  expect(within(modal()!).getByRole('alert').textContent).toContain(loadError.message);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
});

it('replace after passive private retirement', async () => {
  const app = await popup(linkedIssue);
  const control = linkControl();
  userInput(control);
  const owner = app.owners[1]!;
  act(() => app.old.update([]));
  expect(control.isConnected).toBe(false);
  expect(modal()).toBeNull();
  expect(owner.retired).toBe(false);
  app.accept(owner);
  await app.settle(owner);
  const replacement = modal();
  const heading = screen.getByRole('heading', { name: 'Related issue' });
  expect(document.activeElement).toBe(heading);
  await loadDestination(owner);
  expect(modal()).toBe(replacement);
  expect(document.activeElement).toBe(heading);
});

it('source loss plus newer intent cannot present', async () => {
  const app = await popup(linkedIssue);
  userInput(linkControl());
  const owner = app.owners[1]!;
  act(() => app.old.update([]));
  const tab = screen.getByRole('tab', { name: 'list' });
  act(() => tab.focus());
  app.accept(owner);
  await app.settle(owner);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
  expect(modal()).toBeNull();
  expect(document.activeElement).toBe(tab);
});

it('focus a newer draw gives back is no newer intent', async () => {
  const app = await popup(linkedIssue);
  userInput(linkControl());
  const owner = app.owners[1]!;
  act(() => app.old.update([]));
  act(() => giveBackFocus(screen.getByRole('tab', { name: 'list' })));
  app.accept(owner);
  await app.settle(owner);
  expect(modal()).not.toBeNull();
});

it('private source retired but no destination is announced', async () => {
  const app = await popup(linkedIssue);
  userInput(linkControl());
  const owner = app.owners[1]!;
  act(() => app.old.update([]));
  const focus = document.activeElement;
  app.accept(owner);
  await act(async () => owner.admit('unavailable'));
  const notice = screen.getByTestId('related-detail-notice');
  expect(notice.getAttribute('role')).toBe('status');
  expect(notice.textContent).toBe('No detail is available for this related record.');
  expect(modal()).toBeNull();
  expect(document.activeElement).toBe(focus);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
  fireEvent.click(screen.getByRole('button', { name: 'beta' }));
  expect(screen.queryByTestId('related-detail-notice')).toBeNull();
});

it.each(['busy', 'not_ready'] as const)('does not announce %s after a newer focus intent', async (outcome) => {
  const app = await popup(linkedIssue);
  userInput(linkControl());
  const owner = app.owners[1]!;
  act(() => app.old.update([]));
  const tab = screen.getByRole('tab', { name: 'list' });
  act(() => tab.focus());
  app.accept(owner);
  await act(async () => owner.admit(outcome));
  expect(screen.queryByTestId('related-detail-notice')).toBeNull();
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
  expect(document.activeElement).toBe(tab);
});

it('does not reduce or announce a late related receipt in a replacement watch', async () => {
  const app = await placed(linkedIssue);
  userInput(linkControl());
  const owner = app.owners[0]!;
  fireEvent.click(screen.getByRole('button', { name: 'beta' }));
  await waitFor(() => expect(app.layout.calls.at(-1)).toMatchObject({ kind: 'watch', space: '/src/beta' }));
  app.accept(owner);
  await act(async () => owner.admit('not_ready'));
  expect(app.selection()).toEqual({});
  expect(screen.queryByTestId('related-detail-notice')).toBeNull();
  expect(modal()).toBeNull();
});

it('pinned inactive', async () => {
  const app = await placed(linkedIssue, [listed('pinned', '20')]);
  const control = linkControl();
  const tab = screen.getByRole('tab', { name: 'pinned', selected: false });
  userInput(control);
  const owner = app.owners[0]!;
  app.accept(owner);
  await act(async () => owner.admit('pinned'));
  expect(document.activeElement).toBe(control);
  expect(tab.getAttribute('aria-selected')).toBe('false');
  expect(modal()).toBeNull();
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
  expect(app.panels.resultSends.every((call) => call.panel !== 'pinned')).toBe(true);
});

it('pinned load failed', async () => {
  const pin = listed('pinned', '20');
  const app = await placed(linkedIssue, [pin]);
  const control = linkControl();
  userInput(control);
  const owner = app.owners[0]!;
  app.accept(owner);
  await act(async () => owner.admit('pinned'));
  app.offer([app.source, { ...pin, state: 'failed', error: loadError, plugin: { ...pin.plugin!, announcement: null } }]);
  expect(document.activeElement).toBe(control);
  expect(modal()).toBeNull();
  fireEvent.click(screen.getByRole('tab', { name: 'pinned' }));
  expect(screen.getByRole('alert').textContent).toContain(loadError.message);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
});

it('a deliberate tab change supersedes a pending related presentation without rolling back selection', async () => {
  const app = await placed(linkedIssue, [listed('other', '20')]);
  userInput(linkControl());
  const owner = app.owners[0]!;
  fireEvent.click(screen.getByRole('tab', { name: 'other' }));
  expect(owner.retired).toBe(true);
  app.accept(owner);
  await app.settle(owner);
  expect(screen.getByRole('tab', { name: 'other', selected: true })).toBeTruthy();
  expect(modal()).toBeNull();
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
});

it('uses the destination approval sheet without undoing selection when review is cancelled', async () => {
  const app = await placed(linkedIssue);
  userInput(linkControl());
  const owner = app.owners[0]!;
  app.accept(owner);
  await app.settle(owner, [{ ...loadingView(), state: 'untrusted' }]);
  const review = screen.getByRole('button', { name: 'Review and approve' });
  fireEvent.click(review);
  expect(owner.port.manifestSends).toEqual([expect.objectContaining({ space: PATH, panel: '@detail/3/0' })]);
  expect(app.panels.manifestSends).toEqual([]);
  const cancel = within(screen.getByRole('dialog', { name: /^Approve / })).getByRole('button', { name: 'Cancel' });
  expect(document.activeElement).toBe(cancel);
  fireEvent.click(cancel);
  expect(document.activeElement).toBe(review);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
});

it('same Ref retires old row absence', async () => {
  const source = listed('placed', '10');
  const list = listed('list', '20', 'issue-list');
  const app = await mount(source, [list], true);
  await draw(app.panels, source, [record(linkedIssue)]);
  await screen.findByRole('link', { name: 'Open Next item detail' });
  await draw(app.panels, list, [{ ...sourceIssue, title: 'Setting row', ref: REF }], listKind);
  fireEvent.click((await screen.findByText('Setting row')).closest<HTMLElement>('[role="listitem"]')!);
  const [rowOwner] = app.owners;
  app.receipt({ ...rowOwner!.mutation!, kind: 'selection_reply', outcome: 'applied' });
  await act(async () => rowOwner!.admit('pinned'));
  userInput(linkControl());
  const owner = app.owners[1]!;
  const missing = listed(list.id, '21', 'issue-list');
  app.offer([source, missing]);
  await draw(app.panels, missing, [{ ...sourceIssue, title: 'Another list row' }], null);
  await screen.findByText('Another list row');
  expect(app.panels.selections).toHaveLength(1);
  app.accept(owner);
  await act(async () => owner.admit('pinned'));
  expect(app.panels.selections).toHaveLength(1);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(REF) });
});

it('missing URL', async () => {
  const app = await placed(linkedIssue);
  expect(screen.queryByRole('link', { name: 'Open Next item in browser' })).toBeNull();
  userInput(linkControl());
  expect(app.owners[0]?.relatedMutation).toBeDefined();
  expect(app.openUrl).not.toHaveBeenCalled();
});

it('guarded URL', async () => {
  const url = 'file:///not-opened';
  const app = await placed({ ...linkedIssue, url });
  app.openUrl.mockRejectedValueOnce(new Error('the opener refused this URL'));
  const location = window.location.href;
  userInput(browserControl());
  expect(app.openUrl.mock.calls).toEqual([[url]]);
  expect(window.location.href).toBe(location);
  expect(app.owners).toEqual([]);
  expect(screen.queryByRole('alert')).toBeNull();
});

it('keyboard/browser', async () => {
  const app = await popup({ ...linkedIssue, url: URL });
  const browser = browserControl();
  act(() => browser.focus());
  fireEvent.keyDown(browser, { key: 'Enter' }); // Synthetic input cannot open either action.
  expect(app.openUrl).not.toHaveBeenCalled();
  userInput(browser, 'enter');
  expect(app.openUrl.mock.calls).toEqual([[URL]]);
  expect(app.owners).toEqual([app.old]);
  expect(document.activeElement).toBe(browser);
});

it('keyboard/ref', async () => {
  const app = await popup({ ...linkedIssue, url: URL });
  const ref = linkControl();
  act(() => ref.focus());
  fireEvent.keyDown(ref, { key: 'Enter' });
  expect(app.owners).toEqual([app.old]);
  userInput(ref, 'enter');
  const repeat = createEvent.keyDown(ref, { key: 'Enter', repeat: true });
  trusted.add(repeat);
  fireEvent(ref, repeat);
  expect(app.owners).toHaveLength(2);
  expect(app.owners[1]?.relatedMutation).toBeDefined();
  expect(app.openUrl).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(ref);
});

it('no draw navigation', async () => {
  const app = await popup({ ...linkedIssue, url: URL });
  const next = listed(app.source.id, '22');
  await act(async () => app.old.update([detail(next, 'Private source')]));
  await draw(app.old.port, next, [record({ ...linkedIssue, url: URL }, 'Refreshed without input', 'record')], null);
  await screen.findByText('Refreshed without input');
  fireEvent.click(linkControl());
  fireEvent.click(browserControl());
  expect(app.owners).toEqual([app.old]);
  expect(app.openUrl).not.toHaveBeenCalled();
  expect(app.panels.selections).toHaveLength(1);
  expect(app.old.port.emitRequests).toEqual([]);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(sourceIssue.ref) });
});

it('correlates a source refusal without a key and keeps the old popup usable', async () => {
  const app = await popup({ ...linkedIssue, url: URL });
  const original = modal();
  const control = linkControl();
  userInput(control);
  const owner = app.owners[1]!;
  const error = {
    ...owner.relatedMutation!, kind: 'selection_reply', key: '', outcome: 'unavailable', code: 'result_gone',
    message: 'The exact offered link is gone.',
  } as const;
  app.receipt({ ...error, mutation: 'unrelated' });
  expect(screen.queryByTestId('related-ref-refusal')).toBeNull();
  app.receipt(error);
  expect(screen.getByTestId('related-ref-refusal').textContent).toBe(error.message);
  expect(owner.retired).toBe(true);
  expect(app.old.isLive()).toBe(true);
  expect(modal()).toBe(original);
  expect(document.activeElement).toBe(control);
  expect(app.selection()).toMatchObject({ selected_issue: JSON.stringify(sourceIssue.ref) });
  expect(app.panels.selections).toHaveLength(1);
  userInput(browserControl());
  expect(app.openUrl.mock.calls).toEqual([[URL]]);
});
