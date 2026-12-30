import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { defaultClientState } from '../../src/model/clientState';
import type { HostView, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { type ManagedSpace, ManagementFailure, type ManagementOp, type ManagementResult } from '../../src/model/spaceManagement';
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
    request: (_: unknown, op: ManagementOp, options?: { isCurrent?: () => boolean }) => {
      // As the port does, right before it sends.
      if (options?.isCurrent?.() === false) return Promise.reject(new ManagementFailure('host_changed', 'not_sent', 'This request is no longer current.'));
      if (op.type === 'inventory' && spaces !== null) return Promise.resolve({ type: 'inventory', spaces: [...spaces] } as ManagementResult);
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
    expect(entries()).toEqual(['Add terminal…', 'Rename…', 'Collapse', '(Move upIt is the first)', 'Move down', 'Copy folder', 'Close space…']);
    await rightClick(termRow('hc:t1'));
    expect(entries()).toEqual(['Show', 'Show in the focused tile', 'Take input', 'Rename…', 'Stop events', 'Copy folder', 'Copy address', 'End terminal…']);
    await rightClick(termRow('hc:t2'));
    expect(entries()).toEqual(['Show', 'Show in the focused tile', 'Rename…', 'Copy folder', 'Copy address', 'Remove terminal']);
    await show({ [ALPHA]: [term('hc:t1', 'claude', 'running', 'sp1')], [BETA]: [] }, { connection: { kind: 'reconnecting', attempt: 1 }, spacesLive: false });
    await rightClick(nameOf(ALPHA));
    expect(entries()).toContain("(Add terminal…mac isn't connected)");
    expect(entries()).toContain("(Close space…mac isn't connected)");
    await rightClick(termRow('hc:t1'));
    expect(entries()).toContain("(End terminal…mac isn't connected)");
    expect(entries()).toContain("(Rename…mac isn't connected)");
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

describe('renaming from the rail', () => {
  const claude = term('hc:t1', 'claude', 'running', 'sp1');
  const sp1 = herdr('sp1', ALPHA, 'Alpha');
  const field = () => screen.getByRole<HTMLInputElement>('textbox', { name: /^(Space|Terminal) name$/ });
  const type = (value: string) => act(async () => { fireEvent.change(field(), { target: { value } }); });
  const key = (name: string, more: object = {}) => act(async () => { fireEvent.keyDown(document.activeElement!, { key: name, ...more }); });
  const renamed = (actions: MemoryTerminalActionPort) => actions.calls.map((call) => [call.method, call.space, call.terminal, call.name]);

  it('edits a terminal in its row: Enter keeps the name, and an empty one takes it away', async () => {
    const { actions, show } = await mount({ [ALPHA]: [claude, term('hc:t2', 'old', 'exited')] }, [sp1]);
    for (const [id, was, typed, sent] of [['hc:t1', 'claude', '  Review ', 'Review'], ['hc:t2', 'old', '', '']] as const) {
      await rightClick(termRow(id));
      await pick('Rename…');
      expect(termRow(id).contains(field())).toBe(true);
      expect(document.activeElement).toBe(field());
      expect([field().value, field().selectionStart, field().selectionEnd]).toEqual([was, 0, was.length]);
      await type(typed);
      await key('Enter');
      expect(screen.queryByRole('textbox', { name: 'Terminal name' })).toBeNull();
      expect(renamed(actions).at(-1)).toEqual(['renameTerminal', ALPHA, id, sent]);
      expect(document.activeElement).toBe(termRow(id).querySelector('.terminal-entry'));
      // The same Enter, still held, doesn't press the row it was given to.
      expect(fireEvent.keyDown(document.activeElement!, { key: 'Enter', repeat: true })).toBe(false);
    }
    await show({ [ALPHA]: [{ ...claude, name: 'Review' }] });
    expect(termRow('hc:t1').querySelector('.name')!.textContent).toBe('Review');
  });

  it('cancels with Escape, sends nothing for an untouched name, and keeps what was typed when the field is left', async () => {
    const { actions } = await mount({ [ALPHA]: [claude] }, [sp1]);
    const start = async () => {
      await rightClick(termRow('hc:t1'));
      await pick('Rename…');
    };
    await start();
    await type('other');
    await key('Escape');
    await start();
    await key('Enter');
    await start();
    await act(async () => nameOf(ALPHA).focus());
    expect(screen.queryByRole('textbox', { name: 'Terminal name' })).toBeNull();
    expect(actions.calls).toEqual([]);
    await start();
    await type('other');
    await act(async () => nameOf(ALPHA).focus());
    expect(renamed(actions)).toEqual([['renameTerminal', ALPHA, 'hc:t1', 'other']]);
    expect(document.activeElement).toBe(nameOf(ALPHA));
  });

  it('sends no key to a terminal, and leaves the keys of an input method alone', async () => {
    const { actions, live } = await mount({ [ALPHA]: [claude] }, [sp1]);
    const xterm = await live('hc:t1', 7);
    await rightClick(termRow('hc:t1'));
    await pick('Rename…');
    await key('Enter', { isComposing: true });
    await key('a');
    await key('ContextMenu');
    await act(async () => { fireEvent.contextMenu(field(), { button: 2 }); });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(field());
    expect(xterm.focused).toBe(false);
    expect(actions.calls).toEqual([]);
  });

  it('names a space through its herdr space, wherever the row stands', async () => {
    const { asked, layoutPort } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1, herdr('sp2', BETA, 'Beta')]);
    const watched = layoutPort.calls.length;
    await rightClick(nameOf(BETA));
    await pick('Rename…');
    expect(field().value).toBe('beta');
    await type(' Neu/2 ');
    await key('Enter');
    expect(asked.map((each) => each.op)).toEqual([{ type: 'rename', space: 'sp2', name: 'Neu/2' }]);
    expect(document.activeElement).toBe(nameOf(BETA));
    await asked[0]!.answer({ type: 'renamed', space: { ...sp1, id: 'sp2' } });
    expect(screen.queryByRole('alert')).toBeNull();
    // Nothing else was selected for it.
    expect(selectedPath()).toBe(ALPHA);
    expect(layoutPort.calls).toHaveLength(watched);
  });

  it('says at the row why a name does not do, and keeps the field for Enter', async () => {
    const { actions, asked } = await mount({ [ALPHA]: [claude] }, [sp1]);
    await rightClick(nameOf(ALPHA));
    await pick('Rename…');
    for (const [name, reason] of [
      [' ', 'A space needs a name.'], ['a / b', 'can’t hold'], ['a /', 'can’t hold'], ['x'.repeat(257), 'at most 256 bytes'],
    ] as const) {
      await type(name);
      await key('Enter');
      const alert = screen.getByRole('alert');
      expect(alert.textContent).toContain(reason);
      expect(spaceRow(ALPHA).contains(alert)).toBe(true);
      expect(field().getAttribute('aria-describedby')).toBe(alert.id);
      expect(document.activeElement).toBe(field());
    }
    await type('fine');
    expect(screen.queryByRole('alert')).toBeNull();
    await type('a / b');
    await act(async () => nameOf(ALPHA)?.focus() ?? screen.getByRole('button', { name: 'New space…' }).focus());
    // Left with a name that can't be: nothing is sent, and the reason stays until it is dismissed.
    expect(screen.queryByRole('textbox', { name: 'Space name' })).toBeNull();
    expect(screen.getByRole('alert').textContent).toContain('can’t hold');
    await press('Dismiss');
    expect(screen.queryByRole('alert')).toBeNull();
    expect(asked).toEqual([]);
    // A terminal's may hold it.
    await rightClick(termRow('hc:t1'));
    await pick('Rename…');
    await type('a / b');
    await key('Enter');
    expect(renamed(actions)).toEqual([['renameTerminal', ALPHA, 'hc:t1', 'a / b']]);
  });

  it('says at the row what the host refused, or did only in part', async () => {
    const { actions, asked } = await mount({ [ALPHA]: [claude] }, [sp1]);
    actions.fail('The core is gone.', 'internal');
    await rightClick(termRow('hc:t1'));
    await pick('Rename…');
    await type('x');
    await key('Enter');
    expect(termRow('hc:t1').querySelector('[role="alert"]')!.textContent).toContain("Couldn't rename it: The core is gone.");
    for (const [reply, said] of [
      [{ type: 'refused', code: 'layout_conflict', message: 'Try again.' }, "Couldn't rename it: Try again."],
      [{ type: 'rename_incomplete', space: sp1, message: 'The list may show the old name.' }, 'The list may show the old name.'],
      [{ type: 'commit_unknown', space: sp1, message: 'Check Manage.' }, 'Check Manage.'],
    ] as const) {
      await rightClick(nameOf(ALPHA));
      await pick('Rename…');
      expect(screen.queryByRole('alert')).toBeNull();
      await type('New');
      await key('Enter');
      await asked.at(-1)!.answer(reply);
      expect(within(spaceRow(ALPHA)).getByRole('alert').textContent).toContain(said);
    }
  });

  it('is dimmed for a row that herdr has no space for, or several', async () => {
    await mount({
      [ALPHA]: [term('hc:t1', 'server', 'running')], [BETA]: [term('hc:t2', 'a', 'running', 'sp2'), term('hc:t3', 'b', 'running', 'sp3')],
    }, [herdr('sp2', BETA), herdr('sp3', BETA)]);
    await rightClick(nameOf(ALPHA));
    expect(entries()[1]).toBe('(Rename…herdr has no space for it, so it has its folder’s name)');
    await rightClick(nameOf(BETA));
    expect(entries()[1]).toBe('(Rename…Several herdr spaces share its folder)');
  });

  it('selects the space of a terminal first, and edits once it is watched', async () => {
    const { actions, watch } = await mount({ [ALPHA]: [], [BETA]: [term('hc:t3', 'server', 'running')] });
    fireEvent.click(screen.getByRole('button', { name: 'Terminals in beta' }));
    await rightClick(termRow('hc:t3'));
    await pick('Rename…');
    expect(selectedPath()).toBe(BETA);
    expect(screen.queryByRole('textbox', { name: 'Terminal name' })).toBeNull();
    await watch(BETA);
    expect(document.activeElement).toBe(field());
    await type('api');
    await key('Enter');
    expect(renamed(actions)).toEqual([['renameTerminal', BETA, 'hc:t3', 'api']]);
  });

  it('is in the palette, and opens the list the row is in', async () => {
    const { actions, asked } = await mount({ [ALPHA]: [claude] }, [sp1]);
    const run = async (label: string) => {
      await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
      const option = screen.getAllByRole('option').find((each) => each.querySelector('.label')?.textContent === label)!;
      await act(async () => { fireEvent.click(option, { detail: 1 }); });
    };
    fireEvent.click(screen.getByRole('button', { name: 'Terminals in alpha' }));
    expect(termRow('hc:t1')).toBeNull();
    await run('Rename terminal…: claude');
    expect(document.activeElement).toBe(field());
    await type('Review');
    await key('Enter');
    expect(renamed(actions)).toEqual([['renameTerminal', ALPHA, 'hc:t1', 'Review']]);
    await run('Rename space…');
    expect(document.activeElement).toBe(field());
    await type('New');
    await key('Enter');
    expect(asked[0]!.op).toEqual({ type: 'rename', space: 'sp1', name: 'New' });
  });

  it('stays in the palette when herdr has no such space, and says so after the pick', async () => {
    await mount({ [ALPHA]: [claude] }, []);
    await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
    const entry = screen.getAllByRole('option').find((option) => option.querySelector('.label')?.textContent === 'Rename space…')!;
    expect(entry.querySelector('.detail')?.textContent).toMatch(/^alpha · ./);
    await act(async () => { fireEvent.click(entry, { detail: 1 }); });
    expect(screen.queryByRole('textbox', { name: 'Space name' })).toBeNull();
    expect(document.querySelector('.rail-name-fault')?.textContent).toContain("Can't rename it: ");
  });

  it.each([
    ['another core has the same folder', { connectionNumber: '2' as DecimalU64, backend: { id: 'herdr-core', instance: 'core-b' } }, 'Its host has reconnected'],
    ['the host has reconnected', { connectionNumber: '2' as DecimalU64 }, 'Its host has reconnected'],
    ['the connection is lost', { connection: { kind: 'reconnecting', attempt: 1 }, spacesLive: false }, "mac isn't connected"],
  ] as [string, Partial<HostView>, string][])('ends with a notice when %s, and sends nothing', async (_, over, reason) => {
    const { actions, asked, show } = await mount({ [ALPHA]: [claude] }, [sp1]);
    for (const row of [() => nameOf(ALPHA), () => termRow('hc:t1')]) {
      await show({ [ALPHA]: [claude] });
      await rightClick(row());
      await pick('Rename…');
      await type('Draft');
      await show({ [ALPHA]: [claude] }, over);
      expect(screen.queryByRole('textbox', { name: /^(Space|Terminal) name$/ })).toBeNull();
      expect(within(spaceRow(ALPHA)).getByRole('alert').textContent).toContain(`Couldn't rename it: ${reason}`);
      expect(spaceRow(ALPHA).contains(document.activeElement)).toBe(true);
    }
    expect(asked).toEqual([]);
    expect(actions.calls).toEqual([]);
  });

  it('ends, and sends nothing, when the row comes to stand for another herdr space', async () => {
    const other = { [ALPHA]: [{ ...claude, herdrSpace: 'sp9' }] };
    const said = "Couldn't rename it: Its row stands for another herdr space now";
    const start = async (how: 'menu' | 'double click') => {
      if (how === 'menu') {
        await rightClick(nameOf(ALPHA));
        await pick('Rename…');
      } else {
        const name = nameOf(ALPHA).querySelector('.space-name')!;
        await act(async () => {
          for (const detail of [1, 2]) {
            fireEvent.mouseDown(name, { button: 0, detail });
            fireEvent.pointerUp(name, { button: 0 });
            fireEvent.click(name, { detail });
          }
          fireEvent.doubleClick(name, { detail: 2 });
        });
      }
      await type('New');
    };
    for (const how of ['menu', 'double click'] as const) {
      const { asked, show } = await mount({ [ALPHA]: [claude] }, null);
      const inventory = (id: string) => asked.at(-1)!.answer({ type: 'inventory', spaces: [herdr(id, ALPHA)] });
      const sent = () => asked.filter((each) => each.op.type !== 'inventory').map((each) => each.op);
      // Enter waits for the answer, and the folder is another's by then; or the row alone has changed.
      for (const answer of ['sp9', 'sp1']) {
        await start(how);
        await key('Enter');
        await show(other);
        await inventory(answer);
        expect(screen.getByRole('alert').textContent, how).toContain(said);
        await show({ [ALPHA]: [claude] });
      }
      // The answer alone says so, before the row does.
      await start(how);
      await inventory('sp9');
      expect(screen.queryByRole('textbox', { name: 'Space name' }), how).toBeNull();
      expect(screen.getByRole('alert').textContent, how).toContain("Can't rename it: Its row stands for another herdr space now");
      // The row does while the field is open, before the answer and after it.
      for (const known of [false, true]) {
        await start(how);
        if (known) await inventory('sp1');
        await show(other);
        expect(screen.queryByRole('textbox', { name: 'Space name' }), how).toBeNull();
        expect(screen.getByRole('alert').textContent, how).toContain(said);
        if (!known) await inventory('sp9');
        await show({ [ALPHA]: [claude] });
      }
      expect(sent(), how).toEqual([]);
      cleanup();
    }
  });

  describe.each(['menu, answered', 'menu, waiting', 'double click', 'palette, answered', 'palette, waiting'] as const)('from the %s', (way) => {
    const inventory = (...spaces: ManagedSpace[]) => ({ type: 'inventory', spaces });
    it.each([
      ['its own', 'sp1', inventory(sp1), null],
      ['only another one in the folder', 'sp1', inventory(herdr('sp9', ALPHA)), 'Its row stands for another herdr space now'],
      ['none', 'sp1', inventory(), 'herdr has no space for it'],
      ['no answer', 'sp1', { type: 'refused', code: 'busy', message: 'It is busy.' }, 'It is busy.'],
      ['one, and the row named none', undefined, inventory(sp1), null],
      ['none, and the row named none', undefined, inventory(), 'herdr has no space for it'],
    ])('names a space only when it is the one the row stood for: the host has %s', async (_, named, reply, reason) => {
      const { herdrSpace: _named, ...bare } = claude;
      const { asked } = await mount({ [ALPHA]: [named === undefined ? bare : { ...bare, herdrSpace: named }] }, null);
      let read = 0;
      const answer = async () => {
        for (; read < asked.length; read += 1) if (asked[read]!.op.type === 'inventory') await asked[read]!.answer(reply);
      };
      const answered = way.endsWith('answered');
      const known = answered && reply.type === 'inventory';
      if (way.startsWith('menu')) {
        await rightClick(nameOf(ALPHA));
        if (answered) await answer();
        // What the host has said by then dims the entry, with the reason.
        if (known && reason !== null) {
          expect(entries()[1]).toContain(`(Rename…${reason}`);
          return;
        }
        await pick('Rename…');
      } else if (way.startsWith('palette')) {
        await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
        if (answered) await answer();
        const option = screen.getAllByRole('option').find((each) => each.querySelector('.label')?.textContent === 'Rename space…')!;
        await act(async () => { fireEvent.click(option, { detail: 1 }); });
      } else {
        const name = nameOf(ALPHA).querySelector('.space-name')!;
        await act(async () => {
          for (const detail of [1, 2]) {
            fireEvent.mouseDown(name, { button: 0, detail });
            fireEvent.pointerUp(name, { button: 0 });
            fireEvent.click(name, { detail });
          }
          fireEvent.doubleClick(name, { detail: 2 });
        });
      }
      const opened = screen.queryByRole('textbox', { name: 'Space name' }) !== null;
      expect(opened).toBe(!known || reason === null);
      if (opened) {
        await type('New');
        await key('Enter');
      }
      await answer();
      expect(asked.filter((each) => each.op.type !== 'inventory').map((each) => each.op))
        .toEqual(reason === null ? [{ type: 'rename', space: 'sp1', name: 'New' }] : []);
      if (reason !== null) expect(screen.getByRole('alert').textContent).toContain(reason);
    });
  });

  it('is bound by the first answer when the row names no herdr space', async () => {
    const { asked, show } = await mount({ [ALPHA]: [] }, null);
    await rightClick(nameOf(ALPHA));
    await pick('Rename…');
    await type('New');
    await asked[0]!.answer({ type: 'inventory', spaces: [sp1] });
    await show({ [ALPHA]: [claude] });
    expect(field().value).toBe('New');
    await show({ [ALPHA]: [{ ...claude, herdrSpace: 'sp9' }] });
    expect(screen.queryByRole('textbox', { name: 'Space name' })).toBeNull();
    expect(asked).toHaveLength(1);
  });

  it('is for the herdr space it began with', async () => {
    const spaces = [sp1];
    const { asked } = await mount({ [ALPHA]: [] }, spaces);
    await rightClick(nameOf(ALPHA));
    await pick('Rename…');
    await type('New');
    spaces[0] = herdr('sp7', ALPHA);
    await key('Enter');
    expect(asked.map((each) => each.op)).toEqual([{ type: 'rename', space: 'sp1', name: 'New' }]);
    await asked[0]!.answer({ type: 'refused', code: 'space_not_found', message: 'It is gone.' });
    expect(screen.getByRole('alert').textContent).toContain('It is gone.');
  });

  it('waits on Enter for the answer the menu asked for, and takes no later one', async () => {
    const { asked } = await mount({ [ALPHA]: [] }, null);
    await rightClick(nameOf(ALPHA));
    await pick('Rename…');
    await type('New');
    await key('Enter');
    expect(asked.map((each) => each.op)).toEqual([{ type: 'inventory' }]);
    await asked[0]!.answer({ type: 'inventory', spaces: [sp1] });
    expect(asked.slice(1).map((each) => each.op)).toEqual([{ type: 'rename', space: 'sp1', name: 'New' }]);
    await asked[1]!.answer({ type: 'renamed', space: { ...sp1, name: 'New' } });
    // One that can't be read is said, and nothing is sent.
    await rightClick(nameOf(ALPHA));
    await pick('Rename…');
    await type('Newer');
    await key('Enter');
    await asked[2]!.fail('No answer.');
    expect(asked).toHaveLength(3);
    expect(screen.getByRole('alert').textContent).toContain("Couldn't rename it: No answer.");
  });

  it('sends nothing when the row changes while the name waits for the inventory of another menu', async () => {
    for (const changes of [false, true]) {
      const { asked, show } = await mount({ [ALPHA]: [claude], [BETA]: [] }, null);
      await rightClick(nameOf(ALPHA));
      await asked[0]!.answer({ type: 'inventory', spaces: [sp1] });
      await pick('Rename…');
      await type('New');
      const left = field();
      await rightClick(nameOf(BETA));
      await act(async () => { fireEvent.blur(left); });
      expect(asked.map((each) => each.op)).toEqual([{ type: 'inventory' }, { type: 'inventory' }]);
      if (changes) await show({ [ALPHA]: [{ ...claude, herdrSpace: 'sp9' }], [BETA]: [] });
      await asked[1]!.answer({ type: 'inventory', spaces: [sp1] });
      expect(asked.slice(2).map((each) => each.op)).toEqual(changes ? [] : [{ type: 'rename', space: 'sp1', name: 'New' }]);
      if (changes) {
        expect(within(spaceRow(ALPHA)).getByRole('alert', { hidden: true }).textContent)
          .toContain("Couldn't rename it: Its row stands for another herdr space now");
      }
      cleanup();
    }
  });

  it('does not take the answer of the session before for its own', async () => {
    const { asked, show } = await mount({ [ALPHA]: [] }, null);
    await rightClick(nameOf(ALPHA));
    await key('Escape');
    await show({ [ALPHA]: [] }, { connectionNumber: '2' as DecimalU64, backend: { id: 'herdr-core', instance: 'core-b' } });
    await rightClick(nameOf(ALPHA));
    await pick('Rename…');
    await type('New');
    await key('Enter');
    expect(asked).toHaveLength(2);
    await asked[0]!.answer({ type: 'inventory', spaces: [sp1] });
    expect(asked).toHaveLength(2);
    await asked[1]!.answer({ type: 'inventory', spaces: [herdr('sp7', ALPHA)] });
    expect(asked[2]!.op).toEqual({ type: 'rename', space: 'sp7', name: 'New' });
  });

  it('sends nothing when the host reconnects while Enter waits', async () => {
    const { asked, show } = await mount({ [ALPHA]: [] }, null);
    await rightClick(nameOf(ALPHA));
    await pick('Rename…');
    await type('New');
    await key('Enter');
    await show({ [ALPHA]: [] }, { connectionNumber: '2' as DecimalU64, backend: { id: 'herdr-core', instance: 'core-b' } });
    await asked[0]!.answer({ type: 'inventory', spaces: [sp1] });
    expect(asked).toHaveLength(1);
    expect(screen.getByRole('alert').textContent).toContain('Its host has reconnected');
  });

  it('gives a long name again after a lost answer, also when the row shows the start of it', async () => {
    const { asked, show } = await mount({ [ALPHA]: [] }, [sp1]);
    const start = async () => {
      await rightClick(nameOf(ALPHA));
      await pick('Rename…');
    };
    const long = 'x'.repeat(100);
    await start();
    await type(long);
    await key('Enter');
    await asked[0]!.fail('The answer was lost.');
    await show({}, { spaces: [space(HOST_A, ALPHA, [], `${long.slice(0, 63)}…`)] });
    await start();
    expect(field().value).toBe(long);
    await key('Enter');
    expect(asked[1]!.op).toEqual({ type: 'rename', space: 'sp1', name: long });
  });

  it('offers the name again when the host says only later which space it is', async () => {
    const { asked } = await mount({ [ALPHA]: [] }, null);
    const start = async () => {
      await rightClick(nameOf(ALPHA));
      await pick('Rename…');
    };
    const answer = () => asked.at(-1)!.answer({ type: 'inventory', spaces: [sp1] });
    const partial = () => asked.at(-1)!.answer({ type: 'rename_incomplete', space: { ...sp1, name: 'New' }, message: 'Not all.' });
    const sent = () => asked.map((each) => each.op).filter((op) => op.type === 'rename').map((op) => op.name);
    await start();
    await type('New');
    await answer();
    // What was typed stays.
    expect(field().value).toBe('New');
    await key('Enter');
    await partial();
    expect(sent()).toEqual(['New']);
    // The field takes it, selected.
    await start();
    expect(field().value).toBe('alpha');
    await answer();
    expect([field().value, field().selectionStart, field().selectionEnd]).toEqual(['New', 0, 3]);
    await key('Enter');
    await partial();
    expect(sent()).toEqual(['New', 'New']);
    // An Enter that was quicker decides with the answer; Escape sends nothing, nor does what was typed back.
    await start();
    await key('Enter');
    expect(sent()).toHaveLength(2);
    await answer();
    expect(sent()).toEqual(['New', 'New', 'New']);
    await partial();
    await start();
    await key('Escape');
    await answer();
    await start();
    await type('x');
    await type('alpha');
    await answer();
    expect(field().value).toBe('alpha');
    await key('Enter');
    expect(sent()).toHaveLength(3);
  });

  it('sends nothing for an untouched name when there is none to give again', async () => {
    const { asked } = await mount({ [ALPHA]: [] }, null);
    for (const end of [() => asked.at(-1)!.answer({ type: 'inventory', spaces: [sp1] }), () => asked.at(-1)!.fail('No answer.')]) {
      await rightClick(nameOf(ALPHA));
      await pick('Rename…');
      await key('Enter');
      await end();
    }
    expect(asked.map((each) => each.op.type)).toEqual(['inventory', 'inventory']);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it.each([
    ['another herdr space has the row', 'sp7', {}],
    ['the host has reconnected', 'sp1', { connectionNumber: '2' as DecimalU64 }],
  ] as [string, string, Partial<HostView>][])('gives no name again when %s', async (_, id, over) => {
    const spaces = [sp1];
    const { asked, show } = await mount({ [ALPHA]: [] }, spaces);
    const start = async () => {
      await rightClick(nameOf(ALPHA));
      await pick('Rename…');
    };
    await start();
    await type('New');
    await key('Enter');
    await asked[0]!.answer({ type: 'rename_incomplete', space: { ...sp1, name: 'New' }, message: 'Not all.' });
    spaces[0] = herdr(id, ALPHA);
    await show({ [ALPHA]: [] }, over);
    await start();
    expect(field().value).toBe('alpha');
    await key('Enter');
    expect(asked).toHaveLength(1);
  });

  it('keeps what is said at one row while another is renamed', async () => {
    const { asked } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1, herdr('sp2', BETA)]);
    const start = async (path: string) => {
      await rightClick(nameOf(path));
      await pick('Rename…');
    };
    await start(ALPHA);
    await type('A');
    await key('Enter');
    await start(BETA);
    await type(' ');
    await key('Enter');
    await asked[0]!.answer({ type: 'refused', code: 'layout_conflict', message: 'Try again.' });
    expect(within(spaceRow(BETA)).getByRole('alert').textContent).toContain('A space needs a name.');
    await type('B');
    expect(within(spaceRow(BETA)).queryByRole('alert')).toBeNull();
    await key('Escape');
    expect(within(spaceRow(ALPHA)).getByRole('alert').textContent).toContain('Try again.');
    await start(ALPHA);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('sends nothing of a longer name of which only the start is listed', async () => {
    const cut = `${'x'.repeat(63)}…`;
    const { actions, show } = await mount({ [ALPHA]: [{ ...claude, name: cut }] }, [sp1]);
    const enter = async (text: string) => {
      await rightClick(termRow('hc:t1'));
      await pick('Rename…');
      expect(field().value).toBe(cut);
      await type(text);
      await key('Enter');
    };
    await enter(cut.slice(0, -1));
    expect(screen.queryByRole('textbox', { name: 'Terminal name' })).toBeNull();
    await enter(`${cut}y`);
    expect(screen.getByRole('alert').textContent).toContain('longer than is shown');
    await key('Escape');
    expect(actions.calls).toEqual([]);
    // Also when the row has another name by then: the field still holds the cut one.
    await rightClick(termRow('hc:t1'));
    await pick('Rename…');
    await show({ [ALPHA]: [{ ...claude, name: 'short' }] });
    await type(`${cut}y`);
    await key('Enter');
    expect(screen.getByRole('alert').textContent).toContain('longer than is shown');
    await key('Escape');
    expect(actions.calls).toEqual([]);
    await show({ [ALPHA]: [{ ...claude, name: cut }] });
    await enter('x'.repeat(70));
    expect(renamed(actions)).toEqual([['renameTerminal', ALPHA, 'hc:t1', 'x'.repeat(70)]]);
  });

  it('gives a name again, left as it is, after a rename that did not reach all', async () => {
    const { asked, show } = await mount({ [ALPHA]: [claude] }, [sp1]);
    const start = async () => {
      await rightClick(nameOf(ALPHA));
      await pick('Rename…');
    };
    await start();
    await type('New');
    await key('Enter');
    await asked[0]!.answer({ type: 'rename_incomplete', space: { ...sp1, name: 'New' }, message: 'Not all.' });
    // Whether the row shows the old name still or the new one.
    for (const [n, shown] of ['alpha', 'New'].entries()) {
      await show({}, { spaces: [space(HOST_A, ALPHA, [claude], shown)] });
      await start();
      expect(field().value).toBe('New');
      await key('Enter');
      expect(asked[n + 1]!.op).toEqual({ type: 'rename', space: 'sp1', name: 'New' });
      await asked[n + 1]!.answer(n === 0 ? { type: 'rename_incomplete', space: { ...sp1, name: 'New' }, message: 'Not all.' }
        : { type: 'renamed', space: { ...sp1, name: 'New' } });
    }
    // Now nothing is left to be done.
    await start();
    await key('Enter');
    expect(asked).toHaveLength(3);
  });

  it('leaves a list that the palette opened open, for the focus and what is said', async () => {
    const { actions } = await mount({ [ALPHA]: [claude] }, [sp1]);
    const run = async () => {
      if (termRow('hc:t1') !== null) fireEvent.click(screen.getByRole('button', { name: 'Terminals in alpha' }));
      expect(termRow('hc:t1')).toBeNull();
      await act(async () => { fireEvent.keyDown(window, { key: 'k', metaKey: true }); });
      const option = screen.getAllByRole('option').find((each) => each.querySelector('.label')?.textContent === 'Rename terminal…: claude')!;
      await act(async () => { fireEvent.click(option, { detail: 1 }); });
    };
    await run();
    await key('Escape');
    expect(document.activeElement).toBe(termRow('hc:t1').querySelector('.terminal-entry'));
    await run();
    actions.fail('The core is gone.', 'internal');
    await type('x');
    await key('Enter');
    expect(document.activeElement).toBe(termRow('hc:t1').querySelector('.terminal-entry'));
    expect(termRow('hc:t1').querySelector('[role="alert"]')!.textContent).toContain('The core is gone.');
  });

  describe('by a double click on the name', () => {
    const nameIn = (id: string) => termRow(id).querySelector<HTMLElement>('.terminal-entry .name')!;
    const spaceName = (path: string) => nameOf(path).querySelector<HTMLElement>('.space-name')!;
    /** One press and its click, as a browser sends them; `detail` is its count of the clicks at that place. */
    const click = (on: Element, detail: number, more: object = {}) => act(async () => {
      fireEvent.pointerDown(on, { button: 0, pointerType: 'mouse', ...more });
      if (fireEvent.mouseDown(on, { button: 0, detail, ...more })) on.closest<HTMLElement>('button, input')?.focus();
      fireEvent.pointerUp(on, { button: 0, pointerType: 'mouse', ...more });
      fireEvent.click(on, { detail, ...more });
      if (detail === 2) fireEvent.doubleClick(on, { detail, ...more });
    });
    const twice = async (on: () => Element, more: object = {}) => {
      await click(on(), 1, more);
      await click(on(), 2, more);
    };
    const noField = () => expect(screen.queryByRole('textbox', { name: /^(Space|Terminal) name$/ })).toBeNull();

    it('edits a terminal, which the first click shows at once', async () => {
      const { actions, live } = await mount({ [ALPHA]: [claude, term('hc:t2', 'build', 'running', 'sp1')] }, [sp1]);
      await live('hc:t1', 7);
      await click(nameIn('hc:t2'), 1);
      expect(termRow('hc:t2').getAttribute('aria-current')).toBe('true');
      noField();
      await click(nameIn('hc:t2'), 2);
      expect(termRow('hc:t2').contains(field())).toBe(true);
      // The terminal that the clicks asked the focus for comes only now, and leaves it to the field.
      const xterm = await live('hc:t2', 8);
      expect(document.activeElement).toBe(field());
      expect(xterm.focused).toBe(false);
      expect([field().value, field().selectionStart, field().selectionEnd]).toEqual(['build', 0, 5]);
      await type('Tests');
      await key('Enter');
      expect(renamed(actions)).toEqual([['renameTerminal', ALPHA, 'hc:t2', 'Tests']]);
    });

    it('edits a space, which the first click selects at once', async () => {
      const { asked, watch } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1, herdr('sp2', BETA, 'Beta')]);
      await click(spaceName(BETA), 1);
      expect(selectedPath()).toBe(BETA);
      noField();
      await click(spaceName(BETA), 2);
      expect(document.activeElement).toBe(field());
      await watch(BETA);
      expect(document.activeElement).toBe(field());
      await type('Till');
      await key('Enter');
      expect(asked.map((each) => each.op)).toEqual([{ type: 'rename', space: 'sp2', name: 'Till' }]);
    });

    it('edits a terminal of a space that was not in view', async () => {
      const { actions, watch } = await mount({ [ALPHA]: [], [BETA]: [term('hc:t3', 'server', 'running')] });
      fireEvent.click(screen.getByRole('button', { name: 'Terminals in beta' }));
      await twice(() => nameIn('hc:t3'));
      expect(selectedPath()).toBe(BETA);
      await watch(BETA);
      expect(document.activeElement).toBe(field());
      await type('api');
      await key('Enter');
      expect(renamed(actions)).toEqual([['renameTerminal', BETA, 'hc:t3', 'api']]);
    });

    it('does nothing beside the name, on the other buttons, or with a modifier', async () => {
      await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1]);
      for (const on of ['.space-disclosure', '.rail-more', '.command', '.state', '.terminal-action']) {
        await twice(() => spaceRow(ALPHA).querySelector(on) ?? termRow('hc:t1').querySelector(on)!);
        noField();
        for (const open of screen.queryAllByRole('alertdialog')) await act(async () => { fireEvent.keyDown(open, { key: 'Escape' }); });
      }
      for (const modifier of ['ctrlKey', 'metaKey', 'altKey', 'shiftKey']) {
        await twice(() => nameIn('hc:t1'), { [modifier]: true });
        await twice(() => spaceName(ALPHA), { [modifier]: true });
        // Held for one of the two is enough.
        await click(nameIn('hc:t1'), 1, { [modifier]: true });
        await click(nameIn('hc:t1'), 2);
        noField();
      }
    });

    it('needs both clicks on the same name, also when the list moves in between', async () => {
      const build = term('hc:t2', 'build', 'running', 'sp1');
      const { show } = await mount({ [ALPHA]: [claude, build], [BETA]: [] }, [sp1]);
      // Clicked alone before, which is not the first of these two.
      await click(nameIn('hc:t2'), 1);
      await click(nameIn('hc:t1'), 1);
      await show({ [ALPHA]: [build, claude], [BETA]: [] });
      await click(nameIn('hc:t2'), 2);
      noField();
      await click(spaceName(ALPHA), 1);
      await click(nameIn('hc:t2'), 2);
      noField();
      // The first one was on what lay over the row, such as a menu that it closed.
      await click(nameIn('hc:t2'), 1);
      await click(document.body, 1);
      await click(nameIn('hc:t2'), 2);
      noField();
      // The row that moved is still the same one.
      await click(nameIn('hc:t1'), 1);
      await show({ [ALPHA]: [claude, build], [BETA]: [] });
      await click(nameIn('hc:t1'), 2);
      expect(termRow('hc:t1').contains(field())).toBe(true);
    });

    describe('when its own first click moves the list', () => {
      /** Every row that is drawn is 20 px high, so a list that folds moves what is under it. */
      const lay = () => vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function rect(this: Element) {
        const row = this.closest('li[data-term-id], li[data-space-id]');
        const top = [...document.querySelectorAll('li[data-term-id], li[data-space-id]')].indexOf(row!) * 20;
        return { x: 0, y: top, top, bottom: top + 20, left: 0, right: 100, width: 100, height: 20, toJSON: () => undefined };
      });
      const drawn = () => act(async () => { await new Promise((done) => { setTimeout(done); }); });
      const rows = { [ALPHA]: [claude], [BETA]: [], [GAMMA]: [] };
      const herdrs = [sp1, herdr('sp2', BETA, 'Beta'), herdr('sp3', GAMMA, 'Gamma')];
      afterEach(() => { vi.restoreAllMocks(); });

      it('edits the name it began on, and leaves the row that came under the pointer alone', async () => {
        const { watch } = await mount(rows, herdrs);
        lay();
        await click(spaceName(BETA), 1);
        await drawn();
        await click(spaceName(GAMMA), 2);
        expect(nameOf(GAMMA).getAttribute('aria-current')).toBeNull();
        expect(spaceRow(BETA).contains(field())).toBe(true);
        await watch(BETA);
        expect(document.activeElement).toBe(field());
      });

      it('has to be let go on what it was pressed on, and leaves the row alone all the same', async () => {
        const build = term('hc:t2', 'build', 'running', 'sp2');
        await mount({ [ALPHA]: [claude], [BETA]: [build], [GAMMA]: [] }, herdrs);
        lay();
        for (const [down, up, renames] of [['.name', '.command', false], ['.command', '.name', false], ['.command', '.command', true]] as const) {
          await click(spaceName(ALPHA), 1);
          await click(spaceName(BETA), 1);
          const button = termRow('hc:t2').querySelector('.terminal-entry')!;
          const seen = vi.fn();
          button.addEventListener('click', seen);
          await act(async () => {
            fireEvent.mouseDown(button.querySelector(down)!, { button: 0, detail: 2 });
            fireEvent.pointerUp(button.querySelector(up)!, { button: 0 });
            fireEvent.click(button, { detail: 2 });
            fireEvent.doubleClick(button, { detail: 2 });
          });
          expect(seen, `${down} to ${up}`).not.toHaveBeenCalled();
          expect(spaceRow(BETA).querySelector('.space-row .rail-name') !== null, `${down} to ${up}`).toBe(renames);
          if (renames) await key('Escape');
        }
        // Between two rows.
        await click(spaceName(ALPHA), 1);
        await click(spaceName(BETA), 1);
        await click(spaceRow(BETA).parentElement!, 2);
        expect(spaceRow(BETA).contains(field())).toBe(true);
        await key('Escape');
        // Nor on what is blank beside the list.
        await click(spaceName(ALPHA), 1);
        await click(spaceName(BETA), 1);
        await click(document.querySelector('nav[aria-label="Spaces"]')!, 2);
        noField();
      });

      it('leaves a press on a button, outside the list or somewhere else to what it is on', async () => {
        await mount(rows, herdrs);
        lay();
        const back = async () => { await click(spaceName(ALPHA), 1); await click(document.body, 1); };
        for (const other of [() => spaceRow(GAMMA).querySelector('.space-disclosure')!, () => spaceRow(GAMMA).querySelector('.rail-more')!, () => document.body]) {
          await click(spaceName(BETA), 1);
          await drawn();
          const seen = vi.fn();
          const on = other();
          on.addEventListener('click', seen);
          await click(on, 2);
          expect(seen).toHaveBeenCalledTimes(1);
          noField();
          if (screen.queryByRole('menu') !== null) await act(async () => { fireEvent.keyDown(document.activeElement!, { key: 'Escape' }); });
          await back();
        }
        await click(spaceName(BETA), 1);
        await drawn();
        await click(spaceName(GAMMA), 2, { clientX: 30 });
        noField();
        expect(selectedPath()).toBe(GAMMA);
      });

      it('holds back the click of that very press only', async () => {
        await mount(rows, herdrs);
        lay();
        const mouse = (type: string, on: Element, y = 5) => fireEvent(on, new MouseEvent(type, { bubbles: true, cancelable: true, button: 0, buttons: 1, clientX: 5, clientY: y, detail: 2 }));
        const ends: [string, () => void][] = [
          ['let go elsewhere', () => {
            mouse('pointerup', document.body);
            // On what holds both places.
            mouse('click', spaceRow(BETA).parentElement!);
            mouse('dblclick', spaceRow(BETA).parentElement!);
          }],
          ['let go with no click', () => { mouse('pointerup', spaceName(GAMMA)); }],
          ['taken away', () => { mouse('pointercancel', document.body); }],
          ['the window left', () => { fireEvent.blur(window); }],
        ];
        for (const [how, end] of ends) {
          await click(spaceName(ALPHA), 1);
          await click(spaceName(BETA), 1, { clientX: 5, clientY: 5 });
          const order = () => [...document.querySelectorAll('.space-name')].map((each) => each.textContent);
          const was = order();
          await act(async () => {
            mouse('pointerdown', spaceName(GAMMA));
            expect(mouse('mousedown', spaceName(GAMMA)), how).toBe(false);
            // It drags nothing.
            mouse('pointermove', spaceName(GAMMA), 60);
            expect(document.querySelector('[data-dragging]'), how).toBeNull();
            // A key, or what stands for one, still does what it does.
            const more = spaceRow(GAMMA).querySelector('.space-disclosure')!;
            const seen = vi.fn();
            more.addEventListener('click', seen, { once: true });
            fireEvent.click(more, { detail: 0 });
            expect(seen, how).toHaveBeenCalledTimes(1);
            end();
          });
          await drawn();
          noField();
          expect(order(), how).toEqual(was);
          // Over with the press: it holds back nothing that comes without a new one.
          const later = vi.fn();
          const other = spaceRow(GAMMA).querySelector('.space-disclosure')!;
          other.addEventListener('click', later, { once: true });
          await act(async () => { fireEvent.click(other, { detail: 2 }); });
          expect(later, how).toHaveBeenCalledTimes(1);
          await click(spaceName(GAMMA), 2);
          expect(selectedPath(), how).toBe(GAMMA);
        }
      });

      it('is not one when the host moved the list along with the click', async () => {
        const { show } = await mount(rows, herdrs);
        lay();
        for (const first of [ALPHA, BETA]) {
          await click(spaceName(ALPHA), 1);
          await act(async () => {
            void click(spaceName(first), 1);
            void show({ '/src/aaa': [], '/src/aab': [], [ALPHA]: [claude], [BETA]: [], [GAMMA]: [] });
          });
          await click(spaceName(GAMMA), 2);
          expect(selectedPath()).toBe(GAMMA);
          noField();
          await show(rows);
        }
      });

      it('is not one when the host moved the list, before or after', async () => {
        const { show } = await mount(rows, herdrs);
        lay();
        await click(spaceName(ALPHA), 1);
        await drawn();
        await show({ [GAMMA]: [], [ALPHA]: [claude], [BETA]: [] });
        await click(spaceName(GAMMA), 2);
        expect(selectedPath()).toBe(GAMMA);
        noField();
        await click(spaceName(ALPHA), 1);
        await drawn();
        await click(spaceName(BETA), 1);
        await drawn();
        await show({ ...rows, '/src/aaa': [] });
        await click(spaceName(GAMMA), 2);
        expect(selectedPath()).toBe(GAMMA);
        noField();
      });

      it('does nothing when the name is gone', async () => {
        const { show } = await mount(rows, herdrs);
        lay();
        await click(spaceName(BETA), 1);
        await drawn();
        await show({ [ALPHA]: [claude], [GAMMA]: [] });
        const selected = selectedPath();
        expect(selected).not.toBe(GAMMA);
        await click(spaceName(GAMMA), 2);
        noField();
        expect(selectedPath()).toBe(selected);
      });
    });

    it('leaves a double click in the open field to the field', async () => {
      const { actions } = await mount({ [ALPHA]: [claude] }, [sp1]);
      await twice(() => nameIn('hc:t1'));
      await type('one two');
      const open = field();
      await twice(() => open);
      expect(field()).toBe(open);
      expect(open.value).toBe('one two');
      expect(actions.calls).toEqual([]);
    });

    it('does nothing while the host is away', async () => {
      const { show } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1]);
      await show({ [ALPHA]: [claude], [BETA]: [] }, { connection: { kind: 'reconnecting', attempt: 1 } as HostView['connection'] });
      await twice(() => spaceName(ALPHA));
      await twice(() => nameIn('hc:t1'));
      noField();
    });

    it('asks the host anew, whatever it said for a menu before', async () => {
      const { asked } = await mount({ [ALPHA]: [claude], [BETA]: [] }, null);
      const inventory = async (spaces: ManagedSpace[]) => asked.at(-1)!.answer({ type: 'inventory', spaces });
      // Nothing for the row then, and another space than now.
      for (const [before, now] of [[[], 'sp2'], [[herdr('sp2', BETA)], 'sp3']] as const) {
        await rightClick(nameOf(BETA));
        await inventory([...before]);
        await act(async () => { fireEvent.keyDown(document.activeElement!, { key: 'Escape' }); });
        const reads = asked.length;
        await twice(() => spaceName(BETA));
        expect(asked.slice(reads).map((each) => each.op)).toEqual([{ type: 'inventory' }]);
        await inventory([herdr(now, BETA)]);
        await type(`New ${now}`);
        await key('Enter');
        expect(asked.at(-1)!.op).toEqual({ type: 'rename', space: now, name: `New ${now}` });
        await asked.at(-1)!.answer({ type: 'renamed', space: herdr(now, BETA) });
      }
    });

    it('is nothing across a reconnect, or when the row came to stand for another herdr space', async () => {
      const { show } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1]);
      await click(nameIn('hc:t1'), 1);
      await show({ [ALPHA]: [claude], [BETA]: [] }, { backend: { id: 'herdr-core', instance: 'core-b' } });
      await click(nameIn('hc:t1'), 2);
      noField();
      await click(spaceName(ALPHA), 1);
      await show({ [ALPHA]: [claude], [BETA]: [] }, { backend: { id: 'herdr-core', instance: 'core-c' } });
      await click(spaceName(ALPHA), 2);
      noField();
      await click(spaceName(ALPHA), 1);
      await show({ [ALPHA]: [{ ...claude, herdrSpace: 'sp9' }], [BETA]: [] }, { backend: { id: 'herdr-core', instance: 'core-c' } });
      await click(spaceName(ALPHA), 2);
      noField();
    });

    it('does not take an answer that was asked for before it', async () => {
      const { asked } = await mount({ [ALPHA]: [claude], [BETA]: [] }, null);
      await rightClick(nameOf(BETA));
      await act(async () => { fireEvent.keyDown(document.activeElement!, { key: 'Escape' }); });
      await twice(() => spaceName(BETA));
      await type('Till');
      await key('Enter');
      // One question at a time: the new one waits for the answer to the old one.
      expect(asked).toHaveLength(1);
      await asked[0]!.answer({ type: 'inventory', spaces: [herdr('sp2', BETA)] });
      expect(asked.slice(1).map((each) => each.op)).toEqual([{ type: 'inventory' }]);
      await asked[1]!.answer({ type: 'inventory', spaces: [herdr('sp3', BETA)] });
      expect(asked.slice(2).map((each) => each.op)).toEqual([{ type: 'rename', space: 'sp3', name: 'Till' }]);
    });

    it('goes by what the row and the keys are as the first press goes down, and by where the second is let go', async () => {
      const { show } = await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1]);
      const name = () => nameIn('hc:t1');
      const up = (on: Element) => { fireEvent.pointerUp(on, { button: 0 }); };
      await act(async () => { fireEvent.mouseDown(name(), { button: 0, detail: 1 }); });
      await show({ [ALPHA]: [claude], [BETA]: [] }, { backend: { id: 'herdr-core', instance: 'core-b' } });
      await act(async () => { up(name()); fireEvent.click(name(), { detail: 1 }); });
      await click(name(), 2);
      noField();
      await act(async () => { fireEvent.mouseDown(name(), { button: 0, detail: 1, shiftKey: true }); up(name()); fireEvent.click(name(), { detail: 1 }); });
      await click(name(), 2);
      noField();
      // From the name to the command beside it: the click and the double click are the button's.
      const button = name().closest('button')!;
      await click(name(), 1);
      await act(async () => {
        fireEvent.mouseDown(name(), { button: 0, detail: 2, clientX: 25 });
        fireEvent.pointerUp(name(), { button: 0, clientX: 50 });
        fireEvent.click(name(), { detail: 2 });
        fireEvent.doubleClick(name(), { detail: 2 });
      });
      noField();
      await click(name(), 1);
      await act(async () => {
        fireEvent.mouseDown(name(), { button: 0, detail: 2 });
        up(button.querySelector('.command')!);
        fireEvent.click(button, { detail: 2 });
        fireEvent.doubleClick(button, { detail: 2 });
      });
      noField();
      await act(async () => { fireEvent.mouseDown(name(), { button: 0, detail: 1 }); up(button.querySelector('.command')!); fireEvent.click(button, { detail: 1 }); });
      await click(name(), 2);
      noField();
      await twice(name);
      expect(document.activeElement).toBe(field());
    });

    it('is not one when the second press turns into a drag', async () => {
      await mount({ [ALPHA]: [claude], [BETA]: [] }, [sp1]);
      for (const on of [() => spaceName(ALPHA), () => nameIn('hc:t1')]) {
        await click(on(), 1);
        await act(async () => {
          const name = on();
          fireEvent(name, new MouseEvent('pointerdown', { bubbles: true, button: 0, buttons: 1, clientX: 5, clientY: 5 }));
          fireEvent.mouseDown(name, { button: 0, detail: 2, clientX: 5, clientY: 5 });
          fireEvent(name, new MouseEvent('pointermove', { bubbles: true, buttons: 1, clientX: 5, clientY: 40 }));
          fireEvent(name, new MouseEvent('pointermove', { bubbles: true, buttons: 1, clientX: 5, clientY: 5 }));
          fireEvent(name, new MouseEvent('pointerup', { bubbles: true, clientX: 5, clientY: 5 }));
          fireEvent.click(name, { detail: 2, clientX: 5, clientY: 5 });
          fireEvent.doubleClick(name, { detail: 2, clientX: 5, clientY: 5 });
        });
        noField();
      }
    });

    it('takes the field back, and says why, when the host says only then that it has no such space', async () => {
      const { asked } = await mount({ [ALPHA]: [claude], [BETA]: [] }, null);
      await twice(() => spaceName(BETA));
      expect(document.activeElement).toBe(field());
      await asked[0]!.answer({ type: 'inventory', spaces: [sp1] });
      noField();
      expect(screen.getByRole('alert').textContent).toContain("Can't rename it: herdr has no space for it");
      expect(document.activeElement).toBe(nameOf(BETA));
      expect(asked).toHaveLength(1);
    });
  });

  it('ends with its row, and the focus stays in the rail', async () => {
    const { actions, show } = await mount({ [ALPHA]: [claude, term('hc:t2', 'codex', 'running')] }, [sp1]);
    await rightClick(termRow('hc:t2'));
    await pick('Rename…');
    await type('x');
    await show({ [ALPHA]: [claude] });
    expect(screen.queryByRole('textbox', { name: 'Terminal name' })).toBeNull();
    expect(document.activeElement).toBe(nameOf(ALPHA));
    await show({ [ALPHA]: [claude, term('hc:t2', 'codex', 'running')] });
    expect(screen.queryByRole('textbox', { name: 'Terminal name' })).toBeNull();
    expect(actions.calls).toEqual([]);
  });
});
