/** Comments on the Markdown, the diagram or the record's texts a panel draws: where they are in it, and what picking a place does. */
import { useCallback, useLayoutEffect, useMemo, useSyncExternalStore } from 'react';
import type { DecimalU64, HostId } from '../model/ids';
import type { CommentAnchor, CommentReach, PanelThreads, PartAnchor, PassageAnchor, PickedBy, ThreadControls } from '../model/panelThreads';
import type { DrawnTexts } from '../model/itemTexts';
import type { DrawnDiagram, DrawnNote } from '../model/passage';
import type { SpaceKey } from '../model/space';
import type { CardAction, CommentCard } from '../renderers/view/diffComments';
import { useCommentCards } from './commentCards';
import type { Drawing, Spot } from './drawing';

/** What a comment on a text or a diagram is on. */
export type DrawnAnchor = PassageAnchor | PartAnchor;

/** The threads, as a panel that draws Markdown or a diagram uses them. */
export interface TextThreads extends ThreadControls {
  reportText: (space: SpaceKey, panel: string, key: string, drawn: DrawnNote | DrawnDiagram | DrawnTexts | null) => void;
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

/** The comments a drawing can have, whichever store holds them. */
export interface TextComments {
  cards: readonly CommentCard<DrawnAnchor>[];
  /** What the open box is on. */
  picked: DrawnAnchor | null;
  editing: DecimalU64 | null;
  /** There are comments, on this or on something else: only then is the text read. */
  commented: boolean;
  pick: ((anchor: DrawnAnchor, by: PickedBy) => void) | undefined;
  act: (id: DecimalU64, action: CardAction) => void;
  off: boolean;
  /** Says what is drawn, or with `null` that nothing is. */
  report: (key: string, drawn: Drawing['drawn']) => void;
  reach: PassageComments['reach'];
}

const isDrawn = (anchor: CommentAnchor | null): anchor is DrawnAnchor =>
  anchor?.type === 'part' || (anchor?.type === 'passage' && anchor.of === undefined);
/** On a text of an issue or a pull request. */
export const isItemText = (anchor: CommentAnchor | null): anchor is PassageAnchor => anchor?.type === 'passage' && anchor.of !== undefined;
const nothing = () => () => {};

/** The comments of a panel's thread that `isOn` takes. `isOn` never changes. */
export function useTextComments(
  threads: PanelThreads<TextThreads> | undefined,
  hostId: HostId,
  path: string,
  panel: string,
  connected: boolean,
  isOn: (anchor: CommentAnchor | null) => anchor is DrawnAnchor = isDrawn,
): TextComments {
  const { space, store, box, online, out, cards, act, pickOn } = useCommentCards(threads, hostId, path, panel, connected, isOn);
  const commented = useSyncExternalStore(store?.subscribe ?? nothing, () => {
    const entry = store?.entry(space, panel);
    return entry != null && ((entry.open && entry.comment !== null)
      || [...entry.thread?.drafts ?? [], ...entry.thread?.requests ?? []].some(({ anchor }) => anchor !== null));
  });
  const report = useCallback((key: string, drawn: Drawing['drawn']) => store?.reportText(space, panel, key, drawn), [panel, space, store]);
  const reach = useCallback((go: (anchor: DrawnAnchor) => void) =>
    store?.reach(space, panel, (to) => { if (isOn(to)) go(to); }) ?? (() => {}), [isOn, panel, space, store]);
  const pick = useMemo(() => (!online || out ? undefined
    : (anchor: DrawnAnchor, by: PickedBy) => pickOn(anchor, by, false)), [online, out, pickOn]);
  const picked = box != null && isOn(box.anchor) ? box.anchor : null;
  const editing = box?.id ?? null;
  const off = !online || out;
  return useMemo(() => ({ cards, picked, editing, commented, pick, act, off, report, reach }),
    [act, cards, commented, editing, off, pick, picked, reach, report]);
}

/** Where the comments are in the drawing, which their store is told of. */
export function usePlacedComments(comments: TextComments | undefined, drawing: Drawing | null): PassageComments | undefined {
  const { cards, picked: anchor, commented = false, pick: pickOn, report } = comments ?? {};
  useLayoutEffect(() => {
    if (!commented || drawing === null) report?.('', null);
    else report?.(drawing.key, drawing.drawn);
  }, [commented, drawing, report]);
  // In a layout effect too, so that it can't take away what a new instance reports in the same commit.
  useLayoutEffect(() => () => report?.('', null), [report]);

  const placed = useMemo(() => (drawing === null ? [] : (cards ?? []).flatMap((card): PlacedComment[] => {
    const spot = drawing.find(card.anchor);
    return spot === null ? [] : [{ card, spot }];
  })), [cards, drawing]);
  const picked = useMemo(() => (anchor == null || drawing === null ? null : drawing.find(anchor)), [anchor, drawing]);
  const pick = useMemo(() => (pickOn === undefined || drawing === null ? undefined : (picked: DrawnAnchor | null, by: PickedBy) => {
    if (picked !== null) pickOn(picked, by);
  }), [drawing, pickOn]);
  return comments === undefined ? undefined
    : { placed, picked, editing: comments.editing, pick, act: comments.act, off: comments.off, reach: comments.reach };
}

export const usePassageComments = (
  threads: PanelThreads<TextThreads> | undefined, hostId: HostId, path: string, panel: string, connected: boolean, drawing: Drawing | null,
): PassageComments => usePlacedComments(useTextComments(threads, hostId, path, panel, connected), drawing)!;
