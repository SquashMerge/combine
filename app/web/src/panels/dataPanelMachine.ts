import { compareDecimalU64, type DecimalU64 } from '../model/ids';
import type {
  PageOutcome,
  PanelContent,
  PanelEntry,
  PanelKind,
  PanelResultContent,
  PanelSummary,
  PluginPanel,
  ResultAnnouncement,
} from '../model/panels';
import {
  hasGap, heardOf, liveRecords, pulledAgain, taken, withoutResult,
  type LiveRecords, type Replace, type StreamState,
} from '../model/liveRecords';
import { viewKind, type JsonObject, type RecordsDescriptor, type RecordsResult, type ResultError } from '../model/records';
import type { RenderOutcome } from '../model/render';
import { recordCollection } from '../renderers/view/LoadMore';
import { type LaterPages, type PageOffer, initialLaterPages, kindPaging, laterPagesOf, pagesOf } from './laterPages';
import {
  type Shown,
  type MachineState as ViewMachineState,
  type Input as ViewInput,
  decide as decideView,
  initialState as initialViewState,
} from './viewPanelMachine';

/** What the notices and the age of the shown result need from it. */
export interface ResultMeta {
  errors: ResultError[];
  records: number;
  recordType: string;
  /** Milliseconds since the epoch, or null when the result carries no `as_of`. */
  asOf: number | null;
  /** The result says more records exist than it holds: a next cursor, or `truncated`. */
  more?: boolean;
}

/**
 * A result drawn in the panel, with what describes it: the announcement it was pulled under and
 * the meta of its records. The age, freshness and notices shown are these, never a newer
 * announcement's, until a newer result is drawn.
 */
export interface DrawnResult {
  resultId: DecimalU64;
  session: number;
  announcement: ResultAnnouncement;
  meta: ResultMeta;
  /** The appended count the result includes: the `fromSeq` the next append must carry. */
  appended: DecimalU64;
  linesDropped: DecimalU64;
  kind: MatchedKind | null;
  view: KindDraw | null;
  hasTable: boolean;
  /** The records of a chart or a table as they are now: a stream can change them under one result ID. */
  live?: LiveRecords;
  /** What draws those records. */
  descriptor?: RecordsDescriptor;
  /** Pulling points that a chart lacks. Left out while none are missing and no pull was made just now. */
  repair?: Repair;
}

interface Repair {
  /** Names the wait before the next pull; null when a pull may go. */
  waiting: number | null;
  /** Points are missing though a pull has settled. */
  tried: boolean;
}

interface MatchedKind {
  hash: string;
  definition: JsonObject;
}

export interface KindDraw {
  token: number;
  kind: MatchedKind;
  content: PanelResultContent;
}

export type PreparedView =
  | { kind: 'view'; hasTable: boolean }
  | { kind: 'empty' }
  | { kind: 'failed'; message: string };

/** The record type whose results a stream's appends extend. */
const LOG_RECORD_TYPE = 'combine/log@1';

/** The most records of appends kept while their result is being pulled or drawn. */
export const APPEND_BUFFER_RECORDS = 5000;

/** One append for a result that is being pulled or drawn, kept until that result is drawn. */
export interface BufferedAppend {
  resultId: DecimalU64;
  fromSeq: DecimalU64;
  records: JsonObject[];
  linesDropped: DecimalU64;
  /** Of a chart's append alone. */
  kept?: DecimalU64;
  updatedMs?: number;
  kind?: 'append';
}

type BufferedUpdate = (Replace | StreamState) & { resultId: DecimalU64 };

interface ResultOffer {
  resultId: DecimalU64;
  session: number;
  announcement: ResultAnnouncement;
}

/** A confirmed re-offer of the same rendered records, used only for new emit intents. */
export interface ViewEmitReoffer extends ResultOffer {
  draw: KindDraw;
}

/** A cached result may be offered again to a different target without changing its result ID. */
export function matchesResultOffer(offer: ResultOffer, announcement: ResultAnnouncement, session: number): boolean {
  return offer.session === session && offer.resultId === announcement.resultId
    && offer.announcement.generation === announcement.generation
    && offer.announcement.targetGeneration === announcement.targetGeneration
    && offer.announcement.descriptorHash === announcement.descriptorHash;
}

/** A plugin panel's pulled result: `session` is the host session the pull was made in. */
export interface PluginState {
  /** The latest list to reconcile when a pull for an older offer settles. */
  listed: { summary: PanelSummary; focused: boolean } | null;
  fetching: (ResultOffer & {
    token: number;
    /** The exact pull awaiting its kind lookup. */
    content?: PanelResultContent;
    /** An ownership re-offer is not a new publication for V4 selection intake. */
    forEmit?: true;
  }) | null;
  rendering: {
    token: number;
    resultId: DecimalU64;
    drawn: DrawnResult;
    preparing?: KindDraw;
    /** A prepared replacement of a paged View, held back while its listed later pages are pulled. */
    staged?: LaterPages;
  } | null;
  shown: (ResultOffer & { ok: boolean; message: string | null }) | null;
  /** The last successful render actually presented in the panel. */
  drawn: DrawnResult | null;
  emitReoffer?: ViewEmitReoffer;
  /** The announced result the daemon no longer holds: wait for the next announcement. */
  gone: ResultOffer | null;
  /**
   * The newest result that couldn't be pulled (`load`), or drawn over a result still on screen
   * (`draw`), or one of whose listed later pages couldn't be pulled before the swap (`pages`). The
   * same offer isn't pulled again in the same host session, except that a `pages` failure lapses
   * once its `page` is no longer listed.
   */
  failed: (ResultOffer & {
    message: string; stage: 'load' | 'draw' | 'pages'; kindResult?: true; page?: DecimalU64;
  }) | null;
  /** What a stream sent for the result being fetched or rendered, oldest first. */
  appends: (BufferedAppend | BufferedUpdate)[];
  /** The later pages of a paged View draw; absent until there is one. */
  pages?: LaterPages;
}

export function isViewEmitKind(kind: PanelKind | null | undefined, draw: KindDraw): kind is PanelKind {
  return kind?.hash === draw.kind.hash && kind.id.includes('/') && !/^combine[@/]/.test(kind.id);
}

/** Scan the checked View's triggers, not any literal data inside their actions. */
function hasAuthoredEmit(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(hasAuthoredEmit);
  if (value === null || typeof value !== 'object') return false;
  const { on, ...children } = value as JsonObject;
  if (on !== null && typeof on === 'object' && !Array.isArray(on)) {
    const { click, double_click, context_menu, key } = on as JsonObject;
    const lists = [click, double_click, context_menu];
    if (key !== null && typeof key === 'object') lists.push(...Object.values(key));
    if (lists.some((list) => Array.isArray(list) && list.some((action) => action?.type === 'emit'))) return true;
  }
  return Object.values(children).some(hasAuthoredEmit);
}

/**
 * Whether `announcement` still offers the result being drawn. A staged replacement outlives a new
 * target generation, which doesn't change the result or its pages.
 */
