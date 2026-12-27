import { invoke } from '@tauri-apps/api/core';
import type { PanelPort } from './port';
import { CSP_PROBE_REPORT_COMMAND } from './names';

export const PROBE_READY_EVENT = 'combine-csp-probe-ready';
export const PROBE_SETTLE_MS = 2_000;
export const PROBE_DEADLINE_MS = 120_000;

/** What the probe build's init script leaves on the window; nothing else sets it. */
interface ProbeBuffer {
  panels: number;
  violations: unknown[];
  count: number;
  notify: (() => void) | null;
}

interface ProbeWindow {
  __COMBINE_CSP_PROBE__?: ProbeBuffer;
}

/**
 * In the CSP probe build only, records each render report and, once the probe's panels have
 * settled (or a deadline passes), sends the buffer to the app once. Without the init script's
 * global it returns the port itself and does nothing.
 */
export function withCspProbe(port: PanelPort, win: Window = window): PanelPort {
  const probe = (win as unknown as ProbeWindow).__COMBINE_CSP_PROBE__;
  if (probe === undefined) return port;

  const renders: Record<string, unknown>[] = [];
  const panels = new Set<string>();
  let settle: ReturnType<typeof setTimeout> | null = null;
  let done = false;

  const finish = (timedOut: boolean): void => {
    if (done) return;
    done = true;
    if (settle !== null) clearTimeout(settle);
    clearTimeout(deadline);
    void invoke(CSP_PROBE_REPORT_COMMAND, {
      report: { renders, violations: probe.violations, violationCount: probe.count, timedOut },
    }).catch(() => undefined);
  };

  const restartSettle = (): void => {
    if (done || panels.size < probe.panels) return;
    if (settle !== null) clearTimeout(settle);
    settle = setTimeout(() => finish(false), PROBE_SETTLE_MS);
  };

  const deadline = setTimeout(() => finish(true), PROBE_DEADLINE_MS);
  probe.notify = restartSettle;
  win.dispatchEvent(new Event(PROBE_READY_EVENT));

  return {
    onPanelsEvent: (listener) => port.onPanelsEvent(listener),
    fetchPanel: (hostId, space, panel, urgent, signal) => port.fetchPanel(hostId, space, panel, urgent, signal),
    fetchResult: (hostId, space, panel, resultId, urgent) =>
      port.fetchResult(hostId, space, panel, resultId, urgent),
    requestPage: (hostId, space, panel, cursor) => port.requestPage(hostId, space, panel, cursor),
    requestPanelRefresh: (request, signal, isLive) => port.requestPanelRefresh(request, signal, isLive),
    emitPanelEvent: (request, signal, isLive) => port.emitPanelEvent(request, signal, isLive),
    fetchKind: (hostId, hash) => port.fetchKind(hostId, hash),
    fetchExecutionManifest: (hostId, space, panel) =>
      port.fetchExecutionManifest(hostId, space, panel),
    approvePanel: (hostId, space, panel, manifestHash) =>
      port.approvePanel(hostId, space, panel, manifestHash),
    closePanel: (hostId, space, panel, revision) => port.closePanel(hostId, space, panel, revision),
    pinPanel: (hostId, space, panel) => port.pinPanel(hostId, space, panel),
    reopenPanel: (hostId, space, panel, tile) => port.reopenPanel(hostId, space, panel, tile),
    createAndPlace: (hostId, space, plugin, params, title, tile) =>
      port.createAndPlace(hostId, space, plugin, params, title, tile),
    openFile: (hostId, space, path, tile) => port.openFile(hostId, space, path, tile),
    listFiles: (hostId, space) => port.listFiles(hostId, space),
    fetchSnippet: (hostId, space, panel, url) => port.fetchSnippet(hostId, space, panel, url),
    listWorktrees: (hostId, space) => port.listWorktrees(hostId, space),
    countWorktree: (hostId, space, panel, path, files) => port.countWorktree(hostId, space, panel, path, files),
    chooseWorktree: (hostId, space, panel, path) => port.chooseWorktree(hostId, space, panel, path),
    fetchFileBase: (hostId, space, panel, known, signal) =>
      port.fetchFileBase(hostId, space, panel, known, signal),
    setSelection: (mutation) => port.setSelection(mutation),
    sendPanelRequest: (hostId, request, expected) => port.sendPanelRequest(hostId, request, expected),
    savePanelDraft: (hostId, draft, expected) => port.savePanelDraft(hostId, draft, expected),
    actOnPanelThread: (hostId, space, panel, action, expected) =>
      port.actOnPanelThread(hostId, space, panel, action, expected),
    saveSetting: (hostId, space, key, value, expected) =>
      port.saveSetting(hostId, space, key, value, expected),
    reportRender(hostId, report) {
      renders.push({
        space: report.space,
        panel: report.panel,
        revision: report.revision,
        status: report.status,
        error: report.error?.message ?? null,
      });
      panels.add(report.panel);
      restartSettle();
      return port.reportRender(hostId, report);
    },
  };
}
