/**
 * The web pages this window has open (#458): one view each, however many tiles want to show it. A
 * page is drawn in the tile that showed it last, stays as it is while its tab is hidden, and is
 * ended when its panel goes. This is the only place that opens, places, hides and ends a page.
 */
import type { WebPagePort } from '../ipc/port';
import { type AppPlace, isAppPanel } from '../model/appUrls';
import type { HostId } from '../model/ids';
import type { OpenedPage, PageConsoleLine, PageAsker, PageDecision, PageEvent, PageRef, PagePlace, Undone, WebPageEvent } from '../model/webPage';
import { PAGES_LOADED_MAX, type PagePhase } from '../model/webPanel';
import { cutHoles, isCovered, type Rect, watchCover } from './webCover';

/** The most console lines kept; the app keeps no more either. */
const LINES_MAX = 200;
/** A second crash within this long after the first isn't answered by another reload. */
const CRASH_AGAIN_MS = 60_000;
/** A page that still loads after this long is shown as it is. */
const SHOW_AT_LATEST_MS = 1_500;

/** How long the line about an agent stays after it is done, so that it can be read and stopped. */
export const AGENT_STAYS_MS = 1_500;

/**
 * Where a document of Combine's own starts to count what it tells the app: above all that one before
 * it counted. A call of that one which arrives late, after a reload of the window, is then old.
 */
export const countsFrom = (): number => Math.ceil(performance.timeOrigin);

/** One tile's wish to show a page. */
export interface PageTile {
  /** Where the page goes. */
  hole: HTMLElement;
  /** The user pressed the page, so its tile has the focus. */
  onPress(): void;
  /** The user left the page by the keyboard. */
  onLeave(): void;
  /** The user pressed something in the page that refreshes its data. */
  onRefresh?(current: () => boolean): void;
  /** The page fills the user's request box about its panel. Says why it can't. */
  onAsk?(about: PageAbout): Undone | null;
  /** The user went on to a terminal or a field outside the tile, which has the focus now. */
  isLeft?(): boolean;
}

export const NO_BOX: Undone = { why: 'refused', text: 'Nothing can be asked here.' };

/** What a request the user may write is about, in the page's words. */
export interface PageAbout {
  label: string;
  text: string;
}

/** What a page wants to select, by the user's input in it. */
export interface PageSelection {
  page: PageRef;
  key: string;
  valueJson: string | null;
  /** Whether that very view of the page is still open and may run. */
  current(): boolean;
  /** Told once: null when the host took it. */
  done(problem: Undone | null): void;
}

export interface PageView {
  phase: PagePhase;
  /** Whether the native view is to be seen, so that its tile must keep its place free. */
  drawn: boolean;
  /** The tile the page is drawn in. */
  tile: PageTile | null;
  /** A newer version is here and waits, for a reload or until the page isn't used. */
  newer: boolean;
  hangs: boolean;
  /** The host can't say just now whether the plugin's page may run, so it stays as it was. */
  unsettled: boolean;
  lines: readonly PageConsoleLine[];
  /** The address of the link pressed last; only the user opens it. */
  link: string | null;
  /** A decision is on its way to the host. */
  deciding: boolean;
  /** Why the last decision doesn't hold. */
  problem: string | null;
  cleared: boolean;
  /** Why the page's data may still be there after the user cleared it. */
  notCleared: string | null;
  /** Where an app's page is, once it said so. */
  at: AppPlace | null;
  /** The sites the page may reach that is loaded or loading. Null without one, or before they are told. */
  sites: readonly string[] | null;
  /** The agent that uses the page, or did a moment ago. */
  agent: string | null;
}

export const NO_PAGE: PageView = {
  phase: { type: 'waiting' }, drawn: false, tile: null, newer: false, hangs: false, unsettled: false, lines: [], link: null, deciding: false,
  problem: null, cleared: false, notCleared: null, at: null, sites: null, agent: null,
};

