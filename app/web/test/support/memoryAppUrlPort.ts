import type { AppUrlPort } from '../../src/ipc/port';
import type { AppUrl, AppUrlEntry, AppUrlsEvent } from '../../src/model/appUrls';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { OpenedPage } from '../../src/model/webPage';

export type AppUrlCall =
  | { call: 'open'; panel: string; opened: number; app: AppUrl }
  | { call: 'step'; url: string; opened: number; step: 'back' | 'forward' }
  | { call: 'forget'; url: string }
  | { call: 'save'; expected: readonly AppUrl[]; urls: readonly AppUrl[] }
  | { call: 'approve'; app: AppUrl };

/** Notes what the app is told, and says what a test has a host say. */
export class MemoryAppUrlPort implements AppUrlPort {
  readonly calls: AppUrlCall[] = [];
  /** Hears of each opened page, for the port that plays its view. */
  onOpen: ((page: OpenedPage) => void) | null = null;
  private readonly listeners = new Set<(event: AppUrlsEvent) => void>();
  private request = 0;

  async open(page: OpenedPage, app: AppUrl): Promise<void> {
    this.calls.push({ call: 'open', panel: page.panel, opened: page.opened, app });
    this.onOpen?.(page);
  }
  async step({ opened }: OpenedPage, url: string, step: 'back' | 'forward'): Promise<void> { this.calls.push({ call: 'step', url, opened, step }); }
  async forget(_host: HostId, _space: string, url: string): Promise<void> { this.calls.push({ call: 'forget', url }); }
  async save(_host: HostId, _space: string, expected: readonly AppUrl[], urls: readonly AppUrl[]): Promise<DecimalU64> {
    this.calls.push({ call: 'save', expected, urls });
    return this.next();
  }
  async approve(_host: HostId, _space: string, app: AppUrl): Promise<DecimalU64> {
    this.calls.push({ call: 'approve', app });
    return this.next();
  }
  async onEvent(listener: (event: AppUrlsEvent) => void): Promise<() => void> {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  private next(): DecimalU64 {
    this.request += 1;
    return this.last;
  }
  /** The number of the last request. */
  get last(): DecimalU64 { return String(this.request) as DecimalU64; }

  say(event: AppUrlsEvent): void {
    for (const listener of [...this.listeners]) listener(event);
  }
  list(hostId: HostId, space: string, urls: readonly AppUrlEntry[], problem: string | null = null): void {
    this.say({ kind: 'list', hostId, space, urls, problem });
  }
  of<K extends AppUrlCall['call']>(call: K): Extract<AppUrlCall, { call: K }>[] {
    return this.calls.filter((one): one is Extract<AppUrlCall, { call: K }> => one.call === call);
  }
}
