import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { parseDecimalU64, type HostId } from '../../src/model/ids';
import type { PanelList, PanelSummary } from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { RecordsModal } from '../../src/shell/RecordsModal';
import { noteFirstSeen, recordsModalQueue } from '../../src/shell/recordsModalQueue';
import { installIntersectionObserver } from '../support/fakeIntersectionObserver';
import { MemoryPanelPort } from '../support/memoryPanelPort';

afterEach(() => vi.unstubAllGlobals());

it('keeps plugin panels out of the real modal queue and observes no authored sites in static content', async () => {
  const io = installIntersectionObserver();
  const revision = parseDecimalU64('3');
  const scratch: PanelSummary = {
    id: 'static', title: 'Scratch log', revision, renderer: 'records', state: 'validated', error: null,
    createdBy: { type: 'agent', slot: null }, lifetime: 'scratch', plugin: null,
  };
  const plugin: PanelSummary = {
    ...scratch, id: 'issues', title: 'Issues',
    plugin: {
      reference: 'gh@1/issues', kind: { id: 'combine/issue-list', hash: 'ab'.repeat(32) },
      refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'cd'.repeat(32), announcement: null,
    },
  };
  const list: PanelList = { space: '/work', panels: [plugin, scratch], closedPanels: [], skipped: [], error: null };
  const firstSeen = new Map<string, number>();
  noteFirstSeen(firstSeen, list, new Set(), 100);
  const queue = recordsModalQueue(list, new Set(), firstSeen);
  expect(queue).toEqual([scratch]);
  expect([...firstSeen.keys()]).toEqual([scratch.id]);

  const port = new MemoryPanelPort();
  render(<RecordsModal hostId={'host-1' as HostId} space={list.space} panel={queue[0]!} waiting={0}
    session={1} connected port={port} busy={false} pinBlocked={null} onClose={vi.fn()} onPin={vi.fn()} />);
  const dialog = screen.getByRole('dialog');
  expect(within(dialog).getByRole('heading', { name: 'Scratch log' })).toBeTruthy();
  expect(port.sends.map(({ panel }) => panel)).toEqual([scratch.id]);
  await act(async () => port.sends[0]?.resolve({
    space: list.space, id: scratch.id, revision, renderer: 'records', source: '', state: 'validated', error: null,
    descriptor: parseDescriptor({ record_type: 'combine/log@1' }),
    result: parseResult({ type: 'combine/log@1', records: [{ at: '10:00:00', title: 't', level: 'info', text: 'Static record' }] }),
  }));
  const record = await within(dialog).findByText('Static record');
  io.sample(record, 1);
  act(() => io.frame());
  fireEvent.click(record);
  fireEvent.keyDown(record, { key: 'Enter' });
  expect(within(dialog).queryByTestId('kind-result-view')).toBeNull();
  expect(io.observers).toEqual([]);
  expect(port.resultSends).toEqual([]);
  expect(port.kindSends).toEqual([]);
  expect(port.refreshRequests).toEqual([]);
});