function offersCandidate(
  rendering: NonNullable<PluginState['rendering']>, announcement: ResultAnnouncement, session: number,
): boolean {
  const offer = rendering.staged === undefined ? rendering.drawn : {
    ...rendering.drawn,
    announcement: { ...rendering.drawn.announcement, targetGeneration: announcement.targetGeneration },
  };
  return matchesResultOffer(offer, announcement, session);
}

function needsEmitReoffer(plugin: PluginState, fill: PluginPanel['kind'], offer: ResultAnnouncement, session: number): boolean {
  const { drawn, emitReoffer } = plugin;
  if (drawn?.view == null || !isViewEmitKind(fill, drawn.view)) return false;
  const view = drawn.view;
  const committed = emitReoffer?.draw === view ? emitReoffer : drawn;
  return committed.resultId === offer.resultId && committed.session === session
    && !matchesResultOffer(committed, offer, session) && hasAuthoredEmit(view.kind.definition.view);
}

/** A gesture cannot borrow a newer generation or name only a prefix of the offered assembly. */
export function matchesViewEmitOffer(
  drawn: ResultOffer, pages: readonly DecimalU64[], offer: Readonly<ResultAnnouncement> | null, session: number,
): boolean {
  const offeredPages = offer?.laterPages ?? [];
  return offer !== null && matchesResultOffer(drawn, offer, session)
    && offer.recordType === drawn.announcement.recordType
    && offeredPages.length === pages.length && offeredPages.every((id, index) => id === pages[index]);
}

export interface DataState {
  /** A static records panel follows the view panel's revision rules. */
  view: ViewMachineState;
  plugin: PluginState;
  /** A static records panel's result being drawn or drawn last; a plugin panel's is `plugin.drawn`. */
  meta: ResultMeta | null;
  /** The meta of the static result being drawn: `meta` becomes it when it is shown. */
  pendingMeta: ResultMeta | null;
  /**
   * A drawn result held back because the log on screen is paused: its draw is complete, so the panel
   * is no longer loading it, but it is not the presented result until it is released.
   */
  held: { token: number; plugin: PluginState['rendering']; view: ViewMachineState['rendering'] } | null;
  /** One counter for both kinds, so a token names one request whichever kind sent it. */
  nextToken: number;
  session: number;
  connected: boolean;
  closed: boolean;
}

export type Input =
  | { kind: 'sync'; entry: PanelEntry; session: number; connected: boolean; focused: boolean }
  | { kind: 'disconnected' }
  | { kind: 'fetched'; token: number; content: PanelContent | PanelResultContent }
  | { kind: 'kindFetched'; token: number; hash: string; definition: JsonObject }
  | { kind: 'fetchFailed'; token: number; message: string; code: string | null }
  | { kind: 'rendered'; token: number; outcome: RenderOutcome }
  | { kind: 'prepared'; token: number; outcome: PreparedView }
  /** The draw named by `token` finished and is held: `rendered` of the same token presents it. */
  | { kind: 'held'; token: number }
  /** A stream appended `records` to result `resultId`, which held `fromSeq` appended records before them. */
  | {
      kind: 'append'; resultId: DecimalU64; fromSeq: DecimalU64; records: JsonObject[]; linesDropped: DecimalU64;
      kept?: DecimalU64; updatedMs?: number;
    }
  | BufferedUpdate
  /** The wait after a pull for missing points is over. */
  | { kind: 'repairDue'; token: number }
  /** The log on screen could not take appends: pull the newest drawn result again. */
  | { kind: 'resync' }
  | { kind: 'reportDone'; sent: boolean }
  /** An automatic request must still name the offer the sentinel observed. */
  | { kind: 'loadMore'; expected?: PageOffer | undefined }
  | { kind: 'pageFetched'; token: number; content: PanelResultContent }
  /** A later page's pull failed: `superseded` means a newer pull replaced it, anything else that it can't be had. */
  | { kind: 'pageFetchFailed'; token: number; code: string | null; message: string }
  | { kind: 'pageRequested'; token: number; outcome: PageOutcome }
  | { kind: 'pageRequestFailed'; token: number; message: string }
  | { kind: 'unmount' };

export type Effect =
  | { kind: 'fetchResult'; token: number; resultId: DecimalU64; urgent: boolean }
  | { kind: 'fetchKind'; token: number; hash: string }
  /** Pulls a later page; never evidence for the selection, so it makes no selection request. */
  | { kind: 'fetchPage'; token: number; resultId: DecimalU64 }
  | { kind: 'requestPage'; token: number; cursor: string }
  | { kind: 'fetchPanel'; token: number; revision: DecimalU64; urgent: boolean }
  /** `descriptor` and `result` are null when the daemon sent a static panel without them. */
  | {
      kind: 'render';
      token: number;
      descriptor: RecordsDescriptor | null;
      result: RecordsResult | null;
      /** Which stream result the draw shows and how far it is; null for a static panel. */
      stream: { resultId: DecimalU64; appended: DecimalU64 } | null;
    }
  /** Append or buffer log records. Only a batch for the shown result updates its drop notice. */
  | { kind: 'append'; resultId: DecimalU64; records: JsonObject[]; linesDropped?: DecimalU64 }
  /** A chart's or a table's records changed: draw the newest, once a frame. */
  | { kind: 'redraw' }
  /** Say `repairDue` in 5 s, also when nothing else comes. */
  | { kind: 'repairIn'; token: number }
  | { kind: 'report'; shown: Shown }
  | { kind: 'clear' }
  | { kind: 'show'; fragment: DocumentFragment | null; linesDropped?: DecimalU64 }
  | { kind: 'noDefault'; token: number };

export interface Decision {
  state: DataState;
  effects: Effect[];
}

/** The daemon's code for a result that another result has replaced. */
export const RESULT_GONE = 'result_gone';

function initialPlugin(): PluginState {
  return { listed: null, fetching: null, rendering: null, shown: null, drawn: null, gone: null, failed: null, appends: [] };
}

export function initialState(): DataState {
  return {
    view: initialViewState(),
    plugin: initialPlugin(),
    meta: null,
    pendingMeta: null,
    held: null,
    nextToken: 1,
    session: 0,
    connected: false,
    closed: false,
  };
}

function isEmpty(plugin: PluginState): boolean {
  return (
    plugin.fetching === null &&
    plugin.rendering === null &&
    plugin.shown === null &&
    plugin.drawn === null &&
    plugin.gone === null &&
    plugin.failed === null
  );
}

function metaOf(descriptor: RecordsDescriptor | null, result: RecordsResult | null): ResultMeta {
  return {
    errors: result?.errors ?? [],
    records: result?.records.length ?? 0,
    recordType: descriptor?.recordType ?? '',
    asOf: result?.asOf ?? null,
    more: result?.page != null && (result.page.nextCursor !== null || result.page.truncated),
  };
}

function isResult(content: PanelContent | PanelResultContent): content is PanelResultContent {
  return 'resultId' in content;
}