interface Page {
  ref: PageRef;
  opened: number;
  /** Goes up with each view the page had, and when it has none any more. */
  turn: number;
  /** The document in its view, the newest that was told. Null once the user asked for another view. */
  document: { view: number; document: number } | null;
  /** The newest view it loads in or has. */
  loadsIn: number;
  /** The newest view that is gone, or that the user asked to have replaced. What it still says is old. */
  left: number;
  view: PageView;
  /** The tiles that want it, the one it is drawn in last. */
  tiles: PageTile[];
  /** What an app URL's page was opened with: its address and ports. */
  grant: string | undefined;
  /** The app was asked to open it, and not to end it since. */
  open: boolean;
  /** The user asked for it as it is open now, however many others are loaded. */
  wanted: boolean;
  /** The decision an answer is waited for. */
  asked: PageDecision | null;
  used: number;
  crashedAt: number | null;
  /** Ends the wait for a page that is slow to load. */
  slow: ReturnType<typeof setTimeout> | null;
  /** Ends the line about an agent that is done. */
  agentGoes: ReturnType<typeof setTimeout> | null;
  /** What the app was told last. */
  told: { place: string; visible: boolean };
}

const pageKey = ({ hostId, space, panel }: PageRef): string => JSON.stringify([hostId, space, panel]);
const NOWHERE: PagePlace = { x: 0, y: 0, width: 0, height: 0, under: false };
const loads = ({ view }: Page): boolean => view.phase.type === 'loading' || view.phase.type === 'loaded';

export class WebPages {
  private readonly pages = new Map<string, Page>();
  private readonly listeners = new Set<() => void>();
  /** The app URLs that may be open, each with its address and ports. */
  private readonly grants = new Map<string, string>();
  private cover: ReturnType<typeof watchCover> | null = null;
  private watched: ReadonlySet<HTMLElement> = new Set();
  private serial = 0;
  private clock = 0;
  private stopEvents: (() => void) | null = null;
  private disposed = false;
  /** Counts the window's watches of a space. */
  private watching = countsFrom();
  private select: ((selection: PageSelection) => void) | null = null;

  constructor(
    private readonly port: WebPagePort,
    private readonly now: () => number = Date.now,
  ) {
    port.onEvent((event) => this.said(event), (cause) => console.error('a web page event was refused', cause)).then(
      (stop) => {
        if (this.disposed) stop();
        else this.stopEvents = stop;
      },
      (cause: unknown) => console.error('web pages tell nothing', cause),
    );
  }

