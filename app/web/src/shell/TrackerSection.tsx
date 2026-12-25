/**
 * The Tracker in the rail (#381): what the user's agents need from them, on every host. With no
 * items it draws nothing to see.
 */
import { memo, useId, useMemo, useRef, useState } from 'react';
import type { OpenUrlPort, TerminalActionPort } from '../ipc/port';
import type { HostView, ItemStatus } from '../model/hosts';
import type { TermId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import { type IdleSince, trackerView, waitingText } from '../model/tracker';
import { useUnansweredTick } from '../panels/RequestThread';
import { useNow } from '../panels/useNow';
import { TrackerList } from './TrackerList';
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
  const minute = useNow(now);
  // A started item says "No answer yet" once its agent has been idle for long enough.
  const tick = useUnansweredTick(hosts.flatMap((host) => (host.tracker ?? []).map((item) => ({
    idleSinceMs: item.start === null || item.owner === null ? undefined : idleSince(host, item.owner.terminal, item),
  }))));
  // Kept while only something else in the window changes: a long list takes some milliseconds.
  const view = useMemo(() => trackerView(hosts, now(), idleSince), [hosts, now, idleSince, minute, tick]);

  // Only a change of the number is said, so the first one the app sees isn't.
  const [said, setSaid] = useState({ waiting: view.waiting, text: '' });
  if (said.waiting !== view.waiting) setSaid({ waiting: view.waiting, text: waitingText(view.waiting) });

  return (
    <>
      {view.groups.length > 0 && <section className="tracker" aria-label="Tracker">
        <h2>
          <button ref={header} type="button" aria-expanded={!folded} aria-controls={id} onClick={() => setFolded(!folded)}>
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
          <TrackerList
            view={view}
            port={port}
            openUrlPort={openUrlPort}
            onShowTerminal={onShowTerminal}
            onShowSpace={onShowSpace}
            folds={folds}
            onFold={(status, open) => setFolds((current) => new Map(current).set(status, open))}
            scroller={scroller}
            header={header}
          />
        </div>
      </section>}
      <p className="visually-hidden" role="status">{said.text}</p>
    </>
  );
});