/** Runs the view panel's machine for a static records panel, in this machine's terms. */
function viaView(state: DataState, input: ViewInput, content: PanelContent | null): Decision {
  const inner = decideView({ ...state.view, nextToken: state.nextToken }, input);
  let pendingMeta = state.pendingMeta;
  const effects = inner.effects.map((effect): Effect => {
    switch (effect.kind) {
      case 'fetch':
        return { kind: 'fetchPanel', token: effect.token, revision: effect.revision, urgent: effect.urgent };
      case 'render': {
        const descriptor = content?.descriptor ?? null;
        const result = content?.result ?? null;
        pendingMeta = metaOf(descriptor, result);
        return { kind: 'render', token: effect.token, descriptor, result, stream: null };
      }
      default:
        return effect;
    }
  });
  // A failed draw leaves the drawn result, and so its meta, on screen.
  const presented = input.kind === 'rendered' && state.view.rendering?.token === input.token && input.outcome.ok;
  return {
    state: {
      ...state,
      view: inner.state,
      nextToken: inner.state.nextToken,
      pendingMeta,
      meta: presented ? pendingMeta : state.meta,
    },
    effects,
  };
}

function pluginSync(state: DataState, summary: PanelSummary, plugin: PluginPanel, focused: boolean): Decision {
  const effects: Effect[] = [];
  const { announcement } = plugin;
  if (announcement === null) {
    // A revoked or never-run panel shows no result.
    if (isEmpty(state.plugin) && state.held?.plugin == null) return { state, effects };
    effects.push({ kind: 'clear' });
    return { state: { ...state, plugin: initialPlugin(), meta: null, pendingMeta: null, held: null }, effects };
  }
  if (!state.connected) return { state, effects };
  const before = newestDrawn(state);
  if (before !== null && (before.announcement.changes?.worktree ?? null) !== (announcement.changes?.worktree ?? null)) {
    // Another folder's files never stand under this one's name while its own are fetched.
    effects.push({ kind: 'clear' });
    state = { ...state, plugin: initialPlugin(), meta: null, pendingMeta: null, held: null };
  }
  state = { ...state, plugin: { ...state.plugin, listed: { summary, focused } } };
  const { resultId } = announcement;
  const { session } = state;
  const { fetching: pulling, rendering: drawing } = state.plugin;
  if ((pulling !== null && pulling.resultId !== resultId)
      || (drawing !== null && !offersCandidate(drawing, announcement, session))) {
    state = retirePluginWork(state);
  }
  let next = state.plugin;
  if (next.gone !== null && !matchesResultOffer(next.gone, announcement, session)) {
    next = { ...next, gone: null };
  }
  if (next.failed !== null && (!matchesResultOffer(next.failed, announcement, session)
    || (next.failed.page !== undefined && !announcement.laterPages?.includes(next.failed.page)))) {
    next = { ...next, failed: null };
  }
  const { shown, fetching, rendering, failed } = next;
  const forEmit = needsEmitReoffer(next, plugin.kind, announcement, session);
  const covered =
    next.gone !== null ||
    (shown !== null && shown.resultId === resultId && shown.session === session
      && (shown.ok ? !forEmit : matchesResultOffer(shown, announcement, session))) ||
    (fetching !== null && matchesResultOffer(fetching, announcement, session)) ||
    (rendering !== null && offersCandidate(rendering, announcement, session)) ||
    (state.held?.plugin?.resultId === resultId && state.held.plugin.drawn.session === session) ||
    (failed !== null && matchesResultOffer(failed, announcement, session));
  if (summary.state === 'untrusted') return { state: retirePluginWork({ ...state, plugin: next, held: null }), effects };
  // The old pull cannot cover a replacement offer, but let it settle before pulling the same ID.
  if (covered || fetching !== null) return { state: { ...state, plugin: next }, effects };
  const token = state.nextToken;
  effects.push({ kind: 'fetchResult', token, resultId, urgent: focused });
  return {
    state: {
      ...state,
      nextToken: token + 1,
      plugin: {
        ...next, rendering: null, appends: [],
        fetching: { token, resultId, session, announcement, ...(forEmit ? { forEmit: true } : {}) },
      },
    },
    effects,
  };
}

function reconcilePull(state: DataState, fetching: NonNullable<PluginState['fetching']>): Decision | null {
  const listed = state.plugin.listed;
  const plugin = listed?.summary.plugin;
  const announcement = plugin?.announcement;
  if (listed == null || plugin == null || announcement == null
      || matchesResultOffer(fetching, announcement, state.session)) return null;
  // The answer is not used, so the points it was to bring are still missing.
  return repairGap(pluginSync(retirePluginWork(state), listed.summary, plugin, listed.focused));
}

function pluginFetched(state: DataState, token: number, content: PanelContent | PanelResultContent): Decision {
  const { fetching } = state.plugin;
  if (fetching?.token !== token || fetching.content !== undefined || !isResult(content)) return { state, effects: [] };
  const replacement = reconcilePull(state, fetching);
  if (replacement !== null) return replacement;
  if (content.resultId !== fetching.resultId) {
    return pluginFetchFailed(state, token, 'The result reply did not match the requested result.', null);
  }
  if (content.descriptorHash !== fetching.announcement.descriptorHash) {
    return pluginFetchFailed(state, token, 'The result descriptor did not match its announcement.', null);
  }
  const drawn = newestDrawn(state);
  const previous = drawn?.session === fetching.session ? drawn : null;
  if (previous?.resultId === content.resultId && (previous.kind?.hash ?? null) !== content.kindHash) {
    return pluginFetchFailed(state, token, 'The kind of this result changed.', null);
  }
  if (
    previous?.view != null && previous.resultId === content.resultId &&
    BigInt(content.appended) <= BigInt(previous.appended)
  ) {
    if (!needsEmitReoffer(state.plugin, state.plugin.listed?.summary.plugin?.kind ?? null, fetching.announcement, fetching.session)) {
      return flushAppends({ ...state, plugin: { ...state.plugin, fetching: null } });
    }
    if (BigInt(content.appended) < BigInt(previous.appended)) {
      return pluginFetchFailed(state, token, 'The re-offered result is older than the draw.', RESULT_GONE);
    }
    if (content.descriptorHash === previous.announcement.descriptorHash
      && content.descriptor.recordType === previous.announcement.recordType
      && fetching.announcement.recordType === previous.announcement.recordType) {
      // The same result ID and append position name the same data. Keep the rendered View and
      // its V4/V5 context; only future emits can use this newly confirmed offer.
      const emitReoffer = {
        draw: previous.view, resultId: fetching.resultId, session: fetching.session, announcement: fetching.announcement,
      };
      return flushAppends({ ...state, plugin: { ...state.plugin, fetching: null, emitReoffer } });
    }
  }
  if (previous?.live !== undefined && previous.resultId === content.resultId) {
    // The same result again, for points that were missing: what is drawn takes it, with no new draw.
    const live = pulledAgain(previous.live, pulledOf(content), previous.hasTable);
    const settled = { ...state, plugin: { ...state.plugin, fetching: null, failed: null } };
    return flushAppends(...withLive(settled, previous, live, true));
  }
  if (content.kindHash === null) return startDraw(state, fetching, content, null);
  if (previous?.kind?.hash === content.kindHash) return startDraw(state, fetching, content, previous.kind);
  return {
    state: { ...state, plugin: { ...state.plugin, fetching: { ...fetching, content } } },
    effects: [{ kind: 'fetchKind', token, hash: content.kindHash }],
  };
}

