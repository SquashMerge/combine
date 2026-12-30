/** App URLs (#520): what this window knows of them, and the changes the user makes. */
import type { AppUrlPort, WebPagePort } from '../ipc/port';
import { appPanel, type AppUrl, type AppUrlEntry, type AppUrlsEvent, grantOf, isAppPanel, portsOf, sameAddress, urlOfPanel } from '../model/appUrls';
import type { DecimalU64, HostId } from '../model/ids';
import type { PageRef } from '../model/webPage';
import type { WebPages } from './webPages';

export interface SpaceAppUrls {
  urls: readonly AppUrlEntry[];
  /** Why the space's settings can't be used. */
  problem: string | null;
}

export const NO_APP_URLS: SpaceAppUrls = { urls: [], problem: null };

type Answer = Extract<AppUrlsEvent, { request: DecimalU64 }>;
/** Answers that came before their request's number did; the rest are of requests nobody waits for. */
const EARLY_MAX = 16;

const spaceKey = (hostId: HostId, space: string): string => JSON.stringify([hostId, space]);

export class AppUrls {
  private readonly lists = new Map<string, SpaceAppUrls & { hostId: HostId; space: string; stale: boolean }>();
  private readonly listeners = new Set<() => void>();
  private readonly waiting = new Map<string, (answer: Answer | null) => void>();
  private readonly early = new Map<string, Answer>();
  private pages: WebPages | null = null;
  private stopEvents: (() => void) | null = null;
  private disposed = false;

  constructor(private readonly port: AppUrlPort) {
    port.onEvent((event) => this.said(event), (cause) => console.error('an app URLs event was refused', cause)).then(
      (stop) => {
        if (this.disposed) stop();
        else this.stopEvents = stop;
      },
      (cause: unknown) => console.error('app URLs tell nothing', cause),
    );
  }

  /** The pages that end and start with the lists. */
  follow(pages: WebPages): void {
    this.pages = pages;
  }

