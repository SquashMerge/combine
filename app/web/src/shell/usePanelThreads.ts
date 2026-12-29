/**
 * The request threads of panels (#378) and what the user is doing with each: the draft, the chosen
 * agent, whether the box and the list are open, and what is out. All of it is kept here by host,
 * space and panel, outside the tiles, so switching a tab, moving a panel or losing the host loses
 * nothing typed.
 *
 * It is a store the drawn threads subscribe to, so that a keystroke redraws one thread and not the
 * window.
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { PanelPort } from '../ipc/port';
import type { HostsSnapshot, TerminalSummary } from '../model/hosts';
import type { DecimalU64, TermId } from '../model/ids';
import { type LastAgents, currentLastAgent } from '../model/lastAgent';
import {
  COMMENT_TARGET, newKey, type StoredThreadEntry,
  type CommentBox,
  type CommentAnchor,
  type CommentPlace,
  type CommentReach,
  type DiffAnchor,
  type DraftPlace,
  EMPTY_THREAD_ENTRY,
  type PanelThread,
  type PanelDraft,
  type PickedBy,
  REQUEST_MAX_BYTES,
  linesFixed,
  sameAnchor,
  subjectOf,
  unquotable,
  type PanelThreads,
  type RowChoice,
  type ThreadAction,
  type ThreadChoice,
  type ThreadControls,
  type ThreadEntry,
  type ThreadSpace,
  draftOf,
  draftTarget,
  isUnfinished,
  removedName,
} from '../model/panelThreads';
import { type DrawnTexts, type ItemPlace, placeInTexts } from '../model/itemTexts';
import { type DrawnDiagram, type DrawnNote, type PassagePlace, placePart, placePassage } from '../model/passage';
import { type PanelList, type PanelsEvent, isLoadingList } from '../model/panels';
import { type SpaceKey, sameSpace } from '../model/space';
import { type ActionSession, actionSessionOf } from '../model/terminalActions';
import type { IdleSince as ItemIdleSince } from '../model/tracker';
import type { BoundDiff } from '../renderers/view/binder';
import { type DrawnDiff, locate, placeInList, placeOf } from '../renderers/view/diffComments';
import { isMacPlatform, shortcutLabel } from './platform';

/** How long after a watch is answered a thread the host didn't push again is kept. */
export const THREAD_SWEEP_MS = 1_000;

/** Why leaving a comment didn't save it. */
const NOT_SAVED_OFFLINE = "Not saved: the host can't be reached now.";
const NOT_SAVED_LONG = `Not saved: at most ${REQUEST_MAX_BYTES} bytes.`;

/** The entry without its comment box, whose text is stored or wasn't worth storing. */
function commentDone(entry: ThreadEntry): Partial<ThreadEntry> {
  const { [COMMENT_TARGET]: _text, ...drafts } = entry.drafts;
  return { comment: null, open: false, drafts, error: null, wantsFocus: false };
}

/** Where a draft's lines are, as it is sent. Only lines looked for and not found are lost. */
export function draftPlace(anchor: DiffAnchor, diff: DrawnDiff | undefined): DraftPlace {
  const place = diff === undefined ? null : placeOf(anchor, diff);
  switch (place?.at) {
    case 'here':
    case 'moved':
      return { type: 'at', start: place.start, end: place.end, section: place.section, blob: place.blob };
    case 'hidden':
    case 'gone':
    case 'outdated':
      return { type: 'lost' };
    default:
      return { type: 'unchecked' };
  }
}

export const sameDiff = (a: DrawnDiff, b: DrawnDiff): boolean => {
  const [was, is] = [[...a.files], [...b.files]];
  const threads = [...b.threads ?? []];
  return a.subject?.id === b.subject?.id && a.subject?.label === b.subject?.label && a.complete === b.complete
    && (a.threads?.size ?? 0) === threads.length && threads.every((link) => a.threads!.has(link)) && was.length === is.length
    && was.every((file, at) => file.path === is[at]!.path && file.patch === is[at]!.patch);
};

/** What a panel draws, as its comments need it: which are on it, and where. */
export interface Drawing {
  /** Of the comments it can have, as `subjectOf` names it. */
  subject: string;
  /** Another one when what is drawn changed. */
  key: DrawnDiff | string;
  place: (anchor: CommentAnchor) => CommentPlace;
  rank: (anchor: CommentAnchor) => number;
  draftPlace: (anchor: CommentAnchor) => DraftPlace;
}

/** Past every place in a drawing, for listing what isn't in it after what is. */
const LAST = 1e12;

const UNCHECKED: DraftPlace = { type: 'unchecked' };

function diffDrawing(diff: DrawnDiff): Drawing {
  const located = new WeakMap<DiffAnchor, { node: BoundDiff | undefined }>();
  return {
    subject: `diff:${diff.subject?.id ?? ''}`,
    key: diff,
    place: (anchor) => (anchor.type === 'diff' ? placeInList(anchor, diff) : { at: 'other' }),
    rank(anchor) {
      if (anchor.type !== 'diff') return LAST;
      const files = [...diff.files];
      let file = files.findIndex(({ path }) => path === anchor.path);
      // A path can be there twice, and the comment is on the one that has its lines. Looked for only
      // then, and kept: this is in a sort that runs at each letter typed.
      if (files.some(({ path }, at) => at > file && path === anchor.path)) {
        let known = located.get(anchor);
        if (known === undefined) located.set(anchor, known = { node: locate(anchor, diff).node });
        if (known.node !== undefined) file = files.indexOf(known.node);
      }
      return (file === -1 ? files.length : file) * 1e9 + anchor.start;
    },
    draftPlace: (anchor) => (anchor.type === 'diff' ? draftPlace(anchor, diff) : UNCHECKED),
  };
}

