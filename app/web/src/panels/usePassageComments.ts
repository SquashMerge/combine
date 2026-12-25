/** Comments on the Markdown or the diagram a panel draws: where they are in it, and what picking a place does. */
import { useCallback, useLayoutEffect, useMemo, useSyncExternalStore } from 'react';
import type { DecimalU64, HostId } from '../model/ids';
import type { CommentAnchor, CommentReach, PanelThreads, PartAnchor, PassageAnchor, PickedBy, ThreadControls } from '../model/panelThreads';
import type { DrawnDiagram, DrawnNote } from '../model/passage';
import type { SpaceKey } from '../model/space';
import type { CardAction, CommentCard } from '../renderers/view/diffComments';
import { useCommentCards } from './commentCards';
import type { Drawing, Spot } from './drawing';

/** What a comment on a text or a diagram is on. */
export type DrawnAnchor = PassageAnchor | PartAnchor;

/** The threads, as a panel that draws Markdown or a diagram uses them. */
export interface TextThreads extends ThreadControls {
  reportText: (space: SpaceKey, panel: string, key: string, drawn: DrawnNote | DrawnDiagram | null) => void;
  reach: (space: SpaceKey, panel: string, go: CommentReach) => () => void;
}

/** A comment that has a place in the drawing. */
export interface PlacedComment {
  card: CommentCard<DrawnAnchor>;
  spot: Spot;
}

export interface PassageComments {
  placed: readonly PlacedComment[];
  /** What the open box is on. */
  picked: Spot | null;
  /** The comment open in the box, if it is a stored one. */
  editing: DecimalU64 | null;
  /** Opens the box on what was picked in the drawing; none where that isn't possible now. */
  pick: ((anchor: DrawnAnchor | null, by: PickedBy) => void) | undefined;
  act: (id: DecimalU64, action: CardAction) => void;
  /** The cards' buttons do nothing now, but for opening the list. */
  off: boolean;
  /** The panel goes to a comment by `go`, until the returned call. */
  reach: (go: (anchor: DrawnAnchor) => void) => () => void;
}

const isDrawn = (anchor: CommentAnchor | null): anchor is DrawnAnchor => anchor?.type === 'passage' || anchor?.type === 'part';
const nothing = () => () => {};

export function usePassageComments(
  threads: PanelThreads<TextThreads> | undefined,
  hostId: HostId,
  path: string,
  panel: string,
  connected: boolean,
  drawing: Drawing | null,
): PassageComments {
  const { space, store, box, online, out, cards, act, pickOn } = useCommentCards(threads, hostId, path, panel, connected, isDrawn);
  // The text is read only for a panel that has comments.
  const commented = useSyncExternalStore(store?.subscribe ?? nothing, () => {
    const entry = store?.entry(space, panel);
    return entry != null && ((entry.open && entry.comment !== null)
      || [...entry.thread?.drafts ?? [], ...entry.thread?.requests ?? []].some(({ anchor }) => anchor !== null));
  });
  useLayoutEffect(() => {
    if (store === undefined) return;
    if (!commented || drawing === null) store.reportText(space, panel, '', null);
    else store.reportText(space, panel, drawing.key, drawing.drawn);
  }, [commented, drawing, panel, space, store]);
  // In a layout effect too, so that it can't take away what a new instance reports in the same commit.
  useLayoutEffect(() => () => store?.reportText(space, panel, '', null), [panel, space, store]);

  const placed = useMemo(() => (drawing === null ? [] : cards.flatMap((card): PlacedComment[] => {
    const spot = drawing.find(card.anchor);
    return spot === null ? [] : [{ card, spot }];
  })), [cards, drawing]);
  const anchor = box != null && isDrawn(box.anchor) ? box.anchor : null;
  const picked = useMemo(() => (anchor === null || drawing === null ? null : drawing.find(anchor)), [anchor, drawing]);

  const pick = useMemo(() => (!online || out || drawing === null ? undefined : (picked: DrawnAnchor | null, by: PickedBy) => {
    if (picked !== null) pickOn(picked, by, false);
  }), [drawing, online, out, pickOn]);
  const reach = useCallback((go: (anchor: DrawnAnchor) => void) =>
    store?.reach(space, panel, (to) => { if (isDrawn(to)) go(to); }) ?? (() => {}), [panel, space, store]);
  return { placed, picked, editing: box?.id ?? null, pick, act, off: !online || out, reach };
}
