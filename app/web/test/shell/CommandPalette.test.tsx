import { act, createEvent, fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { HostsPort } from '../../src/ipc/port';
import type { DecimalU64 } from '../../src/model/ids';
import { CommandPalette } from '../../src/shell/CommandPalette';
import { App } from '../../src/shell/App';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;

function sample() {
  return snapshot([
    host('mac', HOST_A, connected, [
      space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'cmd one')]),
    ]),
    host('mini', HOST_B, { kind: 'failed', message: 'boom', detail: null }, [
      space(HOST_B, '/src/mimir', [terminal('t2', 'remote', 'cmd two')]),
    ]),
  ]);
}

async function mount(port: HostsPort = new MemoryHostsPort(sample())) {
  render(<App terminalPort={new MemoryTerminalPort()} layoutPort={new MemoryLayoutPort()} port={port} clientStatePort={new MemoryClientStatePort()} />);
  await screen.findByRole('navigation', { name: 'Spaces' });
  await act(async () => {});
}

const codesOf = (option: HTMLElement) =>
  Array.from(option.querySelectorAll('.detail code')).map((code) => code.textContent);

const open = async () => {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  await screen.findByRole('dialog', { name: 'Command palette' });
};
const dialog = () => screen.queryByRole('dialog', { name: 'Command palette' });
const search = () => screen.getByRole('combobox');
const options = () => within(screen.getByRole('listbox')).getAllByRole('option');

