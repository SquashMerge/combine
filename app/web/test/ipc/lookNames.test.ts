import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createTauriLookPort } from '../../src/ipc/look';
import {
  APP_SETTINGS_COMMAND,
  HERDR_LOOK_COMMAND,
  HERDR_LOOK_EVENT,
  SET_APP_SETTINGS_COMMAND,
} from '../../src/ipc/names';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixtures = resolve(import.meta.dirname, '..', 'fixtures');
const read = (name: string): unknown => JSON.parse(readFileSync(resolve(fixtures, name), 'utf8'));
const contract = read('ipc-contract.json') as {
  herdrLookEvent: string;
  commands: { appSettings: string; setAppSettings: string; herdrLook: string };
};

beforeEach(() => {
  invoke.mockReset();
  listen.mockReset();
});

describe('the look names', () => {
  it('match the look keys of the shared ipc contract fixture', () => {
    expect(APP_SETTINGS_COMMAND).toBe(contract.commands.appSettings);
    expect(SET_APP_SETTINGS_COMMAND).toBe(contract.commands.setAppSettings);
    expect(HERDR_LOOK_COMMAND).toBe(contract.commands.herdrLook);
    expect(HERDR_LOOK_EVENT).toBe(contract.herdrLookEvent);
  });
});

describe('createTauriLookPort', () => {
  it('loads the settings through the app_settings command', async () => {
    invoke.mockResolvedValue(read('app-settings-load-sparse.json'));
    const loaded = await createTauriLookPort().loadAppSettings();
    expect(invoke).toHaveBeenCalledWith('app_settings');
    expect(loaded.settings).toEqual({ version: 1, theme: 'ink', font_size: 16 });
    expect(loaded.error).toBeNull();
    expect(loaded.base).toBe(7);
  });

  it('saves with the base and the overwriteInvalid flag, false by default, and returns the new base', async () => {
    invoke.mockResolvedValueOnce(8).mockResolvedValueOnce(9);
    const port = createTauriLookPort();
    await expect(port.saveAppSettings({ version: 1 }, 7)).resolves.toBe(8);
    await expect(port.saveAppSettings({ version: 1 }, 8, true)).resolves.toBe(9);
    expect(invoke).toHaveBeenNthCalledWith(1, 'set_app_settings', {
      settings: { version: 1 },
      overwriteInvalid: false,
      base: 7,
    });
    expect(invoke).toHaveBeenNthCalledWith(2, 'set_app_settings', {
      settings: { version: 1 },
      overwriteInvalid: true,
      base: 8,
    });
  });

  it('refuses a save reply that is not a base', async () => {
    invoke.mockResolvedValue(undefined);
    await expect(createTauriLookPort().saveAppSettings({ version: 1 }, 7)).rejects.toThrow();
  });

  it('reads the herdr look through the herdr_look command', async () => {
    invoke.mockResolvedValue(read('herdr-look.json'));
    const report = await createTauriLookPort().getHerdrLook();
    expect(invoke).toHaveBeenCalledWith('herdr_look');
    expect(report.revision).toBe(3);
    expect(report.status).toBe('present');
  });

  it('listens on the herdr-look-changed event and reports a payload the model refuses', async () => {
    let handler: ((event: { payload: unknown }) => void) | null = null;
    const unlisten = vi.fn();
    listen.mockImplementation(async (_name: string, h: (event: { payload: unknown }) => void) => {
      handler = h;
      return unlisten;
    });
    const reports: number[] = [];
    const invalid: unknown[] = [];
    const stop = await createTauriLookPort().onHerdrLook(
      (report) => reports.push(report.revision),
      (cause) => invalid.push(cause),
    );
    expect(listen).toHaveBeenCalledWith('herdr-look-changed', expect.any(Function));
    handler!({ payload: read('herdr-look.json') });
    handler!({ payload: { revision: 0 } });
    expect(reports).toEqual([3]);
    expect(invalid).toHaveLength(1);
    expect(stop).toBe(unlisten);
  });
});
