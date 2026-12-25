/** What a comment's card says and offers, whatever the comment is on. */
import { useId, useLayoutEffect, useRef, useState } from 'react';
import type { CardAction, CardButton, CommentCard } from './diffComments';
import { useControl } from './diffList';
import './diff.css';

interface CardControls {
  /** Only the list can be opened. */
  off: boolean;
  /** Tab stops at the buttons. */
  reachable: boolean;
  /** Whether the cards were just moved under the pointer. */
  moved: () => boolean;
  act: (action: CardAction) => void;
}

function Button({ button, describedBy, off, reachable, moved, act }: CardControls & {
  button: CardButton;
  describedBy?: string | undefined;
}) {
  const blocked = off && button.action !== 'show';
  const press = useControl((event) => {
    // A double-click's second click presses nothing, nor does one on a button that was just moved there.
    if (blocked || event.detail > 1 || (event.detail === 1 && moved())) return;
    act(button.action);
  });
  return (
    <button ref={press} type="button" aria-disabled={blocked ? 'true' : undefined} title={button.title}
      aria-describedby={describedBy} tabIndex={reachable ? undefined : -1}>
      {button.label}
    </button>
  );
}

const MORE: CardButton = { action: 'show', label: 'Show all' };

const sends = ({ action }: CardButton) => action === 'send' || action === 'send_again' || action === 'send_draft';

/** The words, the answer, the note and the buttons, under the head and the quote each kind draws itself. */
export function CommentBody({ card, whole = false, ...controls }: CardControls & {
  card: CommentCard;
  /** A finished one says as much as any other. */
  whole?: boolean;
}) {
  const short = card.finished && !whole;
  const text = useRef<HTMLDivElement>(null);
  /** More was written than the card shows, or fits on a finished one's line. */
  const [cut, setCut] = useState(false);
  useLayoutEffect(() => {
    const element = text.current;
    if (element === null) return;
    const read = () => setCut([...element.children].some((part) => part.scrollHeight > part.clientHeight + 1
      || part.scrollWidth > part.clientWidth + 1));
    read();
    if (typeof ResizeObserver === 'undefined') return;
    const resize = new ResizeObserver(read);
    resize.observe(element);
    return () => resize.disconnect();
  }, [card]);
  const alsoId = useId();
  return (
    <>
      <div className="combine-view__diff-comment-text" ref={text} data-answered={card.said === null ? undefined : 'true'}>
        {!short && <p>{card.text}</p>}
        {card.said !== null && <p>{`${card.said.by}: ${card.said.text}`}</p>}
        {short && card.said === null && <p>{card.text}</p>}
        {card.note !== null && !short && <p className="combine-view__diff-comment-note">{card.note}</p>}
      </div>
      <div className="combine-view__diff-comment-buttons">
        {card.buttons.map((button) => (
          <Button key={button.action} button={button} {...controls}
            describedBy={card.also !== undefined && sends(button) ? alsoId : undefined} />
        ))}
        {cut && <Button button={MORE} {...controls} />}
      </div>
      {card.also !== undefined && <p id={alsoId} className="combine-view__diff-comment-note">{card.also}</p>}
    </>
  );
}