describe('CommandPalette', () => {
  it('Cmd+K opens and Escape closes', async () => {
    await mount();
    expect(dialog()).toBeNull();
    fireEvent.keyDown(window, { key: 'k' });
    expect(dialog()).toBeNull();
    await open();
    expect(dialog()).not.toBeNull();
    expect(document.activeElement).toBe(search());
    fireEvent.keyDown(search(), { key: 'Escape' });
    expect(dialog()).toBeNull();
  });

  it('marks paths, folders and commands in each detail', async () => {
    await mount();
    await open();
    const byLabel = (label: string) =>
      options().find((o) => o.querySelector('.label')?.textContent === label) as HTMLElement;
    const space = byLabel('alpha');
    expect(space.querySelector('.detail')?.textContent).toBe('mac /src/alpha');
    expect(codesOf(space)).toEqual(['/src/alpha']);
    expect(codesOf(byLabel('first'))).toEqual(['alpha', 'cmd one']);
  });

  it('filters by fuzzy match', async () => {
    await mount();
    await open();
    fireEvent.change(search(), { target: { value: 'mimr' } });
    expect(options().map((o) => o.querySelector('.label')?.textContent)).toEqual(['mimir', 'remote']);
    fireEvent.change(search(), { target: { value: 'zzzz' } });
    expect(screen.queryAllByRole('option')).toHaveLength(0);
  });

  it('moves with Up and Down', async () => {
    await mount();
    await open();
    expect(options()[0]?.getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(search(), { key: 'ArrowDown' });
    expect(options()[1]?.getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(search(), { key: 'ArrowUp' });
    fireEvent.keyDown(search(), { key: 'ArrowUp' });
    expect(options()[0]?.getAttribute('aria-selected')).toBe('true');
  });

  it('keeps the active entry in view', async () => {
    const shown: (string | null | undefined)[] = [];
    Element.prototype.scrollIntoView = function () {
      shown.push(this.querySelector('.label')?.textContent);
    };
    try {
      await mount();
      await open();
      const labels = options().map((option) => option.querySelector('.label')?.textContent);
      for (const key of ['ArrowDown', 'ArrowDown', 'ArrowUp']) fireEvent.keyDown(search(), { key });
      expect(shown).toEqual([labels[1], labels[2], labels[1]]);
      // The first match is the active one again, so the list starts from its top.
      screen.getByRole('listbox').scrollTop = 40;
      fireEvent.change(search(), { target: { value: 'm' } });
      expect(screen.getByRole('listbox').scrollTop).toBe(0);
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView;
    }
  });

  it('a resting pointer takes no entry, and a moving one does', async () => {
    await mount();
    await open();
    const move = (at: number, movementY: number) => {
      const event = createEvent.mouseMove(options()[at]!);
      Object.defineProperties(event, { movementX: { value: 0 }, movementY: { value: movementY } });
      fireEvent(options()[at]!, event);
    };
    const active = () => options().findIndex((option) => option.getAttribute('aria-selected') === 'true');
    fireEvent.keyDown(search(), { key: 'ArrowDown' });
    // The list scrolled under it.
    move(0, 0);
    expect(active()).toBe(1);
    move(0, 1);
    expect(active()).toBe(0);
  });

  it('Enter on space selects like the rail', async () => {
    await mount();
    await open();
    fireEvent.change(search(), { target: { value: 'mimir' } });
    fireEvent.keyDown(search(), { key: 'Enter' });
    expect(dialog()).toBeNull();
    const rail = within(screen.getByRole('region', { name: 'mini' })).getByRole('button', { name: 'mimir' });
    expect(rail.getAttribute('aria-current')).toBe('true');
  });

  it('Enter on terminal selects like the navigator', async () => {
    await mount();
    await open();
    fireEvent.change(search(), { target: { value: 'remote' } });
    expect(options()[0]?.getAttribute('data-palette-entry')).toBe('focus-terminal');
    fireEvent.keyDown(search(), { key: 'Enter' });
    const rail = within(screen.getByRole('region', { name: 'mini' })).getByRole('button', { name: 'mimir' });
    expect(rail.getAttribute('aria-current')).toBe('true');
    const item = document.querySelector('[data-term-id="t2"]');
    expect(item?.getAttribute('aria-current')).toBe('true');
  });

  it('a terminal click on the rail marks the active terminal', async () => {
    await mount();
    fireEvent.click(within(screen.getByRole('region', { name: 'mac' })).getByRole('button', { name: 'alpha' }));
    const list = screen.getByRole('list', { name: 'Terminals in alpha' });
    fireEvent.click(within(list).getByRole('button', { name: /^first/ }));
    expect(document.querySelector('[data-term-id="t1"]')?.getAttribute('aria-current')).toBe('true');
  });

  it('retry calls retryHost with name', async () => {
    const retryHost = vi.fn(() => Promise.resolve());
    const inner = new MemoryHostsPort(sample());
    await mount({
      getSnapshot: () => inner.getSnapshot(),
      onSnapshot: (listener) => inner.onSnapshot(listener),
      retryHost,
    });
    await open();
    fireEvent.change(search(), { target: { value: 'retry' } });
    expect(options()).toHaveLength(1);
    act(() => {
      fireEvent.keyDown(search(), { key: 'Enter' });
    });
    expect(retryHost).toHaveBeenCalledExactlyOnceWith('mini');
    expect(dialog()).toBeNull();
  });

  describe('returns focus to the element focused before it opened', () => {
    const rail = () => screen.getByRole('button', { name: 'alpha' });

    async function openFromRail() {
      await mount();
      rail().focus();
      expect(document.activeElement).toBe(rail());
      await open();
      expect(document.activeElement).toBe(search());
    }

    it('after Escape', async () => {
      await openFromRail();
      fireEvent.keyDown(search(), { key: 'Escape' });
      expect(dialog()).toBeNull();
      expect(document.activeElement).toBe(rail());
    });

    it('after a second Cmd+K', async () => {
      await openFromRail();
      fireEvent.keyDown(window, { key: 'k', metaKey: true });
      expect(dialog()).toBeNull();
      expect(document.activeElement).toBe(rail());
    });

    it('after Enter', async () => {
      await openFromRail();
      fireEvent.keyDown(search(), { key: 'Enter' });
      expect(dialog()).toBeNull();
      expect(document.activeElement).toBe(rail());
    });
  });

  it('Tab and Shift+Tab stay in the search field', async () => {
    await mount();
    await open();
    for (const shiftKey of [false, true]) {
      const notPrevented = fireEvent.keyDown(search(), { key: 'Tab', shiftKey });
      expect(notPrevented).toBe(false);
      expect(document.activeElement).toBe(search());
    }
  });

  it('the field has aria-autocomplete=list', async () => {
    await mount();
    await open();
    expect(search().getAttribute('aria-autocomplete')).toBe('list');
    expect(search().getAttribute('aria-label')).toBe('Search spaces, terminals and panels');
  });

  it('a backdrop click closes and a click inside does not', async () => {
    await mount();
    await open();
    fireEvent.click(search());
    expect(dialog()).not.toBeNull();
    fireEvent.click(screen.getByRole('dialog', { name: 'Command palette' }));
    expect(dialog()).not.toBeNull();
    fireEvent.click(dialog()!.parentElement!);
    expect(dialog()).toBeNull();
  });

  it('shows an untitled panel ID as code in its label and its Close panel detail', async () => {
    const space = { hostId: HOST_A, path: '/src/alpha' };
    render(
      <CommandPalette
        snapshot={sample()}
        panels={{
          space,
          hostName: 'mac',
          panels: [
            {
              id: 'panel-7',
              title: null,
              renderer: 'markdown',
              revision: '1' as DecimalU64,
              state: 'validated',
              error: null,
              createdBy: null,
              lifetime: 'persistent',
            },
          ],
          closedPanels: [],
          tiles: new Map([['panel-7', 't']]),
          focused: { tile: 't', panel: 'panel-7' },
          editable: true,
        }}
        onSelectSpace={() => {}}
        onSelectTerminal={() => {}}
        onRetryHost={() => {}}
        onShowPanel={() => {}}
        onClosePanel={() => {}}
      />,
    );
    await open();
    fireEvent.change(search(), { target: { value: 'panel-7' } });
    const show = options().find((option) => option.getAttribute('data-palette-entry') === 'show-panel');
    expect(show?.querySelector('.label code')?.textContent).toBe('panel-7');
    fireEvent.change(search(), { target: { value: 'close panel' } });
    expect(codesOf(options()[0] as HTMLElement)).toEqual(['panel-7', 'alpha']);
  });

  it('lists panels and runs the panel handlers when given them', async () => {
    const space = { hostId: HOST_A, path: '/src/alpha' };
    const onClosePanel = vi.fn();
    render(
      <CommandPalette
        snapshot={sample()}
        panels={{
          space,
          hostName: 'mac',
          panels: [],
          closedPanels: [],
          tiles: new Map(),
          focused: { tile: 't', panel: 'notes' },
          editable: true,
        }}
        onSelectSpace={() => {}}
        onSelectTerminal={() => {}}
        onRetryHost={() => {}}
        onClosePanel={onClosePanel}
      />,
    );
    await open();
    fireEvent.change(search(), { target: { value: 'close panel' } });
    expect(options()[0]?.getAttribute('data-palette-entry')).toBe('close-panel');
    fireEvent.keyDown(search(), { key: 'Enter' });
    expect(onClosePanel).toHaveBeenCalledExactlyOnceWith(space, 'notes', 'key');
  });

  it('offers Settings… only when the host gives a way to open it, and runs it on Enter', async () => {
    const onOpenSettings = vi.fn();
    const view = render(
      <CommandPalette snapshot={sample()} onSelectSpace={() => {}} onSelectTerminal={() => {}} onRetryHost={() => {}} />,
    );
    await open();
    fireEvent.change(search(), { target: { value: 'settings' } });
    expect(screen.queryByRole('option', { name: /Settings…/ })).toBeNull();
    view.unmount();
    render(
      <CommandPalette
        snapshot={sample()}
        onSelectSpace={() => {}}
        onSelectTerminal={() => {}}
        onRetryHost={() => {}}
        onOpenSettings={onOpenSettings}
      />,
    );
    await open();
    fireEvent.change(search(), { target: { value: 'settings' } });
    expect(options()[0]?.getAttribute('data-palette-entry')).toBe('open-settings');
    fireEvent.keyDown(search(), { key: 'Enter' });
    expect(onOpenSettings).toHaveBeenCalledOnce();
    expect(dialog()).toBeNull();
  });
});
