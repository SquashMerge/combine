import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { listen, type Event } from '@tauri-apps/api/event';
import { createTauriPluginManagementPort } from '../../src/ipc/pluginManagement';
import { createTauriSpaceManagementPort } from '../../src/ipc/spaceManagement';
import { createTauriTerminalActionPort } from '../../src/ipc/terminalActions';
import { defaultClientState, type ClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { ManagementOp } from '../../src/model/spaceManagement';
import { App } from '../../src/shell/App';
import contract from '../fixtures/ipc-contract.json';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';
import { chooseIn, openList } from '../support/select';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const connected = { kind: 'connected' } as const;
const local = host('mac', HOST_A, connected, [space(HOST_A, '/home/local')], { id: 'herdr-core', instance: 'core-local' });
const remote = {
  ...host('remote', HOST_B, connected, [space(HOST_B, '/home/remote')], { id: 'herdr-core', instance: 'core-a' }),
  connectionNumber: '9007199254740993' as DecimalU64,
};
const managed = { id: 'sp1', name: '<Build>', folder: '/work' };
const peer = { ...managed, id: 'sp2' };
const OFFER = '18446744073709551615';
const INCARNATION = '9007199254740999';

interface Call {
  command: string;
  hostId: HostId;
  expected: { connectionNumber: DecimalU64; instance: string };
  request: string;
  op?: ManagementOp;
  terminal?: string;
  space?: string;
}

let calls: Call[];
let listeners: Map<string, (event: Event<unknown>) => void>;

beforeEach(() => {
  installTerminalDom();
  vi.resetAllMocks();
  calls = [];
  listeners = new Map();
  vi.mocked(listen).mockImplementation(async (name, listener) => {
    listeners.set(name, listener as (event: Event<unknown>) => void);
    return () => { listeners.delete(name); };
  });
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    expect(command === contract.commands.manageHerdrSpaces || command === contract.commands.endTerminal).toBe(true);
    const request = String(calls.length + 1);
    calls.push({ ...(args as Omit<Call, 'command' | 'request'>), command, request });
    return request;
  });
});

async function mount(selected: HostId | null = HOST_A, hosts = [local, remote], panelPort?: MemoryPanelPort) {
  const hostsPort = new MemoryHostsPort(snapshot(hosts));
  const layout = new MemoryLayoutPort();
  const state = new Map<HostId, ClientState>();
  if (selected !== null) {
    state.set(selected, {
      ...defaultClientState(),
      lastSpace: { spaceId: selected === HOST_A ? '/home/local' : '/home/remote', selectedAtMs: '1' as DecimalU64 },
    });
  }
  render(<App port={hostsPort} clientStatePort={new MemoryClientStatePort(state)}
    layoutPort={layout} terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory}
    spaceManagementPort={createTauriSpaceManagementPort()} pluginManagementPort={createTauriPluginManagementPort()}
    terminalActionPort={createTauriTerminalActionPort()}
    {...(panelPort === undefined ? {} : { panelPort })} />);
  await screen.findByTestId('space-new');
  if (selected !== null) await waitFor(() => expect(layout.calls[0]).toMatchObject({ kind: 'watch', hostId: selected }));
  return { hostsPort, layout };
}

const button = (name: string, node: HTMLElement = document.body) => within(node).getByRole('button', { name }) as HTMLButtonElement;
const click = (name: string, node?: HTMLElement) => fireEvent.click(button(name, node), { detail: 1 });
const selectHost = (hostId: HostId) => chooseIn(screen.getByTestId('space-management-host'), hostId);
const text = (selector: string, value: string) => fireEvent.change(screen.getByTestId(selector), { target: { value } });
const value = (testId: string) => (screen.getByTestId(testId) as HTMLInputElement).value;
const rows = () => within(screen.getByRole('list', { name: 'Folders' })).getAllByRole('listitem').map((entry) => entry.textContent);
const row = (spaceId = managed.id) => document.querySelector<HTMLElement>(`[data-space-id="${spaceId}"]`)!;

async function call(n: number, op?: object, hostId = HOST_A): Promise<Call> {
  await waitFor(() => expect(calls.length).toBeGreaterThanOrEqual(n));
  const request = calls[n - 1]!;
  expect(request).toMatchObject({ hostId, ...(op === undefined ? {} : { command: contract.commands.manageHerdrSpaces, op }) });
  return request;
}

function emit(request: Call, payload: object) {
  const event = request.command === contract.commands.endTerminal ? contract.terminalActionsEvent : contract.spaceManagementEvent;
  listeners.get(event)?.({ event, id: 1, payload: {
    hostId: request.hostId, connectionNumber: request.expected.connectionNumber, request: request.request, ...payload,
  } });
}

async function result(request: Call, body: object) {
  await act(async () => emit(request, { result: body }));
}

const inventory = (spaces = [managed]) => ({ type: 'inventory', spaces });
const directory = (path = '/work', entries = [{ name: 'work', path: '/work' }], truncated = false) =>
  ({ type: 'directory', path, parent: path === '/' ? null : '/', entries, truncated });
const preview = (space = managed, terminals: object[] = [], dependents: object[] = []) =>
  ({ type: 'close_preview', space, offer: OFFER, terminals, dependents });
const dependent = {
  terminal: { id: 'hc:child', name: 'Child shell', attention: 'blocked' },
  space_name: 'Child space',
};

async function openNewThroughBrowse(hostId = HOST_A) {
  click('New space…');
  text('space-name', ' Build ');
  text('space-folder', '/work');
  click('Browse');
  await result(await call(1, { type: 'browse', path: '/work' }, hostId), directory());
}

async function openManage(spaces = [managed]) {
  click('Manage spaces…');
  await result(await call(1, { type: 'inventory' }), inventory(spaces));
}

async function startClose() {
  click('Close space…', row());
  await result(await call(2, { type: 'preview_close', space: managed.id }), preview());
  click('Close space');
  return call(3, { type: 'close', space: managed.id, offer: OFFER });
}

it('creates_and_confirms_close_through_app_ipc', async () => {
  const { layout } = await mount();
  await openNewThroughBrowse();
  click('Create');
  await result(await call(2, { type: 'create', name: 'Build', folder: '/work' }), {
    type: 'created', space: managed, terminal: 'hc:new',
  });
  await result(await call(3, { type: 'inventory' }), inventory([managed, peer]));
  expect(screen.getByRole('dialog', { name: 'Manage spaces' })).toBeTruthy();
  click('Close space…', row(peer.id));
  await result(await call(4, { type: 'preview_close', space: peer.id }), preview(peer));
  const confirm = button('Close space');
  fireEvent.click(confirm, { detail: 1 });
  fireEvent.click(confirm, { detail: 2 });
  await result(await call(5, { type: 'close', space: peer.id, offer: OFFER }), {
    type: 'closed', space: peer, ended_count: 0,
  });
  await result(await call(6, { type: 'inventory' }), inventory());
  expect(row(peer.id)).toBeNull();
  expect(row(managed.id)).not.toBeNull();
  expect(calls).toHaveLength(6);
  expect(layout.calls).toEqual([{ kind: 'watch', hostId: HOST_A, space: '/home/local' }]);
  expect(document.querySelectorAll('.button-primary')).toHaveLength(0);
});