  dispose(): void {
    this.disposed = true;
    this.stopEvents?.();
    for (const settle of [...this.waiting.values()]) settle(null);
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  list(hostId: HostId, space: string): SpaceAppUrls {
    return this.lists.get(spaceKey(hostId, space)) ?? NO_APP_URLS;
  }

  entry({ hostId, space, panel }: PageRef): AppUrlEntry | undefined {
    return this.list(hostId, space).urls.find(({ url }) => appPanel(url) === panel);
  }

  /**
   * Replaces the list `shown`, which is the one the user changed: the host refuses it when it has
   * another by now. Says whether the approvals were recorded as well. The promise fails with the
   * host's sentence.
   */
  async save(hostId: HostId, space: string, shown: readonly AppUrl[], urls: readonly AppUrl[]): Promise<boolean> {
    const answer = await this.answered(hostId, this.port.save(hostId, space, shown, urls));
    return answer.kind !== 'saved' || answer.approved;
  }

  async approve(hostId: HostId, space: string, app: AppUrl): Promise<void> {
    await this.answered(hostId, this.port.approve(hostId, space, app));
  }

  /** Puts `app` where the address `before` was, or at the end. */
  async put(hostId: HostId, space: string, shown: readonly AppUrl[], before: string | null, app: AppUrl): Promise<boolean> {
    const next = before === null ? [...shown, app] : shown.map((one) => (one.url === before ? app : one));
    const approved = await this.save(hostId, space, shown, next);
    // Another address is another app, and nothing leads to what the old one stored.
    if (before !== null && !sameAddress(app.url, before)) await this.port.forget(hostId, space, before);
    return approved;
  }

  /** Takes a URL out of the list, and deletes what its page stored on this computer. */
  async remove(hostId: HostId, space: string, shown: readonly AppUrl[], url: string): Promise<boolean> {
    const approved = await this.save(hostId, space, shown, shown.filter((one) => one.url !== url));
    await this.port.forget(hostId, space, url);
    return approved;
  }

  step(page: PageRef & { opened: number }, step: 'back' | 'forward'): void {
    this.port.step(page, urlOfPanel(page.panel), step).catch((cause: unknown) => console.error('an app URL call failed', cause));
  }

  /** Ends the other host's page that holds `port` of this computer. */
  freePort(hostId: HostId, port: number): void {
    this.pages?.stopApps(hostId, (ref) => {
      const entry = this.entry(ref);
      return entry !== undefined && portsOf(entry).includes(port);
    });
  }

  /** The port of all web pages, which opens an app URL's page in its own way. */
  pagePort(pages: WebPagePort): WebPagePort {
    const bound = <K extends keyof WebPagePort>(name: K) => pages[name].bind(pages) as WebPagePort[K];
    return {
      place: bound('place'), show: bound('show'), reload: bound('reload'), theme: bound('theme'), selection: bound('selection'), watch: bound('watch'), acted: bound('acted'), drop: bound('drop'), clearData: bound('clearData'),
      focus: bound('focus'), focusApp: bound('focusApp'), unfocus: bound('unfocus'), appUsed: bound('appUsed'), stopDrive: bound('stopDrive'), decide: bound('decide'),
      open: async (page, place, visible) => {
        if (!isAppPanel(page.panel)) return pages.open(page, place, visible);
        const entry = this.entry(page);
        if (entry?.allowed === true) await this.port.open(page, entry, place, visible);
      },
      onEvent: (listener, onInvalid) => pages.onEvent((event) => {
        listener(event);
        if (event.event.type === 'app' && event.event.app.type === 'removed') this.gone(event);
      }, onInvalid),
    };
  }

  /** A list from before the connection was lost has a URL that was removed since. */
  private gone(page: PageRef): void {
    const list = this.lists.get(spaceKey(page.hostId, page.space));
    if (list?.stale !== true) return;
    this.took(page.hostId, page.space, { ...list, urls: list.urls.filter(({ url }) => appPanel(url) !== page.panel) }, true);
  }

  private async answered(hostId: HostId, sent: Promise<DecimalU64>): Promise<Answer> {
    const key = JSON.stringify([hostId, await sent]);
    const early = this.early.get(key);
    this.early.delete(key);
    const answer = early ?? await new Promise<Answer | null>((settle) => { this.waiting.set(key, settle); });
    this.waiting.delete(key);
    if (answer === null) throw new Error('The connection to the host was lost before it answered.');
    if (answer.kind === 'error') throw new Error(answer.message);
    return answer;
  }

  private took(hostId: HostId, space: string, { urls, problem }: SpaceAppUrls, stale: boolean): void {
    this.lists.set(spaceKey(hostId, space), { hostId, space, urls, problem, stale });
    this.pages?.keepApps(hostId, space, new Map(urls.flatMap((app) => (app.allowed ? [[appPanel(app.url), grantOf(app)]] : []))));
    for (const listener of [...this.listeners]) listener();
  }

  private said(event: AppUrlsEvent): void {
    switch (event.kind) {
      case 'list':
        this.took(event.hostId, event.space, event, false);
        return;
      case 'disconnected':
        for (const list of this.lists.values()) if (list.hostId === event.hostId) list.stale = true;
        for (const [key, settle] of [...this.waiting]) if (JSON.parse(key)[0] === event.hostId) settle(null);
        for (const key of [...this.early.keys()]) if (JSON.parse(key)[0] === event.hostId) this.early.delete(key);
        return;
      default: {
        const key = JSON.stringify([event.hostId, event.request]);
        const settle = this.waiting.get(key);
        if (settle !== undefined) return settle(event);
        this.early.set(key, event);
        const oldest = this.early.keys().next();
        if (this.early.size > EARLY_MAX && oldest.done !== true) this.early.delete(oldest.value);
      }
    }
  }
}
