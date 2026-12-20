import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { loadRecordsTable } from '../../../src/renderers/lazy';
import { bindView } from '../../../src/renderers/view/binder';
import type { BindInputs } from '../../../src/renderers/view/binder';
import { View } from '../../../src/renderers/view/View';
import type { ViewRelatedRefGesture } from '../../../src/renderers/view/viewInteraction';
import { ViewTable } from '../../../src/renderers/view/ViewTable';

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('draws missing issue times blank and keeps those rows last, in load order, in both directions', async () => {
  const { inputs, cases } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../fixtures/starter-kinds.json'), 'utf8',
  )) as { inputs: BindInputs; cases: { name: string; kind: string; records: unknown[]; view_only?: true; page?: unknown }[] };
  const fixture = cases.find(({ name }) => name === 'issue-list-missing-updated-at');
  if (fixture?.kind !== 'combine/issue-list' || fixture.view_only === true) {
    throw new Error('Expected the admitted issue-list fixture');
  }
  expect(fixture.page).toEqual({ next_cursor: null, truncated: false });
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

it('draws Jira-backed issues with the same compiled View as GitHub issues', async () => {
  const { inputs, cases } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../fixtures/starter-kinds.json'), 'utf8',
  )) as { inputs: BindInputs; cases: { name: string; kind: string; records: unknown[] }[] };
  const { view } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../../../../crates/combined/src/core/kinds/issue-list.json'), 'utf8',
  )) as { view: unknown };
  const bind = (name: string) => {
    const fixture = cases.find((c) => c.name === name);
    if (fixture === undefined) throw new Error(`No fixture ${name}`);
    const bound = bindView(view, fixture.records, inputs);
    if (!bound.ok || bound.tree?.node !== 'table') throw new Error('Expected a bound issue table');
    return { records: fixture.records, tree: bound.tree };
  };
  const jira = bind('issue-list-jira');
  const github = bind('issue-list-admitted');
  expect(jira.tree.columns).toEqual(github.tree.columns);
  expect(jira.tree.paging).toEqual(github.tree.paging);
  jira.tree.rows.forEach((row, i) => {
    expect(row.on).toEqual({ click: [{ type: 'select', value: `/${i}/ref` }] });
  });

  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(240);
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  render(<ViewTable node={jira.tree} records={jira.records} factory={await loadRecordsTable()} />);

  const grid = within(screen.getByRole('grid'));
  const updated = grid.getByRole('columnheader', { name: /^Updated\b/ });
  const headers = grid.getAllByRole('columnheader');
  const idColumn = headers.indexOf(grid.getByRole('columnheader', { name: /^ID\b/ }));
  const updatedColumn = headers.indexOf(updated);
  const displayed = () => grid.getAllByRole('row').slice(1).map((row) => {
    const cells = within(row).getAllByRole('gridcell');
    return [cells[idColumn]?.textContent, cells[updatedColumn]?.textContent];
  });
  const loadOrder = [['PROJ-101', ''], ['PROJ-102', ''], ['PROJ-103', '']];

  expect(displayed()).toEqual(loadOrder);
  fireEvent.click(updated);
  expect(updated.getAttribute('aria-sort')).toBe('ascending');
  expect(displayed()).toEqual(loadOrder);
  fireEvent.click(updated);
  expect(updated.getAttribute('aria-sort')).toBe('descending');
  expect(displayed()).toEqual(loadOrder);
});

const details = [
  { kind: 'issue', name: 'issue-detail-partial', primary: 'https://github.com/acme/widget/issues/17' },
  { kind: 'pr', name: 'pr-detail-admitted', primary: 'https://github.com/acme/widget/pull/42' },
] as const;

function drawDetail({ kind, name }: typeof details[number]) {
  const { cases, inputs } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../fixtures/starter-kinds.json'), 'utf8',
  )) as { inputs: BindInputs; cases: { name: string; kind: string; records: unknown[] }[] };
  const fixture = cases.find((entry) => entry.name === name && entry.kind === `combine/${kind}-detail`);
  if (fixture === undefined) throw new Error(`No admitted detail fixture ${name}`);
  const { view } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, `../../../../../crates/combined/src/core/kinds/${kind}-detail.json`), 'utf8',
  )) as { view: unknown };
  const send = vi.fn();
  const relatedRef = vi.fn<(gesture: ViewRelatedRefGesture) => void>();
  render(<View view={view} records={fixture.records} nowMs={inputs.now_ms} zone={inputs.zone}
    interaction={{ enabled: () => true, send, relatedRef }} />);
  return { send, relatedRef };
}

it.each(details.flatMap((fixture) => (['Detail', 'Record'] as const).map((section) => ({
  name: `${fixture.kind}/${section.toLowerCase()} links`, fixture, section,
}))))('$name', async ({ fixture, section }) => {
  const { send, relatedRef } = drawDetail(fixture);
  const heading = await screen.findByRole('heading', { name: `${section} links` });
  const links = within(heading.closest('section')!);
  expect(links.getAllByRole('link').map((link) => link.textContent)).toEqual([
    `Open ${section} URL in browser`,
    `Open ${section} Ref {ticket} detail`,
    `Open ${section} both in browser`,
    `Open ${section} both detail`,
  ]);
  const browser = links.getByRole('link', { name: `Open ${section} both in browser` });
  const ref = links.getByRole('link', { name: `Open ${section} both detail` });
  expect(browser.dataset.testid).toBe('view-optional-url');
  expect(ref.dataset.testid).toBe('view-related-ref');
  expect(ref.getAttribute('aria-disabled')).toBeNull();
  expect(browser.tabIndex).toBe(0);
  expect(ref.tabIndex).toBe(0);
  expect(send).not.toHaveBeenCalled();
  expect(relatedRef).not.toHaveBeenCalled();
});

it.each(details)('$kind/primary URL', async (fixture) => {
  const { send, relatedRef } = drawDetail(fixture);
  const primary = await screen.findByRole('link', { name: fixture.primary });
  fireEvent.click(primary);
  expect(send).toHaveBeenCalledExactlyOnceWith({
    kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'open_url', url: fixture.primary }],
  });
  expect(relatedRef).not.toHaveBeenCalled();
});
