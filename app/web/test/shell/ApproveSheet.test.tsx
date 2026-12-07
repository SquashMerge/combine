import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { type ExecutionManifest, PanelRequestError } from '../../src/model/panels';
import { ApproveSheet } from '../../src/shell/ApproveSheet';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const HASH = 'ab'.repeat(32);

const MANIFEST = JSON.stringify({
  capabilities: { cli: ['gh'], mcp: [] },
  kind: null,
  paging: null,
  panel_type: 'log',
  params: { limit: 50 },
  plugin: { hash: 'cc'.repeat(32), name: 'jira', release: '1.2.0', scope: 'host' },
  reads: [],
  settings: { 'jira.site': 'x' },
  space: '/work',
  version: 2,
});

function manifest(overrides: Partial<ExecutionManifest> = {}): ExecutionManifest {
  return {
    space: '/work',
    panel: 'p',
    manifestHash: HASH,
    approved: false,
    manifest: MANIFEST,
    params: [{ name: 'limit', value: 50, from: 'default', setting: null }],
    unapprovedSettings: ['jira.site'],
    also: ['q'],
    ...overrides,
  };
}

function mount() {
  const port = new MemoryPanelPort();
  const onClose = vi.fn();
  render(<ApproveSheet hostId={HOST} space="/work" panel="p" port={port} onClose={onClose} />);
  return { port, onClose };
}

const approveButton = () => screen.getByRole('button', { name: 'Approve' });

describe('ApproveSheet', () => {
  it('reads the manifest, shows the lines the CLI shows, and approves the hash shown', async () => {
    const { port, onClose } = mount();
    expect(screen.getByText('Reading the execution manifest…')).toBeTruthy();
    expect(port.manifestSends).toEqual([expect.objectContaining({ hostId: HOST, space: '/work', panel: 'p' })]);
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await waitFor(() => expect(document.querySelector('.approve-sheet-lines')).not.toBeNull());
    const lines = document.querySelector('.approve-sheet-lines') as HTMLElement;
    expect(lines.textContent).toContain('p: untrusted, jira@1/log');
    expect(lines.textContent).toContain('jira.site = "x" (not approved yet)');
    expect(lines.textContent).toContain('also: q');
    expect(lines.textContent).toContain(`manifest hash: ${HASH}`);
    fireEvent.click(approveButton());
    expect(screen.getByText('Approving…')).toBeTruthy();
    expect(port.actions).toEqual([expect.objectContaining({ kind: 'approve', panel: 'p', manifestHash: HASH })]);
    act(() => port.actions[0]?.resolve());
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it('manifest_changed offers the new manifest, and Approve then sends the new hash', async () => {
    const { port } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(approveButton());
    act(() => port.actions[0]?.reject(new PanelRequestError('manifest_changed', 'changed')));
    expect(await screen.findByText("The panel's execution manifest changed since it was shown.")).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Show the new manifest' }));
    expect(screen.getByText('Reading the execution manifest…')).toBeTruthy();
    const newer = 'cd'.repeat(32);
    act(() => port.manifestSends[1]?.resolve(manifest({ manifestHash: newer })));
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(approveButton());
    expect(port.actions[1]?.manifestHash).toBe(newer);
  });

  it('shows another failure as Couldn\'t approve', async () => {
    const { port } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(approveButton());
    act(() => port.actions[0]?.reject(new PanelRequestError('internal', 'the trust file is read-only')));
    expect(await screen.findByText("Couldn't approve: the trust file is read-only")).toBeTruthy();
    expect((approveButton() as HTMLButtonElement).disabled).toBe(false);
  });

  it('refuses a manifest it cannot show, with the CLI command, and Approve disabled', async () => {
    const { port } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest({ manifest: '{"version":2}' })));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toBe(
      `The daemon's manifest for this panel can't be shown here; approve it with combine trust approve ${HASH}.`,
    );
    expect((approveButton() as HTMLButtonElement).disabled).toBe(true);
  });

  it('Cancel and Escape close it without approving', async () => {
    const { port, onClose } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(port.actions).toEqual([]);
  });
});