function textDrawing(drawn: DrawnNote | DrawnDiagram, key: string): Drawing {
  /** Each is looked for once in a drawing. */
  const found = new WeakMap<CommentAnchor, PassagePlace>();
  const placeOfPassage = (anchor: Extract<CommentAnchor, { type: 'passage' }>): PassagePlace => {
    let place = found.get(anchor);
    if (place === undefined) found.set(anchor, place = placePassage(anchor, drawn));
    return place;
  };
  return {
    subject: subjectOf(drawn),
    key,
    place(anchor) {
      if (anchor.type === 'diff') return { at: 'other' };
      if (anchor.type === 'part') {
        const place = placePart(anchor, drawn);
        const block = 'diagram' in place && place.diagram !== undefined && drawn.type === 'passage' ? drawn.diagrams[place.diagram] : undefined;
        const lines = block === undefined ? {} : { start: block.start, end: block.end };
        if (place.at !== 'found') return { at: place.at, ...lines };
        return { at: 'here', ...(place.text === null || place.text === anchor.text ? {} : { label: place.text }), ...lines };
      }
      const place = placeOfPassage(anchor);
      if (!('first' in place)) return { at: place.at };
      return { at: place.at === 'found' ? 'here' : 'changed', start: place.first, end: place.last };
    },
    rank(anchor) {
      if (anchor.type === 'diff') return LAST;
      if (anchor.type === 'part') {
        const place = placePart(anchor, drawn);
        if (drawn.type === 'part') return place.at === 'found' ? place.index : LAST;
        const block = 'diagram' in place && place.diagram !== undefined ? drawn.diagrams[place.diagram] : undefined;
        // Those of one diagram in its order, among the passages, at the block's start.
        return block === undefined ? LAST + (anchor.note?.start ?? 0)
          : drawn.blocks.find(({ code, first }) => code && first === block.start)!.start + (place.at === 'found' ? place.index : 0) / 1e4;
      }
      const place = placeOfPassage(anchor);
      return 'first' in place ? place.start : LAST + anchor.start;
    },
    draftPlace(anchor) {
      const { at, start, end, label } = this.place(anchor);
      if (at === 'lost' || at === 'changed') return { type: 'lost' };
      // A part of a Mermaid panel has no lines to name.
      if ((at !== 'here' && at !== 'undrawn') || start === undefined || end === undefined) return UNCHECKED;
      if (label !== undefined) return { type: 'relabelled', start, end };
      return { type: 'at', start, end, section: 0, blob: null };
    },
  };
}

/** The texts of a record. Places and draft places are of a passage in its own text. */
export function recordDrawing(drawn: DrawnTexts, key: string): Drawing {
  /** Each is looked for once in a drawing. */
  const found = new WeakMap<CommentAnchor, ItemPlace>();
  const placeOfPassage = (anchor: CommentAnchor): ItemPlace => {
    if (anchor.type !== 'passage') return { at: 'other' };
    let place = found.get(anchor);
    if (place === undefined) found.set(anchor, place = placeInTexts(anchor, drawn));
    return place;
  };
  return {
    subject: `text:${drawn.subject.id}`,
    key,
    place(anchor) {
      const place = placeOfPassage(anchor);
      if (!('first' in place)) return { at: place.at };
      return { at: place.at === 'found' ? 'here' : 'changed', start: place.first, end: place.last };
    },
    rank(anchor) {
      const place = placeOfPassage(anchor);
      if (!('text' in place)) return LAST;
      return place.text * 1e9 + ('first' in place ? place.start : 1e9 - 1);
    },
    draftPlace(anchor) {
      const { at, start, end } = this.place(anchor);
      if (at === 'lost' || at === 'changed' || at === 'gone') return { type: 'lost' };
      if (at !== 'here' || start === undefined || end === undefined) return UNCHECKED;
      return { type: 'at', start, end, section: 0, blob: null };
    },
  };
}

/** The threads as the shell holds them, with the whole store. */
export type ShellThreads = PanelThreads<ThreadStore>;

/** What the app itself keeps of every agent, for the panels' threads and the Tracker's Starts. */
export interface AppThreads extends ShellThreads {
  /** The later of when an agent was first seen idle and when the item's Start was last seen to change. */
  idleSince: ItemIdleSince;
}

/** What a request box says sends it. */
export function sendHint(): string {
  return `${isMacPlatform() ? shortcutLabel('↩') : 'Ctrl+Enter'} sends`;
}

const ALREADY_SENT = 'That comment was already sent. Save again to keep these words as a new one.';
const ASKED_ALREADY = 'Your earlier words were already sent. Send again to send these.';
const EMPTY_EDIT = 'Not sent: the comment open for editing is empty.';

/** The comment box's words that no draft holds yet, or `''`. */
function unsavedComment(entry: ThreadEntry): string {
  const box = entry.comment;
  const text = entry.drafts[COMMENT_TARGET] ?? '';
  if (box === null || text.trim() === '' || text === box.opened) return '';
  return entry.thread?.drafts.find((draft) => draft.id === box.id)?.text === text ? '' : text;
}

/** How many comments of the thread aren't sent, the box's own among them before it is stored. */
export function unsentComments(entry: ThreadEntry): number {
  const drafts = entry.thread?.drafts ?? [];
  const box = entry.comment;
  const text = unsavedComment(entry);
  // A draft with these words on these lines is counted once: it is what a save with a lost reply stored.
  const counted = box === null || text === ''
    || drafts.some((draft) => draft.id === box.id || (draft.text === text && sameAnchor(draft.anchor, box.anchor)));
  return drafts.length + (counted ? 0 : 1);
}

const keyOf = (space: SpaceKey, panel: string): string => JSON.stringify([space.hostId, space.path, panel]);
const spacePrefix = (space: SpaceKey): string => `${JSON.stringify([space.hostId, space.path]).slice(0, -1)},`;

