import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { parseTermId } from '../../src/model/ids';
import { GoneTerminal } from '../../src/panels/GoneTerminal';
import { goneMarked, goneText } from '../../src/panels/panelText';
import { TerminalPanel, type TerminalPanelProps } from '../../src/panels/TerminalPanel';
import { fakeXtermFactory } from '../support/fakeXterm';
import {
  HOST_ID,
  MemoryTerminalPort,
  attachedEvent,
  closedEvent,
  cursor,
  dataEvent,
  gapEvent,
  lostEvent,
  ownershipEvent,
  resizedEvent,
  startedEvent,
  type MemoryTerminalStream,
} from '../support/memoryTerminalPort';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';

const TERM = parseTermId('term-1');
const label = { name: 'build', host: 'mini', state: 'running' };

async function flush(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

interface Mounted {
  port: MemoryTerminalPort;
  fake: ReturnType<typeof fakeXtermFactory>;
  rerender(visible: boolean): void;
  stream(): MemoryTerminalStream;
  emit(...events: Parameters<MemoryTerminalStream['emit']>[0][]): Promise<void>;
}

async function mount(
  visible = true,
  extra: Partial<TerminalPanelProps> = {},
  port = new MemoryTerminalPort(),
): Promise<Mounted> {
  const fake = fakeXtermFactory();
  const element = (show: boolean) => (
    <TerminalPanel
      port={port}
      hostId={HOST_ID}
      termId={TERM}
      visible={show}
      label={label}
      createAdapter={fake.factory}
      {...extra}
    />
  );
  const view = render(element(visible));
  await flush();
  const container = document.querySelector('.terminal-view');
  if (container === null) throw new Error('no terminal view');
  act(() => FakeResizeObserver.resize(container, 800, 340));
  const stream = (): MemoryTerminalStream => {
    const first = port.streams[0];
    if (first === undefined) throw new Error('stream not open');
    return first;
  };
  return {
    port,
    fake,
    rerender: (show) => view.rerender(element(show)),
    stream,
    async emit(...events) {
      act(() => {
        for (const event of events) stream().emit(event);
      });
      await flush();
    },
  };
}

async function goLive(t: Mounted, owner: number | null = 8): Promise<void> {
  await t.emit(
    attachedEvent(1, 7),
    startedEvent(cursor(7, 1, 0)),
    ownershipEvent(7, 1, owner),
  );
}

beforeEach(() => {
  installTerminalDom();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('TerminalPanel', () => {
  it('header shows name, state, host and the ownership mark', async () => {
    const t = await mount();
    expect(screen.getByText('build')).toBeTruthy();
    expect(screen.getByText('running')).toBeTruthy();
    expect(screen.getByText('mini')).toBeTruthy();
    expect(screen.getByText('input: unknown')).toBeTruthy();
    await goLive(t, 8);
    expect(screen.getByText('input: another panel')).toBeTruthy();
    await t.emit(ownershipEvent(7, 2, 7));
    expect(screen.getByText('input: this panel')).toBeTruthy();
    await t.emit(ownershipEvent(7, 3, null));
    expect(screen.getByText('input: none')).toBeTruthy();
  });

  it('take input button sends request_ownership', async () => {
    const t = await mount();
    const button = screen.getByRole('button', { name: 'Take input' }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    await goLive(t, 8);
    expect(button.disabled).toBe(false);
    fireEvent.click(button);
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
    await t.emit(ownershipEvent(7, 2, 7));
    expect(button.disabled).toBe(true);
  });

  it('lost status offers reattach', async () => {
    const t = await mount();
    expect(screen.queryByRole('button', { name: 'Reattach' })).toBeNull();
    await goLive(t);
    await t.emit(lostEvent(cursor(7, 1, 1)));
    expect(screen.getByTestId('terminal-status').textContent).toBe('lost');
    fireEvent.click(screen.getByRole('button', { name: 'Reattach' }));
    expect(t.stream().commands('attach')).toHaveLength(2);
  });

  it('draws the state glyph before the state word in the header', async () => {
    await mount();
    const state = document.querySelector('.terminal-panel__state');
    expect(state?.firstElementChild?.getAttribute('data-glyph')).toBe('filled-dot');
    expect(state?.textContent).toBe('running');
  });

  it('marks a lost status with a cross and its status kind', async () => {
    const t = await mount();
    await goLive(t);
    await t.emit(lostEvent(cursor(7, 1, 1)));
    const status = screen.getByTestId('terminal-status');
    expect(status.getAttribute('data-status')).toBe('lost');
    expect(status.querySelector('svg')?.getAttribute('data-glyph')).toBe('cross');
    expect(status.textContent).toBe('lost');
  });

  it('holds the status glyph and one text span in the status element', async () => {
    const t = await mount();
    await goLive(t);
    await t.emit(lostEvent(cursor(7, 1, 1)));
    const status = screen.getByTestId('terminal-status');
    const children = Array.from(status.children);
    expect(children.map((child) => child.tagName.toLowerCase())).toEqual(['svg', 'span']);
    expect(children[0]?.classList.contains('state-glyph')).toBe(true);
    expect(children[1]?.textContent).toBe('lost');
    expect(status.textContent).toBe('lost');
  });

  it('closed status offers no reattach', async () => {
    const t = await mount();
    await goLive(t);
    await t.emit(closedEvent(cursor(7, 1, 1), 'exited'));
    expect(screen.getByTestId('terminal-status').textContent).toBe('exited');
    expect(screen.queryByRole('button', { name: 'Reattach' })).toBeNull();
  });

  it('shows the reconnecting overlay while stale', async () => {
    const t = await mount();
    await goLive(t);
    expect(screen.queryByText('reconnecting')).toBeNull();
    await t.emit(gapEvent(7, null));
    expect(screen.getByText('reconnecting').closest('[role="status"]')).not.toBeNull();
    expect(document.querySelector('[data-dimmed="true"]')).not.toBeNull();
  });

  it('a hidden panel holds no xterm instance', async () => {
    const t = await mount();
    await goLive(t);
    expect(t.fake.instances).toHaveLength(1);
    expect(t.fake.instances[0]?.disposed).toBe(false);
    t.rerender(false);
    await flush();
    expect(t.fake.instances[0]?.disposed).toBe(true);
    const panel = screen.getByTestId('terminal-panel');
    expect(panel.hidden).toBe(true);
    expect(panel.querySelector('.terminal-view')).not.toBeNull();
  });

  it('retry after a refused stream', async () => {
    const port = new MemoryTerminalPort();
    port.failNextOpen('link down');
    const t = await mount(true, {}, port);
    expect(screen.getByTestId('terminal-status').textContent).toBe(
      "Couldn't open the terminal stream: link down",
    );
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await flush();
    expect(port.streams).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
    expect(screen.queryByTestId('terminal-status')).toBeNull();
    await goLive(t, 8);
    expect(screen.getByText('input: another panel')).toBeTruthy();
  });

  it('no Retry button without a refused stream', async () => {
    await mount();
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  });

  it('header shows the backend label', async () => {
    await mount(true, { label: { ...label, backend: 'core-a' } });
    expect(screen.getByTestId('terminal-backend').textContent).toBe('core-a');
  });

  it('dropdown switches terminals', async () => {
    const onSwitch = vi.fn();
    await mount(true, {
      switcher: {
        options: [
          { id: 'term-1', label: 'build', disabled: false },
          { id: 'term-2', label: 'logs', disabled: false },
          { id: 'term-3', label: 'taken', disabled: true, title: 'Already open' },
        ],
        onSwitch,
      },
    });
    const select = screen.getByRole('combobox', { name: 'Terminal' }) as HTMLSelectElement;
    expect(select.value).toBe('term-1');
    const taken = screen.getByRole('option', { name: 'taken' }) as HTMLOptionElement;
    expect(taken.disabled).toBe(true);
    expect(taken.title).toBe('Already open');
    expect((screen.getByRole('option', { name: 'logs' }) as HTMLOptionElement).title).toBe('');
    fireEvent.change(select, { target: { value: 'term-2' } });
    expect(onSwitch).toHaveBeenCalledWith('term-2');
  });

  it('without the new props the panel renders as before', async () => {
    const t = await mount();
    await goLive(t, null);
    await t.emit(closedEvent(cursor(7, 1, 1), 'exited'));
    const panel = screen.getByTestId('terminal-panel');
    expect(panel.querySelector('.terminal-panel__backend')).toBeNull();
    expect(panel.querySelector('select')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
    expect(
      Array.from(panel.querySelectorAll('button')).map((button) => button.textContent),
    ).toEqual(['Take input']);
    expect(t.stream().commands('requestOwnership')).toEqual([]);
    expect(t.stream().commands('resize')).toEqual([]);
  });

  it('an unfocused panel never claims a terminal with no owner', async () => {
    const t = await mount();
    await goLive(t, null);
    expect(t.stream().commands('requestOwnership')).toEqual([]);
  });

  it('a focused panel claims a terminal with no owner', async () => {
    const t = await mount(true, { focused: true });
    await goLive(t, null);
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: '1' },
    ]);
  });

  it('holds a shown instance it will own until the resized to its fit size and the redraw are written (#311)', async () => {
    const t = await mount(true, { focused: true });
    await goLive(t, null);
    const view = document.querySelector('.terminal-view');
    // Shown at 80x24 while the tile fits 100x20: held, over the plain background, not letterboxed.
    expect(view?.getAttribute('data-held')).toBe('true');
    expect(view?.getAttribute('data-letterboxed')).toBe('false');
    await t.emit(ownershipEvent(7, 2, 7), resizedEvent(cursor(7, 1, 1), 100, 20), dataEvent(cursor(7, 1, 2), 'redraw'));
    expect(view?.getAttribute('data-held')).toBe('true');
    act(() => {
      t.fake.instances[0]?.completeAll();
    });
    expect(view?.getAttribute('data-held')).toBe('false');
    expect(view?.querySelector('.terminal-view__viewport')?.getAttribute('data-cols')).toBe('100');
  });

  it('shows a letterboxed non-owner at once (#311)', async () => {
    const t = await mount(true, { focused: true });
    await goLive(t, 8);
    const view = document.querySelector('.terminal-view');
    expect(view?.getAttribute('data-held')).toBe('false');
    expect(view?.getAttribute('data-letterboxed')).toBe('true');
  });

  it('close shows only when exited', async () => {
    const onClose = vi.fn();
    const t = await mount(true, { onClose });
    await goLive(t);
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull();
    await t.emit(closedEvent(cursor(7, 1, 1), 'exited'));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('close shows for an exited label and disables with its title', async () => {
    await mount(true, {
      onClose: vi.fn(),
      label: { ...label, state: 'exited' },
      closeDisabledTitle: 'Layout is offline',
    });
    const button = screen.getByRole('button', { name: 'Close' }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(button.title).toBe('Layout is offline');
  });

  it('a lost terminal shows no Close', async () => {
    const t = await mount(true, { onClose: vi.fn() });
    await goLive(t);
    await t.emit(lostEvent(cursor(7, 1, 1)));
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull();
  });
});

describe('GoneTerminal', () => {
  it('marks the terminal ID in a marked message', () => {
    render(<GoneTerminal message={goneMarked('unlisted', 'term-9')} onClose={vi.fn()} />);
    const message = screen.getByTestId('gone-terminal-message');
    expect(message.textContent).toBe(goneText('unlisted', 'term-9'));
    expect(message.querySelector('code')?.textContent).toBe('term-9');
    expect(message.getAttribute('data-status')).toBe('gone');
    expect(message.querySelector('svg')?.getAttribute('data-glyph')).toBe('cross');
  });

  it('holds the glyph and one text span, with the ID inside the span', () => {
    render(<GoneTerminal message={goneMarked('unlisted', 'term-9')} onClose={vi.fn()} />);
    const message = screen.getByTestId('gone-terminal-message');
    const children = Array.from(message.children);
    expect(children.map((child) => child.tagName.toLowerCase())).toEqual(['svg', 'span']);
    expect(children[0]?.classList.contains('state-glyph')).toBe(true);
    expect(children[1]?.querySelector('code')?.textContent).toBe('term-9');
    expect(message.textContent).toBe(goneText('unlisted', 'term-9'));
  });

  it('shows its message and a Close button, and attaches nothing', () => {
    const onClose = vi.fn();
    const port = new MemoryTerminalPort();
    render(<GoneTerminal message={goneText('unlisted', 'term-9')} onClose={onClose} />);
    expect(screen.getByTestId('gone-terminal-message').textContent).toBe(
      'Terminal term-9 is gone. The host no longer lists it.',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(port.streams).toEqual([]);
  });

  it('disables Close with its title', () => {
    render(<GoneTerminal message="x" onClose={vi.fn()} disabledTitle="Layout is offline" />);
    const button = screen.getByRole('button', { name: 'Close' }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(button.title).toBe('Layout is offline');
  });

  it('has the three exact texts', () => {
    expect(goneText('unlisted', 't')).toBe('Terminal t is gone. The host no longer lists it.');
    expect(goneText('other-instance', 't')).toBe(
      'Terminal t is gone. It belonged to a terminal backend this host no longer runs.',
    );
    expect(goneText('no-instance', 't')).toBe(
      "Terminal t can't be shown: the host doesn't say which terminal backend instance it runs.",
    );
  });

  it('shows a paste refusal in the status notice without moving focus or alerting', async () => {
    const t = await mount();
    await goLive(t, 8);
    const before = document.activeElement;
    const focus = vi.spyOn(HTMLElement.prototype, 'focus');
    const notice = screen.getByTestId('terminal-paste-status');
    expect(notice.getAttribute('role')).toBe('status');
    expect(notice.textContent).toBe('');
    act(() => t.fake.instances[0]!.emitImagePaste(new Blob([new Uint8Array(4)], { type: 'image/png' })));
    await flush();
    expect(notice.textContent).toBe(
      "Can't paste an image: this panel doesn't have input. Take input first.",
    );
    expect(document.activeElement).toBe(before);
    expect(screen.queryByRole('alert')).toBeNull();
    expect(focus).not.toHaveBeenCalled();
    focus.mockRestore();
  });
});
