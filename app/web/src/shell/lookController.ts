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
   * The gate: true from the start of a settings operation (the first load, a reload with its save of a
   * pending change, or a Reset) until the newest one issued settles and no other is still
   * starting. Edits wait and Reset is refused meanwhile. herdr's look is read alongside but never holds it.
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
  /**
   * Replaces the stored settings, even an invalid file, with the defaults. `loading` is true until its
   * snapshot applies; refused while `loading`, so a second Reset made while one is in flight does nothing.
   */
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
  // The snapshot the live settings were built on, as the store named it: `chain.base`. The live settings
  // are always that snapshot plus the edits made since, because no edit lands while the gate is closed
  // and a late read applies only when no edit is pending. Each applied snapshot starts a new chain of
  // local edits. A write takes the chain current when it is queued and sends that chain's base when it
  // runs; a write that lands moves its own chain on, so the next write of the same edits names it. A read
  // applied in between starts another chain and never moves a queued write's base, so settings built on
  // any other snapshot are refused rather than written.
  let chain = { base: NO_BASE };
  // Settings operations: the first load, a reload, a Reset. Each is started (the gate closes), then
  // issues its read or write, then settles. `starting` counts those started that haven't issued yet (a
  // reload saving its pending change); the first load is one from the outset. `issued` numbers the newest
  // read or Reset write issued; the gate opens when that one settles and none is still starting, so an
  // older reply never holds the gate.
  let starting = 1;
  let issued = 0;
  // The highest base the store has named in a reply. Requests reach the store independently, so the
  // order they were issued in isn't the order the store read them; the store's bases are. It hands out a
  // higher base for each new baseline, so the read that names the highest base is the store's baseline,
  // whichever was issued first. A read's snapshot applies by its base (see `finish`), so the live
  // settings and their base match the store's baseline and an obsolete reply never replaces them.
  let storeBase = NO_BASE;
  // Edits made while loading, applied in order to the snapshot when the gate opens.
  let waiting: SettingsChange[] = [];
  // While above 0, `set` defers notifying the listeners until the outermost step ends, so a listener that
  // calls back into the controller only ever sees its local state (operation numbers, the queue, `chain`,
  // the timer, the pending change) final.
  let depth = 0;
  let unheard = false;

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
    unheard = true;
    if (depth === 0) notify();
  }

  function notify(): void {
    while (unheard && !disposed) {
      unheard = false;
      for (const listener of [...listeners]) listener();
    }
  }

  /** Runs one step of the controller; the listeners hear its changes once it has finished. */
  function step<T>(run: () => T): T {
    depth += 1;
    try {
      return run();
    } finally {
      depth -= 1;
      if (depth === 0) notify();
    }
  }

  function takeHerdr(report: HerdrLookReport): void {
    step(() => {
      if (state.herdr !== null && report.revision <= state.herdr.revision) return;
      set({ herdr: report });
    });
  }

  const onAppearance = (): void => step(() => set({ systemDark: media?.matches ?? true }));
  media?.addEventListener('change', onAppearance);

  /** Starts a settings operation: the gate closes. Call inside a step. */
  function begin(): void {
    starting += 1;
    if (!state.loading) set({ loading: true });
  }

  /** The started operation issues its read or write now; returns its number. */
  function issue(): number {
    starting -= 1;
    issued += 1;
    return issued;
  }

  /**
   * Settles operation `seq` with its snapshot. A store read's snapshot (one with a base) applies by its
   * base, whichever operation issued it: while the gate is closed, when no reply has named a higher base;
   * once it is open, a late reply only when it names a higher base and no edit is pending, since a pending
   * edit was built on the snapshot shown and its save must be refused if the file changed under it. Any
   * other snapshot (a Reset's, a failed read's) applies only when its operation is the newest issued.
   * When the newest issued settles and no other operation is still starting, the gate opens in the same
   * change, with the waiting edits applied to the live snapshot in order and pending, so an operation a
   * listener starts on hearing it saves them first and reads them back.
   */
  function finish(seq: number, snapshot: Partial<LookState>, snapshotBase?: number): void {
    step(() => {
      const newest = seq === issued;
      let take = newest;
      if (snapshotBase !== undefined && snapshotBase !== NO_BASE) {
        take = state.loading ? snapshotBase >= storeBase : snapshotBase > storeBase && pending === null;
        storeBase = Math.max(storeBase, snapshotBase);
      }
      if (take && snapshotBase !== undefined) chain = { base: snapshotBase };
      const applied = take ? snapshot : {};
      if (!newest) {
        if (take) set(applied);
        return;
      }
      const open = starting === 0;
      const settingsError = applied.settingsError !== undefined ? applied.settingsError : state.settingsError;
      let settings = applied.settings ?? state.settings;
      if (open) {
        const changes = waiting;
        waiting = [];
        let edited = false;
        if (settingsError === null) {
          for (const change of changes) {
            const next = change(settings);
            if (checkAppSettings(next) !== null) continue;
            settings = next;
            edited = true;
          }
        }
        if (edited) schedule(settings);
      }
      set({ ...applied, settings, loading: !open });
    });
  }

  /** Issues the settings read for a started operation and settles it. */
  async function readSettings(): Promise<void> {
    // Numbered in the same step as the call. The number says which operation is the newest, not the order
    // the store reads in: that is the base the reply names.
    const seq = issue();
    try {
      const loaded = await port.loadAppSettings();
      finish(seq, { settings: loaded.settings, settingsError: loaded.error }, loaded.base);
    } catch (cause) {
      finish(seq, { settings: NO_SETTINGS, settingsError: errorText(cause) }, NO_BASE);
    }
  }

  /** Reads herdr's look. It is ordered by its revision and has nothing to do with the settings gate. */
  async function readHerdr(): Promise<void> {
    try {
      takeHerdr(await port.getHerdrLook());
    } catch {
      // The own look stays; the next report or read replaces it.
    }
  }

  /** Makes `next` the pending change, saved after a short quiet time. */
  function schedule(next: AppSettings): void {
    pending = next;
    clearTimeout(timer);
    timer = setTimeout(() => void flush(), SAVE_DELAY_MS);
  }

  /** Applies an edit now: it is pending before the listeners hear it. */
  function apply(change: SettingsChange): void {
    const next = change(state.settings);
    if (checkAppSettings(next) !== null) return;
    schedule(next);
    set({ settings: next });
  }

  /**
   * Queues a write after the others, on the chain of edits current now; `written.base` gets the base it
   * returned, if it was written.
   */
  async function save(settings: AppSettings, overwriteInvalid: boolean, written?: { base: number }): Promise<void> {
    const own = chain;
    saving = saving.then(async () => {
      try {
        // The base is read when the write runs: an earlier write of the same chain may have moved it. A
        // read applied since started another chain, which this write never takes the base of. The new
        // base is final before the listeners hear the result.
        const saved = await port.saveAppSettings(settings, own.base, overwriteInvalid);
        if (written !== undefined) written.base = saved;
        own.base = saved;
        storeBase = Math.max(storeBase, saved);
        step(() => set({ saveError: null }));
      } catch (cause) {
        step(() => set({ saveError: errorText(cause) }));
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
    // The own settings are read at once: herdr's event registration and herdr's read never hold the
    // settings gate, so a registration that never settles can't keep Settings locked.
    const settingsRead = readSettings();
    const herdrRead = (async () => {
      // Subscribing before herdr's read means a report published while it runs isn't missed; the
      // revision keeps the older of two apart.
      try {
        unsubscribe = await port.onHerdrLook(takeHerdr, () => {});
        if (disposed) unsubscribe();
      } catch {
        unsubscribe = null;
      }
      await readHerdr();
    })();
    void Promise.all([settingsRead, herdrRead]).then(() => {
      clearTimeout(timeout);
      resolve();
    });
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
      step(() => {
        if (disposed) return;
        if (state.loading) {
          waiting.push(change);
          return;
        }
        if (state.settingsError !== null) return;
        apply(change);
      });
    },
    flush,
    fontAvailable: isFontAvailable,
    async reload() {
      // The gate closes and the pending change is taken for saving in one step, so a listener that starts
      // an operation on hearing the gate close finds nothing pending and reads after this save.
      const saved = step(() => {
        begin();
        return flush();
      });
      await saved;
      await Promise.all([readSettings(), readHerdr()]);
    },
    async resetSettings() {
      // Single flight: a Reset holds the gate until its snapshot applies, so a second activation, or one
      // made while a read is in flight, is refused. Its write is chained in the same step, so any read a
      // listener starts on hearing the gate close runs after it.
      const started = step(() => {
        if (state.loading || disposed) return null;
        begin();
        clearTimeout(timer);
        timer = undefined;
        pending = null;
        const written = { base: NO_BASE };
        return { seq: issue(), written, saved: save(NO_SETTINGS, true, written) };
      });
      if (started === null) return;
      await started.saved;
      // A written Reset's snapshot is the defaults, at the base the save returned, unless a read the store
      // answered after the write named a higher base.
      const { base: resetBase } = started.written;
      if (resetBase === NO_BASE) finish(started.seq, {});
      else finish(started.seq, { settings: NO_SETTINGS, settingsError: null }, resetBase);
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
