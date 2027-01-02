import type { AgentTests, TestLook, TestPlace } from '../model/agentTests';
import type { ClientSpaceState, ClientState } from '../model/clientState';
import type { AppSettings, AppSettingsLoad } from '../model/appSettings';
import type { HerdrLookReport } from '../model/herdrLook';
import type { HostsSnapshot } from '../model/hosts';
import type { DecimalU64, HostId, TermId } from '../model/ids';
import type { LayoutEvent, LayoutOp } from '../model/layout';
import type {
  DetailScope,
  DetailOutcome,
  DetailSource,
  DetailView,
  ExecutionManifest,
  PageOutcome,
  PanelEmitOutcome,
  PanelEmitRequest,
  PanelContent,
  PanelRefreshOutcome,
  PanelRefreshRequest,
  PanelResultContent,
  PanelsEvent,
  FileBase,
  SnippetResult,
  WorktreeCount,
  WorktreeList,
  ProjectFiles,
  RenderReport,
  ScalarValue,
  SelectionMutation,
  RelatedDetailSource,
  RelatedSelectionMutation,
  SelectionReply,
} from '../model/panels';
import type { NewPanelDraft, NewPanelRequest, StoredThreadEntry, ThreadAction } from '../model/panelThreads';
import type { JsonObject } from '../model/records';
import type { PopupBox, PopupBoxes, StoredPopup } from '../model/popupBox';
import type { SpawnSource, SpawnedTerminal, TemplateList } from '../model/spawn';
import type { AppUrl, AppUrlsEvent } from '../model/appUrls';
import type { OpenedPage, PageDecision, PagePlace, PageRef, PageTheme, Undone, WebPageEvent } from '../model/webPage';
import type { PluginHostTarget, PluginOp, PluginOutcome } from '../model/pluginManagement';
import type { SetupLook, SetupState } from '../model/setup';
import type { ManagementOp, ManagementResult, ManagementTarget } from '../model/spaceManagement';
import type { ActionSession, ItemAction, SubscriptionTarget, PromptOutcome } from '../model/terminalActions';

export type Unsubscribe = () => void;

export interface HostsPort {
  getSnapshot(): Promise<HostsSnapshot>;
  /** `onInvalid` gets the parse error of a `hosts-changed` payload the model refused. */
  onSnapshot(
    listener: (snapshot: HostsSnapshot) => void,
    onInvalid: (cause: unknown) => void,
  ): Promise<Unsubscribe>;
  retryHost(name: string): Promise<void>;
}

export interface ClientStatePort {
  load(hostId: HostId): Promise<ClientState>;
  setSpaceState(hostId: HostId, path: string, state: ClientSpaceState): Promise<void>;
  setLastSpace(hostId: HostId, spaceId: string, selectedAtMs: DecimalU64): Promise<void>;
  /** Stores the user's order of the host's spaces in the rail, by space ID; an empty order clears it. */
  setSpaceOrder(hostId: HostId, spaceOrder: readonly string[]): Promise<void>;
  /** Stores whether the host's rail section is collapsed. */
  setCollapsed(hostId: HostId, collapsed: boolean): Promise<void>;
  /** Where the user left the app's popups, on this machine and for no host. */
  loadPopups(): Promise<PopupBoxes>;
  /** Stores where the user left a popup, or forgets it with null. */
  setPopup(popup: StoredPopup, place: PopupBox | null): Promise<void>;
}

export interface LayoutPort {
  watchLayout(hostId: HostId, space: string): Promise<DecimalU64>;
  unwatchLayout(hostId: HostId): Promise<void>;
  mutateLayout(
    hostId: HostId,
    space: string,
    baseLayoutRevision: DecimalU64,
    ops: LayoutOp[],
  ): Promise<DecimalU64>;
  onLayoutEvent(listener: (event: LayoutEvent) => void): Promise<Unsubscribe>;
}

