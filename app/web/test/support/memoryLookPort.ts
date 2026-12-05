import type { LookPort, Unsubscribe } from '../../src/ipc/port';
import type { AppSettings, AppSettingsLoad } from '../../src/model/appSettings';
import type { HerdrLookReport } from '../../src/model/herdrLook';

type Listener = (report: HerdrLookReport) => void;

interface Subscription {
  listener: Listener;
  onInvalid: (cause: unknown) => void;
}

export interface MemoryLookOptions {
  settings?: AppSettings;
  error?: string | null;
  herdr?: HerdrLookReport;
}

export interface RecordedSave {
  settings: AppSettings;
  overwriteInvalid: boolean;
}

/** The message the Rust store refuses a stale save with. */
export const CHANGED_ON_DISK = 'the settings file changed on disk, so Combine did not overwrite it';

const ABSENT: HerdrLookReport = {
  revision: 1,
  status: 'absent',
  home: '',
  detail: null,
  look: null,
};

/**
 * An in-memory LookPort that keeps a baseline as the Rust store does. `settings` is the file on disk; a
 * test that assigns it is an edit outside Combine. A load makes what it read the baseline (a new base
 * only when that differs from the baseline held), and a save is refused as changed on disk unless its
 * base names the baseline and the file still matches it. Loads and saves resolve at once unless the
 * test holds them; failures are set on demand.
 */
export class MemoryLookPort implements LookPort {
  readonly saves: RecordedSave[] = [];
  /** The base each save named, accepted or not. */
  readonly saveBases: number[] = [];
  /** Called as each settings load starts, before it reads; a test can edit `settings` here. */
  beforeLoad: (() => void) | null = null;
  settings: AppSettings;
  error: string | null;
  herdr: HerdrLookReport;
  private readonly subscriptions = new Set<Subscription>();
  private failLoad: Error | null = null;
  private failHerdr: Error | null = null;
  private failSave: Error | null = null;
  private held = false;
  private herdrHeld = false;
  private readonly releases: Array<{ herdr: boolean; resolve: () => void }> = [];
  private savesHeld = false;
  private readonly saveReleases: Array<() => void> = [];
  private baseline: { text: string; base: number } | null = null;
  private readonly arrivals: Array<Promise<void>> = [];
  private saveRepliesHeld = false;
  private readonly saveReplyReleases: Array<() => void> = [];
  private lastBase = 0;

  constructor(options: MemoryLookOptions = {}) {
    this.settings = options.settings ?? { version: 1 };
    this.error = options.error ?? null;
    this.herdr = options.herdr ?? ABSENT;
  }

  /** The next and later loads (settings and herdr) stay pending until `release`. */
  holdLoads(): void {
    this.held = true;
  }

  /** Resolves every load held so far, and stops holding. */
  release(): void {
    this.held = false;
    this.herdrHeld = false;
    for (const { resolve } of this.releases.splice(0)) resolve();
  }

  /** How many loads are held now. */
  heldCount(): number {
    return this.releases.length;
  }

  /** The next and later saves stay pending, before they are written, until `releaseSaves`. */
  holdSaves(): void {
    this.savesHeld = true;
  }

  /** Lets every held save go on, and stops holding; with `count`, lets the oldest `count` go and keeps holding. */
  releaseSaves(count?: number): void {
    if (count === undefined) this.savesHeld = false;
    for (const resolve of this.saveReleases.splice(0, count ?? this.saveReleases.length)) resolve();
  }

  /** The next and later saves are written, but their replies stay pending until `releaseSaveReplies`. */
  holdSaveReplies(): void {
    this.saveRepliesHeld = true;
  }

  /** Lets every held save reply go, and stops holding them. */
  releaseSaveReplies(): void {
    this.saveRepliesHeld = false;
    for (const resolve of this.saveReplyReleases.splice(0)) resolve();
  }

  heldSaveCount(): number {
    return this.saveReleases.length;
  }

  /**
   * The next settings load waits on its way, before it reaches the store and reads, until the returned
   * function is called; later loads go on past it, as independent IPC requests can.
   */
  delayNextArrival(): () => void {
    let arrive!: () => void;
    this.arrivals.push(new Promise<void>((resolve) => (arrive = resolve)));
    return arrive;
  }

  /** The base of the baseline held now, or null before any load. */
  currentBase(): number | null {
    return this.baseline?.base ?? null;
  }

  /** Resolves the last `count` held loads, newest first, and keeps holding. */
  releaseLast(count: number): void {
    for (const { resolve } of this.releases.splice(-count).reverse()) resolve();
  }

