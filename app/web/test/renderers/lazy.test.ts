import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { beforeEach, describe, expect, it } from 'vitest';
import { RECORDS_THROUGH_DATA_PANEL, renderRecords, renderSource } from '../../src/renderers/lazy';
import { stubCanvas } from '../support/canvas';

const classSource = readFileSync(
  join(resolve(import.meta.dirname, '../fixtures/renderers'), 'render-class.mmd'),
  'utf8',
);

beforeEach(() => {
  stubCanvas();
});

describe('renderSource', () => {
  it('renders a mermaid source', async () => {
    const outcome = await renderSource('mermaid', classSource);
    expect(outcome.ok).toBe(true);
  });

  it('renders a markdown source', async () => {
    const outcome = await renderSource('markdown', '# x');
    expect(outcome.ok).toBe(true);
  });

  it('refuses a records source: those panels draw through the data panel', async () => {
    const outcome = await renderSource('records', '[]');
    expect(outcome).toEqual({
      ok: false,
      error: { message: 'records panels draw through the data panel' },
    });
    expect(RECORDS_THROUGH_DATA_PANEL).toBe('records panels draw through the data panel');
  });

  it('draws no web page', async () => {
    const outcome = await renderSource('web', '<h1>x</h1>');
    expect(outcome).toEqual({ ok: false, error: { message: "This window can't show web pages." } });
  });
});

describe('renderRecords', () => {
  it('loads the records renderer and draws a result', async () => {
    const outcome = await renderRecords(
      { recordType: 'combine/log@1', columns: null, xAxis: null },
      { records: [{ at: '2026-12-01T09:00:00Z', text: 'hi' }], errors: [], asOf: null },
      { onOpen: () => undefined, nowMs: 0 },
    );
    expect(outcome.ok).toBe(true);
  });
});
