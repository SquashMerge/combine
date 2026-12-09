import type { DecimalU64 } from '../model/ids';
import type {
  PanelContent,
  PanelEntry,
  PanelResultContent,
  PanelSummary,
  PluginPanel,
  ResultAnnouncement,
} from '../model/panels';
import type { JsonObject, RecordsDescriptor, RecordsResult, ResultError } from '../model/records';
import type { RenderOutcome } from '../model/render';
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
}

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
}

/** A plugin panel's pulled result: `session` is the host session the pull was made in. */
export interface PluginState {
  fetching: { token: number; resultId: DecimalU64; session: number; announcement: ResultAnnouncement } | null;
  rendering: { token: number; resultId: DecimalU64; drawn: DrawnResult } | null;
  shown: { resultId: DecimalU64; session: number; ok: boolean; message: string | null } | null;
  /** The result drawn: the last render succeeded, so its fragment is in the panel. */
  drawn: DrawnResult | null;
  /** The announced result the daemon no longer holds: wait for the next announcement. */
  gone: { resultId: DecimalU64; session: number } | null;
  /**
   * The newest result that couldn't be pulled (`load`), or drawn over a result still on screen
   * (`draw`). It isn't pulled again in the same host session.
   */
  failed: { resultId: DecimalU64; session: number; message: string; stage: 'load' | 'draw' } | null;
  /** Appends that arrived for the result being fetched or rendered, oldest first. */
  appends: BufferedAppend[];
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
  | { kind: 'fetched'; token: number; content: PanelContent | PanelResultContent }
  | { kind: 'fetchFailed'; token: number; message: string; code: string | null }
  | { kind: 'rendered'; token: number; outcome: RenderOutcome }
  /** The draw named by `token` finished and is held: `rendered` of the same token presents it. */
  | { kind: 'held'; token: number }
  /** A stream appended `records` to result `resultId`, which held `fromSeq` appended records before them. */
  | { kind: 'append'; resultId: DecimalU64; fromSeq: DecimalU64; records: JsonObject[]; linesDropped: DecimalU64 }
  /** The log on screen could not take appends: pull the newest drawn result again. */
  | { kind: 'resync' }
  | { kind: 'reportDone'; sent: boolean }
  | { kind: 'unmount' };

export type Effect =
  | { kind: 'fetchResult'; token: number; resultId: DecimalU64; urgent: boolean }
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
  /** Draw `records` onto the shown log of result `resultId`, and show `linesDropped`. */
  | { kind: 'append'; resultId: DecimalU64; records: JsonObject[]; linesDropped: DecimalU64 }
  | { kind: 'report'; shown: Shown }
  | { kind: 'clear' }
  | { kind: 'show'; fragment: DocumentFragment | null };

export interface Decision {
  state: DataState;
  effects: Effect[];
}

/** The daemon's code for a result that another result has replaced. */
export const RESULT_GONE = 'result_gone';

function initialPlugin(): PluginState {
  return { fetching: null, rendering: null, shown: null, drawn: null, gone: null, failed: null, appends: [] };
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
    if (isEmpty(state.plugin)) return { state, effects };
    effects.push({ kind: 'clear' });
    return { state: { ...state, plugin: initialPlugin(), meta: null, pendingMeta: null, held: null }, effects };
  }
  if (!state.connected) return { state, effects };
  const { resultId } = announcement;
  const { session } = state;
  let next = state.plugin;
  if (next.gone !== null && (next.gone.resultId !== resultId || next.gone.session !== session)) {
    next = { ...next, gone: null };
  }
  const { shown, fetching, failed } = next;
  const covered =
    next.gone !== null ||
    (shown !== null && shown.resultId === resultId && shown.session === session) ||
    (fetching !== null && fetching.resultId === resultId && fetching.session === session) ||
    (failed !== null && failed.resultId === resultId && failed.session === session);
  if (summary.state === 'untrusted' || covered) return { state: { ...state, plugin: next }, effects };
  const token = state.nextToken;
  effects.push({ kind: 'fetchResult', token, resultId, urgent: focused });
  return {
    state: {
      ...state,
      nextToken: token + 1,
      plugin: { ...next, fetching: { token, resultId, session, announcement } },
    },
    effects,
  };
}

