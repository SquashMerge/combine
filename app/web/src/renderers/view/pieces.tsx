import { useLayoutEffect, useRef } from 'react';
import type { BoundNode, Tone } from './binder';

type PieceNode = Extract<BoundNode, { node: 'text' | 'badge' | 'chips' | 'time' | 'link' }>;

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
  switch (piece.node) {
    case 'text':
    case 'badge': return JSON.stringify([piece.node, piece.text, piece.tone]);
    case 'chips': return JSON.stringify([piece.node, piece.texts]);
    case 'time': return JSON.stringify([piece.node, piece.text, piece.format]);
    case 'link': return JSON.stringify([piece.node, piece.label]);
  }
}

export function drawPiece(owner: Document, piece: PieceNode): Node {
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

export function Piece({ piece }: { piece: PieceNode }) {
  const ref = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const host = ref.current;
    if (host === null) return;
    host.append(drawPiece(host.ownerDocument, piece));
    return () => host.replaceChildren();
  }, [piece]);
  return <span ref={ref} />;
}