export class ThreadStore implements ThreadControls {
  private readonly entries = new Map<string, ThreadEntry>();
  private readonly listeners = new Set<() => void>();
  private readonly sweeps = new Map<string, { hostId: string; timer: ReturnType<typeof setTimeout> }>();
  private arrivals = 0;
  private removals = 0;
  private calls = 0;
  /** By panel, the newest call made: only its reply settles the entry. */
  private readonly calling = new Map<string, number>();
  /** The session of each panel's thread, as last drawn. */
  private readonly sessions = new Map<string, () => ActionSession | null>();
  /** By space, the panels its newest full list named. */
  private readonly listed = new Map<string, ReadonlySet<string>>();
  /** The tile each thread was last drawn in; a thread drawn in the modal has none. */
  private readonly tiles = new Map<string, string>();
  /** Panels the user closed: their text goes with them. */
  private readonly dismissed = new Set<string>();
  /** By space, the closed panels its newest full list named. */
  private readonly closed = new Map<string, ReadonlySet<string>>();
  /** What each panel draws now that comments can be on, which only the panel that draws it knows. */
  private readonly drawings = new Map<string, Drawing>();
  private drawingChanges = 0;
  /** Where something was found in a drawing, so that each keystroke in a box doesn't look again. */
  private readonly places = new WeakMap<CommentAnchor, { drawing: Drawing; place: CommentPlace }>();
  /** How to go to a comment in what each panel draws. */
  private readonly reaches = new Map<string, CommentReach>();
  /** The worktree whose changes each panel shows, unless it is the space's folder. */
  private readonly worktrees = new Map<string, string>();
  /** How many threads draw each panel now. */
  private readonly drawing = new Map<string, number>();

  constructor(private readonly port: PanelPort | undefined) {}

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  entry(space: SpaceKey, panel: string): ThreadEntry {
    return this.entries.get(keyOf(space, panel)) ?? EMPTY_THREAD_ENTRY;
  }

  receive(event: PanelsEvent): void {
    if (event.kind === 'thread') {
      const space = { hostId: event.hostId as SpaceKey['hostId'], path: event.space };
      const held = this.entry(space, event.panel);
      const changed = Object.fromEntries((event.thread?.requests ?? []).map((request) => {
        const seen = JSON.stringify(request);
        const before = held.changed[request.id];
        return [request.id, before?.seen === seen ? before : { at: Date.now(), seen }];
      }));
      this.arrivals += 1;
      const key = keyOf(space, event.panel);
      const wanted = { ...held, ...stillWanted(held, event.thread) };
      this.write(key, { ...wanted, thread: event.thread, arrival: this.arrivals, changed });
      this.prune(key);
    } else if (event.kind === 'list') {
      const space = { hostId: event.hostId as SpaceKey['hostId'], path: event.list.space };
      this.noteList(space, event.list);
      if (event.request !== null) this.sweepAfterWatch(space);
    } else if (event.kind === 'disconnected') {
      for (const [prefix, sweep] of this.sweeps) {
        if (sweep.hostId !== event.hostId) continue;
        clearTimeout(sweep.timer);
        this.sweeps.delete(prefix);
      }
    }
  }

  /** Forgets the panels the last full list named and this one doesn't: they were removed. */
  private noteList(space: SpaceKey, list: PanelList): void {
    if (list.error !== null || isLoadingList(list)) return;
    const prefix = spacePrefix(space);
    const named = new Set([
      ...list.panels.filter((panel) => panel.state !== 'removed').map((panel) => panel.id),
      ...list.closedPanels.map((panel) => panel.id),
      ...list.skipped.map((skipped) => skipped.panel),
    ]);
    const before = this.listed.get(prefix);
    this.listed.set(prefix, named);
    // A closed panel that is open again is no longer one the user threw away.
    const closed = this.closed.get(prefix);
    for (const { id } of list.panels) if (closed?.has(id) === true) this.keep(space, id);
    this.closed.set(prefix, new Set(list.closedPanels.map((panel) => panel.id)));
    // A persistent panel the user closed stays listed; what was typed about it goes all the same.
    for (const { id } of list.closedPanels) this.forgetTyped(keyOf(space, id));
    for (const panel of before ?? []) if (!named.has(panel)) this.remove(space, panel);
  }

  private forgetTyped(key: string): void {
    const entry = this.entries.get(key);
    if (!this.dismissed.delete(key) || entry === undefined) return;
    const { thread, arrival, changed } = entry;
    this.write(key, { ...EMPTY_THREAD_ENTRY, thread, arrival, changed });
    this.prune(key);
    // A comment the close couldn't store stays, as a removed panel's text does.
    const text = unsavedComment(entry);
    if (text !== '') this.setAside(key, null, text);
  }

  /** Keeps `text` under another name, for the tile its panel was drawn in. */
  private setAside(key: string, replyTo: DecimalU64 | null, text: string): void {
    const [hostId, path, panel] = JSON.parse(key) as [SpaceKey['hostId'], string, string];
    this.removals += 1;
    const kept = keyOf({ hostId, path }, removedName(panel, this.removals));
    const tile = this.tiles.get(key);
    if (tile !== undefined) this.tiles.set(kept, tile);
    this.write(kept, { ...EMPTY_THREAD_ENTRY, open: true, replyTo, drafts: { [replyTo ?? '']: text }, gone: true });
  }

  /** Lets go of an entry that says no more than none at all. */
  private prune(key: string): void {
    const entry = this.entries.get(key);
    if (
      entry !== undefined && entry.thread === null && !entry.open && !entry.expanded && !entry.gone && !entry.out
      && entry.error === null && Object.values(entry.drafts).every((draft) => draft === '')
    ) {
      this.entries.delete(key);
    }
  }

