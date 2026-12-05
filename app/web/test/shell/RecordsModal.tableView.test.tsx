import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelContent, PanelSummary } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { RecordsModal } from '../../src/shell/RecordsModal';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;

const summary: PanelSummary = {
  id: 'rec',
  title: 'Findings',
  renderer: 'records',
  revision: '3' as DecimalU64,
  state: 'validated',
  error: null,
  createdBy: { type: 'agent', slot: null },
  lifetime: 'scratch',
  plugin: null,
};

const content: PanelContent = {
  space: '/work',
  id: 'rec',
  revision: '3' as DecimalU64,
  renderer: 'records',
  source: '',
  state: 'validated',
  error: null,
  descriptor: parseDescriptor({
    record_type: 'combine/row@1',
    columns: [
      { id: 'name', label: 'Name', type: 'text' },
      { id: 'status', label: 'Status', type: 'text' },
    ],
  }),
  result: parseResult({
    type: 'combine/row@1',
    records: [
      { key: 'a', cells: { name: 'alpha', status: 'Open' } },
      { key: 'b', cells: { name: 'beta', status: 'Done' } },
    ],
  }),
};

function mount(storedTable: unknown, onTableView: (value: JsonObject | null) => void) {
  const port = new MemoryPanelPort();
  port.autoAnswer(() => content);
  render(
    <RecordsModal
      hostId={HOST}
      space="/work"
      panel={summary}
      waiting={0}
      session={1}
      connected
      port={port}
      busy={false}
      pinBlocked={null}
      storedTable={storedTable}
      onTableView={onTableView}
      onClose={vi.fn()}
      onPin={vi.fn()}
    />,
  );
}

const names = () =>
  [...document.querySelectorAll('.records-table [role="row"][data-position]')].map(
    (row) => row.querySelector('[role="gridcell"]')?.textContent,
  );

describe('RecordsModal table view state', () => {
  it('the_modal_table_applies_and_saves_its_view_state', async () => {
    const saved: Array<JsonObject | null> = [];
    mount({ version: 1, filters: { status: { values: ['Done'] } } }, (value) => saved.push(value));
    await waitFor(() => expect(names()).toEqual(['beta']));
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByRole('button', { name: 'Filter Status (filtered)' })).toBeTruthy();
    fireEvent.keyDown(dialog.querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });
    expect(saved).toHaveLength(0);
    await waitFor(() => expect(saved).toHaveLength(1), { timeout: 3000 });
    expect(saved[0]).toMatchObject({ version: 1, filters: { status: { values: ['Done'] } } });
    expect(saved[0]).toHaveProperty('widths');
  });
});
