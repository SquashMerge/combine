import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';

const NOW = Date.parse('2026-12-01T12:00:00Z');

/** Draws records into the document, as the data panel does, and returns the mount point. */
async function draw(
  descriptor: unknown,
  result: unknown,
  onOpen: (url: string) => void = () => undefined,
): Promise<HTMLElement> {
  const parsed = parseDescriptor(descriptor);
  const records = parseResult(result);
  if (parsed === null || records === null) throw new Error('bad fixture');
  const outcome = await renderRecords(parsed, records, { onOpen, nowMs: NOW });
  if (!outcome.ok) throw new Error(outcome.error.message);
  const mount = document.createElement('div');
  mount.append(outcome.fragment);
  document.body.append(mount);
  return mount;
}

const ROW_DESCRIPTOR = {
  record_type: 'combine/row@1',
  columns: [
    { id: 'name', label: 'Name', type: 'text' },
    { id: 'n', label: 'N', type: 'number' },
    { id: 'seen', label: 'Seen', type: 'time' },
  ],
};

function rowRecord(i: number, url?: string): Record<string, unknown> {
  return {
    key: `k${i}`,
    ...(url === undefined ? {} : { url }),
    cells: { name: `item ${i}`, n: i, seen: '2026-12-01T11:00:00Z' },
  };
}

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

const rows = (root: Element) => [...root.querySelectorAll('[role="row"][data-position]')];
const names = (root: Element) =>
  rows(root).map((row) => row.querySelector('[role="gridcell"]')?.textContent);
const header = (root: Element, label: string) =>
  [...root.querySelectorAll<HTMLElement>('[role="columnheader"]')].find((h) =>
    h.firstElementChild?.textContent === label,
  ) as HTMLElement;
const key = (target: Element, init: KeyboardEventInit) =>
  target.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }));

function result(...records: Record<string, unknown>[]) {
  return { type: 'combine/row@1', records };
}

function sized(root: Element, height: number): void {
  const scroller = root.querySelector('.records-scroller') as HTMLElement;
  Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: height });
}