function kindFetched(state: DataState, token: number, hash: string, definition: JsonObject): Decision {
  const { fetching } = state.plugin;
  const content = fetching?.content;
  if (fetching?.token !== token || content?.kindHash !== hash) return { state, effects: [] };
  const replacement = reconcilePull(state, fetching);
  if (replacement !== null) return replacement;
  return startDraw(state, fetching, content, { hash, definition });
}

function renderRecords(token: number, content: PanelResultContent): Effect {
  return {
    kind: 'render',
    token,
    descriptor: content.descriptor,
    result: content.result,
    stream: { resultId: content.resultId, appended: content.appended },
  };
}

/** The record types whose results a stream changes in place. */
const LIVE_RECORD_TYPES = ['combine/series@1', 'combine/row@1'];

function pulledOf({ result, appended, linesDropped, stream }: PanelResultContent) {
  return { records: result.records, appended, linesDropped, stream };
}

/** Whether the panel's newest result is `drawn`. One it has replaced isn't pulled again, even if the newer one can't be shown. */
function isOffered(state: DataState, drawn: DrawnResult): boolean {
  const announcement = listedAnnouncement(state);
  return announcement === null || announcement.resultId === drawn.resultId;
}

/** `drawn` with the records `live`, and what has to be drawn for it. `pulled` says that a pull has just settled. */
function withLive(state: DataState, drawn: DrawnResult, live: LiveRecords, pulled = false): [DataState, Effect[]] {
  const { repair: held, ...rest } = drawn;
  const waiting = held?.waiting ?? null;
  const gap = hasGap(live) && isOffered(state, drawn);
  const repair = gap || waiting !== null ? { waiting, tried: gap && (pulled || held?.tried === true) } : undefined;
  const next: DrawnResult = {
    ...rest, live,
    appended: live.count.toString() as DecimalU64,
    meta: {
      ...drawn.meta, records: live.records.length,
      ...(live.replaced ? { errors: [], more: false } : {}),
    },
    ...(repair === undefined ? {} : { repair }),
  };
  return [withNewestDrawn(state, next), live.records === drawn.live?.records ? [] : [{ kind: 'redraw' }]];
}

/** Pulls the result again while points are missing: at once, and then every 5 s until they are there. */
function repairGap(decision: Decision): Decision {
  const { state } = decision;
  const drawn = newestDrawn(state);
  const { fetching, rendering, gone } = state.plugin;
  if (drawn?.live === undefined || !hasGap(drawn.live) || !isOffered(state, drawn) || drawn.repair?.waiting != null || !state.connected || drawn.session !== state.session
    || fetching !== null || rendering !== null || gone?.resultId === drawn.resultId) return decision;
  const waiting = state.nextToken;
  const repair = { waiting, tried: drawn.repair?.tried === true };
  const pull = pullAgain(withNewestDrawn(state, { ...drawn, repair }), drawn);
  return { state: pull.state, effects: [...decision.effects, ...pull.effects, { kind: 'repairIn', token: waiting }] };
}

function repairDue(state: DataState, token: number): Decision {
  const drawn = newestDrawn(state);
  if (drawn?.live === undefined || drawn.repair?.waiting !== token) return { state, effects: [] };
  const free = { ...drawn, repair: { ...drawn.repair, waiting: null } };
  const [next, effects] = withLive(state, free, drawn.live);
  return repairGap({ state: next, effects });
}

function startDraw(
  state: DataState,
  fetching: NonNullable<PluginState['fetching']>,
  content: PanelResultContent,
  kind: MatchedKind | null,
): Decision {
  const token = state.nextToken;
  const hasTable = kind === null && viewKind(content.descriptor.recordType) === 'table';
  const drawn: DrawnResult = {
    resultId: fetching.resultId,
    session: fetching.session,
    announcement: fetching.announcement,
    meta: metaOf(content.descriptor, content.result),
    appended: content.appended,
    linesDropped: content.linesDropped,
    kind,
    view: null,
    hasTable,
    ...(kind === null && LIVE_RECORD_TYPES.includes(content.descriptor.recordType)
      ? { live: liveRecords(pulledOf(content), hasTable), descriptor: content.descriptor } : {}),
  };
  const preparing = kind === null ? undefined : { token, kind, content };
  return {
    state: {
      ...state,
      nextToken: token + 1,
      plugin: {
        ...state.plugin,
        fetching: null,
        failed: null,
        gone: null,
        rendering: { token, resultId: fetching.resultId, drawn, preparing },
      },
    },
    effects: preparing === undefined ? [renderRecords(token, content)] : [],
  };
}

function pluginPrepared(state: DataState, token: number, outcome: PreparedView): Decision {
  const { rendering } = state.plugin;
  if (rendering?.token !== token || rendering.preparing === undefined || rendering.staged !== undefined) {
    return { state, effects: [] };
  }
  const { preparing } = rendering;
  if (outcome.kind === 'failed') return pluginRendered(state, token, { ok: false, error: { message: outcome.message } });
  if (outcome.kind === 'view') {
    return presentView(state, rendering, preparing, outcome.hasTable);
  }

  const { content, kind } = preparing;
  const page = content.result.page;
  // An empty first page that offers more is still drawn by the View, which shows Load more, but only
  // when the View has a root record collection to draw it under. A kind whose view is `{}` keeps the
  // default first-page renderer and its notes (SPEC.md, Plugin record kinds, Paging).
  if (
    kindPaging(kind.definition) !== null && recordCollection(kind.definition['view']) !== null
    && page != null && typeof page.nextCursor === 'string' && !page.truncated
  ) {
    return presentView(state, rendering, preparing, false);
  }
  // Only a checked null tree reaches here. Own record schemas never have a registry default.
  const fallback = typeof kind.definition.record === 'string' ? viewKind(content.descriptor.recordType) : null;
  const drawn = { ...rendering.drawn, hasTable: fallback === 'table' };
  return {
    state: { ...state, plugin: { ...state.plugin, rendering: { ...rendering, drawn, preparing: undefined } } },
    effects: [fallback === null ? { kind: 'noDefault', token } : renderRecords(token, content)],
  };
}

/**
 * Presents a prepared View. One that replaces a drawn page set of the same session and kind, and
 * lists later pages, is staged instead: `settlePages` presents it once it holds all of them, so the
 * list changes once and never shows the first page alone.
 */