it('selects_remote_host_and_browses', async () => {
  await mount(null);
  click('New space…');
  expect(calls).toHaveLength(0);
  expect(screen.getByText('Choose the host that owns the space.')).toBeTruthy();
  selectHost(HOST_A);
  click('Browse');
  const oldHost = await call(1, { type: 'browse', path: '~' });
  selectHost(HOST_B);
  expect((screen.getByTestId('space-folder') as HTMLInputElement).value).toBe('');
  await result(oldHost, directory('/'));
  expect(screen.queryByRole('list', { name: 'Folders' })).toBeNull();
  click('Browse');
  const root = await call(2, { type: 'browse', path: '~' }, HOST_B);
  expect(root.expected).toEqual({ connectionNumber: remote.connectionNumber, instance: 'core-a' });
  await result(root, directory('/', [{ name: 'work', path: '/work' }], true));
  expect(screen.getByText(/This list is incomplete/)).toBeTruthy();
  click('work');
  const oldPath = await call(3, { type: 'browse', path: '/work' }, HOST_B);
  text('space-folder', '/explicit-link');
  await result(oldPath, directory());
  expect(screen.queryByRole('list', { name: 'Folders' })).toBeNull();
  click('Browse');
  await result(await call(4, { type: 'browse', path: '/explicit-link' }, HOST_B), directory('/explicit-link', []));
  text('space-name', 'Remote build');
  click('Create');
  await result(await call(5, { type: 'create', folder: '/explicit-link', name: 'Remote build' }, HOST_B),
    { type: 'refused', code: 'invalid_directory', message: 'Folder disappeared' });
  expect(screen.getByRole('alert').textContent).toContain('remote:');
  expect(calls.slice(1).every((request) => request.hostId === HOST_B)).toBe(true);
});

it.each(['New space…', 'Manage spaces…'])('closes %s with the × alone, before and after a host is chosen', async (name) => {
  for (const host of [null, HOST_A]) {
    await mount(null);
    click(name);
    if (host !== null) selectHost(host);
    const dialog = screen.getByRole('dialog');
    const close = within(dialog).getByRole('button', { name: 'Close' });
    expect([close.textContent, close.className, close.closest('header') !== null]).toEqual(['×', 'popup-close', true]);
    expect(within(dialog).queryByRole('button', { name: 'Done' })).toBeNull();
    fireEvent.click(close);
    expect(screen.queryByRole('dialog')).toBeNull();
    cleanup();
  }
});

it.each(['New space…', 'Manage spaces…'])('keeps Tab from an open list inside %s', async (name) => {
  await mount(null);
  click(name);
  // Until a host is chosen its field is the last control.
  const host = screen.getByTestId('space-management-host');
  const list = openList(host);
  expect(list.contains(document.activeElement)).toBe(true);
  expect(fireEvent.keyDown(document.activeElement!, { key: 'Tab' })).toBe(false);
  expect(host.getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(button('Close'));
  // Back from the ×, and from the list to it.
  fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey: true });
  expect(document.activeElement).toBe(host);
  openList(host);
  fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey: true });
  expect(document.activeElement).toBe(button('Close'));
});

it('creates from a typed folder without Browse', async () => {
  await mount();
  click('New space…');
  click('Create');
  expect(screen.getByRole('alert').textContent).toContain('Enter an absolute folder path');
  text('space-name', ' ');
  click('Create');
  const alerts = () => screen.getAllByRole('alert').map((alert) => alert.textContent);
  expect(alerts()).toContainEqual(expect.stringContaining('A space needs a name'));
  text('space-name', 'a / b');
  click('Create');
  expect(alerts()).toContainEqual(expect.stringContaining('can’t hold “ / ”'));
  text('space-name', 'Build');
  expect(calls).toHaveLength(0);
  text('space-folder', '/missing');
  click('Create');
  await result(await call(1, { type: 'browse', path: '/missing' }),
    { type: 'refused', code: 'invalid_directory', message: 'Not a readable folder' });
  expect(screen.getByRole('alert').textContent).toContain('Not a readable folder');
  text('space-folder', '/work');
  click('Create');
  await result(await call(2, { type: 'browse', path: '/work' }), directory());
  await result(await call(3, { type: 'create', name: 'Build', folder: '/work' }), {
    type: 'created', space: managed, terminal: 'hc:new',
  });
  await result(await call(4, { type: 'inventory' }), inventory());
  expect(row()).not.toBeNull();
  expect(calls).toHaveLength(4);
});

it('asks for the host only when there are more to choose from', async () => {
  const { hostsPort } = await mount(null, [local]);
  click('New space…');
  // The only host is taken without asking, and named at the folder.
  expect(screen.queryByTestId('space-management-host')).toBeNull();
  expect(document.activeElement).toBe(screen.getByLabelText('Folder on mac'));
  text('space-folder', '/work');
  act(() => hostsPort.push(snapshot([local, remote], '2')));
  expect((screen.getByTestId('space-management-host') as HTMLButtonElement).value).toBe(HOST_A);
  expect(value('space-folder')).toBe('/work');
  click('Close');
  act(() => {
    hostsPort.push(snapshot([local], '3'));
    hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 });
  });
  click('New space…');
  expect(screen.getByText('mac is not connected.')).toBeTruthy();
  expect(document.activeElement).toBe(button('Close'));
});

it('starts in Folder, before Browse and Name, and stays at Host after a host is picked', async () => {
  await mount();
  click('New space…');
  const folder = screen.getByTestId('space-folder');
  expect(document.activeElement).toBe(folder);
  const order = [...screen.getByRole('dialog').querySelectorAll('button, input')].flatMap((entry) => entry.getAttribute('data-testid') ?? []);
  expect(order).toEqual(['space-management-host', 'space-folder', 'space-browse', 'space-name', 'space-create']);
  selectHost(HOST_B);
  expect(document.activeElement).toBe(screen.getByTestId('space-management-host'));
});

