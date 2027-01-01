export type GlyphShape =
  | 'filled-dot'
  | 'half-ring'
  | 'ring'
  | 'square'
  | 'dashed-ring'
  | 'cross'
  | 'check'
  | 'bang'
  | 'eye'
  | 'flag';

/** One SVG element of a glyph, with attribute names as SVG spells them. */
export interface GlyphPart {
  tag: 'circle' | 'path' | 'rect';
  attrs: Readonly<Record<string, string>>;
}

/** The drawing of each shape in a 12×12 box, filled and stroked with `currentColor`. */
export const GLYPH_PARTS: Readonly<Record<GlyphShape, readonly GlyphPart[]>> = {
  'filled-dot': [{ tag: 'circle', attrs: { cx: '6', cy: '6', r: '5', stroke: 'none' } }],
  'half-ring': [
    { tag: 'circle', attrs: { cx: '6', cy: '6', r: '4', fill: 'none', 'stroke-width': '2' } },
    { tag: 'path', attrs: { d: 'M6 2a4 4 0 0 1 0 8z', stroke: 'none' } },
  ],
  ring: [{ tag: 'circle', attrs: { cx: '6', cy: '6', r: '4', fill: 'none', 'stroke-width': '2' } }],
  square: [
    { tag: 'rect', attrs: { x: '2', y: '2', width: '8', height: '8', rx: '1', stroke: 'none' } },
  ],
  'dashed-ring': [
    {
      tag: 'circle',
      attrs: {
        cx: '6',
        cy: '6',
        r: '4',
        fill: 'none',
        'stroke-width': '2',
        'stroke-dasharray': '2 2',
      },
    },
  ],
  cross: [
    {
      tag: 'path',
      attrs: {
        d: 'M2.5 2.5l7 7M9.5 2.5l-7 7',
        fill: 'none',
        'stroke-width': '2',
        'stroke-linecap': 'round',
      },
    },
  ],
  bang: [
    {
      tag: 'path',
      attrs: { d: 'M6 2v5', fill: 'none', 'stroke-width': '2', 'stroke-linecap': 'round' },
    },
    { tag: 'circle', attrs: { cx: '6', cy: '9.75', r: '1.25', stroke: 'none' } },
  ],
  eye: [
    { tag: 'path', attrs: { d: 'M1 6q5-7 10 0q-5 7-10 0z', fill: 'none', 'stroke-width': '1.5', 'stroke-linejoin': 'round' } },
    { tag: 'circle', attrs: { cx: '6', cy: '6', r: '1.75', stroke: 'none' } },
  ],
  flag: [
    { tag: 'path', attrs: { d: 'M2.5 1.5v9.5', fill: 'none', 'stroke-width': '1.75', 'stroke-linecap': 'round' } },
    { tag: 'path', attrs: { d: 'M2.5 1.25h8l-2.25 2.6 2.25 2.6h-8z', stroke: 'none' } },
  ],
  check: [
    {
      tag: 'path',
      attrs: {
        d: 'M2 6.5l3 3 5-6',
        fill: 'none',
        'stroke-width': '2',
        'stroke-linecap': 'round',
        'stroke-linejoin': 'round',
      },
    },
  ],
};
