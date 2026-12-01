import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelContent, PanelSummary } from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { RecordsModal } from '../../src/shell/RecordsModal';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;

function summary(revision: string, title: string | null = null): PanelSummary {
  return {
    id: 'rec',
    title,
    renderer: 'records',
    revision: revision as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: { type: 'agent', slot: null },
    lifetime: 'scratch',
    plugin: null,
  };
}

function content(revision: string): PanelContent {
  const descriptor = parseDescriptor({ record_type: 'combine/log@1' });
  const result = parseResult({ type: 'combine/log@1', records: [{ at: '10:00:00', title: 't', level: 'info', text: 'hello' }] });
  return { space: '/work', id: 'rec', revision: revision as DecimalU64, renderer: 'records', source: '', state: 'validated', error: null, descriptor, result };
}

function mount(overrides: { waiting?: number; busy?: boolean; panel?: PanelSummary } = {}) {
  const port = new MemoryPanelPort();
  const onClose = vi.fn();
  const onPin = vi.fn();
  const props = (panel: PanelSummary) => (
    <RecordsModal
      hostId={HOST}
      space="/work"
      panel={panel}
      waiting={overrides.waiting ?? 0}
      session={1}
      connected
      port={port}
      busy={overrides.busy ?? false}
      onClose={onClose}
      onPin={onPin}
    />
  );
  const view = render(props(overrides.panel ?? summary('3', 'Findings')));
  return { port, onClose, onPin, rerender: (panel: PanelSummary) => view.rerender(props(panel)) };
}

describe('RecordsModal', () => {
  it('is a dialog titled with the panel, drawing it in a data panel', async () => {
    const { port } = mount();
    const dialog = screen.getByRole('dialog');
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(screen.getByRole('heading', { name: 'Findings' })).toBeTruthy();
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve(content('3')));
    await waitFor(() => expect(dialog.querySelector('[data-view-state="current"]')).not.toBeNull());
    expect(dialog.textContent).toContain('hello');
    expect(dialog.closest('.confirm-backdrop')).not.toBeNull();
  });

  it('titles an untitled panel with its ID, and counts those waiting', () => {
    mount({ panel: summary('3'), waiting: 2 });
    expect(screen.getByRole('heading').textContent).toBe('rec');
    expect(screen.getByText('2 more waiting')).toBeTruthy();
  });

  it('modal_close_sends_the_revision_shown', async () => {
    const { port, onClose, rerender } = mount();
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve(content('3')));
    await waitFor(() => expect(document.querySelector('[data-view-state="current"]')).not.toBeNull());
    // A newer revision is listed but not drawn yet: Close is still about what the user sees.
    rerender(summary('4', 'Findings'));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenCalledWith('3');
  });

  it('Escape and the backdrop do nothing, since Close deletes', () => {
    const { onClose, onPin } = mount();
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    fireEvent.click(document.querySelector('.confirm-backdrop') as HTMLElement);
    expect(onClose).not.toHaveBeenCalled();
    expect(onPin).not.toHaveBeenCalled();
    expect(screen.getByRole('dialog')).toBeTruthy();
  });

  it('Pin asks to pin', () => {
    const first = mount();
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    expect(first.onPin).toHaveBeenCalledTimes(1);
  });

  it('a busy modal answers neither button', () => {
    const { onClose, onPin } = mount({ busy: true });
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onPin).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('takes the focus and gives it back when it goes', () => {
    const opener = document.createElement('button');
    document.body.append(opener);
    opener.focus();
    const port = new MemoryPanelPort();
    const view = render(
      <RecordsModal hostId={HOST} space="/work" panel={summary('3')} waiting={0} session={1} connected port={port} busy={false} onClose={vi.fn()} onPin={vi.fn()} />,
    );
    expect(document.activeElement?.textContent).toBe('Pin');
    view.unmount();
    expect(document.activeElement).toBe(opener);
    opener.remove();
  });
});
