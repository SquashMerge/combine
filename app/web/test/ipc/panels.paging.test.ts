import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import type { HostId } from '../../src/model/ids';
import { PAGE_REQUEST_TIMEOUT_MS } from '../../src/model/panels';
import { loadPagingEventFixture } from '../fixtures/paging';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixture = loadPagingEventFixture();
const { requestPageInvoke } = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
) as { requestPageInvoke: { args: { hostId: HostId; space: string; panel: string; cursor: string }; ack: string } };

let handler: ((event: { payload: unknown }) => void) | null;
const emit = (payload: unknown) => handler?.({ payload });
const answer = (event: Record<string, unknown>) => ({ ...event, request: requestPageInvoke.ack });

beforeEach(() => {
  invoke.mockReset();
  listen.mockReset();
  handler = null;
  listen.mockImplementation(async (_name: string, h: typeof handler) => {
    handler = h;
    return () => {};
  });
});

describe('requestPage', () => {
  const { args, ack } = requestPageInvoke;
  const ask = () => createTauriPanelPort().requestPage(args.hostId, args.space, args.panel, args.cursor);

  it('invokes request_page with the fixture args', async () => {
    invoke.mockResolvedValue(ack);
    const asked = ask();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalled());
    expect(invoke).toHaveBeenCalledWith('request_page', args);
    emit(answer(fixture.pageRequestedSuperseded));
    await expect(asked).resolves.toEqual({ outcome: 'superseded' });
  });

  it.each([
    ['pageRequestedPublished', { outcome: 'published', resultId: '9007199254740993' }],
    ['pageRequestedFailed', { outcome: 'failed', code: 'loader_failed', message: 'the loader exited with status 1' }],
    ['pageRequestedRefused', { outcome: 'refused', code: 'not_offered', message: expect.any(String) }],
  ] as const)('resolves from the %s event', async (name, expected) => {
    invoke.mockResolvedValue(ack);
    const asked = ask();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalled());
    emit(answer(fixture[name]));
    await expect(asked).resolves.toEqual(expected);
  });

  it('takes an answer that beat the ack', async () => {
    invoke.mockImplementation(async () => {
      emit(answer(fixture.pageRequestedRefused));
      return ack;
    });
    await expect(ask()).resolves.toMatchObject({ outcome: 'refused' });
  });

  it('rejects on an error reply', async () => {
    invoke.mockResolvedValue(ack);
    const asked = ask();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalled());
    emit({ kind: 'error', hostId: args.hostId, request: ack, code: 'not_connected', message: 'no host' });
    await expect(asked).rejects.toMatchObject({ code: 'not_connected' });
  });

  it('rejects when the invoke fails', async () => {
    invoke.mockRejectedValue('not connected');
    await expect(ask()).rejects.toMatchObject({ message: 'not connected' });
  });

  it('rejects with the 120 s text on a timeout', async () => {
    vi.useFakeTimers();
    try {
      invoke.mockResolvedValue(ack);
      const asked = ask();
      const settled = expect(asked).rejects.toMatchObject({ message: 'No reply from the host within 120 s.' });
      await vi.advanceTimersByTimeAsync(PAGE_REQUEST_TIMEOUT_MS);
      await settled;
    } finally {
      vi.useRealTimers();
    }
  });

  it('does not hand page replies to panel listeners', async () => {
    const port = createTauriPanelPort();
    const seen: string[] = [];
    await port.onPanelsEvent((event) => seen.push(event.kind));
    emit(fixture.pageRequestedPublished);
    emit(fixture.pagedList);
    expect(seen).toEqual(['list']);
  });
});
