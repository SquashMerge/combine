import { useContext, useLayoutEffect, useRef } from 'react';
import type { BoundNode, Tone } from './binder';
import {
  claimViewEvent, dispatchViewEvent, listenToViewEvents, plainViewKey,
  registerViewLink, viewKeyTabIndex, viewPointerTrigger, ViewInteractionContext,
} from './viewEvents';
import { registerViewTooltip } from './tooltip';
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

/** Only what affects drawing, not URLs or action arguments. */
export function pieceKey(piece: PieceNode): string {
  const base = ((): unknown[] => {
    switch (piece.node) {
      case 'text':
      case 'badge': return [piece.node, piece.text, piece.tone];
      case 'chips': return [piece.node, piece.texts];
      case 'time': return [piece.node, piece.text, piece.format];
      case 'link': return [piece.node, piece.label];
    }
  })();
  return JSON.stringify(piece.tooltip === undefined ? base : [...base, piece.tooltip]);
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
    registerViewLink(element);
    if (element.getAttribute('role') !== 'link') element.setAttribute('role', 'link');
    if (element.tabIndex !== 0) element.tabIndex = 0;
  } else {
    element.removeAttribute('role');
    const tabIndex = viewKeyTabIndex(piece?.on, current?.interaction);
    if (tabIndex === undefined) element.removeAttribute('tabindex');
    else if (element.tabIndex !== tabIndex) element.tabIndex = tabIndex;
  }
}

function clippedCellText(element: HTMLElement, piece: PieceNode): string {
  const box = element.parentElement;
  return box !== null && box.scrollWidth > box.clientWidth ? pieceText(piece) : '';
}

export function drawPiece(
  owner: Document, piece: PieceNode, adapter?: PieceInteraction, cell = false,
): HTMLElement {
  const element = drawVisualPiece(owner, piece);
  if (cell) registerViewTooltip(element, () => piece.tooltip ?? clippedCellText(element, piece));
  else if (piece.tooltip !== undefined) registerViewTooltip(element, () => piece.tooltip ?? '');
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
      let trigger: ViewGesture;
      if (event instanceof KeyboardEvent) {
        if (event.key !== 'Enter' || event.repeat || !plainViewKey(event)) return;
        trigger = { kind: 'key', key: 'Enter' };
      } else {
        if (viewPointerTrigger(event)?.kind !== 'click') return;
        trigger = { kind: 'click' };
      }
      claimViewEvent(event);
      interaction.send({ kind: 'actions', trigger, actions: [{ type: 'open_url', url: piece.url }] });
    });
  }
  return element;
}

export function Piece({ piece }: { piece: PieceNode }) {
  const ref = useRef<HTMLSpanElement>(null);
  const interaction = useContext(ViewInteractionContext);
  const current = interaction === undefined ? undefined : { piece, interaction };
  const latest = useRef(current);
  const element = useRef<{ key: string; node: HTMLElement } | null>(null);
  const key = pieceKey(piece);
  useLayoutEffect(() => {
    const host = ref.current;
    if (host === null) return;
    latest.current = current;
    if (element.current?.key !== key || element.current.node.parentNode !== host) {
      const node = drawPiece(host.ownerDocument, piece, { current: () => latest.current });
      host.replaceChildren(node);
      element.current = { key, node };
    } else {
      syncPieceInteraction(element.current.node, current);
    }
  }, [current, key, piece]);
  return <span ref={ref} />;
}
