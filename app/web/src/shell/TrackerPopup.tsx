/**
 * One Tracker item or question in full (#540), in a popup the user opened by a press on its row. It
 * follows the item as it changes and says so when it goes or its host drops; it closes only by the
 * user, or as they go where the item leads.
 */
import { type MouseEvent, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { type ItemLinkView, type ItemPlace, type QuestionRow, type TrackerEntry, type TrackerRow, type TrackerView, groupLabel, groupOf, isQuestion } from '../model/tracker';
import { StateGlyph } from '../panels/StateGlyph';
import { TrackerDetail } from '../panels/TrackerDetail';
import { trapDialogTab } from './ApproveSheet';
import { PopupHandles } from './PopupHandles';
import { type Choosing, ItemControls, ItemNotes, STATUS_GLYPHS, canPostpone, noRepeat } from './trackerParts';
import type { ItemPresses } from './trackerPresses';
import { useBackdropPress } from './useBackdropPress';
import { type PopupPlacement, usePopupBox } from './usePopupBox';
import './tracker.css';

interface TrackerPopupProps {
  /** The row as it was when it was pressed. */
  opened: TrackerEntry;
  /** Everything there is now. */
  view: TrackerView;
  presses: ItemPresses;
  placement: PopupPlacement;
  now?: (() => number) | undefined;
  onClose: () => void;
  /** These three close the popup too. */
  onShowPlace: (place: ItemPlace) => void;
  onShowQuestion: (row: QuestionRow) => void;
  onFollowInto: (row: TrackerRow, to: ItemLinkView['to']) => void;
}

export function TrackerPopup({ opened, view, presses, placement, now = Date.now, onClose, onShowPlace, onShowQuestion, onFollowInto }: TrackerPopupProps) {
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const popup = usePopupBox('tracker', dialog, placement);
  const backdrop = useBackdropPress(onClose);

  // Once it has gone it stays gone: its ID may come again for another item.
  const found = useMemo(() => view.groups.flatMap(({ rows }) => rows).find(({ key }) => key === opened.key), [view, opened.key]);
  const [last, setLast] = useState(opened);
  const [gone, setGone] = useState(false);
  if (found === undefined && !gone) setGone(true);
  if (found !== undefined && !gone && found !== last) setLast(found);
  const row = gone ? last : found ?? last;

  const [choosing, setChoosing] = useState<Choosing | null>(null);
  if (choosing !== null && (gone || isQuestion(row) || !canPostpone(row))) setChoosing(null);

  useLayoutEffect(() => heading.current?.focus(), []);
  // A button that had the focus and went leaves it in the popup, on nothing that a key acts on.
  const focused = useRef<Element | null>(null);
  useLayoutEffect(() => {
    if (focused.current?.isConnected === false && document.activeElement === document.body) heading.current?.focus();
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

  const { about, place, offline } = row;
  const status = groupOf(row);
  const says = gone
    ? (isQuestion(row) ? "This question doesn't wait for an answer any more." : "This item isn't in the Tracker any more.")
    : offline === null ? '' : `${offline}. This is how it was.`;

  return (
    <div className="confirm-backdrop detail-modal-backdrop" onClickCapture={secondHalf} {...backdrop}>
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
            {isQuestion(row) ? `Question on ${row.question.title ?? row.question.panel}` : row.item.title}
          </h2>
          <button type="button" className="popup-close" aria-label="Close" title="Close" onClick={onClose}>×</button>
        </header>
        <p className="tracker-says" role="status">{says}</p>
        <div className="detail-modal-body" data-dimmed={gone || offline !== null ? 'true' : undefined}>
          {!gone && <p className="tracker-stands"><StateGlyph shape={STATUS_GLYPHS[status]} />{groupLabel(status)}</p>}
          {!gone && !isQuestion(row) && <ItemNotes row={row} />}
          <dl className="tracker-about">
            <dt>Space</dt><dd>{about.space}</dd>
            <dt>Host</dt><dd>{about.host}</dd>
            <dt>Agent</dt><dd>{about.agent}</dd>
            <dt>Age</dt><dd>{about.times}</dd>
          </dl>
          {isQuestion(row)
            ? <p className="tracker-plain">{row.question.text}</p>
            : row.item.detail !== null && <TrackerDetail text={row.item.detail} openUrlPort={detailLinks} />}
        </div>
        {!gone && (
          <div className="tracker-popup-controls">
            {isQuestion(row) ? (
              <div className="tracker-buttons">
                <span className="tracker-actions">
                  <PlaceButton place={place} onShow={onShowPlace} />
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
                press={presses.pressOf(row)}
                now={now}
                choosing={choosing}
                onChoosing={setChoosing}
                onAct={(action) => {
                  setChoosing(null);
                  presses.act(row, action);
                }}
                onFollow={(to) => {
                  if (to.kind === 'page') void presses.follow(row, to);
                  else onFollowInto(row, to);
                }}
                before={<PlaceButton place={place} onShow={onShowPlace} />}
              />
            )}
          </div>
        )}
        <PopupHandles onKeyDown={popup.onGripKeyDown} />
      </div>
    </div>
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