  /**
   * A removed panel's entry goes. Text the user didn't throw away is kept under another name, so
   * that a panel made again under the same ID starts clean.
   */
  private remove(space: SpaceKey, panel: string): void {
    const key = keyOf(space, panel);
    const entry = this.entries.get(key);
    if (entry === undefined) return;
    // Every text typed, the box's first.
    const { comment } = entry;
    const targets = [...new Set([draftTarget(entry), ...Object.keys(entry.drafts)])].filter((target) => {
      const text = entry.drafts[target] ?? '';
      return text !== '' && !(target === COMMENT_TARGET && comment?.id === null && text === comment.opened);
    });
    const first = targets[0];
    if (this.dismissed.has(key) || first === undefined) {
      this.discard(space, panel);
      return;
    }
    const replyTo = first === '' || first === COMMENT_TARGET ? null : (first as DecimalU64);
    this.entries.delete(key);
    this.setAside(key, replyTo, targets.map((target) => entry.drafts[target]).join('\n\n'));
    this.tiles.delete(key);
  }

  drawn(space: SpaceKey, panel: string, tile: string | undefined): void {
    if (tile === undefined) this.tiles.delete(keyOf(space, panel));
    else this.tiles.set(keyOf(space, panel), tile);
  }

  /** The user is closing the panel. */
  dismiss(space: SpaceKey, panel: string): void {
    this.dismissed.add(keyOf(space, panel));
  }

  /**
   * Stores the box's comment before the user's close of a persistent panel, whose files and
   * comments stay. `null` when there is nothing to wait for.
   */
  saveForClose(space: SpaceKey, panel: string): Promise<void> | null {
    const entry = this.entry(space, panel);
    if (entry.out && entry.comment !== null) {
      return new Promise<void>((resolve) => {
        const stop = this.subscribe(() => {
          if (this.entry(space, panel).out) return;
          stop();
          resolve();
        });
      }).then(() => this.saveForClose(space, panel) ?? undefined);
    }
    const session = this.sessions.get(keyOf(space, panel))?.() ?? null;
    if (unsavedComment(entry) === '' || session === null) return null;
    return this.saveComment(space, panel, session).then(() => undefined);
  }

  /** The close didn't happen, or was undone. */
  keep(space: SpaceKey, panel: string): void {
    this.dismissed.delete(keyOf(space, panel));
  }

  /** Whether the panel's thread has its box or its list open. */
  busy(space: SpaceKey, panel: string): boolean {
    const entry = this.entry(space, panel);
    return entry.open || entry.expanded;
  }

  /** Whether the panel's thread has something to draw: its box, its list or its closed line. */
  draws(space: SpaceKey, panel: string): boolean {
    const { thread } = this.entry(space, panel);
    return this.busy(space, panel) || (thread !== null && thread.requests.length + thread.drafts.length > 0);
  }

  /** The removed panel whose text is kept in `tile`, if any. */
  goneIn(space: SpaceKey, tile: string): string | null {
    return this.gone(space, (drawn) => drawn === tile);
  }

  /** A removed panel whose text has no tile among `tiles` to stay in. */
  goneHomeless(space: SpaceKey, tiles: ReadonlySet<string>): string | null {
    return this.gone(space, (drawn) => drawn === undefined || !tiles.has(drawn));
  }

  private gone(space: SpaceKey, where: (tile: string | undefined) => boolean): string | null {
    const prefix = spacePrefix(space);
    for (const [key, entry] of this.entries) {
      if (entry.gone && key.startsWith(prefix) && where(this.tiles.get(key))) {
        return (JSON.parse(key) as string[])[2] ?? null;
      }
    }
    return null;
  }

  discard(space: SpaceKey, panel: string): void {
    const key = keyOf(space, panel);
    this.dismissed.delete(key);
    this.tiles.delete(key);
    this.sessions.delete(key);
    if (!this.entries.delete(key)) return;
    for (const listener of [...this.listeners]) listener();
  }

  scrolled(space: SpaceKey, panel: string): void {
    this.change(space, panel, () => ({ scrollTo: null }));
  }

  /**
   * A watch is answered with the panel list and then every thread the space has, so one that
   * doesn't come again was removed while nobody watched. It is dropped a moment later, not at once,
   * so that a thread the host still has never leaves the screen in between.
   */
  private sweepAfterWatch(space: SpaceKey): void {
    const prefix = spacePrefix(space);
    const mark = this.arrivals;
    clearTimeout(this.sweeps.get(prefix)?.timer);
    const timer = setTimeout(() => {
      this.sweeps.delete(prefix);
      for (const [key, entry] of this.entries) {
        if (!key.startsWith(prefix) || entry.thread === null || entry.arrival > mark) continue;
        this.write(key, { ...entry, thread: null });
        this.prune(key);
      }
    }, THREAD_SWEEP_MS);
    this.sweeps.set(prefix, { hostId: space.hostId, timer });
  }

  stop(): void {
    for (const { timer } of this.sweeps.values()) clearTimeout(timer);
    this.sweeps.clear();
  }

  mounted(space: SpaceKey, panel: string, session: () => ActionSession | null): () => void {
    const key = keyOf(space, panel);
    this.drawing.set(key, (this.drawing.get(key) ?? 0) + 1);
    this.sessions.set(key, session);
    return () => {
      const left = (this.drawing.get(key) ?? 1) - 1;
      if (left > 0) this.drawing.set(key, left);
      else this.drawing.delete(key);
      // A thread drawn again in the same commit, as after a tile moved, was never left. Nothing is
      // saved for a panel the user is closing.
      queueMicrotask(() => {
        if (!this.drawing.has(key) && !this.dismissed.has(key) && this.entry(space, panel).open) {
          this.leave(space, panel, session());
        }
      });
    };
  }

  looksAt(space: SpaceKey, panel: string, worktree: string | null): void {
    if (worktree === null) this.worktrees.delete(keyOf(space, panel));
    else this.worktrees.set(keyOf(space, panel), worktree);
  }

