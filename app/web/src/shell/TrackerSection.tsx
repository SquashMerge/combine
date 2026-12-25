/**
 * The Tracker in the rail (#381): what the user's agents need from them, on every host. With no
 * items it draws nothing to see.
 */
import { memo, useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { OpenUrlPort, TerminalActionPort } from '../ipc/port';
import type { HostView, ItemStatus } from '../model/hosts';
import type { TermId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import { type IdleSince, trackerView, waitingText } from '../model/tracker';
import { useUnansweredTick } from '../panels/RequestThread';
import { useNow } from '../panels/useNow';
import { BeforeUpdate } from '../panels/BeforeUpdate';
import { type ListSection, TrackerList } from './TrackerList';
import { type SectionBefore, freeHeight, keepHeight, rowRead, sectionBefore } from './trackerHold';
import './tracker.css';

interface TrackerSectionProps {
  hosts: readonly HostView[];
  port: Pick<TerminalActionPort, 'actOnItem'>;
  openUrlPort: OpenUrlPort;
  onShowTerminal: (space: SpaceKey, terminal: TermId) => void;
  onShowSpace: (space: SpaceKey) => void;
  idleSince?: IdleSince | undefined;
  now?: () => number;
}

const NEVER_IDLE: IdleSince = () => undefined;

export const TrackerSection = memo(function TrackerSection({
  hosts, port, openUrlPort, onShowTerminal, onShowSpace, idleSince = NEVER_IDLE, now = Date.now,
}: TrackerSectionProps) {
  const id = useId();
  const [folded, setFolded] = useState(false);
  // Kept here, so that a group the user closed stays closed when its last item goes and one comes.
  const [folds, setFolds] = useState<ReadonlyMap<ItemStatus, boolean>>(new Map());
  const scroller = useRef<HTMLDivElement>(null);
  const header = useRef<HTMLButtonElement>(null);
  const minute = useNow(now, hosts.some((host) => (host.tracker ?? []).length > 0));
  // A started item says "No answer yet" once its agent has been idle for long enough.
  const tick = useUnansweredTick(hosts.flatMap((host) => (host.tracker ?? []).map((item) => ({
    idleSinceMs: item.start === null || item.owner === null ? undefined : idleSince(host, item.owner.terminal, item),
  }))));
  // Kept while only something else in the window changes: a long list takes some milliseconds.
  const view = useMemo(() => trackerView(hosts, now(), idleSince), [hosts, now, idleSince, minute, tick]);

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
  const held = useCallback((): boolean => pointerIn.current
    || place.current?.closest('nav')?.contains(document.activeElement) === true
    || (scroller.current !== null && rowRead(scroller.current) !== null), []);
  useEffect(() => {
    const rail = place.current?.closest('nav');
    if (!rail) return;
    // The focus that moves within the rail is at its new place once the event is over.
    const left = () => queueMicrotask(() => { if (!held()) grow(); });
    const over = () => { pointerIn.current = true; };
    const moved = ({ clientX, clientY }: PointerEvent) => { pointer.current = { x: clientX, y: clientY }; };
    const out = () => { pointerIn.current = false; pointer.current = null; left(); };
    // A double click that began in the section ends there: its first half may have put a space row under the pointer.
    let began = false;
    const clicked = (event: MouseEvent) => {
      if (event.detail <= 1) began = event.target instanceof Node && place.current?.contains(event.target) === true;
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
    within: () => ({ pointer: pointerIn.current, focus: place.current?.closest('nav')?.contains(document.activeElement) === true }),
  }), [grow, held]);
  const after = (before: unknown): void => {
    drawnNow.current = true;
    queueMicrotask(() => { drawnNow.current = false; });
    const own = ownPress.current;
    ownPress.current = false;
    if (place.current === null) return;
    // With what they read gone and the user elsewhere, no event would let go of the height later.
    if (own || before === null || !held()) grow();
    else keepHeight(place.current, before as SectionBefore);
  };

  return (
    <>
      <BeforeUpdate read={section.before} after={after} />
      <div ref={place} className="tracker-place">{(view.groups.length > 0 || view.unsent.length > 0) && <section className="tracker" aria-label="Tracker">
        <h2>
          <button ref={header} type="button" aria-expanded={!folded} aria-controls={id} onClick={() => { ownPress.current = true; setFolded(!folded); }}>
            <span aria-hidden="true">{folded ? '▸' : '▾'}</span>
            <span className="tracker-name">Tracker</span>
            {view.waiting > 0 && (
              <span className="tracker-count" title={`${view.waiting} waiting for you`}>
                {view.waiting}<span className="visually-hidden"> waiting for you</span>
              </span>
            )}
          </button>
        </h2>
        <div ref={scroller} id={id} className="tracker-body" hidden={folded}>
          {view.unsent.map((line) => <p key={line} className="tracker-unsent">{line}</p>)}
          <TrackerList
            view={view}
            port={port}
            openUrlPort={openUrlPort}
            onShowTerminal={onShowTerminal}
            onShowSpace={onShowSpace}
            folds={folds}
            onFold={(status, open) => setFolds((current) => new Map(current).set(status, open))}
            scroller={scroller}
            section={section}
            header={header}
          />
        </div>
      </section>}</div>
      <p className="visually-hidden" role="status">{said.text}</p>
    </>
  );
});
