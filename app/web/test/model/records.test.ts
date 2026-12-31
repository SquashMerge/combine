import { describe, expect, it } from 'vitest';
import {
  agoText,
  chartData,
  displayCell,
  isStale,
  logLine,
  parseDescriptor,
  parseResult,
  partialNotice,
  showingFirst,
  STALE_GRACE_MIN_MS,
  stateCell,
  tableColumns,
  tableRow,
  updatedAgo,
  viewKind,
  type RecordsDescriptor,
} from '../../src/model/records';

const descriptor = (recordType: string, extra: Partial<RecordsDescriptor> = {}): RecordsDescriptor => ({
  recordType,
  columns: null,
  xAxis: null,
  ...extra,
});

describe('parseDescriptor', () => {
  it('reads the record type, columns and x axis', () => {
    expect(
      parseDescriptor({
        record_type: 'combine/row@1',
        columns: [
          { id: 'a', label: 'A', type: 'number' },
          { id: 'b', label: '', type: 'weird' },
          { label: 'no id' },
        ],
        x_axis: null,
      }),
    ).toEqual({
      recordType: 'combine/row@1',
      columns: [
        { id: 'a', label: 'A', kind: 'number' },
        { id: 'b', label: 'b', kind: 'text' },
      ],
      xAxis: null,
    });
    expect(parseDescriptor({ record_type: 'combine/series@1', x_axis: 'time' })?.xAxis).toBe('time');
  });

  it.each([
    { record_type: 'combine/issue_detail@1' },
    { record_type: 'combine/pull_request_detail@1' },
    { record_type: 'combine/diff@1' },
    { record_type: 'example/custom_record@7' },
  ])('preserves $record_type even without a default view', (wire) => {
    const parsed = parseDescriptor(wire);
    if (parsed === null) throw new Error('descriptor was refused');
    expect(parsed.recordType).toBe(wire.record_type);
    expect(viewKind(parsed.recordType)).toBeNull();
  });

  it.each([null, 'x', [], {}, { record_type: 3 }])('refuses %j', (value) => {
    expect(parseDescriptor(value)).toBeNull();
  });
});

describe('parseResult', () => {
  it('reads a bare array', () => {
    expect(parseResult([{ a: 1 }, 'x', null])).toEqual({
      records: [{ a: 1 }],
      errors: [],
      outcome: 'ok',
      asOf: null,
      envelopeBytes: '{"type":"combine/log@1","records":[]}'.length,
    });
  });

  it('reads an envelope with errors and as_of', () => {
    const result = parseResult({
      type: 'combine/row@1',
      records: [{ key: 'k' }],
      as_of: '2026-12-01T09:00:00.000Z',
      errors: [{ source: 'jira', code: 'rate_limited', message: 'm' }, 7],
    });
    expect(result).toEqual({
      records: [{ key: 'k' }],
      outcome: 'partial',
      errors: [{ source: 'jira', code: 'rate_limited', message: 'm' }],
      asOf: Date.parse('2026-12-01T09:00:00.000Z'),
      // What the daemon's result text holds besides the records, as its log retention counts it.
      envelopeBytes:
        '{"type":"combine/log@1","records":[],"as_of":"2026-12-01T09:00:00.000Z",'.length +
        '"errors":[{"source":"jira","code":"rate_limited","message":"m"},7]}'.length,
    });
  });

  it('keeps no as_of that does not parse, and refuses what is neither shape', () => {
    expect(parseResult({ records: [], as_of: 'soon' })?.asOf).toBeNull();
    expect(parseResult({ type: 'x' })).toBeNull();
    expect(parseResult('text')).toBeNull();
    expect(parseResult(null)).toBeNull();
  });
});

describe('viewKind', () => {
  it.each([
    ['combine/row@1', 'table'],
    ['combine/issue@1', 'table'],
    ['combine/pull_request@1', 'table'],
    ['combine/check@1', 'table'],
    ['combine/log@1', 'log'],
    ['combine/series@1', 'chart'],
  ])('%s is %s', (type, kind) => {
    expect(viewKind(type)).toBe(kind);
  });
});

