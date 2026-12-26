import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry, PanelResultContent } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { showActiveRecord } from '../../src/panels/RecordSheet';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const LINE = 20;
const ROWS = 'combine/row@1';
const LOG = 'combine/log@1';

// Loaded before, so that the first draw too is over when its result is delivered.
beforeAll(async () => { await import('../../src/renderers/records/render'); });

let written: string[];
let width: number;
beforeEach(() => {
  written = [];
  width = 700;
  vi.stubGlobal('navigator', Object.create(navigator, {
    platform: { value: 'MacIntel' }, clipboard: { value: { writeText: async (text: string) => { written.push(text); } } },
  }));
  // A log of 100 px over lines of 20 px each.
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
    return this.matches('.records-log-scroller') ? 100 : this.matches('.records-scroller') ? 280 : 0;
  });
  vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
    return this.matches('.records-log-scroller') ? this.childElementCount * LINE : 0;
  });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.matches('.records-log-scroller')) return new DOMRect(0, 0, width, 100);
    if (this.matches('.data-panel, .data-panel-content')) return new DOMRect(0, -30, width, 130);
    const at = this.matches('.records-log-line') ? [...this.parentElement!.children].indexOf(this) : -1;
    return at < 0 ? new DOMRect(0, 0, 0, 0) : new DOMRect(0, at * LINE - this.parentElement!.scrollTop, 700, LINE);
  });
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); forgetPanelView(HOST, '/work', 'p'); });

const lines = (from: number, count: number): JsonObject[] => Array.from({ length: count }, (_, at) => (
  { at: '2026-12-16T10:00:00Z', text: `line ${from + at}`, ext: { acme: { pid: from + at } } }));
const rows = (...ids: number[]): JsonObject[] => ids.map((id) => ({ key: `k${id}`, url: `https://example.com/${id}`, cells: { name: `Row ${id}` } }));

