import { act, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry, PanelResultContent, ResultAnnouncement } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { loadRecordsTable, renderRecords } from '../../src/renderers/lazy';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { rowBoxes } from '../support/rowBoxes';

const START = Date.parse('2026-12-01T12:00:00Z');
const MINUTE = 60_000;
const HOST = 'host-1' as HostId;
const n = (value: number | string) => String(value) as DecimalU64;
const KIND = 'c1'.repeat(32);
const DESCRIPTOR = parseDescriptor({
  record_type: 'combine/row@1',
  columns: [{ id: 'name', label: 'Name', type: 'text' }, { id: 'state', label: 'State', type: 'text', highlight: true }],
})!;
const DEFINITION: JsonObject = {
  view: { node: 'table', columns: [
    { label: 'Name', cell: { node: 'text', value: '/cells/name' } },
    { label: 'State', cell: { node: 'text', value: '/cells/state', animate: { change: 'highlight' } } },
  ] },
};
/** A value of the panel's only record. */
const DETAIL: JsonObject = { view: { node: 'text', value: '/body_markdown', animate: { change: 'highlight' } } };
const web = (state: string): JsonObject[] => [{ key: 'web', cells: { name: 'web', state } }];

interface Drawn {
  result?: number;
  revision?: number;
  subject?: string;
  session?: number;
  connected?: boolean;
}

let hidden = false;

