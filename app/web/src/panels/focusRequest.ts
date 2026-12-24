import { focusGivenBack } from '../renderers/view/viewEvents';

/**
 * A user action's request to put the keyboard focus in one terminal panel (#295): a click on a
 * space in the rail, or a terminal picked from a tile's dropdown. The panel it is for may not be
 * mounted or attached yet, so its controller takes the focus once its xterm instance exists.
 *
 * It is made in the action's own handler, and it lapses, never to fire, once the user may have
 * moved on: at the next pointer press anywhere, at the next focus change to any element but the
 * one that had the focus when it was made, or when the window loses the focus, even if it gets it
 * back before the terminal is ready. Taking the focus also needs the window to have it, and
 * the focus to be where the request found it, on the page body or nowhere, or already in the panel.
 * A list that a refresh replaced giving its focus back is no change of the user's: the request
 * stays, and that element is then where it found the focus.
 * Only a user action makes one, so nothing automatic ever moves the focus this way. The same
 * choice takes input from another viewer (#311) while it stands (see `chosen`), unless it was made
 * not to: a step along the layout tabs (#289) only takes the focus of a terminal this viewer owns.
 */
export class FocusRequest {
  private live = true;
  /** It was claimed and the panel took the focus. */
  private taken = false;
  private origin: Element | null;

  /**
   * `onEnd` runs once, when the request is claimed, lapses or is cancelled. `stands` says, as the
   * request is claimed, whether what it was made for still holds by the newest events received,
   * which may not have been rendered yet. `latest` says whether no selection has been made since
   * this one, in any tile or by any other means (#311); it fences the choice even after the
   * request completed.
   */
  constructor(
    private readonly onEnd: () => void = () => undefined,
    private readonly stands: () => boolean = () => true,
    private readonly latest: () => boolean = () => true,
    /** False: the panel focuses the terminal only once this viewer owns it, and never takes it. */
    readonly takesInput: boolean = true,
  ) {
    this.origin = document.activeElement;
    document.addEventListener('pointerdown', this.lapse, true);
    document.addEventListener('focusin', this.onFocusIn, true);
    window.addEventListener('blur', this.onWindowBlur);
  }

  /** Whether it may still take the focus. */
  get pending(): boolean {
    return this.live;
  }

  /**
   * Whether the user's choice it carries still stands, so that choice may take input (#311): no
   * selection has been made since, and the request is pending and still stands by the newest
   * events, or it was claimed and took the focus. A request that lapsed, was cancelled or found the
   * focus elsewhere takes no input either.
   */
  get chosen(): boolean {
    if (!this.latest()) return false;
    return this.live ? this.stands() : this.taken;
  }

  /**
   * It ended because a panel claimed it and took the focus: it completed, it wasn't withdrawn. Its
   * choice may still take input at its attach's first `ownership` (#311).
   */
  get tookFocus(): boolean {
    return this.taken;
  }

  /** Ends it without taking the focus. Later calls do nothing. */
  cancel(): void {
    if (!this.live) return;
    this.live = false;
    document.removeEventListener('pointerdown', this.lapse, true);
    document.removeEventListener('focusin', this.onFocusIn, true);
    window.removeEventListener('blur', this.onWindowBlur);
    this.onEnd();
  }

  /**
   * Ends it, and says whether the panel drawn in `host` may take the focus now: the request is
   * still pending and still stands, the window has the focus, and the focus is where the request
   * found it, on the page body or nowhere, or already in `host`.
   */
  claim(host: Element): boolean {
    if (!this.live) return false;
    const stands = this.stands();
    this.cancel();
    if (!stands || !document.hasFocus()) return false;
    const active = document.activeElement;
    this.taken = active === null || active === document.body || active === this.origin || host.contains(active);
    return this.taken;
  }

  private readonly lapse = (): void => {
    this.cancel();
  };

  private readonly onFocusIn = (event: FocusEvent): void => {
    if (event.target === this.origin) return;
    if (focusGivenBack() !== null && event.target instanceof Element) this.origin = event.target;
    else this.cancel();
  };

  /** The window's own blur only: an element's blur doesn't bubble up to the window. */
  private readonly onWindowBlur = (event: FocusEvent): void => {
    if (event.target === event.currentTarget) this.cancel();
  };
}
