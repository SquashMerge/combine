/**
 * The comments made in a popup, on its diff and on its record's texts: the strip under the popup's tabs, with their list, the box
 * and Send, and the line that keeps them at hand in their space once the popup is gone. Nothing
 * here takes the focus but by the user's own key or click.
 */
import { type KeyboardEvent, useEffect, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { aboutLabel, commentLabel, type DiffSubject, linesLabel, type PopupAnchor, unquotable } from '../model/panelThreads';
import type { SpaceKey } from '../model/space';
import { AgentSelect, composing, picked, Place, RowButton, focusText } from '../panels/RequestThread';
import { focusPicked } from '../renderers/view/diffPick';
import {
  countOf, type DetailBox, type DetailCommentsOffer, type DetailEntry, type DetailKey, unsent, useDetailEntry,
} from './useDetailComments';

const whole = (entry: DetailEntry): DetailEntry => entry;
/** A click this soon after a newer diff moved the list was meant for what was there before. */
const SETTLE_MS = 500;

const never = (): boolean => false;

const lost = (element: Element | null): boolean => element === null || element === document.body;

/** Gives the focus on when what had it inside `root` goes with a draw. */
function useFocusKept(root: { current: Element | null }, next: () => HTMLElement | null | undefined): void {
  const held = root.current?.contains(document.activeElement) === true;
  useLayoutEffect(() => {
    if (held && lost(document.activeElement)) next()?.focus();
  });
}

/** `3 comments aren't sent`, or that they may have been. */
const standing = (count: number, unsure: boolean, on = ''): string =>
  `${countOf(count)}${on} ${unsure ? 'may have been sent already' : count === 1 ? "isn't sent" : "aren't sent"}.`;

interface StripProps {
  offer: DetailCommentsOffer;
  at: DetailKey;
  /** The popup asks its question where this was. */
  hidden?: boolean;
  /** Where the focus goes when nothing is left here. */
  next?: () => HTMLElement | null | undefined;
  /** What opens the popup's tab that draws such places, if it has one. */
  openTab?: (type: PopupAnchor['type']) => (() => void) | undefined;
}

export function CommentStrip({ offer, at, hidden = false, next, openTab }: StripProps) {
  const { store } = offer;
  const entry = useDetailEntry(offer, at, whole);
  const { drafts, box, expanded, out, unsure, said, scrollTo } = entry;
  const root = useRef<HTMLElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const popup = next !== undefined;
  const space = offer.space(at.space);
  const terminal = picked(entry.choice, space, null) ?? undefined;
  // Worked out here for the limits, and again at the press.
  const plan = useMemo(() => store.plan(at, space), [at, entry, space, store]);
  const { count } = plan;
  // A box still as it opened isn't one of them, though Send takes it.
  const written = unsent(entry);
  const rows = store.sorted(at, drafts);

  // A newer diff may move the rows under the pointer. The user's own changes and tabs don't count.
  const places = rows.map(({ anchor }) => store.place(at, anchor));
  const seen = JSON.stringify(places.map((place) => place?.at));
  // Another tab draws other comments, which moves none.
  const drawn = [...new Set(rows.flatMap(({ anchor }, at) => (places[at] == null ? [] : [anchor.type])))].sort().join();
  const before = useRef({ seen, drafts, drawn });
  const movedAt = useRef(-Infinity);
  useLayoutEffect(() => {
    if (drawn !== '' && before.current.drawn === drawn && before.current.seen !== seen && before.current.drafts === drafts) movedAt.current = Date.now();
    before.current = { seen, drafts, drawn };
  }, [drafts, drawn, seen]);
  const justMoved = () => Date.now() - movedAt.current < SETTLE_MS;

  useLayoutEffect(() => {
    if (scrollTo === null) return;
    const row = list.current?.querySelector(`[data-request="${scrollTo}"]`);
    if (list.current !== null && row) list.current.scrollTop += row.getBoundingClientRect().top - list.current.getBoundingClientRect().top;
    store.scrolled(at);
  }, [at, scrollTo, store]);

  // What goes with the focus in it: the box, which came from a line; a row, whose place the next takes.
  const boxBefore = useRef<DetailBox | null>(null);
  const deleted = useRef<number | null>(null);
  useFocusKept(root, () => {
    const from = box === null ? boxBefore.current : null;
    const row = deleted.current;
    const dialog = root.current?.closest('.detail-modal');
    if (from?.anchor.type === 'diff' && dialog && focusPicked(dialog, from.anchor, from.by)) return null;
    const closes = [...list.current?.querySelectorAll<HTMLElement>('.request-close') ?? []];
    return (row === null ? undefined : closes[Math.min(row, closes.length - 1)])
      ?? root.current?.querySelector<HTMLElement>('button[aria-expanded]') ?? next?.();
  });
  useLayoutEffect(() => {
    boxBefore.current = box;
    deleted.current = null;
  });

  const offline = space.session === null ? "The host can't be reached now" : undefined;
  const cantSend = out || offline !== undefined || plan.agent === undefined || plan.problem !== null;
  const says = count > 0 || said !== null || out;
  const full = popup || expanded;
  return (
    <section ref={root} className="detail-comments" data-testid="detail-comments" data-own-keys={box === null ? undefined : 'inside'} aria-label={`Comments on ${at.subject.label || 'this detail'}`}
      hidden={hidden || (!says && box === null)}
      onKeyDown={(event) => {
        // In the popup the dialog's own Escape does this, wherever the focus is.
        if (popup || event.key !== 'Escape' || box === null || composing(event)) return;
        event.preventDefault();
        event.stopPropagation();
        store.leave(at);
      }}>
      {count > 0 && (
        <div className="request-line request-line-wraps">
          <span className="request-summary" role="status" data-testid="detail-comments-state">
            {written === 0 ? '' : !popup ? standing(written, unsure !== null, at.subject.label === '' ? '' : ` on ${at.subject.label}`)
              : `${countOf(written)}${unsure === null ? ' not sent' : ', may have been sent already'}`}
          </span>
          {drafts.length > 0 && (
            <button type="button" aria-label={expanded ? 'Hide comments' : 'Show comments'} aria-expanded={expanded}
              onClick={() => {
                if (!popup) store.leave(at);
                store.toggle(at);
              }}>
              {expanded ? 'Hide' : 'Show'}
            </button>
          )}
          {full && <AgentSelect space={space} value={terminal} none={null} disabled={out} seen={null}
            onChoose={(choice) => store.choose(at, choice)} />}
          {full && (
            <RowButton id="comments:send" blocked={cantSend} title={offline} justMoved={never}
              label={`Send ${unsure === null ? count : 'again'}${plan.agent === undefined ? '' : ` to ${plan.agent.name}`}`}
              onPress={() => void store.send(at, space)} />
          )}
          {!popup && expanded && (
            <RowButton id="comments:discard" label="Discard" blocked={out} justMoved={never} onPress={() => store.discard(at)} />
          )}
        </div>
      )}
      {out && <p className="request-note" role="status">Sending…</p>}
      {full && plan.problem !== null && <p className="request-error" role="status">{plan.problem}</p>}
      {unsure !== null && <p className="request-error" role="status">{unsure}</p>}
      {said !== null && <p className={said.refused ? 'request-error' : 'request-note'} role="status">{said.text}</p>}
      {expanded && rows.length > 0 && (
        <ul ref={list} className="request-list" aria-label="Comments">
          {rows.map(({ id, anchor, text }, index) => (
            <li key={id} className="request-row" data-request={id} data-testid="detail-draft">
              <Place anchor={anchor} place={places[index]!} quoted away={places[index] === null && openTab?.(anchor.type) !== undefined}
                onGo={(to) => {
                  store.goTo(at, anchor, to);
                  if (places[index] === null) openTab?.(anchor.type)?.();
                }} />
              <p className="request-message">{text}</p>
              <div className="request-buttons">
                <RowButton id={`${id}:edit`} label="Edit" blocked={out} justMoved={justMoved}
                  onPress={() => store.edit(at, id, entry.choice ?? { terminal: null, seen: null, instance: null })} />
                <RowButton id={`${id}:delete`} label="Delete" close blocked={out} justMoved={justMoved} onPress={() => {
                  deleted.current = index;
                  store.remove(at, id);
                }} />
              </div>
            </li>
          ))}
        </ul>
      )}
      {box !== null && <Box offer={offer} at={at} box={box} wantsFocus={entry.wantsFocus} />}
    </section>
  );
}

function Box({ offer: { store }, at, box, wantsFocus }: {
  offer: DetailCommentsOffer; at: DetailKey; box: DetailBox; wantsFocus: boolean;
}) {
  const field = useRef<HTMLTextAreaElement>(null);
  // Only after a click or a key: a box drawn again takes no focus.
  useEffect(() => {
    if (!wantsFocus) return;
    if (field.current !== null) focusText(field.current, box);
    store.focused(at);
  }, [at, box, store, wantsFocus]);
  const refused = unquotable(box.anchor);
  const empty = refused || box.text.trim() === '';
  const about = aboutLabel(box.anchor);
  return (
    <div className="request-box">
      <p className="request-place">{linesLabel(box.anchor)}</p>
      {about !== null && <p className="request-about">{about}</p>}
      <textarea ref={field} rows={2} data-testid="detail-comment-text" aria-label={commentLabel(box.anchor)} placeholder="Your comment"
        value={box.text} readOnly={refused} onChange={(event) => store.write(at, event.target.value)}
        onKeyDown={(event: KeyboardEvent<HTMLTextAreaElement>) => {
          if (event.key !== 'Enter' || !(event.metaKey || event.ctrlKey) || composing(event)) return;
          event.preventDefault();
          if (!event.repeat && !empty) store.add(at);
        }} />
      <div className="request-buttons">
        <button type="button" data-testid="detail-comment-save" aria-disabled={empty ? 'true' : undefined} onClick={(event) => {
          if (empty || event.detail > 1) return;
          // WebKit focuses no clicked button. From the field the focus goes on to the lines.
          field.current?.focus();
          store.add(at);
        }}>
          {box.id === null ? 'Add comment' : 'Save'}
        </button>
        {box.id !== null && (
          <button type="button" onClick={(event) => {
            if (event.detail > 1) return;
            field.current?.focus();
            store.remove(at, box.id!);
          }}>
            Delete
          </button>
        )}
      </div>
      {refused && <p className="request-error">This file's path is too long to quote, so it can't be commented on.</p>}
    </div>
  );
}

/** Asked before a popup closes over comments that weren't sent. It takes the strip's place. */
export function CloseQuestion({ count, unsure, onKeep, onDiscard }: {
  count: number; unsure: boolean; onKeep: () => void; onDiscard: () => void;
}) {
  const keep = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => keep.current?.focus(), []);
  return (
    <div className="detail-comments request-line request-line-wraps" role="group" aria-label="Close with unsent comments?" data-testid="detail-close-question" data-own-keys="all">
      <span className="request-summary" role="status">
        {`${standing(count, unsure)} Closing discards ${count === 1 ? 'it' : 'them'}.`}
      </span>
      <div className="request-buttons">
        <button ref={keep} type="button" onClick={onKeep} onKeyDown={(event) => {
          // The key that pressed Close may still be held.
          if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
        }}>Keep open</button>
        <button type="button" className="button-danger" onClick={(event) => {
          if (event.detail <= 1) onDiscard();
        }}>
          Discard and close
        </button>
      </div>
    </div>
  );
}

/** The comments of the space's popups that are gone, one line for each subject. */
export function LeftComments({ offer, space }: { offer: DetailCommentsOffer; space: SpaceKey }) {
  const { store } = offer;
  const root = useRef<HTMLDivElement>(null);
  const left = useSyncExternalStore(store.subscribe, () => store.leftIn(space));
  const keys = useMemo(() => (JSON.parse(left) as DiffSubject[]).map((subject) => ({ space, subject })), [left, space]);
  useFocusKept(root, () => root.current?.querySelector<HTMLElement>('button')
    ?? root.current?.closest('.layout')?.querySelector<HTMLElement>('.tile [role="tab"][aria-selected="true"]'));
  return (
    <div ref={root} className="detail-comments-left" hidden={keys.length === 0}>
      {keys.map((key) => <CommentStrip key={key.subject.id} offer={offer} at={key} />)}
    </div>
  );
}
