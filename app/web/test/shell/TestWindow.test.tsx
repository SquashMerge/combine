/** The window over the app that shows what an agent does in its test copy (#563), from the mark that opens it. */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { App } from '../../src/shell/App';
import { canvasClip, cutHoles } from '../../src/panels/webCover';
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
/** Without the marks around a page's own words. */
const plain = (text: string | null) => text?.replace(/[\u2068\u2069]/g, '');
const says = () => plain(shown()!.querySelector('.test-says')!.textContent);
const title = () => shown()!.querySelector('h2')!.textContent;
const isGrey = () => shown()!.querySelector('.test-body')!.hasAttribute('data-dimmed');
const change = () => screen.queryByRole('button', { name: /^Test \d of \d/ });
/** Opens the palette's entry with this name. */
async function choose(name: string) {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const search = within(screen.getByRole('dialog')).getByRole('combobox');
  fireEvent.change(search, { target: { value: name } });
  fireEvent.keyDown(search, { key: 'Enter' });
  await settle();
}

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
  await gives(1, 9);
  await passes(5_000);
  expect(port.asked).toHaveLength(2);
  expect(drawImage).toHaveBeenCalledOnce();
  hidden = false;
  fireEvent(document, new Event('visibilitychange'));
  await settle();
  expect(port.asked.map(({ seen }) => seen)).toEqual([0, 6, 6]);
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
  port.asked.at(-1)!.answer({ kind: 'over', again: 0, picture: null });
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
  await choose('Watch the test');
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

it.each([
  ['closing it', () => press(mark())],
  ['hiding the app', () => { hidden = true; fireEvent(document, new Event('visibilitychange')); }],
  ['another test', () => act(() => port.push(agentTest({ ...there, id: 2 })))],
])('asks for nothing more of a test after %s, while it waits for the next picture to be due', async (_, stops) => {
  await mount({});
  press(mark());
  await settle();
  port.asked[0]!.answer({ kind: 'picture', again: 4_000, picture: { number: 1, jpeg: new Uint8Array([1]) } });
  await passes(3_000);
  stops();
  await passes(20_000);
  expect(port.asked).toHaveLength(1);
});

it('draws no picture from before the app was hidden, and asks anew once it is shown again', async () => {
  await mount({});
  press(mark());
  await settle();
  for (const now of [true, false]) {
    hidden = now;
    fireEvent(document, new Event('visibilitychange'));
  }
  await gives(0, 1);
  expect(drawImage).not.toHaveBeenCalled();
  expect(port.asked.map(({ seen }) => seen)).toEqual([0, 0]);
  await gives(1, 2);
  expect(drawImage).toHaveBeenCalledOnce();
});

it('draws no picture that is ready only once the app is hidden', async () => {
  let ready = (_: unknown) => {};
  vi.stubGlobal('createImageBitmap', () => new Promise((done) => { ready = done; }));
  await mount({});
  press(mark());
  await settle();
  await gives(0, 1);
  hidden = true;
  ready({ width: 4, height: 3, close: () => undefined });
  await settle();
  expect(drawImage).not.toHaveBeenCalled();
});

it.each([
  ['a folded space', { ...there, id: 2, terminal: null, title: 'Old' }, { ...there, id: 3, terminal: null, agent: '5', title: 'New' }, /watch helper in other/],
  ['one terminal', { id: 2, title: 'Old' }, { id: 3, agent: '5', title: 'New' }, /watch build/],
])('reaches both tests of %s: the newest from the eye, and the other by the switch', async (_, old, young, name) => {
  await mount(old, young);
  press(mark(name));
  await settle();
  expect(title()).toContain('tests New');
  expect(change()?.textContent).toBe('2 of 2');
  press(change()!);
  await settle();
  expect(title()).toContain('tests Old');
  expect(change()?.textContent).toBe('1 of 2');
  expect(port.asked.map(({ test }) => test)).toEqual([3, 2]);
  // It stays while it lives, whatever comes, and the eye closes it.
  act(() => port.push(agentTest(old), agentTest(young), agentTest({ ...young, id: 4, title: 'Newer' })));
  expect(title()).toContain('tests Old');
  act(() => port.push(agentTest(old)));
  expect(change()).toBeNull();
  expect(title()).toContain('tests Old');
  press(mark(name));
  expect(shown()).toBeNull();
});