/** The hidden copies in which agents try pages in this app (#563), for the user to look on. */
export interface AgentTestPort {
  /** Those there are now. */
  tests(): Promise<AgentTests>;
  /** All of them, whenever one changes. */
  onTests(listener: (tests: AgentTests) => void, onInvalid: (cause: unknown) => void): Promise<Unsubscribe>;
  /**
   * Has a picture of one taken, which nothing else does, and waits for it: some seconds at most. Too early for
   * another than the one numbered `seen`, it says so at once, and nothing is taken later for it.
   */
  look(test: number, seen: number): Promise<TestLook>;
  /**
   * Shows the page of one itself at this place of the window, under this document and scaled to it, and hides
   * the one before; with null none is shown. It answers once that is done: whether that page is at that very
   * place. Until then it may be where it was. When not, none is there, unless a later call has it so: not every
   * app can, and the page may be gone. `live` in the list says when one came or went by itself.
   */
  watch(test: number | null, place: TestPlace | null): Promise<boolean>;
}

/**
 * Web pages, each drawn by the app in a view of its own over Combine's page. `opened` in an
 * OpenedPage is a number the tile picks, new each time it opens a page: a call with an older one
 * does nothing, and events carry it.
 */
export interface WebPagePort {
  open(page: OpenedPage, place: PagePlace, visible: boolean): Promise<void>;
  place(page: OpenedPage, place: PagePlace): Promise<void>;
  show(page: OpenedPage, visible: boolean): Promise<void>;
  /** Starts the page again, at its newest version. */
  reload(page: OpenedPage): Promise<void>;
  /** How Combine looks from now on, for the script of every panel's page. */
  theme(theme: PageTheme): Promise<void>;
  /** What is selected in a space from now on, as JSON by key, for the pages that follow it. `number` goes up
   * with each call, since a later one may arrive first. Done once the app has it. */
  selection(hostId: HostId, space: string, values: Readonly<Record<string, string>>, number: number): Promise<void>;
  /** The window watches another space, or the same one anew, with this number, which goes up. What a page
   * wants for the user's input names it. */
  watch(number: number): Promise<void>;
  /** Answers a `select` or `ask` event, by its view and call: null once the host took the value, or the box is filled. */
  acted(page: OpenedPage, view: number, call: number, problem: Undone | null): Promise<void>;
  /** Ends the page. What it stored stays. */
  drop(page: OpenedPage): Promise<void>;
  /** Deletes what the page stored in this app, whether it is open or not. Rejects with the reason, as a
   * string, when it is all still there, or when it was begun and isn't known to be done after 10 s. */
  clearData(page: PageRef): Promise<void>;
  /** Gives the page the keyboard, as the user asked with a key. */
  focus(page: OpenedPage): Promise<void>;
  /** Gives Combine's own page the keyboard back, for something the user asked for there. */
  focusApp(): Promise<void>;
  /** The same, but only from this view of the page: not when the user went on to something else. */
  unfocus(page: OpenedPage, view: number): Promise<void>;
  /** The user clicked or typed in this window. Agents try their pages in the app used last. */
  appUsed(): Promise<void>;
  /** Ends what an agent does in the page, and keeps it away for a while. */
  stopDrive(page: PageRef): Promise<void>;
  /** Sends the host what the user decided. A `decided` event answers it. */
  decide(page: OpenedPage, decision: PageDecision): Promise<void>;
  /** `onInvalid` gets the parse error of a payload the model refused. */
  onEvent(
    listener: (event: WebPageEvent) => void,
    onInvalid: (cause: unknown) => void,
  ): Promise<Unsubscribe>;
}

/**
 * The spaces' app URLs (#520). A page of one is a web page like any other, by the panel
 * `appPanel(url)`; only opening it is its own.
 */
export interface AppUrlPort {
  open(page: OpenedPage, app: AppUrl, place: PagePlace, visible: boolean): Promise<void>;
  /** Goes back or forward in the page. */
  step(page: OpenedPage, url: string, step: 'back' | 'forward'): Promise<void>;
  /** Deletes what the page of a removed URL stored in this app. */
  forget(hostId: HostId, space: string, url: string): Promise<void>;
  /** Replaces the list, provided the host still has `expected`. An event answers the number. */
  save(hostId: HostId, space: string, expected: readonly AppUrl[], urls: readonly AppUrl[]): Promise<DecimalU64>;
  /** Lets one open that came with the project. An event answers the number. */
  approve(hostId: HostId, space: string, app: AppUrl): Promise<DecimalU64>;
  onEvent(listener: (event: AppUrlsEvent) => void, onInvalid: (cause: unknown) => void): Promise<Unsubscribe>;
}