it('names the space after its folder until the user types a name', async () => {
  await mount();
  click('New space…');
  for (const [folder, name] of [['/src/shop/', 'shop'], ['/', ''], ['~', ''], ['~/src', 'src'], ['', ''], ['/work', 'work']] as const) {
    text('space-folder', folder);
    expect(value('space-name')).toBe(name);
  }
  click('Create');
  await result(await call(1, { type: 'browse', path: '/work' }), directory());
  await result(await call(2, { type: 'create', name: 'work', folder: '/work' }),
    { type: 'refused', code: 'invalid_directory', message: 'Folder disappeared' });
  text('space-name', 'Mine');
  text('space-folder', '/other');
  expect(value('space-name')).toBe('Mine');
  // An emptied name is the user's too.
  text('space-name', '');
  text('space-folder', '/work');
  expect(value('space-name')).toBe('');
});

it('drops what was wrong with the name once the folder gives one', async () => {
  await mount();
  click('New space…');
  text('space-folder', '/');
  click('Browse');
  await result(await call(1, { type: 'browse', path: '/' }), directory('/', [{ name: 'src', path: '/src' }]));
  click('Create');
  expect(screen.getByRole('alert').textContent).toContain('A space needs a name');
  click('src');
  await result(await call(2, { type: 'browse', path: '/src' }), directory('/src', []));
  expect(value('space-name')).toBe('src');
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByTestId('space-name').getAttribute('aria-invalid')).toBe('false');
});

it('waits for no other host than its own', async () => {
  await mount();
  fireEvent.contextMenu(document.querySelector('.space-button')!, { button: 2 });
  await call(1, { type: 'inventory' });
  fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
  click('New space…');
  selectHost(HOST_B);
  text('space-folder', '/work');
  click('Browse');
  await call(2, { type: 'browse', path: '/work' }, HOST_B);
});

it('browses from the home folder, with the parent folder first', async () => {
  await mount();
  click('New space…');
  click('Browse');
  expect(value('space-folder')).toBe('');
  const home = { ...directory('/Users/ada', [{ name: 'src', path: '/Users/ada/src' }]), parent: '/Users' };
  await result(await call(1, { type: 'browse', path: '~' }), home);
  expect([value('space-folder'), value('space-name')]).toEqual(['/Users/ada', 'ada']);
  expect(rows()).toEqual(['↑Parent folder', 'src']);
  button('src').focus();
  click('src');
  const next = await call(2, { type: 'browse', path: '/Users/ada/src' });
  // What was listed stays until the answer is here.
  expect(rows()).toEqual(['↑Parent folder', 'src']);
  expect(screen.getByText('Reading folders on mac…')).toBeTruthy();
  await result(next, { ...directory('/Users/ada/src', []), parent: '/Users/ada' });
  expect(rows()).toEqual(['↑Parent folder', 'No subfolders listed.']);
  expect(document.activeElement).toBe(button('Parent folder'));
  click('Parent folder');
  await result(await call(3, { type: 'browse', path: '/Users/ada' }), { type: 'refused', code: 'invalid_directory', message: 'Gone' });
  expect(screen.getByRole('alert').textContent).toBe('Gone');
  expect(document.activeElement).toBe(screen.getByTestId('space-folder'));
  text('space-folder', '~/src');
  click('Create');
  await result(await call(4, { type: 'browse', path: '~/src' }), { ...directory('/Users/ada/src', []), parent: '/Users/ada' });
  await call(5, { type: 'create', name: 'src', folder: '/Users/ada/src' });
});

it('browses from / when the host does not know its home folder, without a word of it', async () => {
  await mount();
  click('New space…');
  click('Browse');
  await result(await call(1, { type: 'browse', path: '~' }), { type: 'refused', code: 'invalid_directory', message: 'Not absolute' });
  const root = await call(2, { type: 'browse', path: '/' });
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByText('Reading folders on mac…')).toBeTruthy();
  await result(root, directory('/'));
  expect([value('space-folder'), value('space-name')]).toEqual(['/', '']);
  expect(rows()).toEqual(['work']);
  click('Create');
  expect(screen.getByRole('alert').textContent).toContain('A space needs a name');
  // Another user's home is no path to browse.
  text('space-folder', '~ada');
  click('Browse');
  expect(screen.getByRole('alert').textContent).toContain('Enter an absolute folder path');
  expect(calls).toHaveLength(2);
});

it('sends no create when the form changes while its folder is checked', async () => {
  await mount();
  click('New space…');
  text('space-name', 'Build');
  text('space-folder', '/work');
  click('Create');
  const renamed = await call(1, { type: 'browse', path: '/work' });
  text('space-name', 'Other');
  await result(renamed, directory());
  expect(calls).toHaveLength(1);
  text('space-folder', '/other');
  click('Create');
  const moved = await call(2, { type: 'browse', path: '/other' });
  text('space-folder', '/elsewhere');
  await result(moved, directory('/other'));
  expect(calls).toHaveLength(2);
  expect(button('Create').disabled).toBe(false);
});

it('shows a success in the view, and in the rail only when it arrives later', async () => {
  await mount();
  await openNewThroughBrowse();
  click('Create');
  await result(await call(2, { type: 'create' }), { type: 'created', space: managed, terminal: 'hc:new' });
  expect(screen.getByTestId('space-management-notice').textContent)
    .toContain('mac: Created space <Build> in /work and started a shell.');
  await result(await call(3, { type: 'inventory' }), inventory());
  click('Close');
  expect(screen.queryByTestId('space-management-notice')).toBeNull();
  click('Manage spaces…');
  await result(await call(4, { type: 'inventory' }), inventory());
  click('Close space…', row());
  await result(await call(5, { type: 'preview_close' }), preview());
  click('Close space');
  const late = await call(6, { type: 'close' });
  click('Close');
  await result(late, { type: 'closed', space: managed, ended_count: 0 });
  const notice = screen.getByTestId('space-management-notice');
  expect(notice.textContent).toContain('mac: Closed <Build> (/work).');
  // The rail lays out its sections' status lines as rows, which squeezed the host's name.
  expect(notice.matches('nav > section')).toBe(false);
});

it('keeps a success that arrives in the same update as the dismissal', async () => {
  await mount();
  await openNewThroughBrowse();
  click('Create');
  const create = await call(2, { type: 'create' });
  await act(async () => {
    emit(create, { result: { type: 'created', space: managed, terminal: 'hc:new' } });
    await Promise.resolve();
    button('Close').click();
  });
  expect(screen.queryByTestId('space-management')).toBeNull();
  expect(screen.getByTestId('space-management-notice').textContent).toContain('Created space <Build>');
});

it('sends no create for a name edited in the same update as Create', async () => {
  await mount();
  click('New space…');
  text('space-name', 'Build');
  text('space-folder', '/work');
  await act(async () => {
    button('Create').click();
    text('space-name', 'Other');
  });
  // The check may be cancelled before it is even sent.
  if (calls[0] !== undefined) await result(calls[0], directory());
  expect(calls.some((request) => request.op?.type === 'create')).toBe(false);
  expect(button('Create').disabled).toBe(false);
});