it('opens the very test that was chosen in the palette', async () => {
  await mount({ id: 2, title: 'Old' }, { id: 3, title: 'New' });
  await choose('Watch the test Old');
  expect(title()).toBe('builder tests Old');
  expect(mark(/watch build/).getAttribute('aria-pressed')).toBe('true');
});

it('doesn’t go on with another agent that has the number of the last one', async () => {
  await mount({ terminal: null });
  press(mark());
  await settle();
  act(() => port.push(agentTest({ id: 2, terminal: null, connection: '4' })));
  expect(says()).toBe('The test ended');
  act(() => port.push(agentTest({ id: 3, terminal: null })));
  expect(says()).toBe('Works in the page');
});

it('greys the picture of the last test until the next one has its own', async () => {
  await mount({ clicked: { x: 1, y: 1 } });
  press(mark());
  await settle();
  await gives(0, 1);
  expect(isGrey()).toBe(false);
  act(() => port.push(agentTest({ id: 2, title: 'Cart', width: 90, height: 60, clicked: { x: 1, y: 1 } })));
  await settle();
  const picture = shown()!.querySelector<HTMLElement>('.test-picture')!;
  expect(title()).toBe('builder tests Cart');
  expect([isGrey(), picture.style.getPropertyValue('--test-width'), within(picture).getByRole('img').getAttribute('aria-label')]).toEqual([true, '400', 'Picture of Board']);
  expect(shown()!.querySelector('.test-ring')).toBeNull();
  await gives(port.asked.length - 1, 2);
  expect([isGrey(), picture.style.getPropertyValue('--test-width'), within(picture).getByRole('img').getAttribute('aria-label')]).toEqual([false, '90', 'Picture of Cart']);
  expect(shown()!.querySelector('.test-ring')).not.toBeNull();
});

/** Gives the body of the window a place, which there is none of here. */
function laid() {
  const at = { box: new DOMRect(100, 50, 400, 600) };
  const was = Element.prototype.getBoundingClientRect;
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    return this.matches('.test-body') ? at.box : this.matches('.test-window') ? new DOMRect(90, 20, 420, 640) : this.matches('.test-ground, .layout') ? new DOMRect(0, 0, 1000, 800) : was.call(this);
  });
  return at;
}
const holed = () => ['.test-ground', '.layout'].map((of) => document.querySelector<HTMLElement>(of)!.style.clipPath !== '');
const kind = () => shown()!.querySelector('.test-kind')?.textContent;

it('shows the page itself through a hole where the app can, and pictures until then', async () => {
  const at = laid();
  await mount({ clicked: { x: 100, y: 150 } });
  expect(port.watched).toEqual([{ test: null, place: null }]); // what an earlier document left
  press(mark());
  await settle();
  // As large as the page is, in the middle.
  expect(port.watched.at(-1)).toEqual({ test: 1, place: { x: 100, y: 200, width: 400, height: 300 } });
  await gives(0, 1);
  expect([kind(), holed()]).toEqual(['Pictures', [false, false]]);
  const before = port.asked.length;
  act(() => port.push(agentTest({ live: true, clicked: { x: 100, y: 150 } })));
  await settle();
  expect([kind(), holed()]).toEqual(['Live', [true, true]]);
  expect(shown()!.querySelector('canvas')!.hidden).toBe(true);
  expect(within(shown()!).getByRole('img', { name: 'Live view of Board' })).not.toBeNull();
  expect(shown()!.querySelector<HTMLElement>('.test-ring')!.style.left).toBe('25%');
  // Only the last picture counts, so there are few of them: one a while after the last, and one at once when
  // the agent is done, which can be too early the first time.
  expect(port.asked).toHaveLength(before + 1);
  await gives(port.asked.length - 1, 2);
  await passes(200);
  await gives(port.asked.length - 1, 3);
  const live = port.asked.length;
  await passes(4_000);
  expect(port.asked).toHaveLength(live);
  await passes(2_000);
  expect(port.asked).toHaveLength(live + 1);
  await gives(live, 4);
  act(() => port.push(agentTest({ live: true, state: 'waiting' })));
  await settle();
  expect(port.asked).toHaveLength(live + 2);
  await gives(live + 1, 5);
  expect(kind()).toBe('Live');

  // It goes with the window, and is told of once.
  const told = port.watched.length;
  at.box = new DOMRect(0, 0, 200, 600);
  shown()!.style.left = '5px';
  await settle();
  expect(port.watched.slice(told)).toEqual([{ test: 1, place: { x: 0, y: 225, width: 200, height: 150 } }]);
  act(() => port.push());
  await settle();
  expect([says(), kind(), holed()]).toEqual(['The test ended', undefined, [false, false]]);
  expect(port.watched.at(-1)).toEqual({ test: null, place: null });
  // The last picture stays, greyed.
  expect(shown()!.querySelector<HTMLElement>('.test-picture')!.hidden).toBe(false);
  expect(shown()!.querySelector('canvas')!.hidden).toBe(false);
  expect(isGrey()).toBe(true);
});

