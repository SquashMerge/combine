import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type * as Client from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { showActiveRecord } from '../../src/panels/RecordSheet';
import { renderRecords } from '../../src/renderers/lazy';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';

/** The hosts of the drawn objects whose React roots are alive. */
const live = vi.hoisted(() => new Set<unknown>());
vi.mock('react-dom/client', async (original) => {
  const client = await original<typeof Client>();
  return { ...client, createRoot: (container: HTMLElement, options?: Client.RootOptions) => {
    const root = client.createRoot(container, options);
    if (!container.matches('.records-objects')) return root;
    live.add(container);
    return { render: root.render.bind(root), unmount: () => {
      live.delete(container);
      root.unmount();
    } };
  } };
});

// Loaded before, so that the first draw too is over when its result is delivered.
beforeAll(async () => { await import('../../src/renderers/records/render'); });

const HOST = 'host-1' as HostId;
const OBJECT = 'combine/object@1';
const field = (label: unknown, value: unknown) => ({ label, value });

async function mount(records: JsonObject[], type = OBJECT, draw = renderRecords) {
  const port = new MemoryPanelPort();
  const openUrlPort = new MemoryOpenUrlPort();
  let id = 1;
  let recordType = type;
  let revoked = false;
  const entry = (): PanelEntry => ({ kind: 'listed', summary: {
    id: 'p', title: null, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
    plugin: { reference: 'acme@1/x', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
      announcement: revoked ? null : { resultId: String(id) as DecimalU64, generation: '1' as DecimalU64, descriptorHash: 'h', recordType, bytes: 9,
        records: 1, errors: 0, recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current' } },
  } });
  const element = () => (
    <DataPanel hostId={HOST} space="/work" panelId="p" focused={false} session={1} connected now={() => 0} port={port} openUrlPort={openUrlPort} entry={entry()} draw={draw} />
  );
  const deliver = async (list: JsonObject[]) => {
    await waitFor(() => expect(port.resultSends.at(-1)?.resultId).toBe(String(id)));
    await act(async () => port.resultSends.at(-1)!.resolve({
      space: '/work', panel: 'p', resultId: String(id) as DecimalU64, descriptorHash: 'h', kindHash: null,
      descriptor: parseDescriptor({ record_type: recordType })!, result: parseResult({ records: list })!,
      appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    }));
  };
  const view = render(element());
  await deliver(records);
  return {
    openUrlPort,
    unmount: view.unmount,
    revoke: () => {
      revoked = true;
      view.rerender(element());
    },
    refresh: async (list: JsonObject[], next = OBJECT) => {
      id += 1;
      recordType = next;
      view.rerender(element());
      await deliver(list);
    },
  };
}

const section = () => document.querySelector<HTMLElement>('.data-panel')!;
const host = () => section().querySelector<HTMLElement>('.records-objects')!;
const drawn = () => waitFor(() => expect(section().querySelector('.combine-records')).not.toBeNull());
/** Each section's title and its fields' labels and values, those inside a value left out. */
const sections = () => [...host().querySelectorAll('section')].map((each) => [
  each.querySelector('h3')?.textContent ?? null,
  ...[...each.querySelectorAll(':scope > .record-fields > div')].map((row) => `${row.querySelector('dt')!.textContent}=${row.querySelector('dd')!.textContent}`),
]);

it('24: draws the sections and their fields in order, repeated labels and labels like numbers included', async () => {
  await mount([
    { title: 'Release\u202e 4', fields: [field('b', 1), field('2024', 'x'), field('b', null), field('1', ''), field('<i>a</i>\tb', '<b>&amp;</b>')] },
    { fields: [field('only', ['p', 'q'])] },
    { title: '', fields: [field('last', false)] },
    { title: ' \u202e', fields: [field('blank', 0)] },
  ]);
  await drawn();
  expect(sections()).toEqual([
    ['Release  4', 'b=1', '2024=x', 'b=null', '1=empty text', '<i>a</i> b=<b>&amp;</b>'],
    [null, 'only=pq'],
    [null, 'last=false'],
    [null, 'blank=0'],
  ]);
  expect([host().tabIndex, host().getAttribute('aria-label')]).toEqual([0, 'All fields']);
});

it('24: no records says so, and a chart that comes instead is drawn', async () => {
  const { refresh } = await mount([]);
  await drawn();
  expect(host().textContent).toBe('No data');
  await refresh([{ series: 'cpu', x: 1, y: 2 }], 'combine/series@1');
  await waitFor(() => expect(section().querySelector('.records-chart')).not.toBeNull());
  expect(host()).toBeNull();
  await refresh([{ fields: [field('a', 1)] }]);
  await waitFor(() => expect(sections()).toEqual([[null, 'a=1']]));
});

it('a newer result changes the values in place: what is open, the scroll and the focus stay', async () => {
  const deep = (n: number) => ({ one: { two: { n } } });
  const thing = (n: number) => ({ title: 'Thing', fields: [field('same', deep(n)), field('same', deep(n))] });
  const { refresh } = await mount([thing(1)]);
  await drawn();
  const kept = host();
  kept.scrollTop = 40;
  const opener = within(kept).getAllByRole('button', { name: '1 field' })[1]!;
  act(() => opener.focus());
  fireEvent.click(opener);
  const open = () => within(host()).getAllByRole('button', { name: '1 field' }).map((each) => each.getAttribute('aria-expanded'));
  // A label that repeats has an opened part of its own.
  expect(open()).toEqual(['false', 'true']);
  await refresh([{ title: 'New', fields: [field('first', 0)] }, thing(2)]);
  await waitFor(() => expect(sections()[0]).toEqual(['New', 'first=0']));
  expect([open(), host() === kept, kept.scrollTop, document.activeElement === opener]).toEqual([['false', 'true'], true, 40, true]);
  expect(sections()[1]![2]).toContain('n2');
});

it('opens a whole address, and offers no sheet: nothing is left out', async () => {
  vi.stubGlobal('navigator', Object.create(navigator, { platform: { value: 'MacIntel' } }));
  const { openUrlPort } = await mount([{ fields: [field('page', 'https://example.com/a')] }]);
  await drawn();
  const link = within(host()).getByRole('link');
  fireEvent.click(link);
  fireEvent.keyDown(link, { key: 'Enter' });
  expect(openUrlPort.urls).toEqual(['https://example.com/a', 'https://example.com/a']);
  expect([fireEvent.keyDown(host(), { key: 'i', metaKey: true }), fireEvent.contextMenu(host()), showActiveRecord(section())]).toEqual([true, true, false]);
  expect(screen.queryByTestId('record-sheet')).toBeNull();
  vi.unstubAllGlobals();
});

it('25: a type the app doesn’t know has the sentence it had', async () => {
  await mount([{ a: 1 }], 'combine/thing@1');
  await waitFor(() => expect(section().textContent).toContain("Records of type combine/thing@1 can't be drawn."));
});

it('a label that repeats ten times has a place of its own beside one like `a/0`', async () => {
  const errors = vi.spyOn(console, 'error');
  await mount([{ fields: [...Array.from({ length: 21 }, (_, at) => field('a', at)), field('a/0', 'x'), field('a~1', 'y'), field('a~#2', 'z')] }]);
  await drawn();
  expect(host().querySelectorAll('dt')).toHaveLength(24);
  expect(errors).not.toHaveBeenCalled();
  errors.mockRestore();
});

describe('its React root', () => {
  const thing = (n: number) => [{ title: 'Thing', fields: [field('n', n)] }];
  let errors: ReturnType<typeof vi.spyOn>;
  beforeEach(() => { errors = vi.spyOn(console, 'error'); });
  afterEach(() => {
    expect(errors).not.toHaveBeenCalled();
    errors.mockRestore();
  });
  const settled = () => act(async () => {});

  it('is one through every refresh, and ends with the panel', async () => {
    const { refresh, unmount } = await mount(thing(1));
    await drawn();
    const shown = host();
    for (const n of [2, 3, 4]) await refresh(thing(n));
    await settled();
    expect(sections()).toEqual([['Thing', 'n=4']]);
    expect([...live]).toEqual([shown]);
    unmount();
    await settled();
    expect(live.size).toBe(0);
  });

  it('ends as another type is drawn, and as the result is taken away', async () => {
    const { refresh, revoke } = await mount(thing(1));
    await drawn();
    await refresh([{ series: 'cpu', x: 1, y: 2 }], 'combine/series@1');
    await waitFor(() => expect(section().querySelector('.records-chart')).not.toBeNull());
    await settled();
    expect(live.size).toBe(0);
    await refresh(thing(2));
    await waitFor(() => expect(live.size).toBe(1));
    revoke();
    await settled();
    expect([host(), live.size]).toEqual([null, 0]);
  });

  it('ends for a draw that a newer one, or the end of the panel, comes before', async () => {
    const gates: (() => void)[] = [];
    const draw: typeof renderRecords = async (...args) => {
      const outcome = await renderRecords(...args);
      await new Promise<void>((done) => { gates.push(done); });
      return outcome;
    };
    const { refresh, unmount } = await mount(thing(1), OBJECT, draw);
    await waitFor(() => expect(gates).toHaveLength(1));
    await refresh(thing(2));
    await waitFor(() => expect(gates).toHaveLength(2));
    await act(async () => gates[1]!());
    await waitFor(() => expect(sections()).toEqual([['Thing', 'n=2']]));
    await act(async () => gates[0]!());
    expect([...live]).toEqual([host()]);
    await refresh(thing(3));
    await waitFor(() => expect(gates).toHaveLength(3));
    unmount();
    await act(async () => gates[2]!());
    expect(live.size).toBe(0);
  });

  it('ends as a panel of an agent’s records becomes a plugin’s, whose first result can’t be drawn', async () => {
    const port = new MemoryPanelPort();
    const summary = { id: 'p', title: null, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent' } as const;
    const plugin = { reference: 'acme@1/x', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
      announcement: { resultId: '1' as DecimalU64, generation: '1' as DecimalU64, descriptorHash: 'h', recordType: 'acme/thing@1', bytes: 9,
        records: 1, errors: 0, recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current' } } as const;
    const element = (more: object) => (
      <DataPanel hostId={HOST} space="/work" panelId="p" focused={false} session={1} connected now={() => 0} port={port}
        entry={{ kind: 'listed', summary: { ...summary, ...more } } as PanelEntry} />
    );
    const view = render(element({}));
    await waitFor(() => expect(port.sends).toHaveLength(1));
    await act(async () => port.sends[0]!.resolve({
      space: '/work', id: 'p', revision: '1' as DecimalU64, renderer: 'records', source: '', state: 'validated', error: null,
      descriptor: parseDescriptor({ record_type: OBJECT })!, result: parseResult({ records: thing(1) })!,
    }));
    await waitFor(() => expect(live.size).toBe(1));
    view.rerender(element({ plugin }));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    await act(async () => port.resultSends[0]!.resolve({
      space: '/work', panel: 'p', resultId: '1' as DecimalU64, descriptorHash: 'h', kindHash: null,
      descriptor: parseDescriptor({ record_type: 'acme/thing@1' })!, result: parseResult({ records: [{ a: 1 }] })!,
      appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    }));
    await waitFor(() => expect(section().textContent).toContain("Records of type acme/thing@1 can't be drawn."));
    await settled();
    expect([host(), live.size]).toEqual([null, 0]);
  });
});
