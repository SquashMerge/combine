import { useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import type { DetailActivation, PanelPort } from '../ipc/port';
import { storedSpaceState, type ClientState } from '../model/clientState';
import { compareDecimalU64, type DecimalU64, type HostId } from '../model/ids';
import { isRelatedSelectionKey, type ChosenIn, type DetailScope, type PanelList, type PanelsEvent, type SelectionMutation, type SelectionReply } from '../model/panels';
import { sameSpace, spaceKeyId, type SpaceKey } from '../model/space';
import type { DataPanelProps, RelatedRefChange, ViewSelectionChange } from '../panels/DataPanel';
import { countsFrom, type PageSelection } from '../panels/webPages';
import type { SelectionIntakeResult } from '../panels/viewActionDispatcher';
import { resolvePointer } from '../renderers/view/binder';
import { sameSelectionValue } from '../renderers/view/collectionKeys';
import type { SelectionValue } from '../renderers/view/viewInteraction';
import type { SelectionLifecycle } from './useSpaceLayout';

const SETTLEMENT_MS = 15_000;
const WATCH_REJECTION = "the connection isn't watching that space";
const READY_REJECTION = "the space's selection bindings are still loading; try again";

interface ValueIntent {
  key: string;
  valueJson: string | null;
  reason: SelectionMutation['reason'];
  version: number;
  clearEpoch: number;
  panel?: string;
  /** The list showed later pages when the gesture was made, so it owns no absence evidence. */
  paged?: true;
  expectedJson?: string;
  chosenIn?: ChosenIn;
  applicable: () => boolean;
  afterAuthority?: number;
  detail?: ArmedDetail;
  /** Set for what a plugin's page selects, whose script waits for what comes of it. */
  page?: PageSelection;
}

type Intent = ValueIntent | { reason: 'related'; detail: ArmedRelatedDetail };

export interface ArmedDetail {
  owner: DetailActivation;
  current(): boolean;
  cancel(): void;
}

export interface ArmedRelatedDetail extends ArmedDetail {
  watch(): boolean;
  admit(): boolean;
  refuse(message: string): void;
}

type Gesture = Extract<ViewSelectionChange, { reason: 'gesture' }>;
type ArmDetail = (scope: DetailScope, request: Gesture) => ArmedDetail | undefined;
type ArmRelated = (scope: DetailScope, request: RelatedRefChange) => ArmedRelatedDetail | undefined;

function confirmsValue(reply: SelectionReply, intent: ValueIntent): boolean {
  return 'valueJson' in reply && reply.valueJson !== null && sameSelectionText(reply.valueJson, intent.valueJson);
}

function sameSelectionText(a: string | null, b: string | null): boolean {
  if (a === b) return true;
  if (a === null || b === null) return false;
  try { return sameSelectionValue(JSON.parse(a), JSON.parse(b)); }
  catch { return false; }
}

interface SpaceSession {
  space: SpaceKey;
  nativeSession: DecimalU64;
  authority: number | null;
  revision: number;
  restored: boolean;
  queue: Intent[];
  flight: { intent: Intent; mutation: string; authority: number; timer: ReturnType<typeof setTimeout> } | null;
  values: Map<string, string>;
  /** The keys whose value the app itself sent again from the client state, not a gesture. */
  resent: Set<string>;
  versions: Map<string, number>;
  clears: Map<string, number>;
  owners: Map<string, { panel: string; version: number }>;
  /** The panels whose newest list entry names later pages. A refresh of one is never a whole list. */
  paged: Set<string>;
  consumed: Set<string>;
  /** The values that the pages were told, as text, and whether the app got them, once that is known. */
  told: string | null;
  handed: Promise<boolean>;
}

interface SelectionPorts {
  port: PanelPort | undefined;
  states: RefObject<ReadonlyMap<HostId, ClientState>>;
  save(space: SpaceKey, key: string, value: string | null): void;
  changed(): void;
  dropped(): void;
  /** Tells the plugins' pages what is selected in a space. `number` goes up with each call. Done once
   * the app has it, and fails if it never will. */
  tell?: ((space: SpaceKey, values: Readonly<Record<string, string>>, number: number) => Promise<void>) | undefined;
  /** Another space is watched, or the same one anew. */
  watched?: (() => void) | undefined;
}

type Outcome = Parameters<PageSelection['done']>[0];
const DROPPED: Outcome = { why: 'dropped', text: 'The page was replaced, or its space left, before this was selected.' };
const LEFT: Outcome = { why: 'offline', text: 'The host is not connected.' };
const UNANSWERED: Outcome = { why: 'unknown', text: "The host didn't answer, so it isn't known whether this was selected." };
const UNTOLD: Outcome = { why: 'unknown', text: "It was selected, but the page couldn't be told, so it may still have what was selected before." };

function settle(intent: Intent, outcome: Outcome): void {
  if (intent.reason !== 'related') intent.page?.done(outcome);
}

/** Registration-scoped intent, not optimistic state. Only replies and live clears reach disk. */
class SpaceSelections implements SelectionLifecycle {
  private readonly sessions = new Map<string, DecimalU64>();
  private readonly retired = new Map<string, DecimalU64>();
  private readonly spaces = new Map<string, SpaceSession>();
  private nextMutation = 0;
  private tells = countsFrom();
  private watched: SpaceKey | null = null;
  private detail: { armed: ArmedDetail; state: SpaceSession; row?: { key: string; valueJson: string } } | undefined;

  constructor(private readonly ports: () => SelectionPorts) {}

  private saved(space: SpaceKey): Readonly<Record<string, string>> | undefined {
    const host = this.ports().states.current.get(space.hostId);
    return host === undefined ? undefined : storedSpaceState(host, space.path)?.selectionState ?? {};
  }

  private retire(hostId: string): void {
    // The next watch of the space is another one, also before it is asked for.
    if (this.watched?.hostId === hostId) this.ports().watched?.();
    if (this.detail?.state.space.hostId === hostId) this.cancelDetail();
    for (const [id, state] of this.spaces) {
      if (state.space.hostId !== hostId) continue;
      if (state.flight !== null) {
        clearTimeout(state.flight.timer);
        state.flight.intent.detail?.cancel();
      }
      this.spaces.delete(id);
      for (const intent of [...state.queue, ...(state.flight === null ? [] : [state.flight.intent])]) {
        this.deferred.delete(intent);
        settle(intent, LEFT);
      }
    }
  }

  private live(hostId: string, nativeSession: DecimalU64): boolean {
    const retired = this.retired.get(hostId);
    const current = this.sessions.get(hostId);
    if ((retired !== undefined && compareDecimalU64(nativeSession, retired) <= 0)
        || (current !== undefined && compareDecimalU64(nativeSession, current) < 0)) return false;
    if (current !== nativeSession) {
      this.retire(hostId);
      this.sessions.set(hostId, nativeSession);
    }
    return true;
  }

  private get(space: SpaceKey, nativeSession: DecimalU64): SpaceSession {
    const id = spaceKeyId(space);
    let state = this.spaces.get(id);
    if (state === undefined) {
      state = {
        space, nativeSession, authority: null, revision: 0, restored: false,
        queue: [], flight: null, values: new Map(), resent: new Set(), versions: new Map(), clears: new Map(),
        owners: new Map(), paged: new Set(), consumed: new Set(), told: null, handed: Promise.resolve(true),
      };
      this.spaces.set(id, state);
    }
    return state;
  }

  onWatch = (space: SpaceKey | null): void => {
    this.cancelDetail();
    if (this.watched !== null) {
      const previous = this.spaces.get(spaceKeyId(this.watched));
      if (previous !== undefined) {
        previous.authority = null;
        // What a page wanted was meant for this watch. One that was sent still lands.
        const waits = previous.queue.filter((intent) => intent.reason !== 'related' && intent.page !== undefined);
        previous.queue = previous.queue.filter((intent) => !waits.includes(intent));
        for (const intent of waits) {
          this.deferred.delete(intent);
          settle(intent, DROPPED);
        }
      }
    }
    this.watched = space;
    this.ports().watched?.();
  };

  onAuthority = (space: SpaceKey, nativeSession: DecimalU64, list: PanelList | null): void => {
    if (!this.live(space.hostId, nativeSession)) return;
    const state = this.get(space, nativeSession);
    state.authority = list === null ? null : ++state.revision;
    if (list !== null) {
      // Kept here, not read from the drawn pages, which are lost when the panel unmounts.
      state.paged = new Set(list.panels
        .filter((panel) => (panel.plugin?.announcement?.laterPages?.length ?? 0) > 0)
        .map((panel) => panel.id));
      for (const [key, owner] of state.owners) {
        if (state.paged.has(owner.panel)) state.owners.delete(key);
      }
    }
    if (this.detail?.state === state
      && (!this.detail.armed.current() || (this.detail.row !== undefined && list === null))) this.cancelDetail();
    this.drain(state);
    this.changed(state);
  };

  onEvent = (event: PanelsEvent): void => {
    if (!('nativeSession' in event)) return;
    if (event.kind === 'selection_reply') {
      if (this.sessions.get(event.hostId) === event.nativeSession) this.reply(event);
      return;
    }
    if (!this.live(event.hostId, event.nativeSession)) return;
    if (event.kind === 'disconnected') {
      this.retired.set(event.hostId, event.nativeSession);
      this.retire(event.hostId);
      this.ports().changed();
    } else if (event.kind === 'selection_cleared') {
      const space = { hostId: event.hostId as HostId, path: event.space };
      const state = this.get(space, event.nativeSession);
      if (spaceKeyId(space) === (this.watched === null ? null : spaceKeyId(this.watched))) this.cancelDetail();
      state.clears.set(event.key, (state.clears.get(event.key) ?? 0) + 1);
      state.versions.set(event.key, (state.versions.get(event.key) ?? 0) + 1);
      state.values.delete(event.key);
      state.resent.delete(event.key);
      state.owners.delete(event.key);
      state.queue = state.queue.filter((intent) => {
        if (intent.reason === 'related' || intent.key !== event.key) return true;
        this.deferred.delete(intent);
        settle(intent, { why: 'dropped', text: 'The host cleared this key meanwhile.' });
        return false;
      });
      this.ports().save(space, event.key, null);
      this.changed(state);
    }
  };

  loaded = (): void => {
    for (const state of this.spaces.values()) {
      this.drain(state);
      this.tell(state);
    }
  };

  dispose = (): void => {
    this.cancelDetail();
    for (const state of this.spaces.values()) {
      if (state.flight !== null) clearTimeout(state.flight.timer);
    }
    this.spaces.clear();
    this.sessions.clear();
    this.deferred.clear();
  };

  private changed(state: SpaceSession): void {
    this.tell(state);
    this.ports().changed();
  }

  /** Tells the pages what is selected, once what was saved is selected again. */
  private tell(state: SpaceSession): void {
    const { tell } = this.ports();
    const restores = [...state.queue, state.flight?.intent].some((intent) => intent?.reason === 'restore');
    if (tell === undefined || !state.restored || restores) return;
    const values = Object.fromEntries([...state.values].sort(([a], [b]) => (a < b ? -1 : 1)));
    const text = JSON.stringify(values);
    if (text === state.told) return;
    state.told = text;
    state.handed = tell(state.space, values, ++this.tells).then(() => true, (cause: unknown) => {
      console.error('web pages were not told the selection', cause);
      // The next change says it again, unless something newer was said meanwhile.
      if (state.told === text) state.told = null;
      return false;
    });
  }

  private applicable(state: SpaceSession, intent: Intent): boolean {
    return this.spaces.get(spaceKeyId(state.space)) === state
      && (intent.reason === 'related' ? this.detail?.armed === intent.detail && intent.detail.current()
        : (state.clears.get(intent.key) ?? 0) === intent.clearEpoch && intent.applicable());
  }

  private cancelDetail(): void {
    this.detail?.armed.cancel();
    this.detail = undefined;
  }

  private drain(state: SpaceSession): void {
    const { port } = this.ports();
    if (port === undefined || state.authority === null || state.flight !== null) return;
    const saved = this.saved(state.space);
    if (saved === undefined) return;
    if (!state.restored) {
      state.restored = true;
      const restores = Object.keys(saved).sort().map((key): Intent => {
        const valueJson = saved[key]!;
        return {
          key, valueJson, reason: 'restore', version: state.versions.get(key) ?? 0,
          clearEpoch: state.clears.get(key) ?? 0,
          applicable: () => this.saved(state.space)?.[key] === valueJson,
        };
      });
      state.queue.unshift(...restores);
    }
    while (state.queue.length > 0) {
      const intent = state.queue[0]!;
      if (!this.applicable(state, intent)) {
        state.queue.shift();
        this.deferred.delete(intent);
        settle(intent, DROPPED);
        continue;
      }
      if (intent.reason !== 'related' && intent.afterAuthority !== undefined && state.authority <= intent.afterAuthority) return;
      state.queue.shift();
      const mutation = `selection-${++this.nextMutation}`;
      const timer = setTimeout(() => {
        if (state.flight?.mutation !== mutation) return;
        state.flight = null; // Unknown application: never retry this mutation.
        if (intent.reason === 'related') intent.detail.refuse('The host did not confirm this link.');
        intent.detail?.cancel();
        this.deferred.delete(intent);
        settle(intent, UNANSWERED);
        this.drain(state);
        this.changed(state);
      }, SETTLEMENT_MS);
      state.flight = { intent, mutation, authority: state.authority, timer };
      // Correlation exists before invoke, so even a synchronous native reply can settle it.
      const address = {
        hostId: state.space.hostId, space: state.space.path, nativeSession: state.nativeSession,
        mutation,
      };
      const detail = intent.detail;
      const current = () => this.detail?.armed === detail && state.authority !== null && this.applicable(state, intent);
      let enqueue: Promise<DecimalU64>;
      if (intent.reason === 'related') {
        enqueue = intent.detail.owner.enqueue({ ...address, reason: 'gesture' }, () => current() && intent.detail.admit());
      } else {
        const request: SelectionMutation = {
          ...address, key: intent.key, valueJson: intent.valueJson, reason: intent.reason,
          ...(intent.expectedJson === undefined ? {} : { expectedJson: intent.expectedJson }),
          ...(intent.chosenIn === undefined || detail !== undefined ? {} : { chosenIn: intent.chosenIn }),
        };
        enqueue = detail === undefined ? port.setSelection(request) :
          detail.owner.enqueue(request, () => current() && detail.current());
      }
      void enqueue.catch((cause: unknown) => {
        if (state.flight?.mutation === mutation && intent.reason === 'related') {
          intent.detail.refuse(cause instanceof Error ? cause.message : 'The link could not be opened.');
        }
        detail?.cancel();
        if (state.flight?.mutation !== mutation) return;
        clearTimeout(timer);
        state.flight = null;
        this.deferred.delete(intent);
        settle(intent, { why: 'offline', text: cause instanceof Error ? cause.message : String(cause) });
        this.drain(state);
        this.changed(state);
      });
      return;
    }
  }

  private reply(reply: SelectionReply): void {
    const state = this.spaces.get(spaceKeyId({ hostId: reply.hostId as HostId, path: reply.space }));
    const flight = state?.flight;
    if (state === undefined || flight == null || flight.mutation !== reply.mutation) return;
    const { intent } = flight;
    if (intent.reason === 'related') {
      if (!isRelatedSelectionKey(reply.key) && !(reply.key === '' && reply.outcome === 'unavailable')) return;
      clearTimeout(flight.timer);
      state.flight = null;
      // The native receipt belongs to this answered watch, not to the lifetime of the popup
      // proposal. Superseding presentation does not undo an already committed Gesture.
      if (intent.detail.watch()) {
        if ('valueJson' in reply && reply.valueJson !== null) {
          state.values.set(reply.key, reply.valueJson);
          state.resent.delete(reply.key);
          // Even a same-Ref Gesture no longer belongs to a setting list's absence witness.
          state.owners.delete(reply.key);
          this.ports().save(state.space, reply.key, reply.valueJson);
          intent.detail.owner.receipt(reply);
        } else {
          intent.detail.refuse('message' in reply ? reply.message : 'This related record is no longer available.');
          intent.detail.cancel();
        }
      } else intent.detail.cancel();
      this.drain(state);
      this.changed(state);
      return;
    }
    if (intent.key !== reply.key) return;
    clearTimeout(flight.timer);
    state.flight = null;
    const detail = intent.detail;
    const stillApplicable = this.applicable(state, intent);
    const previous = state.values.get(intent.key) ?? null;
    if (reply.outcome === 'unavailable') {
      if (reply.code === 'invalid_request' && (reply.message === WATCH_REJECTION || reply.message === READY_REJECTION)) {
        // The native receipt can be the first evidence that the answered watch lost authority.
        if (this.detail?.state === state) this.cancelDetail();
        if (stillApplicable) {
          // Recover only the ordinary selection; the original gesture's detail proof is spent.
          delete intent.detail;
          intent.afterAuthority = flight.authority;
          state.queue.unshift(intent);
        }
      }
    } else if (reply.outcome === 'refused') {
      // A page hears itself what came of what it wanted.
      if (intent.page === undefined) this.ports().dropped();
      // A queued gesture has no acknowledged value yet. Only changed saved text or a live clear
      // can make this restore's cleanup obsolete; an accepted gesture writes its own value later.
      if (stillApplicable && intent.reason === 'restore') {
        state.values.delete(intent.key);
        state.owners.delete(intent.key);
        this.ports().save(state.space, intent.key, null);
      }
    } else if ('valueJson' in reply && (state.clears.get(intent.key) ?? 0) === intent.clearEpoch) {
      const text = reply.valueJson;
      if (text !== null && intent.reason === 'restore') state.resent.add(intent.key);
      else state.resent.delete(intent.key);
      if (text === null) {
        state.values.delete(intent.key);
        state.owners.delete(intent.key);
      } else {
        state.values.set(intent.key, text);
        if (reply.outcome === 'applied' && intent.reason === 'gesture' && intent.panel !== undefined) {
          if (intent.paged === true || state.paged.has(intent.panel)) state.owners.delete(intent.key);
          else state.owners.set(intent.key, { panel: intent.panel, version: intent.version });
        }
      }
      this.ports().save(state.space, intent.key, text);
    }
    if (detail !== undefined) {
      if (stillApplicable && confirmsValue(reply, intent)) {
        detail.owner.receipt(reply);
      } else detail.cancel();
    }
    // An older receipt still reduces, but it isn't a new gesture. Only an intervening
    // commit of a different value on this key can displace the waiting gesture's proof.
    const waiting = this.detail;
    if (waiting?.state === state && waiting.armed !== detail && waiting.row?.key === intent.key) {
      const committed = state.values.get(intent.key) ?? null;
      if (!sameSelectionText(previous, committed) && !sameSelectionText(committed, waiting.row.valueJson)) this.cancelDetail();
    }
    if (reply.outcome !== 'unavailable') {
      const deferred = this.deferred.get(intent);
      this.deferred.delete(intent);
      deferred?.();
    } else if (!state.queue.includes(intent)) this.deferred.delete(intent);
    const waits = state.queue.includes(intent);
    this.drain(state);
    this.changed(state);
    if (waits) return;
    // It would have been asked again, but its page or its watch is gone.
    if (reply.outcome === 'unavailable' && !stillApplicable) settle(intent, DROPPED);
    else if ('message' in reply) settle(intent, { why: 'refused', text: reply.message });
    // After the pages know the value, so that a script reads what it selected.
    else void state.handed.then((has) => settle(intent, has ? null : UNTOLD));
  }

  private refresh(state: SpaceSession, request: Extract<ViewSelectionChange, { reason: 'refresh' }>): void {
    const { announcement, content } = request;
    if (state.authority === null || !request.applicable() || announcement.freshPublication !== true || announcement.mark !== 'current'
        || announcement.resultId !== content.resultId || announcement.descriptorHash !== content.descriptorHash) return;
    const id = JSON.stringify([request.panelId, content.resultId]);
    if (state.consumed.has(id)) return;
    state.consumed.add(id);
    // Capture at the pull's first arrival, before waiting for its paired kind. A later gesture
    // cannot turn an old publication into absence evidence.
    const versions = new Map(state.versions);
    const values = new Map(state.values);
    const owners = new Map(state.owners);
    const pending = [state.flight?.intent, ...state.queue].filter((intent): intent is ValueIntent =>
      intent?.reason === 'gesture');
    void request.kind.then((kind) => {
      if (kind === null || !request.applicable() || this.spaces.get(spaceKeyId(state.space)) !== state) return;
      const selection = kind.selection;
      if (selection === null || typeof selection !== 'object' || Array.isArray(selection)) return;
      const { sets: key, value: pointer } = selection as Record<string, unknown>;
      if (typeof key !== 'string' || typeof pointer !== 'string') return;
      const result = content.result;
      const paged = kind.paging !== undefined && kind.paging !== null;
      const complete = paged
        ? result.page != null && result.page.nextCursor === null && result.page.truncated === false
        : result.page === undefined;
      if (!complete || result.outcome !== 'ok' || result.errors.length !== 0
          || announcement.errors !== 0 || announcement.recordsCapped
          || content.appended !== '0' || content.linesDropped !== '0') return;
      const waiting = pending.filter((intent) => intent.key === key).at(-1);
      const version = versions.get(key) ?? 0;
      const owner = owners.get(key);
      const ownerVersion = waiting?.version ?? owner?.version;
      const text = waiting === undefined ? values.get(key) : waiting.valueJson;
      if (text === undefined || text === null || (waiting === undefined
          ? owner?.panel !== request.panelId : waiting.panel !== request.panelId)) return;
      let held: unknown;
      try { held = JSON.parse(text); } catch { return; }
      if (result.records.some((record) => {
        try {
          const value = resolvePointer(record, pointer);
          return value !== null && value !== undefined && sameSelectionValue(value, held);
        } catch { return false; }
      })) return;
      const applicable = (): boolean => {
        const currentOwner = state.owners.get(key);
        const currentText = state.values.get(key);
        if (!request.applicable() || currentOwner?.panel !== request.panelId || currentOwner.version !== ownerVersion
            || (state.versions.get(key) ?? 0) !== version || currentText === undefined) return false;
        try { return sameSelectionValue(JSON.parse(currentText), held); } catch { return false; }
      };
      const enqueue = (): void => {
        if (!applicable()) return;
        const expectedJson = state.values.get(key)!;
        state.queue.push({
          key, valueJson: null, expectedJson, reason: 'cleared', version,
          clearEpoch: state.clears.get(key) ?? 0,
          applicable: () => applicable() && state.values.get(key) === expectedJson,
        });
        this.drain(state);
      };
      if (waiting === undefined) enqueue();
      else if (state.flight?.intent === waiting || state.queue.includes(waiting)) {
        // The candidate belongs only to the gesture already pending at arrival. Wait for its
        // acknowledgement, without keeping a candidate for any gesture captured later.
        this.deferred.set(waiting, enqueue);
      } else enqueue();
    });
  }

  private readonly deferred = new Map<Intent, () => void>();

  request = (space: SpaceKey, request: ViewSelectionChange, armDetail?: ArmDetail): SelectionIntakeResult => {
    const nativeSession = this.sessions.get(space.hostId);
    if (nativeSession === undefined || request.hostId !== space.hostId || request.space !== space.path) return 'refused';
    const state = this.get(space, nativeSession);
    if (request.reason === 'refresh') {
      this.refresh(state, request);
      return 'accepted';
    }
    if (request.applicable?.() === false) return 'refused';
    this.cancelDetail();
    // An answered watch can hold the newest proof while earlier selection work settles.
    // Starting the owner here keeps its original deadline, even when its one send must wait.
    const valueJson = request.value === null ? null : JSON.stringify(request.value);
    const detail = request.detail !== undefined && valueJson !== null && state.authority !== null
      && state.restored && this.watched !== null && sameSpace(this.watched, space)
      ? armDetail?.({ hostId: space.hostId, space: space.path, nativeSession }, request)
      : undefined;
    if (detail !== undefined && valueJson !== null) this.detail = { armed: detail, state, row: { key: request.key, valueJson } };
    const version = (state.versions.get(request.key) ?? 0) + 1;
    state.versions.set(request.key, version);
    state.queue.push({
      key: request.key, valueJson,
      reason: 'gesture', version, panel: request.panelId,
      ...(state.paged.has(request.panelId) ? { paged: true as const } : {}),
      clearEpoch: state.clears.get(request.key) ?? 0,
      applicable: detail !== undefined ? () => true : request.applicable ?? (() => true),
      ...(request.chosenIn === undefined || valueJson === null ? {} : { chosenIn: request.chosenIn }),
      ...(detail === undefined ? {} : { detail }),
    });
    this.drain(state);
    this.changed(state);
    return 'accepted';
  };

  /** A plugin's page selects something by the user's input in it, in turn with all other selections. */
  fromPage = (selection: PageSelection): void => {
    const { page: { hostId, space: path, panel }, key, valueJson } = selection;
    const space: SpaceKey = { hostId, path };
    const here = (): boolean => this.watched !== null && sameSpace(this.watched, space) && selection.current();
    const nativeSession = this.sessions.get(hostId);
    if (!here() || nativeSession === undefined || this.retired.get(hostId) === nativeSession) {
      selection.done(here() ? LEFT : DROPPED);
      return;
    }
    const state = this.get(space, nativeSession);
    this.cancelDetail();
    const version = (state.versions.get(key) ?? 0) + 1;
    state.versions.set(key, version);
    state.queue.push({
      key, valueJson, reason: 'gesture', version, panel, page: selection,
      clearEpoch: state.clears.get(key) ?? 0, applicable: here,
    });
    this.drain(state);
    this.changed(state);
  };

  related = (space: SpaceKey, request: RelatedRefChange, arm: ArmRelated): SelectionIntakeResult => {
    const nativeSession = this.sessions.get(space.hostId);
    if (nativeSession === undefined || request.hostId !== space.hostId || request.space !== space.path
        || this.watched === null || !sameSpace(this.watched, space) || !request.detail.current()) return 'refused';
    const state = this.get(space, nativeSession);
    if (state.authority === null || !state.restored) return 'refused';
    this.cancelDetail();
    const detail = arm({ hostId: space.hostId, space: space.path, nativeSession }, request);
    if (detail === undefined) return 'refused';
    this.detail = { armed: detail, state };
    state.queue.push({ reason: 'related', detail });
    this.drain(state);
    return 'accepted';
  };

  view = (space: SpaceKey, session: number, armDetail?: ArmDetail): NonNullable<DataPanelProps['viewSelection']> => {
    const held = new Map<string, SelectionValue>();
    const state = this.spaces.get(spaceKeyId(space));
    for (const [key, text] of state?.values ?? []) {
      try {
        const value: unknown = JSON.parse(text);
        if (value != null) held.set(key, value);
      } catch { /* Invalid saved text cannot be a parsed held value. */ }
    }
    return {
      scope: { hostId: space.hostId, space: space.path, session }, held, resent: new Set(state?.resent),
      detailRows: armDetail !== undefined && this.ports().port?.beginDetail !== undefined,
      requestSelection: (request) => this.request(space, request, armDetail),
    };
  };
}

export function useSpaceSelection(
  port: PanelPort | undefined,
  states: ReadonlyMap<HostId, ClientState>,
  statesRef: RefObject<ReadonlyMap<HostId, ClientState>>,
  save: SelectionPorts['save'],
  tell?: SelectionPorts['tell'],
  watched?: SelectionPorts['watched'],
) {
  const [, changed] = useState(0);
  const [notice, setNotice] = useState<string | null>(null);
  const ports = useRef<SelectionPorts>({
    port, states: statesRef, save, changed: () => changed((n) => n + 1), dropped: () => setNotice('selection dropped'), tell, watched,
  });
  ports.current = { ...ports.current, port, states: statesRef, save, tell, watched };
  const [controller] = useState(() => new SpaceSelections(() => ports.current));
  useEffect(() => { controller.loaded(); }, [controller, states]);
  useEffect(() => () => controller.dispose(), [controller]);
  return useMemo(() => ({
    onEvent: controller.onEvent, onWatch: controller.onWatch, onAuthority: controller.onAuthority,
    view: controller.view, related: controller.related, fromPage: controller.fromPage, notice,
  }), [controller, notice]);
}
