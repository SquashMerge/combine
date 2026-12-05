import type { LookPort } from '../ipc/port';
import type { AppSettings } from '../model/appSettings';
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
}

export interface LookController {
  /** Resolves once the first load settles, or at the timeout. Never rejects. */
  ready: Promise<void>;
  getLook(): Look;
  getState(): LookState;
  subscribe(listener: () => void): () => void;
  /** Applies the settings at once and saves them after a short quiet time. Refused while `settingsError` is set. */
  updateSettings(settings: AppSettings): void;
  /** Saves a pending change now. */
  flush(): Promise<void>;
  /**
   * Reads the stored settings and herdr's look again, after saving any pending change. A settings read
   * that an edit or reset overtakes is dropped, so it never replaces the newer edit.
   */
  reload(): Promise<void>;
  /** Replaces the stored settings, even an invalid file, with the defaults. */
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
  };
  let look = resolveFrom(state);
  let pending: AppSettings | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let saving: Promise<void> = Promise.resolve();
  let unsubscribe: (() => void) | null = null;
  let disposed = false;
  // Counts edits and resets. A settings read that started before the latest one is stale: applying it
  // would revert the edit in the live look while the edit is still saved.
  let edits = 0;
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
    const editsAtStart = edits;
    loadsStarted += 1;
    const seq = loadsStarted;
    const [settings, herdr] = await Promise.allSettled([port.loadAppSettings(), port.getHerdrLook()]);
    // herdr's reports are ordered by their revision; only the settings need this check.
    if (herdr.status === 'fulfilled') takeHerdr(herdr.value);
    if (edits !== editsAtStart || seq < loadApplied) return;
    loadApplied = seq;
    if (settings.status === 'fulfilled') {
      set({ settings: settings.value.settings, settingsError: settings.value.error });
    } else {
      set({ settings: NO_SETTINGS, settingsError: errorText(settings.reason) });
    }
  }

  async function save(settings: AppSettings, overwriteInvalid: boolean): Promise<void> {
    saving = saving.then(async () => {
      try {
        await port.saveAppSettings(settings, overwriteInvalid);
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
      await load();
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
    updateSettings(settings) {
      if (state.settingsError !== null || disposed) return;
      edits += 1;
      pending = settings;
      set({ settings });
      clearTimeout(timer);
      timer = setTimeout(() => void flush(), SAVE_DELAY_MS);
    },
    flush,
    fontAvailable: isFontAvailable,
    async reload() {
      await flush();
      await load();
    },
    async resetSettings() {
      edits += 1;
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
