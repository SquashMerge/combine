import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { defaultClientState } from '../../src/model/clientState';
import type { HostView, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { ManagedSpace, ManagementOp, ManagementResult } from '../../src/model/spaceManagement';
import { terminalTabId } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot } from '../support/memoryLayoutPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort, attachedEvent, cursor, startedEvent } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const ALPHA = '/src/alpha';
const BETA = '/src/beta';
const GAMMA = '/src/gamma';
const OFFER = '7' as DecimalU64;

const term = (id: string, name: string, state: TerminalSummary['state'], herdrSpace: string | null = null): TerminalSummary =>
  ({ ...terminal(id, name, name, state), herdrSpace, cwd: `/work/${name}` });
const herdr = (id: string, folder: string, name = id): ManagedSpace => ({ id, name, folder });

type Rows = Partial<Record<string, TerminalSummary[]>>;
function hostOf(rows: Rows, over: Partial<HostView> = {}): HostView {
  return {
    ...host('mac', HOST_A, { kind: 'connected' }, Object.entries(rows).map(([path, terminals]) => space(HOST_A, path, terminals)),
      { id: 'herdr-core', instance: 'core-a' }), ...over,
  };
}

interface Asked { op: ManagementOp; answer(result: object): Promise<void>; fail(message: string): Promise<void> }

async function mount(rows: Rows, spaces: ManagedSpace[] | null = []) {
  const hostsPort = new MemoryHostsPort(snapshot([hostOf(rows)]));
  const layoutPort = new MemoryLayoutPort();
  const actions = new MemoryTerminalActionPort();
  const xterms = fakeXtermFactory();
  const terminals = new MemoryTerminalPort();
  const asked: Asked[] = [];
  const port = {
    hostsChanged: () => undefined,
    request: (_: unknown, op: ManagementOp) => {
      if (op.type === 'inventory' && spaces !== null) return Promise.resolve({ type: 'inventory', spaces } as ManagementResult);
      return new Promise<ManagementResult>((resolve, reject) => asked.push({
        op,
        answer: (result) => act(async () => resolve(result as ManagementResult)),
        fail: (message) => act(async () => reject(new Error(message))),
      }));
    },
  };
  const request = vi.spyOn(port, 'request');
  render(<App
    port={hostsPort} layoutPort={layoutPort} terminalActionPort={actions} spaceManagementPort={port} spawnPort={new MemorySpawnPort()}
    clientStatePort={new MemoryClientStatePort(new Map([[HOST_A as HostId, {
      ...defaultClientState(), lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
    }]]))}
    terminalPort={terminals} createAdapter={xterms.factory} newTileId={() => 't-new'} now={() => 9}
  />);
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  act(() => layoutPort.push(HOST_A, defaultLayoutSnapshot(ALPHA)));
  await act(async () => {});
  let revision = 1;
  return {
    actions, asked, layoutPort, request,
    /** The terminal's program answers, in the tile that shows it now. */
    live: async (id: string, attachment: number) => {
      const stream = await waitFor(() => {
        const found = [...terminals.streams].reverse().find((each) => each.commands('attach').some((command) => command.op === 'attach' && command.terminal === id));
        if (found === undefined) throw new Error(`${id} isn't shown`);
        return found;
      });
      await act(async () => {
        stream.emit(attachedEvent(1, attachment));
        stream.emit(startedEvent(cursor(attachment, 1, 0)));
      });
      return xterms.instances.at(-1)!;
    },
    show: (next: Rows, over?: Partial<HostView>) => act(async () => hostsPort.push(snapshot([hostOf(next, over)], String(revision += 1)))),
    watch: (path: string) => act(async () => layoutPort.push(HOST_A, defaultLayoutSnapshot(path))),
  };
}

const spaceRow = (path: string) => [...document.querySelectorAll<HTMLElement>('li[data-space-id]')]
  .find((row) => row.dataset['spaceId']?.includes(path))!;
const nameOf = (path: string) => spaceRow(path).querySelector<HTMLElement>('.space-button')!;
const termRow = (id: string) => document.querySelector<HTMLElement>(`li[data-term-id="${id}"]`)!;
const rightClick = (element: Element) => act(async () => {
  fireEvent.pointerDown(element, { button: 2, pointerType: 'mouse' });
  fireEvent.mouseDown(element, { button: 2 });
  fireEvent.contextMenu(element, { button: 2, clientX: 40, clientY: 50 });
});
const entries = () => within(screen.getByRole('menu')).getAllByRole('menuitem')
  .map((item) => (item.getAttribute('aria-disabled') === 'true' ? `(${item.textContent})` : item.textContent));
