/** Comments on the diff a panel draws: what its cards say, and what picking lines and their buttons do. */
import { useCallback, useMemo } from 'react';
import type { HostId } from '../model/ids';
import {
  type CommentAnchor, type CommentReach, type DiffAnchor, type DiffSubject, type PanelThreads, type ThreadControls,
  ADDRESS_TEXT, linesFixed,
} from '../model/panelThreads';
import type { SpaceKey } from '../model/space';
import type { DiffComments, DrawnDiff, GoTo } from '../renderers/view/diffComments';
import { useCommentCards } from './commentCards';

/** The threads, as a panel that draws a diff uses them. */
export interface DiffThreads extends ThreadControls {
  report: (space: SpaceKey, panel: string, drawn: DrawnDiff | null) => void;
  /** The worktree whose changes the panel shows, null for the space's folder: requests name it. */
  looksAt: (space: SpaceKey, panel: string, worktree: string | null) => void;
  reach: (space: SpaceKey, panel: string, go: CommentReach) => () => void;
}

const isDiff = (anchor: CommentAnchor | null): anchor is DiffAnchor => anchor?.type === 'diff';

/** What lets the panel's drawn diff be commented on; `undefined` where it can't be. */
export function useDiffComments(
  threads: PanelThreads<DiffThreads> | undefined,
  hostId: HostId,
  path: string,
  panel: string,
  subject: DiffSubject | null,
  connected: boolean,
): DiffComments | undefined {
  const { space, store, box, online, out, cards, act, pickOn } = useCommentCards(threads, hostId, path, panel, connected, isDiff);
  const anchor = box != null && isDiff(box.anchor) ? box.anchor : undefined;
  const fixed = linesFixed(box);
  const picked = useMemo(() => (anchor === undefined ? null : { anchor, fixed }), [anchor, fixed]);
  const report = useCallback((diff: DrawnDiff | null) => store?.report(space, panel, diff), [panel, space, store]);
  const reach = useCallback(
    (go: GoTo) => store?.reach(space, panel, (to, thread) => { if (isDiff(to)) go(to, thread); }) ?? (() => {}), [panel, space, store],
  );
  const pick = useMemo((): DiffComments['pick'] => (!online ? undefined
    : (lines, how) => pickOn(lines, how.by, how.extended)), [online, pickOn]);
  const address = useMemo((): DiffComments['address'] => (!online ? undefined
    : (lines, by) => pickOn(lines, by, false, ADDRESS_TEXT)), [online, pickOn]);
  return useMemo(
    () => (store === undefined ? undefined : { subject, picked, pick, address, report, reach, cards, cardsOff: !online || out, act }),
    [act, address, cards, online, out, pick, picked, reach, report, store, subject],
  );
}