function presentView(
  state: DataState,
  rendering: NonNullable<PluginState['rendering']>,
  preparing: KindDraw,
  hasTable: boolean,
): Decision {
  const { drawn } = state.plugin;
  const announcement = listedAnnouncement(state);
  const laterPages = announcement?.resultId === rendering.resultId ? announcement.laterPages ?? [] : [];
  const replaces = drawn?.view != null && drawn.session === rendering.drawn.session
    && drawn.resultId !== rendering.resultId && drawn.view.kind.hash === preparing.kind.hash
    && kindPaging(preparing.kind.definition) !== null;
  if (!replaces || laterPages.length === 0) {
    return presentPlugin(state, { ...rendering.drawn, view: preparing, hasTable }, { kind: 'clear' });
  }
  const staged: LaterPages = {
    ...initialLaterPages(),
    base: { resultId: rendering.resultId, session: rendering.drawn.session },
    announced: [...laterPages],
  };
  return {
    state: {
      ...state,
      plugin: { ...state.plugin, rendering: { ...rendering, drawn: { ...rendering.drawn, hasTable }, staged } },
    },
    effects: [],
  };
}

function pluginFetchFailed(state: DataState, token: number, message: string, code: string | null): Decision {
  const { fetching } = state.plugin;
  if (fetching?.token !== token) return { state, effects: [] };
  const replacement = reconcilePull(state, fetching);
  if (replacement !== null) return replacement;
  const held = newestDrawn(state);
  if (held?.live !== undefined && held.resultId === fetching.resultId && held.session === fetching.session) {
    // What is drawn stands, and the points it lacks are asked for again, unless the daemon has them no more.
    const live = code === RESULT_GONE ? withoutResult(held.live) : held.live;
    return flushAppends(...withLive({ ...state, plugin: { ...state.plugin, fetching: null } }, held, live, true));
  }
  const offer: ResultOffer = {
    resultId: fetching.resultId, session: fetching.session, announcement: fetching.announcement,
  };
  const plugin: PluginState =
    code === RESULT_GONE && fetching.content === undefined
      ? { ...state.plugin, fetching: null, gone: offer }
      : {
          ...state.plugin,
          fetching: null,
          failed: {
            ...offer, message, stage: 'load',
            ...(fetching.content === undefined ? {} : { kindResult: true }),
          },
        };
  return { state: { ...state, plugin: { ...plugin, appends: [] } }, effects: [] };
}

function pluginRendered(state: DataState, token: number, outcome: RenderOutcome): Decision {
  const { rendering, drawn } = state.plugin;
  if (rendering?.token !== token) return { state, effects: [] };
  if (outcome.ok) {
    return presentPlugin(state, rendering.drawn, {
      kind: 'show', fragment: outcome.fragment, linesDropped: rendering.drawn.linesDropped,
    });
  }
  if (drawn !== null) {
    return {
      state: {
        ...state,
        plugin: {
          ...state.plugin,
          rendering: null,
          appends: [],
          failed: {
            resultId: rendering.resultId, session: rendering.drawn.session, message: outcome.error.message, stage: 'draw',
            announcement: rendering.drawn.announcement,
            ...(rendering.drawn.kind === null ? {} : { kindResult: true }),
          },
        },
      },
      effects: [],
    };
  }
  return {
    state: {
      ...state,
      plugin: {
        ...state.plugin,
        rendering: null,
        appends: [],
        shown: {
          resultId: rendering.resultId, session: rendering.drawn.session, announcement: rendering.drawn.announcement,
          ok: false, message: outcome.error.message,
        },
      },
    },
    effects: [{ kind: 'show', fragment: null }],
  };
}

function presentPlugin(state: DataState, drawn: DrawnResult, effect: Effect): Decision {
  const flushed = flushAppends({
    ...state,
    held: null,
    plugin: { ...state.plugin, rendering: null, drawn, shown: shownResult(drawn), emitReoffer: undefined },
  });
  return { state: flushed.state, effects: [effect, ...flushed.effects] };
}

function shownResult(drawn: DrawnResult): PluginState['shown'] {
  return { resultId: drawn.resultId, session: drawn.session, announcement: drawn.announcement, ok: true, message: null };
}

/** The result a new append extends: the held draw when the log is paused, else the one on screen. */
function newestDrawn(state: DataState): DrawnResult | null {
  return state.held?.plugin?.drawn ?? state.plugin.drawn;
}

function withNewestDrawn(state: DataState, drawn: DrawnResult): DataState {
  const heldPlugin = state.held?.plugin ?? null;
  if (state.held !== null && heldPlugin?.drawn !== undefined) {
    return { ...state, held: { ...state.held, plugin: { ...heldPlugin, drawn } } };
  }
  return { ...state, plugin: { ...state.plugin, drawn } };
}

/** Applies one message to the newest drawn result: the tail it adds, or a pull of the whole result on a gap. */
function alignAppend(state: DataState, batch: BufferedAppend | BufferedUpdate): Decision {
  const drawn = newestDrawn(state);
  const { plugin } = state;
  if (
    drawn === null ||
    drawn.resultId !== batch.resultId ||
    drawn.session !== state.session ||
    plugin.gone?.resultId === batch.resultId
  ) {
    return { state, effects: [] };
  }
  if (drawn.live !== undefined) {
    // A table is only ever replaced.
    const live = drawn.hasTable && 'fromSeq' in batch ? drawn.live : taken(drawn.live, batch);
    if (live === drawn.live) return { state, effects: [] };
    const [next, effects] = withLive(state, drawn, live);
    return { state: next, effects };
  }
  if (batch.kind === 'replace' || batch.kind === 'stream_state') return { state, effects: [] };
  const have = BigInt(drawn.appended);
  const from = BigInt(batch.fromSeq);
  if (drawn.view !== null) {
    const extendsBase = from + BigInt(batch.records.length) > have;
    return extendsBase && plugin.fetching === null && plugin.rendering === null && plugin.failed === null && plugin.gone === null
      ? pullAgain(state, drawn)
      : { state, effects: [] };
  }
  if (drawn.meta.recordType !== LOG_RECORD_TYPE ||
      (drawn.kind !== null && typeof drawn.kind.definition.record !== 'string')) {
    return { state, effects: [] };
  }
  if (from > have) {
    if (plugin.fetching !== null || plugin.rendering !== null) return { state, effects: [] };
    return pullAgain(state, drawn);
  }
  const skip = have - from;
  const records = skip >= BigInt(batch.records.length) ? [] : batch.records.slice(Number(skip));
  const advanced = withNewestDrawn(state, {
    ...drawn,
    appended: (have + BigInt(records.length)).toString() as DecimalU64,
    linesDropped: batch.linesDropped,
  });
  return {
    state: advanced,
    effects: [{
      kind: 'append',
      resultId: batch.resultId,
      records,
      ...(state.held?.plugin == null ? { linesDropped: batch.linesDropped } : {}),
    }],
  };
}