  /** What the panel's diff draws now, or `null` once it draws none. */
  report(space: SpaceKey, panel: string, drawn: DrawnDiff | null): void {
    const before = this.drawings.get(keyOf(space, panel))?.key;
    const diff = typeof before === 'object' ? before : undefined;
    if (drawn !== null) {
      if (diff === undefined || !sameDiff(diff, drawn)) this.draw(space, panel, diffDrawing(drawn));
    } else if (diff !== undefined) this.draw(space, panel, null);
  }

  /**
   * The Markdown, the diagram or the record's texts the panel draws now, or `null` once it draws none. `key` names what is
   * shown and its revision: the same one again changes nothing.
   */
  reportText(space: SpaceKey, panel: string, key: string, drawn: DrawnNote | DrawnDiagram | DrawnTexts | null): void {
    const before = this.drawings.get(keyOf(space, panel))?.key;
    if (drawn !== null) {
      if (before !== key) this.draw(space, panel, drawn.type === 'texts' ? recordDrawing(drawn, key) : textDrawing(drawn, key));
    } else if (typeof before === 'string') this.draw(space, panel, null);
  }

  private draw(space: SpaceKey, panel: string, drawing: Drawing | null): void {
    const key = keyOf(space, panel);
    if (drawing === null) {
      this.drawings.delete(key);
      this.change(space, panel, () => ({ shown: null }));
      return;
    }
    this.drawings.set(key, drawing);
    this.drawingChanges += 1;
    this.change(space, panel, () => ({ shown: { subject: drawing.subject, change: this.drawingChanges } }));
  }

  rank(space: SpaceKey, panel: string, anchor: CommentAnchor): number {
    const drawing = this.drawings.get(keyOf(space, panel));
    if (drawing !== undefined) return drawing.rank(anchor);
    return anchor.type === 'part' ? 0 : anchor.start;
  }

  place(space: SpaceKey, panel: string, anchor: CommentAnchor): CommentPlace | null {
    const drawing = this.drawings.get(keyOf(space, panel));
    if (drawing === undefined) return null;
    const known = this.places.get(anchor);
    if (known?.drawing === drawing) return known.place;
    const place = drawing.place(anchor);
    this.places.set(anchor, { drawing, place });
    return place;
  }

  /** As a send names it: `unchecked` while nothing is drawn. */
  private placeOfDraft(key: string, anchor: CommentAnchor): DraftPlace {
    return this.drawings.get(key)?.draftPlace(anchor) ?? UNCHECKED;
  }

  /** The panel goes to a comment by `go`, until the returned call. */
  reach(space: SpaceKey, panel: string, go: CommentReach): () => void {
    const key = keyOf(space, panel);
    this.reaches.set(key, go);
    return () => {
      if (this.reaches.get(key) === go) this.reaches.delete(key);
    };
  }

  goTo(space: SpaceKey, panel: string, anchor: CommentAnchor, to?: 'thread'): void {
    this.reaches.get(keyOf(space, panel))?.(anchor, to);
  }

  showRow(space: SpaceKey, panel: string, id: DecimalU64, order: readonly DecimalU64[]): void {
    this.change(space, panel, (entry) => ({ scrollTo: id, ...(entry.expanded ? {} : { expanded: true, order }) }));
  }

  /** Opens the list at a request the user pressed in the Tracker; with `focus` its Answer takes the focus. */
  reveal(space: SpaceKey, panel: string, id: DecimalU64, order: readonly DecimalU64[], focus: boolean): void {
    this.showRow(space, panel, id, order);
    if (focus) this.change(space, panel, () => ({ focusAnswer: id }));
  }

  answerFocused(space: SpaceKey, panel: string): void {
    this.change(space, panel, () => ({ focusAnswer: null }));
  }

  /** The box goes to what was just picked. One with text on something else is saved first. */
  pick(
    space: SpaceKey, panel: string, anchor: CommentAnchor, by: PickedBy, extended: boolean, choice: ThreadChoice,
    expected: ActionSession | null, text = '',
  ): void {
    const entry = this.entry(space, panel);
    if (entry.gone || entry.out) return;
    const box = entry.open ? entry.comment : null;
    // Lines made longer or shorter are the same comment, and so is the same pick again.
    if (box !== null && ((extended && !linesFixed(box)) || sameAnchor(box.anchor, anchor))) {
      const next = box.id === null ? { ...box, anchor, by } : { ...box, by };
      this.change(space, panel, () => ({ comment: next, wantsFocus: true }));
      return;
    }
    this.leave(space, panel, expected, () => this.onComment(space, panel, {
      anchor, id: null, by, key: newKey(), ...(text === '' ? {} : { opened: text }),
    }, text, choice));
  }

  edit(space: SpaceKey, panel: string, draft: PanelDraft, choice: ThreadChoice, expected: ActionSession | null): void {
    const box = this.entry(space, panel).comment;
    if (box?.id === draft.id) {
      this.change(space, panel, () => ({ open: true, wantsFocus: true }));
      return;
    }
    this.leave(space, panel, expected, () => this.onComment(
      space, panel, { anchor: draft.anchor, id: draft.id, by: 'pointer', key: newKey(), opened: draft.text },
      draft.text, choice));
  }

  private onComment(space: SpaceKey, panel: string, comment: CommentBox, text: string, choice: ThreadChoice): void {
    this.change(space, panel, (entry) => ({
      open: true,
      comment,
      replyTo: null,
      drafts: { ...entry.drafts, [COMMENT_TARGET]: text },
      choice: entry.choice ?? choice,
      error: null,
      wantsFocus: true,
    }));
  }