describe('tableColumns', () => {
  const labels = (d: RecordsDescriptor, records: Record<string, unknown>[] = []) =>
    tableColumns(d, records).map((c) => c.label);

  it('takes a row type columns from the descriptor, in order', () => {
    const columns = [
      { id: 'b', label: 'B', kind: 'text' as const },
      { id: 'a', label: 'A', kind: 'number' as const },
    ];
    expect(tableColumns(descriptor('combine/row@1', { columns }), [])).toEqual(columns);
  });

  it('has the issue columns, and Linked only when a record has links', () => {
    const d = descriptor('combine/issue@1');
    expect(labels(d)).toEqual(['ID', 'Title', 'State', 'Assignees', 'Updated']);
    expect(labels(d, [{ links: [{ label: 'x' }] }])).toEqual([
      'ID',
      'Title',
      'State',
      'Assignees',
      'Updated',
      'Linked',
    ]);
    expect(labels(d, [{ links: [] }])).not.toContain('Linked');
  });

  it('has the pull request and check columns', () => {
    expect(labels(descriptor('combine/pull_request@1'))).toEqual([
      'Number',
      'Title',
      'State',
      'Author',
      'Checks',
      'Review',
      'Updated',
    ]);
    expect(labels(descriptor('combine/pull_request@1'), [{ links: [{}] }]).at(-1)).toBe('Linked');
    expect(labels(descriptor('combine/check@1'))).toEqual(['Name', 'State', 'Subject', 'Finished']);
  });
});

describe('tableRow', () => {
  const texts = (d: RecordsDescriptor, record: Record<string, unknown>, all = [record]) =>
    tableRow(d, tableColumns(d, all), record).cells.map((c) => c.text);

  it('draws an issue', () => {
    const record = {
      ref: { id: '145' },
      title: 'Fix it',
      state: 'InProgress',
      assignees: ['ana', 'li'],
      updated_at: '2026-12-01T09:00:00Z',
      url: 'https://example.com/145',
      links: [{ label: 'PROJ-45', type: 'issue', state: 'InProgress' }, { label: 'x' }],
    };
    const d = descriptor('combine/issue@1');
    const row = tableRow(d, tableColumns(d, [record]), record);
    expect(row.cells.map((c) => c.text)).toEqual([
      '145',
      'Fix it',
      'In progress',
      'ana, li',
      '2026-12-01T09:00:00Z',
      'PROJ-45 · In progress; x',
    ]);
    expect(row.cells[2]?.state).toEqual({ shape: 'half-ring', word: 'In progress', tone: 'neutral' });
    expect(row.cells[4]?.time).toBe(Date.parse('2026-12-01T09:00:00Z'));
    expect(row.url).toBe('https://example.com/145');
  });

  it('draws a pull request with checks as state plus failed over total', () => {
    const record = {
      ref: { id: '9' },
      title: 'T',
      state: 'Draft',
      author: 'ana',
      checks: { state: 'Failing', total: 5, failed: 2 },
      review: { state: 'ChangesRequested' },
      updated_at: 'bad',
    };
    const d = descriptor('combine/pull_request@1');
    const row = tableRow(d, tableColumns(d, [record]), record);
    expect(row.cells.map((c) => c.text)).toEqual(['9', 'T', 'Draft', 'ana', 'Failing 2/5', 'Changes requested', 'bad']);
    expect(row.cells[4]?.state?.shape).toBe('cross');
    expect(row.cells[4]?.detail).toBe('2/5');
    expect(row.cells[6]?.time).toBeNull();
    expect(row.url).toBeNull();
  });

  it('leaves absent checks and review empty', () => {
    expect(texts(descriptor('combine/pull_request@1'), { ref: { id: '1' } })).toEqual([
      '1', '', '', '', '', '', '',
    ]);
  });

  it('draws a check with its subject', () => {
    expect(
      texts(descriptor('combine/check@1'), {
        name: 'ci',
        state: 'Passed',
        subject: { type: 'pull_request', ref: { id: '9' } },
        finished_at: 'x',
      }),
    ).toEqual(['ci', 'Passed', 'pull_request 9', 'x']);
  });

  it('draws a row from its cells by column id, and opens only an http(s) url', () => {
    const d = descriptor('combine/row@1', {
      columns: [
        { id: 'service', label: 'Service', kind: 'text' },
        { id: 'owners', label: 'Owners', kind: 'tags' },
        { id: 'status', label: 'Status', kind: 'state' },
        { id: 'p95', label: 'p95', kind: 'number' },
        { id: 'missing', label: 'M', kind: 'text' },
      ],
    });
    const row = tableRow(d, d.columns ?? [], {
      key: 'k',
      url: 'javascript:alert(1)',
      cells: { service: 'api', owners: ['ana', 'li'], status: 'Degraded', p95: 182 },
    });
    expect(row.cells.map((c) => c.text)).toEqual(['api', 'ana, li', 'Degraded', '182', '']);
    expect(row.cells[2]?.state).toEqual({ shape: 'ring', word: 'Degraded', tone: 'neutral' });
    expect(row.url).toBeNull();
  });
});