it('sends no create for a name edited between the folder reply and the send', async () => {
  await mount();
  click('New space…');
  text('space-name', 'Build');
  text('space-folder', '/work');
  click('Create');
  const check = await call(1, { type: 'browse', path: '/work' });
  await act(async () => {
    emit(check, { result: directory() });
    await Promise.resolve();
    expect(calls).toHaveLength(1);
    text('space-name', 'Other');
  });
  expect(calls).toHaveLength(1);
});

it('sends no create after a name edit that was undone', async () => {
  await mount();
  click('New space…');
  text('space-name', 'Build');
  text('space-folder', '/work');
  click('Create');
  const check = await call(1, { type: 'browse', path: '/work' });
  text('space-name', 'Other');
  text('space-name', 'Build');
  await result(check, directory());
  expect(calls).toHaveLength(1);
  click('Create');
  await call(2, { type: 'create', name: 'Build', folder: '/work' });
});

it('drops on dismissal only the successes that were at the top of the view', async () => {
  await mount();
  await openManage([managed, peer]);
  const closeLate = async (space: typeof managed, n: number) => {
    click('Close space…', row(space.id));
    await result(await call(n, { type: 'preview_close', space: space.id }), preview(space));
    click('Close space');
    const late = await call(n + 1, { type: 'close', space: space.id });
    click('Close');
    await result(late, { type: 'closed', space: { ...space, name: space.id }, ended_count: 0 });
  };
  await closeLate(managed, 2);
  // Opening the view draws the first result at the top, so it goes when the view does.
  click('Manage spaces…');
  await result(await call(4, { type: 'inventory' }), inventory([managed, peer]));
  await closeLate(peer, 5);
  const texts = () => screen.queryAllByTestId('space-management-notice').map((notice) => notice.textContent);
  expect(texts()).toEqual([expect.stringContaining('Closed sp2')]);
  click('Manage spaces…');
  await result(await call(7, { type: 'inventory' }), { type: 'refused', code: 'layout_unreadable', message: 'Unreadable' });
  click('Close');
  expect(texts()).toEqual([expect.stringContaining('Unreadable')]);
});

it('scrolls the notices back to a new one', async () => {
  await mount();
  await openManage();
  click('Close space…', row());
  await result(await call(2, { type: 'preview_close' }), preview());
  click('Close space');
  const close = await call(3, { type: 'close' });
  const pane = document.querySelector('.space-management__notices')!;
  pane.scrollTop = 400;
  await result(close, { type: 'closed', space: managed, ended_count: 0 });
  expect(document.querySelector('.space-management__notices')).toBe(pane);
  expect(pane.textContent).toContain('Closed <Build>');
  expect(pane.scrollTop).toBe(0);
});

it('keeps a success that was below another when the view opened', async () => {
  await mount();
  await openNewThroughBrowse();
  click('Create');
  const first = await call(2, { type: 'create' });
  click('Close');
  click('Manage spaces…');
  selectHost(HOST_B);
  await result(await call(3, { type: 'inventory' }, HOST_B), inventory());
  click('Close space…', row());
  await result(await call(4, { type: 'preview_close' }, HOST_B), preview());
  click('Close space');
  const second = await call(5, { type: 'close' }, HOST_B);
  click('Close');
  await result(first, { type: 'created', space: managed, terminal: 'hc:new' });
  await result(second, { type: 'closed', space: managed, ended_count: 0 });
  click('Manage spaces…');
  click('Close');
  expect(screen.getAllByTestId('space-management-notice').map((notice) => notice.textContent))
    .toEqual([expect.stringContaining('Created space <Build>')]);
});

it('labels a space that has no name or no folder', async () => {
  await mount();
  const unnamed = { id: 'sp3', name: '', folder: '/home/project' };
  const bare = { id: 'sp4', name: '', folder: '' };
  await openManage([unnamed, bare]);
  expect(row('sp3').querySelector('b')?.textContent).toBe('project');
  expect(row('sp4').querySelector('b')?.textContent).toBe('Unnamed space');
  expect(row('sp4').querySelector('span')?.textContent).toBe('No folder');
  click('Close space…', row('sp4'));
  await result(await call(2, { type: 'preview_close', space: 'sp4' }), preview(bare));
  expect(screen.getByRole('alertdialog', { name: 'Close Unnamed space?' }).textContent).toContain('mac · No folder');
});

it('defaults to the connected host of the selected folder', async () => {
  await mount(HOST_B);
  await openNewThroughBrowse(HOST_B);
  expect((screen.getByTestId('space-management-host') as HTMLButtonElement).value).toBe(HOST_B);
});

it('shows_exact_close_preview', async () => {
  await mount();
  await openManage([managed, peer]);
  expect(screen.getByRole('dialog').textContent).not.toMatch(/sp[12]/);
  click('Close space…', row(peer.id));
  const request = await call(2, { type: 'preview_close', space: peer.id });
  expect(document.activeElement).toBe(button('Cancel'));
  await result(request, preview(peer, [
    { id: 'hc:one', name: 'First', attention: 'working' },
    { id: 'hc:two', name: 'Second', attention: 'blocked' },
    { id: 'hc:three', name: 'Third', attention: null },
  ], [dependent]));
  const question = screen.getByRole('alertdialog', { name: 'Close <Build>?' });
  // A question is answered, so it has no ×.
  expect(within(question).queryByRole('button', { name: 'Close' })).toBeNull();
  expect(question.textContent).toContain('mac · /work');
  expect(question.textContent).not.toContain('sp2');
  expect(question.textContent).toContain('Closing this space will end the listed terminal sessions.');
  expect(question.textContent).toContain('4 terminal sessions');
  const inSpace = within(question).getByRole('list', { name: 'In this space' });
  expect(within(inSpace).getAllByRole('listitem').map((li) => li.textContent)).toEqual([
    'First · Working', 'Second · Blocked', 'Third',
  ]);
  expect(within(question).getByRole('list', { name: 'Also ends, started from a terminal in this space' }).textContent)
    .toBe('Child shell · Blocked · Child space');
  expect(document.activeElement).toBe(button('Cancel', question));
  button('Close space', question).focus();
  fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
  expect(document.activeElement).toBe(button('Cancel', question));
  fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey: true });
  expect(document.activeElement).toBe(button('Close space', question));
  click('Cancel', question);
  click('Close space…', row());
  await result(await call(3, { type: 'preview_close', space: managed.id }), preview(managed, [
    { id: 'hc:one', name: 'One shell', attention: null },
  ]));
  expect(screen.getByText('1 terminal session')).toBeTruthy();
  click('Cancel');
  expect(calls).toHaveLength(3);
});