describe('the table', () => {
  it('draws a grid with its columns, rows and relative times', async () => {
    const root = await draw(ROW_DESCRIPTOR, result(rowRecord(1), rowRecord(2)));
    const grid = root.querySelector('[role="grid"]') as HTMLElement;
    expect(grid.getAttribute('aria-colcount')).toBe('3');
    expect([...root.querySelectorAll('[role="columnheader"]')].map((h) => h.textContent)).toEqual([
      'Name',
      'N',
      'Seen',
    ]);
    expect(names(root)).toEqual(['item 1', 'item 2']);
    const time = rows(root)[0]?.querySelectorAll('[role="gridcell"]')[2] as HTMLElement;
    expect(time.textContent).toBe('1 h ago');
    expect(time.title).toBe('2026-12-01T11:00:00Z');
    expect(NOW).toBeGreaterThan(0);
  });

  it('sorts ascending, then descending, then back to the original order', async () => {
    const root = await draw(ROW_DESCRIPTOR, result(rowRecord(2), rowRecord(10), rowRecord(1)));
    const n = header(root, 'N');
    n.click();
    expect(names(root)).toEqual(['item 1', 'item 2', 'item 10']);
    expect(n.getAttribute('aria-sort')).toBe('ascending');
    n.click();
    expect(names(root)).toEqual(['item 10', 'item 2', 'item 1']);
    expect(n.getAttribute('aria-sort')).toBe('descending');
    key(n, { key: 'Enter' });
    expect(names(root)).toEqual(['item 2', 'item 10', 'item 1']);
    expect(n.getAttribute('aria-sort')).toBe('none');
  });

  it('sorts issues without updated_at last, in load order, in both directions', async () => {
    const issue = (id: string, updatedAt?: string) => ({
      ref: { backend: 'jira', site: 'acme.atlassian.net', scope: 'PROJ', id },
      title: `Work item ${id}`,
      state: 'Open',
      native_state: 'To Do',
      url: `https://acme.atlassian.net/browse/${id}`,
      assignees: [],
      labels: [],
      ...(updatedAt === undefined ? {} : { updated_at: updatedAt }),
    });
    const root = await draw(
      { record_type: 'combine/issue@1' },
      {
        type: 'combine/issue@1',
        records: [
          issue('PROJ-18'),
          issue('PROJ-17', '2026-12-01T11:00:00Z'),
          issue('PROJ-19'),
          issue('PROJ-20', '2026-12-01T11:30:00Z'),
        ],
      },
    );
    const updatedCell = (row: Element) => row.querySelectorAll('[role="gridcell"]')[4]?.textContent;
    expect(rows(root).map(updatedCell)).toEqual(['', '1 h ago', '', '30 min ago']);

    const updated = header(root, 'Updated');
    updated.click();
    expect(updated.getAttribute('aria-sort')).toBe('ascending');
    expect(names(root)).toEqual(['PROJ-17', 'PROJ-20', 'PROJ-18', 'PROJ-19']);
    updated.click();
    expect(updated.getAttribute('aria-sort')).toBe('descending');
    expect(names(root)).toEqual(['PROJ-20', 'PROJ-17', 'PROJ-18', 'PROJ-19']);
  });

  it('sorts a number column as numbers and sorting another column resets the first', async () => {
    const root = await draw(ROW_DESCRIPTOR, result(rowRecord(2), rowRecord(10), rowRecord(1)));
    header(root, 'N').click();
    header(root, 'Name').click();
    expect(header(root, 'N').getAttribute('aria-sort')).toBe('none');
    expect(names(root)).toEqual(['item 1', 'item 2', 'item 10']);
  });

  it('filters by a case-insensitive substring of the displayed text', async () => {
    const root = await draw(ROW_DESCRIPTOR, result(rowRecord(1), rowRecord(2), rowRecord(3)));
    const filter = root.querySelector('input') as HTMLInputElement;
    filter.value = 'ITEM 2';
    filter.dispatchEvent(new Event('input', { bubbles: true }));
    expect(names(root)).toEqual(['item 2']);
    expect(root.querySelector('.records-count')?.textContent).toBe('1 of 3 rows');
    filter.value = '1 h ago';
    filter.dispatchEvent(new Event('input', { bubbles: true }));
    expect(rows(root)).toHaveLength(3);
    filter.value = 'nothing';
    filter.dispatchEvent(new Event('input', { bubbles: true }));
    expect(rows(root)).toHaveLength(0);
    expect(root.querySelector<HTMLElement>('.records-empty')?.textContent).toBe('No matching rows');
  });

  it('says so when there are no records', async () => {
    const root = await draw(ROW_DESCRIPTOR, result());
    expect(root.querySelector('.records-empty')?.textContent).toBe('No records');
  });

  it('a_row_click_or_enter_opens_its_url_and_a_row_without_one_is_inert', async () => {
    const onOpen = vi.fn();
    const root = await draw(
      ROW_DESCRIPTOR,
      result(rowRecord(1, 'https://example.com/1'), rowRecord(2), rowRecord(3, 'javascript:alert(1)')),
      onOpen,
    );
    (rows(root)[0] as HTMLElement).click();
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(onOpen).toHaveBeenLastCalledWith('https://example.com/1');
    (rows(root)[1] as HTMLElement).click();
    (rows(root)[2] as HTMLElement).click();
    key(rows(root)[2] as HTMLElement, { key: 'Enter' });
    expect(onOpen).toHaveBeenCalledTimes(1);
    key(rows(root)[2] as HTMLElement, { key: 'Home' });
    key(rows(root)[0] as HTMLElement, { key: 'Enter' });
    expect(onOpen).toHaveBeenCalledTimes(2);
  });

  it('keeps one tab stop that moves with the arrow keys, Home, End and the page keys', async () => {
    const root = await draw(ROW_DESCRIPTOR, result(...Array.from({ length: 30 }, (_, i) => rowRecord(i))));
    const stops = () =>
      rows(root).flatMap((row) => (row.getAttribute('tabindex') === '0' ? [row.getAttribute('data-position')] : []));
    expect(stops()).toEqual(['0']);
    const press = (init: KeyboardEventInit) => key(document.activeElement ?? rows(root)[0]!, init);
    (rows(root)[0] as HTMLElement).focus();
    press({ key: 'ArrowDown' });
    expect(stops()).toEqual(['1']);
    expect(document.activeElement?.getAttribute('data-position')).toBe('1');
    press({ key: 'ArrowUp' });
    press({ key: 'ArrowUp' });
    expect(stops()).toEqual(['0']);
    press({ key: 'End' });
    expect(stops()).toEqual(['29']);
    press({ key: 'Home' });
    expect(stops()).toEqual(['0']);
    press({ key: 'PageDown' });
    expect(stops()).toEqual(['10']);
    press({ key: 'PageUp' });
    expect(stops()).toEqual(['0']);
  });

  it('copies the focused row tab-separated with Cmd or Ctrl+C', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    const root = await draw(ROW_DESCRIPTOR, result(rowRecord(1), rowRecord(2)));
    key(rows(root)[1] as HTMLElement, { key: 'ArrowDown' });
    key(rows(root)[1] as HTMLElement, { key: 'c', metaKey: true });
    expect(writeText).toHaveBeenLastCalledWith('item 2\t2\t1 h ago');
    key(rows(root)[1] as HTMLElement, { key: 'C', ctrlKey: true });
    expect(writeText).toHaveBeenCalledTimes(2);
    key(rows(root)[1] as HTMLElement, { key: 'c' });
    expect(writeText).toHaveBeenCalledTimes(2);
  });

  it('draws only the first 40 rows while it has no height', async () => {
    const root = await draw(ROW_DESCRIPTOR, result(...Array.from({ length: 200 }, (_, i) => rowRecord(i))));
    expect(rows(root)).toHaveLength(40);
    expect((root.querySelector('.records-body') as HTMLElement).style.height).toBe(`${200 * 28}px`);
  });

  it('draws the visible rows plus 10 either side, at 28 px each, as it scrolls', async () => {
    const root = await draw(ROW_DESCRIPTOR, result(...Array.from({ length: 500 }, (_, i) => rowRecord(i))));
    sized(root, 280);
    const scroller = root.querySelector('.records-scroller') as HTMLElement;
    scroller.scrollTop = 28 * 100;
    scroller.dispatchEvent(new Event('scroll'));
    const all = rows(root).map((row) => Number(row.getAttribute('data-position')));
    // The active row stays drawn, so the grid keeps its one tab stop.
    expect(all[0]).toBe(0);
    const positions = all.slice(1);
    expect(positions[0]).toBe(90);
    expect(positions.at(-1)).toBe(119);
    expect(positions).toHaveLength(30);
    expect((rows(root)[1] as HTMLElement).style.top).toBe(`${90 * 28}px`);
  });

  it('draws a pull request with glyph, word and detail, and never as markup', async () => {
    const root = await draw(
      { record_type: 'combine/pull_request@1' },
      {
        type: 'combine/pull_request@1',
        records: [
          {
            ref: { id: '9' },
            title: '<img src=x onerror=alert(1)>',
            state: 'Merged',
            author: 'ana',
            checks: { state: 'Failing', total: 5, failed: 2 },
            review: { state: 'ReviewRequired' },
            updated_at: '2026-12-01T11:59:30Z',
          },
        ],
      },
    );
    const cells = [...rows(root)[0]!.querySelectorAll('[role="gridcell"]')];
    expect(cells[1]?.textContent).toBe('<img src=x onerror=alert(1)>');
    expect(root.querySelector('img')).toBeNull();
    const checks = cells[4]?.querySelector('.records-state') as HTMLElement;
    expect(checks.classList.contains('records-tone-danger')).toBe(true);
    expect(checks.querySelector('svg')?.getAttribute('data-glyph')).toBe('cross');
    expect(checks.textContent).toBe('Failing2/5');
    expect(cells[5]?.textContent).toBe('Review required');
    expect(cells[6]?.textContent).toBe('just now');
  });
});