describe('stateCell', () => {
  it.each([
    ['issue', 'Open', 'ring', 'Open', 'neutral'],
    ['issue', 'InProgress', 'half-ring', 'In progress', 'neutral'],
    ['issue', 'Closed', 'check', 'Closed', 'muted'],
    ['pull_request', 'Open', 'ring', 'Open', 'neutral'],
    ['pull_request', 'Draft', 'dashed-ring', 'Draft', 'muted'],
    ['pull_request', 'Merged', 'check', 'Merged', 'success'],
    ['pull_request', 'Closed', 'square', 'Closed', 'muted'],
    ['checks', 'Passing', 'check', 'Passing', 'success'],
    ['checks', 'Failing', 'cross', 'Failing', 'danger'],
    ['checks', 'Pending', 'half-ring', 'Pending', 'amber'],
    ['checks', 'None', 'dashed-ring', 'None', 'muted'],
    ['review', 'Approved', 'check', 'Approved', 'success'],
    ['review', 'ChangesRequested', 'bang', 'Changes requested', 'danger'],
    ['review', 'ReviewRequired', 'ring', 'Review required', 'amber'],
    ['review', 'None', 'dashed-ring', 'None', 'muted'],
    ['check', 'Queued', 'ring', 'Queued', 'neutral'],
    ['check', 'Running', 'half-ring', 'Running', 'amber'],
    ['check', 'Passed', 'check', 'Passed', 'success'],
    ['check', 'Failed', 'cross', 'Failed', 'danger'],
    ['check', 'Cancelled', 'square', 'Cancelled', 'muted'],
    ['check', 'Skipped', 'dashed-ring', 'Skipped', 'muted'],
    ['level', 'error', 'cross', 'error', 'danger'],
    ['level', 'warn', 'bang', 'warn', 'amber'],
    ['level', 'info', 'ring', 'info', 'neutral'],
    ['level', 'debug', 'dashed-ring', 'debug', 'muted'],
    ['row', 'Degraded', 'ring', 'Degraded', 'neutral'],
  ] as const)('%s %s', (kind, word, shape, shown, tone) => {
    expect(stateCell(kind, word)).toEqual({ shape, word: shown, tone });
  });

  it('draws a word it does not know as a ring', () => {
    expect(stateCell('issue', 'Weird')).toEqual({ shape: 'ring', word: 'Weird', tone: 'neutral' });
  });
});

describe('displayCell', () => {
  it('replaces controls and bidi marks with spaces and cuts nothing', () => {
    const long = 'x'.repeat(5000);
    expect(displayCell(long)).toBe(long);
    expect(displayCell('a\u0000b\u001fc\u007fd\u009fe')).toBe('a b c d e');
    expect(displayCell('a؜b‎c‏d‪e‮f⁦g⁩h')).toBe('a b c d e f g h');
    expect(displayCell('plain ünïcode 日本')).toBe('plain ünïcode 日本');
    expect(displayCell('‮evil')).toBe(' evil');
  });
});

describe('time words', () => {
  const now = Date.parse('2026-12-01T12:00:00Z');
  const at = (ms: number) => now - ms;

  it('says just now under a minute, including a future time', () => {
    expect(updatedAgo(at(0), now)).toBe('updated just now');
    expect(updatedAgo(at(59_999), now)).toBe('updated just now');
    expect(updatedAgo(at(-3_600_000), now)).toBe('updated just now');
  });

  it('counts minutes, hours under 48 and then days', () => {
    expect(updatedAgo(at(60_000), now)).toBe('updated 1 min ago');
    expect(updatedAgo(at(59 * 60_000), now)).toBe('updated 59 min ago');
    expect(updatedAgo(at(3_600_000), now)).toBe('updated 1 h ago');
    expect(updatedAgo(at(47 * 3_600_000), now)).toBe('updated 47 h ago');
    expect(updatedAgo(at(48 * 3_600_000), now)).toBe('updated 2 d ago');
    expect(updatedAgo(at(100 * 3_600_000), now)).toBe('updated 4 d ago');
    expect(agoText(at(120_000), now)).toBe('2 min ago');
  });
});