function pluginFetched(state: DataState, token: number, content: PanelContent | PanelResultContent): Decision {
  const effects: Effect[] = [];
  const { fetching } = state.plugin;
  if (fetching?.token !== token || !isResult(content)) return { state, effects };
  // Until the matched View route is available, never pass a kind result to the kindless renderer.
  if (content.kindHash !== null) {
    return pluginFetchFailed(state, token, 'The matching kind view is not available.', null);
  }
  const renderToken = state.nextToken;
  effects.push({
    kind: 'render',
    token: renderToken,
    descriptor: content.descriptor,
    result: content.result,
    stream: { resultId: fetching.resultId, appended: content.appended },
  });
  const drawn: DrawnResult = {
    resultId: fetching.resultId,
    session: fetching.session,
    announcement: fetching.announcement,
    meta: metaOf(content.descriptor, content.result),
    appended: content.appended,
  };
  return {
    state: {
      ...state,
      nextToken: renderToken + 1,
      plugin: {
        ...state.plugin,
        fetching: null,
        failed: null,
        gone: null,
        rendering: { token: renderToken, resultId: fetching.resultId, drawn },
        shown: { resultId: fetching.resultId, session: fetching.session, ok: true, message: null },
      },
    },
    effects,
  };
}

function pluginFetchFailed(state: DataState, token: number, message: string, code: string | null): Decision {
  const { fetching } = state.plugin;
  if (fetching?.token !== token) return { state, effects: [] };
  const plugin: PluginState =
    code === RESULT_GONE
      ? { ...state.plugin, fetching: null, gone: { resultId: fetching.resultId, session: fetching.session } }
      : {
          ...state.plugin,
          fetching: null,
          failed: { resultId: fetching.resultId, session: fetching.session, message, stage: 'load' },
        };
  return { state: { ...state, plugin }, effects: [] };
}

