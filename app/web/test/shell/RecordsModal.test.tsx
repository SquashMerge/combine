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

function content(revision: string, lines = 1, errors: unknown[] = []): PanelContent {
  const descriptor = parseDescriptor({ record_type: 'combine/log@1' });
  const records = Array.from({ length: lines }, () => ({ at: '10:00:00', title: 't', level: 'info', text: 'hello' }));
  const result = parseResult({ type: 'combine/log@1', records, errors });
  return { space: '/work', id: 'rec', revision: revision as DecimalU64, renderer: 'records', source: '', state: 'validated', error: null, descriptor, result };
}

function tableContent(revision: string): PanelContent {
  const descriptor = parseDescriptor({
    record_type: 'combine/row@1',
    columns: [{ id: 'name', label: 'Name', type: 'text' }],
  });
  const result = parseResult({ type: 'combine/row@1', records: [{ name: 'one' }, { name: 'two' }] });
  return { ...content(revision), descriptor, result };
}

function mount(
  overrides: { waiting?: number; busy?: boolean; pinBlocked?: string | null; panel?: PanelSummary } = {},
) {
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
      pinBlocked={overrides.pinBlocked ?? null}
      onClose={onClose}
      onPin={onPin}
    />
  );
  const view = render(props(overrides.panel ?? summary('3', 'Findings')));
  return {
    port,
    onClose,
    onPin,
    rerender: (panel: PanelSummary) => view.rerender(props(panel)),
    unmount: () => view.unmount(),
  };
}

