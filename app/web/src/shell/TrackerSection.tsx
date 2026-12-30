/**
 * The Tracker in the rail (#381, #540): one line for each thing the user's agents need from them, of the
 * selected space or of all. The number is always of all. With no items anywhere it draws nothing to see.
 */
import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { holds } from '../controls/popupFocus';
import { type SpaceKey, spaceKeyId } from '../model/space';
import { type GroupKey, type TrackerEntry, type TrackerView, elsewhereText, emptyText, filterTracker, listedWaiting, waitingText } from '../model/tracker';
import { BeforeUpdate } from '../panels/BeforeUpdate';
import { type ListSection, TrackerList } from './TrackerList';
import { type SectionBefore, freeHeight, keepHeight, release, sectionBefore } from './trackerHold';
import type { ItemPresses } from './trackerPresses';
import './tracker.css';

/** What the user chose for the Tracker in the rail. */
export interface TrackerRailState {
  folded: boolean;
  filter: 'space' | 'all';
  folds: ReadonlyMap<GroupKey, boolean>;
  /** Counts the presses on a space's number: each shows that space's items from the top. */
  asked: number;
}

export const TRACKER_RAIL_STATE: TrackerRailState = { folded: false, filter: 'space', folds: new Map(), asked: 0 };

/** The section opened at what waits in the space that is selected. */
export const showWaiting = (state: TrackerRailState): TrackerRailState => ({
  folded: false, filter: 'space', folds: new Map(state.folds).set('waiting_on_operator', true), asked: state.asked + 1,
});

interface TrackerSectionProps {
  /** Everything there is. */
  view: TrackerView;
  space: SpaceKey | null;
  presses: ItemPresses;
  onOpen: (entry: TrackerEntry, opener: HTMLElement) => void;
  goneQuestion?: string | null | undefined;
  answerErrors?: ReadonlyMap<string, string> | undefined;
  state: TrackerRailState;
  onState: (change: (state: TrackerRailState) => TrackerRailState) => void;
  now?: (() => number) | undefined;
}

