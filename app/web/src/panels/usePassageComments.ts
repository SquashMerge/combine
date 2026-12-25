/** Comments on the Markdown a panel draws: where their passages are in it, and what picking one does. */
import { useCallback, useEffect, useLayoutEffect, useMemo, useSyncExternalStore } from 'react';
import type { DecimalU64, HostId } from '../model/ids';
import type { CommentAnchor, CommentReach, PanelThreads, PassageAnchor, PickedBy, ThreadControls } from '../model/panelThreads';
import { type DrawnDiagram, type DrawnNote, type PassageRange, passageAt, placePassage } from '../model/passage';
import type { SpaceKey } from '../model/space';
import type { CardAction, CommentCard } from '../renderers/view/diffComments';
import { useCommentCards } from './commentCards';
import type { MarkdownDrawing } from './drawing';

/** The threads, as a panel that draws Markdown or a diagram uses them. */
export interface TextThreads extends ThreadControls {
  reportText: (space: SpaceKey, panel: string, key: string, drawn: DrawnNote | DrawnDiagram | null) => void;
  reach: (space: SpaceKey, panel: string, go: CommentReach) => () => void;
}

/** A comment whose passage has a place in the drawing. */
export interface PlacedPassage {
  card: CommentCard<PassageAnchor>;
  place: PassageRange;
  /** Other words stand there now, or none. */
  changed: boolean;
}

export interface PassageComments {
  placed: readonly PlacedPassage[];
  /** The passage the open box is on. */
  picked: PassageRange | null;
  /** The comment open in the box, if it is a stored one. */
  editing: DecimalU64 | null;
  /** Opens the box on a part of the drawing's text; none where that isn't possible now. */
  pick: ((start: number, end: number, by: PickedBy) => void) | undefined;
  act: (id: DecimalU64, action: CardAction) => void;
  /** The cards' buttons do nothing now, but for opening the list. */
  off: boolean;
  /** The panel goes to a comment by `go`, until the returned call. */
  reach: (go: (anchor: PassageAnchor) => void) => () => void;
}

const isPassage = (anchor: CommentAnchor | null): anchor is PassageAnchor => anchor?.type === 'passage';
const nothing = () => () => {};
const noDiagram: DrawnDiagram = { type: 'part', parts: [] };

/** `diagram` is the revision of the diagram the panel draws, in place of a `drawing`. */
export function usePassageComments(
  threads: PanelThreads<TextThreads> | undefined,
  hostId: HostId,
  path: string,
  panel: string,
  connected: boolean,
  drawing: MarkdownDrawing | null,
  diagram: string | null,
): PassageComments {
  const { space, store, box, online, out, cards, act, pickOn } = useCommentCards(threads, hostId, path, panel, connected, isPassage);
  // The text is read only for a panel that has comments.
  const commented = useSyncExternalStore(store?.subscribe ?? nothing, () => {
    const entry = store?.entry(space, panel);
    return entry != null && ((entry.open && entry.comment !== null)
      || [...entry.thread?.drafts ?? [], ...entry.thread?.requests ?? []].some(({ anchor }) => anchor !== null));
  });
  useLayoutEffect(() => {
    if (store === undefined) return;
    if (!commented) store.reportText(space, panel, '', null);
    else if (drawing !== null) store.reportText(space, panel, `${drawing.file ?? ''}\n${drawing.revision}`, drawing.note);
    else store.reportText(space, panel, `diagram ${diagram ?? ''}`, diagram === null ? null : noDiagram);
  }, [commented, diagram, drawing, panel, space, store]);
  useEffect(() => () => store?.reportText(space, panel, '', null), [panel, space, store]);

  const placed = useMemo(() => (drawing === null ? [] : cards.flatMap((card): PlacedPassage[] => {
    const place = drawing.note === null ? null : placePassage(card.anchor, drawing.note);
    return place === null || !('first' in place) ? [] : [{ card, place, changed: place.at === 'changed' }];
  })), [cards, drawing]);
  const anchor = box != null && isPassage(box.anchor) ? box.anchor : null;
  const picked = useMemo(() => {
    if (anchor === null || drawing === null || drawing.note === null) return null;
    const place = placePassage(anchor, drawing.note);
    return 'first' in place ? place : null;
  }, [anchor, drawing]);

  const pick = useMemo(() => (!online || out || drawing === null ? undefined : (start: number, end: number, by: PickedBy) => {
    const picked = drawing.note === null ? null : passageAt(drawing.note, start, end);
    if (picked !== null) pickOn(picked, by, false);
  }), [drawing, online, out, pickOn]);
  const reach = useCallback((go: (anchor: PassageAnchor) => void) =>
    store?.reach(space, panel, (to) => { if (isPassage(to)) go(to); }) ?? (() => {}), [panel, space, store]);
  return { placed, picked, editing: box?.id ?? null, pick, act, off: !online || out, reach };
}
