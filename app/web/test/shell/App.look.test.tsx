import { act, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { HerdrLookReport } from '../../src/model/herdrLook';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { App } from '../../src/shell/App';
import { createLookController } from '../../src/shell/lookController';
import { fakeXtermFactory } from '../support/fakeXterm';
import { FakeMediaQuery } from '../support/fakeMediaQuery';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot } from '../support/memoryLayoutPort';
import { MemoryLookPort } from '../support/memoryLookPort';
import { MemoryTerminalPort, attachedEvent, cursor, ownershipEvent, startedEvent } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';

const PATH = '/src/alpha';

const report = (revision: number, theme: string): HerdrLookReport => ({
  revision,
  status: 'present',
  home: '~/example-herdr-home',
  detail: null,
  look: {
    layout: 'main',
    theme,
    themes: {},
    colors: {},
    font: null,
    font_size: null,
    font_weight: null,
    font_weight_bold: null,
    ui_font: null,
    terminal_line_height: null,
    terminal_cell_width: null,
    minimum_contrast: null,
    appearance: null,
    zoom: null,
  },
});

beforeEach(() => {
  installTerminalDom();
});

describe('App look', () => {
  it('a herdr look change updates the root variables and the open terminal', async () => {
    const lookPort = new MemoryLookPort({ herdr: report(1, 'graphite') });
    const root = document.createElement('div');
    const controller = createLookController({
      port: lookPort,
      media: new FakeMediaQuery(true),
      root,
      isFontAvailable: () => false,
    });
    await controller.ready;
    const layoutPort = new MemoryLayoutPort();
    const adapters = fakeXtermFactory();
    const terminalPort = new MemoryTerminalPort();
    const hosts = snapshot(
      [host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH, [terminal('term-1', 'build', 'make', 'running')])], { id: 'herdr-core', instance: 'core-a' })],
      '1',
    );
    render(
      <App
        port={new MemoryHostsPort(hosts)}
        clientStatePort={
          new MemoryClientStatePort(
            new Map<HostId, ClientState>([
              [
                HOST_A,
                {
                  ...defaultClientState(),
                  lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
                  spaces: {
                    [PATH]: {
                      spaceId: PATH,
                      focusedTile: null,
                      activeTerminal: 'term-1' as TermId,
                      activeTabs: {},
                      groupState: {},
                    },
                  },
                },
              ],
            ]),
          )
        }
        layoutPort={layoutPort}
        terminalPort={terminalPort}
        createAdapter={adapters.factory}
        lookController={controller}
      />,
    );
    await waitFor(() => expect(layoutPort.listenerCount()).toBe(1));
    await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
    act(() => layoutPort.push(HOST_A, defaultLayoutSnapshot(PATH)));
    await screen.findByTestId('terminal-panel');
    const container = document.querySelector('.terminal-view');
    if (container === null) throw new Error('no terminal view');
    act(() => FakeResizeObserver.resize(container, 800, 340));
    await waitFor(() => expect(terminalPort.streams).toHaveLength(1));
    const stream = terminalPort.streams[0];
    if (stream === undefined) throw new Error('stream not open');
    act(() => {
      stream.emit(attachedEvent(1, 7));
      stream.emit(startedEvent(cursor(7, 1, 0)));
      stream.emit(ownershipEvent(7, 1, 8));
    });
    await waitFor(() => expect(adapters.instances).toHaveLength(1));
    const before = root.style.getPropertyValue('--surface');
    expect(adapters.instances[0]?.look.theme.background).toBe(controller.getLook().terminal.theme.background);

    act(() => lookPort.emitHerdr(report(2, 'paper')));
    await act(async () => {});
    expect(root.style.getPropertyValue('--surface')).not.toBe(before);
    expect(adapters.log).toContain('applyLook 0');
    expect(adapters.instances).toHaveLength(1);
    expect(adapters.instances[0]?.looks.at(-1)?.theme.background).toBe(controller.getLook().terminal.theme.background);
    controller.dispose();
  });
});