it('cancel_and_escape_are_read_only', async () => {
  await mount();
  await openManage();
  const opener = button('Close space…', row());
  opener.focus();
  fireEvent.keyDown(opener, { key: 'Enter' });
  fireEvent.click(opener, { detail: 0 });
  const loading = await call(2, { type: 'preview_close', space: managed.id });
  expect(button('Close space').disabled).toBe(true);
  fireEvent.click(button('Cancel'), { detail: 0 });
  expect(screen.getByRole('alertdialog')).toBeTruthy();
  fireEvent.keyDown(button('Cancel'), { key: 'Escape' });
  expect(document.activeElement).toBe(opener);
  await result(loading, preview());
  expect(screen.queryByRole('alertdialog')).toBeNull();
  fireEvent.keyUp(opener, { key: 'Enter' });
  fireEvent.keyDown(opener, { key: 'Enter' });
  fireEvent.click(opener, { detail: 0 });
  await result(await call(3, { type: 'preview_close', space: managed.id }), preview());
  expect(screen.getByText('0 terminal sessions')).toBeTruthy();
  expect(fireEvent.keyDown(button('Close space'), { key: 'Enter', repeat: true })).toBe(false);
  fireEvent.click(button('Close space'), { detail: 0 });
  expect(screen.getByRole('alertdialog')).toBeTruthy();
  fireEvent.keyUp(button('Cancel'), { key: 'Enter' });
  click('Cancel');
  expect(document.activeElement).toBe(opener);
  expect(calls.map((request) => request.op?.type)).toEqual(['inventory', 'preview_close', 'preview_close']);
  click('Close');
  expect(document.activeElement).toBe(screen.getByTestId('space-manage'));
});

it('drops_stale_confirmation', async () => {
  const { hostsPort } = await mount();
  await openManage();
  click('Close space…', row());
  const loading = await call(2, { type: 'preview_close' });
  act(() => hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
  expect(screen.queryByRole('alertdialog')).toBeNull();
  selectHost(HOST_B);
  await result(await call(3, { type: 'inventory' }, HOST_B), inventory());
  await result(loading, preview());
  expect(screen.queryByRole('alertdialog')).toBeNull();
  click('Close space…', row());
  await result(await call(4, { type: 'preview_close' }, HOST_B), preview());
  const stale = button('Close space');
  act(() => hostsPort.push(snapshot([local, { ...remote, connectionNumber: '9007199254740994' as DecimalU64 }], '3')));
  await result(await call(5, { type: 'inventory' }, HOST_B), inventory());
  fireEvent.click(stale, { detail: 1 });
  click('Close space…', row());
  await result(await call(6, { type: 'preview_close' }, HOST_B), preview());
  act(() => hostsPort.setBackend('remote', { id: 'herdr-core', instance: 'different-core' }));
  await result(await call(7, { type: 'inventory' }, HOST_B), inventory());
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(calls.every((request) => request.op?.type !== 'close')).toBe(true);
});

it('reports_refusals_without_modal', async () => {
  const { hostsPort } = await mount(null, [
    { ...local, backend: { id: 'other', instance: 'core-local' } },
    { ...remote, backend: { id: 'herdr-core', instance: null } },
  ]);
  click('Manage spaces…');
  selectHost(HOST_A);
  expect(screen.getByText('mac does not use herdr-core.')).toBeTruthy();
  selectHost(HOST_B);
  expect(screen.getByText('Waiting for a verified herdr-core instance on remote.')).toBeTruthy();
  expect(calls).toHaveLength(0);
  act(() => hostsPort.setBackend('remote', remote.backend));
  await result(await call(1, { type: 'inventory' }, HOST_B), inventory());
  for (const [index, code, message] of [
    [2, 'unsupported_host', 'Missing required doc.set'],
    [4, 'layout_missing', 'herdr-app is missing'],
    [6, 'layout_unreadable', 'herdr-app is unreadable'],
    [8, 'layout_conflict', 'Layout conflict after all retries'],
  ] as const) {
    click('Close space…', row());
    await result(await call(index, { type: 'preview_close' }, HOST_B), preview());
    click('Close space');
    await result(await call(index + 1, { type: 'close' }, HOST_B), { type: 'refused', code, message });
    expect(screen.getByRole('alert').textContent).toContain(`No change was made. ${message}`);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    click('Dismiss notice');
  }
  expect(calls).toHaveLength(9);
});

it('replaces a failed list notice instead of stacking another', async () => {
  await mount();
  click('Manage spaces…');
  const failed = (code: string, message: string) => ({ type: 'refused', code, message });
  await result(await call(1, { type: 'inventory' }), failed('layout_unreadable', 'First failure'));
  click('Refresh');
  await result(await call(2, { type: 'inventory' }), failed('layout_unreadable', 'Second failure'));
  expect(screen.getAllByRole('button', { name: 'Dismiss notice' })).toHaveLength(1);
  expect(document.body.textContent).toContain('Second failure');
  expect(document.body.textContent).not.toContain('First failure');
});

it('expires empty and close offers without sending', async () => {
  await mount();
  await openManage();
  vi.useFakeTimers();
  try {
    click('Inspect', row());
    await act(async () => {});
    const inspect = calls[1]!;
    await result(inspect, { type: 'space_inspection', space: managed, empty: true, offer: OFFER });
    expect(screen.getByTestId('space-start-shell')).toBeTruthy();
    await act(async () => vi.advanceTimersByTimeAsync(60_000));
    expect(screen.queryByTestId('space-start-shell')).toBeNull();
    expect(screen.getByRole('alert').textContent).toContain('empty-space check expired');
    click('Dismiss notice');
    click('Close space…', row());
    await act(async () => {});
    await result(calls[2]!, preview());
    expect(button('Close space').disabled).toBe(false);
    await act(async () => vi.advanceTimersByTimeAsync(60_000));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.getByRole('alert').textContent).toContain('close preview expired');
    expect(calls.map((request) => request.op?.type)).toEqual(['inventory', 'inspect_space', 'preview_close']);
  } finally {
    vi.useRealTimers();
  }
});

it('reports_uncertainty_without_replay after dismissal and does not invent survivors', async () => {
  await mount();
  await openManage();
  const close = await startClose();
  expect(screen.getByText(/Dismissing this view will not cancel/)).toBeTruthy();
  fireEvent.keyDown(button('Close'), { key: 'Escape' });
  expect(screen.queryByRole('dialog')).toBeNull();
  await act(async () => emit(close, { failure: { code: 'internal', effect: 'unknown', message: 'Lost reply' } }));
  const alert = screen.getByRole('alert');
  expect(alert.textContent).toMatch(/mac:.*outcome.*<Build>.*some of its sessions may remain/);
  expect(screen.queryByTestId('space-check-sessions')).toBeNull();
  expect(screen.queryByRole('list', { name: 'Unresolved terminal sessions' })).toBeNull();
  expect(calls).toHaveLength(3);
});