/** Fetches `drawn`'s result again, as a background pull. */
function pullAgain(state: DataState, drawn: DrawnResult): Decision {
  const token = state.nextToken;
  const latest = state.plugin.listed?.summary.plugin?.announcement;
  const announcement = latest != null && latest.resultId === drawn.resultId && drawn.session === state.session
    ? latest : drawn.announcement;
  return {
    state: {
      ...state,
      nextToken: token + 1,
      plugin: {
        ...state.plugin,
        fetching: { token, resultId: drawn.resultId, session: drawn.session, announcement },
      },
    },
    effects: [{ kind: 'fetchResult', token, resultId: drawn.resultId, urgent: false }],
  };
}

/** Applies what was buffered while the newest drawn result was being pulled or drawn. */
function flushAppends(state: DataState, before: readonly Effect[] = []): Decision {
  const batches = state.plugin.appends;
  let current: DataState = { ...state, plugin: { ...state.plugin, appends: [] } };
  const effects: Effect[] = [...before];
  for (const batch of batches) {
    const decision = alignAppend(current, batch);
    current = decision.state;
    effects.push(...decision.effects);
  }
  // Only now: what was buffered may itself have brought the missing points.
  return repairGap({ state: current, effects: oneRedraw(effects) });
}

function oneRedraw(effects: Effect[]): Effect[] {
  const others = effects.filter(({ kind }) => kind !== 'redraw');
  return others.length === effects.length ? effects : [...others, { kind: 'redraw' }];
}

const recordsIn = (batch: BufferedAppend | BufferedUpdate): number => (batch.kind === 'stream_state' ? 0 : batch.records.length);

function bufferAppend(state: DataState, batch: BufferedAppend | BufferedUpdate): DataState {
  // Of a table and of a stream's state only the newest counts.
  const only = batch.kind === 'replace' || batch.kind === 'stream_state';
  const held = only ? state.plugin.appends.filter(({ kind }) => kind !== batch.kind) : state.plugin.appends;
  const appends = [...held, batch];
  let total = appends.reduce((sum, b) => sum + recordsIn(b), 0);
  while (total > APPEND_BUFFER_RECORDS && appends.length > 1) {
    const oldest = appends.shift();
    total -= oldest === undefined ? 0 : recordsIn(oldest);
  }
  const next = { ...state, plugin: { ...state.plugin, appends } };
  const drawn = newestDrawn(next);
  // Kept in mind, should the buffer be dropped before it is replayed.
  return drawn?.live === undefined || drawn.resultId !== batch.resultId || drawn.session !== state.session ? next
    : withLive(next, drawn, heardOf(drawn.live, batch))[0];
}

function pluginAppend(state: DataState, batch: BufferedAppend | BufferedUpdate): Decision {
  if (!state.connected) return { state, effects: [] };
  const { fetching, rendering } = state.plugin;
  const inFlight =
    (fetching?.resultId === batch.resultId && fetching.session === state.session) ||
    rendering?.resultId === batch.resultId;
  if (inFlight) return { state: bufferAppend(state, batch), effects: [] };
  return repairGap(alignAppend(state, batch));
}

function pluginResync(state: DataState): Decision {
  const drawn = newestDrawn(state);
  const { fetching, rendering } = state.plugin;
  if (!state.connected || drawn === null || drawn.session !== state.session || fetching !== null || rendering !== null) {
    return { state, effects: [] };
  }
  return pullAgain(state, drawn);
}

function ownsToken(plugin: PluginState, token: number): boolean {
  return plugin.fetching?.token === token || plugin.rendering?.token === token;
}

function retirePluginWork(state: DataState): DataState {
  const { pages } = state.plugin;
  return {
    ...state,
    plugin: {
      ...state.plugin,
      fetching: null,
      rendering: null,
      appends: [],
      ...(pages === undefined || pages.pulling === null ? {} : { pages: { ...pages, pulling: null } }),
    },
  };
}

function withoutPages(plugin: PluginState): PluginState {
  const { pages: _pages, ...rest } = plugin;
  return rest;
}

function retirePluginSession(state: DataState): DataState {
  const retired = retirePluginWork({ ...state, held: state.held?.plugin == null ? state.held : null });
  return retired.plugin.pages === undefined ? retired : { ...retired, plugin: withoutPages(retired.plugin) };
}

/** Moves the draw named by `token` out of `rendering`: it finished, so nothing is loading. */
function holdDraw(state: DataState, token: number): Decision {
  if (state.plugin.rendering?.token === token) {
    const held = { token, plugin: state.plugin.rendering, view: null };
    return flushAppends({ ...state, held, plugin: { ...state.plugin, rendering: null } });
  }
  if (state.view.rendering?.token === token) {
    const held = { token, plugin: null, view: state.view.rendering };
    return { state: { ...state, held, view: { ...state.view, rendering: null } }, effects: [] };
  }
  return { state, effects: [] };
}

/** Resume may release the last held log while a newer result is still preparing. */
function releaseHeld(state: DataState, held: NonNullable<DataState['held']>, outcome: RenderOutcome): Decision {
  if (held.plugin !== null) {
    if (!outcome.ok) return { state, effects: [] };
    const { drawn } = held.plugin;
    return {
      state: { ...state, held: null, plugin: { ...state.plugin, drawn, shown: shownResult(drawn) } },
      effects: [{ kind: 'show', fragment: outcome.fragment, linesDropped: drawn.linesDropped }],
    };
  }
  return viaView({ ...state, held: null, view: { ...state.view, rendering: held.view } },
    { kind: 'rendered', token: held.token, outcome }, null);
}

function listedAnnouncement(state: DataState): ResultAnnouncement | null {
  return state.plugin.listed?.summary.plugin?.announcement ?? null;
}

function sameList<T>(a: readonly T[], b: readonly T[]): boolean {
  return a.length === b.length && a.every((item, i) => item === b[i]);
}

function reachedPage(announced: readonly DecimalU64[], id: DecimalU64): boolean {
  const tail = announced.at(-1);
  return tail !== undefined && compareDecimalU64(tail, id) >= 0;
}

function samePages(a: LaterPages, b: LaterPages): boolean {
  return a.base?.resultId === b.base?.resultId && a.base?.session === b.base?.session
    && sameList(a.announced, b.announced) && sameList(a.gone, b.gone)
    && a.held.length === b.held.length && a.held.every((page, i) => page === b.held[i])
    && a.pulling === b.pulling && a.request === b.request && a.awaiting === b.awaiting && a.problem === b.problem;
}