it('hides the page when the window closes, and when another test is shown', async () => {
  laid();
  await mount({ id: 2, live: true }, { id: 3, live: false });
  press(mark());
  await settle();
  expect([port.watched.at(-1)!.test, kind()]).toEqual([3, undefined]);
  press(change()!);
  await settle();
  expect([port.watched.at(-1)!.test, kind(), holed()]).toEqual([2, 'Live', [true, true]]);
  press(within(shown()!).getByRole('button', { name: 'Close' }));
  expect(port.watched.at(-1)).toEqual({ test: null, place: null });
  expect(document.querySelector<HTMLElement>('.layout')!.style.clipPath).toBe('');
});

it('goes back to pictures while a tile asks something, whose dialog it would lie over', async () => {
  laid();
  await mount({ live: true });
  press(mark());
  await settle();
  expect(holed()).toEqual([true, true]);
  await gives(0, 1);
  const dialog = document.createElement('div');
  dialog.setAttribute('role', 'dialog');
  dialog.getBoundingClientRect = () => new DOMRect(150, 100, 50, 50);
  document.querySelector('.layout')!.append(dialog);
  await settle();
  expect([port.watched.at(-1)!.test, holed()]).toEqual([null, [false, false]]);
  // The app says that it's hidden: the window has the last picture at once, says so, and asks for the next.
  const before = port.asked.length;
  act(() => port.push(agentTest({ live: false })));
  await settle();
  expect([kind(), shown()!.querySelector('canvas')!.hidden, isGrey()]).toEqual(['Pictures', false, false]);
  await passes(100);
  expect(port.asked.length).toBe(Math.max(before, 2));
  act(() => port.push(agentTest({ live: true })));
  dialog.remove();
  await settle();
  expect([port.watched.at(-1)!.test, holed()]).toEqual([1, [true, true]]);
});

it('says when there is no picture, and tries again when the next one is due', async () => {
  vi.spyOn(console, 'debug').mockImplementation(() => undefined);
  await mount({});
  press(mark());
  await settle();
  const body = () => shown()!.querySelector('.test-body > p')?.textContent;
  expect(body()).toBe('Waiting for the first picture…');
  port.asked[0]!.answer({ kind: 'nothing', again: 1_500, picture: null });
  await settle();
  expect(body()).toBe('No picture right now');
  await passes(1_400);
  expect(port.asked).toHaveLength(1);
  await passes(200);
  expect(port.asked).toHaveLength(2);
  // No answer at all, and a picture that can't be read.
  port.asked[1]!.fail();
  await passes(2_000);
  expect([body(), port.asked.length]).toEqual(['No picture right now', 3]);
  vi.mocked(createImageBitmap).mockRejectedValueOnce(new Error('no JPEG'));
  await gives(2, 1);
  expect(body()).toBe('No picture right now');
  await passes(100);
  expect(port.asked[3]).toMatchObject({ test: 1, seen: 0 });
  await gives(3, 1);
  expect([body(), says()]).toEqual([undefined, 'Works in the page']);
  await passes(100);
  port.asked[4]!.answer({ kind: 'nothing', again: 50, picture: null });
  await settle();
  expect(says()).toBe('Works in the pageNo picture right now');
});

