/**
 * One Tracker item or question in full (#540), with a box to answer it (#546), in a popup the user opened
 * by a press on its row or on a space's number. It follows the item as it changes and says so when it goes
 * or its host drops; it closes only by the user, once their Done was taken, or as they go where the item
 * leads, and goes to another item only by Previous and Next.
 */
import { type MouseEvent, useCallback, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { type ItemLinkView, type ItemPlace, type QuestionRow, type TrackerEntry, type TrackerRow, type TrackerView, ANSWERED, askedNow, groupLabel, groupOf, isQuestion, missingText, sinceMs, stepsAt, waitingRows } from '../model/tracker';
import type { SpaceKey } from '../model/space';
import { StateGlyph } from '../panels/StateGlyph';
import { TrackerDetail } from '../panels/TrackerDetail';
import { AnswerBox } from './AnswerBox';
import { trapDialogTab } from './ApproveSheet';
import { PopupHandles } from './PopupHandles';
import { type Choosing, ItemControls, ItemNotes, STATUS_GLYPHS, canPostpone, noRepeat } from './trackerParts';
import type { ItemPresses } from './trackerPresses';
import { useBackdropPress } from './useBackdropPress';
import { type PopupPlacement, usePopupBox } from './usePopupBox';
import type { TrackerAnswers } from './useTrackerAnswers';
import './tracker.css';

interface TrackerPopupProps {
  /** The row as it was when it was pressed, or stepped to. */
  opened: TrackerEntry;
  /** Everything there is now. */
  view: TrackerView;
  presses: ItemPresses;
  answers: TrackerAnswers;
  /** The space to go through what waits in, with Previous and Next. */
  through: SpaceKey | null;
  onStep: (to: TrackerEntry) => void;
  placement: PopupPlacement;
  now?: (() => number) | undefined;
  onClose: () => void;
  /** These three close the popup too. */
  onShowPlace: (place: ItemPlace) => void;
  onShowQuestion: (row: QuestionRow) => void;
  onFollowInto: (row: TrackerRow, to: ItemLinkView['to']) => void;
}

export function TrackerPopup({ opened, view, presses, answers, through, onStep, placement, now = Date.now, onClose, onShowPlace, onShowQuestion, onFollowInto }: TrackerPopupProps) {
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const popup = usePopupBox('tracker', dialog, placement);
  const backdrop = useBackdropPress(onClose);

  // An ID is never given to another item or question, so one that is listed again is the same.
  const found = useMemo(() => view.groups.flatMap(({ rows }) => rows).find(({ key }) => key === opened.key), [view, opened.key]);
  const [last, setLast] = useState(opened);
  const newer = found ?? (last.key === opened.key ? last : opened);
  if (newer !== last) setLast(newer);
  const row = newer;
  const missing = found === undefined;

  const [choosing, setChoosing] = useState<Choosing | null>(null);
  if (choosing !== null && (missing || isQuestion(row) || !canPostpone(row))) setChoosing(null);

  // Its place among what waits, kept for when it doesn't wait any more.
  const waiting = useMemo(() => (through === null ? [] : waitingRows(view, through)), [view, through]);
  const [place, setPlace] = useState(opened);
  const stands = waiting.find(({ key }) => key === opened.key) ?? (place.key === opened.key ? null : opened);
  if (stands !== null && (place.key !== opened.key || sinceMs(place) !== sinceMs(stands))) setPlace(stands);
  // Not over the only one, and once there they stay: the focus may be on them.
  const [several, setSeveral] = useState(false);
  if (!several && waiting.length > 1) setSeveral(true);
  const steps = several ? stepsAt(waiting, place) : null;
  const [stepped, setStepped] = useState(false);
  const step = (to: TrackerEntry | null): void => {
    if (to === null) return;
    setStepped(true);
    setChoosing(null);
    onStep(to);
  };

  const toTitle = useCallback(() => heading.current?.focus(), []);
  useLayoutEffect(toTitle, [toTitle]);
  // A button that had the focus and went leaves it in the popup, on nothing that a key acts on.
  const focused = useRef<Element | null>(null);
  useLayoutEffect(() => {
    if (focused.current?.isConnected === false && document.activeElement === document.body) toTitle();
  });

  // The second half of the double click that opened the popup presses nothing in it, nor its backdrop.
  const began = useRef(false);
  const secondHalf = (event: MouseEvent): void => {
    if (event.detail <= 1) began.current = true;
    else if (!began.current) {
      event.preventDefault();
      event.stopPropagation();
    }
  };

  const newest = useRef({ row, presses });
  newest.current = { row, presses };
  const detailLinks = useMemo<OpenUrlPort>(() => ({
    openUrl: async (address) => {
      const { row: at, presses: by } = newest.current;
      if (!isQuestion(at)) await by.follow(at, { kind: 'page', address });
    },
  }), []);

  // Done was the last thing to do here, unless the user went on to another item or has an answer not sent yet.
  const finished = useRef<(key: string) => void>(() => {});
  useLayoutEffect(() => {
    finished.current = (key) => {
      if (key === row.key && answers.draftOf(row).text.trim() === '') onClose();
    };
    return () => { finished.current = () => {}; };
  });

  const { about, offline } = row;
  const status = groupOf(row);
  const title = isQuestion(row) ? `Question on ${row.question.title ?? row.question.panel}` : row.item.title;
  const draft = useSyncExternalStore(answers.subscribe, () => answers.draftOf(row));
  const answered = isQuestion(row) && draft.answered === askedNow(row);
  const says = offline !== null && !missing ? `${offline}. This is how it was.`
    : answered && view.lists.get(row.hostId)?.live === true ? ANSWERED : missing ? missingText(view, row) : '';
  const box = missing || answered ? null : row.answer;
  const press = isQuestion(row) ? null : presses.pressOf(row);

  return (
    <div className="confirm-backdrop detail-modal-backdrop" data-through={through === null ? undefined : 'true'} onMouseDownCapture={secondHalf} onClickCapture={secondHalf} onDoubleClickCapture={secondHalf} {...backdrop}>
      <div
        ref={dialog}
        className="detail-modal tracker-popup"
        {...popup.props}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        tabIndex={-1}
        onFocus={(event) => { focused.current = event.target; }}
        onKeyDown={(event) => {
          if (event.defaultPrevented) return;
          if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            if (!event.repeat) onClose();
          } else trapDialogTab(event, dialog.current, heading.current);
        }}
      >
        <header className="detail-modal-header" data-popup-header>
          <h2 ref={heading} id={`${id}-title`} tabIndex={-1}>
            {title}
          </h2>
          {steps !== null && (
            <div className="tracker-steps" role="group" aria-label="What waits here">
              <span>{offline === null ? steps.position : ''}</span>
              <StepButton label="Previous" to={steps.previous} onStep={step} />
              <StepButton label="Next" to={steps.next} onStep={step} />
            </div>
          )}
          <button type="button" className="popup-close" aria-label="Close" title="Close" onClick={onClose}>×</button>
        </header>
        <p className="tracker-says" role="status">{says}</p>
        {steps !== null && <p className="visually-hidden" aria-live="polite">{stepped ? title : ''}</p>}
        <div key={row.key} className="detail-modal-body" data-dimmed={missing || offline !== null ? 'true' : undefined}>
          {!missing && <p className="tracker-stands"><StateGlyph shape={STATUS_GLYPHS[status]} />{groupLabel(status)}</p>}
          {!missing && !isQuestion(row) && <ItemNotes row={row} />}
          <dl className="tracker-about">
            <dt>Space</dt><dd>{about.space}</dd>
            <dt>Host</dt><dd>{about.host}</dd>
            <dt>Agent</dt><dd>{about.agent}</dd>
            <dt>Age</dt><dd>{about.times}</dd>
          </dl>
          {isQuestion(row)
            ? (
              <>
                <p className="tracker-plain">{row.question.text}</p>
                {row.question.cut && <p className="tracker-note">The question is longer than this. Its panel shows all of it.</p>}
              </>
            )
            : row.item.detail !== null && <TrackerDetail text={row.item.detail} openUrlPort={detailLinks} links={!missing} onFocusLost={toTitle} />}
        </div>
        {(box !== null || draft.out || draft.text !== '') && (
          <AnswerBox
            key={`answer ${row.key}`}
            about={isQuestion(row) ? row.brief : title}
            draft={draft}
            off={box?.off ?? null}
            busy={press?.out === true}
            kept={box === null && !draft.out}
            now={askedNow(row)}
            onWrite={(text) => answers.write(row, text)}
            onSend={() => answers.send(row)}
          />
        )}
        {!missing && (
          <div key={`controls ${row.key}`} className="tracker-popup-controls">
            {isQuestion(row) ? (
              <div className="tracker-buttons">
                <span className="tracker-actions">
                  <PlaceButton place={row.place} onShow={onShowPlace} />
                  <button
                    type="button"
                    aria-disabled={offline === null ? undefined : 'true'}
                    aria-label={offline === null ? undefined : `Answer on the panel: ${offline}`}
                    title={offline ?? undefined}
                    onKeyDown={noRepeat}
                    onClick={() => { if (offline === null) onShowQuestion(row); }}
                  >
                    Answer on the panel
                  </button>
                </span>
              </div>
            ) : (
              <ItemControls
                row={row}
                press={press}
                answering={draft.out}
                now={now}
                choosing={choosing}
                onChoosing={setChoosing}
                onAct={(action) => {
                  setChoosing(null);
                  presses.act(row, action, undefined, action.type === 'done' ? () => finished.current(row.key) : undefined);
                }}
                onFollow={(to) => {
                  if (to.kind === 'page') void presses.follow(row, to);
                  else onFollowInto(row, to);
                }}
                before={<PlaceButton place={row.place} onShow={onShowPlace} />}
              />
            )}
          </div>
        )}
        <PopupHandles onKeyDown={popup.onGripKeyDown} />
      </div>
    </div>
  );
}

function StepButton({ label, to, onStep }: { label: string; to: TrackerEntry | null; onStep: (to: TrackerEntry | null) => void }) {
  return (
    // aria-disabled, not disabled: at the end it keeps the focus.
    <button type="button" aria-disabled={to === null ? 'true' : undefined} onKeyDown={noRepeat} onClick={() => onStep(to)}>
      {label}
    </button>
  );
}

/** Goes to the agent's terminal, or without one to the space. */
function PlaceButton({ place, onShow }: { place: ItemPlace; onShow: (place: ItemPlace) => void }) {
  if (place.kind === 'none') return null;
  return (
    <button type="button" onKeyDown={noRepeat} onClick={() => onShow(place)}>
      {place.kind === 'terminal' ? 'Go to terminal' : 'Go to space'}
    </button>
  );
}