export interface SpawnPort {
  listTemplates(hostId: HostId, space: string): Promise<TemplateList>;
  spawnTerminal(hostId: HostId, space: string, source: SpawnSource): Promise<SpawnedTerminal>;
}

export interface SpaceManagementPort {
  /** Cancel a read or fence a gesture before enqueue; a sent mutation continues to its receipt. */
  request(
    target: ManagementTarget,
    op: ManagementOp,
    options?: { signal?: AbortSignal; isCurrent?: () => boolean },
  ): Promise<ManagementResult>;
  hostsChanged(snapshot: HostsSnapshot): void;
}

export interface PluginManagementPort {
  /**
   * Sends one request at a time to each host connection. A list or preview asked for meanwhile
   * waits, and a newer one replaces it (`superseded`). The signal gives up a list or preview at
   * any time, and a confirm only until it is sent. Failures are ManagementFailure; one with the
   * effect `unknown` on a confirm may have changed the host, and is never sent again here.
   */
  request(
    target: PluginHostTarget,
    op: PluginOp,
    options?: { signal?: AbortSignal; isCurrent?: () => boolean },
  ): Promise<PluginOutcome>;
  hostsChanged(snapshot: HostsSnapshot): void;
}

export interface TerminalActionPort {
  /**
   * Stops a running terminal's program; resolves when the host says it is ended, rejects with
   * TerminalActionError. `expected` is the session whose live list showed the terminal: the
   * host refuses the call, sending nothing, once that session has changed.
   */
  endTerminal(hostId: HostId, space: string, terminal: TermId, expected: ActionSession): Promise<void>;
  /** Takes an exited terminal off the host's list, on the same terms as `endTerminal`. */
  removeTerminal(
    hostId: HostId,
    space: string,
    terminal: TermId,
    expected: ActionSession,
  ): Promise<void>;
  /**
   * Gives a terminal, running or exited, this name, or with an empty one takes its own away; on the
   * same terms as `endTerminal`. The list brings the name it then has.
   */
  renameTerminal(
    hostId: HostId,
    space: string,
    terminal: TermId,
    name: string,
    expected: ActionSession,
  ): Promise<void>;
  /**
   * Ends the event subscription of a terminal, or of a session with no terminal; resolves
   * `ended`, false when there was none, and rejects with TerminalActionError. `expected` binds
   * the call to a session as it does for `endTerminal`.
   */
  endSubscription(
    hostId: HostId,
    space: string,
    target: SubscriptionTarget,
    expected: ActionSession,
  ): Promise<boolean>;
  /**
   * Does one thing to an item of the host's Tracker; resolves when the host has done it, or had
   * already, and rejects with TerminalActionError. The change itself comes with the next hosts
   * snapshot. `expected` binds the call to a session as it does for `endTerminal`.
   */
  actOnItem(hostId: HostId, item: DecimalU64, action: ItemAction, expected: ActionSession): Promise<void>;
  /**
   * Answers a question an agent asked on a panel; resolves when the host has stored the answer in the
   * panel's thread, and rejects with TerminalActionError. `question` is the request that asks it,
   * `asking` which of its questions, and `terminal` its agent's as the user saw it.
   */
  answerQuestion(
    hostId: HostId,
    space: string,
    panel: string,
    question: DecimalU64,
    asking: number,
    terminal: TermId,
    text: string,
    expected: ActionSession,
  ): Promise<void>;
}

export interface PromptPort {
  /**
   * Types `text` into an agent's terminal as one prompt and submits it; resolves with what the
   * host did, rejects with TerminalActionError. `expected` binds the call to a session as it does
   * for `endTerminal`.
   */
  sendPrompt(
    hostId: HostId,
    terminal: TermId,
    text: string,
    expected: ActionSession,
  ): Promise<PromptOutcome>;
}

