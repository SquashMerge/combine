/**
 * A press in the Tracker that leads into a space (#503). On a question, the app goes to its panel,
 * opens its thread there and focuses Answer. On a link, it shows the panel, or opens the file in
 * its panel. It is the window's current press (`currentPress`) as any other, but may have to wait for
 * another space's layout and panels first, and ends at a key too, so nothing comes under their keys.
 */
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { type LayoutTab, layoutTiles } from '../model/layout';
import { panelHolder } from '../model/layoutTabs';
import type { PanelList } from '../model/panels';
import { type SpaceKey, sameSpace, spaceKeyId } from '../model/space';
import { type PlaceInSpace, type QuestionRow, questionKey } from '../model/tracker';
import { type HostView, isConnected } from '../model/hosts';
import type { DecimalU64 } from '../model/ids';
import { listed } from '../panels/RequestThread';
import type { Press, Presses } from './currentPress';
import { forModal } from './recordsModalQueue';
import { READ_ONLY_TITLE } from './TileTree';
import type { ShellThreads } from './usePanelThreads';

/** What a press in the Tracker still looks for. It is dropped with the press. */
interface Sought {
  press: Press;
  key: string;
  /** The question's, or `null` for a link. */
  request: DecimalU64 | null;
  link: PlaceInSpace | null;
  /** Set once the panel was asked into a tile or the records modal. */
  asked: boolean;
  /** Set once the tile that holds it was told to show it; its thread may still be on the way. */
  shown: boolean;
}

export interface PanelPressDeps {
  hosts: readonly HostView[];
  selectedRef: { readonly current: SpaceKey | null };
  /** Ends what an earlier choice still has pending: none takes the focus after this press. */
  endChoices: () => void;
  selectSpace: (space: SpaceKey) => void;
  threads: ShellThreads | undefined;
  /** The selected space's live layout and panel list, or `null` while either is still to come. */
  live: { tabs: readonly LayoutTab[]; shown: LayoutTab; panels: PanelList; readOnly: boolean } | null;
  focusedTile: string | null;
  /** The panel the records modal shows, if it is open. */
  modalPanel: string | null;
  presses: Presses;
  /** Changes with the presses. */
  version: number;
  /** Shows and focuses the press's panel in the tile that holds it, and ends the press unless it `goesOn`. */
  landPress: (press: Press, tabs: readonly LayoutTab[], tile: string, goesOn?: boolean) => void;
  addPanel: (press: Press, shown: LayoutTab) => void;
  sendReopen: (press: Press, tile: string | null) => void;
  askModal: (space: SpaceKey, panel: string) => void;
  /** Asks the host for the panel of a file, placed in the focused tile unless a tile holds it. */
  openFile: (press: Press, path: string) => void;
}

interface PanelPress {
  onQuestion: (row: QuestionRow) => void;
  onLink: (to: PlaceInSpace) => Promise<string | null>;
  gone: string | null;
}