export const TrackerSection = memo(function TrackerSection({
  view, space, presses, onOpen, goneQuestion, answerErrors, state, onState, now,
}: TrackerSectionProps) {
  const id = useId();
  const { folded, filter, folds, asked } = state;
  const scroller = useRef<HTMLDivElement>(null);
  const header = useRef<HTMLButtonElement>(null);
  const every = useRef<HTMLButtonElement>(null);
  const shown = useMemo(() => filterTracker(view, filter, { space, agent: null }), [view, filter, space]);

  // Only a change of the number is said, so the first one the app sees isn't.
  const [said, setSaid] = useState({ waiting: view.waiting, text: '' });
  if (said.waiting !== view.waiting) setSaid({ waiting: view.waiting, text: waitingText(view.waiting) });

  // While the user is anywhere in the rail nothing in it moves under them: the section keeps its height.
  const place = useRef<HTMLDivElement>(null);
  const pointerIn = useRef(false);
  const ownPress = useRef(false);
  const grow = useCallback(() => {
    if (place.current !== null) freeHeight(place.current);
  }, []);
  const held = useCallback((): boolean => {
    const rail = place.current?.closest('nav') ?? null;
    return pointerIn.current || (rail !== null && holds(rail, document.activeElement));
  }, []);
  useEffect(() => {
    const rail = place.current?.closest('nav');
    if (!rail) return;
    // The focus that moves within the rail is at its new place once the event is over.
    const left = () => queueMicrotask(() => { if (!held()) grow(); });
    const over = () => { pointerIn.current = true; };
    const moved = ({ clientX, clientY }: PointerEvent) => { pointer.current = { x: clientX, y: clientY }; };
    const out = () => { pointerIn.current = false; pointer.current = null; left(); };
    // A double click that began in the section ends there: its first half may have put a space row under the
    // pointer. One on a space's number may have put the section there.
    let began = false;
    const clicked = (event: MouseEvent) => {
      if (event.detail <= 1) {
        began = event.target instanceof Element
          && (place.current?.contains(event.target) === true || event.target.closest('.space-waiting') !== null);
      }
      else if (began) {
        event.preventDefault();
        event.stopPropagation();
      }
    };
    rail.addEventListener('click', clicked, true);
    rail.addEventListener('pointerover', over);
    rail.addEventListener('pointermove', moved);
    rail.addEventListener('pointerleave', out);
    rail.addEventListener('focusout', left);
    return () => {
      rail.removeEventListener('click', clicked, true);
      rail.removeEventListener('pointerover', over);
      rail.removeEventListener('pointermove', moved);
      rail.removeEventListener('pointerleave', out);
      rail.removeEventListener('focusout', left);
    };
  }, [grow, held]);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  // The list's own updates, a refusal in a row say, change the height without one of this section.
  const drawnNow = useRef(false);
  const section = useMemo<ListSection>(() => ({
    before: () => (place.current !== null && held() ? sectionBefore(place.current) : null),
    keep: (before) => {
      if (!drawnNow.current && place.current !== null && before !== null) keepHeight(place.current, before);
    },
    grow,
    pointer: () => pointer.current,
  }), [grow, held]);
  const answered = useRef(asked);
  const after = (before: unknown): void => {
    drawnNow.current = true;
    queueMicrotask(() => { drawnNow.current = false; });
    const own = ownPress.current || answered.current !== asked;
    ownPress.current = false;
    answered.current = asked;
    if (place.current === null) return;
    // With what they read gone and the user elsewhere, no event would let go of the height later.
    if (own || before === null || !held()) grow();
    else keepHeight(place.current, before as SectionBefore);
  };

  // Another choice is another list: it starts at its top, with no room kept from the one before.
  const list = `${asked} ${filter === 'all' || space === null ? '' : spaceKeyId(space)}`;
  useLayoutEffect(() => {
    if (scroller.current === null) return;
    release(scroller.current);
    scroller.current.scrollTop = 0;
  }, [list]);

  const choose = (next: TrackerRailState['filter']): void => {
    ownPress.current = true;
    onState((current) => ({ ...current, filter: next }));
  };
  const elsewhere = shown.groups.length === 0 && filter === 'space' ? listedWaiting(view) : 0;

  return (
    <>
      <BeforeUpdate read={section.before} after={after} />
      <div ref={place} className="tracker-place">{(view.groups.length > 0 || view.unsent.length > 0) && <section className="tracker" aria-label="Tracker">
        <div className="tracker-head"><h2>
          <button ref={header} type="button" aria-expanded={!folded} aria-controls={id} onClick={() => { ownPress.current = true; onState((current) => ({ ...current, folded: !folded })); }}>
            <span aria-hidden="true">{folded ? '▸' : '▾'}</span>
            <span className="tracker-name">Tracker</span>
            {view.waiting > 0 && (
              <span className="tracker-count" title={`${view.waiting} waiting for you`}>
                {view.waiting}<span className="visually-hidden"> waiting for you</span>
              </span>
            )}
          </button>
        </h2>
        {!folded && (
          <div className="tracker-scope" role="group" aria-label="Show">
            <button type="button" aria-pressed={filter === 'space'} onClick={() => choose('space')}>This space</button>
            <button ref={every} type="button" aria-pressed={filter === 'all'} onClick={() => choose('all')}>All</button>
          </div>
        )}</div>
        <div ref={scroller} id={id} className="tracker-body" hidden={folded}>
          {view.unsent.map(({ hostId, text }) => <p key={hostId} className="tracker-unsent">{text}</p>)}
          {shown.groups.length === 0 && (elsewhere > 0 ? (
            <button
              type="button"
              className="tracker-elsewhere"
              onClick={() => {
                // This line goes: the focus goes to the choice that it made.
                if (document.activeElement?.classList.contains('tracker-elsewhere') === true) every.current?.focus();
                choose('all');
              }}
            >
              {elsewhereText(elsewhere)}
            </button>
          ) : filter === 'space' && <p className="tracker-none">{emptyText('space', null)}</p>)}
          <TrackerList
            view={shown}
            all={view}
            presses={presses}
            onOpen={onOpen}
            goneQuestion={goneQuestion}
            answerErrors={answerErrors}
            lines={{ spaces: filter === 'all' }}
            folds={folds}
            onFold={(status, open) => onState((current) => ({ ...current, folds: new Map(current.folds).set(status, open) }))}
            scroller={scroller}
            section={section}
            header={header}
            now={now}
          />
        </div>
      </section>}</div>
      <p className="visually-hidden" role="status">{said.text}</p>
    </>
  );
});