/** Pulls a staged replacement's next listed page, or presents it with all of them in one step. */
function settleStaged(
  decision: Decision,
  rendering: NonNullable<PluginState['rendering']>,
  staged: LaterPages,
): Decision {
  const { state } = decision;
  const announcement = listedAnnouncement(state);
  const announced = announcement?.resultId === rendering.resultId ? announcement.laterPages ?? [] : staged.announced;
  const held = staged.held.filter((page) => announced.includes(page.resultId));
  const next = announced.find((id) => !held.some((page) => page.resultId === id));
  const pages: LaterPages = {
    ...staged, announced: sameList(staged.announced, announced) ? staged.announced : [...announced], held,
  };
  if (next !== undefined) {
    const effects = [...decision.effects];
    let { nextToken } = state;
    if (pages.pulling === null) {
      pages.pulling = { token: nextToken, resultId: next, targetGeneration: announcement?.targetGeneration };
      effects.push({ kind: 'fetchPage', token: nextToken, resultId: next });
      nextToken += 1;
    } else if (pages.announced === staged.announced && held.length === staged.held.length) {
      return decision;
    }
    return { state: { ...withStaged(state, rendering, pages), nextToken }, effects };
  }
  // A Load more still waiting for its answer keeps its request across the swap.
  const { request } = pagesOf(state.plugin);
  const presented = presentPlugin(state, { ...rendering.drawn, view: rendering.preparing ?? null }, { kind: 'clear' });
  let swapped = withPages(presented.state, { ...pages, pulling: null, request });
  const effects = [...decision.effects, ...presented.effects];
  // A re-offer that arrived while the draw was staged may still need a pull for its emits.
  const { listed } = swapped.plugin;
  if (listed?.summary.plugin != null) {
    const synced = pluginSync(swapped, listed.summary, listed.summary.plugin, listed.focused);
    swapped = synced.state;
    effects.push(...synced.effects);
  }
  return settlePages({ state: swapped, effects });
}

/** Keeps the later pages of a paged View draw in step with the first page and the announcement, and pulls the next one. */
function settlePages(decision: Decision): Decision {
  const { state } = decision;
  const { plugin } = state;
  const { rendering } = plugin;
  if (rendering?.staged !== undefined) return settleStaged(decision, rendering, rendering.staged);
  const drawn = plugin.drawn;
  if (drawn === null || drawn.view === null || kindPaging(drawn.view.kind.definition) === null) {
    return plugin.pages === undefined ? decision : { ...decision, state: { ...state, plugin: withoutPages(plugin) } };
  }
  let pages = pagesOf(plugin);
  if (pages.base?.resultId !== drawn.resultId || pages.base.session !== drawn.session) {
    pages = { ...initialLaterPages(), base: { resultId: drawn.resultId, session: drawn.session }, request: pages.request };
  }
  const announcement = listedAnnouncement(state);
  const named = announcement !== null && announcement.resultId === drawn.resultId
    && drawn.session === state.session;
  if (named) {
    const announced = announcement.laterPages ?? [];
    const listed = (id: DecimalU64) => announced.includes(id);
    pages = {
      ...pages,
      announced: sameList(pages.announced, announced) ? pages.announced : [...announced],
      held: pages.held.filter((page) => listed(page.resultId)),
      // A refusal counts only under the target generation it was made for: the daemon refuses a pull
      // once its target has moved on, though the page is kept.
      gone: pages.goneUnder === announcement.targetGeneration ? pages.gone.filter(listed) : [],
      awaiting: pages.awaiting !== null && reachedPage(announced, pages.awaiting) ? null : pages.awaiting,
    };
  }
  const effects = [...decision.effects];
  let nextToken = state.nextToken;
  if (named && state.connected && pages.pulling === null && plugin.fetching === null && plugin.rendering === null) {
    const next = pages.announced.find((id) => !pages.held.some((page) => page.resultId === id) && !pages.gone.includes(id));
    if (next !== undefined) {
      pages = { ...pages, pulling: { token: nextToken, resultId: next, targetGeneration: announcement.targetGeneration } };
      effects.push({ kind: 'fetchPage', token: nextToken, resultId: next });
      nextToken += 1;
    }
  }
  const before = pagesOf(plugin);
  if (plugin.pages !== undefined && samePages(before, pages) && nextToken === state.nextToken) {
    return { ...decision, effects };
  }
  return { state: { ...state, nextToken, plugin: { ...plugin, pages } }, effects };
}

function withPages(state: DataState, pages: LaterPages): DataState {
  return { ...state, plugin: { ...state.plugin, pages } };
}

function withStaged(
  state: DataState, rendering: NonNullable<PluginState['rendering']>, staged: LaterPages,
): DataState {
  return { ...state, plugin: { ...state.plugin, rendering: { ...rendering, staged } } };
}

/** Drops a staged replacement one of whose listed pages can't be had; the drawn pages stay. */
function dropStaged(
  state: DataState, rendering: NonNullable<PluginState['rendering']>, page: DecimalU64, message: string,
): DataState {
  const listed = listedAnnouncement(state);
  const failed: PluginState['failed'] = {
    resultId: rendering.resultId,
    session: rendering.drawn.session,
    announcement: listed?.resultId === rendering.resultId ? listed : rendering.drawn.announcement,
    message,
    stage: 'pages',
    page,
  };
  return { ...state, plugin: { ...state.plugin, rendering: null, appends: [], failed } };
}

function pageFetched(state: DataState, token: number, content: PanelResultContent): Decision {
  const { rendering } = state.plugin;
  const staged = rendering?.staged;
  if (rendering != null && staged?.pulling?.token === token) {
    const { resultId } = staged.pulling;
    // A reply for a page that is no longer listed says nothing about the list, whatever it holds.
    if (!staged.announced.includes(resultId)) {
      return { state: withStaged(state, rendering, { ...staged, pulling: null }), effects: [] };
    }
    if (content.resultId !== resultId || content.descriptorHash !== rendering.drawn.announcement.descriptorHash
      || content.kindHash !== (rendering.drawn.kind?.hash ?? null)) {
      return { state: dropStaged(state, rendering, resultId, 'a page did not match the list'), effects: [] };
    }
    const held = [...staged.held, { resultId, result: content.result }];
    return { state: withStaged(state, rendering, { ...staged, held, pulling: null }), effects: [] };
  }
  const pages = pagesOf(state.plugin);
  const drawn = state.plugin.drawn;
  if (pages.pulling?.token !== token || drawn === null) return { state, effects: [] };
  const { resultId, targetGeneration } = pages.pulling;
  const matches = content.resultId === resultId
    && content.descriptorHash === drawn.announcement.descriptorHash
    && content.kindHash === (drawn.kind?.hash ?? null);
  return {
    state: withPages(state, {
      ...pages,
      pulling: null,
      held: matches ? [...pages.held, { resultId, result: content.result }] : pages.held,
      ...(matches ? {} : { gone: [...pages.gone, resultId], goneUnder: targetGeneration }),
    }),
    effects: [],
  };
}

function pageFetchFailed(state: DataState, token: number, code: string | null, message: string): Decision {
  const { rendering } = state.plugin;
  const staged = rendering?.staged;
  if (rendering != null && staged?.pulling?.token === token) {
    const { resultId, targetGeneration } = staged.pulling;
    // A dependent list's daemon refuses a pull once its target has moved on, though the page is kept.
    const overtaken = code === RESULT_GONE && listedAnnouncement(state)?.targetGeneration !== targetGeneration;
    // A page that is no longer listed was replaced, so what is listed now is pulled instead.
    if (code === 'superseded' || overtaken || !staged.announced.includes(resultId)) {
      return { state: withStaged(state, rendering, { ...staged, pulling: null }), effects: [] };
    }
    const why = code === RESULT_GONE ? 'some loaded pages are no longer kept' : message;
    return { state: dropStaged(state, rendering, resultId, why), effects: [] };
  }
  const pages = pagesOf(state.plugin);
  if (pages.pulling?.token !== token) return { state, effects: [] };
  const { resultId, targetGeneration } = pages.pulling;
  return {
    state: withPages(state, {
      ...pages,
      pulling: null,
      ...(code === 'superseded' ? {} : { gone: [...pages.gone, resultId], goneUnder: targetGeneration }),
    }),
    effects: [],
  };
}

