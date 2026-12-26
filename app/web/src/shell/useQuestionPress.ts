/**
 * A press on a question in the Tracker (#503): the app goes to the question's panel, opens its
 * thread there and focuses Answer. A panel of another space waits for that space's layout and
 * panels, and whatever the user does meanwhile drops the press, so nothing comes under their keys.
 */
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { type LayoutTab, layoutTiles } from '../model/layout';
import { panelHolder } from '../model/layoutTabs';
import type { PanelList } from '../model/panels';
import { type SpaceKey, sameSpace, spaceKeyId } from '../model/space';
import { type QuestionRow, questionKey } from '../model/tracker';
import type { HostView } from '../model/hosts';
import type { DecimalU64 } from '../model/ids';
import { listed } from '../panels/RequestThread';
import { forModal } from './recordsModalQueue';
import type { ShellThreads } from './usePanelThreads';

interface Sought {
  key: string;
  /** Which press this is: a late refusal ends its own only. */
  number: number;
  space: SpaceKey;
  panel: string;
  request: DecimalU64;
  /** Set once the panel was asked into a tile or the records modal. */
  asked: boolean;
  /** Set once the tile that holds it was told to show it; its thread may still be on the way. */
  shown: boolean;
}

export interface QuestionPressDeps {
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
  showPanel: (space: SpaceKey, panel: string, tile: string | null, onRefused?: () => void) => void;
  reopenPanel: (space: SpaceKey, panel: string, tile: string | null, onRefused?: () => void) => void;
  askModal: (space: SpaceKey, panel: string) => void;
}

const MODIFIERS: ReadonlySet<string> = new Set(['Shift', 'Control', 'Alt', 'Meta', 'CapsLock']);

/** Calls `moved` at the user's next press or key. */
function watchUser(moved: () => void): () => void {
  const own = new AbortController();
  const options = { capture: true, signal: own.signal };
  // The second half of a double click on the row is still that press.
  window.addEventListener('mousedown', (event) => { if (event.detail <= 1) moved(); }, options);
  window.addEventListener('keydown', (event) => { if (!event.repeat && !MODIFIERS.has(event.key)) moved(); }, options);
  // Dictation and the Edit menu type with no key.
  window.addEventListener('beforeinput', moved, options);
  return () => own.abort();
}

export function useQuestionPress(deps: QuestionPressDeps): { press: (row: QuestionRow) => void; gone: string | null } {
  const [sought, setSought] = useState<Sought | null>(null);
  const [gone, setGone] = useState<string | null>(null);
  const newest = useRef(deps);
  newest.current = deps;
  const presses = useRef(0);

  const press = useCallback(({ key, hostId, question }: QuestionRow) => {
    const { endChoices, selectSpace, selectedRef } = newest.current;
    const space = { hostId, path: question.space };
    endChoices();
    setGone(null);
    if (selectedRef.current === null || !sameSpace(selectedRef.current, space)) selectSpace(space);
    presses.current += 1;
    setSought({ key, number: presses.current, space, panel: question.panel, request: question.request, asked: false, shown: false });
  }, []);

  useEffect(() => (sought === null ? undefined : watchUser(() => setSought(null))), [sought?.key]);

  const store = deps.threads?.store;
  const arrived = useSyncExternalStore(
    store?.subscribe ?? never,
    () => sought !== null && store?.entry(sought.space, sought.panel).thread?.requests.some(({ id }) => id === sought.request) === true,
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
    if (sought === null) return;
    const { selectedRef, showPanel, reopenPanel, askModal } = newest.current;
    const { space, panel, request } = sought;
    const selected = selectedRef.current;
    if (selected === null || spaceKeyId(selected) !== spaceKeyId(space)) {
      setSought(null);
      return;
    }
    if (live === null) return;
    // Wherever the press stands: a tile may keep a panel that is no more, and one may go while
    // it is on its way into a tile.
    const summary = live.panels.panels.find((candidate) => candidate.id === panel && candidate.state !== 'removed');
    const closed = live.panels.closedPanels.some((candidate) => candidate.id === panel);
    if (summary === undefined && !closed) {
      setGone(sought.key);
      setSought(null);
      return;
    }
    const holder = panelHolder(live.tabs, live.shown.id, panel);
    const inModal = holder === null && modalPanel === panel;
    if (holder === null && !inModal) {
      if (sought.asked) return;
      const refused = () => setSought((current) => (current?.number === sought.number ? null : current));
      // Before the call: one that refuses at once is heard after this.
      setSought({ ...sought, asked: true });
      if (summary !== undefined && forModal(summary)) askModal(space, panel);
      // Into the focused tile, as the palette does; a read-only layout takes nothing.
      else if (live.readOnly) {
        setSought(null);
        return;
      } else if (closed) reopenPanel(space, panel, focusedTile !== null && layoutTiles(live.shown.root).has(focusedTile) ? focusedTile : null, refused);
      else showPanel(space, panel, null, refused);
      return;
    }
    if (holder !== null && !sought.shown) showPanel(space, panel, holder);
    if (!arrived || store === undefined) {
      if (holder !== null && !sought.shown) setSought({ ...sought, shown: true });
      return;
    }
    const { thread } = store.entry(space, panel);
    // Behind the modal of another panel, the focus stays in the modal.
    store.reveal(space, panel, request, listed(thread), modalPanel === null || modalPanel === panel);
    setSought(null);
  }, [sought, live?.tabs, live?.shown.id, live?.panels, live?.readOnly, arrived, modalPanel]);

  return { press, gone };
}

const never = () => () => {};
