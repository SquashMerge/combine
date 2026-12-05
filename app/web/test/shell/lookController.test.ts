import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HerdrLook, HerdrLookReport } from '../../src/model/herdrLook';
import { DEFAULT_LOOK } from '../../src/model/look';
import { type LookController, createLookController, staticLookController } from '../../src/shell/lookController';
import { FakeMediaQuery } from '../support/fakeMediaQuery';
import { MemoryLookPort } from '../support/memoryLookPort';

const present = (revision: number, over: Partial<HerdrLook> = {}): HerdrLookReport => ({
  revision,
  status: 'present',
  home: '~/example-herdr-home',
  detail: null,
  look: {
    layout: 'main',
    theme: null,
    themes: {},
    colors: {},
    font: null,
    font_size: null,
    font_weight: null,
    font_weight_bold: null,
    ui_font: null,
    terminal_line_height: null,
    terminal_cell_width: null,
    minimum_contrast: null,
    appearance: null,
    zoom: null,
    ...over,
  },
});

let root: HTMLElement;
let controller: LookController | null = null;

function make(port: MemoryLookPort, media: FakeMediaQuery | null = new FakeMediaQuery(true), timeout?: number) {
  controller = createLookController({
    port,
    media,
    root,
    isFontAvailable: () => false,
    ...(timeout === undefined ? {} : { loadTimeoutMs: timeout }),
  });
  return controller;
}

const surface = () => root.style.getPropertyValue('--surface');

beforeEach(() => {
  root = document.createElement('div');
});

afterEach(() => {
  controller?.dispose();
  controller = null;
  vi.useRealTimers();
});

