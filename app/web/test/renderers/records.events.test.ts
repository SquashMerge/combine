import { afterEach, describe, expect, it } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';

const NOW = Date.parse('2026-12-03T10:16:00Z');

const DESCRIPTOR = { record_type: 'combine/log@1', columns: null, x_axis: null };

const RESULT = {
  type: 'combine/log@1',
  records: [
    { at: '2026-12-03T10:15:03.120Z', level: 'warn', source: 'agent.status', text: 'blocked — Allow Bash?' },
    { at: '2026-12-03T10:15:04.000Z', level: 'info', source: 'layout.changed', text: 'layout revision 4' },
  ],
};

afterEach(() => {
  document.body.replaceChildren();
});

describe('the Events panel result', () => {
  it('draws_as_log_lines_with_no_table_or_chart', async () => {
    const descriptor = parseDescriptor(DESCRIPTOR);
    const records = parseResult(RESULT);
    if (descriptor === null || records === null) throw new Error('bad fixture');
    const outcome = await renderRecords(descriptor, records, { onOpen: () => undefined, nowMs: NOW });
    if (!outcome.ok) throw new Error(outcome.error.message);
    const root = document.createElement('div');
    root.append(outcome.fragment);
    document.body.append(root);

    const lines = root.querySelectorAll('.records-log-line');
    expect(lines).toHaveLength(2);
    const times = [...lines].map((line) => line.querySelector('.records-log-time')?.textContent);
    expect(times).toEqual(['10:15:03', '10:15:04']);
    expect([...lines].map((line) => line.querySelector('.records-state')?.textContent)).toEqual(['warn', 'info']);
    expect([...lines].map((line) => line.querySelector('.records-log-text')?.textContent)).toEqual([
      'blocked — Allow Bash?',
      'layout revision 4',
    ]);
    expect(root.querySelector('table')).toBeNull();
    expect(root.querySelector('svg[data-chart], .records-chart')).toBeNull();
  });
});
