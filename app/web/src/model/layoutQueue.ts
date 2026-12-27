import { type DecimalU64, compareDecimalU64 } from './ids';
import {
  type LayoutOp,
  type LayoutSnapshot,
  SPLIT_RATIO,
  type SplitDirection,
  allTiles,
  layoutTiles,
  opsTilesHeld,
  tabOfTile,
  tileHolding,
} from './layout';
import { tabPanels } from './layoutTabs';

export const STALE_NOTICE = "Layout changed elsewhere; your change wasn't applied.";
export const TAB_CHANGED = 'the tab changed in another window; try again';
export const TABS_CHANGED = 'the tabs changed in another window; try again';

const STALE_LAYOUT = 'stale_layout';

export type SendMutation = (base: DecimalU64, ops: LayoutOp[]) => Promise<DecimalU64>;

export interface LayoutQueueOptions {
  send: SendMutation;
  onNotice: (message: string) => void;
  newTileId?: () => string;
}

/**
 * What the held layout must show for an intent to be sent: `tile` exists and, when `panel` is
 * set, holds that panel. Checked before the first send and before a stale retry, so an intent
 * made against a layout another client has since changed is dropped rather than applied to
 * whatever the daemon finds. `exactly` asks for more: the tile's panels equal that list, in
 * order, so a batch that closes a tile or places a tab by index never meets a tile that changed.
 *
 * Of a layout tab it asks that `layoutTab` exists and, when `holds` is set, that its tiles hold
 * exactly those panel IDs, in any order. `tabOrder` asks for exactly those tabs in that order.
 */
export type LayoutRequirement =
  | { tile: string; panel?: string; exactly?: readonly string[] }
  | { layoutTab: string; holds?: readonly string[] }
  | { tabOrder: readonly string[] };

/**
 * The ops for an intent, worked out from the snapshot it is about to be sent against. `none` when
 * that layout leaves nothing to change, `stale` when it no longer takes the change.
 */
export type Replan = (snapshot: LayoutSnapshot) => LayoutOp[] | 'none' | 'stale';

interface Intent {
  ops: LayoutOp[];
  /** Replaces `ops` before the first send and before a stale retry, once `requires` holds. */
  replan?: Replan;
  requires: LayoutRequirement[];
  stale: boolean;
  /**
   * Called when the intent is given up on instead of applied, after its notice if it has one, or
   * when `replan` leaves nothing to send.
   */
  onRefused?: (message: string | null) => void;
  /** The caller shows the refusal itself: no notice, and `onRefused` gets the reason. */
  ownError?: boolean;
  /** Called when the daemon has applied the intent: its reply arrived with the layout holding it. */
  onApplied?: () => void;
}

/** What a caller hears of an intent's outcome: applied, or given up on. */
export interface IntentOutcome {
  onApplied?: () => void;
  /** Gets why, or null when a disconnect or a failed send ahead of it dropped it. */
  onRefused?: (message: string | null) => void;
}

/**
 * What a caller of a layout tab change hears. `onRefused` gets why it was given up on, for the
 * caller to show, or null when a disconnect or a failed send ahead of it dropped it.
 */
export interface TabOutcome {
  onApplied?: () => void;
  onRefused?: (message: string | null) => void;
}

interface InFlight {
  intent: Intent;
  base: DecimalU64;
  request: DecimalU64 | null;
}

type Reply = { kind: 'ok' } | { kind: 'error'; code: string; message: string };

function defaultNewTileId(): string {
  return `t-${crypto.randomUUID()}`;
}

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((value, i) => value === b[i]);
}

function holds({ tabs }: LayoutSnapshot, requirement: LayoutRequirement): boolean {
  if ('tabOrder' in requirement) return sameList(tabs.map((tab) => tab.id), requirement.tabOrder);
  if ('layoutTab' in requirement) {
    const tab = tabs.find((candidate) => candidate.id === requirement.layoutTab);
    if (tab === undefined) return false;
    return requirement.holds === undefined || sameList(tabPanels(tab).sort(), [...requirement.holds].sort());
  }
  const found = allTiles(tabs).get(requirement.tile);
  const { panel, exactly } = requirement;
  return (
    found !== undefined &&
    (panel === undefined || found.panels.includes(panel)) &&
    (exactly === undefined || sameList(found.panels, exactly))
  );
}

/**
 * Sends one space's layout intents one at a time. Each is based on the newest snapshot held, and
 * the reply to one releases the next. A `stale_layout` reply is retried once, as soon as a newer
 * snapshot than the base is held.
 */
export class LayoutQueue {
  private readonly send: SendMutation;
  private readonly onNotice: (message: string) => void;
  private readonly newTileId: () => string;
  private held: LayoutSnapshot | null = null;
  private readonly intents: Intent[] = [];
  private flight: InFlight | null = null;
  private waiting: { intent: Intent; base: DecimalU64 } | null = null;
  private readonly early = new Map<DecimalU64, Reply>();
  private generation = 0;