it('tells a screen reader of each state and step that stays, and not of the seconds', async () => {
  await mount({});
  press(mark());
  const spoken = () => plain(within(shown()!).getByRole('status').textContent);
  const step = (number: number) => ({ number, of: 3, kind: 'click' as const, on: 'Save', text: null, characters: null });
  await passes(1_000);
  expect(spoken()).toBe('Works in the page');
  act(() => port.push(agentTest({ step: step(1) })));
  await passes(200);
  act(() => port.push(agentTest({ step: step(2) })));
  await passes(900);
  expect(spoken()).toBe('Works in the page');
  await passes(100);
  expect(spoken()).toBe('Works in the page. Step 2 of 3: clicks “Save”');
  act(() => port.push(agentTest({ state: 'waiting', since: 2_000 })));
  await passes(1_000);
  expect(says()).toMatch(/^Waits for the agent, \d+ s$/);
  expect(spoken()).toBe('Waits for the agent');
});

it('leaves the keyboard at the row when a mark goes that had it, and in the window when its switch does', async () => {
  await mount({}, { ...there, id: 2 }, { ...there, id: 3 });
  const row = mark(/watch build/).closest('li')!.querySelector('.terminal-entry');
  act(() => mark(/watch build/).focus());
  act(() => port.push(agentTest({ ...there, id: 2 }), agentTest({ ...there, id: 3 })));
  expect(document.activeElement).toBe(row);
  const other = mark(/watch helper/).closest('li')!.querySelector('.space-button');
  press(mark(/watch helper/));
  act(() => change()!.focus());
  act(() => port.push(agentTest({ ...there, id: 3 })));
  expect(document.activeElement).toBe(within(shown()!).getByRole('button', { name: 'Close' }));
  act(() => mark(/watch helper/).focus());
  act(() => port.push());
  expect(document.activeElement).toBe(other);
});

it.each([['a menu', { class: 'record-menu', role: 'menu' }], ['the preview of a dragged tile', { class: 'tile-drop-shield' }]])(
  'isn’t live while %s of a tile lies over the window, and is beside it',
  async (_, attributes) => {
    laid();
    await mount({ live: true });
    press(mark());
    await settle();
    const over = document.createElement('div');
    for (const [name, value] of Object.entries(attributes)) over.setAttribute(name, value);
    let box = new DOMRect(600, 100, 50, 50);
    over.getBoundingClientRect = () => box;
    document.querySelector('.layout')!.append(over);
    await settle();
    expect([kind(), holed()]).toEqual(['Live', [true, true]]);
    // Also where the page isn't, since a hole puts all of the tiles under the window.
    box = new DOMRect(480, 30, 50, 10);
    over.style.left = '480px';
    await settle();
    expect([kind(), holed(), port.watched.at(-1)!.test]).toEqual([undefined, [false, false], null]);
    over.remove();
    await settle();
    expect([kind(), holed()]).toEqual(['Live', [true, true]]);
  },
);

it('keeps the ring to the size of the live page, and not of the last picture', async () => {
  laid();
  await mount({ id: 2, live: true, width: 90, clicked: { x: 45, y: 150 } }, { id: 3 });
  press(mark());
  await settle();
  await gives(0, 1);
  const width = () => shown()!.querySelector<HTMLElement>('.test-picture')!.style.getPropertyValue('--test-width');
  expect(width()).toBe('400');
  press(change()!);
  await settle();
  expect([kind(), width()]).toEqual(['Live', '90']);
  expect(shown()!.querySelector<HTMLElement>('.test-ring')!.style.left).toBe('50%');
});

it('stays shut for the user’s page after the window closed, until the app has hidden the test', async () => {
  laid();
  await mount({ live: true });
  press(mark());
  await settle();
  const page = { left: 0, top: 0, right: 1000, bottom: 800 };
  cutHoles([page]);
  const canvas = () => document.querySelector<HTMLElement>('.web-canvas')!.style.clipPath;
  /** As the style gives it back. */
  const open = Object.assign(document.createElement('div').style, { clipPath: canvasClip([page]) }).clipPath;
  port.held = [];
  press(within(shown()!).getByRole('button', { name: 'Close' }));
  await settle();
  expect(shown()).toBeNull();
  expect(canvas()).not.toBe(open);
  await act(async () => port.held![0]!(false));
  expect(canvas()).toBe(open);
  cutHoles([]);
});