export interface LookPort {
  /**
   * The stored settings (absent keys stay absent), why they could not be loaded, if they could not, and
   * the base naming the snapshot they came from. The store hands out a higher base for each new
   * snapshot, so of two replies the one with the higher base is the one the store read later.
   */
  loadAppSettings(): Promise<AppSettingsLoad>;
  /**
   * Saves settings built on the snapshot `base` names and resolves to the new base; rejects with the
   * reason, "changed on disk" when `base` isn't the snapshot on disk. `overwriteInvalid` replaces a file
   * that failed to load.
   */
  saveAppSettings(settings: AppSettings, base: number, overwriteInvalid?: boolean): Promise<number>;
  /** What the app read from herdr's client config on this Mac. */
  getHerdrLook(): Promise<HerdrLookReport>;
  /** `onInvalid` gets the parse error of a `herdr-look-changed` payload the model refused. */
  onHerdrLook(
    listener: (report: HerdrLookReport) => void,
    onInvalid: (cause: unknown) => void,
  ): Promise<Unsubscribe>;
}

/** What would take the page, and the comments in it, away. */
export type Leaving = 'quit' | 'reload';

export interface QuitPort {
  /** The app holds a quit or a reload only while this isn't 0. A new page starts at 0. */
  setUnsentComments(count: number): Promise<void>;
  /** The app was asked to go and waits for the user. Each request wants its own `shown`. */
  onQuitRequested(listener: (leave: Leaving) => void): Promise<Unsubscribe>;
  /** `shown` once the question is in the page, `leave` when the user goes anyway. */
  answerQuit(answer: 'shown' | 'leave'): Promise<void>;
  /** The same as the app menu's Quit: with unsent comments the app asks first. */
  quit(): Promise<void>;
}

/** Which build of the app this is, and the license it carries. */
export interface AboutInfo {
  version: string;
  /** Null in a build that wasn't made as a release is. */
  commit: string | null;
  protocol: number;
  /** The system it was built for, as `macos aarch64`. */
  system: string;
  /** The whole text of `LICENSE`. */
  license: string;
  /** The user hasn't closed the notice of this license yet. */
  noticeDue: boolean;
}

export interface AboutPort {
  load(): Promise<AboutInfo>;
  /** The whole text of `THIRD-PARTY-NOTICES.txt`, two megabytes. */
  thirdPartyNotices(): Promise<string>;
  /** Remembers that the notice was closed. Rejects when it couldn't, and the next start shows it again. */
  closeNotice(): Promise<void>;
  /** The app's menu asks for About Combine. */
  onRequested(listener: () => void): Promise<Unsubscribe>;
}

/** Setting up this Mac, updating it and removing Combine from it. The app does it, one at a time, and goes on when the page is gone. */
export interface SetupPort {
  state(): Promise<SetupState>;
  /** Looks at this Mac for a plan and changes nothing. Rejects while a look or a run is going on. */
  look(look: SetupLook): Promise<void>;
  /** Does the plan the user saw, by its ID. Resolves once it began. */
  run(id: string): Promise<void>;
  /** `onInvalid` gets the parse error of a state the model refused. */
  onState(listener: (state: SetupState) => void, onInvalid: (cause: unknown) => void): Promise<Unsubscribe>;
  /** The app menu's Set up this Mac. */
  onRequested(listener: () => void): Promise<Unsubscribe>;
}

export interface OpenUrlPort {
  /** Asks the shell to open the URL in the system browser. Never rejects; resolves `false` when it wasn't opened. */
  openUrl(url: string): Promise<false | void>;
}

