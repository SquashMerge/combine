/**
 * Comments made in a detail popup, on its diff (#382) and on the texts of its record (#515). There is no
 * panel behind them, so the app keeps them itself, by host, space and what the popup shows: neither a tab
 * nor the popup ending drops one. Only Delete, Discard and a send that arrived take a comment away.
 *
 * It is a store the drawn parts subscribe to, so that a keystroke in the box redraws no diff or text.
 */
import { useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { PromptPort } from '../ipc/port';
import { PROMPT_MAX_BYTES, utf8Bytes } from '../model/commentPrompt';
import type { DecimalU64, HostId } from '../model/ids';
import {
  ADDRESS_TEXT, type CommentPlace, type DiffAnchor, type DiffSubject, linesFixed, linesLabel, type PassageAnchor, type PickedBy,
  type PopupAnchor, REQUEST_MAX_BYTES, sameAnchor, type ThreadChoice, type ThreadSpace,
} from '../model/panelThreads';
import { popupPrompt } from '../model/popupPrompt';
import type { SpaceKey } from '../model/space';
import { TerminalActionError, typedNothing } from '../model/terminalActions';
import type { Drawing as DrawnTexts } from '../panels/drawing';
import { picked, startingChoice } from '../panels/RequestThread';
import type { DrawnAnchor, TextComments } from '../panels/usePassageComments';
import {
  type CardAction, type CommentCard, type DiffComments, type DrawnDiff, type GoTo, type Picking, placeInList,
} from '../renderers/view/diffComments';
import { draftPlace, type Drawing, recordDrawing, sameDiff, type ShellThreads } from './usePanelThreads';

export interface DetailDraft {
  id: DecimalU64;
  anchor: PopupAnchor;
  text: string;
}

/** The box, on a new comment or with `id` on that draft. */
export interface DetailBox {
  anchor: PopupAnchor;
  id: DecimalU64 | null;
  by: PickedBy;
  text: string;
  /** The words a new one opened with, if any: left as they are, nobody wrote them. */
  opened?: string;
}

/** The comments on what one popup shows. */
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
  /** Counts what was drawn, for where the comments are in it. */
  drawn: number;
}

const EMPTY: DetailEntry = {
  drafts: [], box: null, wantsFocus: false, expanded: false, scrollTo: null, choice: null, out: false, unsure: null,
  said: null, drawn: 0,
};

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

/** Comments, by where they were made: `subject` is what the popup shows. */
export interface DetailKey {
  space: SpaceKey;
  subject: DiffSubject;
}

const keyOf = ({ space, subject }: DetailKey): string => JSON.stringify([space.hostId, space.path, subject.id]);