describe('isStale', () => {
  it('is stale when the last run failed', () => {
    expect(isStale('failed', null, 0, 0)).toBe(true);
  });

  it('is not stale when its interval comes round: the next run, its pull and draw have a grace', () => {
    expect(isStale('current', 60, 1_000, 61_000)).toBe(false);
    expect(isStale('current', 60, 1_000, 90_999)).toBe(false);
    expect(isStale('current', null, 0, 10_000_000)).toBe(false);
  });

  it('is stale at the interval plus half of it, at least 30 s, after the run finished', () => {
    // 60 s: 60 + 30.
    expect(isStale('current', 60, 1_000, 91_000)).toBe(true);
    // 10 s: 10 + 30, the least grace.
    expect(isStale('current', 10, 1_000, 40_999)).toBe(false);
    expect(isStale('current', 10, 1_000, 41_000)).toBe(true);
    // 600 s: 600 + 300.
    expect(isStale('current', 600, 1_000, 900_999)).toBe(false);
    expect(isStale('current', 600, 1_000, 901_000)).toBe(true);
    expect(STALE_GRACE_MIN_MS).toBe(30_000);
  });
});

describe('partialNotice', () => {
  const error = (source: string, code = 'source_failed') => ({ source, code, message: 'm' });

  it('is null with no errors', () => {
    expect(partialNotice([])).toBeNull();
  });

  it('names each failed source once', () => {
    expect(partialNotice([error('jira', 'rate_limited'), error('gh'), error('jira', 'rate_limited')])).toBe(
      'Some sources failed: jira (rate_limited), gh (source_failed). m',
    );
  });

  it("adds the first error's message as one plain line of at most 256 characters", () => {
    const say = (message: string) => partialNotice([{ ...error('gh'), message }, error('jira')])!;
    const head = 'Some sources failed: gh (source_failed), jira (source_failed).';
    expect(say('Run\n\tthis \u202enow\u0007 ')).toBe(`${head} Run this now`);
    expect(say(' \n ')).toBe(head);
    expect(say('é'.repeat(256))).toBe(`${head} ${'é'.repeat(256)}`);
    expect(say('😀'.repeat(257))).toBe(`${head} ${'😀'.repeat(255)}…`);
  });

  it('shows five and counts the rest', () => {
    const errors = ['a', 'b', 'c', 'd', 'e', 'f', 'g'].map((s) => error(s));
    expect(partialNotice(errors)).toBe(
      'Some sources failed: a (source_failed), b (source_failed), c (source_failed), d (source_failed), e (source_failed), and 2 more. m',
    );
    expect(partialNotice(errors.slice(0, 5))).not.toContain('more');
  });
});

describe('showingFirst', () => {
  it('groups digits', () => {
    expect(showingFirst(1000)).toBe('Showing the first 1,000 records.');
  });
});

describe('logLine', () => {
  it('takes the time in the zone, and keeps the one given', () => {
    expect(logLine({ at: '2026-12-01T09:08:07.123+05:30', text: 't', level: 'warn' }, () => -300)).toEqual({
      at: '2026-12-01T09:08:07.123+05:30',
      day: '2026-11-30',
      time: '22:38:07',
      title: '2026-11-30 22:38:07.123 UTC-05:00, given as 2026-12-01T09:08:07.123+05:30',
      level: { shape: 'bang', word: 'warn', tone: 'amber' },
      text: 't',
    });
  });

  it('keeps an at it cannot read, and a missing level', () => {
    expect(logLine({ at: 'yesterday', text: 'a\u0007b' }, () => -300)).toEqual({
      at: 'yesterday',
      day: null,
      time: 'yesterday',
      title: 'yesterday',
      level: null,
      text: 'a b',
    });
  });
});

describe('chartData', () => {
  it('groups points by series in first-seen order and drops those off the axis', () => {
    const data = chartData('time', [
      { series: 'b', x: '2026-12-01T00:00:00Z', y: 2, unit: 'ms' },
      { series: 'a', x: '2026-12-01T01:00:00Z', y: 1 },
      { series: 'b', x: 'not a time', y: 3 },
      { series: 'b', x: '2026-12-01T02:00:00Z', y: 'nan' },
    ]);
    expect(data.series.map((s) => [s.name, s.unit, s.points.length])).toEqual([
      ['b', 'ms', 1],
      ['a', '', 1],
    ]);
  });

  it('lists categories in first-seen order', () => {
    const data = chartData('category', [
      { series: 's', x: 'z', y: 1 },
      { series: 's', x: 'a', y: 2 },
      { series: 't', x: 'z', y: 3 },
    ]);
    expect(data.categories).toEqual(['z', 'a']);
  });
});