function loadMore(state: DataState, expected: PageOffer | undefined): Decision {
  const { drawn } = state.plugin;
  const pages = pagesOf(state.plugin);
  const announcement = listedAnnouncement(state);
  const view = laterPagesOf({
    drawn, announcement, pages, session: state.session, connected: state.connected,
  });
  if (drawn === null || announcement === null || view === null || view.control !== 'more' || view.offer === null) {
    return { state, effects: [] };
  }
  const offer: PageOffer = { base: drawn.resultId, tail: view.tail, cursor: view.offer };
  if (expected !== undefined
    && (expected.base !== offer.base || expected.tail !== offer.tail || expected.cursor !== offer.cursor)) {
    return { state, effects: [] };
  }
  const token = state.nextToken;
  const request = { token, ...offer, session: state.session, announcement };
  return {
    state: {
      ...withPages(state, { ...pages, problem: null, request }),
      nextToken: token + 1,
    },
    effects: [{ kind: 'requestPage', token, cursor: offer.cursor }],
  };
}

function pageRequested(state: DataState, token: number, outcome: PageOutcome): Decision {
  const pages = pagesOf(state.plugin);
  const { request } = pages;
  if (request?.token !== token) return { state, effects: [] };
  const answered = { ...pages, request: null };
  switch (outcome.outcome) {
    case 'published': {
      const announcement = listedAnnouncement(state);
      const offered = { resultId: request.base, session: request.session, announcement: request.announcement };
      const fresh = request.base === pages.base?.resultId && announcement !== null
        && matchesResultOffer(offered, announcement, state.session) && !reachedPage(pages.announced, outcome.resultId);
      return { state: withPages(state, { ...answered, awaiting: fresh ? outcome.resultId : pages.awaiting }), effects: [] };
    }
    case 'failed':
      return { state: withPages(state, { ...answered, problem: { message: outcome.message, alert: true } }), effects: [] };
    case 'refused':
      return { state: withPages(state, { ...answered, problem: { message: outcome.message, alert: false } }), effects: [] };
    case 'superseded':
      return { state: withPages(state, answered), effects: [] };
  }
}

function pageRequestFailed(state: DataState, token: number, message: string): Decision {
  const pages = pagesOf(state.plugin);
  if (pages.request?.token !== token) return { state, effects: [] };
  return { state: withPages(state, { ...pages, request: null, problem: { message, alert: true } }), effects: [] };
}

/** The data panel's state machine, as a pure function: results of plugin panels and records of static ones. */
export function decide(state: DataState, input: Input): Decision {
  if (state.closed) return { state, effects: [] };
  return settlePages(decideInput(state, input));
}

function decideInput(state: DataState, input: Input): Decision {
  if (state.closed) return { state, effects: [] };
  switch (input.kind) {
    case 'sync': {
      const pages = state.plugin.pages;
      const before = listedAnnouncement(state);
      const next = input.entry.kind === 'listed' ? input.entry.summary.plugin?.announcement : null;
      // An unchanged list or a focus change doesn't settle a publication. A replacement first-page offer does.
      if (pages?.awaiting != null && (before === null || next == null
        || !matchesResultOffer({ resultId: before.resultId, session: state.session, announcement: before }, next, input.session))) {
        state = withPages(state, { ...pages, awaiting: null });
      }
      const live: DataState = { ...state, session: input.session, connected: input.connected };
      const synced = input.session !== state.session || !input.connected ? retirePluginSession(live) : live;
      const { entry } = input;
      if (entry.kind === 'listed' && (entry.summary.plugin ?? null) !== null) {
        return pluginSync(synced, entry.summary, entry.summary.plugin as PluginPanel, input.focused);
      }
      const changed = entry.kind === 'listed' && !isEmpty(synced.plugin);
      const decision = viaView(changed ? { ...synced, plugin: initialPlugin(), held: null } : synced, input, null);
      if (changed) decision.effects.unshift({ kind: 'clear' });
      if (entry.kind === 'missing' || entry.kind === 'skipped') {
        return { ...decision, state: { ...decision.state, plugin: initialPlugin(), meta: null, pendingMeta: null, held: null } };
      }
      return decision;
    }
    case 'disconnected':
      return { state: retirePluginSession({ ...state, connected: false }), effects: [] };
    case 'fetched': {
      if (ownsToken(state.plugin, input.token)) return pluginFetched(state, input.token, input.content);
      if (isResult(input.content)) return { state, effects: [] };
      return viaView(state, { kind: 'fetched', token: input.token, content: input.content }, input.content);
    }
    case 'kindFetched':
      return kindFetched(state, input.token, input.hash, input.definition);
    case 'prepared':
      return pluginPrepared(state, input.token, input.outcome);
    case 'fetchFailed':
      if (ownsToken(state.plugin, input.token)) {
        return pluginFetchFailed(state, input.token, input.message, input.code);
      }
      return viaView(state, { kind: 'fetchFailed', token: input.token, message: input.message }, null);
    case 'held':
      return holdDraw(state, input.token);
    case 'append':
      return pluginAppend(state, {
        resultId: input.resultId,
        fromSeq: input.fromSeq,
        records: input.records,
        linesDropped: input.linesDropped,
        ...(input.kept === undefined ? {} : { kept: input.kept }),
        ...(input.updatedMs === undefined ? {} : { updatedMs: input.updatedMs }),
      });
    case 'replace':
    case 'stream_state':
      return pluginAppend(state, input);
    case 'repairDue':
      return repairDue(state, input.token);
    case 'resync':
      return pluginResync(state);
    case 'rendered': {
      if (state.held?.token === input.token) return releaseHeld(state, state.held, input.outcome);
      if (ownsToken(state.plugin, input.token)) return pluginRendered(state, input.token, input.outcome);
      return viaView(state, input, null);
    }
    case 'reportDone':
      return viaView(state, input, null);
    case 'loadMore':
      return loadMore(state, input.expected);
    case 'pageFetched':
      return pageFetched(state, input.token, input.content);
    case 'pageFetchFailed':
      return pageFetchFailed(state, input.token, input.code, input.message);
    case 'pageRequested':
      return pageRequested(state, input.token, input.outcome);
    case 'pageRequestFailed':
      return pageRequestFailed(state, input.token, input.message);
    case 'unmount':
      return { state: { ...initialState(), closed: true }, effects: [] };
  }
}
