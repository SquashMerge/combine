import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { loadRecordsTable } from '../../../src/renderers/lazy';
import { bindView } from '../../../src/renderers/view/binder';
import type { BindInputs } from '../../../src/renderers/view/binder';
import { ViewTable } from '../../../src/renderers/view/ViewTable';

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('draws missing issue times blank and keeps those rows last, in load order, in both directions', async () => {
  const { inputs, cases } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../fixtures/starter-kinds.json'), 'utf8',
  )) as { inputs: BindInputs; cases: { name: string; kind: string; records: unknown[]; view_only?: true }[] };
  const fixture = cases.find(({ name }) => name === 'issue-list-missing-updated-at');
  if (fixture?.kind !== 'combine/issue-list' || fixture.view_only !== true) {
    throw new Error('Expected the View-only issue-list fixture');
  }
  expect(fixture).not.toHaveProperty('page');
  const { view } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../../../../crates/combined/src/core/kinds/issue-list.json'), 'utf8',
  )) as { view: unknown };
  const { records } = fixture;
  const bound = bindView(view, records, inputs);
  if (!bound.ok || bound.tree?.node !== 'table') throw new Error('Expected a bound issue table');

  // Give jsdom a viewport large enough for the native table to draw all four rows.
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(240);
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  render(<ViewTable node={bound.tree} records={records} factory={await loadRecordsTable()} />);

  const grid = within(screen.getByRole('grid'));
  const updated = grid.getByRole('columnheader', { name: /^Updated\b/ });
  const headers = grid.getAllByRole('columnheader');
  const idColumn = headers.indexOf(grid.getByRole('columnheader', { name: /^ID\b/ }));
  const updatedColumn = headers.indexOf(updated);
  const displayed = () => grid.getAllByRole('row').slice(1).map((row) => {
    const cells = within(row).getAllByRole('gridcell');
    return [cells[idColumn]?.textContent, cells[updatedColumn]?.textContent];
  });

  expect(displayed()).toEqual([
    ['18', ''], ['17', '2026-01-02 03:04'], ['19', ''], ['20', '2026-01-02 03:05'],
  ]);

  fireEvent.click(updated);
  expect(updated.getAttribute('aria-sort')).toBe('ascending');
  expect(displayed()).toEqual([
    ['17', '2026-01-02 03:04'], ['20', '2026-01-02 03:05'], ['18', ''], ['19', ''],
  ]);

  fireEvent.click(updated);
  expect(updated.getAttribute('aria-sort')).toBe('descending');
  expect(displayed()).toEqual([
    ['20', '2026-01-02 03:05'], ['17', '2026-01-02 03:04'], ['18', ''], ['19', ''],
  ]);
});