it('announces a late origin error without interrupting another host’s Close question', async () => {
  await mount();
  await openManage();
  const oldWrite = await startClose();
  selectHost(HOST_B);
  await result(await call(4, { type: 'inventory' }, HOST_B), inventory([peer]));
  const opener = button('Close space…', row(peer.id));
  opener.focus();
  fireEvent.keyDown(opener, { key: 'Enter' });
  fireEvent.click(opener, { detail: 0 });
  await result(await call(5, { type: 'preview_close', space: peer.id }, HOST_B), preview(peer));
  const question = screen.getByRole('alertdialog', { name: 'Close <Build>?' });
  const cancel = button('Cancel', question);
  expect(document.activeElement).toBe(cancel);
  await result(oldWrite, { type: 'refused', code: 'layout_conflict', message: 'Mac layout changed' });
  expect(within(question).getByRole('alert').textContent).toContain('mac: Could not close <Build> (/work).');
  expect(screen.getByRole('alert').textContent).toContain('Mac layout changed');
  expect(document.activeElement).toBe(cancel);
  expect(fireEvent.keyDown(button('Close space', question), { key: 'Enter', repeat: true })).toBe(false);
  fireEvent.click(button('Close space', question), { detail: 0 });
  expect(document.activeElement).toBe(cancel);
  expect(calls).toHaveLength(5);
  fireEvent.keyUp(cancel, { key: 'Enter' });
  click('Cancel', question);
  expect(document.activeElement).toBe(opener);
  expect(screen.getByRole('alert').textContent).toContain('mac:');
  expect(calls).toHaveLength(5);
});

it.each(['not_started', 'unknown'])('reports_uncertainty_without_replay for incomplete Create: %s', async (shell) => {
  await mount();
  await openNewThroughBrowse();
  click('Create');
  const create = await call(2, { type: 'create' });
  selectHost(HOST_B);
  await result(create, { type: 'create_incomplete', space: managed, shell, message: 'Start incomplete' });
  expect(screen.getByRole('alert').textContent).toContain('mac: Created <Build> (/work).');
  expect(screen.getByRole('alert').textContent).toContain(shell === 'not_started'
    ? 'The shell did not start.' : 'The shell may have started; its outcome is unknown.');
  expect(screen.getByRole('dialog', { name: 'New space' })).toBeTruthy();
  expect((screen.getByTestId('space-management-host') as HTMLButtonElement).value).toBe(HOST_B);
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  expect(calls).toHaveLength(2);
});

it('manages_empty_space_without_rail_row', async () => {
  const { layout } = await mount();
  expect(screen.queryByText(managed.name)).toBeNull();
  await openManage();
  const close = await startClose();
  await result(close, { type: 'closed', space: managed, ended_count: 0 });
  await result(await call(4, { type: 'inventory' }), inventory([]));
  expect(screen.getByText('No herdr spaces on mac.')).toBeTruthy();
  expect(layout.calls).toHaveLength(1);
  expect(calls).toHaveLength(4);
});

it('keeps a mixed inventory and closes an exact entry with an unusable stored folder', async () => {
  await mount();
  const old = { ...managed, folder: 'relative/old' };
  await openManage([old, peer]);
  expect(row(old.id).textContent).toContain(old.folder);
  expect(row(peer.id).textContent).toContain(peer.folder);
  click('Inspect', row(old.id));
  await result(await call(2, { type: 'inspect_space', space: old.id }), {
    type: 'refused', code: 'invalid_directory', message: 'Stored folder is not an absolute path',
  });
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  click('Close space…', row(old.id));
  await result(await call(3, { type: 'preview_close', space: old.id }), preview(old));
  expect(screen.getByRole('alertdialog').textContent).toContain('relative/old');
  click('Close space');
  await result(await call(4, { type: 'close', space: old.id, offer: OFFER }), {
    type: 'closed', space: old, ended_count: 0,
  });
  await result(await call(5, { type: 'inventory' }), inventory([peer]));
  expect(row(old.id)).toBeNull();
  expect(row(peer.id)).not.toBeNull();
  expect(screen.getByText(/Closed <Build> \(relative\/old\)/)).toBeTruthy();
});

it('start_shell_is_a_new_explicit_action', async () => {
  const { hostsPort } = await mount();
  await openNewThroughBrowse();
  click('Create');
  await result(await call(2, { type: 'create' }), {
    type: 'create_incomplete', space: managed, shell: 'unknown', message: 'Lost run reply',
  });
  await result(await call(3, { type: 'inventory' }), inventory());
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  click('Inspect', row());
  await result(await call(4, { type: 'inspect_space', space: managed.id }), {
    type: 'space_inspection', space: managed, empty: false, offer: null,
  });
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  click('Inspect', row());
  await result(await call(5, { type: 'inspect_space' }), { type: 'refused', code: 'busy', message: 'Host is busy' });
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  click('Inspect', row());
  const stale = await call(6, { type: 'inspect_space' });
  act(() => hostsPort.push(snapshot([{ ...local, connectionNumber: '2' as DecimalU64 }, remote], '2')));
  await result(await call(7, { type: 'inventory' }), inventory());
  const empty = { type: 'space_inspection', space: managed, empty: true, offer: OFFER };
  await result(stale, empty);
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  click('Inspect', row());
  await result(await call(8, { type: 'inspect_space' }), empty);
  expect(calls).toHaveLength(8);
  click('Start shell', row());
  const start = await call(9, { type: 'start_shell', space: managed.id, offer: OFFER });
  expect(start.expected).toEqual({ connectionNumber: '2', instance: 'core-local' });
  await result(start, { type: 'start_shell_incomplete', space: managed, shell: 'unknown', message: 'Lost run reply again' });
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  expect(screen.getAllByRole('alert')[0]?.textContent).toContain('its outcome is unknown');
  expect(calls).toHaveLength(9);
  for (const dismiss of screen.getAllByRole('button', { name: 'Dismiss notice' })) fireEvent.click(dismiss);
  expect(screen.queryByRole('alert')).toBeNull();
  act(() => hostsPort.setBackend('mac', { id: 'herdr-core', instance: 'replacement' }));
  await result(await call(10, { type: 'inventory' }), inventory());
  expect(button('Inspect', row()).disabled).toBe(true);
  expect(screen.getByText('Shell recovery needs the original herdr-core.')).toBeTruthy();
  act(() => hostsPort.setBackend('mac', local.backend));
  await result(await call(11, { type: 'inventory' }), inventory());
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  click('Inspect', row());
  await result(await call(12, { type: 'inspect_space' }), { ...empty, offer: '42' });
  click('Start shell', row());
  await result(await call(13, { type: 'start_shell', space: managed.id, offer: '42' }), {
    type: 'shell_started', space: managed, terminal: 'hc:new',
  });
  await result(await call(14, { type: 'inventory' }), inventory());
  expect(screen.getByText(/Started a shell in <Build>/)).toBeTruthy();
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  expect(calls).toHaveLength(14);
});