  /** Resolves every settings load held so far and stops holding them; held herdr look loads stay held. */
  releaseSettings(): void {
    this.held = false;
    for (let at = this.releases.length - 1; at >= 0; at -= 1) {
      const entry = this.releases[at];
      if (entry?.herdr === false) {
        this.releases.splice(at, 1);
        entry.resolve();
      }
    }
  }

  /** The next and later herdr look loads stay pending until `releaseHerdr`; settings loads go on. */
  holdHerdr(): void {
    this.herdrHeld = true;
  }

  /** Resolves every herdr look load held so far, and stops holding them. */
  releaseHerdr(): void {
    this.herdrHeld = false;
    for (let at = this.releases.length - 1; at >= 0; at -= 1) {
      const entry = this.releases[at];
      if (entry?.herdr === true) {
        this.releases.splice(at, 1);
        entry.resolve();
      }
    }
  }

  rejectLoadAppSettings(reason: Error | null = new Error('settings load failed')): void {
    this.failLoad = reason;
  }

  rejectGetHerdrLook(reason: Error | null = new Error('herdr load failed')): void {
    this.failHerdr = reason;
  }

  rejectSaveAppSettings(reason: Error | null = new Error('settings save failed')): void {
    this.failSave = reason;
  }

  private waitIfHeld(herdr = false): Promise<void> {
    if (!this.held && !(herdr && this.herdrHeld)) return Promise.resolve();
    return new Promise((resolve) => this.releases.push({ herdr, resolve }));
  }

  private snapshotText(): string {
    return JSON.stringify({ settings: this.settings, error: this.error });
  }

  /**
   * Reads the settings when it reaches the store (when called, unless its arrival is delayed), as the file
   * is read, and makes them the baseline then; a held load returns that snapshot on release.
   */
  async loadAppSettings(): Promise<AppSettingsLoad> {
    const arrival = this.arrivals.shift();
    if (arrival !== undefined) await arrival;
    this.beforeLoad?.();
    const text = this.snapshotText();
    if (this.baseline?.text !== text) {
      this.lastBase += 1;
      this.baseline = { text, base: this.lastBase };
    }
    const snapshot = { settings: this.settings, error: this.error, base: this.baseline.base };
    await this.waitIfHeld();
    if (this.failLoad !== null) throw this.failLoad;
    return snapshot;
  }

  async saveAppSettings(settings: AppSettings, base: number, overwriteInvalid = false): Promise<number> {
    this.saveBases.push(base);
    if (this.savesHeld) await new Promise<void>((resolve) => this.saveReleases.push(resolve));
    if (this.failSave !== null) throw this.failSave;
    if (this.baseline === null || this.baseline.base !== base || this.baseline.text !== this.snapshotText()) {
      throw new Error(CHANGED_ON_DISK);
    }
    this.saves.push({ settings, overwriteInvalid });
    this.settings = settings;
    this.error = null;
    this.lastBase += 1;
    this.baseline = { text: this.snapshotText(), base: this.lastBase };
    const written = this.lastBase;
    if (this.saveRepliesHeld) await new Promise<void>((resolve) => this.saveReplyReleases.push(resolve));
    return written;
  }

  async getHerdrLook(): Promise<HerdrLookReport> {
    await this.waitIfHeld(true);
    if (this.failHerdr !== null) throw this.failHerdr;
    return this.herdr;
  }

  private registrationHeld = false;
  private readonly registrations: Array<() => void> = [];

  /** The next `onHerdrLook` registrations stay pending until `releaseRegistration`. */
  holdRegistration(): void {
    this.registrationHeld = true;
  }

  releaseRegistration(): void {
    this.registrationHeld = false;
    for (const resolve of this.registrations.splice(0)) resolve();
  }

  async onHerdrLook(listener: Listener, onInvalid: (cause: unknown) => void): Promise<Unsubscribe> {
    if (this.registrationHeld) await new Promise<void>((resolve) => this.registrations.push(resolve));
    const subscription: Subscription = { listener, onInvalid };
    this.subscriptions.add(subscription);
    return () => {
      this.subscriptions.delete(subscription);
    };
  }

  /** Delivers a `herdr-look-changed` report, and makes it what `getHerdrLook` returns. */
  emitHerdr(report: HerdrLookReport): void {
    this.herdr = report;
    for (const { listener } of [...this.subscriptions]) listener(report);
  }

  /** Delivers a payload the model refused, as the Tauri port reports one. */
  emitInvalid(cause: unknown): void {
    for (const { onInvalid } of [...this.subscriptions]) onInvalid(cause);
  }

  herdrListenerCount(): number {
    return this.subscriptions.size;
  }
}
