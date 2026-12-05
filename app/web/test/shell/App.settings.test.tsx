import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../../src/shell/App';
import { createLookController } from '../../src/shell/lookController';
import { FakeMediaQuery } from '../support/fakeMediaQuery';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryLookPort } from '../support/memoryLookPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

async function mount(withLook = true) {
  const lookPort = new MemoryLookPort();
  const controller = createLookController({
    port: lookPort,
    media: new FakeMediaQuery(true),
    root: document.createElement('div'),
    isFontAvailable: () => false,
  });
  await controller.ready;
  const hosts = snapshot([
    host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'cmd')])]),
  ]);
  render(
    <App
      port={new MemoryHostsPort(hosts)}
      clientStatePort={new MemoryClientStatePort()}
      layoutPort={new MemoryLayoutPort()}
      terminalPort={new MemoryTerminalPort()}
      {...(withLook ? { lookController: controller } : {})}
    />,
  );
  await screen.findByRole('navigation', { name: 'Spaces' });
  await act(async () => {});
  return controller;
}

const settings = () => screen.queryByRole('dialog', { name: 'Settings' });
const palette = () => screen.queryByRole('dialog', { name: 'Command palette' });

beforeEach(() => {
  installTerminalDom();
});

describe('App settings', () => {
  it('Cmd+, the Settings… palette entry and the rail Settings button open Settings; while it is open Cmd+K and Cmd+, do nothing', async () => {
    const controller = await mount();
    expect(settings()).toBeNull();

    fireEvent.keyDown(window, { key: ',', metaKey: true });
    expect(settings()).not.toBeNull();
    // The sheet holds the focus while its opening read runs, then Follow herdr has it.
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('checkbox', { name: 'Follow herdr' })));
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(palette()).toBeNull();
    fireEvent.keyDown(window, { key: ',', metaKey: true });
    expect(settings()).not.toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(settings()).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    expect(settings()).not.toBeNull();
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(settings()).toBeNull();

    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    const search = await screen.findByRole('combobox');
    fireEvent.change(search, { target: { value: 'settings' } });
    expect(within(screen.getByRole('listbox')).getAllByRole('option')[0]?.getAttribute('data-palette-entry')).toBe(
      'open-settings',
    );
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(palette()).toBeNull();
    expect(settings()).not.toBeNull();
    controller.dispose();
  });

  it('reloads the settings each time it opens', async () => {
    const controller = await mount();
    const load = vi.spyOn(MemoryLookPort.prototype, 'loadAppSettings');
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    await waitFor(() => expect(load).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    await waitFor(() => expect(load).toHaveBeenCalledTimes(2));
    load.mockRestore();
    controller.dispose();
  });

  it('works with the default look controller', async () => {
    await mount(false);
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    expect(settings()).not.toBeNull();
  });
});
