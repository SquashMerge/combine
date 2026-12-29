import { webcrypto } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { emit } from '@tauri-apps/api/event';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import {
  CLIENT_STATE_COMMAND,
  HOSTS_EVENT,
  HOSTS_SNAPSHOT_COMMAND,
  RETRY_HOST_COMMAND,
  SET_CLIENT_SPACE_STATE_COMMAND,
  POPUP_BOXES_COMMAND,
  SET_HOST_COLLAPSED_COMMAND,
  SET_POPUP_BOX_COMMAND,
  SET_LAST_SPACE_COMMAND,
  SET_SPACE_ORDER_COMMAND,
} from '../../src/ipc/names';
import { createTauriClientStatePort, createTauriHostsPort } from '../../src/ipc/tauri';
import { type DecimalU64, type HostId, ModelError, type TermId } from '../../src/model/ids';
import { type HostsSnapshot, parseHostsSnapshot } from '../../src/model/hosts';

const fixture: unknown = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'hosts-snapshot.json'), 'utf8'),
);

beforeAll(() => {
  if (!('crypto' in window)) {
    Object.defineProperty(window, 'crypto', { value: webcrypto });
  }
});

afterEach(() => clearMocks());

function unexpected(cause: unknown): never {
  throw new Error(`unexpected invalid payload: ${String(cause)}`);
}

describe('createTauriHostsPort', () => {
  it('parses the hosts_snapshot command result', async () => {
    mockIPC((cmd) => (cmd === HOSTS_SNAPSHOT_COMMAND ? fixture : undefined), {
      shouldMockEvents: true,
    });
    expect(await createTauriHostsPort().getSnapshot()).toEqual(parseHostsSnapshot(fixture));
  });

  it('carries each host\'s backend through the parser', async () => {
    mockIPC((cmd) => (cmd === HOSTS_SNAPSHOT_COMMAND ? fixture : undefined), {
      shouldMockEvents: true,
    });
    const hosts = (await createTauriHostsPort().getSnapshot()).hosts;
    expect(hosts[0]?.backend).toEqual({
      id: 'herdr-core',
      instance: '4bcff4a58f4d97d505396e5a43a807e6',
      version: '0.9.4',
      daemonVersion: '0.3.0',
    });
    expect(hosts[1]?.backend).toBeNull();
  });

  it('rejects a malformed hosts_snapshot result', async () => {
    mockIPC(() => ({ revision: 7 }), { shouldMockEvents: true });
    await expect(createTauriHostsPort().getSnapshot()).rejects.toThrow();
  });

  it('sends the host name with retry_host', async () => {
    const calls: { cmd: string; args: unknown }[] = [];
    mockIPC(
      (cmd, args) => {
        calls.push({ cmd, args });
      },
      { shouldMockEvents: true },
    );
    await createTauriHostsPort().retryHost('mini');
    expect(calls).toEqual([{ cmd: RETRY_HOST_COMMAND, args: { name: 'mini' } }]);
  });

  it('delivers parsed snapshots until unsubscribed', async () => {
    mockIPC(() => undefined, { shouldMockEvents: true });
    const received: HostsSnapshot[] = [];
    const unsubscribe = await createTauriHostsPort().onSnapshot((s) => received.push(s), unexpected);

    await emit(HOSTS_EVENT, fixture);
    expect(received).toEqual([parseHostsSnapshot(fixture)]);

    unsubscribe();
    await emit(HOSTS_EVENT, fixture);
    expect(received).toHaveLength(1);
  });

  it('passes event payloads through the model parser', async () => {
    mockIPC(() => undefined, { shouldMockEvents: true });
    const received: HostsSnapshot[] = [];
    await createTauriHostsPort().onSnapshot((s) => received.push(s), unexpected);

    await emit(HOSTS_EVENT, { ...(fixture as object), unexpected: true });
    expect(received).toEqual([parseHostsSnapshot(fixture)]);
  });

  it('reports a malformed payload instead of dropping it', async () => {
    mockIPC(() => undefined, { shouldMockEvents: true });
    const received: HostsSnapshot[] = [];
    const invalid: unknown[] = [];
    await createTauriHostsPort().onSnapshot(
      (s) => received.push(s),
      (cause) => invalid.push(cause),
    );

    await emit(HOSTS_EVENT, { ...(fixture as object), hosts: 'none' });
    expect(received).toEqual([]);
    expect(invalid).toHaveLength(1);
    expect(invalid[0]).toBeInstanceOf(ModelError);
    expect((invalid[0] as Error).message).toBe('snapshot.hosts must be an array');
  });
});

