import type { WebPagePort } from '../../src/ipc/port';
import type { OpenedPage, PageDecision, PageEvent, PagePlace, PageRef, PageTheme, WebPageEvent } from '../../src/model/webPage';

export type WebPageCall =
  | { call: 'open' | 'place'; panel: string; opened: number; place: PagePlace }
  | { call: 'show'; panel: string; opened: number; visible: boolean }
  | { call: 'reload' | 'drop' | 'focus'; panel: string; opened: number }
  | { call: 'clear' | 'stopDrive'; panel: string }
  | { call: 'focusApp' }
  | { call: 'decide'; panel: string; opened: number; decision: PageDecision };

/** Notes what the app is told, and says what a test has it say. */
export class MemoryWebPagePort implements WebPagePort {
  readonly calls: WebPageCall[] = [];
  private readonly opened = new Map<string, OpenedPage>();
  private readonly listeners = new Set<(event: WebPageEvent) => void>();

  async open(page: OpenedPage, place: PagePlace): Promise<void> {
    this.opened.set(page.panel, { hostId: page.hostId, space: page.space, panel: page.panel, opened: page.opened });
    this.calls.push({ call: 'open', panel: page.panel, opened: page.opened, place });
  }
  async place({ panel, opened }: OpenedPage, place: PagePlace): Promise<void> { this.calls.push({ call: 'place', panel, opened, place }); }
  async show({ panel, opened }: OpenedPage, visible: boolean): Promise<void> { this.calls.push({ call: 'show', panel, opened, visible }); }
  async reload({ panel, opened }: OpenedPage): Promise<void> { this.calls.push({ call: 'reload', panel, opened }); }
  readonly themes: PageTheme[] = [];
  async theme(theme: PageTheme): Promise<void> { this.themes.push(theme); }
  async drop({ panel, opened }: OpenedPage): Promise<void> { this.calls.push({ call: 'drop', panel, opened }); }
  /** Why the next clear fails, as Tauri rejects: with a string. */
  clearFails: string | null = null;
  async clearData({ panel }: PageRef): Promise<void> {
    this.calls.push({ call: 'clear', panel });
    if (this.clearFails !== null) throw this.clearFails;
  }
  async focus({ panel, opened }: OpenedPage): Promise<void> { this.calls.push({ call: 'focus', panel, opened }); }
  async focusApp(): Promise<void> { this.calls.push({ call: 'focusApp' }); }
  /** How often it was told that the user is here. */
  used = 0;
  async appUsed(): Promise<void> { this.used += 1; }
  async stopDrive({ panel }: PageRef): Promise<void> { this.calls.push({ call: 'stopDrive', panel }); }
  async decide({ panel, opened }: OpenedPage, decision: PageDecision): Promise<void> { this.calls.push({ call: 'decide', panel, opened, decision }); }

  async onEvent(listener: (event: WebPageEvent) => void): Promise<() => void> {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /** The app says `event` of the page as it was opened last, or as `opened`. */
  say(panel: string, event: PageEvent, opened?: number): void {
    const page = this.opened.get(panel);
    if (page === undefined) throw new Error(`${panel} was never opened`);
    for (const listener of [...this.listeners]) listener({ ...page, opened: opened ?? page.opened, event });
  }

  of(call: WebPageCall['call'], panel?: string): WebPageCall[] {
    return this.calls.filter((one) => one.call === call && (panel === undefined || ('panel' in one && one.panel === panel)));
  }

  last(call: WebPageCall['call'], panel?: string): WebPageCall | undefined {
    return this.of(call, panel).at(-1);
  }
}
