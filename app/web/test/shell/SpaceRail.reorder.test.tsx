import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { useState } from 'react';
import { describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { HostsSnapshot, SpaceView } from '../../src/model/hosts';
import type { HostId } from '../../src/model/ids';
import type { SpaceKey } from '../../src/model/space';
import { App } from '../../src/shell/App';
import { type HostRail, SpaceRail } from '../../src/shell/SpaceRail';
import { DeferredClientStatePort } from '../support/deferredClientStatePort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space } from '../support/snapshots';

const connected = { kind: 'connected' } as const;

/** Host `a` lists alpha, beta and gamma (by name), and `more`; host `b` lists delta. */
function hosts(more: SpaceView[] = [], revision = '1'): HostsSnapshot {
  return snapshot(
    [
      host('a', HOST_A, connected, [
        space(HOST_A, '/src/gamma'),
        space(HOST_A, '/src/alpha'),
        space(HOST_A, '/src/beta'),
        ...more,
      ]),
      host('b', HOST_B, connected, [space(HOST_B, '/src/delta')]),
    ],
    revision,
  );
}

const ROW_TOP = 100;
const ROW_STEP = 40;
const ROW_HEIGHT = 36;

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) };
}

/** Gives host `a`'s section and rows a geometry: rows 40 px apart from y = 100, the section around them. */
function layOut(): void {
  const section = screen.getByRole('region', { name: 'a' });
  section.getBoundingClientRect = () => rect(0, 60, 280, 200);
  [...section.querySelectorAll('li[data-space-id] > .space-row')].forEach((row, index) => {
    (row as HTMLElement).getBoundingClientRect = () => rect(0, ROW_TOP + index * ROW_STEP, 280, ROW_HEIGHT);
  });
}

const sectionOf = (name: string) => screen.getByRole('region', { name });
const names = (name = 'a') =>
  [...sectionOf(name).querySelectorAll('.space-name')].map((element) => element.textContent);
const button = (name: string) => within(sectionOf('a')).getByRole('button', { name });
const drops = () =>
  [...sectionOf('a').querySelectorAll('li[data-drop]')].map((li) => [
    li.querySelector('.space-name')?.textContent,
    li.getAttribute('data-drop'),
  ]);

/** A rail whose space orders live in its own state, as the app keeps them. */
function Harness({
  initial = new Map<HostId, HostRail>(),
  moves,
  selected,
}: {
  initial?: ReadonlyMap<HostId, HostRail>;
  moves: [HostId, string[]][];
  selected: SpaceKey[];
}) {
  const [rails, setRails] = useState(initial);
  const snap = hosts();
  return (
    <SpaceRail
      snapshot={snap}
      selected={null}
      port={new MemoryHostsPort(snap)}
      onSelect={(key) => selected.push(key)}
      rails={rails}
      onMoveSpaces={(hostId, order) => {
        moves.push([hostId, order]);
        setRails((current) => new Map(current).set(hostId, { collapsed: false, spaceOrder: order }));
      }}
    />
  );
}

function mountHarness(initial?: ReadonlyMap<HostId, HostRail>) {
  const moves: [HostId, string[]][] = [];
  const selected: SpaceKey[] = [];
  render(<Harness moves={moves} selected={selected} {...(initial === undefined ? {} : { initial })} />);
  layOut();
  return { moves, selected };
}

const press = (element: Element, y: number, x = 100) =>
  fireEvent.pointerDown(element, { pointerId: 1, button: 0, buttons: 1, clientX: x, clientY: y });
/** A move with the primary button held. */
const moveTo = (element: Element, y: number, x = 100) =>
  fireEvent.pointerMove(element, { pointerId: 1, buttons: 1, clientX: x, clientY: y });
/** A move with no button held. */
const hover = (element: Element, y: number, x = 100) =>
  fireEvent.pointerMove(element, { pointerId: 1, buttons: 0, clientX: x, clientY: y });
const lift = (element: Element, y: number, x = 100) =>
  fireEvent.pointerUp(element, { pointerId: 1, button: 0, buttons: 0, clientX: x, clientY: y });
/** The click a pointer release makes (`detail` 1), and the one a key on the focused button makes (`detail` 0). */
const pointerClick = (element: Element) => fireEvent.click(element, { detail: 1 });
const keyClick = (element: Element) => fireEvent.click(element, { detail: 0 });
const nextTask = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));

