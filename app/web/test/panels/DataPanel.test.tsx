import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { DataPanel, type DataPanelProps, type DrawRecords, type ViewSelectionChange } from '../../src/panels/DataPanel';
import { createPageAttempts } from '../../src/panels/laterPages';
import type { SelectionIntakeResult } from '../../src/panels/viewActionDispatcher';
import * as viewClock from '../../src/panels/viewClock';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { eventRecord } from '../support/eventLines';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { PanelRequestError } from '../../src/model/panels';
import type { DecimalU64 } from '../../src/model/ids';
import type {
  PanelContent,
  PanelEntry,
  PanelResultContent,
  PanelState,
  PanelSummary,
  PluginPanel,
  ResultAnnouncement,
} from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import type { RenderOutcome } from '../../src/model/render';
import * as lazy from '../../src/renderers/lazy';

const NOW = Date.parse('2026-12-01T12:00:00Z');
const KIND_HASH = 'a1'.repeat(32);

vi.mock(import('../../src/renderers/lazy'), { spy: true });
vi.mock(import('../../src/panels/viewClock'), { spy: true });

function descriptor(recordType = 'combine/log@1') {
  const parsed = parseDescriptor({ record_type: recordType });
  if (parsed === null) throw new Error('bad descriptor');
  return parsed;
}

function logResult(count = 2, errors: unknown[] = [], recordType = 'combine/log@1') {
  const records = Array.from({ length: count }, (_, i) => ({
    at: `10:00:0${i % 10}`,
    title: `t${i}`,
    level: 'info',
    text: `line ${i}`,
  }));
  const parsed = parseResult({ type: recordType, records, errors, as_of: new Date(NOW - 5_000).toISOString() });
  if (parsed === null) throw new Error('bad result');
  return parsed;
}

function announcement(resultId: string, overrides: Partial<ResultAnnouncement> = {}): ResultAnnouncement {
  return {
    resultId: resultId as DecimalU64,
    generation: '1' as DecimalU64,
    descriptorHash: 'h',
    recordType: 'combine/log@1',
    bytes: 10,
    records: 2,
    errors: 0,
    recordsCapped: false,
    asOfMs: NOW - 5_000,
    finishedMs: NOW - 5_000,
    mark: 'current',
    ...overrides,
  };
}

function pluginSummary(
  resultId: string | null,
  options: {
    state?: PanelState;
    error?: PanelSummary['error'];
    plugin?: Partial<PluginPanel>;
    announce?: Partial<ResultAnnouncement>;
  } = {},
): PanelSummary {
  return {
    id: 'p',
    title: null,
    renderer: 'records',
    revision: '1' as DecimalU64,
    state: options.state ?? 'validated',
    error: options.error ?? null,
    createdBy: null,
    lifetime: 'persistent',
    plugin: {
      reference: 'jira@1/log',
      kind: null,
      refresh: { policy: 'interval', intervalSecs: 60 },
      manifestHash: 'abc',
      announcement: resultId === null ? null : announcement(resultId, options.announce),
      ...options.plugin,
    },
  };
}

function pluginEntry(resultId: string | null, options: Parameters<typeof pluginSummary>[1] = {}): PanelEntry {
  return { kind: 'listed', summary: pluginSummary(resultId, options) };
}

function resultContent(
  resultId: string,
  count = 2,
  errors: unknown[] = [],
  recordType = 'combine/log@1',
): PanelResultContent {
  return {
    space: '/work',
    panel: 'p',
    resultId: resultId as DecimalU64,
    descriptorHash: 'h',
    kindHash: null,
    descriptor: descriptor(recordType),
    result: logResult(count, errors, recordType),
    appended: '0' as DecimalU64,
    linesDropped: '0' as DecimalU64,
  };
}

function staticSummary(revision: string, overrides: Partial<PanelSummary> = {}): PanelSummary {
  return {
    id: 'p',
    title: null,
    renderer: 'records',
    revision: revision as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: { type: 'agent', slot: null },
    lifetime: 'scratch',
    plugin: null,
    ...overrides,
  };
}

function staticContent(revision: string): PanelContent {
  return {
    space: '/work',
    id: 'p',
    revision: revision as DecimalU64,
    renderer: 'records',
    source: '',
    state: 'validated',
    error: null,
    descriptor: descriptor(),
    result: logResult(),
  };
}


const HOST = 'host-1' as HostId;

function rowResult(resultId: string, urls: (string | undefined)[]): PanelResultContent {
  const descriptor = parseDescriptor({
    record_type: 'combine/row@1',
    columns: [{ id: 'name', label: 'Name', type: 'text' }],
  });
  const result = parseResult({
    type: 'combine/row@1',
    records: urls.map((url, i) => ({ key: `k${i}`, ...(url === undefined ? {} : { url }), cells: { name: `item ${i}` } })),
  });
  if (descriptor === null || result === null) throw new Error('bad fixture');
  return { ...resultContent(resultId), descriptor, result };
}

function mount(entry: PanelEntry, overrides: Partial<DataPanelProps> = {}) {
  const port = overrides.port instanceof MemoryPanelPort ? overrides.port : new MemoryPanelPort();
  const props = (next: PanelEntry): DataPanelProps => ({
    hostId: HOST,
    space: '/work',
    panelId: 'p',
    focused: false,
    entry: next,
    session: 1,
    connected: true,
    now: () => NOW,
    ...overrides,
    port,
  });
  const view = render(<DataPanel {...props(entry)} />);
  return {
    port,
    rerender: (next: PanelEntry) => view.rerender(<DataPanel {...props(next)} />),
    /** The same panel with other props. */
    again: (more: Partial<DataPanelProps>) => view.rerender(<DataPanel {...props(entry)} {...more} />),
    section: () => view.container.querySelector('section.data-panel') as HTMLElement,
  };
}

const state = (section: HTMLElement) => section.getAttribute('data-view-state');

