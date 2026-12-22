import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import {
  PanelRequestError,
  type PanelEntry,
  type PanelResultContent,
  type PanelState,
  type PanelSummary,
  type PluginPanel,
  type ResultAnnouncement,
} from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, RETRY_SETTLE_MS, type DataPanelProps } from '../../src/panels/DataPanel';
import { createPageAttempts } from '../../src/panels/laterPages';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const NOW = Date.parse('2026-12-01T12:00:00Z');
const HOST = 'host-1' as HostId;
const NATIVE = '1' as DecimalU64;
const TIMEOUT = { code: 'source_timeout', message: 'jira timed out after 10 s', line: null, column: null, snippet: null };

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

function entry(
  resultId: string | null,
  options: { state?: PanelState; error?: PanelSummary['error']; announce?: Partial<ResultAnnouncement>; plugin?: Partial<PluginPanel> } = {},
): PanelEntry {
  return {
    kind: 'listed',
    summary: {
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
        refresh: { policy: 'manual', intervalSecs: null },
        manifestHash: 'abc',
        announcement: resultId === null ? null : announcement(resultId, options.announce),
        ...options.plugin,
      },
    },
  };
}

const failed = (error: PanelSummary['error'] = TIMEOUT, failedGeneration = '9') =>
  entry(null, { state: 'failed', error, plugin: { failedGeneration: failedGeneration as DecimalU64 } });

