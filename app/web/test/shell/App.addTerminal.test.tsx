import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { TermId } from '../../src/model/ids';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { fakeXtermFactory } from '../support/fakeXterm';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const PATH = '/src/alpha';

function hosts(terminals: ReturnType<typeof terminal>[], revision = '1') {
  return snapshot([host('mac', HOST_A, connected, [space(HOST_A, PATH, terminals)])], revision);
}

const active = () =>
  [...document.querySelectorAll('[data-term-id][aria-current="true"]')].map((node) =>
    node.getAttribute('data-term-id'),
  );

async function mount(terminals: ReturnType<typeof terminal>[]) {
  const spawn = new MemorySpawnPort();
  spawn.setSpawned('t9' as TermId);
  const hostsPort = new MemoryHostsPort(hosts(terminals));
  const clientStatePort = new MemoryClientStatePort();
  render(
    <App
      port={hostsPort}
      clientStatePort={clientStatePort}
      layoutPort={new MemoryLayoutPort()}
      spawnPort={spawn}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
    />,
  );
  const space = await screen.findByRole('button', { name: 'alpha' });
  await act(async () => {});
  fireEvent.click(space);
  return { spawn, hostsPort, clientStatePort };
}

async function addShell() {
  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: 'Add terminal' }));
  });
  await act(async () => {
    fireEvent.click(screen.getByRole('menuitem', { name: /^Shell/ }));
  });
}

const spaceWrites = (port: MemoryClientStatePort) =>
  port.writes.flatMap((write) =>
    write.kind === 'space' ? [write.state.activeTerminal] : [],
  );

