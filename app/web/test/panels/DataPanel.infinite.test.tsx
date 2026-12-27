import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { parseDecimalU64, type HostId } from '../../src/model/ids';
import type { JsonObject } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { createPageAttempts } from '../../src/panels/laterPages';
import { issue, pageContent, pagedEntry, PAGED_LIST_KIND, PANEL, SPACE } from '../fixtures/paging';
import { installIntersectionObserver } from '../support/fakeIntersectionObserver';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const infiniteList = { node: 'list', paging: 'infinite', item: { node: 'text', value: '/title' } };
const marker = () => screen.getByTestId('view-page-sentinel');
const button = (name = 'Load more') => screen.getByRole('button', { name });

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

async function mount(mode: 'append' | 'snapshot' = 'append', records: JsonObject[] = [issue(1)], view = infiniteList) {
  const io = installIntersectionObserver();
  const port = new MemoryPanelPort();
  const pageAttempts = createPageAttempts(() => true, () => true);
  const panel = (later: string[], base: string, connected = true) => (
    <DataPanel hostId={HOST} space={SPACE} panelId={PANEL} focused={false} session={1}
      nativeSession={port.nativeSession} connected={connected} port={port}
      entry={pagedEntry(base, later)} pageAttempts={pageAttempts} />
  );
  const { rerender } = render(panel([], '10'));
  const announce = (later: string[], base = '10') => act(async () => rerender(panel(later, base)));
  const pull = async (id: string, rows: JsonObject[], cursor: string | null) => {
    const send = port.resultSends.at(-1)!;
    expect(send.resultId).toBe(id);
    await act(async () => send.resolve(pageContent(id, rows, cursor)));
  };
  const ack = (id: string) => act(async () => port.pageRequests.at(-1)!.resolve({
    outcome: 'published', resultId: parseDecimalU64(id),
  }));
  await pull('10', records, 'A');
  await act(async () => port.kindSends[0]!.resolve({ ...PAGED_LIST_KIND(mode), view }));
  const frame = () => act(async () => io.frame());
  const appear = async () => {
    io.sample(marker(), 1);
    await frame();
  };
  const showEnd = async () => {
    for (const target of screen.queryAllByTestId('view-page-sentinel')) io.sample(target, 1);
    await frame();
  };
  return { io, port, frame, appear, showEnd, announce, pull, ack, rerender, panel, pageAttempts };
}

it('does not retry a refused offer on reappearance, but keeps the focused button usable', async () => {
  const { port, appear, showEnd } = await mount();
  const load = button();
  load.focus();
  await appear();
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A']);
  expect(button('Loading…')).toBe(load);
  expect(load.getAttribute('aria-busy')).toBe('true');
  expect(load.getAttribute('aria-disabled')).toBe('true');
  expect(document.activeElement).toBe(load);
  await act(async () => port.pageRequests[0]!.resolve({ outcome: 'refused', code: 'busy', message: 'try again' }));
  expect(button()).toBe(load);
  expect(load.hasAttribute('aria-busy')).toBe(false);
  expect(document.activeElement).toBe(load);

  await showEnd();
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A']);
  fireEvent.click(load);
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A', 'A']);
});

it('records the infinite fallback button even when the authored empty replaces its list', async () => {
  const view = { ...infiniteList, empty: { node: 'empty', text: 'Nothing yet' } };
  const { port, pageAttempts } = await mount('append', [], view);
  expect(screen.getByText('Nothing yet')).toBeTruthy();
  expect(screen.queryByTestId('view-list')).toBeNull();
  expect(screen.queryByTestId('view-page-sentinel')).toBeNull();
  const base = parseDecimalU64('10');
  const offer = { base, tail: base, cursor: 'A' };
  expect(pageAttempts.canAuto(offer)).toBe(true);
  fireEvent.click(button());
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A']);
  expect(pageAttempts.canAuto(offer)).toBe(false);
});

it('requires positive intersection and a fresh sample after 100 ms of list-scroll quiet', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  const { io, port, frame, appear } = await mount('append', []);
  const target = marker();
  const list = screen.getByTestId('view-list');
  expect(list.lastElementChild).toBe(target);
  expect(target.previousElementSibling).toBe(list.querySelector('ul'));
  io.sample(target, { ratio: 0, isIntersecting: true });
  await frame();
  expect(port.pageRequests).toHaveLength(0);

  fireEvent.scroll(list);
  await appear();
  await act(async () => vi.advanceTimersByTimeAsync(99));
  await frame();
  expect(port.pageRequests).toHaveLength(0);
  await act(async () => vi.advanceTimersByTimeAsync(1));
  expect(port.pageRequests).toHaveLength(0);
  await frame();
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A']);
});