  constructor({ send, onNotice, newTileId = defaultNewTileId }: LayoutQueueOptions) {
    this.send = send;
    this.onNotice = onNotice;
    this.newTileId = newTileId;
  }

  /** A fresh ID, a different one on each call, for a tile a caller's own batch creates. */
  nextTileId(): string {
    return this.newTileId();
  }

  enqueue(
    ops: LayoutOp[],
    requires: LayoutRequirement[] = [],
    onRefused?: (message: string | null) => void,
    onApplied?: () => void,
    replan?: Replan,
  ): void {
    this.intents.push({
      ops,
      ...(replan === undefined ? {} : { replan }),
      requires,
      stale: false,
      ...(onRefused === undefined ? {} : { onRefused }),
      ...(onApplied === undefined ? {} : { onApplied }),
    });
    this.pump();
  }

  /**
   * Splits `tile` and returns the ID the new tile will have once the daemon applies it. `onRefused`
   * runs if the split is given up on, so a caller waiting for the new tile can stop waiting.
   */
  split(tile: string, dir: SplitDirection, panel: string | null = null, onRefused?: () => void): string {
    const newTile = this.newTileId();
    this.enqueue([{ op: 'split_tile', tile, dir, newTile, ratio: SPLIT_RATIO, panel }], [], onRefused);
    return newTile;
  }

  close(tile: string): void {
    this.enqueue([{ op: 'close_tile', tile }]);
  }

  /**
   * Puts the panel in the named tile. The tile must still exist: the daemon would put the panel
   * in the first tile instead. `outcome.onApplied` runs once the daemon has applied it, and
   * `outcome.onRefused` if it is given up on.
   */
  addPanelTo(panel: string, tile: string, outcome: IntentOutcome = {}): void {
    this.enqueue([{ op: 'add_panel', panel, tile }], [{ tile }], outcome.onRefused, outcome.onApplied);
  }

  /** Splits `tile` to the right and puts the panel in the new tile, as one batch. */
  openBeside(tile: string, panel: string, outcome: IntentOutcome = {}): void {
    const newTile = this.newTileId();
    this.enqueue([
      { op: 'split_tile', tile, dir: 'h', newTile, ratio: SPLIT_RATIO, panel: null },
      { op: 'add_panel', panel, tile: newTile },
    ], [], outcome.onRefused, outcome.onApplied);
  }

  /**
   * Adds `next` to the tile, then removes `previous` from that tile only. Sent only while the tile still holds
   * `previous`: once another client has moved it, or closed the tile, the daemon would refuse the
   * batch. `outcome.onApplied` runs
   * once the daemon has applied this re-pin, and `outcome.onRefused` if it is given up on.
   */
  replacePanel(previous: string, next: string, tile: string, outcome: IntentOutcome = {}): void {
    this.enqueue(
      [
        { op: 'add_panel', panel: next, tile },
        { op: 'remove_panel', panel: previous, tile },
      ],
      [{ tile, panel: previous }],
      outcome.onRefused,
      outcome.onApplied,
    );
  }

  /**
   * Sets the ratio of the split over `leaves`, every tile under it. `onRefused` runs if the change
   * is given up on, so a caller showing the ratio meanwhile can fall back to the layout's.
   */
  setRatio(leaves: string[], ratio: number, onRefused?: () => void): void {
    this.enqueue([{ op: 'set_ratio', leaves, ratio }], [], onRefused);
  }

  /**
   * Brings the tab to `tile`: moved from the tile of the same layout tab that holds it, else added.
   * The holder is the one in the layout the change is sent against, since a change queued ahead can
   * move the tab.
   */
  showPanelIn(panel: string, tile: string, outcome: IntentOutcome = {}): void {
    this.enqueue([], [{ tile }], outcome.onRefused, outcome.onApplied, ({ tabs }) => {
      const root = tabOfTile(tabs, tile)?.root;
      if (root === undefined) return 'stale';
      const holder = tileHolding(root, panel);
      if (holder === tile) return 'none';
      if (holder === null) return [{ op: 'add_panel', panel, tile }];
      const index = layoutTiles(root).get(tile)?.panels.length ?? 0;
      return [{ op: 'move_panel', panel, fromTile: holder, toTile: tile, index }];
    });
  }

  removePanel(panel: string, tile: string): void {
    this.enqueue([{ op: 'remove_panel', panel, tile }]);
  }

  /**
   * Appends a layout tab and returns the ID it will have once the daemon applies it. These four tab
   * changes report their own refusal through `outcome`.
   */
  addTab(outcome: TabOutcome = {}): string {
    const newTab = `lt-${crypto.randomUUID()}`;
    this.enqueueTab({ op: 'add_tab', newTab, newTile: this.newTileId() }, [], outcome);
    return newTab;
  }

  renameTab(tab: string, name: string | null, outcome: TabOutcome = {}): void {
    this.enqueueTab({ op: 'rename_tab', tab, name }, [{ layoutTab: tab }], outcome);
  }