  dispose(): void {
    this.disposed = true;
    this.stopEvents?.();
    for (const page of [...this.pages.values()]) this.forget(page);
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  /** Who puts what the pages select in the queue of all selections. */
  selectWith(select: ((selection: PageSelection) => void) | null): void {
    this.select = select;
    // It may have watched before these pages were there to hear of it.
    this.watch();
  }

  /** The window watches another space, or the same one anew. What a page wanted before that is void. */
  watch(): void {
    this.watching += 1;
    this.send(this.port.watch(this.watching));
  }

  /** Says in the page's console what Combine didn't do for it. */
  refused(ref: PageRef, text: string): void {
    this.withPage(ref, (page) => this.take(page, { type: 'console', line: { level: 'refused', text, source: null, line: null } }));
  }

  view(ref: PageRef): PageView {
    return this.pages.get(pageKey(ref))?.view ?? NO_PAGE;
  }

  /** A tile shows the page from now on, and takes it from the tile that did. Returns what ends that. */
  attach(ref: PageRef, tile: PageTile): () => void {
    const page = this.pageOf(ref);
    page.tiles.push(tile);
    this.drawIn(page);
    return () => {
      page.tiles = page.tiles.filter((one) => one !== tile);
      if (this.pages.get(pageKey(ref)) === page) this.drawIn(page);
    };
  }

  /** Draws the page in `tile`, which wants it already. */
  showHere(ref: PageRef, tile: PageTile): void {
    const page = this.pages.get(pageKey(ref));
    if (page === undefined || !page.tiles.includes(tile)) return;
    page.tiles = [...page.tiles.filter((one) => one !== tile), tile];
    this.drawIn(page);
  }

  /** The user wants the page, however many are open. */
  load(ref: PageRef): void {
    this.withPage(ref, (page) => {
      this.open(page);
      page.wanted = true;
    });
  }

  /** As the user asked. */
  reload(ref: PageRef): void {
    this.withPage(ref, (page) => {
      if (page.open) this.again(page);
      else this.open(page);
      page.wanted = true;
    });
  }

  private again(page: Page): void {
    page.turn += 1;
    this.leaves(page);
    this.set(page, { link: null, newer: false, hangs: false, problem: null, cleared: false, notCleared: null });
    this.send(this.port.reload(this.named(page)));
  }

  /** Ends the page as the user asked. It stays ended until they load it. */
  stop(ref: PageRef): void {
    this.withPage(ref, (page) => this.close(page, 'stopped'));
  }

  clearData(ref: PageRef): void {
    // Also of a page that was never opened here: the user hears what came of it.
    this.set(this.pageOf(ref), { cleared: false, notCleared: null });
    this.port.clearData(ref).then(
      // An open page's own event says it.
      () => this.withPage(ref, (page) => { if (!page.open) this.set(page, { cleared: true }); }),
      (cause: unknown) => {
        const notCleared = cause instanceof Error ? cause.message : String(cause);
        this.withPage(ref, (page) => this.set(page, { cleared: false, notCleared }));
      },
    );
  }

  decide(ref: PageRef, decision: PageDecision): void {
    this.withPage(ref, (page) => {
      // A page that was stopped or unloaded isn't known to the app, which approves only one that is.
      // To revoke one needs no page, and must start none.
      if (!page.open && decision.type === 'approve') this.open(page);
      page.wanted = decision.type === 'approve';
      page.asked = decision;
      this.set(page, { deciding: true, problem: null });
      this.port.decide(this.named(page), decision).catch((cause: unknown) => {
        // The page may have been opened anew, or another decision made.
        if (page.asked === decision) this.set(page, { deciding: false, problem: cause instanceof Error ? cause.message : String(cause) });
      });
    });
  }

  /** The user has the page to themselves again. */
  stopAgent(ref: PageRef): void {
    this.send(this.port.stopDrive(ref));
    this.withPage(ref, (page) => this.driven(page, null, 0));
  }

  /** The user goes to the page by the keyboard. */
  focus(ref: PageRef): void {
    this.withPage(ref, (page) => {
      if (page.view.drawn && page.view.tile !== null) this.send(this.port.focus(this.named(page)));
    });
  }

  /** Something the user asked for needs the keyboard, which a page may have. */
  takeKeyboard(): void {
    if (this.pages.size > 0) this.send(this.port.focusApp());
  }

  dismissLink(ref: PageRef): void {
    this.withPage(ref, (page) => this.set(page, { link: null }));
  }

  /** Ends the pages of a space whose panels are gone; `panels` are the ones it has. */
  keep(hostId: string, space: string, panels: ReadonlySet<string>): void {
    for (const page of [...this.pages.values()]) {
      const { ref } = page;
      if (ref.hostId === hostId && ref.space === space && !isAppPanel(ref.panel) && !panels.has(ref.panel)) this.forget(page);
    }
  }

  /**
   * The app URLs of a space that may be open, by their panels, each with its address and ports. Any
   * other ends, and one whose ports changed starts anew.
   */
  keepApps(hostId: HostId, space: string, apps: ReadonlyMap<string, string>): void {
    for (const key of [...this.grants.keys()]) {
      const [host, of] = JSON.parse(key) as string[];
      if (host === hostId && of === space) this.grants.delete(key);
    }
    for (const [panel, grant] of apps) this.grants.set(pageKey({ hostId, space, panel }), grant);
    for (const page of this.appsOf(hostId, space)) {
      const grant = apps.get(page.ref.panel);
      const shown = page.view.tile !== null;
      const { phase } = page.view;
      const unloaded = phase.type === 'idle' && phase.why === 'unloaded';
      // The host took it back, and has it again: the space was gone for a moment.
      const back = phase.type === 'app' && (phase.trouble.type === 'removed' || phase.trouble.type === 'not_approved');
      if (grant === undefined) {
        if (shown) this.close(page, 'unloaded');
        else this.forget(page);
      } else if (page.open ? page.grant !== grant || back : shown && unloaded) {
        if (shown) this.open(page);
        else this.close(page, 'unloaded');
      }
    }
  }

  /** Ends a space's app URLs, since it has no Web tab any more to show them in. */
  endApps(hostId: HostId, space: string): void {
    for (const page of this.appsOf(hostId, space)) if (page.view.tile === null) this.forget(page);
  }

  /** The number an open page goes by now. */
  openedPage(ref: PageRef): OpenedPage | null {
    const page = this.pages.get(pageKey(ref));
    return page?.open === true ? this.named(page) : null;
  }

  private appsOf(hostId: HostId, space: string): Page[] {
    return [...this.pages.values()].filter(({ ref }) => ref.hostId === hostId && ref.space === space && isAppPanel(ref.panel));
  }

  /** Ends the app URLs of a host that hold one of this computer's ports, for another host's. */
  stopApps(hostId: HostId, holds: (ref: PageRef) => boolean): void {
    for (const page of [...this.pages.values()]) {
      if (page.ref.hostId === hostId && isAppPanel(page.ref.panel) && page.open && holds(page.ref)) this.close(page, 'stopped');
    }
  }

  /** Ends the pages of hosts the app has no more. */
  keepHosts(hosts: ReadonlySet<string>): void {
    for (const page of [...this.pages.values()]) if (!hosts.has(page.ref.hostId)) this.forget(page);
  }

  endHost(hostId: HostId): void {
    for (const page of [...this.pages.values()]) if (page.ref.hostId === hostId) this.forget(page);
  }

  private withPage(ref: PageRef, act: (page: Page) => void): void {
    const page = this.pages.get(pageKey(ref));
    if (page !== undefined) act(page);
  }

  private pageOf(ref: PageRef): Page {
    const key = pageKey(ref);
    let page = this.pages.get(key);
    if (page === undefined) {
      page = {
        ref: { hostId: ref.hostId, space: ref.space, panel: ref.panel }, opened: 0, turn: 0, document: null, loadsIn: -1, left: -1, view: NO_PAGE, tiles: [], grant: undefined, open: false, wanted: false, asked: null,
        used: 0, crashedAt: null, slow: null, agentGoes: null, told: { place: '', visible: false },
      };
      this.pages.set(key, page);
    }
    return page;
  }

  private named(page: Page): OpenedPage {
    return { ...page.ref, opened: page.opened };
  }

  private send(call: Promise<void>): void {
    call.catch((cause: unknown) => console.error('a web page call failed', cause));
  }

  private set(page: Page, change: Partial<PageView>): void {
    page.view = { ...page.view, ...change };
    for (const listener of [...this.listeners]) listener();
  }

  /** The page's tiles changed: it is drawn in the last of them, or hidden without one. */
  private drawIn(page: Page): void {
    const tile = page.tiles.at(-1) ?? null;
    page.used = ++this.clock;
    if (tile !== page.view.tile) this.set(page, { tile });
    if (tile !== null && !page.open && !(page.view.phase.type === 'idle' && page.view.phase.why === 'stopped')) {
      if (this.makeRoom(page)) this.open(page);
      else this.set(page, { phase: { type: 'idle', why: 'full' } });
    }
    this.placeAll();
  }

  /**
   * Whether one more page may load: the hidden ones unused longest are unloaded for it. A page that is
   * hidden itself takes no place of one used after it.
   */
  private makeRoom(wanted: Page): boolean {
    const others = [...this.pages.values()].filter((page) => page !== wanted && page.open && loads(page));
    const many = others.length - PAGES_LOADED_MAX + 1;
    if (many <= 0) return true;
    const unload = others
      .filter((page) => page.view.tile === null && (wanted.view.tile !== null || page.used < wanted.used))
      .sort((a, b) => a.used - b.used).slice(0, many);
    if (unload.length < many) return false;
    for (const page of unload) this.close(page, 'unloaded');
    return true;
  }

  /**
   * A page starts to load, and only now takes one of the places: any number may have waited for their
   * host or for the user. A hidden one makes room also for a page the user asked for, which loads
   * without that too. False when there is none for it, and it is ended.
   */
  private admit(page: Page): boolean {
    if (loads(page) || this.makeRoom(page) || page.wanted) return true;
    this.close(page, page.view.tile === null ? 'unloaded' : 'full');
    return false;
  }

  private open(page: Page): void {
    page.opened = ++this.serial;
    page.turn += 1;
    page.document = null;
    page.open = true;
    page.wanted = false;
    page.grant = this.grants.get(pageKey(page.ref));
    page.asked = null;
    page.told = { place: '', visible: false };
    this.set(page, { phase: { type: 'waiting' }, drawn: false, newer: false, hangs: false, unsettled: false, lines: [], link: null, at: null, deciding: false, problem: null, cleared: false, notCleared: null, sites: null, agent: null });
    this.send(this.port.open(this.named(page), this.placeOf(page)?.place ?? NOWHERE, false));
  }

  private close(page: Page, why: 'unloaded' | 'stopped' | 'full'): void {
    if (page.open) this.send(this.port.drop(this.named(page)));
    page.open = false;
    page.turn += 1;
    this.notSlow(page);
    this.driven(page, null, 0);
    this.set(page, { phase: { type: 'idle', why }, drawn: false, newer: false, hangs: false, unsettled: false, link: null, lines: [], at: null, sites: null, agent: null });
    this.placeAll();
  }

  private forget(page: Page): void {
    this.close(page, 'unloaded');
    this.pages.delete(pageKey(page.ref));
  }

  private driven(page: Page, agent: string | null, stays = AGENT_STAYS_MS): void {
    if (page.agentGoes !== null) clearTimeout(page.agentGoes);
    page.agentGoes = null;
    if (agent !== null || stays === 0) {
      if (page.view.agent !== agent) this.set(page, { agent });
    } else if (page.view.agent !== null) {
      page.agentGoes = setTimeout(() => this.driven(page, null, 0), stays);
    }
  }

  private notSlow(page: Page): void {
    if (page.slow !== null) clearTimeout(page.slow);
    page.slow = null;
  }

  /** Every view it had until now is gone, with what is in it, or will be replaced. */
  private leaves(page: Page): void {
    page.left = page.loadsIn;
    page.document = null;
  }

  private phase(page: Page, phase: PagePhase, more: Partial<PageView> = {}): void {
    this.notSlow(page);
    // The view that loaded is the one that was loading.
    if (phase.type !== 'loaded') {
      page.turn += 1;
      this.leaves(page);
    }
    // An app's page isn't in its view before it is loaded.
    if (phase.type === 'loading' && !isAppPanel(page.ref.panel)) {
      page.slow = setTimeout(() => {
        page.slow = null;
        this.set(page, { drawn: true });
        this.placeAll();
      }, SHOW_AT_LATEST_MS);
    }
    this.set(page, { hangs: false, sites: null, ...more, phase, drawn: phase.type === 'loaded' });
    this.placeAll();
  }

  private said({ event, ...named }: WebPageEvent): void {
    const page = this.pages.get(pageKey(named));
    // An event of a page as it was opened before is of no use now. What came of a revoke is told of a
    // page that isn't open too.
    if (page === undefined || (!page.open && event.type !== 'decided') || page.opened !== named.opened) return;
    this.take(page, event);
  }

  private take(page: Page, event: PageEvent): void {
    switch (event.type) {
      case 'waiting':
      case 'not_allowed':
        this.phase(page, { type: event.type }, { newer: false, link: null, lines: [] });
        return;
      case 'loading':
        if (!this.admit(page)) return;
        // A new view, whose console starts empty.
        this.phase(page, { type: 'loading' }, { newer: false, link: null, lines: [], sites: event.hosts ?? null });
        // Also before the first word of its document: Reload must know what it leaves.
        page.loadsIn = event.view ?? page.loadsIn;
        return;
      case 'loaded':
        if (!this.admit(page)) return;
        this.phase(page, { type: 'loaded', ...(event.unsandboxed ? { unsandboxed: true } : {}) }, { problem: null, sites: event.hosts ?? null });
        return;
      case 'failed':
        this.phase(page, { type: 'failed', problem: event.problem });
        return;
      case 'crashed': {
        const before = page.crashedAt;
        page.crashedAt = this.now();
        this.phase(page, { type: 'crashed' }, { newer: false });
        if (before === null || page.crashedAt - before > CRASH_AGAIN_MS) this.again(page);
        return;
      }
      case 'newer':
        this.set(page, { newer: true });
        return;
      case 'not_newer':
        this.set(page, { newer: false });
        return;
      case 'hangs':
        this.set(page, { hangs: event.hangs });
        return;
      case 'unsettled':
        this.set(page, { unsettled: event.unsettled });
        return;
      case 'console':
        this.set(page, { lines: [...page.view.lines, event.line].slice(-LINES_MAX) });
        return;
      case 'link':
        this.set(page, { link: event.address });
        return;
      case 'cleared':
        this.set(page, { cleared: true, notCleared: null });
        return;
      case 'decided':
        if (page.view.deciding) this.set(page, { deciding: false, problem: event.problem });
        return;
      case 'driven':
        this.driven(page, event.agent);
        return;
      case 'select':
        this.selects(page, event);
        return;
      case 'refresh':
        this.refreshes(page, event.by);
        return;
      case 'ask':
        this.send(this.port.acted(this.named(page), event.by.view, event.call, this.asks(page, event)));
        return;
      case 'document':
        page.loadsIn = Math.max(page.loadsIn, event.view);
        if (event.view > page.left) page.document = { view: event.view, document: event.document };
        return;
      case 'pressed':
        page.used = ++this.clock;
        // A press on a page of its own view reaches no listener of this window.
        this.send(this.port.appUsed());
        page.view.tile?.onPress();
        return;
      case 'left':
        page.view.tile?.onLeave();
        return;
      case 'app':
        if (event.app.type === 'at') this.set(page, { at: event.app });
        else this.phase(page, { type: 'app', trouble: event.app }, { link: null });
        return;
      case 'title':
        // The page's own word, which could pass for Combine's: the panel's title names it.
        return;
    }
  }

  /** Whether that document still is the one the user has before them and may run, in the same watch. */
  private asker(page: Page, by: PageAsker): () => boolean {
    const { turn } = page;
    return () => page.turn === turn && !page.view.unsettled && this.isBefore(page, by);
  }

  /** The same, also while nobody can say whether the page may run. */
  private isBefore(page: Page, by: PageAsker): boolean {
    return page.open && by.watch === this.watching && page.document?.view === by.view && page.document.document === by.document;
  }

  /** A pressed refresh of the page the user has before them runs, or its console says why not. */
  private refreshes(page: Page, by: PageAsker): void {
    if (!this.isBefore(page, by)) return;
    const { unsettled, tile } = page.view;
    if (unsettled) this.refused(page.ref, "combine.refresh: It can't be told just now whether this page may run.");
    else if (tile?.onRefresh === undefined) this.refused(page.ref, "combine.refresh: The page isn't shown in a tile.");
    // It may wait before it is sent, and the page be another one by then, or not be allowed any more.
    else tile.onRefresh(this.asker(page, by));
  }

  private asks(page: Page, { by, label, text }: Extract<PageEvent, { type: 'ask' }>): Undone | null {
    const { tile } = page.view;
    if (tile === null || !this.asker(page, by)()) return { why: 'dropped', text: 'The page was replaced, or its space left, before that.' };
    if (tile.onAsk === undefined) return NO_BOX;
    // The user went on to something of Combine's, which keeps the keyboard.
    if (this.placeOf(page)?.place.under === true) return { why: 'busy', text: 'Something of Combine is open over the page.' };
    if (tile.isLeft?.() === true) return { why: 'busy', text: 'The keyboard is somewhere else by now.' };
    const problem = tile.onAsk({ label, text });
    if (problem === null) this.send(this.port.unfocus(this.named(page), by.view));
    return problem;
  }

  private selects(page: Page, { by, call, key, valueJson }: Extract<PageEvent, { type: 'select' }>): void {
    const named = this.named(page);
    let told = false;
    const done = (problem: Undone | null): void => {
      if (told) return;
      told = true;
      this.send(this.port.acted(named, by.view, call, problem));
    };
    const current = this.asker(page, by);
    if (this.select === null) done({ why: 'refused', text: 'Nothing can be selected here.' });
    else this.select({ page: page.ref, key, valueJson, current, done });
  }

  /**
   * Whether the page's view may be seen now, so that its place counts. An app that can't be shown now
   * is tried again while its tile is to be seen.
   */
  private isPlaced(page: Page): boolean {
    return page.open && page.view.tile !== null && (page.view.drawn || isAppPanel(page.ref.panel));
  }

  /** Watches the holes a view may be seen in, and nothing at all without one. */
  private settleCover(): void {
    const holes = new Set([...this.pages.values()].flatMap((page) => (this.isPlaced(page) ? page.view.tile!.hole : [])));
    for (const hole of this.watched) if (!holes.has(hole)) this.cover?.unwatch(hole);
    if (holes.size === 0) {
      this.cover?.stop();
      this.cover = null;
    } else {
      this.cover ??= watchCover(() => this.placeAll());
      for (const hole of holes) if (!this.watched.has(hole)) this.cover.watch(hole);
    }
    this.watched = holes;
  }

  private placeOf(page: Page): { place: PagePlace; rect: Rect } | null {
    const hole = page.view.tile?.hole;
    if (hole === undefined || !hole.isConnected) return null;
    const rect = hole.getBoundingClientRect();
    if (rect.width < 1 || rect.height < 1) return null;
    const { left: x, top: y, width, height } = rect;
    return { place: { x, y, width, height, under: isCovered(hole, rect) }, rect };
  }

  /** Tells the app of every page that has to move, hide or go under, and cuts the holes for them. */
  private placeAll(): void {
    this.settleCover();
    const holes: Rect[] = [];
    for (const page of this.pages.values()) {
      if (!page.open) continue;
      const at = this.isPlaced(page) ? this.placeOf(page) : null;
      if (at !== null) {
        if (page.view.drawn) holes.push(at.rect);
        // The window's height counts too: the app measures from its lower edge.
        const place = `${JSON.stringify(at.place)} ${window.innerHeight}`;
        if (place !== page.told.place) {
          page.told.place = place;
          this.send(this.port.place(this.named(page), at.place));
        }
      }
      const visible = at !== null;
      if (visible !== page.told.visible) {
        page.told.visible = visible;
        this.send(this.port.show(this.named(page), visible));
      }
    }
    cutHoles(holes);
  }
}
