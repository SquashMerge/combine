import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  PROBE_DEADLINE_MS,
  PROBE_READY_EVENT,
  PROBE_SETTLE_MS,
  withCspProbe,
} from '../../src/ipc/cspProbe';
import type { PanelPort } from '../../src/ipc/port';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { FileBase, PanelRefreshRequest, RenderReport, SelectionMutation } from '../../src/model/panels';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const host = 'host-1' as HostId;
const report = (panel: string, status: RenderReport['status'] = 'rendered'): RenderReport => ({
  space: '/work',
  panel,
  revision: '3' as DecimalU64,
  status,
  error: status === 'rendered' ? null : { code: 'render_error', message: 'bad', line: null, column: null, snippet: null },
});

interface Probe {
  panels: number;
  violations: unknown[];
  count: number;
  notify: (() => void) | null;
}

function install(probe: Probe | null): Window {
  const win = window as unknown as { __COMBINE_CSP_PROBE__?: Probe };
  if (probe === null) delete win.__COMBINE_CSP_PROBE__;
  else win.__COMBINE_CSP_PROBE__ = probe;
  return window;
}

beforeEach(() => {
  vi.useFakeTimers();
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
});

afterEach(() => {
  install(null);
  vi.useRealTimers();
});

describe('withCspProbe', () => {
  it('forwards selection invokes without adding render evidence', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const mutation: SelectionMutation = {
      hostId: host, nativeSession: '1' as DecimalU64, space: '/background', mutation: 'restore-1',
      key: 'selected_issue', valueJson: '{"id":18446744073709551615}', reason: 'restore',
    };
    await expect(port.setSelection(mutation)).resolves.toBe('1');
    expect(inner.selections).toEqual([mutation]);
    expect(inner.reports).toEqual([]);
    expect(invoke).not.toHaveBeenCalled();
  });
  it('forwards page requests without adding render evidence', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const asked = port.requestPage(host, '/work', 'issues', 'c2');
    expect(inner.pageRequests).toMatchObject([{ hostId: host, space: '/work', panel: 'issues', cursor: 'c2' }]);
    inner.pageRequests[0]?.resolve({ outcome: 'superseded' });
    await expect(asked).resolves.toEqual({ outcome: 'superseded' });
    expect(inner.reports).toEqual([]);
    expect(invoke).not.toHaveBeenCalled();
  });
  it('forwards the exact refresh request and cancellation without adding render evidence', async () => {
    const inner = new MemoryPanelPort();
    const forward = vi.spyOn(inner, 'requestPanelRefresh');
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const request: PanelRefreshRequest = {
      hostId: host, nativeSession: '1' as DecimalU64, space: '/work', panel: 'issues',
      resultId: '9007199254740993' as DecimalU64, targetGeneration: '9007199254740995' as DecimalU64,
      provenance: 'automatic',
    };
    const abort = new AbortController();
    const live = () => true;
    const asked = port.requestPanelRefresh(request, abort.signal, live);
    expect(forward).toHaveBeenCalledExactlyOnceWith(request, abort.signal, live);
    abort.abort();
    await expect(asked).rejects.toMatchObject({ message: 'The panel refresh was cancelled.' });
    expect(inner.reports).toEqual([]);
    expect(invoke).not.toHaveBeenCalled();
  });
  it('is_inert_without_the_flag', async () => {
    const port = new MemoryPanelPort();
    const ready = vi.fn();
    window.addEventListener(PROBE_READY_EVENT, ready);
    expect(withCspProbe(port, install(null))).toBe(port);
    await port.reportRender(host, report('a'));
    vi.advanceTimersByTime(PROBE_DEADLINE_MS + PROBE_SETTLE_MS);
    expect(ready).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
    window.removeEventListener(PROBE_READY_EVENT, ready);
  });

  it('reports_the_init_script_buffer_once_after_settling', async () => {
    const violation = { directive: 'img-src', blockedUri: 'https://example.invalid/planted.png' };
    const probe: Probe = { panels: 2, violations: [violation], count: 3, notify: null };
    const ready = vi.fn();
    window.addEventListener(PROBE_READY_EVENT, ready);
    const inner = new MemoryPanelPort();
    const port: PanelPort = withCspProbe(inner, install(probe));
    expect(ready).toHaveBeenCalledTimes(1);
    expect(probe.notify).toBeTypeOf('function');

    await expect(port.reportRender(host, report('a'))).resolves.toBe(true);
    vi.advanceTimersByTime(PROBE_SETTLE_MS * 2);
    expect(invoke).not.toHaveBeenCalled();

    await port.reportRender(host, report('b', 'render_failed'));
    vi.advanceTimersByTime(PROBE_SETTLE_MS - 1);
    probe.notify?.();
    vi.advanceTimersByTime(PROBE_SETTLE_MS - 1);
    expect(invoke).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('csp_probe_report', {
      report: {
        renders: [
          { space: '/work', panel: 'a', revision: '3', status: 'rendered', error: null },
          { space: '/work', panel: 'b', revision: '3', status: 'render_failed', error: 'bad' },
        ],
        violations: [violation],
        violationCount: 3,
        timedOut: false,
      },
    });
    expect(inner.reports).toHaveLength(2);

    vi.advanceTimersByTime(PROBE_DEADLINE_MS);
    expect(invoke).toHaveBeenCalledTimes(1);
    window.removeEventListener(PROBE_READY_EVENT, ready);
  });

  it('forwards_close_and_pin_to_the_wrapped_port', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const closed = port.closePanel(host, '/work', 'a', '7' as DecimalU64);
    const pinned = port.pinPanel(host, '/work', 'b');
    expect(inner.actions.map(({ kind, hostId, space, panel, revision }) => ({ kind, hostId, space, panel, revision }))).toEqual([
      { kind: 'close', hostId: host, space: '/work', panel: 'a', revision: '7' },
      { kind: 'pin', hostId: host, space: '/work', panel: 'b' },
    ]);
    inner.actions.forEach((action) => action.resolve());
    await expect(Promise.all([closed, pinned])).resolves.toEqual([undefined, undefined]);
  });

  it('forwards kind lookups without reporting a render', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const hash = 'ab'.repeat(32);
    const fetched = port.fetchKind(host, hash);
    expect(inner.kindSends).toMatchObject([{ hostId: host, hash }]);
    inner.kindSends[0]?.resolve({ view: {} });
    await expect(fetched).resolves.toEqual({ view: {} });
    vi.advanceTimersByTime(PROBE_SETTLE_MS);
    expect(inner.reports).toEqual([]);
    expect(invoke).not.toHaveBeenCalled();
  });

  it('forwards_open_and_list_to_the_wrapped_port', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const opened = port.openFile(host, '/work', 'docs/plan.md', 't1');
    const listed = port.listFiles(host, '/work');
    expect(inner.opens).toMatchObject([{ hostId: host, space: '/work', path: 'docs/plan.md', tile: 't1' }]);
    expect(inner.lists).toMatchObject([{ hostId: host, space: '/work' }]);
    inner.opens[0]!.resolve('panel-3');
    inner.lists[0]!.resolve({ files: [], truncated: false });
    await expect(opened).resolves.toBe('panel-3');
    await expect(listed).resolves.toEqual({ files: [], truncated: false });
  });

  it('forwards_a_look_at_the_base_to_the_wrapped_port', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const { signal } = new AbortController();
    const asked = port.fetchFileBase(host, '/work', 'plan', '1f', signal);
    expect(inner.bases).toMatchObject([{ hostId: host, space: '/work', panel: 'plan', known: '1f' }]);
    expect(inner.bases[0]!.signal).toBe(signal);
    const found: FileBase = { path: 'docs/plan.md', base: 'main', commit: null, version: { type: 'absent' } };
    inner.bases[0]!.resolve(found);
    await expect(asked).resolves.toEqual(found);
  });

  it('forwards_create_and_save_to_the_wrapped_port', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const created = port.createAndPlace(host, '/work', 'gh@1/prs', { state: 'open' }, 'Pull requests', 't1');
    const saved = port.saveSetting(host, '/work', 'gh.state', 'closed', null);
    expect(inner.creates).toMatchObject([
      { hostId: host, space: '/work', plugin: 'gh@1/prs', params: { state: 'open' }, title: 'Pull requests', tile: 't1' },
    ]);
    expect(inner.saves).toMatchObject([
      { hostId: host, space: '/work', key: 'gh.state', value: 'closed', expected: null },
    ]);
    inner.creates.forEach((send) => send.resolve('panel-3'));
    inner.saves.forEach((send) => send.resolve({ approved: true }));
    await expect(created).resolves.toBe('panel-3');
    await expect(saved).resolves.toEqual({ approved: true });
  });

  it('forwards_the_panel_thread_methods', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const expected = { connectionNumber: '1' as DecimalU64, instance: 'instance-1' };
    const request = { space: '/work', panel: 'p', text: 'Why?' };
    const action = { type: 'close' as const, id: '3' as DecimalU64 };
    const stored = port.sendPanelRequest(host, request, expected);
    const acted = port.actOnPanelThread(host, '/work', 'p', action, expected);
    expect(inner.threadRequests).toMatchObject([{ hostId: host, request, expected }]);
    expect(inner.threadActions).toMatchObject([{ hostId: host, space: '/work', panel: 'p', action, expected }]);
    const draft = { space: '/work', panel: 'p', id: '4' as DecimalU64, text: 'Why?' };
    const saved = port.savePanelDraft(host, draft, expected);
    expect(inner.threadDrafts).toMatchObject([{ hostId: host, draft, expected }]);
    inner.threadDrafts.forEach((send) => send.resolve('4' as DecimalU64));
    await expect(saved).resolves.toEqual({ id: '4', differs: false });
    inner.threadRequests.forEach((send) => send.resolve('3' as DecimalU64));
    inner.threadActions.forEach((send) => send.resolve());
    await expect(stored).resolves.toEqual({ id: '3', differs: false });
    await expect(acted).resolves.toBeUndefined();
  });

  it('reports_timed_out_at_the_deadline', async () => {
    const probe: Probe = { panels: 2, violations: [], count: 0, notify: null };
    const port = withCspProbe(new MemoryPanelPort(), install(probe));
    await port.reportRender(host, report('only'));
    vi.advanceTimersByTime(PROBE_DEADLINE_MS - 1);
    expect(invoke).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('csp_probe_report', {
      report: {
        renders: [{ space: '/work', panel: 'only', revision: '3', status: 'rendered', error: null }],
        violations: [],
        violationCount: 0,
        timedOut: true,
      },
    });
  });

  it('forwards_the_data_panel_methods', async () => {
    const inner = new MemoryPanelPort();
    const port = withCspProbe(inner, install({ panels: 1, violations: [], count: 0, notify: null }));
    const result = port.fetchResult(host, '/work', 'p', '5' as DecimalU64, true);
    const manifest = port.fetchExecutionManifest(host, '/work', 'p');
    const approved = port.approvePanel(host, '/work', 'p', 'ab'.repeat(32));
    expect(inner.resultSends).toMatchObject([{ panel: 'p', resultId: '5' }]);
    expect(inner.manifestSends).toMatchObject([{ panel: 'p' }]);
    expect(inner.actions).toMatchObject([{ kind: 'approve', panel: 'p', manifestHash: 'ab'.repeat(32) }]);
    inner.actions.forEach((action) => action.resolve());
    await expect(approved).resolves.toBeUndefined();
    void result.catch(() => undefined);
    void manifest.catch(() => undefined);
  });
});
