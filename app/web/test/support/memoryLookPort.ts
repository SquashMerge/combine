import type { LookPort, Unsubscribe } from '../../src/ipc/port';
import type { AppSettings } from '../../src/model/appSettings';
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

const ABSENT: HerdrLookReport = {
  revision: 1,
  status: 'absent',
  home: '',
  detail: null,
  look: null,
};

/** An in-memory LookPort. Loads resolve at once unless the test holds them; failures are set on demand. */
export class MemoryLookPort implements LookPort {
  readonly saves: RecordedSave[] = [];
  settings: AppSettings;
  error: string | null;
  herdr: HerdrLookReport;
  private readonly subscriptions = new Set<Subscription>();
  private failLoad: Error | null = null;
  private failHerdr: Error | null = null;
  private failSave: Error | null = null;
  private held = false;
  private readonly releases: Array<() => void> = [];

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
    for (const resolve of this.releases.splice(0)) resolve();
  }

  /** How many loads are held now. */
  heldCount(): number {
    return this.releases.length;
  }

  /** Resolves the last `count` held loads, newest first, and keeps holding. */
  releaseLast(count: number): void {
    for (const resolve of this.releases.splice(-count).reverse()) resolve();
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

  private waitIfHeld(): Promise<void> {
    if (!this.held) return Promise.resolve();
    return new Promise((resolve) => this.releases.push(resolve));
  }

  /** Reads the settings when called, as the file is read; a held load returns that snapshot on release. */
  async loadAppSettings(): Promise<{ settings: AppSettings; error: string | null }> {
    const snapshot = { settings: this.settings, error: this.error };
    await this.waitIfHeld();
    if (this.failLoad !== null) throw this.failLoad;
    return snapshot;
  }

  saveAppSettings(settings: AppSettings, overwriteInvalid = false): Promise<void> {
    if (this.failSave !== null) return Promise.reject(this.failSave);
    this.saves.push({ settings, overwriteInvalid });
    this.settings = settings;
    return Promise.resolve();
  }

  async getHerdrLook(): Promise<HerdrLookReport> {
    await this.waitIfHeld();
    if (this.failHerdr !== null) throw this.failHerdr;
    return this.herdr;
  }

  onHerdrLook(listener: Listener, onInvalid: (cause: unknown) => void): Promise<Unsubscribe> {
    const subscription: Subscription = { listener, onInvalid };
    this.subscriptions.add(subscription);
    return Promise.resolve(() => {
      this.subscriptions.delete(subscription);
    });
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