  leave(space: SpaceKey, panel: string, expected: ActionSession | null, then?: () => void): void {
    const entry = this.entry(space, panel);
    const box = entry.comment;
    if (box === null) {
      then?.();
      return;
    }
    const text = entry.drafts[COMMENT_TARGET] ?? '';
    const saved = entry.thread?.drafts.find((draft) => draft.id === box.id);
    // An empty new comment, or one as it was opened, leaves nothing, and an edit left so changes nothing.
    if (text.trim() === '' || text === saved?.text || text === box.opened || unquotable(box.anchor)) {
      this.change(space, panel, commentDone);
      then?.();
    } else if (entry.out) {
      return;
    } else if (expected === null) {
      this.change(space, panel, () => ({ error: NOT_SAVED_OFFLINE }));
    } else if (new TextEncoder().encode(text).length > REQUEST_MAX_BYTES) {
      this.change(space, panel, () => ({ error: NOT_SAVED_LONG }));
    } else {
      void this.saveComment(space, panel, expected).then((stored) => {
        if (stored) then?.();
      });
    }
  }

  /** `send` sends the draft just stored, or the drafts it names with that one among them. */
  saveComment(
    space: SpaceKey, panel: string, expected: ActionSession,
    send?: { terminal: TermId | null; ids?: readonly DecimalU64[] },
  ): Promise<boolean> {
    const port = this.port;
    const entry = this.entry(space, panel);
    const box = entry.comment;
    if (port === undefined || box === null || entry.out) return Promise.resolve(false);
    const text = entry.drafts[COMMENT_TARGET] ?? '';
    const key = keyOf(space, panel);
    const drafts = entry.thread?.drafts ?? [];
    // An edit saved as it was opened: newer words from elsewhere stay.
    if (send === undefined && box.id !== null && text === box.opened) {
      this.change(space, panel, commentDone);
      return Promise.resolve(true);
    }
    // From its first write on, the box's words are compared with what the host holds.
    if (box.opened !== undefined) {
      this.change(space, panel, (now) => (now.comment === null ? {} : { comment: { ...now.comment, opened: undefined } }));
    }
    // A draft deleted elsewhere: this save makes a new one. One sent elsewhere the host names.
    const known = drafts.some((draft) => draft.id === box.id)
      || (entry.thread?.requests.some((request) => request.id === box.id) ?? false);
    const id = box.id !== null && known ? box.id : null;
    // Sent already with other words: the box stays, so nothing that leaves it goes on.
    let kept = false;
    return this.run(
      space,
      panel,
      async (current) => {
        const stored = await port.savePanelDraft(
          space.hostId,
          { space: space.path, panel, text, ...(id === null ? { anchor: box.anchor, key: box.key } : { id }) },
          expected,
        );
        // A panel removed meanwhile takes the send with it, and a new one's box is another.
        if (stored.differs || send === undefined || !current()) return stored;
        // Stored: from here the box edits that draft, whatever becomes of the send.
        this.change(space, panel, (now) => (now.comment === null ? {} : { comment: { ...now.comment, id: stored.id } }));
        await port.actOnPanelThread(space.hostId, space.path, panel, {
          type: 'send_drafts',
          drafts: (send.ids ?? [stored.id]).flatMap((each) => {
            const anchor = each === stored.id ? box.anchor : drafts.find((draft) => draft.id === each)?.anchor;
            return anchor === undefined ? [] : [{ id: each, place: this.placeOfDraft(key, anchor) }];
          }),
          ...(send.terminal === null ? {} : { terminal: send.terminal }),
        }, expected);
        return stored;
      },
      (now, result) => {
        kept = (result as StoredThreadEntry).differs;
        if (!kept || now.comment === null) return commentDone(now);
        // The words stay, as a new comment of their own.
        return { comment: { ...now.comment, id: null, key: newKey(), opened: undefined }, error: ALREADY_SENT };
      },
    ).then((took) => took && !kept);
  }

  sendDrafts(
    space: SpaceKey, panel: string, ids: readonly DecimalU64[], terminal: TermId | null, expected: ActionSession,
  ): Promise<boolean> {
    const entry = this.entry(space, panel);
    const box = entry.comment;
    // The words sent are the ones the user sees: a draft edited in the box is stored first.
    if (box !== null && box.id !== null && ids.includes(box.id)) {
      const text = entry.drafts[COMMENT_TARGET] ?? '';
      if (text !== box.opened) {
        const long = new TextEncoder().encode(text).length > REQUEST_MAX_BYTES;
        if (text.trim() === '' || long) {
          this.change(space, panel, () => ({ error: long ? NOT_SAVED_LONG : EMPTY_EDIT }));
          return Promise.resolve(false);
        }
        return this.saveComment(space, panel, expected, { terminal, ids });
      }
    }
    const drafts = entry.thread?.drafts ?? [];
    const key = keyOf(space, panel);
    return this.act(space, panel, {
      type: 'send_drafts',
      drafts: ids.flatMap((id) => {
        const draft = drafts.find((each) => each.id === id);
        return draft === undefined ? [] : [{ id, place: this.placeOfDraft(key, draft.anchor) }];
      }),
      ...(terminal === null ? {} : { terminal }),
    }, expected);
  }

  /** Opens the box for a new request, or with `replyTo` for an answer. `choice` is where it starts. */
  open(space: SpaceKey, panel: string, choice: ThreadChoice, replyTo: DecimalU64 | null = null): void {
    this.change(space, panel, (entry) => ({
      open: true,
      replyTo,
      comment: null,
      choice: entry.choice ?? choice,
      wantsFocus: true,
    }));
  }

  prefill(space: SpaceKey, panel: string, choice: ThreadChoice, text: string): string | null {
    const entry = this.entry(space, panel);
    if (entry.gone || this.dismissed.has(keyOf(space, panel))) return 'The panel is being closed.';
    if (entry.out) return 'A request is being sent.';
    if (entry.open || entry.comment !== null) return 'The request box is open.';
    if (Object.values(entry.drafts).some((draft) => draft !== '')) return 'The request box holds text that was not sent.';
    this.open(space, panel, choice);
    this.change(space, panel, () => ({ drafts: { '': text }, error: null, askKey: null, filledAt: Date.now() }));
    return null;
  }

