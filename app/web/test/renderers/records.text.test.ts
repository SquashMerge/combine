import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';
import { drawCharts, sizeCharts } from '../support/chartSize';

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

afterEach(() => {
  document.body.replaceChildren();
});

const EVIL = '<img src=x onerror=alert(1)><script>alert(2)</script><a href="javascript:alert(3)">x</a>';

/** Every element a renderer made, so markup would show up as more than the structure it drew. */
const tags = (root: Element) => new Set([...root.querySelectorAll('*')].map((node) => node.localName));

describe('record text is drawn as text', () => {
  it('draws a table of hostile cells as text', async () => {
    const root = await draw(ROW_DESCRIPTOR, {
      records: [{ key: 'k', url: 'javascript:alert(1)', cells: { name: EVIL, n: EVIL, seen: EVIL } }],
    });
    for (const cell of root.querySelectorAll('[role="gridcell"]')) {
      expect(cell.children).toHaveLength(0);
      expect(cell.textContent).toBe(EVIL);
    }
    expect(tags(root)).not.toContain('img');
    expect(tags(root)).not.toContain('script');
    expect(tags(root)).not.toContain('a');
    expect(root.querySelector('[href], [onerror]')).toBeNull();
  });

  it('draws hostile issue titles, links and column labels as text', async () => {
    const root = await draw(
      {
        record_type: 'combine/row@1',
        columns: [{ id: 'x', label: EVIL, type: 'text' }],
      },
      { records: [{ key: 'k', cells: { x: 'v' } }] },
    );
    expect(root.querySelector('[role="columnheader"] span')?.textContent).toBe(EVIL);
    expect(root.querySelector('img, script, a')).toBeNull();
    const issue = await draw(
      { record_type: 'combine/issue@1' },
      { records: [{ ref: { id: EVIL }, title: EVIL, state: EVIL, assignees: [EVIL], links: [{ label: EVIL, state: EVIL }] }] },
    );
    expect(issue.querySelector('img, script, a')).toBeNull();
    expect(issue.textContent).toContain(EVIL);
  });

  it('draws hostile log lines and series names as text', async () => {
    const log = await draw({ record_type: 'combine/log@1' }, [{ at: EVIL, level: EVIL, text: EVIL }]);
    expect(log.querySelector('img, script, a')).toBeNull();
    expect(log.querySelector('.records-log-text')?.textContent).toBe(EVIL);
    sizeCharts();
    const chart = await draw({ record_type: 'combine/series@1', x_axis: 'category' }, [
      { series: EVIL, x: EVIL, y: 1, unit: EVIL },
    ]);
    drawCharts();
    vi.unstubAllGlobals();
    expect(chart.querySelector('img, script, a')).toBeNull();
    expect(chart.querySelector('foreignObject')).toBeNull();
    expect(chart.querySelector('.records-legend-name')?.textContent).toBe(`${EVIL} (${EVIL})`);
  });

  it('replaces control and bidi characters in what it draws, and cuts nothing', async () => {
    const long = 'y'.repeat(3000);
    const root = await draw(ROW_DESCRIPTOR, {
      records: [{ key: 'k', cells: { name: `a‮b\u0000c${long}`, n: 1, seen: 'x' } }],
    });
    expect(root.querySelector('[role="gridcell"]')?.textContent).toBe(`a b c${long}`);
  });

  it('never writes markup: no innerHTML and no insertAdjacentHTML', async () => {
    const innerHTML = vi.spyOn(Element.prototype, 'innerHTML', 'set');
    const adjacent = vi.spyOn(Element.prototype, 'insertAdjacentHTML');
    await draw(ROW_DESCRIPTOR, { records: [{ key: 'k', cells: { name: EVIL, n: 1, seen: 'x' } }] });
    await draw({ record_type: 'combine/log@1' }, [{ at: EVIL, text: EVIL }]);
    await draw({ record_type: 'combine/series@1', x_axis: 'time' }, [
      { series: EVIL, x: '2026-12-01T00:00:00Z', y: 1 },
    ]);
    expect(innerHTML).not.toHaveBeenCalled();
    expect(adjacent).not.toHaveBeenCalled();
    innerHTML.mockRestore();
    adjacent.mockRestore();
  });

  it.each([
    { record_type: 'combine/issue_detail@1' },
    { record_type: 'combine/pull_request_detail@1' },
    { record_type: 'combine/diff@1' },
    { record_type: 'example/custom_record@7' },
  ])('reports that $record_type has no view rather than drawing it', async (wire) => {
    const descriptor = parseDescriptor(wire);
    const result = parseResult([]);
    if (descriptor === null || result === null) throw new Error('bad fixture');
    const outcome = await renderRecords(descriptor, result, { onOpen: () => undefined, nowMs: 0 });
    expect(outcome).toEqual({
      ok: false,
      error: { message: `Records of type ${wire.record_type} can't be drawn.` },
    });
  });
});
