import { useContext, useLayoutEffect, useRef } from 'react';
import { PLACE_ATTRIBUTE } from '../valuePlace';
import type { BoundNode, Tone } from './binder';
import {
  claimViewEvent, dispatchViewEvent, isTrustedViewInput, listenToViewEvents, plainViewKey,
  registerViewLink, useViewVisibility, viewElementIsLive, viewKeyTabIndex, viewPointerTrigger, ViewInteractionContext,
} from './viewEvents';
import { refreshViewTooltip, registerViewTooltip } from './tooltip';
import type { ViewEvent } from './viewEvents';
import type { ViewGesture, ViewInteraction } from './viewInteraction';

export type PieceNode = Extract<BoundNode, { node: 'text' | 'badge' | 'chips' | 'time' | 'link' }>;

export interface PieceInteraction {
  /** Return the current eligible piece, not the descriptor that first painted the element. */
  current(): { piece: PieceNode; interaction: ViewInteraction } | undefined;
  defer?(event: ViewEvent): boolean;
}

export function isPiece(node: BoundNode): node is PieceNode {
  return node.node === 'text' || node.node === 'badge' || node.node === 'chips'
    || node.node === 'time' || node.node === 'link';
}

const TONE_CLASS: Record<Tone, string> = {
  neutral: 'combine-view__neutral',
  info: 'combine-view__info',
  success: 'combine-view__success',
  warning: 'combine-view__warning',
  danger: 'combine-view__danger',
  muted: 'combine-view__muted',
};
const CHIP_SEPARATOR = ', ';

export function pieceText(piece: PieceNode): string {
  switch (piece.node) {
    case 'chips': return piece.texts.join(CHIP_SEPARATOR);
    case 'link': return piece.label;
    default: return piece.text;
  }
}

/** Only what affects drawing, not URLs, action arguments or tooltips, which update in place. */
export function pieceKey(piece: PieceNode): string {
  switch (piece.node) {
    case 'text':
    case 'badge': return JSON.stringify([piece.node, piece.text, piece.tone]);
    case 'chips': return JSON.stringify([piece.node, piece.texts]);
    case 'time': return JSON.stringify([piece.node, piece.text, piece.format]);
    case 'link': return JSON.stringify([piece.node, piece.label]);
  }
}

function drawVisualPiece(owner: Document, piece: PieceNode): HTMLElement {
  const span = (className: string, text?: string) => {
    const element = owner.createElement('span');
    element.className = className;
    if (text !== undefined) element.textContent = text;
    return element;
  };
  switch (piece.node) {
    case 'text':
      return span(`combine-view__text ${TONE_CLASS[piece.tone]}`, piece.text);
    case 'badge':
      return span(`combine-view__badge ${TONE_CLASS[piece.tone]}`, piece.text);
    case 'chips': {
      const chips = span('combine-view__chips');
      piece.texts.forEach((text, index) => {
        if (index !== 0) chips.append(owner.createTextNode(CHIP_SEPARATOR));
        chips.append(span('combine-view__chip', text));
      });
      return chips;
    }
    case 'time': {
      const time = owner.createElement('time');
      time.className = 'combine-view__time';
      time.textContent = piece.text;
      return time;
    }
    case 'link':
      return span('combine-view__link-label', piece.label);
  }
}

/** Sync focusability on action-only changes without changing the visual key or replacing a piece. */
export function syncPieceInteraction(element: HTMLElement, current: ReturnType<PieceInteraction['current']>): void {
  const piece = current?.piece;
  if (piece?.node === 'link') {
    const related = piece.related_ref;
    const present = piece.url !== undefined || related !== undefined;
    const disabled = related === false || (related !== undefined && current?.interaction.relatedRef === undefined);
    if (present) {
      registerViewLink(element);
      if (element.getAttribute('role') !== 'link') element.setAttribute('role', 'link');
    } else {
      element.removeAttribute('role');
    }
    if (disabled) element.setAttribute('aria-disabled', 'true');
    else element.removeAttribute('aria-disabled');
    // Use the existing muted text style instead of the active link style when there is no action.
    element.className = disabled ? 'combine-view__text combine-view__muted' : 'combine-view__link-label';
    if (present && !disabled) {
      if (element.tabIndex !== 0) element.tabIndex = 0;
    } else {
      element.removeAttribute('tabindex');
    }
    if (related !== undefined) element.dataset.testid = 'view-related-ref';
    else if (piece.optional === true) element.dataset.testid = 'view-optional-url';
    else delete element.dataset.testid;
  } else {
    element.removeAttribute('role');
    const tabIndex = viewKeyTabIndex(piece?.on, current?.interaction);
    if (tabIndex === undefined) element.removeAttribute('tabindex');
    else if (element.tabIndex !== tabIndex) element.tabIndex = tabIndex;
  }
}