  /** Sent only while the tab holds exactly `holds`, what the user was asked about. */
  closeTab(tab: string, holds: readonly string[], outcome: TabOutcome = {}): void {
    this.enqueueTab({ op: 'close_tab', tab }, [{ layoutTab: tab, holds }], outcome);
  }

  /** Sent only while the tabs are in `order`, the order `index` was worked out in. */
  moveTab(tab: string, index: number, order: readonly string[], outcome: TabOutcome = {}): void {
    this.enqueueTab({ op: 'move_tab', tab, index }, [{ tabOrder: order }], outcome);
  }

  private enqueueTab(op: LayoutOp, requires: LayoutRequirement[], { onApplied, onRefused }: TabOutcome): void {
    this.intents.push({
      ops: [op],
      requires,
      stale: false,
      ownError: true,
      ...(onApplied === undefined ? {} : { onApplied }),
      ...(onRefused === undefined ? {} : { onRefused }),
    });
    this.pump();
  }

  onSnapshot(request: DecimalU64 | null, snapshot: LayoutSnapshot): void {
    if (this.held === null || compareDecimalU64(snapshot.layoutRevision, this.held.layoutRevision) >= 0) {
      this.held = snapshot;
    }
    if (request !== null) this.reply(request, { kind: 'ok' });
    const { waiting, held } = this;
    if (waiting !== null && held !== null && compareDecimalU64(held.layoutRevision, waiting.base) > 0) {
      this.waiting = null;
      this.resend(waiting.intent);
    }
    this.pump();
  }

  onError(request: DecimalU64, code: string, message: string): void {
    this.reply(request, { kind: 'error', code, message });
    this.pump();
  }

  /**
   * The connection ended, or the queue is dropped: every intent not yet applied (in flight, waiting
   * for a newer layout, or queued) is given up on, with no notice, and its `onRefused` runs.
   */
  onDisconnected(): void {
    const dropped = [
      ...(this.flight === null ? [] : [this.flight.intent]),
      ...(this.waiting === null ? [] : [this.waiting.intent]),
      ...this.intents,
    ];
    this.generation += 1;
    this.held = null;
    this.intents.length = 0;
    this.flight = null;
    this.waiting = null;
    this.early.clear();
    for (const intent of dropped) intent.onRefused?.(null);
  }

  private reply(request: DecimalU64, reply: Reply): void {
    const { flight } = this;
    if (flight === null) return;
    if (flight.request === null) {
      this.early.set(request, reply);
      return;
    }
    if (flight.request !== request) return;
    this.flight = null;
    if (reply.kind === 'ok') {
      flight.intent.onApplied?.();
      return;
    }
    if (reply.code !== STALE_LAYOUT) {
      this.refuse(flight.intent, reply.message);
      return;
    }
    this.stale(flight);
  }

  private refuse(intent: Intent, message: string): void {
    if (intent.ownError !== true) this.onNotice(message);
    intent.onRefused?.(message);
  }

  private stale({ intent, base }: InFlight): void {
    if (intent.stale) {
      this.refuse(intent, STALE_NOTICE);
      return;
    }
    intent.stale = true;
    if (this.held !== null && compareDecimalU64(this.held.layoutRevision, base) > 0) {
      this.resend(intent);
    } else {
      this.waiting = { intent, base };
    }
  }

  private pump(): void {
    while (this.flight === null && this.waiting === null && this.held !== null) {
      const intent = this.intents.shift();
      if (intent === undefined) return;
      this.resend(intent);
    }
  }

  private resend(intent: Intent): void {
    const { held } = this;
    if (held === null) return;
    const unmet = intent.requires.find((requirement) => !holds(held, requirement));
    if (unmet !== undefined) {
      // A tab change says what changed; every other change has one notice.
      this.refuse(intent, 'tile' in unmet ? STALE_NOTICE : 'tabOrder' in unmet ? TABS_CHANGED : TAB_CHANGED);
      return;
    }
    const ops = intent.replan === undefined ? intent.ops : intent.replan(held);
    if (ops === 'none') {
      intent.onRefused?.(null);
      return;
    }
    if (ops === 'stale' || !opsTilesHeld(ops, held.tabs)) {
      this.refuse(intent, STALE_NOTICE);
      return;
    }
    const flight: InFlight = { intent, base: held.layoutRevision, request: null };
    this.flight = flight;
    const generation = this.generation;
    this.send(flight.base, ops).then(
      (request) => {
        if (generation !== this.generation) return;
        flight.request = request;
        const early = this.early.get(request);
        // Replies held while the request ID was unknown that aren't this one's are someone
        // else's: the next flight holds its own.
        this.early.clear();
        if (early === undefined) return;
        this.reply(request, early);
        this.pump();
      },
      (cause: unknown) => {
        if (generation !== this.generation) return;
        this.flight = null;
        this.early.clear();
        const dropped = this.intents.splice(0);
        this.refuse(intent, errorText(cause));
        for (const other of dropped) other.onRefused?.(null);
      },
    );
  }
}
