import { GLYPH_PARTS, type GlyphShape } from '../../model/glyphs';
import { displayCell, type StateView } from '../../model/records';

const SVG_NS = 'http://www.w3.org/2000/svg';

/** An element whose only content is `text`, which is always drawn as text. */
export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = displayCell(text);
  return node;
}

export function svgEl<K extends keyof SVGElementTagNameMap>(
  tag: K,
  attrs: Readonly<Record<string, string | number>> = {},
  text?: string,
): SVGElementTagNameMap[K] {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, String(value));
  if (text !== undefined) node.textContent = displayCell(text);
  return node;
}

/** A decorative 12×12 glyph, coloured by the tone of the element around it. */
export function glyph(shape: GlyphShape): SVGSVGElement {
  const svg = svgEl('svg', {
    class: 'records-glyph',
    'data-glyph': shape,
    width: 12,
    height: 12,
    viewBox: '0 0 12 12',
    fill: 'currentColor',
    stroke: 'currentColor',
    'aria-hidden': 'true',
    focusable: 'false',
  });
  for (const part of GLYPH_PARTS[shape]) svg.append(svgEl(part.tag, part.attrs));
  return svg;
}

/** A state as glyph, word and optional detail, so colour is never the only cue. */
export function stateNode(state: StateView, detail = ''): HTMLElement {
  const node = el('span', `records-state records-tone-${state.tone}`);
  node.dataset.state = state.word;
  node.append(glyph(state.shape), el('span', 'records-state-word', state.word));
  if (detail !== '') node.append(el('span', 'records-state-detail', detail));
  return node;
}
