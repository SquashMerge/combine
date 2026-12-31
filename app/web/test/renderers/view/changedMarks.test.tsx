import { act, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MARK_MS } from '../../../src/model/changedValues';
import { ChangedMarks } from '../../../src/renderers/changedMarks';
import { loadRecordsTable } from '../../../src/renderers/lazy';
import { View } from '../../../src/renderers/view/View';
import { rowBoxes } from '../../support/rowBoxes';

const START = Date.parse('2026-12-01T12:00:00Z');
const MINUTE = 60_000;
const animate = { change: 'highlight' };
const piece = (node: string, value: string, more: object = {}) => ({ node, value, animate, ...more });

beforeEach(async () => {
  await loadRecordsTable();
  vi.useFakeTimers({ now: START });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

async function mount(view: unknown, first: readonly unknown[], single = false) {
  rowBoxes(500);
  const root = document.createElement('div');
  document.body.append(root);
  const marks = new ChangedMarks(() => root, Date.now, () => ({ id: 'panel', session: 1, result: '1' }));
  const interaction = { enabled: () => true, send: () => undefined };
  const drawn = (records: readonly unknown[]) => (
    <View view={view} records={records} nowMs={Date.now()} zone={0} interaction={interaction} marks={marks} single={single} />
  );
  const shown = render(drawn(first), { container: root });
  await act(async () => vi.advanceTimersByTimeAsync(0));
  return {
    root,
    async update(records: readonly unknown[]) {
      shown.rerender(drawn(records));
      await act(async () => vi.advanceTimersByTimeAsync(0));
    },
  };
}

const marked = (): (string | null)[] => [...document.querySelectorAll('[data-changed]')].map(({ textContent }) => textContent);
const wait = (ms: number) => act(async () => vi.advanceTimersByTimeAsync(ms));

describe('marks in a View', () => {
  it('stand on each kind of value whose record changed, and on no other', async () => {
    const { update } = await mount({
      node: 'stack',
      children: [
        piece('text', '/name'),
        { node: 'text', value: '/name' },
        piece('badge', '/state'),
        piece('chips', '/tags'),
        { node: 'fields', fields: [{ label: 'Up since', value: piece('time', '/since', { format: 'datetime' }) }] },
        { node: 'link', label: '/name', url: '/url', animate },
      ],
    }, [{ key: 'a', name: 'web', state: 'up', tags: ['x'], since: '2026-12-01T10:00:00Z', url: 'https://example.com/1' }]);
    expect(document.querySelectorAll('[data-value-place]')).toHaveLength(5);
    await wait(MINUTE);
    await update([{ key: 'a', name: 'api', state: 'down', tags: ['x', 'y'], since: '2026-12-01T11:00:00Z', url: 'https://example.com/1' }]);
    expect(marked()).toHaveLength(5);
    expect(marked().filter((text) => text === 'api')).toHaveLength(2);
    await wait(MARK_MS);
    expect(marked()).toEqual([]);
  });

  it("don't come with an older relative time, another way to write an instant or another address", async () => {
    const { root, update } = await mount({
      node: 'stack',
      children: [piece('time', '/since', { format: 'relative' }), { node: 'link', label: '/name', url: '/url', animate }],
    }, [{ key: 'a', name: 'web', since: '2026-12-01T11:50:00Z', url: 'https://example.com/1' }]);
    const before = root.textContent;
    await wait(5 * MINUTE);
    await update([{ key: 'a', name: 'web', since: '2026-12-01T13:50:00+02:00', url: 'https://example.com/2' }]);
    expect(root.textContent).not.toBe(before);
    expect(marked()).toEqual([]);
  });

  it('go with the record: another one in the same place has none', async () => {
    const { update } = await mount(piece('text', '/name'), [{ key: 'a', name: 'web' }]);
    await wait(MINUTE);
    await update([{ key: 'b', name: 'api' }]);
    expect(marked()).toEqual([]);
  });

  it('are never made for a record without a key, unless the result has only one by its type', async () => {
    const several = await mount(piece('text', '/name'), [{ name: 'web' }]);
    await wait(MINUTE);
    await several.update([{ name: 'api' }]);
    expect(several.root.textContent).toBe('api');
    expect(marked()).toEqual([]);

    const detail = await mount(piece('text', '/name'), [{ name: 'web' }], true);
    await wait(MINUTE);
    await detail.update([{ name: 'api' }]);
    expect(marked()).toEqual(['api']);
  });

  it('cost nothing in a View that asks for none', async () => {
    let reads = 0;
    const record = (name: string) => ({ get key() { reads += 1; return 'a'; }, name });
    const { root, update } = await mount({ node: 'text', value: '/name' }, [record('web')]);
    const query = vi.spyOn(root, 'querySelectorAll');
    await wait(MINUTE);
    await update([record('api')]);
    expect(root.textContent).toBe('api');
    expect([reads, query.mock.calls.length, vi.getTimerCount()]).toEqual([0, 0, 0]);
  });

  const list = { node: 'list', item: { node: 'row', children: [{ node: 'text', value: '/name' }, piece('badge', '/state')] } };
  const table = { node: 'table', columns: [
    { label: 'Name', cell: { node: 'text', value: '/name' } }, { label: 'State', cell: piece('badge', '/state') },
  ] };

  it.each([['list', list], ['table', table]])('follow the key of a row in a %s, not its place', async (_, view) => {
    const { update } = await mount(view, [{ key: 'a', name: 'web', state: 'up' }, { key: 'b', name: 'api', state: 'idle' }]);
    expect(document.querySelectorAll('[data-value-place]')).toHaveLength(2);
    await wait(MINUTE);
    const front = { key: 'c', name: 'new', state: 'new' };
    await update([front, { key: 'a', name: 'web', state: 'up' }, { key: 'b', name: 'api', state: 'idle' }]);
    expect(marked()).toEqual([]);
    await update([front, { key: 'a', name: 'web', state: 'down' }, { key: 'b', name: 'api', state: 'idle' }]);
    expect(marked()).toEqual(['down']);
    // A row that comes in front moves the mark with its row.
    await update([{ ...front, key: 'd' }, front, { key: 'a', name: 'web', state: 'down' }, { key: 'b', name: 'api', state: 'idle' }]);
    expect(marked()).toEqual(['down']);
    await wait(MARK_MS);
    expect(marked()).toEqual([]);
  });

  it('are never made in a list inside a record, or in rows without a key', async () => {
    const nested = { node: 'list', item: { node: 'list', items: '/checks', item: piece('text', '/state') } };
    const inside = await mount(nested, [{ key: 'a', checks: [{ key: 'x', state: 'up' }] }]);
    await wait(MINUTE);
    await inside.update([{ key: 'a', checks: [{ key: 'x', state: 'down' }] }]);
    expect(inside.root.textContent).toBe('down');
    expect(marked()).toEqual([]);

    const bare = await mount(list, [{ name: 'web', state: 'up' }]);
    await wait(MINUTE);
    await bare.update([{ name: 'web', state: 'down' }]);
    expect(marked()).toEqual([]);
  });
});