describe('re-ordering spaces by dragging', () => {
  it('lists the user order first, then the rest by name', () => {
    mountHarness(new Map([[HOST_A, { collapsed: false, spaceOrder: ['/src/gamma'] }]]));
    expect(names()).toEqual(['gamma', 'alpha', 'beta']);
  });

  it('a drag moves a row, with a drop line on the way, and the release click doesn’t select', () => {
    const { moves, selected } = mountHarness();
    expect(names()).toEqual(['alpha', 'beta', 'gamma']);
    const gamma = button('gamma');
    press(gamma, 190);
    moveTo(gamma, 150);
    // Over beta's upper half: gamma would land before beta.
    expect(drops()).toEqual([['beta', 'before']]);
    expect(sectionOf('a').getAttribute('data-dragging')).toBe('true');
    expect(gamma.closest('li')?.getAttribute('data-dragging')).toBe('true');
    moveTo(gamma, 105);
    expect(drops()).toEqual([['alpha', 'before']]);
    lift(gamma, 105);
    pointerClick(gamma);
    expect(moves).toEqual([[HOST_A, ['/src/gamma', '/src/alpha', '/src/beta']]]);
    expect(names()).toEqual(['gamma', 'alpha', 'beta']);
    expect(drops()).toEqual([]);
    expect(sectionOf('a').hasAttribute('data-dragging')).toBe(false);
    expect(selected).toEqual([]);
  });

  it('a drop below the last row puts the space last', () => {
    const { moves } = mountHarness();
    const alpha = button('alpha');
    press(alpha, 110);
    moveTo(alpha, 250);
    expect(drops()).toEqual([['gamma', 'after']]);
    lift(alpha, 250);
    expect(moves).toEqual([[HOST_A, ['/src/beta', '/src/gamma', '/src/alpha']]]);
  });

  it('a press that moves less than the threshold is a click that selects', () => {
    const { moves, selected } = mountHarness();
    const beta = button('beta');
    press(beta, 150);
    moveTo(beta, 152, 102);
    expect(drops()).toEqual([]);
    expect(sectionOf('a').hasAttribute('data-dragging')).toBe(false);
    lift(beta, 152, 102);
    pointerClick(beta);
    expect(moves).toEqual([]);
    expect(selected).toEqual([{ hostId: HOST_A, path: '/src/beta' }]);
  });

  it('Escape cancels a drag: nothing moves and the release selects nothing', () => {
    const { moves, selected } = mountHarness();
    const gamma = button('gamma');
    press(gamma, 190);
    moveTo(gamma, 105);
    expect(drops()).toEqual([['alpha', 'before']]);
    const escape = fireEvent.keyDown(document.body, { key: 'Escape' });
    expect(escape).toBe(false);
    expect(drops()).toEqual([]);
    expect(sectionOf('a').hasAttribute('data-dragging')).toBe(false);
    moveTo(gamma, 110);
    expect(drops()).toEqual([]);
    lift(gamma, 110);
    pointerClick(gamma);
    expect(moves).toEqual([]);
    expect(selected).toEqual([]);
    expect(names()).toEqual(['alpha', 'beta', 'gamma']);
    // The next press is a fresh click again.
    press(gamma, 190);
    lift(gamma, 190);
    pointerClick(gamma);
    expect(selected).toEqual([{ hostId: HOST_A, path: '/src/gamma' }]);
  });

  it('a drop outside the host’s section does nothing', () => {
    const { moves } = mountHarness();
    const gamma = button('gamma');
    press(gamma, 190);
    moveTo(gamma, 105, 400);
    expect(drops()).toEqual([]);
    lift(gamma, 105, 400);
    moveTo(gamma, 300);
    expect(moves).toEqual([]);
    press(gamma, 190);
    moveTo(gamma, 400);
    lift(gamma, 400);
    expect(moves).toEqual([]);
    expect(names()).toEqual(['alpha', 'beta', 'gamma']);
  });

  it('a drop where the row already is does nothing', () => {
    const { moves } = mountHarness();
    const beta = button('beta');
    press(beta, 150);
    moveTo(beta, 125);
    expect(drops()).toEqual([]);
    lift(beta, 125);
    moveTo(beta, 175);
    press(beta, 150);
    moveTo(beta, 175);
    expect(drops()).toEqual([]);
    lift(beta, 175);
    expect(moves).toEqual([]);
  });

  it('a pointer cancel drops the drag', () => {
    const { moves } = mountHarness();
    const gamma = button('gamma');
    press(gamma, 190);
    moveTo(gamma, 105);
    fireEvent.pointerCancel(gamma, { pointerId: 1 });
    expect(drops()).toEqual([]);
    lift(gamma, 105);
    expect(moves).toEqual([]);
  });

  it('a press released off its button ends there: a later hover over another row drags nothing', () => {
    const { moves, selected } = mountHarness();
    const alpha = button('alpha');
    // Just inside alpha's top edge, 2 px up and off the button, and released off it.
    press(alpha, 101);
    moveTo(sectionOf('a'), 99);
    lift(document.body, 99);
    hover(button('beta'), 160);
    hover(button('beta'), 170);
    expect(drops()).toEqual([]);
    expect(sectionOf('a').hasAttribute('data-dragging')).toBe(false);
    expect(document.querySelector('li[data-dragging]')).toBeNull();
    expect(moves).toEqual([]);
    pointerClick(button('beta'));
    expect(selected).toEqual([{ hostId: HOST_A, path: '/src/beta' }]);
  });

  it('a move with no button held ends a press whose release was never seen', () => {
    const { moves } = mountHarness();
    const alpha = button('alpha');
    press(alpha, 101);
    moveTo(sectionOf('a'), 99);
    // No pointerup reached the page (released over another window, say).
    hover(button('gamma'), 190);
    expect(drops()).toEqual([]);
    expect(sectionOf('a').hasAttribute('data-dragging')).toBe(false);
    moveTo(button('gamma'), 105);
    lift(button('gamma'), 105);
    expect(moves).toEqual([]);
  });

  it('Escape, then a release outside the rail, leaves no swallowed click: the next Enter selects', async () => {
    const { moves, selected } = mountHarness();
    const gamma = button('gamma');
    press(gamma, 190);
    moveTo(gamma, 105);
    moveTo(document.body, 105, 400);
    expect(drops()).toEqual([]);
    fireEvent.keyDown(document.body, { key: 'Escape' });
    lift(document.body, 105, 400);
    expect(moves).toEqual([]);
    // Enter on a focused row button makes a click with no pointer behind it.
    const beta = button('beta');
    beta.focus();
    keyClick(beta);
    expect(selected).toEqual([{ hostId: HOST_A, path: '/src/beta' }]);
    // A pointer click after the gesture's own task selects too.
    await nextTask();
    pointerClick(button('alpha'));
    expect(selected).toEqual([
      { hostId: HOST_A, path: '/src/beta' },
      { hostId: HOST_A, path: '/src/alpha' },
    ]);
  });

  it('a key on the focused button is never swallowed, even right after a drag', () => {
    const { selected } = mountHarness();
    const gamma = button('gamma');
    press(gamma, 190);
    moveTo(gamma, 105);
    lift(gamma, 105);
    keyClick(button('beta'));
    expect(selected).toEqual([{ hostId: HOST_A, path: '/src/beta' }]);
  });
});