  close(space: SpaceKey, panel: string): void {
    // Until then the user can still undo that they emptied it, which brings the page's text back.
    this.change(space, panel, (entry) => ({ open: false, wantsFocus: false, ...(entry.drafts[''] ? {} : { filledAt: undefined }) }));
  }

  focused(space: SpaceKey, panel: string): void {
    this.change(space, panel, () => ({ wantsFocus: false }));
  }

  /** Opens the list with its rows in `order`, or closes it. */
  toggle(space: SpaceKey, panel: string, order: readonly DecimalU64[]): void {
    this.change(space, panel, (entry) => (entry.expanded ? { expanded: false } : { expanded: true, order }));
  }

  setDraft(space: SpaceKey, panel: string, draft: string): void {
    this.dismissed.delete(keyOf(space, panel));
    this.change(space, panel, (entry) => {
      const target = draftTarget(entry);
      // A request emptied is over: the same words later are a new one.
      return {
        drafts: { ...entry.drafts, [target]: draft }, error: null, ...(target === '' && draft === '' ? { askKey: null } : {}),
      };
    });
  }

  choose(space: SpaceKey, panel: string, choice: ThreadChoice): void {
    this.change(space, panel, () => ({ choice }));
  }

  chooseRow(space: SpaceKey, panel: string, request: DecimalU64, choice: RowChoice): void {
    this.change(space, panel, (entry) => ({ rows: { ...entry.rows, [request]: choice } }));
  }

  /** Sends the draft; it is cleared only once the host has stored it. Resolves whether it was taken. */
  send(space: SpaceKey, panel: string, terminal: TermId | null, expected: ActionSession): Promise<boolean> {
    const port = this.port;
    if (port === undefined) return Promise.resolve(false);
    const entry = this.entry(space, panel);
    const { replyTo } = entry;
    const target = draftTarget(entry);
    const text = draftOf(entry);
    const worktree = this.worktrees.get(keyOf(space, panel));
    // Kept until the host has the request, so that asking again after a lost reply asks once.
    const key = replyTo === null ? entry.askKey ?? newKey() : undefined;
    if (key !== undefined && !entry.out) this.change(space, panel, () => ({ askKey: key }));
    return this.run(
      space,
      panel,
      () => port.sendPanelRequest(
        space.hostId,
        {
          space: space.path,
          panel,
          text,
          ...(terminal === null ? {} : { terminal }),
          ...(replyTo === null ? { key: key! } : { replyTo }),
          ...(replyTo === null && worktree !== undefined ? { worktree } : {}),
        },
        expected,
      ),
      // A sent answer closes the box; a box since turned to something else stays open.
      (now, result) => {
        const { id, differs } = result as StoredThreadEntry;
        // Asked already with other words: these stay in the box, as a request of their own.
        if (differs) return { askKey: null, error: ASKED_ALREADY };
        // An answer has no key, and leaves the one Ask may be holding.
        const asked = replyTo === null ? { askKey: null, filledAt: undefined } : {};
        const { [target]: _sent, ...drafts } = now.drafts;
        const scrollTo = now.expanded ? id : null;
        return replyTo !== null && now.replyTo === replyTo
          ? { drafts, scrollTo, ...asked, open: false, replyTo: null }
          : { drafts, scrollTo, ...asked };
      },
    );
  }

  act(space: SpaceKey, panel: string, action: ThreadAction, expected: ActionSession): Promise<boolean> {
    const port = this.port;
    if (port === undefined) return Promise.resolve(false);
    return this.run(
      space,
      panel,
      () => port.actOnPanelThread(space.hostId, space.path, panel, action, expected),
      // The box on a draft removed, or sent as it was opened, goes with it.
      (entry) => {
        const box = entry.comment?.id;
        const took = action.type === 'remove' ? action.id === box
          : action.type === 'send_drafts' && action.drafts.some((draft) => draft.id === box);
        return took ? commentDone(entry) : {};
      },
    );
  }

  /**
   * One call at a time for a panel: a second press while it is out does nothing. Resolves whether
   * it was taken for the entry it began from.
   */
  private run(
    space: SpaceKey,
    panel: string,
    call: (current: () => boolean) => Promise<unknown>,
    accepted: (entry: ThreadEntry, stored: unknown) => Partial<ThreadEntry>,
  ): Promise<boolean> {
    if (this.entry(space, panel).out) return Promise.resolve(false);
    this.change(space, panel, () => ({ out: true, error: null }));
    const key = keyOf(space, panel);
    const number = ++this.calls;
    this.calling.set(key, number);
    // Not current: the panel was removed meanwhile, or closed, and its entry is another.
    const current = (): boolean => this.calling.get(key) === number && this.entry(space, panel).out;
    // Asked as the call settles, when the newest call's key is let go.
    const settle = (): boolean => {
      if (this.calling.get(key) !== number) return false;
      this.calling.delete(key);
      return this.entry(space, panel).out;
    };
    return call(current).then(
      (stored) => {
        const settles = settle();
        if (settles) this.change(space, panel, (entry) => ({ ...accepted(entry, stored), out: false }));
        return settles;
      },
      (cause: unknown) => {
        if (settle()) {
          this.change(space, panel, () => ({ out: false, error: cause instanceof Error ? cause.message : String(cause) }));
        }
        return false;
      },
    );
  }

  private change(space: SpaceKey, panel: string, patch: (entry: ThreadEntry) => Partial<ThreadEntry>): void {
    const entry = this.entry(space, panel);
    const next = { ...entry, ...patch(entry) };
    this.write(keyOf(space, panel), { ...next, ...stillWanted(next, next.thread) });
  }

