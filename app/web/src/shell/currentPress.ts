/**
 * The one current press (#503): the user's newest choice that opens or places a panel, whichever way
 * it was made. It alone may bring its panel to the front, move the tile focus or change the layout tab,
 * once its reply or a tile that holds the panel says where that is. The user's next choice, or a
 * refusal, retires it, and none lasts longer than `PRESS_MS`. While a retired one is still on its way, nothing that arrives comes to the front
 * by itself (`withArrivals`); which panel is whose is never worked out.
 */
import { useEffect, useMemo, useState } from 'react';
import type { SpaceKey } from '../model/space';
import { spaceKeyId } from '../model/space';

/** How long after it was made a press may change anything, whatever it still waits for. */
const PRESS_MS = 10_000;
const NOT_ANSWERED = "The host hasn't answered yet.";

export interface Asked {
  space: SpaceKey;
  /** `null` for a file until its panel is known, and for a terminal until it is listed. */
  panel: string | null;
  /** The layout tab shown as it was made, or `null` until that is known. */
  layoutTab: string | null;
  /**
   * When its panel is shown and focused: once a tile holds it, once the layout change is applied, or
   * by the one who made the press.
   */
  lands: 'held' | 'applied' | 'own';
  /** A key ends it too, as the focus would go into the panel. */
  endsAtKey?: boolean;
  /** Runs once, as it ends in any way; `why` is the refusal, or the missing answer, that ended it. */
  onEnd?: (why: string | null) => void;
}

export interface Press extends Asked {
  /** `left`: the user went to another layout tab, so it may only set what the hidden tab it lands in shows. */
  state: 'current' | 'left' | 'ended';
  /** What it asked for is on its way: neither landed nor refused. */
  waits: boolean;
  replied: boolean;
  /** Where an applied layout change put its panel. */
  at: { tile: string; panel: string } | null;
}

const MODIFIERS: ReadonlySet<string> = new Set(['Shift', 'Control', 'Alt', 'Meta', 'CapsLock']);

export class Presses {
  current: Press | null = null;
  /** The presses that the user moved on from and that are on their way. */
  private readonly late = new Set<Press>();
  /** The presses made in the last `PRESS_MS`. */
  private readonly young = new Map<Press, ReturnType<typeof setTimeout>>();

  constructor(private readonly changed: () => void) {}

  /** `stands` is false for a choice that was moved on from before it was told: it takes no one's place. */
  begin(asked: Asked, stands = true): Press {
    const press: Press = { ...asked, state: stands ? 'current' : 'ended', waits: false, replied: false, at: null };
    if (stands) {
      this.end();
      this.current = press;
    }
    this.young.set(press, setTimeout(() => {
      this.young.delete(press);
      this.refuse(press, press.replied ? null : NOT_ANSWERED);
    }, PRESS_MS));
    this.changed();
    return press;
  }

  /** What the press asks for goes out. */
  send(press: Press): void {
    press.waits = true;
    if (press.state !== 'current') this.trail(press);
  }

  /** The host took it; the layout that follows is taken to hold what it asked for. */
  replied(press: Press, at: Press['at'] = null): void {
    press.replied = true;
    press.at = at;
    this.changed();
  }

  /** What it asked for won't come. */
  refuse(press: Press, why: string | null): void {
    this.settle(press);
    if (this.current === press) this.close(why);
  }

  /** The user chose something else. A press whose layout tab they left has no say in what they see. */
  retire(): void {
    if (this.current?.state !== 'left') this.end();
  }

  end(): void {
    const press = this.current;
    if (press === null) return;
    this.close(null);
    if (press.waits) this.trail(press);
  }

  /** The user goes to the layout tab `tab`. */
  leave(tab: string): void {
    const press = this.current;
    if (press === null) return;
    if (press.layoutTab === null || press.layoutTab === tab || (press.lands === 'own' && !press.waits)) {
      this.end();
      return;
    }
    press.state = 'left';
    if (press.waits) this.trail(press);
    this.told(press, null);
    this.changed();
  }

  /** Its panel is shown. */
  landed(press: Press, goesOn = false): void {
    this.settle(press);
    if (!goesOn && this.current === press) this.close(null);
  }

  /** Whether an arrival in the space stays behind what its tile shows. */
  holdsBack(space: string): boolean {
    return [...this.late].some((press) => spaceKeyId(press.space) === space);
  }

  /** A layout of the space came and was judged. */
  layoutCame(space: string): void {
    for (const press of this.late) {
      if (press.replied && spaceKeyId(press.space) === space) this.settle(press);
    }
  }

  /** The window goes: the one who asked hears of it. */
  drop(): void {
    for (const timer of this.young.values()) clearTimeout(timer);
    this.young.clear();
    this.late.clear();
    if (this.current !== null) this.told(this.current, null);
    this.current = null;
  }

  private trail(press: Press): void {
    if (this.young.has(press)) this.late.add(press);
  }

  private settle(press: Press): void {
    press.waits = false;
    this.late.delete(press);
  }

  private close(why: string | null): void {
    const press = this.current;
    if (press === null) return;
    press.state = 'ended';
    this.current = null;
    this.told(press, why);
    this.changed();
  }

  private told(press: Press, why: string | null): void {
    const { onEnd } = press;
    delete press.onEnd;
    onEnd?.(why);
  }
}

/** The window's presses, retired by the user's next press; `version` changes with them. */
export function useCurrentPress(): { presses: Presses; version: number } {
  const [version, setVersion] = useState(0);
  const presses = useMemo(() => new Presses(() => setVersion((current) => current + 1)), []);
  useEffect(() => {
    const own = new AbortController();
    const options = { capture: true, signal: own.signal };
    window.addEventListener('mousedown', ({ detail, target }) => {
      // The second half of a double click is still the press that asked. A layout tab and a row of the
      // palette say themselves what is chosen.
      if (detail > 1 || (target instanceof Element && target.closest('.layout-tab, .palette') !== null)) return;
      presses.retire();
    }, options);
    const typed = () => {
      if (presses.current?.endsAtKey === true) presses.retire();
    };
    window.addEventListener('keydown', (event) => { if (!event.repeat && !MODIFIERS.has(event.key)) typed(); }, options);
    // Dictation and the Edit menu type with no key.
    window.addEventListener('beforeinput', typed, options);
    return () => {
      own.abort();
      presses.drop();
    };
  }, [presses]);
  return { presses, version };
}