function content(resultId: string): PanelResultContent {
  const descriptor = parseDescriptor({ record_type: 'combine/log@1' });
  const result = parseResult({
    type: 'combine/log@1',
    records: [{ at: '10:00:00', title: 't', level: 'info', text: `line of ${resultId}` }],
    as_of: new Date(NOW - 5_000).toISOString(),
  });
  if (descriptor === null || result === null) throw new Error('bad fixture');
  return {
    space: '/work', panel: 'p', resultId: resultId as DecimalU64, descriptorHash: 'h', kindHash: null,
    descriptor, result, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}

/** A tile's data panel with a live watch whose offer follows the entry it is given. */
function mount(first: PanelEntry, overrides: Partial<DataPanelProps> = {}) {
  const port = new MemoryPanelPort();
  let offered: PanelEntry = first;
  const pageAttempts = createPageAttempts(
    () => true,
    () => true,
    () => offered.kind === 'listed' ? offered.summary.plugin?.announcement ?? null : null,
  );
  const props = (next: PanelEntry, more: Partial<DataPanelProps> = {}): DataPanelProps => ({
    hostId: HOST, space: '/work', panelId: 'p', focused: false, entry: next, session: 1, nativeSession: NATIVE,
    pageAttempts, connected: true, now: () => NOW, port, ...overrides, ...more,
  });
  const view = render(<DataPanel {...props(first)} />);
  return {
    port,
    rerender(next: PanelEntry, more: Partial<DataPanelProps> = {}) {
      offered = next;
      view.rerender(<DataPanel {...props(next, more)} />);
    },
    section: () => view.container.querySelector('section.data-panel') as HTMLElement,
  };
}

const retryButton = () => screen.getByRole('button', { name: 'Retry' });
const note = (section: HTMLElement) => section.querySelector('.data-panel-pending')?.textContent ?? '';

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

describe('Retry on a failed panel (#425)', () => {
  it('sends one resultless gesture, says retrying while in flight, then shows the fetched result as Current', async () => {
    const panel = mount(failed());
    expect(panel.section().getAttribute('data-view-state')).toBe('failed');
    expect(screen.getByText('jira timed out after 10 s')).toBeTruthy();
    const button = retryButton();
    expect(button.getAttribute('aria-disabled')).toBeNull();
    expect(document.activeElement).toBe(document.body);
    expect(panel.port.refreshRequests).toHaveLength(0);

    fireEvent.click(button);
    expect(panel.port.refreshRequests).toHaveLength(1);
    const [sent] = panel.port.refreshRequests;
    expect(sent).toMatchObject({
      hostId: HOST, nativeSession: NATIVE, space: '/work', panel: 'p', revision: '1', targetGeneration: '9',
      provenance: 'gesture',
    });
    expect(sent).not.toHaveProperty('resultId');
    expect(note(panel.section())).toBe('· retrying…');
    expect(retryButton().getAttribute('aria-disabled')).toBe('true');

    fireEvent.click(retryButton());
    expect(panel.port.refreshRequests).toHaveLength(1);
    await act(async () => sent!.resolve({ outcome: 'admitted' }));
    expect(note(panel.section())).toBe('· retrying…');
    expect(retryButton().getAttribute('aria-disabled')).toBe('true');

    panel.rerender(entry('7'));
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
    expect(panel.section().getAttribute('data-view-state')).toBe('loading');
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
    expect(panel.port.resultSends[0]!.resultId).toBe('7');
    await act(async () => panel.port.resultSends[0]!.resolve(content('7')));
    await waitFor(() => expect(panel.section().getAttribute('data-view-state')).toBe('current'));
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
    expect(panel.port.refreshRequests).toHaveLength(1);
  });

  it('is a focusable native button that keeps the focus while in flight and never takes it on render', async () => {
    const outside = document.createElement('input');
    document.body.append(outside);
    outside.focus();
    const panel = mount(failed());
    expect(document.activeElement).toBe(outside);
    panel.rerender(failed({ ...TIMEOUT, message: 'jira timed out after 20 s' }));
    expect(document.activeElement).toBe(outside);

    const button = retryButton();
    expect(button.tagName).toBe('BUTTON');
    expect(button.getAttribute('type')).toBe('button');
    expect(button.tabIndex).toBe(0);
    expect(button.hasAttribute('disabled')).toBe(false);
    button.focus();
    // A native button's Enter or Space is a click on it.
    fireEvent.click(button);
    expect(panel.port.refreshRequests).toHaveLength(1);
    expect(document.activeElement).toBe(button);
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(button.hasAttribute('disabled')).toBe(false);
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
    expect(document.activeElement).toBe(button);
  });

  it('shows the failure again with Retry once an admitted retry changed nothing for the settle time', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const panel = mount(failed());
    fireEvent.click(retryButton());
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
    await act(async () => { vi.advanceTimersByTime(RETRY_SETTLE_MS - 1); });
    expect(note(panel.section())).toBe('· retrying…');
    await act(async () => { vi.advanceTimersByTime(1); });
    expect(note(panel.section())).toBe('');
    expect(panel.section().getAttribute('data-view-state')).toBe('failed');
    expect(retryButton().getAttribute('aria-disabled')).toBeNull();
    fireEvent.click(retryButton());
    expect(panel.port.refreshRequests).toHaveLength(2);
  });

  it('ends the retry at once when the run fails again, even with the same message', async () => {
    const panel = mount(failed());
    fireEvent.click(retryButton());
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
    panel.rerender(failed(TIMEOUT, '10'));
    expect(note(panel.section())).toBe('');
    expect(retryButton().getAttribute('aria-disabled')).toBeNull();
    fireEvent.click(retryButton());
    expect(panel.port.refreshRequests[1]).toMatchObject({ targetGeneration: '10', revision: '1' });
  });

  it('ends the retry at once when the run fails again with another message', async () => {
    const panel = mount(failed());
    fireEvent.click(retryButton());
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
    panel.rerender(failed({ ...TIMEOUT, code: 'not_approved', message: 'jira.search is not approved' }));
    expect(note(panel.section())).toBe('');
    expect(screen.getByText('jira.search is not approved')).toBeTruthy();
    expect(retryButton().getAttribute('aria-disabled')).toBeNull();
  });

  it('says why a refused retry was refused, and drops an ignored one quietly', async () => {
    const panel = mount(failed());
    fireEvent.click(retryButton());
    await act(async () => panel.port.refreshRequests[0]!.reject(
      new PanelRequestError('invalid_request', "the panel p isn't approved"),
    ));
    const alert = screen.getByText("Couldn't retry: the panel p isn't approved");
    expect(alert.closest('[role="alert"]')).not.toBeNull();
    expect(note(panel.section())).toBe('');
    expect(retryButton().getAttribute('aria-disabled')).toBeNull();

    fireEvent.click(retryButton());
    expect(screen.queryByText(/Couldn't retry/)).toBeNull();
    await act(async () => panel.port.refreshRequests[1]!.resolve({ outcome: 'ignored' }));
    expect(note(panel.section())).toBe('');
    expect(screen.queryByText(/Couldn't retry/)).toBeNull();
    expect(retryButton().getAttribute('aria-disabled')).toBeNull();
  });

  it('retries Last run failed through the refresh of the drawn result the watch still offers', async () => {
    const panel = mount(entry('5', { announce: { targetGeneration: '3' as DecimalU64 } }));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
    await act(async () => panel.port.resultSends[0]!.resolve(content('5')));
    await waitFor(() => expect(panel.section().getAttribute('data-view-state')).toBe('current'));
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();

    panel.rerender(entry('5', {
      state: 'failed', error: TIMEOUT, announce: { mark: 'failed', targetGeneration: '3' as DecimalU64 },
    }));
    expect(panel.section().getAttribute('data-view-state')).toBe('last-run-failed');
    expect(screen.getByText('Couldn\'t refresh: jira timed out after 10 s')).toBeTruthy();
    fireEvent.click(retryButton());
    expect(panel.port.refreshRequests).toHaveLength(1);
    expect(panel.port.refreshRequests[0]).toMatchObject({
      hostId: HOST, nativeSession: NATIVE, space: '/work', panel: 'p', resultId: '5', targetGeneration: '3',
      provenance: 'gesture',
    });
    expect(panel.port.refreshRequests[0]).not.toHaveProperty('revision');
    expect(note(panel.section())).toBe('· retrying…');
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));

    panel.rerender(entry('6', { announce: { targetGeneration: '4' as DecimalU64 } }));
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.resolve(content('6')));
    await waitFor(() => expect(screen.getByText('line of 6')).toBeTruthy());
    expect(panel.section().getAttribute('data-view-state')).toBe('current');
  });

  it.each(['before', 'after'] as const)(
    'keeps retrying when admission advances the target generation %s its receipt',
    async (when) => {
      const failedAt = (generation: string) => entry('5', {
        state: 'failed', error: TIMEOUT, announce: { mark: 'failed', targetGeneration: generation as DecimalU64 },
      });
      const panel = mount(entry('5', { announce: { targetGeneration: '3' as DecimalU64 } }));
      await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
      await act(async () => panel.port.resultSends[0]!.resolve(content('5')));
      panel.rerender(failedAt('3'));
      fireEvent.click(retryButton());
      const sent = panel.port.refreshRequests[0]!;
      expect(sent.targetGeneration).toBe('3');

      // The host admits the run and lists the same failure and result under a newer generation.
      if (when === 'before') panel.rerender(failedAt('4'));
      await act(async () => sent.resolve({ outcome: 'admitted' }));
      if (when === 'after') panel.rerender(failedAt('4'));
      expect(sent.signal.aborted).toBe(false);
      expect(note(panel.section())).toBe('· retrying…');
      expect(retryButton().getAttribute('aria-disabled')).toBe('true');
      fireEvent.click(retryButton());
      expect(panel.port.refreshRequests).toHaveLength(1);
      expect(screen.queryByText(/Couldn't retry/)).toBeNull();

      // Only the held run's own outcome ends it: here another failure.
      panel.rerender(entry('5', {
        state: 'failed', error: { ...TIMEOUT, message: 'jira timed out after 30 s' },
        announce: { mark: 'failed', targetGeneration: '4' as DecimalU64 },
      }));
      expect(note(panel.section())).toBe('');
      expect(retryButton().getAttribute('aria-disabled')).toBeNull();
    },
  );

  it('offers no Retry while a different failed offer is pulled over the drawn result', async () => {
    const panel = mount(entry('5'));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
    await act(async () => panel.port.resultSends[0]!.resolve(content('5')));
    panel.rerender(entry('6', { state: 'failed', error: TIMEOUT, announce: { mark: 'failed' } }));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
    expect(panel.port.refreshRequests).toHaveLength(0);

    await act(async () => panel.port.resultSends[1]!.resolve(content('6')));
    await waitFor(() => expect(screen.getByText('line of 6')).toBeTruthy());
    expect(panel.section().getAttribute('data-view-state')).toBe('last-run-failed');
    fireEvent.click(retryButton());
    expect(panel.port.refreshRequests[0]).toMatchObject({ resultId: '6', provenance: 'gesture' });
  });

  it('offers no retry while disconnected, without a watch, or for failures a retry cannot fix', () => {
    const offline = mount(failed(), { connected: false });
    expect(retryButton().getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(retryButton());
    expect(offline.port.refreshRequests).toHaveLength(0);
    document.body.replaceChildren();

    const unwatched = mount(failed(), { pageAttempts: undefined });
    expect(retryButton().getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(retryButton());
    expect(unwatched.port.refreshRequests).toHaveLength(0);
    document.body.replaceChildren();

    for (const shown of [
      failed({ ...TIMEOUT, code: 'plugin_missing', message: 'jira@1 is not installed' }),
      failed({ ...TIMEOUT, code: 'kind_missing', message: 'the kind is gone' }),
      entry(null, { state: 'untrusted' }),
      // A result offered but not yet drawn: the panel is loading it.
      entry('5', { state: 'failed', error: TIMEOUT, announce: { mark: 'failed' } }),
      // A failure that names no failed run, such as a settings problem: nothing to rerun.
      entry(null, { state: 'failed', error: { ...TIMEOUT, code: 'invalid_params', message: 'bad project' } }),
    ]) {
      mount(shown);
      expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
      document.body.replaceChildren();
    }
  });

  it('drops an in-flight retry when the host session changes', async () => {
    const panel = mount(failed());
    fireEvent.click(retryButton());
    const sent = panel.port.refreshRequests[0]!;
    panel.rerender(failed(), { nativeSession: '2' as DecimalU64 });
    expect(sent.signal.aborted).toBe(true);
    expect(note(panel.section())).toBe('');
    expect(retryButton().getAttribute('aria-disabled')).toBeNull();
    expect(within(panel.section()).queryByText(/Couldn't retry/)).toBeNull();
  });
});
