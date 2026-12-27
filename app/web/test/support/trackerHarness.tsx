/** The Tracker in the rail and in a tile with its popup, wired as the app does it (#540). */
import { type ReactNode, useState } from 'react';
import type { HostView } from '../../src/model/hosts';
import type { SpaceKey } from '../../src/model/space';
import type { IdleSince, TrackerView } from '../../src/model/tracker';
import { TrackerPopup } from '../../src/shell/TrackerPopup';
import { type ItemPresses, useItemPresses } from '../../src/shell/trackerPresses';
import { TRACKER_RAIL_STATE, TrackerSection, showWaiting } from '../../src/shell/TrackerSection';
import { TRACKER_TILE_STATE, TrackerTile } from '../../src/shell/TrackerTile';
import type { PopupBox } from '../../src/model/popupBox';
import { useTrackerPopup } from '../../src/shell/useTrackerPopup';
import { useTrackerView } from '../../src/shell/useTrackerView';
import { HOST_A } from './snapshots';
import { NOW, WIDGETS } from './trackerItems';

type Port = Parameters<typeof useItemPresses>[0];
type Tile = Parameters<typeof TrackerTile>[0];

export interface HarnessProps {
  hosts: readonly HostView[];
  in: 'rail' | 'tile' | 'both';
  port: NonNullable<Port['port']>;
  openUrlPort: NonNullable<Port['openUrlPort']>;
  onShowLink?: Port['onShowLink'] | undefined;
  onShowTerminal?: Tile['onShowTerminal'] | undefined;
  onShowSpace?: Tile['onShowSpace'] | undefined;
  onShowQuestion?: Tile['onShowQuestion'] | undefined;
  goneQuestion?: string | null | undefined;
  space?: SpaceKey | null | undefined;
  idleSince?: IdleSince | undefined;
  now?: (() => number) | undefined;
  filter?: 'all' | 'space' | 'agent' | undefined;
  selected?: Tile['selected'] | undefined;
  /** Puts the section into a rail; `asked` is the press on a space's number. */
  rail?: ((section: ReactNode, view: TrackerView, asked: () => void) => ReactNode) | undefined;
}

const HERE: SpaceKey = { hostId: HOST_A, path: WIDGETS };
const nothing = () => {};
const atNow = () => NOW;
const noAnswer = async () => null;

export function TrackerHarness({
  hosts, in: where, port, openUrlPort, onShowLink = noAnswer, onShowTerminal = nothing, onShowSpace = nothing,
  onShowQuestion = nothing, goneQuestion, space = HERE, idleSince, now = atNow,
  filter, selected = null, rail: place = (section) => section,
}: HarnessProps) {
  const view = useTrackerView(hosts, now, idleSince);
  const presses: ItemPresses = useItemPresses({ view, port, openUrlPort, onShowLink });
  const [rail, setRail] = useState(TRACKER_RAIL_STATE);
  const [tile, setTile] = useState(filter === undefined ? TRACKER_TILE_STATE : { ...TRACKER_TILE_STATE, filter });
  const [box, setBox] = useState<PopupBox | null>(null);
  const popup = useTrackerPopup(nothing);
  return (
    <>
      <div inert={popup.opened !== null} style={{ display: 'contents' }}>
        {where !== 'tile' && place(
          <TrackerSection view={view} space={space} presses={presses} onOpen={popup.openFromRail} goneQuestion={goneQuestion} state={rail} onState={setRail} now={now} />,
          view, () => setRail(showWaiting),
        )}
        {where !== 'rail' && (
          <TrackerTile
            view={view} space={space ?? HERE} selected={selected} presses={presses} onOpen={popup.openFromTile} goneQuestion={goneQuestion}
            onShowTerminal={onShowTerminal} onShowSpace={onShowSpace} onShowQuestion={onShowQuestion} state={tile} onState={setTile} now={now}
          />
        )}
      </div>
      {popup.opened !== null && (
        <TrackerPopup
          opened={popup.opened.entry} view={view} presses={presses} placement={{ box, onBox: setBox }} now={now}
          onClose={() => popup.close()}
          onShowPlace={(place) => popup.close(() => {
            if (place.kind === 'terminal') onShowTerminal(place.space, place.terminal);
            else if (place.kind === 'space') onShowSpace(place.space);
          })}
          onShowQuestion={(row) => popup.close(() => onShowQuestion(row))}
          onFollowInto={(row, to) => popup.close(() => void presses.follow(row, to))}
        />
      )}
    </>
  );
}
