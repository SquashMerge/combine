import { act } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { PanelEntry, PanelState } from '../../src/model/panels';
import { renderSource } from '../../src/renderers/lazy';
import { MAX_FILE_BYTES } from '../../src/renderers/outcome';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { content, flush, listed, mountPanel, textFragment } from '../support/viewPanel';

function fileEntry(
  revision: string,
  { path = 'docs/plan.md', problem, state = 'validated', error = null }: {
    path?: string; problem?: string; state?: PanelState; error?: string | null;
  } = {},
): PanelEntry {
  const entry = listed(
    revision, state,
    error === null ? null : { code: 'file_missing', message: error, line: null, column: null, snippet: null },
  );
  if (entry.kind !== 'listed') throw new Error('expected a listed entry');
  return { ...entry, summary: { ...entry.summary, file: { path, ...(problem === undefined ? {} : { problem }) } } };
}

const status = () => document.querySelector('[role="status"]')?.textContent ?? null;
const alert = () => document.querySelector('[role="alert"]')?.textContent ?? null;
const drawn = () => document.querySelector('.view-panel-content')?.textContent ?? '';

/** Answers the fetch in flight and lets the renderer draw. */
async function answer(port: MemoryPanelPort, revision: string, source: string): Promise<void> {
  port.sends.at(-1)?.resolve(content(revision, source));
  await flush();
}

async function update(panel: ReturnType<typeof mountPanel>, next: Parameters<typeof panel.update>[0]): Promise<void> {
  panel.update(next);
  await flush();
}

const draw = async (_: string, source: string) => textFragment(source);

describe('a file panel', () => {
  it('shows the problem beside the text, and takes it away again', async () => {
    const port = new MemoryPanelPort();
    const panel = mountPanel({ port, render: draw, entry: fileEntry('1') });
    await answer(port, '1', 'the plan');
    expect([drawn(), status(), alert()]).toEqual(['the plan', null, null]);
    await update(panel, { entry: fileEntry('1', { problem: "the file doesn't exist" }) });
    expect(status()).toBe("docs/plan.md: the file doesn't exist. Showing the last version read.");
    expect([drawn(), alert()]).toEqual(['the plan', null]);
    await update(panel, { entry: fileEntry('1') });
    expect([drawn(), status()]).toEqual(['the plan', null]);
    expect(port.sends).toHaveLength(1);
  });

  it('says why it has no text, and shows the text once there is one', async () => {
    const port = new MemoryPanelPort();
    const panel = mountPanel({ port, render: draw, entry: fileEntry('1', { state: 'validating' }) });
    expect(status()).toBe('Loading…');
    await update(panel, { entry: fileEntry('1', { state: 'failed', error: "the file doesn't exist" }) });
    expect([status(), alert()]).toEqual([null, "Can't show docs/plan.md: the file doesn't exist"]);
    expect(port.sends).toHaveLength(0);
    await update(panel, { entry: fileEntry('2') });
    await answer(port, '2', 'there now');
    expect([drawn(), status(), alert()]).toEqual(['there now', null, null]);
  });

  it('a new path drops the old drawing', async () => {
    const port = new MemoryPanelPort();
    const panel = mountPanel({ port, render: draw, entry: fileEntry('1', { path: 'a.md' }) });
    await answer(port, '1', 'text of a');
    await update(panel, { entry: fileEntry('2', { path: 'b.md', state: 'failed', error: "the file doesn't exist" }) });
    expect(drawn()).toBe('');
    expect(alert()).toBe("Can't show b.md: the file doesn't exist");
  });

  it("a new path ignores the old path's fetch and draw under way", async () => {
    const port = new MemoryPanelPort();
    let release: (() => void) | undefined;
    const held = async (_: string, source: string) => {
      if (source === 'text of b') await new Promise<void>((resolve) => { release = resolve; });
      return textFragment(source);
    };
    const panel = mountPanel({ port, render: held, entry: fileEntry('1', { path: 'a.md' }) });
    const first = port.sends[0];
    await update(panel, { entry: fileEntry('2', { path: 'b.md' }) });
    await act(async () => { first?.resolve(content('1', 'text of a')); });
    expect(drawn()).toBe('');
    await answer(port, '2', 'text of b');
    await update(panel, { entry: fileEntry('3', { path: 'c.md', state: 'validating' }) });
    await act(async () => { release?.(); });
    expect(drawn()).toBe('');
    await update(panel, { entry: fileEntry('3', { path: 'c.md' }) });
    await answer(port, '3', 'text of c');
    expect(drawn()).toBe('text of c');
  });

  it('lets go of a fetch when the panel goes, or shows another file or a newer text', async () => {
    const port = new MemoryPanelPort();
    const fetches = vi.spyOn(port, 'fetchPanel');
    const given = () => fetches.mock.calls.map((call) => call[4]?.aborted);
    const panel = mountPanel({ port, render: draw, entry: fileEntry('1', { path: 'a.md' }) });
    expect(given()).toEqual([false]);
    await update(panel, { entry: fileEntry('2', { path: 'a.md' }) });
    expect(given()).toEqual([true, false]);
    await update(panel, { entry: fileEntry('3', { path: 'b.md', state: 'validating' }) });
    expect(given()).toEqual([true, true]);
    await update(panel, { entry: fileEntry('3', { path: 'b.md' }) });
    await update(panel, { entry: { kind: 'missing' } });
    expect(given()).toEqual([true, true, true]);
    await update(panel, { entry: fileEntry('4', { path: 'b.md' }) });
    expect(given().at(-1)).toBe(false);
    panel.view.unmount();
    expect(given().at(-1)).toBe(true);
  });

  it('a file over the content limit is drawn', async () => {
    const port = new MemoryPanelPort();
    const render = vi.fn(renderSource);
    const panel = mountPanel({ port, render, entry: fileEntry('1') });
    const big = `${'word '.repeat(50_000)}end`;
    await answer(port, '1', big);
    await vi.waitFor(() => expect(drawn()).toContain('end'));
    expect(render).toHaveBeenLastCalledWith('markdown', big, MAX_FILE_BYTES);
    expect(alert()).toBeNull();
    // The same panel showing its own content keeps today's limit and call.
    await update(panel, { entry: listed('2') });
    await answer(port, '2', big);
    await vi.waitFor(() => expect(alert()).toBe("Couldn't draw this panel: The source is larger than 204,800 bytes."));
    expect(render).toHaveBeenLastCalledWith('markdown', big);
  });
});
