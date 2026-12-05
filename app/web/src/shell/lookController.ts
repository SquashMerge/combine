import type { LookPort } from '../ipc/port';
import { type AppSettings, checkAppSettings } from '../model/appSettings';
import type { HerdrLookReport } from '../model/herdrLook';
import { DEFAULT_LOOK, type Look, resolveLook, sameTerminalLook } from '../model/look';
import { applyLookToRoot } from './applyLook';

/** The part of a MediaQueryList the controller reads. */
export type AppearanceQuery = Pick<MediaQueryList, 'matches' | 'addEventListener' | 'removeEventListener'>;

/** What the controller knows besides the look itself; replaced, never mutated, on each change. */
export interface LookState {
  settings: AppSettings;
  /** Why the stored settings could not be loaded; while set, writes are refused. */
  settingsError: string | null;
  /** The last save that failed, until the next one succeeds. */
  saveError: string | null;
  herdr: HerdrLookReport | null;
  systemDark: boolean;
  /**
   * True while the settings are being read (the first load, or a reload with its save of a pending
   * change). Edits wait and Reset is refused until the read's snapshot is applied.
   */
  loading: boolean;
}

/** An edit: the new settings, built from the newest ones. */
export type SettingsChange = (current: AppSettings) => AppSettings;

export interface LookController {
  /** Resolves once the first load settles, or at the timeout. Never rejects. */
  ready: Promise<void>;
  getLook(): Look;
  getState(): LookState;
  subscribe(listener: () => void): () => void;
  /**
   * Applies the change to the newest settings at once and saves the result after a short quiet time.
   * While `loading`, the change waits and is applied to the snapshot the read brings. Refused while
   * `settingsError` is set, and a change whose result fails the settings rules is dropped.
   */
  updateSettings(change: SettingsChange): void;
  /** Saves a pending change now. */
  flush(): Promise<void>;
  /**
   * Saves any pending change, then reads the stored settings and herdr's look again. `loading` is true
   * from the start of the save until the read's snapshot is applied, so no edit can fall between the
   * read and the settings it replaces.
   */
  reload(): Promise<void>;
  /** Replaces the stored settings, even an invalid file, with the defaults. Refused while `loading`. */
  resetSettings(): Promise<void>;
  /** Whether a font family can be drawn here: bundled or installed. */
  fontAvailable(name: string): boolean;
  dispose(): void;
}

export interface LookControllerOptions {
  port: LookPort;
  media: AppearanceQuery | null;
  root: HTMLElement;
  isFontAvailable: (name: string) => boolean;
  loadTimeoutMs?: number;
}

const SAVE_DELAY_MS = 500;
const DEFAULT_LOAD_TIMEOUT_MS = 1000;
const NO_SETTINGS: AppSettings = { version: 1 };
/** No base: the settings were never read, so every save is refused as changed on disk. */
const NO_BASE = 0;

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

