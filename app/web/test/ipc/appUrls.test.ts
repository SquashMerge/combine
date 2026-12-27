import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, expect, it, vi } from 'vitest';
import { createTauriAppUrlPort } from '../../src/ipc/appUrls';
import * as names from '../../src/ipc/names';
import type { AppUrl, AppUrlsEvent } from '../../src/model/appUrls';
import { appPanel } from '../../src/model/appUrls';
import type { HostId } from '../../src/model/ids';
import { type PagePlace, parseWebPageEvent, type WebPageEvent } from '../../src/model/webPage';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8')) as {
  commands: Record<string, string>;
  appUrlsEvent: string;
  appUrlsEvents: AppUrlsEvent[];
  appPageEvents: WebPageEvent[];
  openAppUrlInvoke: { args: { hostId: HostId; space: string; url: string; ports: number[]; opened: number; place: PagePlace; visible: boolean } };
  saveAppUrlsInvoke: { args: { hostId: HostId; space: string; expected: AppUrl[]; urls: AppUrl[] }; ack: string };
};

beforeEach(() => vi.clearAllMocks());

it('calls the commands of the shared ipc contract', async () => {
  const port = createTauriAppUrlPort();
  const { url, ports, place, visible, ...rest } = contract.openAppUrlInvoke.args;
  const { hostId, space, opened } = rest;
  const page = { ...rest, panel: appPanel(url) };
  const app = { name: 'Shop', url, ports, allowed: true };
  invoke.mockResolvedValue(null);
  await port.open(page, app, place, visible);
  await port.step(page, url, 'back');
  await port.forget(hostId, space, url);
  invoke.mockResolvedValue(contract.saveAppUrlsInvoke.ack);
  const { expected } = contract.saveAppUrlsInvoke.args;
  expect(await port.save(hostId, space, expected, [app])).toBe(contract.saveAppUrlsInvoke.ack);
  expect(await port.approve(hostId, space, app)).toBe(contract.saveAppUrlsInvoke.ack);
  const { commands } = contract;
  expect(invoke.mock.calls).toEqual([
    [commands['openAppUrl'], contract.openAppUrlInvoke.args],
    [commands['stepAppUrl'], { hostId, space, url, opened, step: 'back' }],
    [commands['forgetAppUrl'], { hostId, space, url }],
    [commands['saveAppUrls'], contract.saveAppUrlsInvoke.args],
    [commands['approveAppUrl'], { hostId, space, url, ports }],
  ]);
});

it('hands on every event of the contract, and nothing it can’t read', async () => {
  const [heard, invalid] = [vi.fn(), vi.fn()];
  await createTauriAppUrlPort().onEvent(heard, invalid);
  expect(names.APP_URLS_EVENT).toBe(contract.appUrlsEvent);
  expect(listen.mock.calls[0]![0]).toBe(contract.appUrlsEvent);
  const say = listen.mock.calls[0]![1] as (event: { payload: unknown }) => void;
  for (const payload of contract.appUrlsEvents) say({ payload });
  expect(heard.mock.calls.map(([event]) => event as unknown)).toEqual(contract.appUrlsEvents);
  expect(invalid).not.toHaveBeenCalled();
  const list = contract.appUrlsEvents[0] as Extract<AppUrlsEvent, { kind: 'list' }>;
  const [first] = list.urls;
  const bad = [
    null, { ...list, hostId: 'x' }, { ...list, urls: null }, { ...list, urls: Array(9).fill(first) },
    { ...list, urls: [{ ...first, ports: [0] }] }, { ...list, urls: [{ ...first, allowed: 1 }] }, { ...list, kind: 'other' },
  ];
  for (const payload of bad) say({ payload });
  expect(invalid).toHaveBeenCalledTimes(bad.length);
});

it('reads every state of an app’s page, and no other', () => {
  expect(contract.appPageEvents.map(parseWebPageEvent)).toEqual(contract.appPageEvents);
  const [first] = contract.appPageEvents;
  for (const app of [null, { type: 'other' }, { type: 'port_taken', port: 70_000, by: null }, { type: 'at', address: 'x', back: 1, forward: false }]) {
    expect(() => parseWebPageEvent({ ...first, event: { type: 'app', app } })).toThrow();
  }
});
