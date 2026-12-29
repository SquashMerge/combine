import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, it, vi } from 'vitest';
import { createTauriAboutPort } from '../../src/ipc/about';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8')) as {
  about: unknown;
  aboutRequestedEvent: string;
  commands: Record<string, string>;
};

it('matches the shared ipc contract fixture', async () => {
  const port = createTauriAboutPort();
  invoke.mockResolvedValueOnce(contract.about).mockResolvedValueOnce('notices').mockResolvedValueOnce(null);
  expect(await port.load()).toEqual({
    version: '0.2.1', commit: '3eded41a0000000000000000000000000000000f', protocol: 29, system: 'macos aarch64',
    license: 'Business Source License 1.1\n', noticeDue: true,
  });
  expect(await port.thirdPartyNotices()).toBe('notices');
  await port.closeNotice();
  expect(invoke.mock.calls).toEqual([
    [contract.commands.about], [contract.commands.thirdPartyNotices], [contract.commands.closeLicenseNotice],
  ]);
  const heard = vi.fn();
  await port.onRequested(heard);
  expect(listen.mock.calls[0]![0]).toBe(contract.aboutRequestedEvent);
  (listen.mock.calls[0]![1] as (event: unknown) => void)({ payload: null });
  expect(heard).toHaveBeenCalledOnce();
});
