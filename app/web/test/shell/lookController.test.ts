import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HerdrLook, HerdrLookReport } from '../../src/model/herdrLook';
import { DEFAULT_LOOK } from '../../src/model/look';
import { type LookController, createLookController, staticLookController } from '../../src/shell/lookController';
import { FakeMediaQuery } from '../support/fakeMediaQuery';
import { CHANGED_ON_DISK, MemoryLookPort } from '../support/memoryLookPort';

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
    look.updateSettings(() => ({ version: 1, theme: 'moss' }));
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
    look.updateSettings(() => ({ version: 1, follow_herdr: false, theme: 'moss' }));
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
    look.updateSettings(() => ({ version: 1, theme: 'moss' }));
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

  it('is loading until the first read applies, and an edit made then waits for it', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    port.holdLoads();
    const look = make(port);
    expect(look.getState().loading).toBe(true);
    look.updateSettings((current) => ({ ...current, font_size: 18 }));
    expect(look.getState().settings).toEqual({ version: 1 });
    port.release();
    await look.ready;
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'ink', font_size: 18 });
  });

  it('an edit made while a reload read is held waits, then builds on the snapshot the read brings', async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink', font_size: 16 } });
    const look = make(port);
    await vi.advanceTimersByTimeAsync(0);
    // An edit outside Combine, then a reload whose reply is held.
    port.settings = { version: 1, follow_herdr: false, theme: 'moss', font_size: 20 };
    port.holdLoads();
    const reloading = look.reload();
    await vi.advanceTimersByTimeAsync(0);
    expect(look.getState().loading).toBe(true);
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    expect(look.getLook().theme.name).toBe('ink');
    port.release();
    await reloading;
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'paper', font_size: 20 });
    expect(look.getLook().theme.name).toBe('paper');
    await vi.advanceTimersByTimeAsync(500);
    expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'paper', font_size: 20 });
    expect(look.getState().saveError).toBeNull();
  });

  it("an edit made while the reload's save of a pending change is held waits for the read", async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = make(port);
    await vi.advanceTimersByTimeAsync(0);
    look.updateSettings((current) => ({ ...current, theme: 'ink' }));
    port.holdSaves();
    const reloading = look.reload();
    await vi.advanceTimersByTimeAsync(0);
    expect(port.heldSaveCount()).toBe(1);
    expect(look.getState().loading).toBe(true);
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    expect(look.getLook().theme.name).toBe('ink');
    port.releaseSaves();
    await reloading;
    expect(look.getLook().theme.name).toBe('paper');
    expect(look.getState().settings.theme).toBe('paper');
    await vi.advanceTimersByTimeAsync(500);
    expect(port.settings.theme).toBe('paper');
    expect(look.getLook().theme.name).toBe('paper');
    await look.reload();
    expect(look.getState().settings.theme).toBe('paper');
  });

  it('an outside edit after the read is refused as changed on disk, never erased', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink', font_size: 16 } });
    const look = make(port);
    await look.ready;
    await look.reload();
    port.settings = { version: 1, follow_herdr: false, theme: 'moss', font_size: 20 };
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    await look.flush();
    expect(look.getState().saveError).toBe(CHANGED_ON_DISK);
    expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 20 });
    await look.reload();
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 20 });
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    await look.flush();
    expect(look.getState().saveError).toBeNull();
    expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'paper', font_size: 20 });
  });

  it('each save names the base of the snapshot the settings were built on', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, theme: 'ink' } });
    const look = make(port);
    await look.ready;
    const read = port.currentBase();
    look.updateSettings((current) => ({ ...current, font_size: 18 }));
    await look.flush();
    const written = port.currentBase();
    look.updateSettings((current) => ({ ...current, font_size: 19 }));
    await look.flush();
    expect(port.saveBases).toEqual([read, written]);
    expect(look.getState().saveError).toBeNull();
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
    await vi.waitFor(() => expect(look.getLook().theme.name).toBe('moss'));
    port.release();
    await Promise.all([older, newer]);
    expect(look.getLook().theme.name).toBe('moss');
    expect(look.getState().loading).toBe(false);
  });

  it('a read that reaches the store after a newer one applied replaces it, so the next edit saves', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink', font_size: 16 } });
    // The first load is delayed on its way to the store, so the reload issued after it reads first.
    const arrive = port.delayNextArrival();
    const look = make(port);
    await look.reload();
    expect(look.getState().loading).toBe(false);
    expect(look.getLook().theme.name).toBe('ink');
    // An edit outside Combine, then the delayed read reaches the store, reads it and moves the baseline.
    port.settings = { version: 1, follow_herdr: false, theme: 'moss', font_size: 20 };
    arrive();
    await look.ready;
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 20 });
    expect(look.getLook().theme.name).toBe('moss');
    look.updateSettings((current) => ({ ...current, font_size: 18 }));
    await look.flush();
    expect(look.getState().saveError).toBeNull();
    expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 18 });
    expect(look.getState().settings).toEqual(port.settings);
  });

  it('an older read the store answered last is the snapshot the gate opens on', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink', font_size: 16 } });
    const arrive = port.delayNextArrival();
    const look = make(port);
    // herdr's first read settles, so only the reads below are held.
    await new Promise((resolve) => setTimeout(resolve, 0));
    // The reload's read reaches the store first and reads Ink; its reply is held.
    port.holdLoads();
    const reloading = look.reload();
    await vi.waitFor(() => expect(port.heldCount()).toBe(2));
    // An edit outside Combine; the delayed first read then reads it, and its reply comes back first.
    port.settings = { version: 1, follow_herdr: false, theme: 'moss', font_size: 20 };
    arrive();
    await vi.waitFor(() => expect(port.heldCount()).toBe(3));
    port.releaseLast(1);
    await look.ready;
    expect(look.getState().loading).toBe(true);
    port.release();
    await reloading;
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 20 });
    look.updateSettings((current) => ({ ...current, font_size: 18 }));
    await look.flush();
    expect(look.getState().saveError).toBeNull();
    expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 18 });
  });

  describe('a save queued behind a held one keeps the base its settings were built on', () => {
    // Ink/16 is shown at the first base; an edit to 17 is written but its reply is held; an edit to 18 is
    // queued behind it by `queue`; then the file is edited outside Combine and a delayed read applies that
    // edit at a higher base before the held reply comes back.
    async function queuedBehindHeldSave(queue: (look: LookController) => Promise<void>) {
      const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink', font_size: 16 } });
      const arrive = port.delayNextArrival();
      const look = make(port);
      await look.reload();
      look.updateSettings((current) => ({ ...current, font_size: 17 }));
      port.holdSaveReplies();
      const first = look.flush();
      await vi.waitFor(() => expect(port.saves).toHaveLength(1));
      look.updateSettings((current) => ({ ...current, font_size: 18 }));
      const second = queue(look);
      port.settings = { version: 1, follow_herdr: false, theme: 'moss', font_size: 20 };
      arrive();
      await look.ready;
      port.releaseSaveReplies();
      await Promise.all([first, second]);
      // The queued Ink/18 was built on Ink, not on the outside edit: it is refused, never written over it.
      expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 20 });
      expect(port.saves).toHaveLength(1);
      expect(look.getState().saveError).toBe(CHANGED_ON_DISK);
      expect(look.getState().loading).toBe(false);
      expect(look.getState().settings).toEqual(port.settings);
      expect(look.getLook().theme.name).toBe('moss');
      // The next edit builds on what is shown and on disk, and saves.
      look.updateSettings((current) => ({ ...current, font_size: 18 }));
      await look.flush();
      expect(look.getState().saveError).toBeNull();
      expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 18 });
    }

    it('queued by flush', async () => {
      await queuedBehindHeldSave((look) => look.flush());
    });

    it('queued by a reload that saves the pending edit', async () => {
      await queuedBehindHeldSave((look) => look.reload());
    });
  });

  it("a read the store answered after a Reset's write keeps its snapshot over the Reset", async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const arrive = port.delayNextArrival();
    const look = make(port);
    await look.reload();
    // The Reset is written but its reply is held; the file is edited outside Combine, and then the delayed
    // first read reads that edit and replies before the Reset does.
    port.holdSaveReplies();
    const reset = look.resetSettings();
    await vi.waitFor(() => expect(port.saves).toHaveLength(1));
    port.settings = { version: 1, theme: 'moss' };
    arrive();
    await look.ready;
    port.releaseSaveReplies();
    await reset;
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings).toEqual({ version: 1, theme: 'moss' });
    look.updateSettings((current) => ({ ...current, font_size: 18 }));
    await look.flush();
    expect(look.getState().saveError).toBeNull();
    expect(port.settings).toEqual({ version: 1, theme: 'moss', font_size: 18 });
  });

  it('Reset is refused while a reload is in flight', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const look = make(port);
    await look.ready;
    port.holdLoads();
    const reloading = look.reload();
    await vi.waitFor(() => expect(port.heldCount()).toBe(2));
    await look.resetSettings();
    expect(port.saves).toEqual([]);
    port.release();
    await reloading;
    expect(look.getLook().theme.name).toBe('ink');
    await look.resetSettings();
    expect(port.saves).toEqual([{ settings: { version: 1 }, overwriteInvalid: true }]);
    expect(look.getLook().theme.name).toBe('graphite');
  });

  it('Reset is single flight: a second one while the first is in flight is refused, and the first edit after holds', async () => {
    const port = new MemoryLookPort({ error: 'settings.version: must be 1' });
    const look = make(port);
    await look.ready;
    port.holdSaves();
    const first = look.resetSettings();
    expect(look.getState().loading).toBe(true);
    const second = look.resetSettings();
    await vi.waitFor(() => expect(port.heldSaveCount()).toBe(1));
    port.releaseSaves(1);
    await Promise.all([first, second]);
    expect(look.getState().loading).toBe(false);
    expect(port.saves).toEqual([{ settings: { version: 1 }, overwriteInvalid: true }]);
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    const flushing = look.flush();
    port.releaseSaves();
    await flushing;
    expect(port.saves).toHaveLength(2);
    expect(port.settings).toEqual({ version: 1, theme: 'paper' });
    expect(look.getState().settings).toEqual({ version: 1, theme: 'paper' });
    expect(look.getLook().theme.name).toBe('paper');
    expect(look.getState().saveError).toBeNull();
  });

  it('the newest settings read releases the gate while an older herdr reply is still held', async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    port.holdHerdr();
    const look = make(port, new FakeMediaQuery(true), 1000);
    let ready = false;
    void look.ready.then(() => {
      ready = true;
    });
    await vi.advanceTimersByTimeAsync(1000);
    expect(ready).toBe(true);
    expect(look.getState().loading).toBe(false);
    port.holdLoads();
    void look.reload();
    expect(look.getState().loading).toBe(true);
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    port.releaseSettings();
    await vi.advanceTimersByTimeAsync(0);
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings.theme).toBe('paper');
    expect(port.heldCount()).toBe(2);
    port.releaseHerdr();
    await vi.advanceTimersByTimeAsync(0);
    expect(look.getState().settings.theme).toBe('paper');
  });

  it('the waiting edits apply with the snapshot, before a listener hears the gate open', async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const look = make(port);
    await vi.advanceTimersByTimeAsync(0);
    port.holdLoads();
    const reloading = look.reload();
    await vi.advanceTimersByTimeAsync(0);
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    // A listener that starts a reload the moment the gate opens.
    let started: Promise<void> | null = null;
    const seen: string[] = [];
    look.subscribe(() => {
      const { loading, settings } = look.getState();
      if (loading || started !== null) return;
      seen.push(String(settings.theme));
      started = look.reload();
    });
    port.release();
    await reloading;
    await vi.advanceTimersByTimeAsync(0);
    await started;
    await vi.advanceTimersByTimeAsync(500);
    expect(seen).toEqual(['paper']);
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings.theme).toBe('paper');
    expect(look.getLook().theme.name).toBe('paper');
    expect(port.settings).toEqual(look.getState().settings);
  });

  it('a reload a listener starts as the gate closes gets its own number; the newest read wins', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    const look = make(port);
    await look.ready;
    let nested: Promise<void> | null = null;
    look.subscribe(() => {
      if (look.getState().loading && nested === null) nested = look.reload();
    });
    // The second read sees an edit made outside Combine; replies come back newest first.
    let loads = 0;
    port.beforeLoad = () => {
      loads += 1;
      if (loads === 2) port.settings = { version: 1, follow_herdr: false, theme: 'moss' };
    };
    port.holdLoads();
    const outer = look.reload();
    expect(nested).not.toBeNull();
    await vi.waitFor(() => expect(port.heldCount()).toBe(4));
    port.releaseLast(2);
    await vi.waitFor(() => expect(look.getState().settings.theme).toBe('moss'));
    port.release();
    await Promise.all([outer, nested]);
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings.theme).toBe('moss');
    expect(port.settings.theme).toBe('moss');
    look.updateSettings((current) => ({ ...current, font_size: 18 }));
    await look.flush();
    expect(look.getState().saveError).toBeNull();
    expect(port.settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 18 });
  });

  it("a reload a listener starts as a Reset closes the gate reads after the Reset's write", async () => {
    const port = new MemoryLookPort({ error: 'settings.version: must be 1' });
    const look = make(port);
    await look.ready;
    let nested: Promise<void> | null = null;
    look.subscribe(() => {
      if (look.getState().loading && nested === null) nested = look.reload();
    });
    port.holdLoads();
    const reset = look.resetSettings();
    expect(nested).not.toBeNull();
    await reset;
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    port.release();
    await nested;
    await look.flush();
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settingsError).toBeNull();
    expect(look.getState().saveError).toBeNull();
    expect(look.getState().settings).toEqual({ version: 1, theme: 'paper' });
    expect(port.settings).toEqual(look.getState().settings);
  });

  it('a listener that edits as it hears an edit builds on that edit, and both are saved', async () => {
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false } });
    const look = make(port);
    await look.ready;
    let chained = false;
    look.subscribe(() => {
      if (look.getState().settings.theme === 'paper' && !chained) {
        chained = true;
        look.updateSettings((current) => ({ ...current, font_size: 18 }));
      }
    });
    look.updateSettings((current) => ({ ...current, theme: 'paper' }));
    await look.flush();
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'paper', font_size: 18 });
    expect(port.settings).toEqual(look.getState().settings);
  });

  it("a herdr event registration that never settles doesn't hold the settings gate", async () => {
    vi.useFakeTimers();
    const port = new MemoryLookPort({ settings: { version: 1, follow_herdr: false, theme: 'ink' } });
    port.holdRegistration();
    const look = make(port, new FakeMediaQuery(true), 1000);
    let ready = false;
    void look.ready.then(() => {
      ready = true;
    });
    await vi.advanceTimersByTimeAsync(1000);
    expect(ready).toBe(true);
    port.settings = { version: 1, follow_herdr: false, theme: 'moss' };
    port.holdLoads();
    const reloading = look.reload();
    look.updateSettings((current) => ({ ...current, font_size: 18 }));
    port.release();
    await reloading;
    expect(look.getState().loading).toBe(false);
    expect(look.getState().settings).toEqual({ version: 1, follow_herdr: false, theme: 'moss', font_size: 18 });
    await vi.advanceTimersByTimeAsync(500);
    expect(port.settings).toEqual(look.getState().settings);
    expect(look.getState().saveError).toBeNull();
    port.releaseRegistration();
    await vi.advanceTimersByTimeAsync(0);
    expect(port.herdrListenerCount()).toBe(1);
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
    look.updateSettings(() => ({ version: 1, theme: 'moss' }));
    expect(look.getLook()).toBe(DEFAULT_LOOK);
  });
});
