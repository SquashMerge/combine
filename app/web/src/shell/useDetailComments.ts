/**
 * Comments made on a diff in a detail popup (#382). There is no panel behind them, so the app keeps
 * them itself, by host, space and what the diff is of: neither a tab nor the popup ending drops
 * one. Only Delete, Discard and a send that arrived take a comment away.
 *
 * It is a store the drawn parts subscribe to, so that a keystroke in the box redraws no diff.
 */
import { useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { PromptPort } from '../ipc/port';
import { commentPrompt, PROMPT_MAX_BYTES, utf8Bytes } from '../model/commentPrompt';
import type { DecimalU64 } from '../model/ids';
import {
  ADDRESS_TEXT, type CommentPlace, type DiffAnchor, type DiffSubject, linesFixed, linesLabel, pathTooLong, type PickedBy, REQUEST_MAX_BYTES,
  sameLines, type ThreadChoice, type ThreadSpace,
} from '../model/panelThreads';
import type { SpaceKey } from '../model/space';
import { TerminalActionError } from '../model/terminalActions';
import { picked, startingChoice } from '../panels/RequestThread';
import {
  type CardAction, type DiffCard, type DiffComments, type DrawnDiff, type GoTo, type Picking, placeInList,
} from '../renderers/view/diffComments';
import { draftPlace, sameDiff, type ShellThreads } from './usePanelThreads';

export interface DetailDraft {
  id: DecimalU64;
  anchor: DiffAnchor;
  text: string;
}

/** The box, on a new comment or with `id` on that draft. */
export interface DetailBox {
  anchor: DiffAnchor;
  id: DecimalU64 | null;
  by: PickedBy;
  text: string;
  /** The words a new one opened with, if any: left as they are, nobody wrote them. */
  opened?: string;
}

/** The comments on one diff. */
export interface DetailEntry {
  drafts: readonly DetailDraft[];
  box: DetailBox | null;
  /** The user has just opened the box: it takes the focus once. */
  wantsFocus: boolean;
  /** The list is open. */
  expanded: boolean;
  /** The comment to bring into view in it. */
  scrollTo: DecimalU64 | null;
  choice: ThreadChoice | null;
  /** A send is out: nothing changes until its outcome. */
  out: boolean;
  /** Set while the comments may have been sent already: what the user is told before sending again. */
  unsure: string | null;
  /** What came of the last send. */
  said: { text: string; refused: boolean } | null;
  /** Counts the diffs drawn, for where the comments are in them. */
  drawn: number;
}

const EMPTY: DetailEntry = {
  drafts: [], box: null, wantsFocus: false, expanded: false, scrollTo: null, choice: null, out: false, unsure: null,
  said: null, drawn: 0,
};

/** Codes that say the host typed nothing. */
const REFUSED = new Set(['unknown_terminal', 'invalid_request', 'not_supported', 'no_agent_status', 'terminal_busy', 'remote_terminal']);

export const countOf = (count: number): string => `${count} ${count === 1 ? 'comment' : 'comments'}`;

export const countUnsent = (count: number): string => `${count} unsent ${count === 1 ? 'comment' : 'comments'}`;

/** The drafts with the box's text as one. An empty one adds nothing, or leaves its draft as it was. */
function withBox({ drafts, box }: DetailEntry, id: DecimalU64): readonly DetailDraft[] {
  if (box === null || box.text.trim() === '') return drafts;
  return box.id === null ? [...drafts, { id, anchor: box.anchor, text: box.text }]
    : drafts.map((draft) => (draft.id === box.id && draft.text !== box.text ? { ...draft, text: box.text } : draft));
}

const NEXT = '0' as DecimalU64;
/** What leaving the box would keep: of a new comment only words the user wrote. */
const written = (entry: DetailEntry, id: DecimalU64): readonly DetailDraft[] =>
  (entry.box?.id === null && entry.box.text === entry.box.opened ? entry.drafts : withBox(entry, id));

/** The comments not sent, with the box's own if the user wrote it. */
export const unsent = (entry: DetailEntry): number => written(entry, NEXT).length;

/** What a press of Send would do now. */
export interface SendPlan {
  count: number;
  agent: { id: ThreadSpace['agents'][number]['id']; name: string } | undefined;
  message: string;
  ids: ReadonlySet<DecimalU64>;
  /** Why the message can't be sent, whoever it is for. */
  problem: string | null;
}

/** A diff's comments, by where they were made. */
export interface DetailKey {
  space: SpaceKey;
  subject: DiffSubject;
}

const keyOf = ({ space, subject }: DetailKey): string => JSON.stringify([space.hostId, space.path, subject.id]);

export class DetailCommentStore {
  private readonly entries = new Map<string, { key: DetailKey; entry: DetailEntry }>();
  private readonly listeners = new Set<() => void>();
  /** How many popups show each diff. */
  private readonly popups = new Map<string, number>();
  private readonly diffs = new Map<string, DrawnDiff>();
  /** The files of the diff drawn last, whose order the comments keep once it is gone. */
  private readonly files = new Map<string, readonly string[]>();
  private readonly places = new WeakMap<DiffAnchor, { diff: DrawnDiff; place: CommentPlace }>();
  private readonly reaches = new Map<string, GoTo>();
  private made = 0;

  constructor(private readonly port: PromptPort) {}

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  entry(key: DetailKey): DetailEntry {
    return this.entries.get(keyOf(key))?.entry ?? EMPTY;
  }

  private change(key: DetailKey, next: (entry: DetailEntry) => Partial<DetailEntry>): void {
    const id = keyOf(key);
    const before = this.entry(key);
    const entry = { ...before, ...next(before) };
    // With the last comment goes the doubt about it.
    if (entry.drafts.length === 0) entry.unsure = null;
    if (entry.drafts.length === 0 && entry.box === null && !this.popups.has(id)) {
      this.entries.delete(id);
      if (!this.diffs.has(id)) this.files.delete(id);
    } else this.entries.set(id, { key, entry });
    for (const listener of this.listeners) listener();
  }

  /** The diffs of the space with comments that no popup shows, in one text. */
  leftIn({ hostId, path }: SpaceKey): string {
    return JSON.stringify([...this.entries].flatMap(([id, { key, entry }]) => (
      key.space.hostId === hostId && key.space.path === path && !this.popups.has(id) && entry.drafts.length > 0
        ? [key.subject] : [])));
  }

  /** Of every space, with what is in a box and what is being sent. */
  unsentInAll = (): number => [...this.entries.values()].reduce((sum, { entry }) => sum + unsent(entry), 0);

  unsureInAll = (): boolean => [...this.entries.values()].some(({ entry }) => entry.unsure !== null);

  /** A popup shows this diff's comments until the returned call, which makes a draft of the box's text. */
  show(key: DetailKey): () => void {
    const id = keyOf(key);
    this.popups.set(id, (this.popups.get(id) ?? 0) + 1);
    this.change(key, () => ({}));
    return () => {
      const left = this.popups.get(id)! - 1;
      if (left > 0) this.popups.set(id, left);
      else this.popups.delete(id);
      this.leave(key);
      this.change(key, () => ({ expanded: false, scrollTo: null }));
    };
  }

  report(key: DetailKey, drawn: DrawnDiff | null): void {
    const id = keyOf(key);
    const before = this.diffs.get(id);
    if (drawn === null) this.diffs.delete(id);
    else {
      if (before !== undefined && sameDiff(before, drawn)) return;
      this.diffs.set(id, drawn);
      this.files.set(id, [...drawn.files].map(({ path }) => path ?? ''));
    }
    this.change(key, ({ drawn: count }) => ({ drawn: count + 1 }));
  }

  /** Where the lines are in the diff drawn now, or `null` while none is. */
  place(key: DetailKey, anchor: DiffAnchor): CommentPlace | null {
    const diff = this.diffs.get(keyOf(key));
    if (diff === undefined) return null;
    const known = this.places.get(anchor);
    if (known?.diff === diff) return known.place;
    const place = placeInList(anchor, diff);
    this.places.set(anchor, { diff, place });
    return place;
  }

  reach(key: DetailKey, go: GoTo): () => void {
    const id = keyOf(key);
    this.reaches.set(id, go);
    return () => {
      if (this.reaches.get(id) === go) this.reaches.delete(id);
    };
  }

  goTo(key: DetailKey, anchor: DiffAnchor, to?: 'thread'): void {
    this.reaches.get(keyOf(key))?.(anchor, to);
  }

  /** In the order of the diff. */
  sorted<T extends Pick<DetailDraft, 'id' | 'anchor'>>(key: DetailKey, drafts: readonly T[]): T[] {
    const files = this.files.get(keyOf(key)) ?? [];
    const file = ({ anchor }: T): number => {
      const at = files.indexOf(anchor.path);
      return at === -1 ? files.length : at;
    };
    return [...drafts].sort((a, b) => file(a) - file(b) || a.anchor.start - b.anchor.start || Number(a.id) - Number(b.id));
  }

  /** The box goes to lines just picked, a new one with `text`. Its text on other lines becomes a draft first. */
  pick(key: DetailKey, anchor: DiffAnchor, by: PickedBy, extended: boolean, choice: ThreadChoice, text = ''): void {
    const { box, out } = this.entry(key);
    if (out) return;
    // Lines made longer or shorter are the same comment, and so is the same pick again.
    if (box !== null && ((extended && !linesFixed(box)) || sameLines(box.anchor, anchor))) {
      this.change(key, () => ({ box: box.id === null ? { ...box, anchor, by } : { ...box, by }, wantsFocus: true }));
      return;
    }
    this.leave(key);
    this.open(key, { anchor, id: null, by, text, ...(text === '' ? {} : { opened: text }) }, choice);
  }

  edit(key: DetailKey, id: DecimalU64, choice: ThreadChoice): void {
    const { box, out, drafts } = this.entry(key);
    const draft = drafts.find((each) => each.id === id);
    if (out || draft === undefined) return;
    if (box?.id === id) {
      this.change(key, () => ({ wantsFocus: true }));
      return;
    }
    this.leave(key);
    this.open(key, { anchor: draft.anchor, id, by: 'pointer', text: draft.text }, choice);
  }

  private open(key: DetailKey, box: DetailBox, choice: ThreadChoice): void {
    this.change(key, (entry) => ({
      box, wantsFocus: true, choice: entry.choice ?? choice, said: box.id === null ? null : entry.said,
    }));
  }

  write(key: DetailKey, text: string): void {
    this.change(key, ({ box }) => (box === null ? {} : { box: { ...box, text } }));
  }

  /** Closes the box. Its text is kept as a draft, however long, but not one still as the box opened with it. */
  leave(key: DetailKey): void {
    this.done(key, written);
  }

  /** Makes the box's text a draft as it is. */
  add(key: DetailKey): void {
    this.done(key, withBox);
  }

  private done(key: DetailKey, keep: typeof withBox): void {
    if (this.entry(key).box === null) return;
    this.change(key, (entry) => ({ drafts: keep(entry, String(this.made += 1) as DecimalU64), box: null, wantsFocus: false }));
  }

  focused(key: DetailKey): void {
    this.change(key, () => ({ wantsFocus: false }));
  }

  choose(key: DetailKey, choice: ThreadChoice): void {
    this.change(key, () => ({ choice }));
  }

  toggle(key: DetailKey): void {
    this.change(key, ({ expanded }) => ({ expanded: !expanded }));
  }

  showRow(key: DetailKey, id: DecimalU64): void {
    this.change(key, () => ({ expanded: true, scrollTo: id }));
  }

  scrolled(key: DetailKey): void {
    this.change(key, () => ({ scrollTo: null }));
  }

  remove(key: DetailKey, id: DecimalU64): void {
    if (this.entry(key).out) return;
    this.change(key, ({ drafts, box }) => ({
      drafts: drafts.filter((draft) => draft.id !== id), box: box?.id === id ? null : box,
    }));
  }

  discard(key: DetailKey): void {
    if (this.entry(key).out) return;
    this.change(key, () => ({ drafts: [], box: null }));
  }

  /** What Send would send now, with the places looked up now. */
  plan(key: DetailKey, space: ThreadSpace): SendPlan {
    const entry = this.entry(key);
    const drafts = this.sorted(key, withBox(entry, String(this.made + 1) as DecimalU64));
    // No thread is behind a popup, so no program is known to have taken a bound agent's place.
    const terminal = picked(entry.choice, space, null);
    const diff = this.diffs.get(keyOf(key));
    const app = space.terminals.find(({ id }) => id === terminal)?.agent?.app ?? null;
    const message = commentPrompt(key.subject.label, drafts.map(({ anchor, text }) => {
      const place = draftPlace(anchor, diff);
      return { text, anchor: place.type === 'at' ? { ...anchor, ...place, type: 'diff' } : { ...anchor, lost: place.type === 'lost' } };
    }), app);
    const long = drafts.find(({ text }) => utf8Bytes(text) > REQUEST_MAX_BYTES);
    const bytes = utf8Bytes(message);
    return {
      count: drafts.length,
      agent: space.agents.find(({ id }) => id === terminal),
      message,
      ids: new Set(drafts.map(({ id }) => id)),
      problem: long !== undefined ? `The comment on ${linesLabel(long.anchor)} is too long: at most ${REQUEST_MAX_BYTES} bytes.`
        : bytes <= PROMPT_MAX_BYTES ? null
        : `Too long for one message (${Math.ceil(bytes / 1024)} of ${PROMPT_MAX_BYTES / 1024} KB). Shorten or delete some.`,
    };
  }

  /** Sends all the comments in one message. Nothing else ever sends one, nor sends it again. */
  async send(key: DetailKey, space: ThreadSpace): Promise<void> {
    const { out } = this.entry(key);
    const { agent, message, ids, count, problem } = this.plan(key, space);
    if (out || agent === undefined || space.session === null || problem !== null || count === 0) return;
    this.add(key);
    this.change(key, () => ({ out: true, said: null }));
    const done = (next: Partial<DetailEntry>) => this.change(key, () => ({ out: false, ...next }));
    const refused = (text: string) => done({ said: { text, refused: true } });
    const unsure = (text: string) => done({ unsure: text });
    try {
      switch (await this.port.sendPrompt(key.space.hostId, agent.id, message, space.session)) {
        case 'sent':
          this.change(key, ({ drafts }) => ({
            out: false, unsure: null, drafts: drafts.filter(({ id }) => !ids.has(id)),
            said: { text: `Sent ${countOf(count)} to ${agent.name}. The answer comes in its terminal.`, refused: false },
          }));
          return;
        case 'held':
          refused(`${agent.name} is waiting for an answer in its terminal. Nothing was sent.`);
          return;
        case 'unsubmitted':
          unsure(`The comments are typed in ${agent.name}'s terminal but not submitted. Press Enter there, then discard them here.`);
      }
    } catch (cause) {
      if (cause instanceof TerminalActionError && REFUSED.has(cause.code ?? '')) refused(`Not sent: ${cause.message}`);
      else unsure(`They may have arrived. Check ${agent.name}'s terminal before you send again.`);
    }
  }
}

/** The comments of all popups, and the agents they can go to. */
export interface DetailCommentsOffer {
  store: DetailCommentStore;
  space: (space: SpaceKey) => ThreadSpace;
}

export function useDetailComments(port: PromptPort | undefined, threads: ShellThreads | undefined): DetailCommentsOffer | undefined {
  const [store] = useState(() => (port === undefined ? undefined : new DetailCommentStore(port)));
  const space = threads?.space;
  return useMemo(() => (store === undefined || space === undefined ? undefined : { store, space }), [space, store]);
}

const nothing = (): (() => void) => () => {};

/** Part of a diff's entry, redrawing the caller when that part changes. */
export function useDetailEntry<T>(offer: DetailCommentsOffer | undefined, key: DetailKey | null, read: (entry: DetailEntry) => T): T {
  return useSyncExternalStore(offer?.store.subscribe ?? nothing, () => read(offer === undefined || key === null ? EMPTY : offer.store.entry(key)));
}

const cards = new WeakMap<DetailDraft, [DiffCard, DiffCard]>();
/** The same object for as long as the draft is, so that only a changed comment is drawn again. */
function cardOf(draft: DetailDraft, unsure: boolean): DiffCard {
  let both = cards.get(draft);
  if (both === undefined) {
    const card: DiffCard = {
      ...draft, label: 'Not sent', said: null, note: null, finished: false, waiting: false,
      buttons: [{ action: 'edit', label: 'Edit' }, { action: 'remove', label: 'Delete' }],
    };
    cards.set(draft, both = [card, { ...card, label: 'May have been sent' }]);
  }
  return both[Number(unsure)]!;
}

/** What lets the popup's diff be commented on. `onTouch` is told of a pick and of a card's button. */
export function useDetailDiff(offer: DetailCommentsOffer | undefined, key: DetailKey | null, onTouch: () => void): DiffComments | undefined {
  const drafts = useDetailEntry(offer, key, (entry) => entry.drafts);
  const anchor = useDetailEntry(offer, key, ({ box }) => box?.anchor);
  const fixed = useDetailEntry(offer, key, ({ box }) => linesFixed(box));
  const out = useDetailEntry(offer, key, (entry) => entry.out);
  const unsure = useDetailEntry(offer, key, (entry) => entry.unsure !== null);
  // Read as lines are picked, so that a new agent or session redraws no diff.
  const latest = useRef(offer);
  latest.current = offer;
  const touch = useRef(onTouch);
  touch.current = onTouch;
  const store = offer?.store;
  const does = useMemo(() => {
    if (store === undefined || key === null) return undefined;
    const start = () => startingChoice(null, latest.current!.space(key.space));
    return {
      pick: (lines: DiffAnchor, how: Picking) => {
        touch.current();
        store.pick(key, lines, how.by, how.extended, start());
      },
      address: (lines: DiffAnchor, by: Picking['by']) => {
        touch.current();
        store.pick(key, lines, by, false, start(), ADDRESS_TEXT);
      },
      report: (drawn: DrawnDiff | null) => store.report(key, drawn),
      reach: (go: GoTo) => store.reach(key, go),
      act: (id: DecimalU64, action: CardAction) => {
        touch.current();
        if (action === 'edit') store.edit(key, id, start());
        else if (action === 'remove') store.remove(key, id);
        else if (action === 'show') store.showRow(key, id);
      },
    };
  }, [key, store]);
  return useMemo((): DiffComments | undefined => (does === undefined || key === null ? undefined : {
    ...does,
    subject: key.subject,
    picked: anchor === undefined ? null : { anchor, fixed },
    pick: out ? undefined : does.pick,
    address: does.address,
    cards: drafts.map((draft) => cardOf(draft, unsure)),
    cardsOff: out,
  }), [anchor, does, drafts, fixed, key, out, unsure]);
}

/** Whether the box takes no text, since the file's path is too long to quote. */
export const unquotable = (box: DetailBox): boolean => pathTooLong(box.anchor.path);