describe('createTauriClientStatePort', () => {
  const hostId = '0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c' as HostId;
  const clientFixture: unknown = JSON.parse(
    readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'client-state.json'), 'utf8'),
  );

  it('parses the client_state result for the host', async () => {
    const calls: { cmd: string; args: unknown }[] = [];
    mockIPC((cmd, args) => {
      calls.push({ cmd, args });
      return clientFixture;
    });
    const state = await createTauriClientStatePort().load(hostId);
    expect(calls).toEqual([{ cmd: CLIENT_STATE_COMMAND, args: { hostId } }]);
    expect(state.lastSpace?.selectedAtMs).toBe('18446744073709551615');
  });

  it('sends the space state and the u64 timestamp as given', async () => {
    const calls: { cmd: string; args: unknown }[] = [];
    mockIPC((cmd, args) => {
      calls.push({ cmd, args });
    });
    const port = createTauriClientStatePort();
    const state = {
      spaceId: '/work/a',
      focusedTile: null,
      activeTerminal: '7' as TermId,
      activeTabs: {},
      selectionState: { selected_issue: '{"id":18446744073709551615,"number":-0.0}' },
    };
    await port.setSpaceState(hostId, '/work/a', state);
    await port.setLastSpace(hostId, '/work/a', '18446744073709551615' as DecimalU64);
    expect(calls).toEqual([
      { cmd: SET_CLIENT_SPACE_STATE_COMMAND, args: { hostId, path: '/work/a', state } },
      {
        cmd: SET_LAST_SPACE_COMMAND,
        args: { hostId, spaceId: '/work/a', selectedAtMs: '18446744073709551615' },
      },
    ]);
  });

  it('parses the rail fields of the client_state result', async () => {
    const railFixture: unknown = JSON.parse(
      readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'client-state-rail.json'), 'utf8'),
    );
    mockIPC(() => railFixture);
    const state = await createTauriClientStatePort().load(hostId);
    expect(state.spaceOrder).toEqual(['/work/b', '/work/a']);
    expect(state.collapsed).toBe(true);
  });

  it('sends the space order and the collapse', async () => {
    const calls: { cmd: string; args: unknown }[] = [];
    mockIPC((cmd, args) => {
      calls.push({ cmd, args });
    });
    const port = createTauriClientStatePort();
    await port.setSpaceOrder(hostId, ['/work/b', '/work/a']);
    await port.setCollapsed(hostId, true);
    expect(calls).toEqual([
      { cmd: SET_SPACE_ORDER_COMMAND, args: { hostId, spaceOrder: ['/work/b', '/work/a'] } },
      { cmd: SET_HOST_COLLAPSED_COMMAND, args: { hostId, collapsed: true } },
    ]);
  });

  it("reads and sends the popups' places", async () => {
    const places = JSON.parse(
      readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'popup-boxes.json'), 'utf8'),
    ) as Record<string, unknown>;
    const calls: { cmd: string; args: unknown }[] = [];
    mockIPC((cmd, args) => {
      calls.push({ cmd, args });
      return cmd === POPUP_BOXES_COMMAND ? places : null;
    });
    const port = createTauriClientStatePort();
    expect(await port.loadPopups()).toEqual(places);
    const place = { left: 40, top: 60, width: null, height: null };
    await port.setPopup('records', place);
    await port.setPopup('detail', null);
    expect(calls.slice(1)).toEqual([
      { cmd: SET_POPUP_BOX_COMMAND, args: { popup: 'records', place } },
      { cmd: SET_POPUP_BOX_COMMAND, args: { popup: 'detail', place: null } },
    ]);
  });
});
