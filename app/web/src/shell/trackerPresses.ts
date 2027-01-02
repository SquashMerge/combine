/**
 * The user's presses on Tracker items: Start, Done and the like, and links. The window has one set of
 * them, so that an answer that comes once the popup is closed shows in the item's row.
 */
import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { OpenUrlPort, TerminalActionPort } from '../ipc/port';
import { type ItemAction, TerminalActionError } from '../model/terminalActions';
import type { TrackerItem } from '../model/hosts';
import { type ItemLinkView, type PlaceInSpace, type TrackerRow, type TrackerView, itemRows } from '../model/tracker';

/** A press on an item and what came of it. It counts for the status the item had then only. */
export interface ItemPress {
  statusMs: number;
  out: boolean;
  error: string | null;
  /** How the item's Start, its answer or its postponement stood when it was pressed: once that changes, the error is old. */
  stood?: string;
  /** The host said that the item has changed: the error is about the item as it is drawn next, and goes with the change after that. */
  fresh?: true;
}

export interface ItemPresses {
  pressOf: (row: TrackerRow) => ItemPress | null;
  /** `onRefused` runs before the reason is drawn, and `onTaken` once the daemon took it, unless a newer press took this one's place. */
  act: (row: TrackerRow, action: ItemAction, onRefused?: () => void, onTaken?: () => void) => void;
  /** Follows a link; `onAnswer` runs before what is drawn of the item changes. */
  follow: (row: TrackerRow, to: ItemLinkView['to'], onAnswer?: () => void) => Promise<void>;
}

/** The newest presses of an item by their number: an answer to an older one says nothing any more. */
interface Newest {
  act: number;
  /** Whether that Start, Done or Reopen has no answer yet. */
  out: boolean;
  page: number;
}

const stoodOf = (item: TrackerItem): string => JSON.stringify([item.wait, item.start, item.startPress, item.answer, item.answerPress, item.postponedUntilMs]);

/** The same map if it holds nothing but `keys`. */
const onlyMap = <T,>(all: ReadonlyMap<string, T>, keys: ReadonlyMap<string, unknown>): ReadonlyMap<string, T> =>
  [...all.keys()].every((key) => keys.has(key)) ? all : new Map([...all].filter(([key]) => keys.has(key)));

export function useItemPresses({ view, port, openUrlPort, onShowLink }: {
  /** Every item there is. */
  view: TrackerView;
  port: Pick<TerminalActionPort, 'actOnItem'> | undefined;
  openUrlPort: OpenUrlPort | undefined;
  /** Shows a panel or a file of a space. Resolves to why it couldn't, or `null`. */
  onShowLink: (to: PlaceInSpace) => Promise<string | null>;
}): ItemPresses {
  const [presses, setPresses] = useState<ReadonlyMap<string, ItemPress>>(new Map());
  const calls = useRef(0);
  const newestOf = useRef<ReadonlyMap<string, Newest>>(new Map());
  // The newest action of an item until it is answered, also once the item has gone: an older one's answer says nothing.
  const waitsFor = useRef(new Map<string, number>());
  // What the user pressed goes with its item.
  const items = useMemo(() => new Map(view.groups.flatMap(({ rows }) => itemRows(rows).map((row) => [row.key, row.item] as const))), [view]);
  const [known, setKnown] = useState(items);
  if (known !== items) {
    setKnown(items);
    setPresses(onlyMap(presses, items));
  }
  // The list with the change came before the refusal, but may be drawn only now.
  if ([...presses.values()].some((press) => press.fresh)) {
    setPresses(new Map([...presses].flatMap(([key, press]) => {
      const item = items.get(key);
      if (item === undefined) return [];
      const { fresh, ...rest } = press;
      return [[key, fresh ? { ...rest, statusMs: item.statusMs, stood: stoodOf(item) } : press] as const];
    })));
  }
  const now = useRef({ items, presses, port, openUrlPort, onShowLink });
  useLayoutEffect(() => {
    now.current = { items, presses, port, openUrlPort, onShowLink };
    newestOf.current = onlyMap(newestOf.current, items);
  });

  const settle = useCallback((row: TrackerRow, press: Omit<ItemPress, 'statusMs'>): void => {
    setPresses((current) => new Map(current).set(row.key, { ...press, statusMs: row.item.statusMs }));
  }, []);

  const act = useCallback<ItemPresses['act']>((row, action, onRefused, onTaken) => {
    const { port: to } = now.current;
    if (row.session === null || to === undefined) return;
    settle(row, { out: true, error: null });
    calls.current += 1;
    const call = calls.current;
    const note = (out: boolean) => {
      newestOf.current = new Map(newestOf.current).set(row.key, { page: 0, ...newestOf.current.get(row.key), act: call, out });
    };
    note(true);
    waitsFor.current.set(row.key, call);
    /** Whether this is still the item's newest press. */
    const answered = (): boolean => {
      if (waitsFor.current.get(row.key) !== call) return false;
      waitsFor.current.delete(row.key);
      return true;
    };
    to.actOnItem(row.hostId, row.item.id, action, row.session).then(
      () => {
        if (!answered()) return;
        // An item that has gone meanwhile has no press left to settle, but its action was taken all the same.
        if (newestOf.current.has(row.key)) {
          note(false);
          settle(row, { out: false, error: null });
        }
        onTaken?.();
      },
      (cause: unknown) => {
        if (!answered() || !newestOf.current.has(row.key)) return;
        note(false);
        onRefused?.();
        settle(row, {
          out: false,
          error: cause instanceof Error ? cause.message : String(cause),
          ...(cause instanceof TerminalActionError && cause.code === 'item_changed' ? { fresh: true }
            : action.type === 'done' || action.type === 'reopen' ? {} : { stood: stoodOf(row.item) }),
        });
      },
    );
  }, [settle]);

  const follow = useCallback<ItemPresses['follow']>(async (row, to, onAnswer) => {
    calls.current += 1;
    const call = calls.current;
    newestOf.current = new Map(newestOf.current).set(row.key, { act: 0, out: false, ...newestOf.current.get(row.key), page: call });
    let failed: string | null;
    if (to.kind !== 'page') failed = await now.current.onShowLink(to);
    else failed = (await now.current.openUrlPort?.openUrl(to.address)) === false ? "Couldn't open the page in the browser." : null;
    const newest = newestOf.current.get(row.key);
    if (newest?.page !== call || newest.out || newest.act > call) return;
    if (now.current.items.get(row.key)?.statusMs !== row.item.statusMs) return;
    if (failed === null && (now.current.presses.get(row.key)?.error ?? null) === null) return;
    onAnswer?.();
    settle(row, { out: false, error: failed });
  }, [settle]);

  return useMemo(() => ({
    act,
    follow,
    pressOf: (row) => {
      const press = presses.get(row.key);
      if (press === undefined || press.statusMs !== row.item.statusMs) return null;
      const old = press.stood !== undefined && press.stood !== stoodOf(row.item);
      return old && press.error !== null ? null : press;
    },
  }), [act, follow, presses]);
}