function pluginRendered(state: DataState, token: number, outcome: RenderOutcome): Decision {
  const { rendering, shown, drawn, fetching, failed } = state.plugin;
  if (rendering?.token !== token || shown === null) return { state, effects: [] };
  if (!outcome.ok && drawn !== null) {
    // A result that couldn't be drawn over one on screen: that one stays, nothing is shown or
    // cleared, and the failure is the panel's line, unless a newer pull is under way or has failed
    // already, which the failure of an older result must not hide.
    const newer = fetching !== null || failed !== null;
    return {
      state: {
        ...state,
        plugin: {
          ...state.plugin,
          rendering: null,
          appends: [],
          shown: { resultId: drawn.resultId, session: drawn.session, ok: true, message: null },
          failed: newer
            ? failed
            : { resultId: rendering.resultId, session: rendering.drawn.session, message: outcome.error.message, stage: 'draw' },
        },
      },
      effects: [],
    };
  }
  const presented: DataState = {
    ...state,
    plugin: {
      ...state.plugin,
      rendering: null,
      drawn: outcome.ok ? rendering.drawn : null,
      shown: { ...shown, ok: outcome.ok, message: outcome.ok ? null : outcome.error.message },
    },
  };
  const shows: Effect[] = [{ kind: 'show', fragment: outcome.ok ? outcome.fragment : null }];
  if (!outcome.ok) return { state: { ...presented, plugin: { ...presented.plugin, appends: [] } }, effects: shows };
  const flushed = flushAppends(presented);
  return { state: flushed.state, effects: [...shows, ...flushed.effects] };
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

/** Applies one append to the newest drawn result: the tail it adds, or a pull of the whole result on a gap. */
function alignAppend(state: DataState, batch: BufferedAppend): Decision {
  const drawn = newestDrawn(state);
  const { plugin } = state;
  if (
    drawn === null ||
    drawn.resultId !== batch.resultId ||
    drawn.session !== state.session ||
    drawn.meta.recordType !== LOG_RECORD_TYPE ||
    plugin.gone?.resultId === batch.resultId
  ) {
    return { state, effects: [] };
  }
  const have = BigInt(drawn.appended);
  const from = BigInt(batch.fromSeq);
  if (from > have) {
    if (plugin.fetching !== null || plugin.rendering !== null) return { state, effects: [] };
    return pullAgain(state, drawn);
  }
  const skip = have - from;
  const records = skip >= BigInt(batch.records.length) ? [] : batch.records.slice(Number(skip));
  const advanced = withNewestDrawn(state, {
    ...drawn,
    appended: (have + BigInt(records.length)).toString() as DecimalU64,
  });
  return {
    state: advanced,
    effects: [{ kind: 'append', resultId: batch.resultId, records, linesDropped: batch.linesDropped }],
  };
}

/** Fetches `drawn`'s result again, as a background pull. */
function pullAgain(state: DataState, drawn: DrawnResult): Decision {
  const token = state.nextToken;
  return {
    state: {
      ...state,
      nextToken: token + 1,
      plugin: {
        ...state.plugin,
        fetching: { token, resultId: drawn.resultId, session: drawn.session, announcement: drawn.announcement },
      },
    },
    effects: [{ kind: 'fetchResult', token, resultId: drawn.resultId, urgent: false }],
  };
}

/** Applies what was buffered while the newest drawn result was being pulled or drawn. */
function flushAppends(state: DataState): Decision {
  const batches = state.plugin.appends;
  let current: DataState = { ...state, plugin: { ...state.plugin, appends: [] } };
  const effects: Effect[] = [];
  for (const batch of batches) {
    const decision = alignAppend(current, batch);
    current = decision.state;
    effects.push(...decision.effects);
  }
  return { state: current, effects };
}

function bufferAppend(state: DataState, batch: BufferedAppend): DataState {
  const appends = [...state.plugin.appends, batch];
  let total = appends.reduce((sum, b) => sum + b.records.length, 0);
  while (total > APPEND_BUFFER_RECORDS && appends.length > 1) {
    total -= appends.shift()?.records.length ?? 0;
  }
  return { ...state, plugin: { ...state.plugin, appends } };
}

function pluginAppend(state: DataState, batch: BufferedAppend): Decision {
  const { fetching, rendering } = state.plugin;
  const inFlight =
    (fetching?.resultId === batch.resultId && fetching.session === state.session) ||
    rendering?.resultId === batch.resultId;
  if (inFlight) return { state: bufferAppend(state, batch), effects: [] };
  return alignAppend(state, batch);
}

function pluginResync(state: DataState): Decision {
  const drawn = newestDrawn(state);
  const { fetching, rendering } = state.plugin;
  if (drawn === null || fetching !== null || rendering !== null) return { state, effects: [] };
  return pullAgain(state, drawn);
}

function ownsToken(plugin: PluginState, token: number): boolean {
  return plugin.fetching?.token === token || plugin.rendering?.token === token;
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

/** Puts a held draw back as the one in progress, to be presented by its `rendered`. */
function releaseHeld(state: DataState): DataState {
  const { held } = state;
  if (held === null) return state;
  return {
    ...state,
    held: null,
    plugin: held.plugin === null ? state.plugin : { ...state.plugin, rendering: held.plugin },
    view: held.view === null ? state.view : { ...state.view, rendering: held.view },
  };
}

/** The data panel's state machine, as a pure function: results of plugin panels and records of static ones. */
export function decide(state: DataState, input: Input): Decision {
  if (state.closed) return { state, effects: [] };
  switch (input.kind) {
    case 'sync': {
      const synced: DataState = { ...state, session: input.session, connected: input.connected };
      const { entry } = input;
      if (entry.kind === 'listed' && (entry.summary.plugin ?? null) !== null) {
        return pluginSync(synced, entry.summary, entry.summary.plugin as PluginPanel, input.focused);
      }
      const decision = viaView(synced, input, null);
      if (entry.kind === 'missing' || entry.kind === 'skipped') {
        return { ...decision, state: { ...decision.state, plugin: initialPlugin(), meta: null, pendingMeta: null, held: null } };
      }
      return decision;
    }
    case 'fetched': {
      if (ownsToken(state.plugin, input.token)) return pluginFetched(state, input.token, input.content);
      if (isResult(input.content)) return { state, effects: [] };
      return viaView(state, { kind: 'fetched', token: input.token, content: input.content }, input.content);
    }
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
      });
    case 'resync':
      return pluginResync(state);
    case 'rendered': {
      if (state.held?.token === input.token) return decide(releaseHeld(state), input);
      if (ownsToken(state.plugin, input.token)) return pluginRendered(state, input.token, input.outcome);
      return viaView(state, input, null);
    }
    case 'reportDone':
      return viaView(state, input, null);
    case 'unmount':
      return { state: { ...initialState(), closed: true }, effects: [] };
  }
}