export interface PanelPort {
  /** A gesture-only stream, bound to the captured native registration before enqueue. */
  beginDetail?(
    scope: DetailScope, source: DetailSource | RelatedDetailSource,
    onState: (views: readonly DetailView[]) => void, onOutcome?: (outcome: DetailOutcome) => void,
  ): DetailActivation;
  /**
   * Stores a request on a panel, or an answer to its question; resolves with the request's ID once
   * the host has stored it, which says nothing about delivery, and rejects with PanelRequestError.
   * `expected` binds the call to a session as it does for `TerminalActionPort.endTerminal`.
   */
  sendPanelRequest(hostId: HostId, request: NewPanelRequest, expected: ActionSession): Promise<StoredThreadEntry>;
  /**
   * Keeps a comment as a draft, or new text for one; resolves with the draft's ID once the host has
   * stored it, on the same terms as `sendPanelRequest`.
   */
  savePanelDraft(hostId: HostId, draft: NewPanelDraft, expected: ActionSession): Promise<StoredThreadEntry>;
  /** Picks the agent, sends again or closes a request, sends drafts or removes, on the same terms as `sendPanelRequest`. */
  actOnPanelThread(
    hostId: HostId,
    space: string,
    panel: string,
    action: ThreadAction,
    expected: ActionSession,
  ): Promise<void>;
  /** Resolves once queued, not applied. Outcomes arrive on onPanelsEvent. */
  setSelection(mutation: SelectionMutation): Promise<DecimalU64>;
  onPanelsEvent(listener: (event: PanelsEvent) => void): Promise<Unsubscribe>;
  /**
   * Through the host's PanelFetchQueue; rejects with PanelRequestError. Abort `signal` once nobody
   * wants the answer: no further request is then sent for it.
   */
  fetchPanel(
    hostId: HostId,
    space: string,
    panel: string,
    urgent: boolean,
    signal?: AbortSignal,
  ): Promise<PanelContent>;
  /** A plugin panel's result as announced under `resultId`, through its own limited queue; rejects with PanelRequestError (code `result_gone` once another result replaced it). */
  fetchResult(
    hostId: HostId,
    space: string,
    panel: string,
    resultId: DecimalU64,
    urgent: boolean,
  ): Promise<PanelResultContent>;
  /**
   * Asks for the page `cursor` names after the last page of a paged panel's result; resolves with how the host
   * answered, once it has, and rejects with PanelRequestError for an error reply, a disconnect or the timeout.
   * A published page also arrives as a later page in the panel's announcement.
   */
  requestPage(hostId: HostId, space: string, panel: string, cursor: string): Promise<PageOutcome>;
  /** Waits for admission. Abort stops waiting but does not recall work already enqueued. */
  requestPanelRefresh(
    request: PanelRefreshRequest,
    signal: AbortSignal,
    /** The watch slot can retire before React commits the change and aborts the draw's wait. */
    isLive?: () => boolean,
  ): Promise<PanelRefreshOutcome>;
  /** Waits for an append receipt. Abort stops waiting, not an append already enqueued. */
  emitPanelEvent(request: PanelEmitRequest, signal: AbortSignal, isLive: () => boolean): Promise<PanelEmitOutcome>;
  /** The host's exact kind definition for `hash`; rejects with PanelRequestError. */
  fetchKind(hostId: HostId, hash: string): Promise<JsonObject>;
  /** What approving a plugin panel would approve; rejects with PanelRequestError. */
  fetchExecutionManifest(hostId: HostId, space: string, panel: string): Promise<ExecutionManifest>;
  /** Approves the manifest with `manifestHash`, the one the sheet showed; resolves when the daemon says it is recorded; rejects with PanelRequestError (code `manifest_changed` when the manifest moved on). */
  approvePanel(hostId: HostId, space: string, panel: string, manifestHash: string): Promise<void>;
  /** Closes a panel and resolves when the daemon says it is closed; rejects with PanelRequestError. */
  closePanel(hostId: HostId, space: string, panel: string, revision: DecimalU64): Promise<void>;
  /** Keeps a scratch panel in the project and resolves when the daemon says it is kept; rejects with PanelRequestError. */
  pinPanel(hostId: HostId, space: string, panel: string): Promise<void>;
  /** Shows a closed panel again in `tile`, or where the daemon decides when null; resolves when the daemon says it is shown; rejects with PanelRequestError. */
  reopenPanel(hostId: HostId, space: string, panel: string, tile: string | null): Promise<void>;
  /** Makes a panel from the plugin panel type `plugin` (`<plugin>@<major>/<panel type>`) and places it in `tile`, or where the daemon decides when null; resolves with the new panel's ID; rejects with PanelRequestError. */
  createAndPlace(
    hostId: HostId,
    space: string,
    plugin: string,
    params: Readonly<Record<string, ScalarValue>>,
    title: string | null,
    tile: string | null,
  ): Promise<string>;
  /** Opens the project's Markdown file `path` in its one panel, placed in `tile`, or where the daemon decides when null; a panel already in a tile stays there. Resolves with the panel's ID, new or not; rejects with PanelRequestError. */
  openFile(hostId: HostId, space: string, path: string, tile: string | null): Promise<string>;
  /** The project's Markdown files, for the user to choose from; rejects with PanelRequestError. */
  listFiles(hostId: HostId, space: string): Promise<ProjectFiles>;
  /** The lines the permalink `url` in a Markdown panel names. */
  fetchSnippet(hostId: HostId, space: string, panel: string, url: string): Promise<SnippetResult>;
  /** The worktrees of the repository the space is in; rejects with PanelRequestError, whose message is a sentence for the user. */
  listWorktrees(hostId: HostId, space: string): Promise<WorktreeList>;
  /** When the worktree at `path` last changed and, with `files`, how many files differ there. A host counts one at a time for a panel, so another call, or one with null, answers this one with `stopped`. */
  countWorktree(hostId: HostId, space: string, panel: string, path: string | null, files: boolean): Promise<WorktreeCount>;
  /** Makes a Local changes panel show the worktree at `path`, or the space's folder for null; rejects with PanelRequestError. */
  chooseWorktree(hostId: HostId, space: string, panel: string, path: string | null): Promise<void>;
  /** What the file panel's file is at the commit its space compares with, its text whole; `same` when that is still the blob `known`. A host is asked for one at a time. Abort stops waiting and asks for no more parts; rejects with PanelRequestError. */
  fetchFileBase(
    hostId: HostId,
    space: string,
    panel: string,
    known: string | null,
    signal: AbortSignal,
  ): Promise<FileBase>;
  /** Saves a space setting, as it was shown: `expected` is the value the form saw (null for a key not set). Resolves when the daemon says it is saved, with `approved` false when its approval was not recorded; rejects with PanelRequestError (code `setting_conflict` when the file moved on, `read_only` when Combine cannot write the project's files). */
  saveSetting(
    hostId: HostId,
    space: string,
    key: string,
    value: ScalarValue,
    expected: ScalarValue | null,
  ): Promise<{ approved: boolean }>;
  /** Resolves true when the command was accepted, false otherwise; never rejects. */
  reportRender(hostId: HostId, report: RenderReport): Promise<boolean>;
}

