/** What a Tracker item's row in a tile and its popup both show: how it stands, its links and its actions. */
import { type KeyboardEvent, type MouseEvent, type ReactNode, type RefObject, useEffect, useId, useRef } from 'react';
import type { GlyphShape } from '../model/glyphs';
import { POSTPONE_CHOICES, fieldRange, typedUntil } from '../model/postpone';
import type { ItemAction } from '../model/terminalActions';
import { type GroupKey, type ItemLinkView, type TrackerRow, asSeen, sentPress } from '../model/tracker';
import type { ItemPress } from './trackerPresses';

export const STATUS_GLYPHS: Readonly<Record<GroupKey, GlyphShape>> = {
  waiting_on_operator: 'flag',
  todo: 'ring',
  in_progress: 'half-ring',
  blocked: 'bang',
  postponed: 'dashed-ring',
  done: 'check',
};

export const canPostpone = ({ actionsOff, item, until }: TrackerRow): boolean =>
  actionsOff === null && item.status !== 'done' && until === null;

/** What is typed for a time of one's own to postpone to, while the times are shown. */
export interface Choosing {
  typed: string;
  refused: string | null;
}

/** Who finished it, until when it is put off, and how its Start or the user's answer stands. */
export function ItemNotes({ row: { item, doneBy, until, started, answered } }: { row: TrackerRow }) {
  const sent = started ?? answered;
  return (
    <>
      {doneBy !== null && <p className="tracker-note">{doneBy}</p>}
      {until !== null && (
        <p className="tracker-note" title={new Date(item.postponedUntilMs!).toLocaleString()}>{until}</p>
      )}
      {sent !== null && (
        <p className="tracker-note" data-dimmed={sent.disabled ? 'true' : undefined}>
          {sent.spinner && <span className="request-spinner" aria-hidden="true" />}
          <span className="tracker-label">{sent.label}</span>
          {sent.note !== null && <> {sent.note}</>}
        </p>
      )}
      {answered !== null && (
        <p className="tracker-note tracker-words">{answered.earlier ? 'Your answer to what it asked before' : 'Your answer'}: <span className="tracker-label">{answered.words}</span></p>
      )}
    </>
  );
}

interface ItemControlsProps {
  row: TrackerRow;
  press: ItemPress | null;
  /** An answer to it is on its way. */
  answering?: boolean;
  onAct: (action: ItemAction, keyed: boolean) => void;
  onFollow: (to: ItemLinkView['to']) => void;
  now: () => number;
  /** Set while the times to postpone to are shown. */
  choosing: Choosing | null;
  onChoosing: (next: Choosing | null) => void;
  /** A button before the item's own. */
  before?: ReactNode;
}