it('ignores a native callback queued for the retired first-page offer', async () => {
  const { io, port, frame, appear, announce, pull } = await mount();
  const old = marker();
  const observer = io.observers.find(({ targets }) => targets.has(old))!;
  io.sample(old, 1);
  observer.queueFrame();
  const samples = observer.takeRecords();
  expect(samples).toHaveLength(1);

  await announce([], '20');
  await pull('20', [issue(2)], 'B');
  expect(old.isConnected).toBe(false);
  expect(io.isObserved(old)).toBe(false);
  expect(marker()).not.toBe(old);
  await act(async () => observer.deliver(samples));
  await frame();
  expect(port.pageRequests).toHaveLength(0);
  await appear();
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['B']);
});

it('asks for no page from the old list while its replacement loads, and one after the swap', async () => {
  const { port, appear, showEnd, announce, pull } = await mount();
  await announce(['21'], '20');
  await pull('20', [issue(2)], 'B');
  await showEnd();
  expect(screen.getByText('Issue 1')).toBeTruthy();
  expect(port.pageRequests).toHaveLength(0);
  await pull('21', [issue(3)], 'C');
  await appear();
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['C']);
});

it('retires the marker when the panel disconnects during the scroll-quiet wait', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  const { io, port, frame, appear, rerender, panel } = await mount();
  const target = marker();
  fireEvent.scroll(screen.getByTestId('view-list'));
  await appear();
  await act(async () => rerender(panel([], '10', false)));
  expect(io.isObserved(target)).toBe(false);
  await act(async () => vi.advanceTimersByTimeAsync(101));
  await frame();
  expect(port.pageRequests).toHaveLength(0);
});

it.each(['append', 'snapshot'] as const)(
  'opaque_cursor_a_b_a_rearms_on_forward_tails_of_same_base (%s)',
  async (mode) => {
    const { port, appear, showEnd, announce, pull, ack } = await mount(mode);
    const cursors = () => port.pageRequests.map(({ cursor }) => cursor);
    const items = () => screen.getAllByRole('listitem').map((node) => node.textContent);
    await appear();

    // Ack first: a repeated list isn't the publication, and the announced result must still be pulled.
    await ack('11');
    await announce([]);
    expect(button('Loading…')).toBeTruthy();
    await announce(['11']);
    await showEnd();
    expect(cursors()).toEqual(['A']);
    expect(items()).toEqual(['Issue 1']);
    await pull('11', [issue(2)], 'B');
    expect(items()).toEqual(mode === 'append' ? ['Issue 1', 'Issue 2'] : ['Issue 2']);
    await appear();
    expect(cursors()).toEqual(['A', 'B']);

    // Announcement first: drawing the new tail doesn't unlock another request until the ack arrives.
    await announce(mode === 'append' ? ['11', '12'] : ['12']);
    await pull('12', [issue(3)], 'A');
    expect(items()).toEqual(mode === 'append' ? ['Issue 1', 'Issue 2', 'Issue 3'] : ['Issue 3']);
    expect(button('Loading…')).toBeTruthy();
    await showEnd();
    expect(cursors()).toEqual(['A', 'B']);
    await ack('12');
    await appear();
    expect(cursors()).toEqual(['A', 'B', 'A']);
  },
);

it('holds the same cursor across a forward tail, but offers an explicit retry', async () => {
  const { port, appear, showEnd, announce, pull, ack } = await mount();
  await appear();
  await ack('11');
  await announce(['11']);
  await pull('11', [issue(2)], 'A');
  expect(screen.getByText('Issue 2')).toBeTruthy();
  await showEnd();
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A']);
  fireEvent.click(button());
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A', 'A']);
});

it('does not rearm a superseded request on the same offer', async () => {
  const { port, showEnd } = await mount();
  fireEvent.click(button());
  await act(async () => port.pageRequests[0]!.resolve({ outcome: 'superseded' }));
  await showEnd();
  expect(port.pageRequests.map(({ cursor }) => cursor)).toEqual(['A']);
  expect(button()).toBeTruthy();
});