it('keeps a known Start target tied to its original pin after an unknown transport outcome', async () => {
  const { hostsPort } = await mount();
  await openManage();
  const empty = { type: 'space_inspection', space: managed, empty: true, offer: OFFER };
  click('Inspect', row());
  await result(await call(2, { type: 'inspect_space', space: managed.id }), empty);
  click('Start shell');
  const start = await call(3, { type: 'start_shell', space: managed.id, offer: OFFER });
  click('Close');
  await act(async () => emit(start, { failure: { effect: 'unknown', code: 'disconnected', message: 'Start reply lost' } }));
  expect(screen.getByRole('alert').textContent).toContain('Start reply lost');
  click('Dismiss notice');
  act(() => hostsPort.setBackend('mac', { id: 'herdr-core', instance: 'replacement' }));
  click('Manage spaces…');
  await result(await call(4, { type: 'inventory' }), inventory());
  expect(button('Inspect', row()).disabled).toBe(true);
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  expect(calls).toHaveLength(4);
  act(() => hostsPort.push(snapshot([{ ...local, connectionNumber: '2' as DecimalU64 }, remote], '3')));
  await result(await call(5, { type: 'inventory' }), inventory());
  expect(screen.queryByTestId('space-start-shell')).toBeNull();
  click('Inspect', row());
  await result(await call(6, { type: 'inspect_space', space: managed.id }), { ...empty, offer: '42' });
  expect(calls).toHaveLength(6);
  click('Start shell');
  const recovery = await call(7, { type: 'start_shell', space: managed.id, offer: '42' });
  expect(recovery.expected).toEqual({ connectionNumber: '2', instance: 'core-local' });
  await result(recovery, { type: 'shell_started', space: managed, terminal: 'hc:recovered' });
  await result(await call(8, { type: 'inventory' }), inventory());
  expect(calls.filter((request) => request.op?.type === 'start_shell')).toEqual([start, recovery]);
});

it.each(['removed', 'exited'] as const)('discards a watched End offer when the listed ID is %s and replaced', async (change) => {
  const { hostsPort, layout } = await mount();
  const path = '/home/local';
  const live = terminal('hc:live', 'Shell', 'sh', 'running');
  const listed = (items: typeof live[]) => ({ ...local, spaces: [space(HOST_A, path, items)] });
  act(() => {
    hostsPort.push(snapshot([listed([live]), remote], '2'));
    layout.push(HOST_A, defaultLayoutSnapshot(path));
  });
  await openManage();
  const close = await startClose();
  const session = { id: live.id, name: live.name, created_ms: INCARNATION, outcome: 'unknown' };
  await result(close, {
    type: 'close_incomplete', space: managed, ended_count: 0, remaining: [session], message: 'Incomplete close',
  });
  await result(await call(4, { type: 'inventory' }), inventory([]));
  click('Check sessions');
  const op = { terminal: live.id, created_ms: INCARNATION };
  await result(await call(5, { type: 'check_end_recovery', ...op }), { type: 'end_recovery', ...op, current: true });
  const stale = screen.getByTestId('space-recovery-end');
  // The replacement may have the same listing, and React can batch away the intermediate snapshot.
  act(() => {
    hostsPort.push(snapshot([listed(change === 'removed' ? [] : [{ ...live, state: 'exited' }]), remote], '3'));
    hostsPort.push(snapshot([listed([live]), remote], '4'));
  });
  expect(screen.queryByTestId('space-recovery-end')).toBeNull();
  expect(screen.getByText('The terminal list changed. Check sessions again.')).toBeTruthy();
  fireEvent.click(stale, { detail: 1 });
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(calls).toHaveLength(5);
  click('Check sessions');
  await result(await call(6, { type: 'check_end_recovery', ...op }), { type: 'end_recovery', ...op, current: false });
  expect(screen.getByText('No longer the same live session')).toBeTruthy();
  expect(screen.queryByTestId('space-recovery-end')).toBeNull();
  expect(layout.calls).toEqual([{ kind: 'watch', hostId: HOST_A, space: path }]);
});