export interface PieceTooltip {
  /** The latest piece shown at this element: a tooltip-only change keeps the element. */
  latest(): PieceNode | undefined;
  /** A table cell's piece: the cell's box is its site, with its full text when clipped. */
  cell?: boolean;
}

export interface DrawnPiece {
  element: HTMLElement;
  /** Call when the element is replaced or removed: its tooltip site goes, and a shown tooltip with it. */
  retire(): void;
}

function clippedCellText(element: HTMLElement, piece: PieceNode): string {
  const box = element.parentElement;
  return box !== null && box.scrollWidth > box.clientWidth ? pieceText(piece) : '';
}

export function drawPiece(
  owner: Document, piece: PieceNode, adapter?: PieceInteraction, tooltip?: PieceTooltip,
): DrawnPiece {
  const element = drawVisualPiece(owner, piece);
  if (piece.node !== 'link') element.dataset.testid = `view-piece-${piece.node}`;
  const latest = () => tooltip?.latest() ?? piece;
  const retire = tooltip?.cell === true
    ? registerViewTooltip(element, () => {
      const shown = latest();
      return shown.tooltip ?? clippedCellText(element, shown);
    }, {
      cell: true,
      // The default belongs to the whole cell; an authored tooltip to its piece.
      node: () => latest().tooltip === undefined ? element.parentElement ?? element : element,
    })
    : registerViewTooltip(element, () => latest().tooltip ?? '');
  if (adapter !== undefined) {
    syncPieceInteraction(element, adapter.current());
    listenToViewEvents(element, (event) => {
      if (adapter.defer?.(event)) return;
      const current = adapter.current();
      if (current === undefined) return;
      const { piece, interaction } = current;
      if (piece.node !== 'link') {
        dispatchViewEvent(interaction, piece.on, event);
        return;
      }
      if (!interaction.enabled()) return;
      if (piece.url === undefined && piece.related_ref === undefined) return;
      let trigger: ViewGesture;
      if (event instanceof KeyboardEvent) {
        if (event.key !== 'Enter' || event.repeat || !plainViewKey(event)) return;
        trigger = { kind: 'key', key: 'Enter' };
      } else {
        if (viewPointerTrigger(event)?.kind !== 'click') return;
        trigger = { kind: 'click' };
      }
      claimViewEvent(event);
      if (piece.url !== undefined) {
        if (piece.optional === true && !isTrustedViewInput(event)) return;
        interaction.send({ kind: 'actions', trigger, actions: [{ type: 'open_url', url: piece.url }] });
      } else if (piece.related_ref && interaction.relatedRef !== undefined && isTrustedViewInput(event)) {
        const via = trigger.kind === 'key' ? 'enter' : 'click';
        if (via === 'click') element.focus({ preventScroll: true });
        // Focusing can run host code; never send from a piece that changed or retired on focus.
        const latest = adapter.current();
        if (latest?.piece !== piece || latest.interaction !== interaction || !interaction.enabled()
          || element.ownerDocument.activeElement !== element || !viewElementIsLive(element)) return;
        interaction.relatedRef({ locator: piece.related_ref, element, via });
      }
    });
  }
  return { element, retire };
}

/** `place` names where the piece is, on one whose changes are marked. */
export function Piece({ piece, place }: { piece: PieceNode; place: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  const interaction = useContext(ViewInteractionContext);
  const current = interaction === undefined ? undefined : { piece, interaction };
  const latest = useRef(current);
  const latestPiece = useRef(piece);
  const element = useRef<{ key: string; node: HTMLElement; retire(): void } | null>(null);
  const key = pieceKey(piece);
  useLayoutEffect(() => {
    const host = ref.current;
    if (host === null) return;
    latest.current = current;
    latestPiece.current = piece;
    const drawn = element.current;
    if (drawn?.key !== key || drawn.node.parentNode !== host) {
      drawn?.retire();
      const { element: node, retire } = drawPiece(
        host.ownerDocument, piece, { current: () => latest.current }, { latest: () => latestPiece.current },
      );
      host.replaceChildren(node);
      element.current = { key, node, retire };
    } else {
      syncPieceInteraction(drawn.node, current);
      refreshViewTooltip(drawn.node);
    }
  }, [current, key, piece]);
  useViewVisibility(() => element.current?.node ?? null, piece.node === 'link' ? undefined : piece.on, interaction);
  useLayoutEffect(() => () => {
    element.current?.retire();
    element.current = null;
  }, []);
  const omitted = piece.node === 'link' && piece.url === undefined && piece.related_ref === undefined;
  return <span ref={ref} hidden={omitted} {...{ [PLACE_ATTRIBUTE]: piece.mark === undefined ? undefined : place }} />;
}