describe('re-ordering spaces from the keyboard', () => {
  it('Alt+Up and Alt+Down move the focused row one place and keep the focus on the same button', () => {
    const { moves } = mountHarness();
    const alpha = button('alpha');
    alpha.focus();
    expect(alpha.getAttribute('aria-keyshortcuts')).toBe('Alt+ArrowUp Alt+ArrowDown');
    expect(fireEvent.keyDown(alpha, { key: 'ArrowDown', altKey: true })).toBe(false);
    expect(names()).toEqual(['beta', 'alpha', 'gamma']);
    expect(document.activeElement).toBe(alpha);
    expect(button('alpha')).toBe(alpha);
    fireEvent.keyDown(alpha, { key: 'ArrowDown', altKey: true });
    expect(names()).toEqual(['beta', 'gamma', 'alpha']);
    expect(document.activeElement).toBe(alpha);
    // Already last: nothing moves.
    fireEvent.keyDown(alpha, { key: 'ArrowDown', altKey: true });
    fireEvent.keyDown(alpha, { key: 'ArrowUp', altKey: true });
    expect(names()).toEqual(['beta', 'alpha', 'gamma']);
    expect(document.activeElement).toBe(alpha);
    expect(moves.map(([, order]) => order)).toEqual([
      ['/src/beta', '/src/alpha', '/src/gamma'],
      ['/src/beta', '/src/gamma', '/src/alpha'],
      ['/src/beta', '/src/alpha', '/src/gamma'],
    ]);
  });

  it('works from the row’s terminals disclosure too, and keeps the focus there', () => {
    const moves: [HostId, string[]][] = [];
    function WithTerminals() {
      const [rails, setRails] = useState<ReadonlyMap<HostId, HostRail>>(new Map());
      const snap = hosts();
      return (
        <SpaceRail
          snapshot={snap}
          selected={null}
          port={new MemoryHostsPort(snap)}
          onSelect={() => undefined}
          onSelectTerminal={() => undefined}
          rails={rails}
          onMoveSpaces={(hostId, order) => {
            moves.push([hostId, order]);
            setRails(new Map([[hostId, { collapsed: false, spaceOrder: order }]]));
          }}
        />
      );
    }
    render(<WithTerminals />);
    const disclosure = within(sectionOf('a')).getByRole('button', { name: 'Terminals in gamma' });
    disclosure.focus();
    fireEvent.keyDown(disclosure, { key: 'ArrowUp', altKey: true });
    expect(names()).toEqual(['alpha', 'gamma', 'beta']);
    expect(document.activeElement).toBe(disclosure);
  });

  it('other modifiers, or plain arrows, move nothing', () => {
    const { moves } = mountHarness();
    const beta = button('beta');
    beta.focus();
    for (const keys of [{}, { shiftKey: true }, { ctrlKey: true }, { metaKey: true }]) {
      fireEvent.keyDown(beta, { key: 'ArrowUp', altKey: Object.keys(keys).length > 0, ...keys });
    }
    expect(moves).toEqual([]);
    expect(names()).toEqual(['alpha', 'beta', 'gamma']);
  });

  it('a row at the top or bottom of its host stays: a space never moves to another host', () => {
    const { moves } = mountHarness();
    const alpha = button('alpha');
    alpha.focus();
    fireEvent.keyDown(alpha, { key: 'ArrowUp', altKey: true });
    const delta = within(sectionOf('b')).getByRole('button', { name: 'delta' });
    fireEvent.keyDown(delta, { key: 'ArrowUp', altKey: true });
    fireEvent.keyDown(delta, { key: 'ArrowDown', altKey: true });
    expect(moves).toEqual([]);
    expect(names('b')).toEqual(['delta']);
  });
});

