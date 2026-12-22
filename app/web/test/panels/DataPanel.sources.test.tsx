import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry, PanelState } from '../../src/model/panels';
import type { PluginTarget } from '../../src/model/pluginManagement';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { createPageAttempts } from '../../src/panels/laterPages';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const TARGET: PluginTarget = { name: 'jira', scope: { type: 'project', path: '/path/to/project' } };
const LINE = "This plugin has a source you haven't approved on this host.";

function entry(state: PanelState, sourceApproval?: PluginTarget, resultId?: string): PanelEntry {
  return {
    kind: 'listed',
    summary: {
      id: 'p', title: null, renderer: 'records', revision: '1' as DecimalU64, state, createdBy: null,
      lifetime: 'persistent',
      error: { code: 'not_approved', message: 'jira.search is not approved', line: null, column: null, snippet: null },
      plugin: {
        reference: 'jira@1/log', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'abc',
        failedGeneration: '9' as DecimalU64,
        announcement: resultId === undefined ? null : {
          resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '3' as DecimalU64,
          descriptorHash: 'h', recordType: 'combine/log@1', bytes: 10, records: 1, errors: 0, recordsCapped: false,
          asOfMs: 0, finishedMs: 0, mark: state === 'failed' ? 'failed' : 'current',
        },
        ...(sourceApproval === undefined ? {} : { sourceApproval }),
      },
    },
  };
}

function mount(first: PanelEntry, onReviewSources?: (target: PluginTarget, invoker: HTMLButtonElement) => void) {
  const port = new MemoryPanelPort();
  const pageAttempts = createPageAttempts(() => true, () => true, () => null);
  const element = (next: PanelEntry) => (
    <DataPanel hostId={'host-1' as HostId} space="/work" panelId="p" focused={false} entry={next} session={1}
      nativeSession={'1' as DecimalU64} pageAttempts={pageAttempts} connected port={port}
      {...(onReviewSources === undefined ? {} : { onReviewSources })} />
  );
  const view = render(element(first));
  return { port, rerender: (next: PanelEntry) => view.rerender(element(next)) };
}

const review = () => screen.queryByRole('button', { name: 'Review sources' });

afterEach(() => document.body.replaceChildren());

describe('a failed panel whose plugin has a source not approved', () => {
  it('says so and offers its review beside Retry, without taking the focus', () => {
    const onReview = vi.fn();
    const panel = mount(entry('validated'), onReview);
    expect(review()).toBeNull();
    panel.rerender(entry('failed', TARGET));
    expect(screen.getByText(LINE)).toBeTruthy();
    expect(document.activeElement).toBe(document.body);
    const button = review()!;
    expect(button.parentElement).toBe(screen.getByRole('button', { name: 'Retry' }).parentElement);
    fireEvent.click(button);
    expect(onReview).toHaveBeenCalledWith(TARGET, button);
    expect(panel.port.refreshRequests).toHaveLength(0);
  });

  it('keeps Retry where it was when the link goes', () => {
    const panel = mount(entry('failed', TARGET), vi.fn());
    const retry = screen.getByRole('button', { name: 'Retry' });
    retry.focus();
    panel.rerender(entry('failed'));
    expect(review()).toBeNull();
    expect(screen.queryByText(LINE)).toBeNull();
    expect(screen.getByRole('button', { name: 'Retry' })).toBe(retry);
    expect(document.activeElement).toBe(retry);
  });

  it('says so over a result that is still drawn', async () => {
    const onReview = vi.fn();
    const panel = mount(entry('validated', undefined, '5'), onReview);
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
    const descriptor = parseDescriptor({ record_type: 'combine/log@1' })!;
    const result = parseResult({
      type: 'combine/log@1', records: [{ at: '10:00:00', title: 't', level: 'info', text: 'the last good line' }],
      as_of: '2026-12-01T12:00:00Z',
    })!;
    await act(async () => panel.port.resultSends[0]!.resolve({
      space: '/work', panel: 'p', resultId: '5' as DecimalU64, descriptorHash: 'h', kindHash: null, descriptor, result,
      appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    }));
    await waitFor(() => expect(screen.getByText('the last good line')).toBeTruthy());
    expect(review()).toBeNull();

    panel.rerender(entry('failed', TARGET, '5'));
    expect(screen.getByText('the last good line')).toBeTruthy();
    expect(screen.getByText(LINE)).toBeTruthy();
    const button = review()!;
    expect(button.parentElement).toBe(screen.getByRole('button', { name: 'Retry' }).parentElement);
    fireEvent.click(button);
    expect(onReview).toHaveBeenCalledWith(TARGET, button);
  });

  it('draws no button where there is nowhere to review', () => {
    mount(entry('failed', TARGET));
    expect(screen.getByText(LINE)).toBeTruthy();
    expect(review()).toBeNull();
  });
});