async function mount(type: string, records: JsonObject[]) {
  const port = new MemoryPanelPort();
  let id = 1;
  const entry = (): PanelEntry => ({ kind: 'listed', summary: {
    id: 'p', title: null, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
    plugin: { reference: 'acme@1/x', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
      announcement: { resultId: String(id) as DecimalU64, generation: '1' as DecimalU64, descriptorHash: 'h', recordType: type, bytes: 9,
        records: 1, errors: 0, recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current' } },
  } });
  const element = () => (
    <main>
      <textarea aria-label="Elsewhere" />
      <DataPanel hostId={HOST} space="/work" panelId="p" focused={false} session={1} connected now={() => 0} port={port} entry={entry()} />
    </main>
  );
  const content = (list: JsonObject[]): PanelResultContent => ({
    space: '/work', panel: 'p', resultId: String(id) as DecimalU64, descriptorHash: 'h', kindHash: null,
    descriptor: parseDescriptor({ record_type: type, ...(type === ROWS ? { columns: [{ id: 'name', label: 'Name', type: 'text' }] } : {}) })!,
    result: parseResult({ records: list })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  });
  const view = render(element());
  const deliver = async (list: JsonObject[]) => {
    await waitFor(() => expect(port.resultSends.at(-1)?.resultId).toBe(String(id)));
    await act(async () => port.resultSends.at(-1)!.resolve(content(list)));
  };
  await deliver(records);
  await waitFor(() => expect(section().querySelector('.combine-records')).not.toBeNull());
  let seq = 0;
  return {
    refresh: async (list: JsonObject[]) => {
      id += 1;
      view.rerender(element());
      await deliver(list);
    },
    append: (more: JsonObject[]) => act(async () => {
      port.emit({ kind: 'append', hostId: HOST, nativeSession: '1' as DecimalU64, space: '/work', panel: 'p', resultId: String(id) as DecimalU64,
        fromSeq: String(seq) as DecimalU64, records: more, linesDropped: '0' as DecimalU64 });
      seq += more.length;
    }),
  };
}

const section = () => document.querySelector<HTMLElement>('.data-panel')!;
const sheet = () => screen.queryByTestId('record-sheet');
const shows = (name: string): string | null =>
  [...sheet()?.querySelectorAll('.record-sheet-body dt') ?? []].find((each) => each.textContent === name)?.nextElementSibling?.textContent ?? null;
const press = (key: string, more: KeyboardEventInit = {}, on: Element = document.activeElement!) => fireEvent.keyDown(on, { key, ...more });
const showFields = (on?: Element) => press('i', { metaKey: true }, on);
const notice = () => within(sheet()!).queryByRole('status')?.textContent ?? null;
const button = (name: string) => within(sheet()!).getByRole('button', { name });
const menuItem = (name: string) => screen.getByRole('menuitem', { name });

describe('19: a table without a View', () => {
  const row = (name: string) => [...section().querySelectorAll<HTMLElement>('.records-body [role="row"]')].find((each) => each.textContent === name)!;

  it('shows a row’s record by key and by right-click, sorted, and follows the arrows', async () => {
    await mount(ROWS, rows(1, 2, 3));
    const head = screen.getByRole('columnheader', { name: /Name/ });
    fireEvent.click(head);
    fireEvent.click(head);
    act(() => row('Row 3').focus());
    showFields();
    expect([shows('key'), document.activeElement]).toEqual(['k3', row('Row 3')]);
    press('ArrowDown');
    expect([shows('key'), shows('url'), document.activeElement]).toEqual(['k2', 'https://example.com/2', row('Row 2')]);
    expect(within(sheet()!).queryByRole('button', { name: 'Next' })).toBeNull();
    press('Escape');
    expect([sheet(), document.activeElement]).toEqual([null, row('Row 2')]);
    fireEvent.contextMenu(row('Row 1'), { button: 2 });
    await act(async () => { fireEvent.click(menuItem('Copy as JSON')); });
    expect(JSON.parse(written[0]!)).toEqual(rows(1)[0]);
    fireEvent.contextMenu(row('Row 1'), { button: 2 });
    fireEvent.click(menuItem('Show all fields'));
    expect(shows('key')).toBe('k1');
  });

  it('finds the row in a newer result, says when it is gone, and what the table focuses then isn’t followed', async () => {
    const { refresh } = await mount(ROWS, rows(1, 2, 3));
    act(() => row('Row 2').focus());
    showFields();
    const body = sheet()!.querySelector('.record-sheet-body')!;
    await refresh([...rows(5, 6), { ...rows(2)[0]!, url: 'https://example.com/new' }]);
    await waitFor(() => expect(shows('url')).toBe('https://example.com/new'));
    expect([sheet()!.querySelector('.record-sheet-body') === body, notice()]).toEqual([true, null]);
    await refresh(rows(5, 6));
    await waitFor(() => expect(notice()).toBe('This record is no longer in the panel.'));
    expect(shows('key')).toBe('k2');
    act(() => (document.activeElement as HTMLElement).blur());
    act(() => row('Row 5').focus());
    expect(shows('key')).toBe('k2');
    fireEvent.click(row('Row 6'));
    expect([shows('key'), notice()]).toEqual(['k6', null]);
  });

  it('finds a row without a key by the table’s own identity of it', async () => {
    const named = (name: string, minutes: number) => ({ cells: { name }, ext: { acme: { minutes } } });
    const { refresh } = await mount(ROWS, [named('Build', 1), named('Test', 2)]);
    act(() => row('Test').focus());
    showFields();
    expect(shows('minutes')).toBe('2');
    await refresh([named('Test', 7), named('Build', 1)]);
    await waitFor(() => expect(shows('minutes')).toBe('7'));
    expect(notice()).toBeNull();
  });

  it('is asked for by the palette, for its active row', async () => {
    await mount(ROWS, rows(1, 2));
    act(() => showActiveRecord(section()));
    expect(shows('key')).toBe('k1');
  });
});

describe('20: a log', () => {
  const log = () => screen.getByRole('log');
  const line = (text: string) => screen.getByText(text).closest<HTMLElement>('.records-log-line')!;
  const isPaused = () => section().querySelector<HTMLElement>('.records-log-pause')!.dataset.paused === 'true';
  const marked = () => [...log().querySelectorAll('[aria-current]')].map((each) => each.querySelector('.records-log-text')!.textContent);

  it('Cmd+I shows the newest line in sight and pauses the log, and closing leaves it paused', async () => {
    await mount(LOG, lines(0, 20));
    log().scrollTop = 200;
    act(() => log().focus());
    expect(isPaused()).toBe(false);
    showFields();
    expect([shows('text'), isPaused(), marked(), document.activeElement]).toEqual(['line 14', true, ['line 14'], log()]);
    press('Escape');
    expect([sheet(), isPaused(), marked()]).toEqual([null, true, []]);
  });

  it('Previous and Next go from line to line, bring it into sight and stop at the ends', async () => {
    await mount(LOG, lines(0, 7));
    log().scrollTop = 20;
    showFields(log());
    expect(shows('text')).toBe('line 5');
    fireEvent.click(button('Next'));
    // At the log's end, but not by the reader's scroll: it stays paused.
    fireEvent.scroll(log());
    expect([shows('text'), log().scrollTop, isPaused(), marked()]).toEqual(['line 6', 40, true, ['line 6']]);
    expect(button('Next').getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(button('Next'));
    expect(shows('text')).toBe('line 6');
    for (let at = 0; at < 6; at += 1) fireEvent.click(button('Previous'));
    expect([shows('text'), log().scrollTop, button('Previous').getAttribute('aria-disabled')]).toEqual(['line 0', 0, 'true']);
  });

  it('stays paused when a step without a scroll comes before the first one’s scroll is heard', async () => {
    await mount(LOG, lines(0, 7));
    log().scrollTop = 20;
    showFields(log());
    fireEvent.click(button('Next'));
    fireEvent.click(button('Previous'));
    fireEvent.scroll(log());
    expect([shows('text'), log().scrollTop, isPaused()]).toEqual(['line 5', 40, true]);
    // The reader's own way back to the end still resumes it.
    log().scrollTop = 0;
    fireEvent.scroll(log());
    log().scrollTop = 40;
    fireEvent.scroll(log());
    expect(isPaused()).toBe(false);
  });

  it('in a narrow panel the sheet leaves the line in sight, as it opens and after each step', async () => {
    width = 500;
    await mount(LOG, lines(0, 20));
    const placed = () => document.querySelector<HTMLElement>('.record-sheet-layer')!.dataset.placed;
    log().scrollTop = 200;
    showFields(log());
    expect([shows('text'), placed()]).toEqual(['line 14', 'top']);
    // Its toolbar, 30 px high, stays free.
    expect(document.querySelector<HTMLElement>('.record-sheet-layer')!.style.getPropertyValue('--sheet-room')).toBe('100px');
    const seen = [1, 2, 3, 4].map(() => {
      fireEvent.click(button('Previous'));
      return [shows('text'), placed()];
    });
    expect(seen).toEqual([['line 13', 'top'], ['line 12', 'bottom'], ['line 11', 'bottom'], ['line 10', 'bottom']]);
    for (let at = 0; at < 5; at += 1) fireEvent.click(button('Next'));
    // Scrolled into sight at the bottom first.
    expect([shows('text'), log().scrollTop, placed()]).toEqual(['line 15', 220, 'top']);
  });

  it('a right-click from elsewhere brings the focus to the log, so Escape closes the sheet', async () => {
    await mount(LOG, lines(0, 7));
    act(() => screen.getByLabelText('Elsewhere').focus());
    fireEvent.contextMenu(line('line 2'), { button: 2 });
    fireEvent.click(menuItem('Show all fields'));
    expect([shows('text'), document.activeElement]).toEqual(['line 2', log()]);
    press('Escape');
    expect(sheet()).toBeNull();
  });

  it('keeps the text node of its button while lines arrive, so a press on Resume lasts', async () => {
    const { append } = await mount(LOG, lines(0, 5));
    const toggle = section().querySelector('.records-log-pause')!;
    const text = toggle.firstChild;
    fireEvent.click(toggle);
    const seen = [toggle.textContent];
    await append(lines(5, 2));
    seen.push(toggle.textContent);
    fireEvent.click(toggle);
    seen.push(toggle.textContent);
    expect(seen).toEqual(['Paused · Resume', 'Paused · 2 new · Resume', 'Pause']);
    expect([toggle.firstChild === text, toggle.childNodes.length]).toEqual([true, 1]);
  });

  it('stays paused when the event of the log’s own scroll to its tail comes after the pause', async () => {
    const { append } = await mount(LOG, lines(0, 7));
    fireEvent.scroll(log());
    await append(lines(7, 2));
    fireEvent.click(section().querySelector('.records-log-pause')!);
    fireEvent.scroll(log());
    expect(isPaused()).toBe(true);
  });

  it('takes a line as it is pressed, as a running log moves on before the click', async () => {
    await mount(LOG, lines(0, 7));
    fireEvent.mouseDown(line('line 2'));
    expect([sheet(), isPaused()]).toEqual([null, false]);
    showFields(log());
    fireEvent.click(section().querySelector('.records-log-pause')!);
    fireEvent.mouseDown(line('line 3'), { button: 2 });
    fireEvent.mouseDown(line('line 3'), { ctrlKey: true });
    expect([shows('text'), isPaused()]).toEqual(['line 6', false]);
    fireEvent.mouseDown(line('line 3'));
    expect([shows('text'), isPaused(), marked()]).toEqual(['line 3', true, ['line 3']]);
    const body = sheet()!.querySelector('.record-sheet-body');
    fireEvent.click(log());
    fireEvent.click(log().children[3]!);
    expect(sheet()!.querySelector('.record-sheet-body')).toBe(body);
  });

  it('a press on the line it shows pauses a log that was resumed', async () => {
    await mount(LOG, lines(0, 7));
    showFields(log());
    const body = sheet()!.querySelector('.record-sheet-body');
    fireEvent.click(section().querySelector('.records-log-pause')!);
    expect(isPaused()).toBe(false);
    fireEvent.mouseDown(log().children[6]!);
    expect([isPaused(), sheet()!.querySelector('.record-sheet-body') === body]).toEqual([true, true]);
    press('Escape');
    fireEvent.click(section().querySelector('.records-log-pause')!);
    fireEvent.mouseDown(log().children[6]!);
    expect(isPaused()).toBe(false);
  });

  it('a click on the line it shows isn’t another line, though the log has just moved up', async () => {
    const { append } = await mount(LOG, lines(0, 5));
    fireEvent.contextMenu(line('line 2'), { button: 2 });
    fireEvent.click(menuItem('Show all fields'));
    await append(lines(5, 4_996));
    const body = sheet()!.querySelector('.record-sheet-body');
    const chosen = log().children[2] as HTMLElement;
    act(() => {
      section().querySelector<HTMLElement>('.records-log-pause')!.click();
      chosen.click();
    });
    expect([shows('text'), sheet()!.querySelector('.record-sheet-body') === body]).toEqual(['line 2', true]);
  });

  it('a right-click takes that line, and the next one another', async () => {
    await mount(LOG, lines(0, 7));
    fireEvent.contextMenu(line('line 2'), { button: 2 });
    fireEvent.click(menuItem('Show all fields'));
    expect([shows('text'), isPaused()]).toEqual(['line 2', true]);
    fireEvent.click(section().querySelector('.records-log-pause')!);
    expect(isPaused()).toBe(false);
    fireEvent.click(line('line 4'));
    expect([shows('text'), marked(), isPaused()]).toEqual(['line 4', ['line 4'], true]);
  });

  it('keeps the line while lines arrive, and says when retention dropped it', async () => {
    const { append } = await mount(LOG, lines(0, 5));
    fireEvent.contextMenu(line('line 1'), { button: 2 });
    fireEvent.click(menuItem('Show all fields'));
    await append(lines(5, 3));
    expect([shows('text'), log().childElementCount]).toEqual(['line 1', 5]);
    // Resumed, the line stands elsewhere among the lines, and then nowhere.
    fireEvent.click(section().querySelector('.records-log-pause')!);
    expect([shows('text'), notice(), log().childElementCount]).toEqual(['line 1', null, 8]);
    await append(lines(8, 4_996));
    await waitFor(() => expect(log().firstElementChild!.textContent).toContain('line 4'));
    await waitFor(() => expect(notice()).toBe('This record is no longer in the panel.'));
    expect(shows('text')).toBe('line 1');
  });

  it('tells a line from equal ones as the log moves up', async () => {
    const same = (count: number): JsonObject[] => Array.from({ length: count }, () => ({ text: 'same' }));
    const { append } = await mount(LOG, same(5));
    const chosen = log().children[2]!;
    fireEvent.contextMenu(chosen, { button: 2 });
    fireEvent.click(menuItem('Show all fields'));
    const resume = () => fireEvent.click(section().querySelector('.records-log-pause')!);
    await append(same(4_996));
    resume();
    await waitFor(() => expect(log().children[1]).toBe(chosen));
    await act(async () => {});
    expect([chosen.getAttribute('aria-current'), marked().length]).toEqual(['true', 1]);
  });

  it('notices a line that goes as the log resumes', async () => {
    const { append } = await mount(LOG, lines(0, 5));
    fireEvent.contextMenu(line('line 1'), { button: 2 });
    fireEvent.click(menuItem('Show all fields'));
    await append(lines(5, 4_997));
    expect(notice()).toBeNull();
    fireEvent.click(section().querySelector('.records-log-pause')!);
    await waitFor(() => expect(notice()).toBe('This record is no longer in the panel.'));
  });

  it('an equal line of a log drawn again is the same', async () => {
    const { refresh } = await mount(LOG, lines(0, 5));
    showFields(log());
    expect(shows('text')).toBe('line 4');
    fireEvent.click(section().querySelector('.records-log-pause')!);
    await refresh(lines(2, 6));
    await waitFor(() => expect(marked()).toEqual(['line 4']));
    expect(notice()).toBeNull();
  });
});

it('a chart has none', async () => {
  await mount('combine/series@1', [{ series: 'cpu', x: 1, y: 2 }]);
  expect(showFields(section())).toBe(true);
  act(() => showActiveRecord(section()));
  expect(sheet()).toBeNull();
});