/** The links and the buttons, the times to postpone to, and why the last press did nothing. */
export function ItemControls({ row, press, answering = false, onAct, onFollow, now, choosing, onChoosing, before }: ItemControlsProps) {
  const { item, started, actionsOff } = row;
  const id = useId();
  const busy = press?.out === true || answering;
  const postponeButton = useRef<HTMLButtonElement>(null);
  const shown = canPostpone(row) ? choosing : null;
  // Only the press that opens the choices moves the focus to them, not a row drawn anew.
  const pressed = useRef(false);

  const action = (name: ItemAction['type'], label: string, off: string | null) => (
    <button
      // Another answer's button is another one, so that a press begun on the first does nothing.
      key={name === 'send_answer_again' || name === 'drop_answer' ? `${label} ${row.answered?.request}` : label}
      type="button"
      data-act={name}
      // aria-disabled, not disabled: a button that goes off under the user's key keeps the focus.
      aria-disabled={off !== null || busy ? 'true' : undefined}
      aria-label={off === null ? undefined : `${label}: ${off}`}
      title={off ?? undefined}
      onKeyDown={noRepeat}
      onClick={(event: MouseEvent) => {
        if (off !== null || busy) return;
        if (name === 'postpone' || name === 'answer') return;
        const keyed = event.detail === 0;
        const seen = asSeen(item);
        if (name === 'send_answer_again' || name === 'drop_answer' || name === 'start_again' || name === 'drop_start') {
          const ofStart = name === 'start_again' || name === 'drop_start';
          const sent = ofStart ? sentPress(item.start, item.startPress) : sentPress(item.answer, item.answerPress);
          if (sent === null) return;
          if (name === 'drop_answer' || name === 'drop_start') onAct({ type: name, sent }, keyed);
          else if (seen !== null) onAct({ type: name, ...seen, sent }, keyed);
        } else if (name !== 'start') onAct({ type: name }, keyed);
        else if (seen !== null && item.owner !== null) onAct({ type: name, ...seen, app: item.owner.app }, keyed);
      }}
    >
      {label}
    </button>
  );

  return (
    <>
      <div className="tracker-buttons">
        {row.links.map(({ text, title, to, off }, index) => (
          <button
            key={`${index} ${title}`}
            type="button"
            className="tracker-link"
            data-leads={to.kind === 'page' ? undefined : 'in'}
            aria-disabled={off === null ? undefined : 'true'}
            aria-label={off === null ? undefined : `${text}: ${off}`}
            title={off ?? title}
            onKeyDown={to.kind === 'page' ? undefined : noRepeat}
            onClick={() => {
              if (off === null) onFollow(to);
            }}
          >
            {text}
          </button>
        ))}
        <span className="tracker-actions">
          {before}
          {row.start !== null && action('start', 'Start', row.start.off)}
          {(started ?? row.answered)?.buttons.map((button) => action(button.action, button.label, actionsOff))}
          {row.until !== null && action('bring_back', 'Bring back', actionsOff)}
          {item.status !== 'done' && row.until === null && (
            <button
              ref={postponeButton}
              type="button"
              data-act="postpone"
              aria-expanded={shown !== null}
              aria-controls={shown === null ? undefined : `${id}-times`}
              aria-disabled={actionsOff !== null || busy ? 'true' : undefined}
              aria-label={actionsOff === null ? undefined : `Postpone: ${actionsOff}`}
              title={actionsOff ?? undefined}
              onKeyDown={noRepeat}
              onClick={() => {
                if (actionsOff !== null || busy) return;
                pressed.current = shown === null;
                onChoosing(shown === null ? { typed: '', refused: null } : null);
              }}
            >
              Postpone
            </button>
          )}
          {item.status === 'done' ? action('reopen', 'Reopen', actionsOff) : action('done', 'Done', actionsOff)}
        </span>
      </div>
      {shown !== null && (
        <Times
          id={`${id}-times`}
          title={item.title}
          pressed={pressed}
          now={now}
          choosing={shown}
          onChoosing={onChoosing}
          onClose={() => {
            onChoosing(null);
            postponeButton.current?.focus();
          }}
          onChoose={(until, keyed) => {
            // The choices go: the focus stays in the row, to move on with it as after Done.
            postponeButton.current?.focus();
            onAct({ type: 'postpone', until_ms: until }, keyed);
          }}
        />
      )}
      {press?.error != null && <p className="tracker-error" role="alert">{press.error}</p>}
    </>
  );
}

interface TimesProps {
  id: string;
  title: string;
  pressed: RefObject<boolean>;
  now: () => number;
  choosing: Choosing;
  onChoosing: (next: Choosing) => void;
  onClose: () => void;
  onChoose: (untilMs: number, keyed: boolean) => void;
}

/** The times a row can be postponed to, under its buttons: they move no other window over it. */
function Times({ id, title, pressed, now, choosing, onChoosing, onClose, onChoose }: TimesProps) {
  const first = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (pressed.current) first.current?.focus();
    pressed.current = false;
  }, [pressed]);
  const own = (keyed: boolean) => {
    const typed = typedUntil(choosing.typed, now());
    if ('until' in typed) onChoose(typed.until, keyed);
    else onChoosing({ ...choosing, refused: typed.refused });
  };
  return (
    <div
      id={id}
      className="tracker-times"
      role="group"
      aria-label={`Postpone ${title}`}
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return;
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }}
    >
      {POSTPONE_CHOICES.map(({ label, until }, index) => (
        <button
          key={label}
          ref={index === 0 ? first : undefined}
          type="button"
          onKeyDown={noRepeat}
          onClick={(event) => onChoose(until(now()), event.detail === 0)}
        >
          {label}
        </button>
      ))}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          own(true);
        }}
      >
        <input
          type="datetime-local"
          aria-label="Date and time"
          {...fieldRange(now())}
          value={choosing.typed}
          // WebKit submits nothing for Enter in the AM/PM part: every part's Enter is taken here.
          onKeyDown={(event) => {
            if (event.key !== 'Enter') return;
            event.preventDefault();
            if (!event.repeat) own(true);
          }}
          onChange={(event) => onChoosing({ typed: event.target.value, refused: null })}
        />
        <button type="submit" onClick={(event) => { event.preventDefault(); own(event.detail === 0); }}>Set</button>
      </form>
      {choosing.refused !== null && <p className="tracker-error" role="alert">{choosing.refused}</p>}
    </div>
  );
}

/** A key held down presses once: the focus moves on to the next row's button under it. */
export function noRepeat(event: KeyboardEvent): void {
  if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
}
