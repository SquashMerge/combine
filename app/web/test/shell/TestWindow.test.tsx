/** The window over the app that shows what an agent does in its test copy (#563), from the mark that opens it. */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryAgentTestPort, agentTest } from '../support/memoryAgentTestPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const HERE = '/src/widgets';
const there = { space: '/src/other', agent: '4', terminal: 'term-2' as TermId, agentName: 'helper' };
let port: MemoryAgentTestPort;
let drawImage: ReturnType<typeof vi.fn>;
let hidden = false;

const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(0); });
const passes = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const shown = () => screen.queryByRole('region', { name: /^\w+ tests / });
const mark = (name = /watch/) => screen.getByRole('button', { name });
const says = () => shown()!.querySelector('.test-says')!.textContent;

/** A press as the mouse makes it: the focus moves unless the mousedown was refused. */
function press(element: HTMLElement): void {
  if (fireEvent.mouseDown(element)) act(() => (element.closest<HTMLElement>('button, [tabindex]') ?? document.body).focus());
  fireEvent.mouseUp(element);
  fireEvent.click(element, { detail: 1 });
}

async function mount(...tests: Parameters<typeof agentTest>[0][]) {
  port = new MemoryAgentTestPort(tests.map((test) => agentTest(test)));
  const hosts = snapshot([host('mac', HOST_A, { kind: 'connected' }, [
    space(HOST_A, HERE, [terminal('term-1', 'build', 'claude', 'running')]),
    space(HOST_A, '/src/other', [terminal('term-2', 'help', 'claude', 'running')]),
  ])]);
  const state: ClientState = {
    ...defaultClientState(), lastSpace: { spaceId: HERE, selectedAtMs: '5' as DecimalU64 }, spaces: { [HERE]: emptySpaceState(HERE) },
  };
  const layoutPort = new MemoryLayoutPort();
  const view = render(
    <App
      port={new MemoryHostsPort(hosts)}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      agentTestPort={port}
      now={() => 10_000}
    />,
  );
  await settle();
  act(() => layoutPort.push(HOST_A, defaultLayoutSnapshot(HERE)));
  await settle();
  // Stands in for xterm's own text area, which the fake terminal doesn't have.
  const typed = document.createElement('textarea');
  document.querySelector('.terminal-view')!.append(typed);
  act(() => typed.focus());
  return { typed, unmount: view.unmount };
}

const gives = async (at: number, number: number) => {
  port.asked[at]!.give({ number, jpeg: new Uint8Array([number]) });
  await settle();
};

beforeEach(() => {
  vi.useFakeTimers();
  installTerminalDom();
  hidden = false;
  drawImage = vi.fn();
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({ drawImage } as unknown as null);
  vi.stubGlobal('createImageBitmap', vi.fn(async () => ({ width: 4, height: 3, close: () => undefined })));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it('opens from the mark at the agent’s terminal, and leaves the keyboard in the terminal the user types in', async () => {
  const { typed } = await mount({ step: { number: 1, of: 2, kind: 'click', on: 'Save', text: null, characters: null }, clicked: { x: 100, y: 150 } });
  expect(mark().closest('[data-term-id]')?.getAttribute('data-term-id')).toBe('term-1');
  expect(shown()).toBeNull();
  press(mark());
  await settle();
  expect(shown()).not.toBeNull();
  expect(document.activeElement).toBe(typed);
  await gives(0, 1);
  expect(drawImage).toHaveBeenCalledOnce();
  expect(says()).toBe('Works in the pageStep 1 of 2: clicks “Save”');
  expect(shown()!.querySelector<HTMLElement>('.test-ring')!.style).toMatchObject({ left: '25%', top: '50%' });
  // Nor does a press on what it shows, a change of it, or closing it.
  press(shown()!.querySelector<HTMLElement>('canvas')!);
  press(shown()!.querySelector<HTMLElement>('h2')!);
  act(() => port.push(agentTest({ state: 'waiting', since: 2_000 })));
  expect(says()).toBe('Waits for the agent, 8 s');
  expect(document.activeElement).toBe(typed);
  press(within(shown()!).getByRole('button', { name: 'Close' }));
  expect(shown()).toBeNull();
  expect(document.activeElement).toBe(typed);
});

it('asks for a picture only while it is open and the app can be seen', async () => {
  await mount({});
  await passes(5_000);
  expect(port.asked).toEqual([]);
  press(mark());
  await settle();
  expect(port.asked.map(({ test, seen }) => [test, seen])).toEqual([[1, 0]]);
  // One at a time.
  await passes(5_000);
  expect(port.asked).toHaveLength(1);
  await gives(0, 6);
  await passes(100);
  expect(port.asked.map(({ seen }) => seen)).toEqual([0, 6]);
  // While the app is hidden there is no other.
  hidden = true;
  port.asked[1]!.give(null);
  await passes(5_000);
  expect(port.asked).toHaveLength(2);
  hidden = false;
  fireEvent(document, new Event('visibilitychange'));
  await settle();
  expect(port.asked).toHaveLength(3);
  press(mark());
  await gives(2, 7);
  await passes(5_000);
  expect(shown()).toBeNull();
  expect(port.asked).toHaveLength(3);
  expect(drawImage).toHaveBeenCalledOnce();
});

it('keeps the last picture when the test is over, and goes on with that agent’s next one', async () => {
  await mount({}, { ...there, id: 2 });
  press(mark(/watch build/));
  await settle();
  await gives(0, 1);
  act(() => port.push(agentTest({ ...there, id: 2 })));
  port.asked.at(-1)!.fail();
  await passes(5_000);
  expect(says()).toBe('The test ended');
  expect(shown()!.querySelector('canvas')!.closest('[hidden]')).toBeNull();
  const before = port.asked.length;
  expect(screen.queryByRole('button', { name: /watch build/ })).toBeNull();
  act(() => port.push(agentTest({ ...there, id: 2 }), agentTest({ id: 3, agent: '12', state: 'loading' })));
  await settle();
  expect(says()).toBe('Opens the page');
  expect(port.asked.slice(before).map(({ test, seen }) => [test, seen])).toEqual([[3, 0]]);
});

it('stands at the space while its terminals are folded, and opens from the palette too', async () => {
  const { typed } = await mount({ ...there, id: 2 });
  expect(mark(/watch helper in other/).closest('[data-term-id]')).toBeNull();
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const search = within(screen.getByRole('dialog')).getByRole('combobox');
  fireEvent.change(search, { target: { value: 'Watch the test' } });
  fireEvent.keyDown(search, { key: 'Enter' });
  await settle();
  expect(shown()?.textContent).toContain('helper tests Board');
  expect(document.activeElement).toBe(typed);
});

it('closes on Escape from within, and gives the keyboard back', async () => {
  const { typed } = await mount({});
  press(mark());
  await settle();
  fireEvent.keyDown(typed, { key: 'Escape' });
  expect(shown()).not.toBeNull();
  const close = within(shown()!).getByRole('button', { name: 'Close' });
  act(() => close.focus());
  fireEvent.keyDown(close, { key: 'Escape' });
  expect(shown()).toBeNull();
  expect(document.activeElement).toBe(typed);
});