export function usePanelPress(deps: PanelPressDeps): PanelPress {
  const seeking = useRef<Sought | null>(null);
  const [gone, setGone] = useState<string | null>(null);
  const newest = useRef(deps);
  newest.current = deps;
  const { presses, version } = deps;
  const soughtNow = () => {
    const sought = seeking.current;
    return sought !== null && sought.press === presses.current && sought.press.state === 'current' ? sought : null;
  };
  const sought = soughtNow();

  const press = useCallback((
    wanted: Pick<Sought, 'key' | 'request' | 'link'> & { space: SpaceKey; panel: string | null }, onEnd?: (why: string | null) => void,
  ) => {
    const { endChoices, selectSpace, selectedRef } = newest.current;
    const { space, panel, key, request, link } = wanted;
    endChoices();
    setGone(null);
    if (selectedRef.current === null || !sameSpace(selectedRef.current, space)) selectSpace(space);
    seeking.current = {
      press: newest.current.presses.begin({
        space, panel, layoutTab: null, lands: 'own', endsAtKey: true, ...(onEnd === undefined ? {} : { onEnd }),
      }),
      key, request, link, asked: false, shown: false,
    };
  }, []);
  const onQuestion = useCallback(({ key, hostId, question }: QuestionRow) => {
    press({ key, space: { hostId, path: question.space }, panel: question.panel, request: question.request, link: null });
  }, [press]);
  const onLink = useCallback((to: PlaceInSpace) => new Promise<string | null>((answer) => {
    // However the press ends, its row hears of it once: with a reason only for a refusal.
    press({ key: 'link', space: to.space, panel: to.kind === 'panel' ? to.panel : null, request: null, link: to }, answer);
  }), [press]);

  const store = deps.threads?.store;
  const arrived = useSyncExternalStore(
    store?.subscribe ?? never,
    () => {
      const now = soughtNow();
      return now !== null && now.press.panel !== null
        && store?.entry(now.press.space, now.press.panel).thread?.requests.some(({ id }) => id === now.request) === true;
    },
  );

  // The message is its row's: it goes with the row.
  const { hosts } = deps;
  useEffect(() => {
    const listedStill = hosts.some(({ hostId, questions }) =>
      hostId !== null && questions?.some((question) => questionKey(hostId, question) === gone));
    if (!listedStill) setGone(null);
  }, [hosts]);

  const { live, focusedTile, modalPanel } = deps;
  useEffect(() => {
    if (sought === null || soughtNow() !== sought) return;
    const { selectedRef, landPress, addPanel, sendReopen, askModal, openFile } = newest.current;
    const { press, request, link } = sought;
    const { space, panel } = press;
    const selected = selectedRef.current;
    if (selected === null || spaceKeyId(selected) !== spaceKeyId(space)) {
      presses.end();
      return;
    }
    if (link !== null && !hosts.some((host) => host.hostId === space.hostId && isConnected(host))) {
      presses.end();
      return;
    }
    if (live === null) return;
    press.layoutTab ??= live.shown.id;
    if (panel === null) {
      if (sought.asked || link?.kind !== 'file') return;
      sought.asked = true;
      if (live.readOnly) presses.refuse(press, READ_ONLY_TITLE);
      else openFile(press, link.path);
      return;
    }
    // Wherever the press stands: a tile may keep a panel that is no more, and one may go while
    // it is on its way into a tile. A file's may not be listed yet.
    const summary = live.panels.panels.find((candidate) => candidate.id === panel && candidate.state !== 'removed');
    const closed = live.panels.closedPanels.some((candidate) => candidate.id === panel);
    if (summary === undefined && !closed && link?.kind !== 'file') {
      if (link === null) setGone(sought.key);
      presses.refuse(press, link === null ? null : `The panel "${link.name}" isn't there any more`);
      return;
    }
    const holder = panelHolder(live.tabs, live.shown.id, panel);
    const inModal = holder === null && modalPanel === panel;
    if (holder === null && !inModal) {
      if (sought.asked) return;
      sought.asked = true;
      if (summary !== undefined && forModal(summary)) askModal(space, panel);
      // Into the focused tile, as the palette does; a read-only layout takes nothing.
      else if (live.readOnly) presses.refuse(press, READ_ONLY_TITLE);
      else if (closed) sendReopen(press, focusedTile !== null && layoutTiles(live.shown.root).has(focusedTile) ? focusedTile : null);
      else addPanel(press, live.shown);
      return;
    }
    if (request === null) {
      if (holder !== null) landPress(press, live.tabs, holder);
      else presses.landed(press);
      return;
    }
    if (holder !== null && !sought.shown) {
      sought.shown = true;
      landPress(press, live.tabs, holder, true);
    }
    if (!arrived || store === undefined) return;
    const { thread } = store.entry(space, panel);
    // Behind the modal of another panel, the focus stays in the modal.
    store.reveal(space, panel, request, listed(thread), modalPanel === null || modalPanel === panel);
    presses.landed(press);
  }, [version, live?.tabs, live?.shown.id, live?.panels, live?.readOnly, arrived, modalPanel, hosts]);

  return { onQuestion, onLink, gone };
}

const never = () => () => {};