it.each(['current', 'cancel', 'replaced before question', 'new dependent', 'lost watch', 'changed pin', 'moved again',
  'move picker opened meanwhile', 'Plugins opened meanwhile'] as const)(
  'incomplete_close_uses_watched_end: %s', async (caseName) => {
    const panelPort = caseName === 'move picker opened meanwhile' ? new MemoryPanelPort() : undefined;
    const { hostsPort, layout } = await mount(HOST_A, [local, remote], panelPort);
    await openManage();
    const close = await startClose();
    const remaining = [
      { id: 'hc:live', name: 'Leftover', created_ms: INCARNATION, outcome: 'unknown' },
      { id: 'hc:gone', name: 'Gone', created_ms: '10', outcome: 'failed' },
      { id: 'hc:ambiguous', name: 'Ambiguous', created_ms: '11', outcome: 'not_attempted' },
      { id: 'hc:remote-only', name: 'Other host', created_ms: '12', outcome: 'failed' },
    ];
    await result(close, { type: 'close_incomplete', space: managed, ended_count: 2, remaining, message: 'Incomplete close' });
    await result(await call(4, { type: 'inventory' }), inventory([]));
    expect(screen.getByRole('alert').textContent).toContain('some sessions may remain');
    const left = terminal('hc:live', 'Current name', 'sh', 'running');
    const ambiguous = terminal('hc:ambiguous', 'Ambiguous', 'sh', 'running');
    const elsewhere = terminal('hc:remote-only', 'Other host', 'sh', 'running');
    const listed = {
      ...local, spaces: [...local.spaces, space(HOST_A, '/now', [left, ambiguous]), space(HOST_A, '/other', [ambiguous])],
    };
    act(() => hostsPort.push(snapshot([listed, { ...remote, spaces: [space(HOST_B, '/work', [elsewhere])] }], '2')));
    const unresolved = screen.getByRole('list', { name: 'Unresolved terminal sessions' });
    expect(within(unresolved).getAllByRole('listitem').map((item) => item.textContent)).toEqual([
      'Leftover · hc:liveEnd outcome unknown', 'Gone · hc:goneEnd was refused',
      'Ambiguous · hc:ambiguousEnd was not attempted', 'Other host · hc:remote-onlyEnd was refused',
    ]);
    expect(screen.queryByTestId('space-recovery-end')).toBeNull();
    click('Check sessions');
    for (const [index, session] of remaining.entries()) {
      const op = { terminal: session.id, created_ms: session.created_ms };
      await result(await call(5 + index, { type: 'check_end_recovery', ...op }), {
        type: 'end_recovery', ...op, current: session.id !== 'hc:gone',
      });
    }
    expect(screen.getByText('No longer the same live session')).toBeTruthy();
    expect(screen.getAllByText('No unambiguous live terminal to end')).toHaveLength(2);
    expect(screen.queryByTestId('space-recovery-end')).toBeNull();
    click('Go to session');
    await waitFor(() => expect(layout.calls).toContainEqual({ kind: 'watch', hostId: HOST_A, space: '/now' }));
    expect(screen.queryByTestId('space-recovery-end')).toBeNull();
    act(() => layout.push(HOST_A, defaultLayoutSnapshot('/now')));
    if (panelPort !== undefined) {
      // From the rail, where the move picker can be opened while the precheck is still out.
      click('Close');
      click('Check sessions');
      for (const [index, session] of remaining.entries()) {
        const op = { terminal: session.id, created_ms: session.created_ms };
        await result(await call(9 + index, { type: 'check_end_recovery', ...op }), {
          type: 'end_recovery', ...op, current: session.id !== 'hc:gone',
        });
      }
      const tab = { type: 'tile' as const, id: 'main', panels: ['.active-terminal'], active: '.active-terminal' };
      const empty = { type: 'tile' as const, id: 'side', panels: [], active: null };
      const root = { type: 'split' as const, dir: 'h' as const, ratio: 0.5, a: tab, b: empty };
      act(() => layout.push(HOST_A, { ...defaultLayoutSnapshot('/now', '2' as DecimalU64), tabs: oneTab(root) }));
      act(() => panelPort.emit({
        kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
        list: { space: '/now', panels: [], closedPanels: [], skipped: [], error: null },
      }));
      click('End terminal…');
      const pending = await call(13, { type: 'preview_end_recovery', terminal: 'hc:live', created_ms: INCARNATION });
      fireEvent.keyDown(window, { key: 'k', metaKey: true });
      const entry = within(screen.getByRole('listbox')).getAllByRole('option')
        .find((option) => option.querySelector('.label')?.textContent === 'Move tile to…')!;
      fireEvent.click(entry, { detail: 1 });
      const picker = screen.getByRole('dialog', { name: 'Move this tile to' });
      await result(pending, { type: 'end_recovery_preview', terminal: 'hc:live', offer: OFFER, dependents: [dependent] });
      expect(screen.queryByRole('alertdialog', { name: 'End terminal?' })).toBeNull();
      expect(picker.isConnected).toBe(true);
      return;
    }
    if (caseName === 'Plugins opened meanwhile') {
      click('Close');
      click('Check sessions');
      for (const [index, session] of remaining.entries()) {
        const op = { terminal: session.id, created_ms: session.created_ms };
        await result(await call(9 + index, { type: 'check_end_recovery', ...op }), {
          type: 'end_recovery', ...op, current: session.id !== 'hc:gone',
        });
      }
      click('End terminal…');
      const pending = await call(13, { type: 'preview_end_recovery', terminal: 'hc:live', created_ms: INCARNATION });
      fireEvent.click(screen.getByTestId('plugins-open'), { detail: 1 });
      const plugins = screen.getByRole('dialog', { name: 'Plugins' });
      await result(pending, { type: 'end_recovery_preview', terminal: 'hc:live', offer: OFFER, dependents: [dependent] });
      expect(screen.queryByRole('alertdialog', { name: 'End terminal?' })).toBeNull();
      expect(plugins.isConnected).toBe(true);
      return;
    }
    click('End terminal…');
    const precheck = await call(9, { type: 'preview_end_recovery', terminal: 'hc:live', created_ms: INCARNATION });
    expect(screen.queryByRole('alertdialog', { name: 'End terminal?' })).toBeNull();
    await result(precheck, caseName === 'replaced before question'
      ? { type: 'refused', code: 'dependencies_changed', message: 'The confirmed terminal changed.' }
      : { type: 'end_recovery_preview', terminal: 'hc:live', offer: OFFER, dependents: [dependent] });
    if (caseName === 'replaced before question') {
      expect(screen.queryByRole('alertdialog', { name: 'End terminal?' })).toBeNull();
      expect(screen.queryByTestId('space-recovery-end')).toBeNull();
      expect(calls).toHaveLength(9);
      return;
    }
    const question = screen.getByRole('alertdialog', { name: 'End terminal?' });
    expect(document.activeElement).toBe(button('Cancel', question));
    expect(within(question).getByRole('list', { name: 'Also ends, started from this terminal' }).textContent)
      .toBe('Child shell · Blocked · Child space');
    fireEvent.keyDown(button('Cancel', question), { key: 'Tab', shiftKey: true });
    const details = within(question).getByRole('region', { name: 'Confirmation details' });
    expect(document.activeElement).toBe(details);
    fireEvent.keyDown(details, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Cancel', question));
    expect(calls).toHaveLength(9);
    if (caseName === 'cancel') {
      click('Cancel', question);
      expect(calls).toHaveLength(9);
      return;
    }
    if (caseName === 'lost watch') {
      act(() => layout.emit({ kind: 'disconnected', hostId: HOST_A }));
    } else if (caseName === 'changed pin') {
      act(() => hostsPort.setBackend('mac', { id: 'herdr-core', instance: 'another-core' }));
    } else if (caseName === 'moved again') {
      act(() => hostsPort.push(snapshot([{ ...local, spaces: [...local.spaces, space(HOST_A, '/moved', [left])] }, remote], '3')));
    }
    if (caseName === 'current' || caseName === 'new dependent') {
      click('End', question);
      const end = await call(10, {
        type: 'confirm_end_recovery', terminal: 'hc:live', folder: '/now', offer: OFFER,
      });
      await result(end, caseName === 'current'
        ? { type: 'end_recovery_result', terminal: 'hc:live', ended: true }
        : { type: 'refused', code: 'dependencies_changed', message: 'The confirmed terminal or its dependents changed.' });
      if (caseName === 'new dependent') expect(screen.getByText(/its dependents changed/)).toBeTruthy();
    } else {
      expect(screen.queryByRole('alertdialog', { name: 'End terminal?' })).toBeNull();
      expect(calls).toHaveLength(9);
    }
    expect(calls.some((request) => request.command === contract.commands.endTerminal)).toBe(false);
    expect(calls.filter((request) => request.op?.type === 'close')).toHaveLength(1);
  },
);