describe('App Add terminal', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('a late reply from the space left behind never replaces the newer pick', async () => {
    const twoSpaces = (zed: ReturnType<typeof terminal>[], revision: string) =>
      snapshot(
        [
          host('mac', HOST_A, connected, [
            space(HOST_A, PATH, [terminal('t1', 'first')]),
            space(HOST_A, '/src/zed', zed),
          ]),
        ],
        revision,
      );
    const spawn = new MemorySpawnPort();
    spawn.deferSpawn();
    const hostsPort = new MemoryHostsPort(twoSpaces([terminal('t3', 'last')], '1'));
    render(
      <App
        port={hostsPort}
        clientStatePort={new MemoryClientStatePort()}
        layoutPort={new MemoryLayoutPort()}
        spawnPort={spawn}
        terminalPort={new MemoryTerminalPort()}
        createAdapter={fakeXtermFactory().factory}
      />,
    );
    await screen.findByRole('button', { name: 'alpha' });
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    await addShell();
    fireEvent.click(screen.getByRole('button', { name: 'zed' }));
    await waitFor(() => expect(active()).toEqual(['t3']));
    await addShell();
    expect(spawn.spawnCalls().map((call) => call.space)).toEqual([PATH, '/src/zed']);
    // zed's pick answers first, before the roster lists its terminal; alpha's answers after.
    await act(async () => {
      spawn.resolveSpawn('t8' as TermId, 1);
    });
    await act(async () => {
      spawn.resolveSpawn('t7' as TermId, 0);
    });
    act(() => hostsPort.push(twoSpaces([terminal('t3', 'last'), terminal('t8', 'new')], '2')));
    await waitFor(() => expect(active()).toEqual(['t8']));
  });

  it('pending_activation_expires_after_ten_seconds', async () => {
    const { spawn, hostsPort, clientStatePort } = await mount([terminal('t1', 'first')]);
    await waitFor(() => expect(active()).toEqual(['t1']));
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    await addShell();
    expect(spawn.spawnCalls()).toHaveLength(1);
    await act(async () => {
      vi.advanceTimersByTime(10_000);
    });
    act(() => hostsPort.push(hosts([terminal('t1', 'first'), terminal('t9', 'new')], '2')));
    await act(async () => {});
    expect(active()).toEqual(['t1']);
    expect(spaceWrites(clientStatePort)).toEqual(['t1']);
  });

  it('pending_activation_still_live_just_before_ten_seconds', async () => {
    const { hostsPort } = await mount([terminal('t1', 'first')]);
    await waitFor(() => expect(active()).toEqual(['t1']));
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    await addShell();
    await act(async () => {
      vi.advanceTimersByTime(9_999);
    });
    act(() => hostsPort.push(hosts([terminal('t1', 'first'), terminal('t9', 'new')], '2')));
    await act(async () => {});
    vi.useRealTimers();
    await waitFor(() => expect(active()).toEqual(['t9']));
  });

  it('spawned_terminal_becomes_active_once_listed', async () => {
    const { spawn, hostsPort, clientStatePort } = await mount([terminal('t1', 'first')]);
    await waitFor(() => expect(active()).toEqual(['t1']));
    await addShell();
    expect(spawn.spawnCalls()).toHaveLength(1);
    expect(active()).toEqual(['t1']);
    act(() => hostsPort.push(hosts([terminal('t1', 'first'), terminal('t9', 'new')], '2')));
    await waitFor(() => expect(active()).toEqual(['t9']));
    expect(spaceWrites(clientStatePort)).toEqual(['t1', 't9']);
  });

  it('overrides_auto_open_pick', async () => {
    const { hostsPort, clientStatePort } = await mount([]);
    await screen.findByText('No terminals in this space.');
    await addShell();
    act(() => hostsPort.push(hosts([terminal('t1', 'first'), terminal('t9', 'new')], '2')));
    await waitFor(() => expect(active()).toEqual(['t9']));
    expect(spaceWrites(clientStatePort)).toEqual(['t9']);
  });

  async function runPaletteAddTerminal() {
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    await screen.findByRole('dialog', { name: 'Command palette' });
    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'add terminal' } });
    await act(async () => {
      fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
    });
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
  }

  const shell = () => screen.getByRole('menuitem', { name: /^Shell/ });

  it('the_palette_entry_opens_the_menu_and_a_mouse_click_spawns_once', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    await runPaletteAddTerminal();
    expect(document.activeElement).toBe(shell());
    expect(spawn.spawnCalls()).toHaveLength(0);
    await act(async () => {
      fireEvent.click(shell(), { detail: 1 });
    });
    expect(spawn.spawnCalls()).toHaveLength(1);
  });

  it('the_held_palette_key_cannot_pick_shell_and_a_fresh_press_can', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    await runPaletteAddTerminal();
    // The Enter that ran the entry is still down: its auto-repeat reaches the focused Shell, and
    // a keyboard-made click (detail 0) follows it, as a browser's native activation does.
    await act(async () => {
      fireEvent.keyDown(shell(), { key: 'Enter', repeat: true });
      fireEvent.click(shell());
      fireEvent.keyDown(shell(), { key: 'Enter', repeat: true });
      fireEvent.click(shell());
    });
    expect(spawn.spawnCalls()).toHaveLength(0);
    // Released, then pressed again: that press is the pick.
    await act(async () => {
      fireEvent.keyUp(shell(), { key: 'Enter' });
      fireEvent.keyDown(shell(), { key: 'Enter' });
      fireEvent.click(shell());
    });
    expect(spawn.spawnCalls()).toHaveLength(1);
  });

  it('releasing_another_key_does_not_end_the_hold_on_the_palette_key', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    await screen.findByRole('dialog', { name: 'Command palette' });
    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'add terminal' } });
    // Shift down, then Enter runs the entry while Shift is held.
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Shift' });
    await act(async () => {
      fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter', shiftKey: true });
    });
    expect(document.activeElement).toBe(shell());
    await act(async () => {
      fireEvent.keyUp(shell(), { key: 'Shift' });
      // The still-held Enter repeats: the item refuses the repeat, and a keyboard click that a
      // browser made anyway is ignored.
      expect(fireEvent.keyDown(shell(), { key: 'Enter', repeat: true })).toBe(false);
      fireEvent.click(shell());
    });
    expect(spawn.spawnCalls()).toHaveLength(0);
    await act(async () => {
      fireEvent.keyUp(shell(), { key: 'Enter' });
      expect(fireEvent.keyDown(shell(), { key: 'Enter' })).toBe(true);
      fireEvent.click(shell());
    });
    expect(spawn.spawnCalls()).toHaveLength(1);
  });

  it('a_fresh_key_press_without_a_release_also_ends_the_hold', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    await runPaletteAddTerminal();
    await act(async () => {
      fireEvent.keyDown(shell(), { key: 'Enter' });
      fireEvent.click(shell());
    });
    expect(spawn.spawnCalls()).toHaveLength(1);
  });

  it('the_palette_entry_during_a_pick_hands_focus_to_shell_once_the_pick_is_refused', async () => {
    const { spawn, hostsPort } = await mount([terminal('t1', 'first')]);
    spawn.deferSpawn();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Add terminal' }));
    });
    await act(async () => {
      fireEvent.click(shell(), { detail: 1 });
    });
    expect(spawn.spawnCalls()).toHaveLength(1);
    // The host drops and comes back while the pick is pending: a refresh is owed, not done.
    act(() =>
      hostsPort.push(
        snapshot([host('mac', HOST_A, { kind: 'connecting' }, [space(HOST_A, PATH, [terminal('t1', 'first')])])], '2'),
      ),
    );
    await act(async () => {
      hostsPort.push(hosts([terminal('t1', 'first')], '3'));
    });
    expect(spawn.listCalls()).toHaveLength(1);
    // The palette entry runs while Shell is disabled: nothing starts or lists, and the palette
    // gives the focus back to where it was.
    await runPaletteAddTerminal();
    expect(spawn.listCalls()).toHaveLength(1);
    expect(spawn.spawnCalls()).toHaveLength(1);
    const first = screen.getAllByRole('menuitem')[0];
    expect(first?.textContent).toContain('Starting…');
    expect(document.activeElement).not.toBe(first);
    await act(async () => {
      spawn.rejectSpawn('The host disconnected.');
    });
    // The refusal re-enables Shell: the waiting focus lands on it, and the owed refresh lists once.
    expect(document.activeElement).toBe(shell());
    expect(spawn.listCalls()).toHaveLength(2);
    expect(spawn.spawnCalls()).toHaveLength(1);
    expect(screen.getByRole('alert').textContent).toBe("Couldn't add the terminal: The host disconnected.");
  });

  it('the_palette_entry_focuses_shell_from_an_outside_control_with_the_menu_closed', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    const alpha = screen.getByRole('button', { name: 'alpha' });
    alpha.focus();
    expect(document.activeElement).toBe(alpha);
    await runPaletteAddTerminal();
    expect(document.activeElement).toBe(shell());
    expect(spawn.spawnCalls()).toHaveLength(0);
  });

  it('the_palette_entry_focuses_shell_from_an_outside_control_with_the_menu_open', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Add terminal' }));
    });
    const alpha = screen.getByRole('button', { name: 'alpha' });
    alpha.focus();
    expect(document.activeElement).toBe(alpha);
    await runPaletteAddTerminal();
    expect(document.activeElement).toBe(shell());
    expect(spawn.listCalls()).toHaveLength(1);
    expect(spawn.spawnCalls()).toHaveLength(0);
  });

  it('a_palette_opened_again_keeps_the_focus_when_the_pick_is_refused', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    spawn.deferSpawn();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Add terminal' }));
    });
    await act(async () => {
      fireEvent.click(shell(), { detail: 1 });
    });
    await runPaletteAddTerminal();
    fireEvent.keyUp(document.body, { key: 'Enter' });
    // The palette opens again over the starting menu, with a query that matches nothing.
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    await screen.findByRole('dialog', { name: 'Command palette' });
    const input = screen.getByRole('combobox');
    fireEvent.change(input, { target: { value: 'zzzz no match' } });
    expect(document.activeElement).toBe(input);
    await act(async () => {
      spawn.rejectSpawn('The host disconnected.');
    });
    // The waiting focus yields to the palette: its input keeps the focus, and Enter there picks
    // nothing behind it.
    expect(document.activeElement).toBe(input);
    await act(async () => {
      fireEvent.keyDown(input, { key: 'Enter' });
    });
    expect(spawn.spawnCalls()).toHaveLength(1);
    // Escape closes the palette, not the menu under it.
    await act(async () => {
      fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
    });
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    expect(screen.getByRole('menu', { name: 'Add terminal' })).not.toBeNull();
    expect(spawn.spawnCalls()).toHaveLength(1);
  });

  it('the_palette_entry_with_the_menu_open_focuses_shell_without_listing_again', async () => {
    const { spawn } = await mount([terminal('t1', 'first')]);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Add terminal' }));
    });
    expect(spawn.listCalls()).toHaveLength(1);
    await runPaletteAddTerminal();
    expect(screen.getByRole('menu', { name: 'Add terminal' })).not.toBeNull();
    expect(document.activeElement).toBe(shell());
    expect(spawn.listCalls()).toHaveLength(1);
    expect(spawn.spawnCalls()).toHaveLength(0);
  });

  it('activation_adds_no_spawn', async () => {
    const { spawn, hostsPort } = await mount([terminal('t1', 'first')]);
    await addShell();
    act(() => hostsPort.push(hosts([terminal('t1', 'first'), terminal('t9', 'new')], '2')));
    await waitFor(() => expect(active()).toEqual(['t9']));
    act(() => hostsPort.push(hosts([terminal('t9', 'new')], '3')));
    await act(async () => {});
    expect(spawn.spawnCalls()).toHaveLength(1);
    expect(spawn.listCalls()).toHaveLength(1);
  });
});
