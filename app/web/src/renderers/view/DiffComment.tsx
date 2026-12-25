/** A comment under its lines in a diff. It only reads: the box writes, and the list holds the whole of it. */
import { memo, useCallback, useContext } from 'react';
import { aboutLabel, type QuotedLine } from '../../model/panelThreads';
import { OPEN_URL_ATTRIBUTE } from '../links';
import { CommentBody } from './CommentBody';
import { DiffCommentsContext, isAbout, QUOTE_ON_CARD } from './diffComments';
import type { CardAction, PlacedCard } from './diffComments';
import { DiffRowContext, useControl } from './diffList';
import './diff.css';

const LOST = { outdated: 'Outdated', hidden: 'These lines are no longer part of the diff' } as const;

/** The code a comment was about, as it was then, with how many of its lines aren't shown. */
export function DiffQuote({ lines, left }: { lines: readonly QuotedLine[]; left: number }) {
  return (
    <div className="combine-view__diff-quote">
      {lines.map(({ text, cut }, at) => <span key={at}>{cut ? `${text}…` : text}</span>)}
      {left > 0 && <span className="combine-view__diff-quote-more">{`… ${left} more ${left === 1 ? 'line' : 'lines'}`}</span>}
    </div>
  );
}

/** A link of a reviewer's text, or of the card itself, which the panel opens. */
const LINK = `a[${OPEN_URL_ATTRIBUTE}]`;

/**
 * A card's presses, clicks and keys reach neither the row nor the View, except Escape, and a click
 * or Enter on a link, which the panel that holds the View opens.
 */
export function keepEvents(element: HTMLElement | null): (() => void) | undefined {
  if (element === null) return;
  const events = new AbortController();
  const { signal } = events;
  const onLink = ({ target }: Event) => target instanceof Element && target.closest(LINK) !== null;
  // No text is selected from here, and the focus stays where it is.
  element.addEventListener('mousedown', (event) => event.preventDefault(), { signal });
  element.addEventListener('click', (event) => {
    if (!onLink(event)) event.stopPropagation();
  }, { signal });
  for (const type of ['dblclick', 'contextmenu']) {
    element.addEventListener(type, (event) => event.stopPropagation(), { signal });
  }
  element.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape' && !(event.key === 'Enter' && onLink(event))) event.stopPropagation();
  }, { signal });
  // A held key presses once. The buttons let no key bubble up to here.
  element.addEventListener('keydown', (event) => {
    if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
  }, { capture: true, signal });
  return () => events.abort();
}

export const DiffComment = memo(function DiffComment({ placed }: { placed: PlacedCard }) {
  const { card, side, start, end, lost } = placed;
  const listen = useCallback(keepEvents, []);

  const one = start === end;
  const lines = `${side} ${one ? `line ${start}` : `lines ${start}–${end}`}`;
  const quoted = lost === undefined ? [] : card.anchor.lines.slice(0, QUOTE_ON_CARD);
  const about = aboutLabel(card.anchor);
  const listed = useContext(DiffRowContext);
  const link = listed !== undefined && isAbout(card.anchor, listed.threads) ? card.anchor.about!.url : null;
  const toThread = useControl(() => { if (link !== null) listed?.showThread(link); });
  const comments = useContext(DiffCommentsContext);
  const act = (action: CardAction) => {
    if (action !== 'show') listed?.cardPressed(card.id);
    comments?.act?.(card.id, action);
  };
  return (
    <div
      ref={listen}
      className="combine-view__diff-comment"
      role="group"
      aria-label={[`Comment on ${side} ${one ? `line ${start}` : `lines ${start} to ${end}`}`, card.label,
        about, lost && LOST[lost]].filter(Boolean).join(', ')}
      data-comment={card.id}
      data-on={side}
      data-finished={card.finished ? 'true' : undefined}
      data-waiting={card.waiting ? 'true' : undefined}
    >
      <p className="combine-view__diff-comment-head">
        <span>{`You · ${lines}`}</span>
        {about !== null && (link === null ? <span>{about}</span> : (
          <button ref={toThread} type="button" title="Show the review thread" tabIndex={listed?.active === false ? -1 : undefined}>
            {about}
          </button>
        ))}
        {lost !== undefined && <span className="combine-view__diff-comment-lost">{LOST[lost]}</span>}
        <strong>{card.label}</strong>
      </p>
      {quoted.length > 0 && <DiffQuote lines={quoted} left={card.anchor.end - card.anchor.start + 1 - quoted.length} />}
      <CommentBody card={card} off={comments?.cardsOff === true} reachable={listed?.active !== false}
        moved={() => listed?.cardsMoved() === true} act={act} />
    </div>
  );
});