describe('the space order in the app', () => {
  function saved(over: Partial<ClientState>): ClientState {
    return { ...defaultClientState(), ...over };
  }

  async function mountApp(states: ReadonlyMap<HostId, ClientState>, start: HostsSnapshot = hosts()) {
    const hostsPort = new MemoryHostsPort(start);
    const clientStatePort = new MemoryClientStatePort(states);
    const view = render(
      <App
        terminalPort={new MemoryTerminalPort()}
        layoutPort={new MemoryLayoutPort()}
        port={hostsPort}
        clientStatePort={clientStatePort}
      />,
    );
    await screen.findByRole('navigation', { name: 'Spaces' });
    await act(async () => {});
    return { hostsPort, clientStatePort, view };
  }

  const orderWrites = (port: MemoryClientStatePort) =>
    port.writes.flatMap((write) => (write.kind === 'order' ? [[write.hostId, write.spaceOrder]] : []));

  it('a stored order is restored, and an older file with none lists by name', async () => {
    const first = await mountApp(new Map([[HOST_A, saved({ spaceOrder: ['/src/beta', '/src/gamma'] })]]));
    await waitFor(() => expect(names()).toEqual(['beta', 'gamma', 'alpha']));
    first.view.unmount();
    await mountApp(new Map([[HOST_A, defaultClientState()]]));
    expect(names()).toEqual(['alpha', 'beta', 'gamma']);
  });

  it('a move writes the host’s full order, and a restart restores it', async () => {
    const { clientStatePort, view } = await mountApp(new Map());
    const alpha = button('alpha');
    alpha.focus();
    fireEvent.keyDown(alpha, { key: 'ArrowDown', altKey: true });
    expect(names()).toEqual(['beta', 'alpha', 'gamma']);
    expect(document.activeElement).toBe(alpha);
    expect(orderWrites(clientStatePort)).toEqual([[HOST_A, ['/src/beta', '/src/alpha', '/src/gamma']]]);
    view.unmount();
    await mountApp(new Map([[HOST_A, clientStatePort.stored(HOST_A)]]));
    await waitFor(() => expect(names()).toEqual(['beta', 'alpha', 'gamma']));
  });

  it('a new space shows after the ordered ones, by name, and joins the order at the next move', async () => {
    const { hostsPort, clientStatePort } = await mountApp(
      new Map([[HOST_A, saved({ spaceOrder: ['/src/gamma', '/src/alpha', '/src/beta'] })]]),
    );
    await waitFor(() => expect(names()).toEqual(['gamma', 'alpha', 'beta']));
    act(() => hostsPort.push(hosts([space(HOST_A, '/src/aardvark')], '2')));
    expect(names()).toEqual(['gamma', 'alpha', 'beta', 'aardvark']);
    const beta = button('beta');
    fireEvent.keyDown(beta, { key: 'ArrowUp', altKey: true });
    expect(orderWrites(clientStatePort)).toEqual([
      [HOST_A, ['/src/gamma', '/src/beta', '/src/alpha', '/src/aardvark']],
    ]);
  });

  it('a gone space’s ID is pruned at a move against a live list, and kept against a dropped host’s list', async () => {
    const stored = ['/src/gone', '/src/gamma', '/src/alpha', '/src/beta'];
    const live = await mountApp(new Map([[HOST_A, saved({ spaceOrder: stored })]]));
    await waitFor(() => expect(names()).toEqual(['gamma', 'alpha', 'beta']));
    fireEvent.keyDown(button('beta'), { key: 'ArrowUp', altKey: true });
    expect(orderWrites(live.clientStatePort)).toEqual([[HOST_A, ['/src/gamma', '/src/beta', '/src/alpha']]]);
    live.view.unmount();

    const dropped = await mountApp(new Map([[HOST_A, saved({ spaceOrder: stored })]]));
    await waitFor(() => expect(names()).toEqual(['gamma', 'alpha', 'beta']));
    act(() => dropped.hostsPort.setConnection('a', { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1000 }));
    // The dropped host's last list is still shown, and still re-orders.
    expect(names()).toEqual(['gamma', 'alpha', 'beta']);
    fireEvent.keyDown(button('beta'), { key: 'ArrowUp', altKey: true });
    expect(names()).toEqual(['gamma', 'beta', 'alpha']);
    expect(orderWrites(dropped.clientStatePort)).toEqual([
      [HOST_A, ['/src/gamma', '/src/beta', '/src/alpha', '/src/gone']],
    ]);
  });

  it('the palette lists spaces in the rail’s order', async () => {
    await mountApp(new Map([[HOST_A, saved({ spaceOrder: ['/src/gamma', '/src/beta'] })]]));
    await waitFor(() => expect(names()).toEqual(['gamma', 'beta', 'alpha']));
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    const listbox = await screen.findByRole('listbox');
    const spaces = [...listbox.querySelectorAll('[data-palette-entry="switch-space"] .label')].map(
      (label) => label.textContent,
    );
    expect(spaces).toEqual(['gamma', 'beta', 'alpha', 'delta']);
  });

  it('a move before the host’s client state has loaded is shown and stored once it loads', async () => {
    const clientStatePort = new DeferredClientStatePort();
    render(
      <App
        terminalPort={new MemoryTerminalPort()}
        layoutPort={new MemoryLayoutPort()}
        port={new MemoryHostsPort(hosts())}
        clientStatePort={clientStatePort}
      />,
    );
    await screen.findByRole('navigation', { name: 'Spaces' });
    const alpha = button('alpha');
    alpha.focus();
    fireEvent.keyDown(alpha, { key: 'ArrowDown', altKey: true });
    expect(names()).toEqual(['beta', 'alpha', 'gamma']);
    expect(document.activeElement).toBe(alpha);
    expect(clientStatePort.writes).toEqual([]);
    await act(async () => clientStatePort.resolve(HOST_A, saved({ spaceOrder: ['/src/gamma'] })));
    expect(names()).toEqual(['beta', 'alpha', 'gamma']);
    expect(clientStatePort.writes).toEqual([
      { kind: 'order', hostId: HOST_A, spaceOrder: ['/src/beta', '/src/alpha', '/src/gamma'] },
    ]);
  });

  it('a move on a dropped host before its state loads keeps the loaded IDs its list doesn’t show', async () => {
    const clientStatePort = new DeferredClientStatePort();
    const hostsPort = new MemoryHostsPort(hosts());
    render(
      <App
        terminalPort={new MemoryTerminalPort()}
        layoutPort={new MemoryLayoutPort()}
        port={hostsPort}
        clientStatePort={clientStatePort}
      />,
    );
    await screen.findByRole('navigation', { name: 'Spaces' });
    act(() => hostsPort.setConnection('a', { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1000 }));
    const alpha = button('alpha');
    alpha.focus();
    fireEvent.keyDown(alpha, { key: 'ArrowDown', altKey: true });
    expect(names()).toEqual(['beta', 'alpha', 'gamma']);
    expect(clientStatePort.writes).toEqual([]);
    await act(async () => clientStatePort.resolve(HOST_A, saved({ spaceOrder: ['/src/missing', '/src/gamma'] })));
    expect(names()).toEqual(['beta', 'alpha', 'gamma']);
    expect(clientStatePort.writes).toEqual([
      { kind: 'order', hostId: HOST_A, spaceOrder: ['/src/beta', '/src/alpha', '/src/gamma', '/src/missing'] },
    ]);
  });
});