export class DetailCommentStore {
  private readonly entries = new Map<string, { key: DetailKey; entry: DetailEntry }>();
  private readonly listeners = new Set<() => void>();
  /** How many popups show each subject. */
  private readonly popups = new Map<string, number>();
  private readonly diffs = new Map<string, DrawnDiff>();
  /** The files of the diff drawn last, whose order the comments keep once it is gone. */
  private readonly files = new Map<string, readonly string[]>();
  private readonly texts = new Map<string, Drawing>();
  /** The texts drawn last, whose order the comments keep too. */
  private readonly lastTexts = new Map<string, Drawing>();
  private readonly places = new WeakMap<DiffAnchor, { diff: DrawnDiff; place: CommentPlace }>();
  private readonly reaches = new Map<string, GoTo>();
  private readonly textReaches = new Map<string, (anchor: PassageAnchor) => void>();
  /** Where the user goes once another tab has drawn it. */
  private going: { id: string; go: () => void } | null = null;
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
      if (!this.texts.has(id)) this.lastTexts.delete(id);
    } else this.entries.set(id, { key, entry });
    for (const listener of this.listeners) listener();
  }

  /** The subjects of the space with comments that no popup shows, in one text. */
  leftIn({ hostId, path }: SpaceKey): string {
    return JSON.stringify([...this.entries].flatMap(([id, { key, entry }]) => (
      key.space.hostId === hostId && key.space.path === path && !this.popups.has(id) && entry.drafts.length > 0
        ? [key.subject] : [])));
  }

  /** Of every space, with what is in a box and what is being sent. */
  unsentInAll = (): number => [...this.entries.values()].reduce((sum, { entry }) => sum + unsent(entry), 0);

  /** As `unsentInAll`, of the spaces on these hosts. */
  unsentOn(hosts: readonly HostId[]): number {
    return [...this.entries.values()].reduce((sum, { key, entry }) => sum + (hosts.includes(key.space.hostId) ? unsent(entry) : 0), 0);
  }

  unsureInAll = (): boolean => [...this.entries.values()].some(({ entry }) => entry.unsure !== null);

  /** A popup shows these comments until the returned call, which makes a draft of the box's text. */
  show(key: DetailKey): () => void {
    const id = keyOf(key);
    this.popups.set(id, (this.popups.get(id) ?? 0) + 1);
    this.change(key, () => ({}));
    return () => {
      const left = this.popups.get(id)! - 1;
      if (left > 0) this.popups.set(id, left);
      else this.popups.delete(id);
      this.stay(key);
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
    this.arrive(id);
  }

  /** The same of the record's texts. `name` is another one for each drawing of them. */
  reportTexts(key: DetailKey, name: string, drawn: DrawnTexts['drawn']): void {
    const id = keyOf(key);
    if (drawn?.type !== 'texts') {
      if (!this.texts.delete(id)) return;
    } else {
      if (this.texts.get(id)?.key === name) return;
      const drawing = recordDrawing(drawn, name);
      this.texts.set(id, drawing);
      this.lastTexts.set(id, drawing);
    }
    this.change(key, ({ drawn: count }) => ({ drawn: count + 1 }));
    this.arrive(id);
  }

  /** Where the lines or the words are in what is drawn now, or `null` while that has none of their kind. */
  place(key: DetailKey, anchor: PopupAnchor): CommentPlace | null {
    if (anchor.type === 'passage') return this.texts.get(keyOf(key))?.place(anchor) ?? null;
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
    this.arrive(id);
    return () => {
      if (this.reaches.get(id) === go) this.reaches.delete(id);
    };
  }

  reachText(key: DetailKey, go: (anchor: PassageAnchor) => void): () => void {
    const id = keyOf(key);
    this.textReaches.set(id, go);
    this.arrive(id);
    return () => {
      if (this.textReaches.get(id) === go) this.textReaches.delete(id);
    };
  }

  /** Goes there now, or once the tab that draws it has. */
  goTo(key: DetailKey, anchor: PopupAnchor, to?: 'thread'): void {
    const id = keyOf(key);
    this.going = {
      id,
      go: () => {
        if (this.place(key, anchor) === null) return;
        const reach = anchor.type === 'passage' ? this.textReaches.get(id) : this.reaches.get(id);
        if (reach === undefined) return;
        this.going = null;
        if (anchor.type === 'passage') this.textReaches.get(id)!(anchor);
        else this.reaches.get(id)!(anchor, to);
      },
    };
    this.going.go();
  }

  /** The user went elsewhere meanwhile. */
  stay(key: DetailKey): void {
    if (this.going?.id === keyOf(key)) this.going = null;
  }

  /** What was just drawn is on its way into the page, and can only be scrolled to there. */
  private arrive(id: string): void {
    const { going } = this;
    if (going?.id === id) setTimeout(() => { if (this.going === going) going.go(); }, 0);
  }

  /** Those on the texts in their order, then those on the diff in its own. */
  sorted<T extends Pick<DetailDraft, 'id' | 'anchor'>>(key: DetailKey, drafts: readonly T[]): T[] {
    const files = this.files.get(keyOf(key)) ?? [];
    const texts = this.lastTexts.get(keyOf(key));
    const rank = ({ anchor }: T): [group: number, start: number] => {
      if (anchor.type === 'passage') return [-1, texts?.rank(anchor) ?? 0];
      const at = files.indexOf(anchor.path);
      return [at === -1 ? files.length : at, anchor.start];
    };
    return drafts.map((draft) => ({ draft, rank: rank(draft) }))
      .sort((a, b) => a.rank[0] - b.rank[0] || a.rank[1] - b.rank[1] || Number(a.draft.id) - Number(b.draft.id))
      .map(({ draft }) => draft);
  }

  /** The box goes to what was just picked, a new one with `text`. Its text on other lines becomes a draft first. */
  pick(key: DetailKey, anchor: PopupAnchor, by: PickedBy, extended: boolean, choice: ThreadChoice, text = ''): void {
    const { box, out } = this.entry(key);
    if (out) return;
    // Lines made longer or shorter are the same comment, and so is the same pick again.
    if (box !== null && ((extended && !linesFixed(box)) || sameAnchor(box.anchor, anchor))) {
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
    const texts = this.texts.get(keyOf(key));
    const app = space.terminals.find(({ id }) => id === terminal)?.agent?.app ?? null;
    const message = popupPrompt(key.subject.label, drafts.map(({ anchor, text }) => {
      if (anchor.type === 'passage') {
        const place = texts?.draftPlace(anchor);
        return { text, anchor: { ...anchor, ...(place?.type === 'at' ? { start: place.start, end: place.end } : {}), lost: place?.type === 'lost' } };
      }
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
          unsure(`Typed into ${agent.name}, but no start was seen. They may still have arrived: look at its terminal before you send again.`);
      }
    } catch (cause) {
      if (cause instanceof TerminalActionError && typedNothing(cause)) refused(`Not sent: ${cause.message}`);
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

/** Part of an entry, redrawing the caller when that part changes. */
export function useDetailEntry<T>(offer: DetailCommentsOffer | undefined, key: DetailKey | null, read: (entry: DetailEntry) => T): T {
  return useSyncExternalStore(offer?.store.subscribe ?? nothing, () => read(offer === undefined || key === null ? EMPTY : offer.store.entry(key)));
}

const cards = new WeakMap<DetailDraft, [CommentCard, CommentCard]>();
/** The same object for as long as the draft is, so that only a changed comment is drawn again. */
function cardOf<A extends PopupAnchor>(draft: DetailDraft & { anchor: A }, unsure: boolean): CommentCard<A> {
  let both = cards.get(draft);
  if (both === undefined) {
    const card: CommentCard = {
      ...draft, label: 'Not sent', said: null, note: null, finished: false, waiting: false,
      buttons: [{ action: 'edit', label: 'Edit' }, { action: 'remove', label: 'Delete' }],
    };
    cards.set(draft, both = [card, { ...card, label: 'May have been sent' }]);
  }
  return both[Number(unsure)]! as CommentCard<A>;
}

const onDiff = (draft: DetailDraft): draft is DetailDraft & { anchor: DiffAnchor } => draft.anchor.type === 'diff';
const onText = (draft: DetailDraft): draft is DetailDraft & { anchor: PassageAnchor } => draft.anchor.type === 'passage';

/** What a popup's diff and its texts can be commented on with. */
export interface PopupComments {
  diff: DiffComments | undefined;
  texts: TextComments | undefined;
}

/** What lets what the popup draws be commented on. `onTouch` is told of a pick and of a card's button. */
export function usePopupComments(offer: DetailCommentsOffer | undefined, key: DetailKey | null, onTouch: () => void): PopupComments {
  const drafts = useDetailEntry(offer, key, (entry) => entry.drafts);
  const anchor = useDetailEntry(offer, key, ({ box }) => box?.anchor);
  const id = useDetailEntry(offer, key, ({ box }) => box?.id ?? null);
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
    const act = (id: DecimalU64, action: CardAction) => {
      touch.current();
      if (action === 'edit') store.edit(key, id, start());
      else if (action === 'remove') store.remove(key, id);
      else if (action === 'show') store.showRow(key, id);
    };
    return {
      diff: {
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
        act,
      },
      texts: {
        pick: (words: DrawnAnchor, by: Picking['by']) => {
          if (words.type !== 'passage') return;
          touch.current();
          store.pick(key, words, by, false, start());
        },
        report: (name: string, drawn: DrawnTexts['drawn']) => store.reportTexts(key, name, drawn),
        reach: (go: (anchor: DrawnAnchor) => void) => store.reachText(key, go),
        act,
      },
    };
  }, [key, store]);
  const diff = useMemo((): DiffComments | undefined => (does === undefined || key === null ? undefined : {
    ...does.diff,
    subject: key.subject,
    picked: anchor?.type === 'diff' ? { anchor, fixed } : null,
    pick: out ? undefined : does.diff.pick,
    cards: drafts.filter(onDiff).map((draft) => cardOf(draft, unsure)),
    cardsOff: out,
  }), [anchor, does, drafts, fixed, key, out, unsure]);
  const texts = useMemo((): TextComments | undefined => (does === undefined ? undefined : {
    ...does.texts,
    picked: anchor?.type === 'passage' ? anchor : null,
    editing: id,
    pick: out ? undefined : does.texts.pick,
    cards: drafts.filter(onText).map((draft) => cardOf(draft, unsure)),
    commented: anchor !== undefined || drafts.length > 0,
    off: out,
  }), [anchor, does, drafts, id, out, unsure]);
  return { diff, texts };
}