describe('RecordsModal', () => {
  it('is a dialog titled with the panel, drawing it in a data panel', async () => {
    const { port } = mount();
    const dialog = screen.getByRole('dialog');
    // It doesn't take the focus, so it doesn't claim the page behind is inert.
    expect(dialog.getAttribute('aria-modal')).toBeNull();
    expect(dialog.getAttribute('aria-labelledby')).toBe('records-modal-title');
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

  it('modal_close_sends_the_drawn_revision_when_a_newer_one_fails_to_draw', async () => {
    const { port, onClose, rerender } = mount();
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve(content('3')));
    await waitFor(() => expect(document.querySelector('[data-view-state="current"]')).not.toBeNull());
    rerender(summary('4', 'Findings'));
    await waitFor(() => expect(port.sends).toHaveLength(2));
    // Revision 4 comes without records, so it can't be drawn: revision 3 stays on screen.
    act(() => port.sends[1]?.resolve({ ...content('4'), descriptor: null, result: null }));
    await waitFor(() =>
      expect(screen.getByRole('alert').textContent).toBe(
        "Couldn't draw the newer result: The host sent no records for this panel.",
      ),
    );
    // The host is told revision 4 failed to draw, but Close names revision 3, the one the user sees.
    await waitFor(() => expect(port.reports.map((r) => [r.report.revision, r.report.status])).toContainEqual(['4', 'render_failed']));
    expect(document.querySelector('.records-log-line')?.textContent).toContain('hello');
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenLastCalledWith('3');
  });

  it('modal_close_falls_back_to_the_listed_revision_when_nothing_ever_drew', async () => {
    const { port, onClose } = mount();
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve({ ...content('3'), descriptor: null, result: null }));
    await waitFor(() => expect(document.querySelector('[data-view-state="render-failed"]')).not.toBeNull());
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenLastCalledWith('3');
  });

  it('modal_close_stays_on_the_shown_revision_while_a_log_is_paused', async () => {
    const { port, onClose, rerender } = mount();
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve(content('3')));
    await waitFor(() => expect(document.querySelector('[data-view-state="current"]')).not.toBeNull());
    fireEvent.click(screen.getByRole('button', { name: 'Pause log' }));
    rerender(summary('4', 'Findings'));
    await waitFor(() => expect(port.sends).toHaveLength(2));
    act(() => port.sends[1]?.resolve(content('4', 3)));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Resume log, 2 new lines' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenLastCalledWith('3');
    const resume = screen.getByRole('button', { name: 'Resume log, 2 new lines' });
    resume.focus();
    fireEvent.click(resume);
    await waitFor(() => expect(document.querySelectorAll('.records-log-line')).toHaveLength(3));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Pause log' }));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenLastCalledWith('4');
  });

  it('a_completed_hold_keeps_the_modal_header_and_notices_on_the_shown_result', async () => {
    const { port, onClose, rerender } = mount();
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve(content('3')));
    const dialog = screen.getByRole('dialog');
    await waitFor(() => expect(dialog.querySelector('[data-view-state="current"]')).not.toBeNull());
    fireEvent.click(screen.getByRole('button', { name: 'Pause log' }));
    rerender(summary('4', 'Findings'));
    await waitFor(() => expect(port.sends).toHaveLength(2));
    act(() => port.sends[1]?.resolve(content('4', 3, [{ source: 'review-source', code: 'failed', message: 'x' }])));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Resume log, 2 new lines' })).toBeTruthy());
    expect(dialog.querySelector('[data-view-state="current"]')).not.toBeNull();
    expect(dialog.textContent).not.toContain('Loading');
    expect(dialog.textContent).not.toContain('Some sources failed');
    expect(document.querySelectorAll('.records-log-line')).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenLastCalledWith('3');
    fireEvent.click(screen.getByRole('button', { name: 'Resume log, 2 new lines' }));
    await waitFor(() => expect(dialog.textContent).toContain('Some sources failed: review-source (failed).'));
    expect(document.querySelectorAll('.records-log-line')).toHaveLength(3);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenLastCalledWith('4');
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

  /** A focused input standing in for a terminal's textarea. */
  function terminal(): HTMLTextAreaElement {
    const input = document.createElement('textarea');
    input.setAttribute('aria-label', 'terminal');
    document.body.append(input);
    input.focus();
    return input;
  }

  function type(target: Element, key: string) {
    fireEvent.keyDown(target, { key });
    fireEvent.keyUp(target, { key });
  }

  it('opening_leaves_the_focus_where_it_was', () => {
    const input = terminal();
    const { onClose, onPin } = mount();
    expect(screen.getByRole('dialog')).toBeTruthy();
    expect(document.activeElement).toBe(input);
    // Enter and Space typed into the terminal stay there: nothing is pinned or closed.
    for (const key of ['Enter', ' ', 'Enter']) type(document.activeElement as Element, key);
    expect(document.activeElement).toBe(input);
    expect(onPin).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole('dialog')).toBeTruthy();
    input.remove();
  });

  it('the focus stays put when it goes, if it never came in', () => {
    const input = terminal();
    const { unmount } = mount();
    const other = document.createElement('button');
    document.body.append(other);
    other.focus();
    unmount();
    expect(document.activeElement).toBe(other);
    input.remove();
    other.remove();
  });

  it('once the user moves in, Tab cycles within it, and the focus goes back when it goes', () => {
    const input = terminal();
    const { unmount } = mount();
    const pin = screen.getByRole('button', { name: 'Pin' });
    const close = screen.getByRole('button', { name: 'Close' });
    // The user Tabs in (here, the browser's move done by hand).
    pin.focus();
    fireEvent.keyDown(pin, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(close);
    fireEvent.keyDown(close, { key: 'Tab' });
    expect(document.activeElement).toBe(pin);
    unmount();
    expect(document.activeElement).toBe(input);
    input.remove();
  });

  it('Cmd+K moves the focus into the dialog, and Tab from there reaches the buttons', () => {
    const input = terminal();
    const { onPin } = mount();
    const dialog = screen.getByRole('dialog');
    fireEvent.keyDown(input, { key: 'k', metaKey: true });
    expect(document.activeElement).toBe(dialog);
    expect(onPin).not.toHaveBeenCalled();
    fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement?.textContent).toBe('Pin');
    fireEvent.keyDown(document.activeElement as Element, { key: 'Tab', shiftKey: true });
    expect(document.activeElement?.textContent).toBe('Close');
    input.remove();
  });

  /** The modal with its records drawn, the focus still in the terminal behind it. */
  async function loaded(records: PanelContent) {
    const input = terminal();
    const { port } = mount();
    await waitFor(() => expect(port.sends).toHaveLength(1));
    act(() => port.sends[0]?.resolve(records));
    const dialog = screen.getByRole('dialog');
    await waitFor(() => expect(dialog.querySelector('[data-view-state="current"]')).not.toBeNull());
    expect(document.activeElement).toBe(input);
    return { input, dialog };
  }

  it("Tab's loop includes a drawn table's filter, in both directions", async () => {
    const { input, dialog } = await loaded(tableContent('3'));
    const filter = screen.getByRole('searchbox', { name: 'Filter rows' });
    const close = screen.getByRole('button', { name: 'Close' });
    fireEvent.keyDown(input, { key: 'k', metaKey: true });
    expect(document.activeElement).toBe(dialog);
    fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement).toBe(filter);
    fireEvent.keyDown(filter, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(close);
    fireEvent.keyDown(close, { key: 'Tab' });
    expect(document.activeElement).toBe(filter);
    fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(close);
    input.remove();
  });

  it("a drawn table's column filter buttons are Tab stops inside the dialog", async () => {
    const { input, dialog } = await loaded(tableContent('3'));
    const button = screen.getByRole('button', { name: 'Filter Name' });
    expect(dialog.contains(button)).toBe(true);
    expect(button.tabIndex).toBe(0);
    input.remove();
  });

  it("a drawn table's Columns button and separators are Tab stops inside the dialog", async () => {
    const { input, dialog } = await loaded(tableContent('3'));
    const columns = screen.getByRole('button', { name: 'Columns' });
    const separator = screen.getByRole('separator', { name: 'Resize Name' });
    expect(dialog.contains(columns)).toBe(true);
    expect(dialog.contains(separator)).toBe(true);
    expect(columns.tabIndex).toBe(0);
    expect(separator.tabIndex).toBe(0);
    input.remove();
  });

  it("Tab's loop starts at a drawn log's pause button", async () => {
    const { input, dialog } = await loaded(content('3'));
    const pause = screen.getByRole('button', { name: 'Pause log' });
    const close = screen.getByRole('button', { name: 'Close' });
    fireEvent.keyDown(input, { key: 'k', metaKey: true });
    fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement).toBe(pause);
    fireEvent.keyDown(pause, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(close);
    fireEvent.keyDown(close, { key: 'Tab' });
    expect(document.activeElement).toBe(pause);
    input.remove();
  });

  it('clicking Pin and Close still works while the focus is elsewhere', () => {
    const input = terminal();
    const { onClose, onPin } = mount();
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onPin).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledWith('3');
    input.remove();
  });

  it('a read-only layout disables only Pin, with the reason, and Close still works', () => {
    const { onClose, onPin } = mount({ pinBlocked: 'This layout is read-only' });
    const pin = screen.getByRole('button', { name: 'Pin' }) as HTMLButtonElement;
    expect(pin.disabled).toBe(true);
    expect(pin.title).toBe('This layout is read-only');
    const reason = document.getElementById(pin.getAttribute('aria-describedby') ?? '');
    expect(reason?.textContent).toBe('This layout is read-only');
    fireEvent.click(pin);
    expect(onPin).not.toHaveBeenCalled();
    const close = screen.getByRole('button', { name: 'Close' });
    expect(close.getAttribute('aria-disabled')).toBeNull();
    fireEvent.click(close);
    expect(onClose).toHaveBeenCalledWith('3');
  });
});
