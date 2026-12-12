import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { defaultClientState, emptySpaceState, type ClientState } from '../../src/model/clientState';
import type { DecimalU64 } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import type { PanelResultContent, PanelSummary, ResultAnnouncement, SelectionMutation } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const NATIVE = '7' as DecimalU64;
const HASH = 'ab'.repeat(32);

const ref = (n: number) => ({ id: String(n), backend: 'linear' });
const row = (n: number): JsonObject => ({ title: `Issue ${n}`, ref: ref(n) });

function summary(resultId: string, laterPages: string[] = []): PanelSummary {
  const announcement: ResultAnnouncement = {
    resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
    descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 2, errors: 0,
    recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
    ...(laterPages.length === 0 ? {} : { laterPages: laterPages as DecimalU64[] }),
  };
  return {
    id: 'a', title: 'a', renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null,
    lifetime: 'persistent', createdBy: null,
    plugin: {
      reference: 'a@1/list', kind: { id: 'a/list', hash: HASH }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null }, announcement,
    },
  };
}

const definition: JsonObject = {
  record: { type: 'object', properties: { title: { type: 'string' }, ref: { type: 'object' } } },
  selection: { sets: 'selected_issue', value: '/ref', schema: { type: 'object' } },
  paging: { mode: 'append', key: '/ref' },
  view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'select', value: '/ref' }] } },
};

function page(panel: string, resultId: string, records: JsonObject[], nextCursor: string | null): PanelResultContent {
  return {
    space: PATH, panel, resultId: resultId as DecimalU64, descriptorHash: 'descriptor', kindHash: HASH,
    descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
    result: parseResult({ records, page: { next_cursor: nextCursor, truncated: false } })!,
    appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}

const layout: LayoutSnapshot = {
  space: PATH, layoutRevision: '1' as DecimalU64, readOnly: false, error: null, dropped: null,
  root: { type: 'tile', id: 'left', panels: ['a'], active: 'a' },
};

const saved = (): ClientState => ({
  ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '1' as DecimalU64 },
  spaces: { [PATH]: emptySpaceState(PATH) },
});

async function mount() {
  const panels = new MemoryPanelPort();
  const layouts = new MemoryLayoutPort();
  let request = '0' as DecimalU64;
  const onWatch = layouts.onWatch;
  layouts.onWatch = (h, s, id) => { request = id; onWatch?.(h, s, id); };
  const rendered = render(<App port={new MemoryHostsPort(snapshot([
    host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH), space(HOST_A, '/src/beta')]),
    host('remote', HOST_B, { kind: 'connected' }, [space(HOST_B, '/remote')]),
  ]))} clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, saved()]]))} layoutPort={layouts} panelPort={panels}
    terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory} />);
  await waitFor(() => expect(layouts.calls.filter((call) => call.kind === 'watch')).toHaveLength(1));
  act(() => layouts.push(HOST_A, layout));
  const authority = (entries: PanelSummary[], correlated = true) => act(() => panels.emit({
    kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: correlated ? request : null,
    list: { space: PATH, panels: entries, closedPanels: [], skipped: [], error: null },
  }));
  const rowOf = (n: number) => within(document.querySelector('section[data-panel-id="a"]') as HTMLElement)
    .getByText(`Issue ${n}`).closest('[role="listitem"]')!;
  const applied = (mutation: SelectionMutation) => act(() => panels.emit({
    ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson: mutation.valueJson,
  }));
  const draw = async (resultId: string, records: JsonObject[], nextCursor: string | null) => {
    authority([summary(resultId)]);
    await waitFor(() => expect(panels.resultSends.filter((send) => send.resultId === resultId)).toHaveLength(1));
    await act(async () => panels.resultSends.find((send) => send.resultId === resultId)!.resolve(page('a', resultId, records, nextCursor)));
    if (panels.kindSends.length > 0 && panels.kindSends.length === 1) await act(async () => panels.kindSends[0]!.resolve(definition));
  };
  const pullLater = async (first: string, later: string, records: JsonObject[], nextCursor: string | null) => {
    authority([summary(first, [later])]);
    await waitFor(() => expect(panels.resultSends.some((send) => send.resultId === later)).toBe(true));
    await act(async () => panels.resultSends.find((send) => send.resultId === later)!.resolve(page('a', later, records, nextCursor)));
  };
  return { panels, authority, rowOf, applied, draw, pullLater, ...rendered };
}

const current = (node: Element) => node.getAttribute('aria-current') === 'true';

describe('App paging and the selection', () => {
  it('keeps a page-2 selection through a refresh, and marks it again when Load more brings it back', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    await app.pullLater('10', '11', [row(3)], null);
    fireEvent.click(app.rowOf(3));
    expect(app.panels.selections).toHaveLength(1);
    expect(app.panels.selections[0]).toMatchObject({ reason: 'gesture', valueJson: JSON.stringify(ref(3)) });
    app.applied(app.panels.selections[0]!);
    expect(current(app.rowOf(3))).toBe(true);

    await app.draw('30', [row(1), row(2)], 'c2');
    expect(screen.queryByText('Issue 3')).toBeNull();
    expect(app.panels.selections).toHaveLength(1);
    expect(app.panels.selections.some((mutation) => mutation.reason === 'cleared')).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    expect(app.panels.pageRequests).toMatchObject([{ space: PATH, panel: 'a', cursor: 'c2' }]);
    await act(async () => app.panels.pageRequests[0]!.resolve({ outcome: 'published', resultId: '31' as DecimalU64 }));
    await app.pullLater('30', '31', [row(3)], null);
    expect(current(app.rowOf(3))).toBe(true);
    expect(app.panels.selections).toHaveLength(1);
  });

  it('keeps a page-1 selection when a later last page lacks it', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    fireEvent.click(app.rowOf(1));
    app.applied(app.panels.selections[0]!);
    await app.pullLater('10', '11', [row(3)], null);
    expect(current(app.rowOf(1))).toBe(true);
    expect(app.panels.selections).toHaveLength(1);
  });

  it('selects a record of a later page with the ref the assembled list holds', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    await app.pullLater('10', '11', [row(3), row(4)], 'c3');
    fireEvent.click(app.rowOf(4));
    expect(app.panels.selections[0]).toMatchObject({ valueJson: JSON.stringify(ref(4)) });
  });

  it('still clears a selection that vanished from a complete refreshed first page', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], null);
    fireEvent.click(app.rowOf(1));
    app.applied(app.panels.selections[0]!);
    await app.draw('20', [row(2)], null);
    await waitFor(() => expect(app.panels.selections.some((mutation) => mutation.reason === 'cleared')).toBe(true));
  });
});
