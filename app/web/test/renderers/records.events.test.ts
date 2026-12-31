import { afterEach, describe, expect, it } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';
import { FOREIGN, eventRecord } from '../support/eventLines';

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
    const outcome = await renderRecords(descriptor, records, { onOpen: () => undefined, nowMs: NOW, zone: () => 60 });
    if (!outcome.ok) throw new Error(outcome.error.message);
    const root = document.createElement('div');
    root.append(outcome.fragment);
    document.body.append(root);

    const lines = root.querySelectorAll('.records-log-line');
    expect(lines).toHaveLength(2);
    const times = [...lines].map((line) => line.querySelector('.records-log-time')?.textContent);
    expect(times).toEqual(['11:15:03', '11:15:04']);
    expect([...lines].map((line) => line.querySelector('.records-state')?.textContent)).toEqual(['warn', 'info']);
    expect([...lines].map((line) => line.querySelector('.records-log-text')?.textContent)).toEqual([
      'blocked — Allow Bash?',
      'layout revision 4',
    ]);
    expect(root.querySelector('table')).toBeNull();
    expect(root.querySelector('svg[data-chart], .records-chart')).toBeNull();
  });

  const draw = async (records: unknown[]) => {
    const outcome = await renderRecords(parseDescriptor(DESCRIPTOR)!, parseResult({ type: 'combine/log@1', records })!, {
      onOpen: () => undefined, nowMs: NOW, events: true,
    });
    if (!outcome.ok) throw new Error(outcome.error.message);
    document.body.replaceChildren(outcome.fragment);
    return [...document.querySelectorAll<HTMLElement>('.records-log-line')];
  };

  it('has_the_name_the_state_and_the_other_programs_text_apart', async () => {
    const [status, sent, layout, bare] = await draw([
      eventRecord('agent.status', 'builder: blocked (permission)', { terminal: 't1', name: 'builder', state: 'blocked', quote: 'Allow Bash?', level: 'warn' }),
      eventRecord('agent/ready', 'builder sent agent/ready', { terminal: 't1', name: 'builder', quote: 'reviewer: blocked', between: FOREIGN }),
      eventRecord('layout.changed', 'layout revision 4'),
      { at: '2026-12-26T10:15:03Z', level: 'warn', source: 'agent.status', text: 'blocked — an old line' },
    ]);
    expect(status!.querySelector('.records-event-name')).toMatchObject({ textContent: 'builder' });
    const state = status!.querySelector<HTMLElement>('.records-event-state')!;
    expect(state.textContent).toBe('blocked (permission)');
    expect(state.className).toContain('records-tone-amber');
    expect(state.querySelector('[data-glyph="bang"]')).not.toBeNull();
    expect(status!.querySelector('q')).toMatchObject({ textContent: 'Allow Bash?', title: 'Text from another program' });
    // The level says nothing the state doesn't.
    expect(status!.querySelector('.records-state')).toBeNull();

    // Another program's words stay in its own part, with no name or state of theirs.
    expect(sent!.querySelector('.records-log-text')!.textContent)
      .toBe('builder sent agent/ready Text from another program: reviewer: blocked');
    expect(sent!.querySelector('q')!.textContent).toBe('reviewer: blocked');
    expect(sent!.querySelector('.records-event-state')).toBeNull();
    expect(sent!.querySelectorAll('.records-event-name')).toHaveLength(1);

    expect([status, sent, layout].map((line) => line!.dataset['quiet'])).toEqual([undefined, undefined, '']);
    // An older daemon's line has only its level to say it needs the user.
    expect(bare!.querySelector('.records-log-text')!.textContent).toBe('blocked — an old line');
    expect(bare!.querySelector('.records-state')!.textContent).toBe('warn');
    // Only the panel knows which terminals are here, so nothing leads anywhere yet.
    expect(document.querySelector('[role="link"], [tabindex]:not(.records-log-scroller)')).toBeNull();
  });

  it('sets_each_name_and_quote_in_its_own_direction_and_marks_every_foreign_word', async () => {
    const [status, panel] = await draw([
      eventRecord('agent.status', 'שלום: unknown («rm”») 4%', { terminal: 't1', name: 'שלום', state: 'unknown', quote: 'مرحبا' }),
      eventRecord('panel.closed', '«reviewer: blocked» closed'),
    ]);
    expect(status!.querySelector('.records-event-name')!.tagName).toBe('BDI');
    expect([...status!.querySelectorAll('q')].map((quote) => [quote.textContent, quote.dir])).toEqual([['rm"', 'auto'], ['مرحبا', 'auto']]);
    expect(status!.querySelector('.records-event-state')!.textContent).toBe('unknown (');
    expect([...panel!.querySelectorAll('.records-event-words')].map((words) => words.textContent)).toEqual([' closed']);
    expect(panel!.querySelector('q')!.textContent).toBe('reviewer: blocked');
  });

  it('draws_markup_and_direction_marks_as_text', async () => {
    const [line] = await draw([eventRecord('agent/x', 'b\u202e sent agent/x', { terminal: 't1', name: 'b\u202e', quote: '<b>x</b>\u202ey' })]);
    expect(line!.querySelector('.records-event-name')!.textContent).toBe('b ');
    expect(line!.querySelector('q')!.textContent).toBe('<b>x</b> y');
    expect(line!.querySelector('b')).toBeNull();
  });
});
