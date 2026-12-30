import { type MouseEvent, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import type { HostsSnapshot } from '../model/hosts';
import { type SpaceKey, sameSpace } from '../model/space';
import { type ActionSession, sameSession } from '../model/terminalActions';
import { type RailRow, sameRow } from './RailMenu';
import { SPACE_DRAG_THRESHOLD_PX } from './useSpaceDrag';

/** What a row stands for now. */
export interface NamedRow extends RailRow {
  session: ActionSession | null;
  /** The herdr spaces that the row of a space is known by. */
  herdr: string;
}

export interface NameClicks {
  /** On each mouse down on the button around a name. */
  pressed: (event: MouseEvent<HTMLElement>, row: NamedRow) => void;
  /** On each click of it, before what the click does. */
  clicked: (event: MouseEvent<HTMLElement>) => void;
  /** Whether a double click there is one on its name, and the row is what it was at the first press. */
  isDouble: (event: MouseEvent<HTMLElement>, row: NamedRow) => boolean;
  /** Whether the press under way belongs to another row than the one it is on, which it must not drag. */
  isElsewhere: () => boolean;
}

const NAME = '.space-name, .terminal-entry > .name';

type Pointed = globalThis.MouseEvent;
interface Place { x: number; y: number }
const plain = (event: Pointed): boolean => event.button === 0 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
const placeOf = (event: Pointed): Place => ({ x: event.clientX, y: event.clientY });
/** As far apart as makes a press a drag. */
const far = (a: Place, b: Place): boolean =>
  Math.abs(a.x - b.x) >= SPACE_DRAG_THRESHOLD_PX || Math.abs(a.y - b.y) >= SPACE_DRAG_THRESHOLD_PX;
const nameAt = (target: EventTarget | null): Element | null => (target instanceof Element ? target.closest(NAME) : null);
/** The name, or else the very element. */
const partAt = (target: EventTarget | null): EventTarget | null => nameAt(target) ?? target;
const topOf = (name: Element): number => name.getBoundingClientRect().top;

/** Whether `target` is in a host's list of spaces, between its rows too, and in no button but a row's. */
function inList(target: EventTarget | null): target is Element {
  if (!(target instanceof Element)) return false;
  const list = target.closest('nav[aria-label="Spaces"] section[data-connection] > ul');
  const control = target.closest('button, a, input, [tabindex]');
  return list !== null && (control === null || !list.contains(control) || control.matches('.space-button, .terminal-entry'));
}

interface First {
  name: Element;
  row: NamedRow;
  at: Place;
  /** Where the name was at the click, null until that comes, and the hosts drawn then. */
  top: number | null;
  snapshot: HostsSnapshot;
  /** Where its own selection moved the name, null when it didn't, undefined until that is drawn. */
  put: number | null | undefined;
}

/** A second press that belongs to the first name, though it is on `on`. */
interface Claim {
  name: Element;
  on: Element;
  /** Its click was held back; the double click comes right after. */
  clicked: boolean;
}

/**
 * A double click on a name in the rail. The browser counts clicks by place and time alone: after the
 * first one the list may have moved, or a menu may have closed over it, and the second one meets another
 * row. So both have to be on the same name. With one exception: the first click selects its space, which
 * can fold the terminals of the one before and so move the list. The second press then still belongs to
 * the first name, and the row it meets is neither clicked nor dragged.
 */
export function useNameClicks(snapshot: HostsSnapshot, selected: SpaceKey | null): NameClicks {
  const first = useRef<First | null>(null);
  /** The second press: what it is on, and what it belongs to. None once it has turned into a drag. */
  const second = useRef<{ on: EventTarget | null; name: EventTarget | null; at: Place } | null>(null);
  const claim = useRef<Claim | null>(null);
  const drawn = useRef({ snapshot, selected });
  drawn.current = { snapshot, selected };

  // Only what the selection alone changes counts: the same hosts, drawn before and after it.
  useLayoutEffect(() => {
    const click = first.current;
    if (click === null || click.top === null || click.put !== undefined) return;
    if (snapshot !== click.snapshot || !click.name.isConnected) click.put = null;
    else if (selected !== null && sameSpace(selected, click.row.space)) {
      const top = topOf(click.name);
      click.put = top === click.top ? null : top;
    }
  });

  useEffect(() => {
    const drop = (): void => { claim.current = null; };
    const cancel = (): void => {
      drop();
      second.current = null;
    };
    const onMouseDown = (event: Pointed): void => {
      cancel();
      const click = first.current;
      if (event.detail !== 2) first.current = null;
      if (event.detail !== 2 || click === null || !plain(event)) return;
      const at = placeOf(event);
      const on = partAt(event.target);
      second.current = { on, name: on, at };
      if (on === click.name || click.put == null || !inList(event.target) || far(at, click.at)) return;
      // Moved by something else since. When the name is gone, the press does nothing.
      if (click.name.isConnected && topOf(click.name) !== click.put) return;
      claim.current = { name: click.name, on: event.target.closest('button') ?? event.target, clicked: false };
      second.current = { on, name: click.name, at };
      event.preventDefault();
      event.stopPropagation();
    };
    const onPointerMove = (event: Pointed): void => {
      if (second.current !== null && far(placeOf(event), second.current.at)) second.current = null;
    };
    const onPointerUp = (event: Pointed): void => {
      const { current } = claim;
      onPointerMove(event);
      // Let go on something else: the browser may still make a double click, on what holds both places.
      if (partAt(event.target) !== second.current?.on) second.current = null;
      if (current === null) return;
      if (!(event.target instanceof Node && current.on.contains(event.target))) drop();
      // Its click comes in the same task, if one comes: a node that was moved gets none.
      else setTimeout(() => { if (claim.current === current) drop(); });
    };
    const onClick = (event: Pointed): void => {
      // A key, or what stands for one, is no press.
      if (claim.current === null || event.detail !== 2) return;
      claim.current.clicked = true;
      event.preventDefault();
      event.stopPropagation();
    };
    const onDoubleClick = (event: Pointed): void => {
      const { current } = claim;
      drop();
      if (current?.clicked !== true) return;
      event.preventDefault();
      event.stopPropagation();
      // To the button of the name as it is now. One that is gone gets nothing.
      if (current.name.isConnected) current.name.dispatchEvent(new globalThis.MouseEvent('dblclick', { bubbles: true, detail: 2 }));
    };
    const listeners = [
      ['mousedown', onMouseDown], ['pointermove', onPointerMove], ['pointerup', onPointerUp], ['pointercancel', cancel],
      ['keydown', cancel], ['click', onClick], ['dblclick', onDoubleClick],
    ] as const;
    for (const [type, listener] of listeners) document.addEventListener(type, listener as EventListener, true);
    window.addEventListener('blur', cancel);
    return () => {
      for (const [type, listener] of listeners) document.removeEventListener(type, listener as EventListener, true);
      window.removeEventListener('blur', cancel);
    };
  }, []);

  return useMemo(() => ({
    pressed: (event, row) => {
      if (event.detail !== 1) return;
      const name = plain(event.nativeEvent) ? nameAt(event.target) : null;
      first.current = name === null ? null : {
        name, row, at: placeOf(event.nativeEvent), top: null, snapshot: drawn.current.snapshot, put: undefined,
      };
    },
    clicked: (event) => {
      const click = first.current;
      if (event.detail !== 1 || click === null) return;
      if (!plain(event.nativeEvent) || nameAt(event.target) !== click.name) {
        first.current = null;
        return;
      }
      const { snapshot, selected } = drawn.current;
      click.top = topOf(click.name);
      click.snapshot = snapshot;
      if (selected !== null && sameSpace(selected, click.row.space)) click.put = null;
    },
    isDouble: (event, row) => {
      const click = first.current;
      const on = second.current?.name ?? null;
      first.current = null;
      second.current = null;
      return click !== null && click.top !== null && on === click.name && event.currentTarget.contains(click.name) && plain(event.nativeEvent)
        && sameRow(click.row, row.space, row.terminal) && click.row.herdr === row.herdr
        && click.row.session !== null && row.session !== null && sameSession(click.row.session, row.session);
    },
    isElsewhere: () => claim.current !== null,
  }), []);
}