beforeEach(async () => {
  await loadRecordsTable();
  await renderRecords(DESCRIPTOR, parseResult([])!, { onOpen: () => undefined, nowMs: START });
  vi.useFakeTimers({ now: START });
  hidden = false;
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  rowBoxes(500);
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

const wait = (ms: number) => act(async () => vi.advanceTimersByTimeAsync(ms));

/** A panel drawn as a records table, or with `kind` as a View. */
async function mount(kind: boolean, state: string, detail?: string) {
  const descriptor = detail === undefined ? DESCRIPTOR : parseDescriptor({ record_type: detail })!;
  const definition = detail === undefined ? DEFINITION : DETAIL;
  const port = new MemoryPanelPort();
  let at: Required<Drawn> = { result: 5, revision: 1, subject: '', session: 1, connected: true };
  const announced = (): ResultAnnouncement => ({
    resultId: n(at.result), generation: n(1), descriptorHash: 'h', recordType: 'combine/row@1', bytes: 10, records: 1,
    errors: 0, recordsCapped: false, asOfMs: START, finishedMs: START, mark: 'current',
    ...(at.subject === '' ? {} : { subject: { id: at.subject, label: '' } }),
  });
  const entry = (): PanelEntry => ({
    kind: 'listed',
    summary: {
      id: 'p', title: null, renderer: 'records', revision: n(at.revision), state: 'validated', error: null, createdBy: null,
      lifetime: 'persistent',
      plugin: {
        reference: 'acme@1/hosts', kind: kind ? { id: 'acme/hosts', hash: KIND } : null,
        refresh: { policy: 'interval', intervalSecs: 60 }, manifestHash: 'm', announcement: announced(),
      },
    },
  });
  const panel = () => {
    const props: DataPanelProps = {
      hostId: HOST, space: '/work', panelId: 'p', focused: false, entry: entry(), session: at.session, connected: at.connected, port,
    };
    return <DataPanel {...props} />;
  };
  const content = (value: string): PanelResultContent => ({
    space: '/work', panel: 'p', resultId: n(at.result), descriptorHash: 'h', kindHash: kind ? KIND : null,
    descriptor, result: parseResult(detail === undefined ? web(value) : value === '' ? [] : [{ body_markdown: value }])!, appended: n(0), linesDropped: n(0),
    ...(kind ? {} : { stream: { live: true, pointsSkipped: n(0), updatedMs: null } }),
  });
  const view = render(panel());
  let kinds = 0;
  /** Announces what `change` says and, with a value, answers the pull for it. */
  const next = async (change: Drawn, value?: string) => {
    at = { ...at, ...change };
    view.rerender(panel());
    await wait(20);
    if (value !== undefined) await act(async () => port.resultSends.at(-1)!.resolve(content(value)));
    await wait(20);
    // The first draw of a connection asks for the kind.
    while (kinds < port.kindSends.length) await act(async () => port.kindSends[kinds++]!.resolve(definition));
    await wait(20);
  };
  await next({}, state);
  let seq = 0;
  return {
    next,
    unmount: view.unmount,
    async stream(value: string) {
      seq += 1;
      act(() => port.emit({
        kind: 'replace', hostId: HOST, nativeSession: n(1), space: '/work', panel: 'p', resultId: n(at.result), seq: n(seq),
        records: web(value), updatedMs: Date.now(),
      }));
      await wait(20);
    },
  };
}

const marked = (): (string | null)[] => [...document.querySelectorAll('[data-changed]')].map(({ textContent }) => textContent);
const shown = () => document.querySelector('[data-position="0"]')?.textContent;

describe.each([['a records table', false], ['a View', true]])('marks in %s', (_, kind) => {
  it('come with a newer result, whose ID is another one', async () => {
    const panel = await mount(kind, 'up');
    expect(shown()).toBe('webup');
    await wait(MINUTE);
    await panel.next({ result: 6 }, 'down');
    expect(shown()).toBe('webdown');
    expect(marked()).toEqual(['down']);
    await wait(2_000);
    expect(marked()).toEqual([]);
  });

  it.each([
    ['other parameters', { revision: 2 }],
    ['another selection', { subject: 'aaaa' }],
    ['another connection', { session: 2 }],
  ])("don't come with a result of %s", async (_, change) => {
    const panel = await mount(kind, 'up');
    await wait(MINUTE);
    await panel.next({ result: 6, ...change }, 'down');
    expect(shown()).toBe('webdown');
    expect(marked()).toEqual([]);
    await wait(MINUTE);
    await panel.next({ result: 7 }, 'up');
    expect(marked()).toEqual(['up']);
  });

  it("don't come with the first result of parameters that changed a while before it", async () => {
    const panel = await mount(kind, 'up');
    await wait(MINUTE);
    await panel.next({ revision: 2 });
    await wait(MINUTE);
    await panel.next({ result: 6 }, 'down');
    expect(shown()).toBe('webdown');
    expect(marked()).toEqual([]);
  });

  it.each([
    ['', {}, ['down']],
    [' and other parameters', { revision: 2 }, []],
  ])('come with the first change after another connection with the same result%s: %j', async (_, change, marks) => {
    const panel = await mount(kind, 'up');
    await wait(MINUTE);
    await panel.next({ connected: false });
    await panel.next({ connected: true, session: 2, ...change }, 'up');
    expect(shown()).toBe('webup');
    await wait(MINUTE);
    await panel.next({ result: 6 }, 'down');
    expect(shown()).toBe('webdown');
    expect(marked()).toEqual(marks);
  });

  it('leave no timer behind when the panel closes, and start anew in the next one', async () => {
    const panel = await mount(kind, 'up');
    await wait(MINUTE);
    await panel.next({ result: 6 }, 'down');
    expect(marked()).toEqual(['down']);
    const timers = vi.getTimerCount();
    const clear = vi.spyOn(globalThis, 'clearTimeout');
    panel.unmount();
    expect(clear).toHaveBeenCalled();
    expect(vi.getTimerCount()).toBeLessThan(timers);
    await wait(5_000);
    expect(vi.getTimerCount()).toBe(0);
    await mount(kind, 'up');
    expect(marked()).toEqual([]);
  });
});

describe('marks on a value beside the rows, of a record without a key', () => {
  it.each([
    ['combine/issue_detail@1', ['down']],
    ['combine/pull_request_detail@1', ['down']],
    ['combine/diff@1', []],
  ])('in a panel of %s: %j', async (type, marks) => {
    const panel = await mount(true, 'up', type);
    await wait(MINUTE);
    await panel.next({ result: 6 }, 'down');
    expect(document.querySelector('[data-testid="kind-result-view"]')?.textContent).toContain('down');
    expect(marked()).toEqual(marks);
  });
});

describe('marks in a panel of one record', () => {
  it("don't come with the next record after there was none", async () => {
    const panel = await mount(true, 'up', 'combine/issue_detail@1');
    await wait(MINUTE);
    await panel.next({ result: 6 }, '');
    expect([marked(), document.querySelector('[data-value-place]')?.textContent ?? '']).toEqual([[], '']);
    await wait(MINUTE);
    await panel.next({ result: 7 }, 'down');
    expect(document.querySelector('[data-value-place]')?.textContent).toBe('down');
    expect(marked()).toEqual([]);
  });
});

describe('marks in a table that a stream updates', () => {
  it('come with an update, and never with one every second', async () => {
    const panel = await mount(false, 'up');
    await wait(MINUTE);
    await panel.stream('down');
    expect(marked()).toEqual(['down']);
    await wait(2_000);
    for (let i = 0; i < 40; i += 1) {
      await panel.stream(String(i));
      expect(marked()).toEqual([]);
      await wait(980);
    }
  });

  it('take what waited in a hidden window as one change when it is drawn', async () => {
    const panel = await mount(false, 'up');
    await wait(MINUTE);
    hidden = true;
    await panel.stream('down');
    await panel.stream('lost');
    expect(shown()).toBe('webup');
    hidden = false;
    act(() => void document.dispatchEvent(new Event('visibilitychange')));
    await wait(20);
    expect(shown()).toBe('weblost');
    expect(marked()).toEqual(['lost']);
  });
});