const pick = (name: string | RegExp, detail = 1) => act(async () => {
  fireEvent.click(within(screen.getByRole('menu')).getByRole('menuitem', { name }), { detail });
});
const press = (name: string) => act(async () => { fireEvent.click(screen.getByRole('button', { name }), { detail: 1 }); });
const removed = (actions: MemoryTerminalActionPort) => actions.calls.map((call) => [call.method, call.space, call.terminal]);
const selectedPath = () => document.querySelector('.space-button[aria-current="true"]')?.getAttribute('title');
const preview = (of: ManagedSpace, ids: string[] = [], along: string[] = []) => ({
  type: 'close_preview', space: of, offer: OFFER, terminals: ids.map((id) => ({ id, name: id, attention: null })),
  dependents: along.map((id) => ({ terminal: { id, name: id, attention: null }, space_name: 'Other' })),
});

beforeEach(() => { installTerminalDom(); });

describe('the menus of the rail', () => {
  it('open by a right click, the Menu key, Shift+F10 and the ⋯, and give the focus back', async () => {
    const { request } = await mount({ [ALPHA]: [term('hc:t1', 'claude', 'running', 'sp1')], [BETA]: [] });
    const elsewhere = screen.getByRole('button', { name: 'New space…' });
    for (const [row, menu] of [[spaceRow(BETA).querySelector('.space-row')!, 'beta'], [termRow('hc:t1'), 'claude']] as const) {
      const opens: [string, () => void][] = [
        ['right click', () => fireEvent.contextMenu(row, { button: 2, clientX: 4, clientY: 5 })],
        ['Menu key', () => fireEvent.keyDown(row.querySelector('button')!, { key: 'ContextMenu' })],
        ['Shift+F10', () => fireEvent.keyDown(row.querySelector('button')!, { key: 'F10', shiftKey: true })],
        ['⋯', () => fireEvent.click(row.querySelector('.rail-more')!, { detail: 1 })],
      ];
      for (const [how, open] of opens) {
        elsewhere.focus();
        await act(async () => open());
        expect(screen.getByRole('menu', { name: menu }), how).toBeTruthy();
        expect(selectedPath()).toBe(ALPHA);
        await act(async () => { fireEvent.keyDown(document.activeElement!, { key: 'Escape' }); });
        expect(screen.queryByRole('menu')).toBeNull();
        expect(document.activeElement, how).toBe(elsewhere);
      }
    }
    // The pointer that passes asks nothing: only the four openings of the space's menu did.
    expect(request).toHaveBeenCalledTimes(4);
  });

  it('leave the focus alone for the press of a right click', async () => {
    await mount({ [ALPHA]: [] });
    expect(fireEvent.mouseDown(nameOf(ALPHA), { button: 2 })).toBe(false);
    expect(fireEvent.mouseDown(nameOf(ALPHA), { button: 0 })).toBe(true);
  });

  it('list what each row can do, and say why not', async () => {
    const { show } = await mount({
      [ALPHA]: [{ ...term('hc:t1', 'claude', 'running', 'sp1'), subscribed: 'prompt' }, term('hc:t2', 'build', 'exited', 'sp1')], [BETA]: [],
    }, [herdr('sp1', ALPHA), herdr('sp2', BETA)]);
    await rightClick(nameOf(ALPHA));
    expect(entries()).toEqual(['Add terminal…', 'Collapse', '(Move upIt is the first)', 'Move down', 'Copy folder', 'Close space…']);
    await rightClick(termRow('hc:t1'));
    expect(entries()).toEqual(['Show', 'Show in the focused tile', 'Take input', 'Stop events', 'Copy folder', 'Copy address', 'End terminal…']);
    await rightClick(termRow('hc:t2'));
    expect(entries()).toEqual(['Show', 'Show in the focused tile', 'Copy folder', 'Copy address', 'Remove terminal']);
    await show({ [ALPHA]: [term('hc:t1', 'claude', 'running', 'sp1')], [BETA]: [] }, { connection: { kind: 'reconnecting', attempt: 1 }, spacesLive: false });
    await rightClick(nameOf(ALPHA));
    expect(entries()).toContain("(Add terminal…mac isn't connected)");
    expect(entries()).toContain("(Close space…mac isn't connected)");
    await rightClick(termRow('hc:t1'));
    expect(entries()).toContain("(End terminal…mac isn't connected)");
  });

  it('take the click that comes after Ctrl and a press, which opened the menu', async () => {
    await mount({ [ALPHA]: [], [BETA]: [] });
    const row = nameOf(BETA);
    const opened = act(async () => { fireEvent.contextMenu(row, { button: 0, ctrlKey: true, clientX: 20, clientY: 30 }); });
    await opened;
    expect(screen.getByRole('menu')).toBeTruthy();
    // A menu that opens upwards lies above the pointer, so the release is one on the row.
    await act(async () => { fireEvent.click(row, { ctrlKey: true, detail: 1 }); });
    expect(selectedPath()).toBe(ALPHA);
    // Only that one: the next is a click again.
    await act(async () => { fireEvent.mouseDown(row); fireEvent.click(row, { detail: 1 }); });
    expect(selectedPath()).toBe(BETA);
  });

  it('copy the folder, and the address as hc takes it', async () => {
    const writeText = vi.fn(async () => undefined);
    vi.stubGlobal('navigator', Object.assign(Object.create(navigator), { clipboard: { writeText } }));
    try {
      await mount({ [ALPHA]: [term('hc:t1', 'claude', 'running')] });
      await rightClick(nameOf(ALPHA));
      await pick('Copy folder');
      await rightClick(termRow('hc:t1'));
      await pick('Copy folder');
      await rightClick(termRow('hc:t1'));
      await pick('Copy address');
      expect(writeText.mock.calls).toEqual([[ALPHA], ['/work/claude'], ['t1']]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('move and fold a space', async () => {
    await mount({ [ALPHA]: [term('hc:t1', 'claude', 'running')], [BETA]: [] });
    await rightClick(nameOf(ALPHA));
    await pick('Move down');
    expect([...document.querySelectorAll('.space-button')].map((each) => each.getAttribute('title'))).toEqual([BETA, ALPHA]);
    await rightClick(nameOf(ALPHA));
    await pick('Collapse');
    expect(termRow('hc:t1')).toBeNull();
  });

  it('show a terminal in the focused tile', async () => {
    const { layoutPort } = await mount({ [ALPHA]: [term('hc:t1', 'claude', 'running'), term('hc:t2', 'codex', 'running')] });
    await rightClick(termRow('hc:t2'));
    await pick('Show in the focused tile');
    expect(layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? call.ops : [])))
      .toEqual([expect.objectContaining({ op: 'add_panel', panel: terminalTabId('core-a', 'hc:t2' as TermId) })]);
  });

  it('end a terminal of another space once that space is in view', async () => {
    const { actions, watch } = await mount({ [ALPHA]: [], [BETA]: [term('hc:t1', 'claude', 'running')] });
    fireEvent.click(screen.getByRole('button', { name: 'Terminals in beta' }));
    await rightClick(termRow('hc:t1'));
    expect(entries()).not.toContain('Show in the focused tile');
    await pick('End terminal…');
    expect(selectedPath()).toBe(BETA);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    await watch(BETA);
    expect(screen.getByRole('alertdialog').textContent).toContain('End terminal?');
    await press('End');
    expect(removed(actions)).toEqual([['endTerminal', BETA, 'hc:t1']]);
  });

  it.each([
    ['another connection', { connectionNumber: '2' as DecimalU64 }],
    ['another core', { backend: { id: 'herdr-core', instance: 'core-b' } }],
  ])('do nothing to a terminal of %s, also when the press began before', async (_, over) => {
    const { actions, show } = await mount({ [ALPHA]: [term('hc:t2', 'old build', 'exited')] });
    await rightClick(termRow('hc:t2'));
    const entry = screen.getByRole('menuitem', { name: 'Remove terminal' });
    fireEvent.pointerDown(entry);
    fireEvent.mouseDown(entry);
    await show({ [ALPHA]: [term('hc:t2', 'another', 'exited')] }, over);
    fireEvent.mouseUp(entry);
    await act(async () => { fireEvent.click(entry, { detail: 1 }); });
    expect(actions.calls).toEqual([]);
    expect(entries().at(-1)).toBe('(Remove terminalIts host has reconnected)');
    // Opened again it is about the one that is listed now.
    await act(async () => { fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' }); });
    await rightClick(termRow('hc:t2'));
    await pick('Remove terminal');
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t2']]);
  });

  it('stop the events of a terminal of another space, and drop what was asked for when another space is picked first', async () => {
    const { actions, watch } = await mount({ [ALPHA]: [], [BETA]: [{ ...term('hc:t1', 'claude', 'running'), subscribed: 'prompt' }], [GAMMA]: [] });
    fireEvent.click(screen.getByRole('button', { name: 'Terminals in beta' }));
    await rightClick(termRow('hc:t1'));
    await pick('Stop events');
    await act(async () => { fireEvent.click(nameOf(GAMMA), { detail: 1 }); });
    await watch(GAMMA);
    expect(actions.calls).toEqual([]);
    await rightClick(termRow('hc:t1'));
    await pick('Stop events');
    await watch(BETA);
    expect(removed(actions)).toEqual([['endSubscription', BETA, 'hc:t1']]);
  });

  it('take input in the tile of the active terminal, in this space and in another', async () => {
    const { live, watch, layoutPort } = await mount({
      [ALPHA]: [term('hc:t1', 'claude', 'running'), term('hc:t2', 'codex', 'running')], [BETA]: [term('hc:t3', 'server', 'running')],
    });
    await rightClick(termRow('hc:t2'));
    await pick('Take input');
    expect((await live('hc:t2', 7)).focused).toBe(true);
    expect(termRow('hc:t2').getAttribute('aria-current')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: 'Terminals in beta' }));
    await rightClick(termRow('hc:t3'));
    await pick('Take input');
    await watch(BETA);
    expect(selectedPath()).toBe(BETA);
    expect((await live('hc:t3', 8)).focused).toBe(true);
    expect(layoutPort.calls.some((call) => call.kind === 'mutate')).toBe(false);
  });

  it('open Add terminal at a space that was not in view', async () => {
    const { watch } = await mount({ [ALPHA]: [], [BETA]: [] });
    await rightClick(nameOf(BETA));
    await pick('Add terminal…');
    await watch(BETA);
    expect(selectedPath()).toBe(BETA);
    expect(screen.getByRole('menu', { name: 'Add terminal' })).toBeTruthy();
  });
});

describe('closing a space from the rail', () => {
  const claude = term('hc:t1', 'claude', 'running', 'sp1');
  const old = term('hc:t2', 'old build', 'exited', 'sp1');
  const sp1 = herdr('sp1', '/somewhere/else', 'Alpha');

  it('asks at once, closes, takes the finished terminals along and goes to the neighbour', async () => {
    const { actions, asked, show } = await mount({ [ALPHA]: [claude, old], [BETA]: [] }, [sp1]);
    await rightClick(nameOf(ALPHA));
    await pick('Close space…');
    expect(screen.queryByTestId('space-management')).toBeNull();
    expect(asked[0]!.op).toEqual({ type: 'preview_close', space: 'sp1' });
    expect(document.activeElement?.textContent).toBe('Cancel');
    await asked[0]!.answer(preview(sp1, ['hc:t1']));
    await press('Close space');
    expect(asked[1]!.op).toEqual({ type: 'close', space: 'sp1', offer: OFFER });
    expect(actions.calls).toEqual([]);
    await asked[1]!.answer({ type: 'closed', space: sp1, ended_count: 1 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    // The one that is still listed as running waits; the finished one goes first.
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t2']]);
    await show({ [ALPHA]: [{ ...claude, state: 'exited' }], [BETA]: [] });
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t2'], ['removeTerminal', ALPHA, 'hc:t1']]);
    await show({ [BETA]: [] });
    expect(selectedPath()).toBe(BETA);
    expect(document.activeElement).toBe(nameOf(BETA));
  });

  it('keeps what else runs in the folder, and its finished terminals', async () => {
    const other = term('hc:t3', 'server', 'running');
    const done = term('hc:t4', 'lint', 'exited');
    const { actions, asked, show } = await mount({ [ALPHA]: [claude, other, done] }, [sp1]);
    await rightClick(nameOf(ALPHA));
    await pick('Close space…');
    await asked[0]!.answer(preview(sp1, ['hc:t1']));
    await press('Close space');
    await asked[1]!.answer({ type: 'closed', space: sp1, ended_count: 1 });
    await show({ [ALPHA]: [{ ...claude, state: 'exited' }, other, done] });
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t1']]);
    expect(selectedPath()).toBe(ALPHA);
  });

  it('leaves a terminal that was started after the user said so, also when it has finished', async () => {
    const { actions, asked, show } = await mount({ [ALPHA]: [claude, old], [BETA]: [] }, [sp1]);
    await rightClick(nameOf(ALPHA));
    await pick('Close space…');
    await asked[0]!.answer(preview(sp1, ['hc:t1']));
    await press('Close space');
    // Listed before the host answers, which it does once the terminals have ended, or after.
    await show({ [ALPHA]: [term('hc:t8', 'lint', 'exited'), { ...claude, state: 'exited' }, old], [BETA]: [] });
    await asked[1]!.answer({ type: 'closed', space: sp1, ended_count: 1 });
    await show({ [ALPHA]: [term('hc:t8', 'lint', 'exited'), term('hc:t9', 'make', 'exited'), { ...claude, state: 'exited' }, old], [BETA]: [] });
    await show({ [ALPHA]: [term('hc:t8', 'lint', 'exited'), term('hc:t9', 'make', 'exited')], [BETA]: [] });
    expect(removed(actions).map(([, , terminal]) => terminal).sort()).toEqual(['hc:t1', 'hc:t2']);
  });

  it('takes along what the question named as ending too, when it is in this row', async () => {
    const child = term('hc:t5', 'child', 'running', 'sp3');
    const far = term('hc:t6', 'far child', 'running', 'sp4');
    const { actions, asked, show } = await mount({ [ALPHA]: [claude, child], [BETA]: [far] }, [sp1]);
    await rightClick(nameOf(ALPHA));
    await pick('Close space…');
    await asked[0]!.answer(preview(sp1, ['hc:t1'], ['hc:t5', 'hc:t6']));
    await press('Close space');
    await asked[1]!.answer({ type: 'closed', space: sp1, ended_count: 3 });
    await show({ [ALPHA]: [{ ...claude, state: 'exited' }, { ...child, state: 'exited' }], [BETA]: [{ ...far, state: 'exited' }] });
    await show({ [ALPHA]: [{ ...child, state: 'exited' }], [BETA]: [{ ...far, state: 'exited' }] });
    await show({ [BETA]: [{ ...far, state: 'exited' }] });
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t1'], ['removeTerminal', ALPHA, 'hc:t5']]);
    expect(selectedPath()).toBe(BETA);
  });

  it('does not take the row in view for the closed one because something in it ended along', async () => {
    const child = term('hc:t5', 'child', 'running', 'sp3');
    const { actions, asked, show } = await mount({ [ALPHA]: [child], [BETA]: [claude] }, [sp1]);
    await press('Manage spaces…');
    await press('Close space…');
    await asked[0]!.answer(preview(sp1, ['hc:t1'], ['hc:t5']));
    await press('Close space');
    await asked[1]!.answer({ type: 'closed', space: sp1, ended_count: 2 });
    await show({ [ALPHA]: [{ ...child, state: 'exited' }], [BETA]: [{ ...claude, state: 'exited' }] });
    expect(selectedPath()).toBe(ALPHA);
    expect(actions.calls).toEqual([]);
  });

  it('gives the focus back to the row on Cancel, and keeps the space it selected', async () => {
    const beta = herdr('sp2', `${BETA}/`);
    const { asked } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1, beta]);
    await rightClick(nameOf(BETA));
    await pick('Close space…');
    // An empty one, found by its folder, which need not exist any more.
    expect(asked[0]!.op).toEqual({ type: 'preview_close', space: 'sp2' });
    await asked[0]!.answer(preview(beta));
    expect(screen.getByRole('alertdialog').textContent).toContain('0 terminal sessions');
    await press('Cancel');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(document.activeElement).toBe(nameOf(BETA));
    expect(selectedPath()).toBe(BETA);
    expect(asked).toHaveLength(1);
  });

  it('does not take the key that picked it for an answer', async () => {
    const { asked } = await mount({ [ALPHA]: [claude] }, [sp1]);
    await rightClick(nameOf(ALPHA));
    await act(async () => { fireEvent.keyDown(document.activeElement!, { key: 'Enter' }); });
    await pick('Close space…', 0);
    await asked[0]!.answer(preview(sp1, ['hc:t1']));
    const confirm = screen.getByTestId('space-confirm-close');
    fireEvent.click(confirm, { detail: 0 });
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }), { detail: 0 });
    expect(asked).toHaveLength(1);
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    fireEvent.keyUp(document.activeElement!, { key: 'Enter' });
    await act(async () => { fireEvent.click(confirm, { detail: 0 }); });
    expect(asked[1]!.op).toMatchObject({ type: 'close' });
  });

  it('removes from the list what herdr no longer has, after one question', async () => {
    const { actions, asked, show } = await mount({ [ALPHA]: [old, term('hc:t3', 'tests', 'exited')], [BETA]: [] }, [herdr('sp9', GAMMA)]);
    await rightClick(nameOf(ALPHA));
    expect(entries().at(-1)).toBe('Remove from the list…');
    await pick('Remove from the list…');
    const question = screen.getByRole('alertdialog', { name: 'Remove alpha from the list?' });
    expect(within(question).getAllByRole('listitem').map((each) => each.textContent)).toEqual(['old build', 'tests']);
    expect(document.activeElement?.textContent).toBe('Cancel');
    expect(actions.calls).toEqual([]);
    await press('Remove');
    // One after the other: the host takes four at a time.
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t2'], ['removeTerminal', ALPHA, 'hc:t3']]);
    await show({ [BETA]: [] });
    expect(selectedPath()).toBe(BETA);
    expect(asked).toHaveLength(0);
  });

  it('clears the space in view after a close from Manage… too', async () => {
    const { actions, asked, show } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1]);
    await press('Manage spaces…');
    await press('Close space…');
    await asked[0]!.answer(preview(sp1, ['hc:t1']));
    await press('Close space');
    await asked[1]!.answer({ type: 'closed', space: sp1, ended_count: 1 });
    await show({ [ALPHA]: [{ ...claude, state: 'exited' }], [BETA]: [] });
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t1']]);
  });

  it('removes only the finished terminals the question named', async () => {
    const { actions, show } = await mount({ [ALPHA]: [old] });
    await rightClick(nameOf(ALPHA));
    await pick('Remove from the list…');
    const later = term('hc:t6', 'later', 'exited');
    await show({ [ALPHA]: [later, old] });
    expect(within(screen.getByRole('alertdialog')).getAllByRole('listitem').map((each) => each.textContent)).toEqual(['old build']);
    await press('Remove');
    await show({ [ALPHA]: [later, term('hc:t7', 'latest', 'exited')] });
    expect(removed(actions)).toEqual([['removeTerminal', ALPHA, 'hc:t2']]);
  });

  it('drops the question about a finished space when something runs there again', async () => {
    const { actions, show } = await mount({ [ALPHA]: [old] });
    await rightClick(nameOf(ALPHA));
    await pick('Remove from the list…');
    await show({ [ALPHA]: [old, term('hc:t5', 'zsh', 'running')] });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(actions.calls).toEqual([]);
  });

  it('is dimmed while something runs that herdr has no space for', async () => {
    await mount({ [ALPHA]: [term('hc:t1', 'server', 'running')] }, []);
    await rightClick(nameOf(ALPHA));
    expect(entries().at(-1)).toBe('(Close space…End its terminals first)');
  });

  it('stays usable while the host is slow, and says after the pick what is wrong', async () => {
    const { asked } = await mount({ [ALPHA]: [claude] }, null);
    await rightClick(nameOf(ALPHA));
    expect(entries().at(-1)).toBe('Close space…');
    await pick('Close space…');
    // The question's own read waits for the menu's: a host answers one at a time.
    expect(asked).toHaveLength(1);
    await asked[0]!.fail('Too slow');
    await waitFor(() => expect(asked).toHaveLength(2));
    await asked[1]!.answer({ type: 'refused', code: 'unavailable', message: 'The host is busy.' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.getByTestId('space-management-notice').textContent).toContain('Could not look up alpha. The host is busy.');
    expect(document.activeElement).toBe(nameOf(ALPHA));
  });

  it('is dimmed too where the core has no layout of herdr at all', async () => {
    const { request } = await mount({ [ALPHA]: [term('hc:t1', 'server', 'running')] }, null);
    request.mockResolvedValue({ type: 'refused', code: 'layout_missing', message: 'No layout.' } as never);
    await rightClick(nameOf(ALPHA));
    expect(entries().at(-1)).toBe('(Close space…End its terminals first)');
    request.mockRestore();
  });

  it('is dropped, and says so, when the connection it was asked on is gone', async () => {
    const { asked, show } = await mount({ [ALPHA]: [claude] }, [sp1]);
    await rightClick(nameOf(ALPHA));
    await pick('Close space…');
    await asked[0]!.answer(preview(sp1, ['hc:t1']));
    await show({ [ALPHA]: [claude] }, { connectionNumber: '2' as DecimalU64 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.getByTestId('space-management-notice').textContent).toContain('nothing was done to alpha');
  });

  it('opens Manage where the folder has several herdr spaces', async () => {
    await mount({ [ALPHA]: [claude, term('hc:t2', 'codex', 'running', 'sp2')] }, [sp1, herdr('sp2', ALPHA)]);
    await rightClick(nameOf(ALPHA));
    await pick('Close space…');
    expect(within(screen.getByRole('dialog', { name: 'Manage spaces' })).getAllByRole('button', { name: 'Close space…' })).toHaveLength(2);
  });

  it('is in the palette for the space in view, and in its own words', async () => {
    const { asked } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1]);
    await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
    const close = screen.getAllByRole('option').filter((option) => option.querySelector('.label')?.textContent === 'Close space…');
    expect(close.map((option) => option.querySelector('.detail')?.textContent)).toEqual(['alpha']);
    await act(async () => { fireEvent.click(close[0]!, { detail: 1 }); });
    expect(asked[0]!.op).toEqual({ type: 'preview_close', space: 'sp1' });
    expect(document.activeElement?.textContent).toBe('Cancel');
    await press('Cancel');
    expect(document.activeElement).toBe(nameOf(ALPHA));
  });

  it('keeps its place in the palette, and the marked entry, when the host answers', async () => {
    const { request } = await mount({ [ALPHA]: [term('hc:t1', 'server', 'running')], [BETA]: [] }, null);
    let answer: (result: ManagementResult) => void = () => undefined;
    request.mockReturnValueOnce(new Promise((resolve) => { answer = resolve; }));
    await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
    const labels = () => screen.getAllByRole('option').map((option) => option.querySelector('.label')?.textContent);
    const marked = () => screen.getByRole('option', { selected: true }).querySelector('.label')?.textContent;
    const before = labels();
    for (let at = 0; at < before.indexOf('alpha'); at += 1) fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
    expect(marked()).toBe('alpha');
    await act(async () => answer({ type: 'inventory', spaces: [] }));
    expect(labels()).toEqual(before);
    expect(marked()).toBe('alpha');
    const close = screen.getAllByRole('option').find((option) => option.querySelector('.label')?.textContent === 'Close space…');
    expect(close?.querySelector('.detail')?.textContent).toBe('alpha · End its terminals first');
  });

  it('says why not when picked in the palette before the host has sent its terminals', async () => {
    const { asked, show } = await mount({ [ALPHA]: [claude] }, null);
    await show({ [ALPHA]: [claude] }, { connectionNumber: '2' as DecimalU64, spacesLive: false });
    await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
    const entry = screen.getAllByRole('option').find((option) => option.querySelector('.label')?.textContent === 'Close space…')!;
    expect(entry.querySelector('.detail')?.textContent).toBe('alpha · Its host has not sent its terminals yet');
    await act(async () => { fireEvent.click(entry, { detail: 1 }); });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.getByText(/Couldn't close alpha: Its host has not sent its terminals yet/)).toBeTruthy();
    expect(asked).toHaveLength(0);
  });

  it('says Remove from the list in the palette too', async () => {
    await mount({ [ALPHA]: [old] });
    await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
    expect(screen.getAllByRole('option').map((option) => option.querySelector('.label')?.textContent)).toContain('Remove from the list…');
  });
});