afterEach(() => {
  vi.mocked(lazy.renderSource).mockReset();
  vi.mocked(viewClock.subscribeViewClock).mockReset();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('DataPanel', () => {
  it('draws_a_plugin_result_by_record_type', async () => {
    const { port, section } = mount(pluginEntry('5'));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    expect(port.resultSends[0]).toMatchObject({ hostId: HOST, space: '/work', panel: 'p', resultId: '5' });
    act(() => port.resultSends[0]?.resolve(resultContent('5')));
    await waitFor(() => expect(state(section())).toBe('current'));
    expect(section().querySelector('.records-log')).not.toBeNull();
    expect(section().textContent).toContain('line 1');
    expect(section().textContent).toContain('Current');
    expect(section().textContent).toContain('· updated just now');
    expect(port.sends).toHaveLength(0);
  });

  describe('a name in an events panel', () => {
    const EVENTS = { plugin: { reference: 'combine@1/events' } };
    const content = (id: string, terminals: string[]): PanelResultContent => ({
      ...resultContent(id),
      result: parseResult({ type: 'combine/log@1', records: terminals.map((terminal, i) => eventRecord('agent.status', `${terminal}-name: idle`, {
        at: `2026-12-26T10:15:0${i}.000Z`, terminal, name: `${terminal}-name`, state: 'idle', quote: 'hello',
      })) })!,
    });
    const open = vi.fn();
    const listing = (...ids: string[]) => ({ listed: ids.map((id) => ({ id })), instance: 'core-a' as string | null, open });
    const names = () => [...document.querySelectorAll<HTMLElement>('.records-event-name')];
    const links = () => names().filter((name) => name.getAttribute('role') === 'link').map((name) => name.textContent);
    const stops = () => names().filter((name) => name.tabIndex === 0 && name.hasAttribute('tabindex')).map((name) => name.textContent);
    const drawn = async (terminals: string[], props: Partial<DataPanelProps>) => {
      open.mockReset();
      const mounted = mount(pluginEntry('5', EVENTS), props);
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
      act(() => mounted.port.resultSends[0]?.resolve(content('5', terminals)));
      await waitFor(() => expect(names()).toHaveLength(terminals.length));
      return mounted;
    };

    it('leads_to_its_terminal_on_a_press_and_only_while_the_space_lists_it', async () => {
      const { again, section } = await drawn(['a', 'gone', 'b'], { terminals: listing('a', 'b') });
      expect(links()).toEqual(['a-name', 'b-name']);
      expect(document.activeElement).toBe(document.body);
      fireEvent.click(names()[1]!);
      fireEvent.click(section().querySelector('q')!);
      fireEvent.click(section().querySelector('.records-event-state')!);
      expect(open).not.toHaveBeenCalled();
      fireEvent.click(names()[0]!);
      // The second half of a double click selects the word, and opens nothing again.
      fireEvent.click(names()[0]!, { detail: 2 });
      expect(open.mock.calls).toEqual([['a']]);
      fireEvent.keyDown(names()[2]!, { key: 'Enter' });
      fireEvent.keyDown(names()[2]!, { key: 'Enter', repeat: true });
      fireEvent.keyDown(names()[2]!, { key: 'Enter', metaKey: true });
      expect(open.mock.calls).toEqual([['a'], ['b']]);

      // The lines stay, and a terminal that went or came back is told without a new drawing.
      const line = names()[0];
      again({ terminals: listing('gone') });
      expect(names()[0]).toBe(line);
      expect(links()).toEqual(['gone-name']);
      fireEvent.click(names()[0]!);
      expect(open).toHaveBeenCalledTimes(2);
    });

    it('leads_nowhere_once_the_backend_is_another_or_when_the_line_does_not_say_which', async () => {
      const { again } = await drawn(['a'], { terminals: listing('a') });
      const line = names()[0]!;
      act(() => line.focus());
      for (const instance of ['core-b', null]) {
        again({ terminals: { ...listing('a'), instance } });
        expect(names()[0]).toBe(line);
        expect(links()).toEqual([]);
        fireEvent.click(line);
        fireEvent.keyDown(line, { key: 'Enter' });
        fireEvent.focus(line);
        expect(links()).toEqual([]);
      }
      expect(open).not.toHaveBeenCalled();
      again({ terminals: listing('a') });
      expect(links()).toEqual(['a-name']);
      line.removeAttribute('data-event-instance');
      fireEvent.click(line);
      expect(open).not.toHaveBeenCalled();
    });

    it('leads_nowhere_where_there_are_no_terminals_to_go_to', async () => {
      await drawn(['a'], {});
      expect(links()).toEqual([]);
      fireEvent.click(names()[0]!);
      expect(open).not.toHaveBeenCalled();
    });

    it('is_one_stop_of_the_tab_key_and_the_arrows_go_from_one_to_the_next', async () => {
      const { port, rerender } = await drawn(['a', 'gone', 'b', 'c'], { terminals: listing('a', 'b', 'c') });
      expect(stops()).toEqual(['c-name']);
      act(() => names()[3]!.focus());
      const press = (key: string) => fireEvent.keyDown(document.activeElement!, { key });
      press('ArrowUp');
      press('ArrowUp');
      expect(document.activeElement).toBe(names()[0]);
      expect(stops()).toEqual(['a-name']);
      press('ArrowUp');
      expect(document.activeElement).toBe(names()[0]);
      press('ArrowDown');
      expect(document.activeElement).toBe(names()[2]);
      expect(open).not.toHaveBeenCalled();

      // A newer result keeps the focus on the same line, and never takes it.
      act(() => document.querySelector<HTMLElement>('.records-log-pause[data-paused]')?.click());
      act(() => names()[2]!.focus());
      rerender(pluginEntry('6', EVENTS));
      await waitFor(() => expect(port.resultSends).toHaveLength(2));
      act(() => port.resultSends[1]?.resolve(content('6', ['a', 'gone', 'b', 'c', 'a'])));
      await waitFor(() => expect(names()).toHaveLength(5));
      expect(document.activeElement).toBe(names()[2]);
      expect(stops()).toEqual(['b-name']);
      act(() => names()[2]!.blur());
      rerender(pluginEntry('7', EVENTS));
      await waitFor(() => expect(port.resultSends).toHaveLength(3));
      act(() => port.resultSends[2]?.resolve(content('7', ['a', 'b'])));
      await waitFor(() => expect(names()).toHaveLength(2));
      expect(document.activeElement).toBe(document.body);
      expect(stops()).toEqual(['b-name']);
    });
  });

  it('an_events_panel_with_no_events_says_what_it_waits_for_until_one_comes', async () => {
    const events = (id: string, records: number, reference = 'combine@1/events') =>
      pluginEntry(id, { plugin: { reference }, announce: { records } });
    const { port, section, rerender } = mount(events('5', 0));
    expect(section().textContent).not.toContain('Nothing yet');
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    act(() => port.resultSends[0]?.resolve(resultContent('5', 0)));
    await waitFor(() => expect(section().textContent)
      .toContain('Nothing yet. The events chosen for this panel appear here as they happen.'));
    rerender(pluginEntry('5', { plugin: { reference: 'combine@1/events', topics: 'agent.status agent.turn agent/*' }, announce: { records: 0 } }));
    expect(section().textContent).toContain("Waiting for agents' status and turns, and messages between agents.");
    rerender(events('6', 1));
    await waitFor(() => expect(port.resultSends).toHaveLength(2));
    act(() => port.resultSends[1]?.resolve(resultContent('6', 1)));
    await waitFor(() => expect(section().textContent).toContain('line 0'));
    expect(section().textContent).not.toContain('Nothing yet');
  });

  it('another_plugins_empty_log_says_nothing_of_events', async () => {
    const { port, section } = mount(pluginEntry('5', { announce: { records: 0 } }));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    act(() => port.resultSends[0]?.resolve(resultContent('5', 0)));
    await waitFor(() => expect(state(section())).toBe('current'));
    expect(section().textContent).not.toContain('Nothing yet');
  });

  it('a_row_click_reaches_open_url', async () => {
    const open = new MemoryOpenUrlPort();
    const { port, section } = mount(pluginEntry('5'), { openUrlPort: open });
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    act(() =>
      port.resultSends[0]?.resolve(rowResult('5', ['https://example.com/a', undefined, 'javascript:alert(1)'])),
    );
    await waitFor(() => expect(state(section())).toBe('current'));
    const rows = [...section().querySelectorAll<HTMLElement>('[role="row"][data-position]')];
    expect(rows).toHaveLength(3);
    fireEvent.click(rows[0] as HTMLElement);
    fireEvent.click(rows[1] as HTMLElement);
    fireEvent.click(rows[2] as HTMLElement);
    expect(open.urls).toEqual(['https://example.com/a']);
  });

  it('untrusted_shows_review_and_approve', () => {
    const onReviewApprove = vi.fn();
    const { section } = mount(pluginEntry(null, { state: 'untrusted' }), { onReviewApprove });
    expect(state(section())).toBe('untrusted');
    expect(section().textContent).toContain('Needs your approval');
    expect(section().textContent).toContain("This panel won't run until you approve it.");
    fireEvent.click(screen.getByRole('button', { name: 'Review and approve' }));
    expect(onReviewApprove).toHaveBeenCalledWith('p');
  });

  it('shows the partial notice and the first 1,000 as status lines', async () => {
    const { port, section } = mount(pluginEntry('5'));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    const content = resultContent('5', 2, [{ source: 'jira', code: 'timeout', message: '<b>slow</b>\nagain' }]);
    act(() => port.resultSends[0]?.resolve(content));
    await waitFor(() => expect(state(section())).toBe('current'));
    const status = screen.getByText('Some sources failed: jira (timeout). <b>slow</b> again');
    expect(status.getAttribute('role')).toBe('status');
  });

  it('keeps the last good result greyed when a kind is missing', async () => {
    const message = "This panel fills acme@1/x, which isn't installed on this host: the plugin acme isn't installed";
    const { port, section, rerender } = mount(pluginEntry('5'));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    act(() => port.resultSends[0]?.resolve(resultContent('5')));
    await waitFor(() => expect(state(section())).toBe('current'));
    rerender(
      pluginEntry('5', {
        state: 'failed',
        error: { code: 'kind_missing', message, line: null, column: null, snippet: null },
        announce: { mark: 'failed' },
      }),
    );
    expect(state(section())).toBe('kind-missing');
    expect(section().textContent).toContain('Kind missing');
    expect(section().textContent).toContain(message);
    const content = section().querySelector('.data-panel-content') as HTMLElement;
    expect(content.getAttribute('data-greyed')).toBe('true');
    expect(content.hidden).toBe(false);
  });

  it('keeps the last good result greyed when the last run failed', async () => {
    const { port, section, rerender } = mount(pluginEntry('5'));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    act(() => port.resultSends[0]?.resolve(resultContent('5')));
    await waitFor(() => expect(state(section())).toBe('current'));
    rerender(
      pluginEntry('5', {
        state: 'failed',
        error: { code: 'loader_error', message: 'the loader threw', line: null, column: null, snippet: null },
        announce: { mark: 'failed' },
      }),
    );
    expect(state(section())).toBe('last-run-failed');
    expect(section().textContent).toContain("Couldn't refresh: the loader threw");
    const content = section().querySelector('.data-panel-content') as HTMLElement;
    expect(content.getAttribute('data-greyed')).toBe('true');
    expect(content.hidden).toBe(false);
    expect(port.resultSends).toHaveLength(1);
  });

  describe('the loader\'s first error (#206)', () => {
    const SAID = "gh isn't signed in to GitHub on this host: run gh auth login";
    const SUMMARY = `the loader returned no records and 1 error; the first is auth_required: ${SAID}`;

    function emptyWithErrors(message: string): PanelSummary['error'] {
      return { code: 'empty_with_errors', message, line: null, column: null, snippet: null };
    }

    function outside(): HTMLInputElement {
      const input = document.createElement('input');
      document.body.append(input);
      input.focus();
      return input;
    }

    afterEach(() => document.body.replaceChildren());

    it('shows_it_in_the_header_clipped_as_plain_text_without_taking_the_focus', () => {
      const input = outside();
      const { section, rerender } = mount(pluginEntry(null));
      const long = `${SUMMARY} \u202Eevil\u2066\n\u001b[31m ${'x'.repeat(600)}`;
      rerender(pluginEntry(null, { state: 'failed', error: emptyWithErrors(long) }));
      expect(state(section())).toBe('failed');
      const alert = section().querySelector('.data-panel-error') as HTMLElement;
      const text = alert.textContent ?? '';
      expect(text.startsWith(`${SUMMARY} evil [31m x`)).toBe(true);
      expect(text.endsWith('…')).toBe(true);
      expect(Array.from(text)).toHaveLength(400);
      expect(text).not.toMatch(/[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u);
      expect(document.activeElement).toBe(input);
    });

    it('shows_it_over_the_kept_result_clipped_without_taking_the_focus', async () => {
      const { port, section, rerender } = mount(pluginEntry('5'));
      await waitFor(() => expect(port.resultSends).toHaveLength(1));
      act(() => port.resultSends[0]?.resolve(resultContent('5')));
      await waitFor(() => expect(state(section())).toBe('current'));
      const input = outside();
      rerender(
        pluginEntry('5', {
          state: 'failed',
          error: emptyWithErrors(`${SUMMARY}\u200F ${'y'.repeat(600)}`),
          announce: { mark: 'failed' },
        }),
      );
      expect(state(section())).toBe('last-run-failed');
      const alert = section().querySelector('.data-panel-error') as HTMLElement;
      const text = alert.textContent ?? '';
      expect(text.startsWith(`Couldn't refresh: ${SUMMARY} y`)).toBe(true);
      expect(text).not.toContain('\u200F');
      expect(text.endsWith('…')).toBe(true);
      expect(Array.from(text).length).toBeLessThanOrEqual("Couldn't refresh: ".length + 400);
      expect(document.activeElement).toBe(input);
    });
  });

  it('clears the result when the announcement goes', async () => {
    const { port, section, rerender } = mount(pluginEntry('5'));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    act(() => port.resultSends[0]?.resolve(resultContent('5')));
    await waitFor(() => expect(state(section())).toBe('current'));
    rerender(pluginEntry(null, { state: 'untrusted' }));
    expect(state(section())).toBe('untrusted');
    expect(section().querySelector('.records-log')).toBeNull();
  });

  it('shows the dropped copy after result_gone and fetches the next announcement', async () => {
    const { port, section, rerender } = mount(pluginEntry('5'));
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    act(() => port.resultSends[0]?.reject(new PanelRequestError('result_gone', 'replaced')));
    await waitFor(() => expect(state(section())).toBe('dropped'));
    expect(port.resultSends).toHaveLength(1);
    rerender(pluginEntry('6'));
    await waitFor(() => expect(port.resultSends).toHaveLength(2));
  });

  it('the age moves on a 30 s client-only timer', async () => {
    vi.useFakeTimers();
    let now = NOW;
    const { port, section } = mount(pluginEntry('5'), { now: () => now });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    act(() => port.resultSends[0]?.resolve(resultContent('5')));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(section().textContent).toContain('updated just now');
    now = NOW + 90_000;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(section().textContent).toContain('updated 1 min ago');
    expect(state(section())).toBe('stale');
    expect(port.resultSends).toHaveLength(1);
  });

  describe('a kind View', () => {
    const fill = { plugin: { kind: { id: 'jira/customer', hash: KIND_HASH } } };

    it('opens only revealed sanitized Markdown links once per click or Enter', async () => {
      const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
      let reveal!: () => void;
      const gate = new Promise<void>((resolve) => { reveal = resolve; });
      vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
        const [outcome] = await Promise.all([actual.renderSource(...args), gate]);
        return outcome;
      });
      const open = new MemoryOpenUrlPort();
      const entry = pluginEntry('5', fill);
      const { port, rerender } = mount(entry, { openUrlPort: open });
      const url = 'https://example.test/customer';
      const result = parseResult([{
        markdown: `[Customer docs](${url}) [Relative link](/docs) [Unsafe link](javascript:alert(1))`,
        url,
      }])!;
      await act(async () => port.resultSends[0]?.resolve({
        ...resultContent('5', 1, [], 'jira/customer@1'), result, kindHash: KIND_HASH,
      }));
      await act(async () => port.kindSends[0]?.resolve({
        record: { type: 'object' },
        view: { node: 'stack', on: {
          click: [{ type: 'open_url', url: '/url' }], key: { Enter: [{ type: 'open_url', url: '/url' }] },
        }, children: [
          { node: 'markdown', value: '/markdown', on: { click: [{ type: 'open_url', url: '/url' }] } },
          { node: 'link', label: 'Authored link', url: '/url' },
        ] },
      }));
      const wrapper = screen.getByTestId('kind-result-view');
      expect(wrapper.dataset.viewPhase).toBe('preparing');
      expect(wrapper.hasAttribute('hidden')).toBe(true);
      expect(wrapper.hasAttribute('inert')).toBe(true);
      expect(wrapper.childElementCount).toBe(0);
      expect(open.urls).toEqual([]);

      reveal();
      const link = await screen.findByRole('link', { name: 'Customer docs' });
      expect(wrapper.contains(link)).toBe(true);
      expect(wrapper.dataset.viewPhase).toBe('drawn');
      expect(link.getAttribute('data-combine-open-url')).toBe(url);
      expect(link.hasAttribute('href')).toBe(false);
      expect(link.getAttribute('tabindex')).toBe('0');
      fireEvent.click(link);
      expect(open.urls).toEqual([url]);
      link.focus();
      expect(document.activeElement).toBe(link);
      fireEvent.keyDown(link, { key: 'Enter' });
      expect(open.urls).toEqual([url, url]);

      const relative = screen.getByText('Relative link');
      expect(relative.localName).toBe('a');
      expect(relative.hasAttribute('data-combine-open-url')).toBe(false);
      expect(relative.hasAttribute('href')).toBe(false);
      expect(relative.hasAttribute('tabindex')).toBe(false);
      const authored = screen.getByRole('link', { name: 'Authored link' });
      expect(authored.localName).toBe('span');
      expect(authored.getAttributeNames().sort()).toEqual(['class', 'role', 'tabindex']);
      expect(fireEvent.click(relative)).toBe(false);
      expect(fireEvent.keyDown(relative, { key: 'Enter' })).toBe(false);
      expect(open.urls).toEqual([url, url]);
      expect(fireEvent.click(authored)).toBe(false);
      expect(fireEvent.keyDown(authored, { key: 'Enter' })).toBe(false);
      expect(screen.getAllByRole('link')).toEqual([link, authored]);
      expect(open.urls).toEqual([url, url, url, url]);

      rerender({ kind: 'loading' });
      expect(wrapper.hasAttribute('hidden')).toBe(true);
      expect(wrapper.contains(link)).toBe(true);
      fireEvent.click(link);
      fireEvent.keyDown(link, { key: 'Enter' });
      fireEvent.click(authored);
      fireEvent.keyDown(authored, { key: 'Enter' });
      expect(open.urls).toEqual([url, url, url, url]);

      rerender(entry);
      expect(screen.getByRole('link', { name: 'Customer docs' })).toBe(link);
      fireEvent.click(link);
      expect(open.urls).toEqual([url, url, url, url, url]);
      fireEvent.keyDown(link, { key: 'Enter' });
      expect(open.urls).toEqual([url, url, url, url, url, url]);
    });

    it('opens the shipped issue detail links and replaces the draw with a fresh empty result', async () => {
      const kind = JSON.parse(readFileSync(
        resolve(import.meta.dirname, '../../../../crates/combined/src/core/kinds/issue-detail.json'), 'utf8',
      )) as JsonObject;
      const recordType = 'combine/issue_detail@1';
      const issueUrl = 'https://github.com/acme/widgets/issues/42';
      const bodyUrl = 'https://docs.example.test/widgets/setup';
      const commentUrl = 'https://docs.example.test/widgets/workaround';
      const title = 'Widget setup fails';
      const at = new Date(NOW - 5_000).toISOString();
      const records = [{
        issue: {
          ref: { backend: 'github', site: 'github.com', scope: 'acme/widgets', id: '42' },
          title,
          state: 'Open',
          native_state: 'OPEN',
          url: issueUrl,
          assignees: [],
          labels: [],
          updated_at: at,
        },
        body_markdown: `[Setup guide](${bodyUrl})`,
        comments: [{ author: 'octocat', created_at: at, body_markdown: `[Workaround](${commentUrl})` }],
        comments_total: 3,
      }];
      const entry = (resultId: string, generation: DecimalU64, count: number) => pluginEntry(resultId, {
        plugin: {
          reference: 'github@2/issue-detail',
          kind: { id: 'combine/issue-detail', hash: KIND_HASH },
          selectionEmpty: false,
        },
        announce: {
          recordType, generation, targetGeneration: generation, records: count, freshPublication: true,
        },
      });
      const content = (resultId: string, rows: typeof records): PanelResultContent => ({
        ...resultContent(resultId, rows.length, [], recordType),
        kindHash: KIND_HASH,
        result: parseResult({ type: recordType, records: rows, errors: [], as_of: at })!,
      });
      const open = new MemoryOpenUrlPort();
      const { port, rerender, section } = mount(entry('5', '1' as DecimalU64, 1), { openUrlPort: open });
      await act(async () => port.resultSends[0]?.resolve(content('5', records)));
      expect(port.kindSends[0]).toMatchObject({ hostId: HOST, hash: KIND_HASH });
      await act(async () => port.kindSends[0]?.resolve(kind));

      const primary = await screen.findByRole('link', { name: issueUrl });
      const body = screen.getByRole('link', { name: 'Setup guide' });
      const comment = screen.getByRole('link', { name: 'Workaround' });
      expect(screen.getByText(title)).toBeTruthy();
      expect(screen.getByText('Comment coverage')).toBeTruthy();
      expect(screen.getByText('3').matches('.combine-view__badge.combine-view__warning')).toBe(true);
      expect(body.getAttribute('data-combine-open-url')).toBe(bodyUrl);
      expect(comment.getAttribute('data-combine-open-url')).toBe(commentUrl);
      for (const link of [primary, body, comment]) fireEvent.click(link);
      expect(open.urls).toEqual([issueUrl, bodyUrl, commentUrl]);

      rerender(entry('6', '2' as DecimalU64, 0));
      await waitFor(() => expect(port.resultSends[1]).toMatchObject({ hostId: HOST, space: '/work', panel: 'p', resultId: '6' }));
      expect(screen.getByRole('link', { name: issueUrl })).toBe(primary);
      expect(screen.queryByText('No issue selected.')).toBeNull();
      await act(async () => port.resultSends[1]?.resolve(content('6', [])));

      const empty = await screen.findByText('No issue selected.');
      const draw = screen.getByTestId('kind-result-view');
      expect(draw.contains(empty)).toBe(true);
      expect(draw.dataset.viewPhase).toBe('drawn');
      expect(empty.closest('[hidden], [inert]')).toBeNull();
      expect(state(section())).toBe('current');
      expect(screen.queryByText(title)).toBeNull();
      expect(screen.queryByText('Comment coverage')).toBeNull();
      expect(screen.queryAllByRole('link', { hidden: true })).toEqual([]);
    });

    it('forwards exact gestures and shown data while only the validating owner publishes selection', async () => {
      const entry = pluginEntry('5', fill);
      const port = new MemoryPanelPort();
      const scope = { hostId: HOST, space: '/work', session: 1 };
      const key = 'selected_customer';
      const chosen = { id: 2 };
      const refused = { id: 3 };
      const outcomes = [
        ['agreed and valid', 'accepted'],
        ['no setter at intake', 'refused'],
        ['schemas disagree', 'refused'],
        ['schema fails', 'refused'],
        ['over byte limit', 'refused'],
        ['clear with a setter despite disagreement', 'accepted'],
        ['clear while empty', 'accepted'],
      ] as const;
      let gestureOrder = 0;
      const validate = vi.fn<(request: ViewSelectionChange) => SelectionIntakeResult>();
      for (const [, outcome] of outcomes) validate.mockReturnValueOnce(outcome);
      const onViewStateChange = vi.fn();
      const watch = createPageAttempts(() => true, () => false,
        () => entry.kind === 'listed' ? entry.summary.plugin?.announcement ?? null : null);
      const refresh = { hostId: HOST, space: '/work', panel: 'p', nativeSession: port.nativeSession, resultId: '5', provenance: 'gesture' };
      const onTableView = vi.fn();
      const writeText = vi.fn().mockResolvedValue(undefined);
      vi.stubGlobal('navigator', { clipboard: { writeText } });
      const openUrl = vi.fn().mockRejectedValue(new Error('URL refused'));
      function Owner() {
        const [held, setHeld] = useState<NonNullable<DataPanelProps['viewSelection']>['held']>();
        return (
          <DataPanel hostId={HOST} space="/work" panelId="p" session={1} entry={entry} connected focused port={port}
            now={() => NOW} openUrlPort={{ openUrl }} onTableView={onTableView}
            nativeSession={port.nativeSession} pageAttempts={watch} onViewStateChange={onViewStateChange}
            viewSelection={{
              scope, held,
              requestSelection(request) {
                const outcome = validate(request);
                if (outcome === 'accepted' && request.reason === 'gesture') {
                  gestureOrder++;
                  setHeld(request.value === null ? new Map() : new Map([[request.key, request.value]]));
                }
                return outcome;
              },
            }}
          />
        );
      }
      render(<Owner />);
      const literalUrl = ' https://example.test/customer ';
      const literalCopy = '  report\n';
      const result = parseResult([
        { name: 'First', candidate: chosen, ref: { id: 1 }, url: literalUrl, copy_text: literalCopy },
        { name: 'Second', candidate: refused, ref: chosen, url: literalUrl, copy_text: '' },
      ])!;
      await act(async () => port.resultSends[0]?.resolve({
        ...resultContent('5', 2, [], 'jira/customer@1'), result, kindHash: KIND_HASH,
      }));
      await act(async () => port.kindSends[0]?.resolve({
        record: { type: 'object' },
        selection: { sets: key, value: '/ref', schema: { type: 'object' } },
        view: { node: 'list', item: { node: 'text', value: '/name' }, on: {
          click: [
            { type: 'open_url', url: '/url' }, { type: 'copy', value: '/copy_text' },
            { type: 'select', value: '/candidate' }, { type: 'set_state', key: 'table', value: '/name' },
            { type: 'refresh' },
          ],
          key: { Escape: [{ type: 'set_state', key: 'wrong', value: 'wrong' }] },
        } },
      }));
      const identity = { ...scope, panelId: 'p', resultId: '5', kindHash: KIND_HASH, drawToken: 2 };
      const [first, second] = screen.getAllByRole('listitem') as [HTMLElement, HTMLElement];
      expect(screen.getByTestId('kind-result-view').dataset.viewPhase).toBe('drawn');
      expect(validate).not.toHaveBeenCalled();
      expect(port.refreshRequests).toEqual([]);
      expect(first.getAttribute('aria-current')).toBeNull();
      expect(second.getAttribute('aria-current')).toBeNull();

      expect(fireEvent.click(first)).toBe(false);
      expect(validate).toHaveBeenNthCalledWith(1, { ...identity, key, value: chosen, reason: 'gesture', applicable: expect.any(Function) });
      expect(openUrl).toHaveBeenCalledExactlyOnceWith(literalUrl);
      expect(writeText).toHaveBeenCalledExactlyOnceWith(literalCopy);
      expect(onViewStateChange).toHaveBeenCalledExactlyOnceWith({ trigger: { kind: 'click' }, key: 'table', value: 'First' });
      expect(port.refreshRequests).toMatchObject([refresh]);
      expect(document.activeElement).toBe(first);
      expect(second.getAttribute('aria-current')).toBe('true');

      for (const [index, [scenario]] of outcomes.slice(1, -2).entries()) {
        expect(fireEvent.keyDown(second, { key: 'Enter' }), scenario).toBe(false);
        expect(validate, scenario).toHaveBeenNthCalledWith(index + 2, {
          ...identity, key, value: refused, reason: 'gesture', applicable: expect.any(Function),
        });
        expect(second.getAttribute('aria-current'), scenario).toBe('true');
        expect(gestureOrder, scenario).toBe(1);
      }
      expect(writeText).toHaveBeenLastCalledWith('');
      expect(port.refreshRequests.at(-1)).toMatchObject(refresh);
      expect(onViewStateChange).toHaveBeenLastCalledWith({
        trigger: { kind: 'key', key: 'Enter' }, key: 'table', value: 'Second',
      });
      expect(fireEvent.keyDown(first, { key: 'Escape' })).toBe(false);
      expect(second.getAttribute('aria-current')).toBeNull();
      expect(document.activeElement).toBe(first);
      expect(fireEvent.keyDown(first, { key: 'Escape' })).toBe(false);
      expect(validate.mock.calls.slice(5)).toEqual([
        [{ ...identity, key, value: null, reason: 'gesture', applicable: expect.any(Function) }],
        [{ ...identity, key, value: null, reason: 'gesture', applicable: expect.any(Function) }],
      ]);
      expect(gestureOrder).toBe(3);
      expect(onViewStateChange).toHaveBeenCalledTimes(5);
      expect(port.refreshRequests).toMatchObject(Array.from({ length: 5 }, () => refresh));
      expect(onTableView).not.toHaveBeenCalled();
      expect(port.resultSends).toHaveLength(1);
      expect(port.kindSends).toHaveLength(1);
      expect([...port.sends, ...port.actions, ...port.creates]).toEqual([]);
    });

    it.each(['no intake', 'unmatched scope', 'no setter'])('keeps Escape and refresh inert without eligibility (%s)', async (reason) => {
      const requestSelection = vi.fn(() => 'accepted' as const);
      const onViewStateChange = vi.fn();
      const { port } = mount(pluginEntry('5', fill), {
        onViewStateChange,
        viewSelection: reason === 'no intake' ? undefined : {
          scope: { hostId: HOST, space: '/work', session: reason === 'unmatched scope' ? 2 : 1 },
          held: new Map([['selected_customer', 0]]),
          requestSelection,
        },
      });
      const result = parseResult([{ value: 0 }])!;
      await act(async () => port.resultSends[0]?.resolve({
        ...resultContent('5', 1, [], 'jira/customer@1'), result, kindHash: KIND_HASH,
      }));
      await act(async () => port.kindSends[0]?.resolve({
        record: { type: 'object' },
        ...(reason === 'no setter' ? {} : { selection: { sets: 'selected_customer', value: '/value', schema: {} } }),
        view: {
          node: 'list', item: { node: 'text', value: 'Item' }, on: {
            click: [{ type: 'select', value: '/value' }, { type: 'refresh' }],
            key: { Escape: [{ type: 'set_state', key: 'wrong', value: 'wrong' }] },
          },
        },
      }));
      const row = screen.getByRole('listitem');
      expect(row.hasAttribute('aria-current')).toBe(false);
      expect(fireEvent.click(row)).toBe(false);
      expect(fireEvent.keyDown(row, { key: 'Escape' })).toBe(true);
      expect(requestSelection).not.toHaveBeenCalled();
      expect(onViewStateChange).not.toHaveBeenCalled();
      expect(port.resultSends).toHaveLength(1);
      expect([...port.sends, ...port.actions, ...port.creates]).toEqual([]);
    });

    it.each(['log', 'chart'])('rejects a %s View at Step 2 instead of drawing the registry default', async (node) => {
      const draw = vi.fn<DrawRecords>();
      const { port, section } = mount(pluginEntry('5', fill), { draw });
      await act(async () => port.resultSends[0]?.resolve({ ...resultContent('5'), kindHash: KIND_HASH }));
      await act(async () => port.kindSends[0]?.resolve({ record: 'combine/log@1', view: { node } }));
      expect(screen.getByRole('alert').textContent).toContain(`Step 2 /node: the view at /node names ${node}`);
      expect(state(section())).toBe('render-failed');
      expect(draw).not.toHaveBeenCalled();
      expect(screen.queryByRole('log')).toBeNull();
    });

    it('reports a rejected table factory as Step 3 with no legacy fallback', async () => {
      vi.mocked(lazy.loadRecordsTable).mockRejectedValueOnce(new Error('module unavailable'));
      const draw = vi.fn<DrawRecords>();
      const { port, section } = mount(pluginEntry('5', fill), { draw });
      await act(async () => port.resultSends[0]?.resolve({ ...resultContent('5'), kindHash: KIND_HASH }));
      await act(async () => port.kindSends[0]?.resolve({
        record: 'combine/log@1',
        view: { node: 'table', columns: [{ label: 'Message', cell: { node: 'text', value: '/text' } }] },
      }));
      expect((await screen.findByRole('alert')).textContent).toContain('Step 3 "" (root): The records table renderer is not available.');
      expect(state(section())).toBe('render-failed');
      expect(draw).not.toHaveBeenCalled();
    });

    it('reports a failed relative binding as Step 2 at the result pointer', async () => {
      const { port, section } = mount(pluginEntry('5', fill));
      await act(async () => port.resultSends[0]?.resolve({ ...resultContent('5'), kindHash: KIND_HASH }));
      await act(async () => port.kindSends[0]?.resolve({
        record: 'combine/log@1', view: { node: 'time', value: '/text' },
      }));
      expect(screen.getByRole('alert').textContent).toContain('Step 2 /0/text: the result at /0/text must be an RFC 3339 time');
      expect(state(section())).toBe('render-failed');
      expect(screen.queryByRole('log')).toBeNull();
    });

    it.each([
      ['own schema', { type: 'object' }, 'jira/log@1'],
      ['no shipped renderer', 'combine/detail@1', 'combine/detail@1'],
    ] as const)('uses no default for an empty View with %s', async (_label, record, recordType) => {
      const draw = vi.fn<DrawRecords>();
      const { port, section } = mount(pluginEntry('5', fill), { draw });
      await act(async () => port.resultSends[0]?.resolve({ ...resultContent('5', 2, [], recordType), kindHash: KIND_HASH }));
      await act(async () => port.kindSends[0]?.resolve({ record, view: {} }));
      expect(screen.getByText('This kind has no default renderer.')).toBeTruthy();
      expect(state(section())).toBe('current');
      expect(draw).not.toHaveBeenCalled();
    });

    it.each([
      ['jira/issue@1', {}, false],
      ['jira/customers@1', {
        node: 'table',
        columns: [{ label: 'Customer', filter: true, cell: { node: 'text', value: '/customer' } }],
      }, true],
    ] as const)('shows table-specific cap copy only when the kind draws a table (%s)', async (recordType, view, hasTable) => {
      vi.stubGlobal('ResizeObserver', class {
        observe() {}
        disconnect() {}
      });
      vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(600);
      vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(140);
      const { port } = mount(pluginEntry('5', { ...fill, announce: { recordsCapped: true, records: 1_000 } }));
      const result = parseResult(Array.from({ length: 1_000 }, (_, i) => ({ customer: `Customer ${i}` })))!;
      await act(async () => port.resultSends[0]?.resolve({
        ...resultContent('5', 1, [], recordType), result, kindHash: KIND_HASH,
      }));
      await act(async () => port.kindSends[0]?.resolve({
        record: { type: 'object', properties: { customer: { type: 'string' } } }, view,
      }));
      if (hasTable) {
        // The table folds the cap into its count, with the loaded-rows copy as the part's title.
        expect(await screen.findByRole('grid')).toBeTruthy();
        await waitFor(() => expect(document.querySelector('.records-status .data-panel-loaded')?.textContent)
          .toBe('· first 1,000 loaded'));
        expect(document.querySelector('.records-status .data-panel-loaded')?.getAttribute('title'))
          .toBe('Filters and sort apply to the loaded rows only.');
        expect(screen.queryByText('Showing the first 1,000 records.')).toBeNull();
        expect(screen.queryByText('Filters and sort apply to the loaded rows only.')).toBeNull();
      } else {
        expect(screen.getByText('This kind has no default renderer.')).toBeTruthy();
        expect(screen.queryByText('Filters and sort apply to the loaded rows only.')).toBeNull();
        expect(screen.getByText('Showing the first 1,000 records.')).toBeTruthy();
      }
    });

    it('reveals the prepared relative snapshot before sampling a fresh clock and unsubscribes when retired', async () => {
      const actualLazy = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
      const actualClock = await vi.importActual<typeof viewClock>('../../src/panels/viewClock');
      await actualLazy.renderSource('markdown', 'Warm up Markdown');
      let open = (): void => { throw new Error('gate is not set'); };
      const asset = new Promise<void>((resolve) => { open = resolve; });
      const markdown = vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
        const [outcome] = await Promise.all([actualLazy.renderSource(...args), asset]);
        return outcome;
      });
      markdown.mockClear();
      const atSubscribe: (string | null)[] = [];
      const samples: number[] = [];
      const stop = vi.fn();
      const subscribe = vi.mocked(viewClock.subscribeViewClock).mockImplementationOnce((boundary, notify) => {
        atSubscribe.push(screen.getByText('Seen just now').closest('[data-testid="kind-result-view"]')
          ?.getAttribute('data-view-phase') ?? null);
        const unsubscribe = actualClock.subscribeViewClock(boundary, (sample) => {
          samples.push(sample);
          notify(sample);
        });
        return () => { unsubscribe(); stop(); };
      });
      subscribe.mockClear();

      vi.useFakeTimers();
      vi.setSystemTime(58_500);
      const onViewStateChange = vi.fn();
      const port = new MemoryPanelPort();
      const mounted = mount(pluginEntry('5', fill), {
        port, nativeSession: port.nativeSession, pageAttempts: createPageAttempts(() => true, () => false), onViewStateChange,
      });
      await act(async () => port.resultSends[0]?.resolve({
        ...resultContent('5', 1, [], 'jira/customer@1'), kindHash: KIND_HASH, result: parseResult([{ at: 0 }])!,
      }));
      await act(async () => port.kindSends[0]?.resolve({
        record: { type: 'object' },
        view: { node: 'markdown', value: '**Seen {/at:relative}**', on: {
          appear: { do: [{ type: 'refresh' }] }, disappear: { do: [{ type: 'set_state', key: 'seen', value: 'gone' }] },
        } },
      }));
      const staging = screen.getByTestId('kind-result-view');
      expect(staging.dataset.viewPhase).toBe('preparing');
      expect(staging.childElementCount).toBe(0);
      const advance = (milliseconds: number) => act(async () => { await vi.advanceTimersByTimeAsync(milliseconds); });
      await advance(2_000);
      expect(subscribe).not.toHaveBeenCalled();
      expect(markdown.mock.calls).toEqual([['markdown', '**Seen just now**']]);

      await act(async () => { open(); await markdown.mock.results[0]?.value; });
      await act(async () => { await markdown.mock.results[1]?.value; });
      expect(screen.getByTestId('kind-result-view')).toBe(staging);
      expect(atSubscribe).toEqual(['drawn']);
      expect(subscribe).toHaveBeenCalledExactlyOnceWith(60_000, expect.any(Function));
      expect(samples).toEqual([60_500]);
      expect(screen.getByText('Seen 1 min ago')).toBeTruthy();
      expect(markdown.mock.calls).toEqual([
        ['markdown', '**Seen just now**'], ['markdown', '**Seen 1 min ago**'],
      ]);

      mounted.rerender(pluginEntry(null));
      expect(staging.isConnected).toBe(false);
      expect(stop).toHaveBeenCalledTimes(1);
      await advance(60_000);
      expect(samples).toEqual([60_500]);
      expect(markdown).toHaveBeenCalledTimes(2);
      expect(port.refreshRequests).toEqual([]);
      expect(onViewStateChange).not.toHaveBeenCalled();
    });

    it('updates the live table and sanitized Markdown on shared second and minute ticks without reopening the draw', async () => {
      const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
      const tableAsset = actual.loadRecordsTable();
      const renderMarkdown = vi.mocked(lazy.renderSource);
      renderMarkdown.mockClear();
      const pending = new Map<string, (outcome: RenderOutcome) => void>();
      renderMarkdown.mockImplementation(async (renderer, source) => {
        if (source.includes('1 min ago') || source.includes('2 min ago') || source.includes('3 min ago')) {
          return new Promise((resolve) => pending.set(source, resolve));
        }
        return actual.renderSource(renderer, source);
      });
      await tableAsset;

      vi.useFakeTimers();
      vi.setSystemTime(58_500);
      vi.stubGlobal('ResizeObserver', class {
        observe() {}
        disconnect() {}
      });
      vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(140);
      vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(600);
      const { port, section } = mount(pluginEntry('5', fill));
      const result = parseResult([{ at: 0, customer: 'Ada' }])!;
      await act(async () => port.resultSends[0]?.resolve({
        ...resultContent('5', 1, [], 'jira/customer@1'), result, kindHash: KIND_HASH,
      }));
      await act(async () => port.kindSends[0]?.resolve({
        record: { type: 'object' },
        view: { node: 'stack', children: [
          { node: 'table', columns: [
            { label: 'Customer', cell: { node: 'text', value: '/customer' }, filter: true },
            { label: 'Age', cell: { node: 'time', value: '/at' } },
          ] },
          { node: 'markdown', value: '**Seen {/at:relative}**' },
        ] },
      }));
      await act(async () => { await renderMarkdown.mock.results[0]?.value; });
      const drawn = screen.getByTestId('kind-result-view');
      const grid = screen.getByRole('grid');
      const ageCell = within(grid).getAllByRole('gridcell')[1]!;
      expect(ageCell.textContent).toBe('just now');
      expect(screen.getByText('Seen just now')).toBeTruthy();
      fireEvent.click(screen.getByRole('button', { name: 'Filter Customer' }));
      const dialog = screen.getByRole('dialog');
      const search = within(dialog).getByRole('searchbox');
      search.focus();
      fireEvent.input(search, { target: { value: 'Ada' } });

      const stable = () => {
        expect(screen.getByTestId('kind-result-view')).toBe(drawn);
        expect(drawn.dataset.viewPhase).toBe('drawn');
        expect(screen.getByRole('grid')).toBe(grid);
        expect(screen.getByRole('dialog')).toBe(dialog);
        expect(document.activeElement).toBe(search);
        expect(state(section())).toBe('current');
        expect(port.resultSends).toHaveLength(1);
        expect(port.kindSends).toHaveLength(1);
      };
      const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
      await advance(500);
      expect(renderMarkdown.mock.calls).toEqual([['markdown', '**Seen just now**']]);
      expect(ageCell.textContent).toBe('just now');
      await advance(1_000);
      expect(within(grid).getAllByRole('gridcell')[1]?.textContent).toBe('1 min ago');
      expect(screen.getByText('Loading Markdown…')).toBeTruthy();
      stable();

      await advance(60_000);
      expect(within(grid).getAllByRole('gridcell')[1]?.textContent).toBe('2 min ago');
      const stale = await actual.renderSource('markdown', '**Obsolete batch**');
      await act(() => pending.get('**Seen 1 min ago**')?.(stale));
      expect(screen.queryByText('Obsolete batch')).toBeNull();
      expect(screen.getByText('Loading Markdown…')).toBeTruthy();
      const fresh = await actual.renderSource('markdown', '**Seen 2 min ago**');
      await act(() => pending.get('**Seen 2 min ago**')?.(fresh));
      expect(screen.getByText('Seen 2 min ago')).toBeTruthy();
      stable();

      await advance(60_000);
      await act(() => pending.get('**Seen 3 min ago**')?.({ ok: false, error: { message: 'sanitizer refused' } }));
      expect(screen.getByRole('alert').textContent).toContain('Step 3/children/1/text: Markdown: sanitizer refused');
      expect(within(grid).getAllByRole('gridcell')[1]?.textContent).toBe('3 min ago');
      stable();

      await advance(60_000);
      await act(async () => { await renderMarkdown.mock.results.at(-1)?.value; });
      expect(screen.getByText('Seen 4 min ago')).toBeTruthy();
      expect(screen.queryByRole('alert')).toBeNull();
      expect(renderMarkdown.mock.calls.map(([, source]) => source)).toEqual([
        '**Seen just now**', '**Seen 1 min ago**', '**Seen 2 min ago**', '**Seen 3 min ago**', '**Seen 4 min ago**',
      ]);
      stable();
    });
  });

  it('draws a static records panel and reports the render', async () => {
    const entry: PanelEntry = { kind: 'listed', summary: staticSummary('3') };
    const { port, section } = mount(entry);
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve(staticContent('3')));
    await waitFor(() => expect(state(section())).toBe('current'));
    await waitFor(() => expect(port.reports).toHaveLength(1));
    expect(port.reports[0]?.report).toMatchObject({ panel: 'p', revision: '3', status: 'rendered' });
  });

  describe('a log pause', () => {
    function scrollUp(scroller: HTMLElement) {
      Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 1000 });
      Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 200 });
      scroller.scrollTop = 100;
      fireEvent.wheel(scroller);
      fireEvent.scroll(scroller);
    }

    async function shownLog(count: number) {
      const mounted = mount(pluginEntry('5'));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
      act(() => mounted.port.resultSends[0]?.resolve(resultContent('5', count)));
      await waitFor(() => expect(state(mounted.section())).toBe('current'));
      return mounted;
    }

    async function newerResult(mounted: Awaited<ReturnType<typeof shownLog>>, id: string, count: number) {
      mounted.rerender(pluginEntry(id));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(Number(id) / 3));
      act(() => mounted.port.resultSends[Number(id) / 3 - 1]?.resolve(resultContent(id, count)));
    }

    const toggle = (section: HTMLElement) =>
      section.querySelector('.records-log-pause') as HTMLButtonElement;

    it('holds_a_new_result_while_paused_and_counts_its_new_lines', async () => {
      const mounted = await shownLog(2);
      const log = mounted.section().querySelector('.records-log') as HTMLElement;
      toggle(mounted.section()).click();
      await newerResult(mounted, '6', 5);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toBe('Paused · 3 new · Resume'));
      expect(mounted.section().querySelector('.records-log')).toBe(log);
      expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(2);
      expect(toggle(mounted.section()).getAttribute('aria-label')).toBe('Resume log, 3 new lines');
    });

    it('can resume the last held log while the next result is still being fetched', async () => {
      const mounted = await shownLog(2);
      fireEvent.click(screen.getByRole('button', { name: 'Pause log' }));
      mounted.rerender(pluginEntry('6'));
      await act(async () => mounted.port.resultSends[1]?.resolve(resultContent('6', 3)));
      await screen.findByRole('button', { name: 'Resume log, 1 new line' });
      mounted.rerender(pluginEntry('7'));
      fireEvent.click(screen.getByRole('button', { name: 'Resume log, 1 new line' }));
      expect(screen.getByText('line 2')).toBeTruthy();
      expect(screen.getByText(/loading newer/)).toBeTruthy();
      await act(async () => mounted.port.resultSends[2]?.resolve(resultContent('7', 4)));
      expect(await screen.findByText('line 3')).toBeTruthy();
    });

    it('holds_a_new_result_while_paused_by_scrolling', async () => {
      const mounted = await shownLog(2);
      scrollUp(mounted.section().querySelector('[role="log"]') as HTMLElement);
      await newerResult(mounted, '6', 4);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toBe('Paused · 2 new · Resume'));
      expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(2);
    });

    it('resume_draws_the_latest_held_result_and_follows_the_tail', async () => {
      const mounted = await shownLog(2);
      toggle(mounted.section()).click();
      await newerResult(mounted, '6', 4);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toContain('2 new'));
      await newerResult(mounted, '9', 7);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toContain('5 new'));
      toggle(mounted.section()).click();
      expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(7);
      expect(toggle(mounted.section()).textContent).toBe('Pause');
      const scroller = mounted.section().querySelector('[role="log"]') as HTMLElement;
      Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 1000 });
      await newerResult(mounted, '12', 8);
      await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(8));
    });

    it('scrolling_back_to_the_end_draws_the_held_result', async () => {
      const mounted = await shownLog(2);
      const scroller = mounted.section().querySelector('[role="log"]') as HTMLElement;
      scrollUp(scroller);
      await newerResult(mounted, '6', 4);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toContain('2 new'));
      scroller.scrollTop = 800;
      fireEvent.scroll(scroller);
      expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(4);
    });

    it('keeps_the_header_notices_on_the_shown_result_until_resume', async () => {
      const mounted = await shownLog(2);
      toggle(mounted.section()).click();
      mounted.rerender(pluginEntry('6'));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
      act(() =>
        mounted.port.resultSends[1]?.resolve(resultContent('6', 4, [{ source: 'jira', code: 'timeout', message: 'slow' }])),
      );
      await waitFor(() => expect(toggle(mounted.section()).textContent).toBe('Paused · 2 new · Resume'));
      expect(mounted.section().textContent).not.toContain('Some sources failed');
      toggle(mounted.section()).click();
      await waitFor(() => expect(mounted.section().textContent).toContain('Some sources failed: jira (timeout).'));
      expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(4);
    });

    it('a_completed_hold_leaves_the_header_on_the_shown_result_and_is_not_loading', async () => {
      const mounted = await shownLog(2);
      toggle(mounted.section()).click();
      mounted.rerender(pluginEntry('6'));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
      // While the newer result is pulled, the header says so.
      expect(mounted.section().querySelector('.data-panel-pending')?.textContent).toBe('· loading newer…');
      act(() =>
        mounted.port.resultSends[1]?.resolve(resultContent('6', 4, [{ source: 'jira', code: 'timeout', message: 'slow' }])),
      );
      await waitFor(() => expect(toggle(mounted.section()).textContent).toBe('Paused · 2 new · Resume'));
      const text = mounted.section().textContent ?? '';
      expect(state(mounted.section())).toBe('current');
      expect(text).not.toContain('Loading');
      expect(text).not.toContain('Some sources failed');
      toggle(mounted.section()).click();
      await waitFor(() => expect(mounted.section().textContent).toContain('Some sources failed: jira (timeout).'));
      expect(mounted.section().textContent).not.toContain('Loading');
    });

    it('a_resume_that_adds_a_notice_follows_the_tail_and_is_not_paused_again', async () => {
      const mounted = await shownLog(2);
      toggle(mounted.section()).click();
      mounted.rerender(pluginEntry('6'));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
      act(() =>
        mounted.port.resultSends[1]?.resolve(resultContent('6', 4, [{ source: 'jira', code: 'timeout', message: 'slow' }])),
      );
      await waitFor(() => expect(toggle(mounted.section()).textContent).toContain('2 new'));
      toggle(mounted.section()).click();
      await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(4));
      const scroller = mounted.section().querySelector('[role="log"]') as HTMLElement;
      Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 1000 });
      Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 172 });
      scroller.scrollTop = 800;
      fireEvent.scroll(scroller);
      expect(toggle(mounted.section()).textContent).toBe('Pause');
      expect(scroller.scrollTop).toBe(1000);
    });

    it('keeps_the_focus_on_the_pause_button_across_a_resume', async () => {
      const mounted = await shownLog(2);
      toggle(mounted.section()).focus();
      toggle(mounted.section()).click();
      await newerResult(mounted, '6', 4);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toContain('2 new'));
      toggle(mounted.section()).focus();
      toggle(mounted.section()).click();
      await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(4));
      expect(document.activeElement).toBe(toggle(mounted.section()));
    });

    it('does_not_take_the_focus_on_a_resume_when_it_was_elsewhere', async () => {
      const mounted = await shownLog(2);
      const other = document.createElement('input');
      document.body.append(other);
      toggle(mounted.section()).click();
      await newerResult(mounted, '6', 4);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toContain('2 new'));
      other.focus();
      toggle(mounted.section()).click();
      await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(4));
      expect(document.activeElement).toBe(other);
      other.remove();
    });

    it('keeps_the_focus_on_the_scroller_when_scrolling_back_to_the_end', async () => {
      const mounted = await shownLog(2);
      const scroller = mounted.section().querySelector('[role="log"]') as HTMLElement;
      scrollUp(scroller);
      await newerResult(mounted, '6', 4);
      await waitFor(() => expect(toggle(mounted.section()).textContent).toContain('2 new'));
      scroller.focus();
      scroller.scrollTop = 800;
      fireEvent.scroll(scroller);
      await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(4));
      expect(document.activeElement).toBe(mounted.section().querySelector('[role="log"]'));
    });
  });

  describe('a streaming log', () => {
    const records = (from: number, count: number) =>
      Array.from({ length: count }, (_, i) => ({ at: '10:00:00', text: `new ${from + i}` }));
    const lineCount = (section: HTMLElement) => section.querySelectorAll('.records-log-line').length;

    async function shownLog(resultId = '5') {
      const mounted = mount(pluginEntry(resultId));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
      act(() => mounted.port.resultSends[0]?.resolve(resultContent(resultId)));
      await waitFor(() => expect(state(mounted.section())).toBe('current'));
      return mounted;
    }

    function outsideInput(): HTMLInputElement {
      const input = document.createElement('input');
      document.body.append(input);
      input.focus();
      return input;
    }

    afterEach(() => document.body.replaceChildren());

    it('draws_an_append_with_no_fetch_round_trip', async () => {
      const { port, section } = await shownLog();
      act(() => port.emitAppend(HOST, '/work', 'p', '5' as DecimalU64, '0' as DecimalU64, records(0, 3), '2' as DecimalU64));
      expect(lineCount(section())).toBe(5);
      expect(section().textContent).toContain('new 2');
      expect(section().textContent).toContain('2 lines dropped');
      expect(port.resultSends).toHaveLength(1);
    });

    it('buffers until a matching exact empty View selects Log and keeps pause and append controls', async () => {
      const { port, section } = mount(pluginEntry('5'));
      const append = (from: string, count: number) => act(() => port.emitAppend(
        HOST, '/work', 'p', '5' as DecimalU64, from as DecimalU64, records(Number(from), count),
      ));
      await act(async () => port.resultSends[0]?.resolve({ ...resultContent('5'), kindHash: KIND_HASH }));
      append('0', 3);
      expect(screen.queryByRole('log')).toBeNull();
      await act(async () => port.kindSends[0]?.resolve({ record: 'combine/log@1', view: {} }));
      await screen.findByRole('log');
      expect(lineCount(section())).toBe(5);
      fireEvent.click(screen.getByRole('button', { name: 'Pause log' }));
      append('3', 1);
      expect(lineCount(section())).toBe(5);
      fireEvent.click(screen.getByRole('button', { name: 'Resume log, 1 new line' }));
      expect(lineCount(section())).toBe(6);
      expect(port.resultSends).toHaveLength(1);
    });

    it('keeps the old rows, age, and drop notice until the held registry Log is resumed', async () => {
      const mounted = mount(pluginEntry('5', { announce: { asOfMs: NOW - 300_000 } }));
      const { port, section } = mounted;
      await act(async () => port.resultSends[0]?.resolve({
        ...resultContent('5'), kindHash: KIND_HASH, linesDropped: '2' as DecimalU64,
      }));
      await act(async () => port.kindSends[0]?.resolve({ record: 'combine/log@1', view: {} }));
      const log = await screen.findByRole('log');
      const age = () => section().querySelector('.data-panel-detail')?.textContent;
      expect(screen.getByText('2 lines dropped')).toBeTruthy();
      expect(age()).toBe('· updated 5 min ago');
      fireEvent.click(screen.getByRole('button', { name: 'Pause log' }));
      mounted.rerender(pluginEntry('6'));
      const append = (from: string, text: string, dropped: string) => act(() => port.emitAppend(
        HOST, '/work', 'p', '6' as DecimalU64, from as DecimalU64, [{ text }], dropped as DecimalU64,
      ));
      append('0', 'buffered before hold', '8');
      await act(async () => port.resultSends[1]?.resolve({
        ...resultContent('6', 4), kindHash: KIND_HASH, linesDropped: '7' as DecimalU64,
      }));
      await screen.findByRole('button', { name: 'Resume log, 3 new lines' });
      append('1', 'buffered while held', '9');

      expect(screen.getByRole('log')).toBe(log);
      expect(lineCount(section())).toBe(2);
      expect(screen.getByText('2 lines dropped')).toBeTruthy();
      expect(screen.queryByText('9 lines dropped')).toBeNull();
      expect(age()).toBe('· updated 5 min ago');
      fireEvent.click(screen.getByRole('button', { name: 'Resume log, 4 new lines' }));
      expect(screen.getByRole('log')).not.toBe(log);
      expect(lineCount(section())).toBe(6);
      expect(screen.getByText('buffered before hold')).toBeTruthy();
      expect(screen.getByText('buffered while held')).toBeTruthy();
      expect(screen.getByText('9 lines dropped')).toBeTruthy();
      expect(screen.queryByText('2 lines dropped')).toBeNull();
      expect(age()).toBe('· updated just now');
      expect(port.resultSends).toHaveLength(2);
    });

    it('resyncs a nonempty View by exact base, ignores duplicates, and rejects a new hash for the same ID', async () => {
      const { port } = mount(pluginEntry('5'));
      const append = (resultId: string, from: string, text: string) => act(() => port.emitAppend(
        HOST, '/work', 'p', resultId as DecimalU64, from as DecimalU64, [{ text }],
      ));
      const base = { ...resultContent('5'), kindHash: KIND_HASH };
      await act(async () => port.resultSends[0]?.resolve(base));
      await act(async () => port.kindSends[0]?.resolve({
        record: 'combine/log@1', view: { node: 'list', item: { node: 'text', value: '/text' } },
      }));
      const first = screen.getByTestId('kind-result-view');
      expect(screen.queryByRole('log')).toBeNull();
      append('6', '0', 'not our result');
      expect(port.resultSends).toHaveLength(1);
      append('5', '0', 'no direct append');
      expect(port.resultSends[1]?.resultId).toBe('5');
      expect(screen.queryByText('no direct append')).toBeNull();
      await act(async () => port.resultSends[1]?.resolve(base));
      expect(screen.getByTestId('kind-result-view')).toBe(first);

      append('5', '0', 'still no direct append');
      const advanced = { ...base, result: logResult(3), appended: '1' as DecimalU64 };
      await act(async () => port.resultSends[2]?.resolve(advanced));
      expect(screen.getByText('line 2')).toBeTruthy();
      expect(port.kindSends).toHaveLength(1);
      const second = screen.getByTestId('kind-result-view');
      append('5', '0', 'duplicate');
      expect(port.resultSends).toHaveLength(3);
      append('5', '1', 'new tail');
      await act(async () => port.resultSends[3]?.resolve({ ...advanced, kindHash: 'b2'.repeat(32) }));
      expect(screen.getByRole('alert').textContent).toContain('The kind of this result changed.');
      expect(second.dataset.greyed).toBe('true');
      expect(screen.getByTestId('kind-result-view')).toBe(second);
      expect(port.kindSends).toHaveLength(1);
    });

    it('ignores_an_append_for_another_panel_or_result', async () => {
      const { port, section } = await shownLog();
      act(() => port.emitAppend(HOST, '/work', 'other', '5' as DecimalU64, '0' as DecimalU64, records(0, 1)));
      act(() => port.emitAppend(HOST, '/work', 'p', '9' as DecimalU64, '0' as DecimalU64, records(0, 1)));
      expect(lineCount(section())).toBe(2);
      expect(port.resultSends).toHaveLength(1);
    });

    it('holds_appends_while_paused_and_draws_them_on_resume', async () => {
      const { port, section } = await shownLog();
      const toggle = () => section().querySelector('.records-log-pause') as HTMLButtonElement;
      toggle().click();
      act(() => port.emitAppend(HOST, '/work', 'p', '5' as DecimalU64, '0' as DecimalU64, records(0, 3)));
      await waitFor(() => expect(toggle().textContent).toBe('Paused · 3 new · Resume'));
      expect(lineCount(section())).toBe(2);
      toggle().click();
      expect(lineCount(section())).toBe(5);
      expect(port.resultSends).toHaveLength(1);
    });

    it('a_gap_pulls_the_result_again_and_leaves_the_focus_outside_alone', async () => {
      const { port, section } = await shownLog();
      const input = outsideInput();
      const log = section().querySelector('.records-log');
      act(() => port.emitAppend(HOST, '/work', 'p', '5' as DecimalU64, '4' as DecimalU64, records(0, 1)));
      await waitFor(() => expect(port.resultSends).toHaveLength(2));
      expect(port.resultSends[1]).toMatchObject({ resultId: '5' });
      act(() => port.resultSends[1]?.resolve({ ...resultContent('5', 6), appended: '5' as DecimalU64 }));
      await waitFor(() => expect(lineCount(section())).toBe(6));
      expect(section().querySelector('.records-log')).not.toBe(log);
      expect(document.activeElement).toBe(input);
    });

    it('a_gap_moves_the_focus_to_the_new_scroller_when_it_was_on_the_old_one', async () => {
      const { port, section } = await shownLog();
      const old = section().querySelector('[role="log"]') as HTMLElement;
      old.focus();
      act(() => port.emitAppend(HOST, '/work', 'p', '5' as DecimalU64, '4' as DecimalU64, records(0, 1)));
      await waitFor(() => expect(port.resultSends).toHaveLength(2));
      act(() => port.resultSends[1]?.resolve({ ...resultContent('5', 6), appended: '5' as DecimalU64 }));
      await waitFor(() => expect(lineCount(section())).toBe(6));
      const next = section().querySelector('[role="log"]');
      expect(next).not.toBe(old);
      expect(document.activeElement).toBe(next);
    });

    it('a_re_base_announcement_leaves_the_focus_outside_alone', async () => {
      const mounted = await shownLog();
      const input = outsideInput();
      mounted.rerender(pluginEntry('6'));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
      act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', 4)));
      await waitFor(() => expect(lineCount(mounted.section())).toBe(4));
      expect(document.activeElement).toBe(input);
    });

    it('a_render_with_buffered_appends_leaves_the_focus_outside_alone', async () => {
      const mounted = mount(pluginEntry('5'));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
      const input = outsideInput();
      act(() => mounted.port.emitAppend(HOST, '/work', 'p', '5' as DecimalU64, '0' as DecimalU64, records(0, 3)));
      act(() => mounted.port.resultSends[0]?.resolve(resultContent('5')));
      await waitFor(() => expect(lineCount(mounted.section())).toBe(5));
      expect(mounted.port.resultSends).toHaveLength(1);
      expect(document.activeElement).toBe(input);
    });

    it('a_fetched_result_carries_its_dropped_count_to_the_view', async () => {
      const mounted = mount(pluginEntry('5'));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
      act(() => mounted.port.resultSends[0]?.resolve({ ...resultContent('5'), linesDropped: '3' as DecimalU64 }));
      await waitFor(() => expect(state(mounted.section())).toBe('current'));
      expect(mounted.section().textContent).toContain('3 lines dropped');
    });

    it('an_append_the_shown_log_cannot_take_pulls_the_result_again', async () => {
      // A draw whose fragment is never bound to the pause leaves nothing shown to append onto.
      const draw: DataPanelProps['draw'] = async () => ({ ok: true, fragment: document.createDocumentFragment() });
      const mounted = mount(pluginEntry('5'), { draw });
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
      act(() => mounted.port.resultSends[0]?.resolve(resultContent('5')));
      await waitFor(() => expect(state(mounted.section())).toBe('current'));
      act(() => mounted.port.emitAppend(HOST, '/work', 'p', '5' as DecimalU64, '0' as DecimalU64, records(0, 1)));
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
      expect(mounted.port.resultSends[1]).toMatchObject({ resultId: '5' });
    });
  });
});