describe('createLookController', () => {
  it('holds the default look on the root before anything loads', () => {
    const port = new MemoryLookPort();
    port.holdLoads();
    const look = make(port);
    expect(look.getLook().theme.name).toBe('graphite');
    expect(surface()).toBe(DEFAULT_LOOK.theme.colors.surface);
    expect(root.style.getPropertyValue('color-scheme')).toBe('dark');
  });

  it('a light/dark pair follows the system appearance', async () => {
    const media = new FakeMediaQuery(true);
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: { light: 'paper', dark: 'graphite' } } });
    const look = make(port, media);
    await look.ready;
    const dark = surface();
    expect(root.style.getPropertyValue('color-scheme')).toBe('dark');
    media.flip(false);
    expect(surface()).not.toBe(dark);
    expect(look.getLook().theme.name).toBe('paper');
    expect(root.style.getPropertyValue('color-scheme')).toBe('light');
    media.flip(true);
    expect(surface()).toBe(dark);
  });

  it('a herdr report updates the live look; following is the default; a lower revision is ignored', async () => {
    const port = new MemoryLookPort({ herdr: present(1, { theme: 'graphite' }) });
    const look = make(port);
    await look.ready;
    const seen: string[] = [];
    look.subscribe(() => seen.push(look.getLook().theme.name));
    expect(look.getLook().source).toBe('herdr');
    port.emitHerdr(present(3, { theme: 'moss', font_size: 20 }));
    expect(look.getLook().theme.name).toBe('moss');
    expect(look.getLook().terminal.fontSize).toBe(20);
    expect(surface()).toBe(look.getLook().theme.colors.surface);
    port.emitHerdr(present(2, { theme: 'ink' }));
    expect(look.getLook().theme.name).toBe('moss');
    expect(seen).toEqual(['moss']);
  });

  it('a rejected herdr load leaves the own look', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, theme: 'ink' } });
    port.rejectGetHerdrLook();
    const look = make(port);
    await expect(look.ready).resolves.toBeUndefined();
    expect(look.getLook().source).toBe('own');
    expect(look.getLook().theme.name).toBe('ink');
  });

  it('a rejected settings load gives the defaults and refuses writes', async () => {
    const port = new MemoryLookPort();
    port.rejectLoadAppSettings(new Error('disk gone'));
    const look = make(port);
    await look.ready;
    expect(look.getState().settingsError).toBe('disk gone');
    look.updateSettings({ version: 1, theme: 'moss' });
    await look.flush();
    expect(look.getLook().theme.name).toBe('graphite');
    expect(port.saves).toEqual([]);
  });

  it('subscribes to herdr reports before it loads', async () => {
    const port = new MemoryLookPort();
    port.holdLoads();
    const look = make(port);
    await vi.waitFor(() => expect(port.herdrListenerCount()).toBe(1));
    port.emitHerdr(present(5, { theme: 'moss' }));
    port.release();
    await look.ready;
    expect(look.getLook().theme.name).toBe('moss');
  });

  it('ready resolves at the timeout while a load hangs, and the late load still applies', async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ settings: { version: 1, theme: 'ink' } });
    port.holdLoads();
    const look = make(port, new FakeMediaQuery(true), 1000);
    let resolved = false;
    void look.ready.then(() => {
      resolved = true;
    });
    await vi.advanceTimersByTimeAsync(999);
    expect(resolved).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(resolved).toBe(true);
    expect(look.getLook().theme.name).toBe('graphite');
    port.release();
    await vi.advanceTimersByTimeAsync(0);
    expect(look.getLook().theme.name).toBe('ink');
  });

  it('applies a change at once and saves it after 500 ms', async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ herdr: present(1) });
    const look = make(port);
    await vi.advanceTimersByTimeAsync(0);
    look.updateSettings({ version: 1, follow_herdr: false, theme: 'moss' });
    expect(look.getLook().theme.name).toBe('moss');
    expect(port.saves).toEqual([]);
    await vi.advanceTimersByTimeAsync(500);
    expect(port.saves).toEqual([{ settings: { version: 1, follow_herdr: false, theme: 'moss' }, overwriteInvalid: false }]);
  });

  it('flush saves a pending change now; a failed save is reported', async () => {
    const port = new MemoryLookPort();
    const look = make(port);
    await look.ready;
    port.rejectSaveAppSettings(new Error('changed on disk'));
    look.updateSettings({ version: 1, theme: 'moss' });
    await look.flush();
    expect(look.getState().saveError).toBe('changed on disk');
  });

  it('reset saves the defaults over an invalid file', async () => {
    const port = new MemoryLookPort({ error: 'settings.version: must be 1' });
    const look = make(port);
    await look.ready;
    expect(look.getState().settingsError).not.toBeNull();
    await look.resetSettings();
    expect(port.saves).toEqual([{ settings: { version: 1 }, overwriteInvalid: true }]);
    expect(look.getState().settingsError).toBeNull();
  });

  it('reload reads the settings and herdr again', async () => {
    const port = new MemoryLookPort();
    const look = make(port);
    await look.ready;
    port.settings = { version: 1, theme: 'ink' };
    port.herdr = present(2, { theme: 'moss' });
    await look.reload();
    expect(look.getLook().theme.name).toBe('moss');
    expect(look.getState().settings.theme).toBe('ink');
  });

  it('a reload read that an edit overtakes never replaces the edit', async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const look = make(port);
    await vi.advanceTimersByTimeAsync(0);
    expect(look.getLook().theme.name).toBe('ink');
    port.holdLoads();
    const reloading = look.reload();
    await vi.advanceTimersByTimeAsync(0);
    look.updateSettings({ version: 1, follow_herdr: false, theme: 'paper' });
    port.release();
    await reloading;
    expect(look.getLook().theme.name).toBe('paper');
    expect(look.getState().settings.theme).toBe('paper');
    await vi.advanceTimersByTimeAsync(500);
    expect(port.settings.theme).toBe('paper');
    expect(look.getLook().theme.name).toBe('paper');
    // A later read starts from the newest state.
    await look.reload();
    expect(look.getState().settings.theme).toBe('paper');
  });

  it('an older read that settles after a newer one is dropped', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const look = make(port);
    await look.ready;
    port.holdLoads();
    const older = look.reload();
    await vi.waitFor(() => expect(port.heldCount()).toBe(2));
    port.settings = { version: 1, follow_herdr: false, theme: 'moss' };
    const newer = look.reload();
    await vi.waitFor(() => expect(port.heldCount()).toBe(4));
    port.releaseLast(2);
    await newer;
    expect(look.getLook().theme.name).toBe('moss');
    port.release();
    await older;
    expect(look.getLook().theme.name).toBe('moss');
  });

  it('a reset overtakes a reload read that started before it', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const look = make(port);
    await look.ready;
    port.holdLoads();
    const reloading = look.reload();
    await vi.waitFor(() => expect(port.heldCount()).toBe(2));
    await look.resetSettings();
    port.release();
    await reloading;
    expect(look.getState().settings).toEqual({ version: 1 });
    expect(look.getLook().theme.name).toBe('graphite');
  });

  it('dispose stops listening', async () => {
    const media = new FakeMediaQuery(true);
    const port = new MemoryLookPort();
    const look = make(port, media);
    await look.ready;
    look.dispose();
    expect(media.listenerCount()).toBe(0);
    expect(port.herdrListenerCount()).toBe(0);
  });

  it('works with no media query', async () => {
    const look = make(new MemoryLookPort(), null);
    await look.ready;
    expect(look.getLook().theme.light).toBe(false);
  });
});

describe('staticLookController', () => {
  it('holds one look and never touches the DOM', async () => {
    const look = staticLookController(DEFAULT_LOOK);
    await look.ready;
    expect(look.getLook()).toBe(DEFAULT_LOOK);
    look.updateSettings({ version: 1, theme: 'moss' });
    expect(look.getLook()).toBe(DEFAULT_LOOK);
  });
});