  private write(key: string, entry: ThreadEntry): void {
    this.entries.set(key, entry);
    for (const listener of [...this.listeners]) listener();
  }
}

/**
 * Without the picks of requests gone, the drafts of finished ones, which take no answer any more,
 * and the empty drafts of questions not asked now. An unfinished request's typed text stays: the
 * agent may ask again.
 */
function stillWanted(entry: ThreadEntry, thread: PanelThread | null): Partial<ThreadEntry> {
  // A thread that went is for the panel's removal to deal with.
  if (thread === null) return {};
  const ids = new Set<string>(thread.requests.map((request) => request.id));
  const waiting = new Set<string>(
    thread.requests.filter((request) => request.phase === 'waiting').map((request) => request.id),
  );
  const unfinished = new Set<string>(thread.requests.filter(isUnfinished).map((request) => request.id));
  // The box keeps what it shows, and says the question was answered. So does a send that is out:
  // it may be refused.
  const shown = entry.open || entry.out ? entry.replyTo : null;
  return {
    rows: Object.fromEntries(Object.entries(entry.rows).filter(([id]) => ids.has(id))),
    drafts: Object.fromEntries(Object.entries(entry.drafts)
      .filter(([target, draft]) => target === '' || target === COMMENT_TARGET || target === shown || waiting.has(target)
        || (draft !== '' && unfinished.has(target)))),
  };
}

type IdleSince = Map<string, { turn: DecimalU64; since: number }>;

/** By backend instance too: a restarted one may give a terminal's ID, and turn, to another. */
const idleKey = (hostId: string, instance: string | null, terminal: TermId): string =>
  `${hostId}\n${instance}\n${terminal}`;

/** Notes when each agent was first seen idle or done, over every host the snapshot lists. */
function noteIdle(idle: IdleSince, snapshot: HostsSnapshot): void {
  const listedNow = new Set<string>();
  for (const host of snapshot.hosts) {
    if (host.hostId === null) continue;
    for (const listed of host.spaces) {
      for (const terminal of listed.terminals) {
        const key = idleKey(host.hostId, host.backend?.instance ?? null, terminal.id);
        listedNow.add(key);
        const agent = terminal.agent;
        if (agent === null || (agent.state !== 'idle' && agent.state !== 'done')) idle.delete(key);
        else if (idle.get(key)?.turn !== agent.turn) idle.set(key, { turn: agent.turn, since: Date.now() });
      }
    }
  }
  for (const key of idle.keys()) if (!listedNow.has(key)) idle.delete(key);
}

type StartsSeen = Map<string, { stamp: string; at: number }>;

/** Notes when each item's Start was seen to change, so that no host's clock is compared with this one's. */
function noteStarts(starts: StartsSeen, snapshot: HostsSnapshot): void {
  const listedNow = new Set<string>();
  for (const { hostId, tracker = [] } of snapshot.hosts) {
    for (const item of tracker) {
      if (item.start === null) continue;
      const key = `${hostId}\n${item.id}`;
      const stamp = item.start.requests.map((request) => `${request.id} ${request.updatedMs}`).join();
      listedNow.add(key);
      if (starts.get(key)?.stamp !== stamp) starts.set(key, { stamp, at: Date.now() });
    }
  }
  for (const key of starts.keys()) if (!listedNow.has(key)) starts.delete(key);
}

const takesPrompts = (terminal: TerminalSummary): boolean =>
  terminal.agent !== null && terminal.state !== 'exited' && terminal.promptRefusal === null;

export function usePanelThreads(
  port: PanelPort | undefined,
  snapshot: HostsSnapshot | null,
  lastAgents: LastAgents,
): AppThreads | undefined {
  const [store] = useState(() => new ThreadStore(port));
  const [idle] = useState<IdleSince>(() => new Map());
  const [starts] = useState<StartsSeen>(() => new Map());

  useEffect(() => {
    if (port === undefined) return;
    let stop: (() => void) | null = null;
    let ended = false;
    port.onPanelsEvent((event) => {
      if (!ended) store.receive(event);
    }).then(
      (unsubscribe) => {
        if (ended) unsubscribe();
        else stop = unsubscribe;
      },
      (cause: unknown) => console.error('could not listen for panel threads', cause),
    );
    return () => {
      ended = true;
      stop?.();
      store.stop();
    };
  }, [port, store]);

  // The same one while only the agent used last changes: the Tracker draws its every row again for a new one.
  const idleSince = useCallback<ItemIdleSince>((host, terminal, item) => {
    const since = idle.get(idleKey(host.hostId ?? '', host.backend?.instance ?? null, terminal))?.since;
    return since === undefined ? undefined : Math.max(since, starts.get(`${host.hostId}\n${item.id}`)?.at ?? 0);
  }, [idle, starts]);

  return useMemo(() => {
    if (port === undefined) return undefined;
    if (snapshot !== null) {
      noteIdle(idle, snapshot);
      noteStarts(starts, snapshot);
    }
    return {
      store,
      idleSince,
      space(space: SpaceKey): ThreadSpace {
        const host = snapshot?.hosts.find((candidate) => candidate.hostId === space.hostId);
        const terminals = host?.spaces.find((candidate) => sameSpace(candidate.key, space))?.terminals ?? [];
        return {
          terminals: terminals.map((terminal) => {
            const since = idle.get(idleKey(space.hostId, host?.backend?.instance ?? null, terminal.id))?.since;
            return since === undefined ? terminal : { ...terminal, idleSinceMs: since };
          }),
          agents: terminals.filter(takesPrompts).map(({ id, name }) => ({ id, name })),
          session: host === undefined ? null : actionSessionOf(host),
          instance: host?.backend?.instance ?? null,
          lastAgent: host === undefined ? null : (currentLastAgent(lastAgents, space, host)?.terminal.id ?? null),
        };
      },
    };
  }, [idle, idleSince, lastAgents, port, snapshot, starts, store]);
}