export function createLookController({
  port,
  media,
  root,
  isFontAvailable,
  loadTimeoutMs = DEFAULT_LOAD_TIMEOUT_MS,
}: LookControllerOptions): LookController {
  const listeners = new Set<() => void>();
  let state: LookState = {
    settings: NO_SETTINGS,
    settingsError: null,
    saveError: null,
    herdr: null,
    systemDark: media?.matches ?? true,
    loading: true,
  };
  let look = resolveFrom(state);
  let pending: AppSettings | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let saving: Promise<void> = Promise.resolve();
  let unsubscribe: (() => void) | null = null;
  let disposed = false;
  // The snapshot the live settings were built on, as the store named it. The live settings are always
  // that snapshot plus the edits made since, because no edit lands while a read is in flight; a save
  // sends it, so settings built on any other snapshot are refused rather than written.
  let base = NO_BASE;
  // Reads in flight, the first load included; `loading` is true while any is.
  let reads = 1;
  // Edits made while loading, applied in order to the snapshot the read brings.
  let waiting: SettingsChange[] = [];
  // Orders the reads; an older read that settles after a newer one was applied is dropped.
  let loadsStarted = 0;
  let loadApplied = 0;

  function resolveFrom(from: LookState): Look {
    return resolveLook({
      settings: from.settings,
      herdr: from.herdr,
      systemDark: from.systemDark,
      isFontAvailable,
    });
  }

  applyLookToRoot(root, look);

  function set(change: Partial<LookState>): void {
    if (disposed) return;
    state = { ...state, ...change };
    const next = resolveFrom(state);
    // An unchanged terminal look keeps its identity, so terminals don't re-render for a chrome-only change.
    look = sameTerminalLook(look.terminal, next.terminal) ? { ...next, terminal: look.terminal } : next;
    applyLookToRoot(root, look);
    for (const listener of [...listeners]) listener();
  }

  function takeHerdr(report: HerdrLookReport): void {
    if (state.herdr !== null && report.revision <= state.herdr.revision) return;
    set({ herdr: report });
  }

  const onAppearance = (): void => set({ systemDark: media?.matches ?? true });
  media?.addEventListener('change', onAppearance);

  async function load(): Promise<void> {
    loadsStarted += 1;
    const seq = loadsStarted;
    const [settings, herdr] = await Promise.allSettled([port.loadAppSettings(), port.getHerdrLook()]);
    // herdr's reports are ordered by their revision; only the settings need this check.
    if (herdr.status === 'fulfilled') takeHerdr(herdr.value);
    if (seq < loadApplied) return;
    loadApplied = seq;
    if (settings.status === 'fulfilled') {
      base = settings.value.base;
      set({ settings: settings.value.settings, settingsError: settings.value.error });
    } else {
      base = NO_BASE;
      set({ settings: NO_SETTINGS, settingsError: errorText(settings.reason) });
    }
  }

  function apply(change: SettingsChange): void {
    const next = change(state.settings);
    if (checkAppSettings(next) !== null) return;
    pending = next;
    set({ settings: next });
    clearTimeout(timer);
    timer = setTimeout(() => void flush(), SAVE_DELAY_MS);
  }

  /** Counts a read in; `loading` turns on with the first. */
  function beginRead(): void {
    reads += 1;
    if (reads === 1) set({ loading: true });
  }

  /** Counts a read out; with the last, `loading` turns off and the waiting edits apply to the snapshot. */
  function endRead(): void {
    reads -= 1;
    if (reads > 0) return;
    const changes = waiting;
    waiting = [];
    set({ loading: false });
    if (state.settingsError !== null) return;
    for (const change of changes) apply(change);
  }

  async function save(settings: AppSettings, overwriteInvalid: boolean): Promise<void> {
    saving = saving.then(async () => {
      try {
        // The base is read when the save runs: an earlier save in the chain may have moved it.
        base = await port.saveAppSettings(settings, base, overwriteInvalid);
        set({ saveError: null });
      } catch (cause) {
        set({ saveError: errorText(cause) });
      }
    });
    await saving;
  }

  function flush(): Promise<void> {
    clearTimeout(timer);
    timer = undefined;
    const settings = pending;
    pending = null;
    return settings === null ? saving : save(settings, false);
  }

  const ready = new Promise<void>((resolve) => {
    const timeout = setTimeout(resolve, loadTimeoutMs);
    void (async () => {
      // Subscribing first means a report published while the first load runs isn't missed; the
      // revision keeps the older of two apart.
      try {
        unsubscribe = await port.onHerdrLook(takeHerdr, () => {});
        if (disposed) unsubscribe();
      } catch {
        unsubscribe = null;
      }
      try {
        await load();
      } finally {
        endRead();
      }
      clearTimeout(timeout);
      resolve();
    })();
  });

  return {
    ready,
    getLook: () => look,
    getState: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    updateSettings(change) {
      if (disposed) return;
      if (state.loading) {
        waiting.push(change);
        return;
      }
      if (state.settingsError !== null) return;
      apply(change);
    },
    flush,
    fontAvailable: isFontAvailable,
    async reload() {
      beginRead();
      try {
        await flush();
        await load();
      } finally {
        endRead();
      }
    },
    async resetSettings() {
      if (state.loading || disposed) return;
      clearTimeout(timer);
      timer = undefined;
      pending = null;
      await save(NO_SETTINGS, true);
      if (state.saveError === null) set({ settings: NO_SETTINGS, settingsError: null });
    },
    dispose() {
      disposed = true;
      clearTimeout(timer);
      media?.removeEventListener('change', onAppearance);
      unsubscribe?.();
      listeners.clear();
    },
  };
}

/** A controller that holds one look and never touches the DOM or a port; for tests and plain embedding. */
export function staticLookController(look: Look = DEFAULT_LOOK): LookController {
  const state: LookState = {
    settings: NO_SETTINGS,
    settingsError: null,
    saveError: null,
    herdr: null,
    systemDark: true,
    loading: false,
  };
  return {
    ready: Promise.resolve(),
    getLook: () => look,
    getState: () => state,
    subscribe: () => () => {},
    updateSettings: () => {},
    flush: () => Promise.resolve(),
    reload: () => Promise.resolve(),
    resetSettings: () => Promise.resolve(),
    fontAvailable: () => false,
    dispose: () => {},
  };
}