/**
 * A popup's calls reach the app one after another. Aborting `signal` withdraws one that still waits
 * for its turn, and ends the wait for the answer of one already sent, which still counts.
 */
export interface DetailPanelPort extends Pick<PanelPort, 'requestPanelRefresh'> {
  fetchExecutionManifest(...args: [...Parameters<PanelPort['fetchExecutionManifest']>, signal?: AbortSignal]): Promise<ExecutionManifest>;
  approvePanel(...args: [...Parameters<PanelPort['approvePanel']>, signal?: AbortSignal]): Promise<void>;
  fetchResult(...args: [...Parameters<PanelPort['fetchResult']>, signal?: AbortSignal]): Promise<PanelResultContent>;
  fetchKind(...args: [...Parameters<PanelPort['fetchKind']>, signal?: AbortSignal]): Promise<JsonObject>;
  requestPage(...args: [...Parameters<PanelPort['requestPage']>, signal?: AbortSignal]): Promise<PageOutcome>;
}

export interface DetailActivation {
  readonly port: DetailPanelPort;
  readonly activation: DecimalU64 | undefined;
  /** Ordinary rows may fall back to selection alone. A disarmed related proof never sends. */
  enqueue(mutation: SelectionMutation | RelatedSelectionMutation, admit: () => boolean): Promise<DecimalU64>;
  /** Called by the ordinary selection intake after accepting and reducing the receipt. */
  receipt(reply: SelectionReply): void;
  /** Resolves only with an adopted, still current snapshot. */
  adopt(isCurrent: () => boolean): Promise<readonly DetailView[]>;
  /** Consumes the UI focus claim before the original activation deadline, using the latest state. */
  claim(): readonly DetailView[] | null;
  isLive(): boolean;
  retire(): void;
}
