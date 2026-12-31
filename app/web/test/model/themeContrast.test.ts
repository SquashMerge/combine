import { describe, expect, it } from 'vitest';
import { contrastRatio, mix, opaqueOver, parseColour, type Rgba } from '../../src/model/colour';
import { DEFAULT_LOOK, type Look, lookVariables, resolveLook } from '../../src/model/look';
import { PRESETS, PRESET_NAMES, type PresetName, type ThemeColors } from '../../src/model/theme';

type Kind = 'text' | 'ui';

interface Pair {
  kind: Kind;
  fg: string;
  bg: string;
}

const OFFLINE = '--text-muted at 0.85';
/** How much of the link's colour its underline has while the pointer isn't on it. */
const LINK_LINE = 0.7;
/** How much of its own colour a word keeps on the ground of a value that changed. */
const CHANGED_TONE = 0.5;
const PAPER_OFFLINE_RATIO = '3.99';

const IN_USE: readonly Pair[] = [
  { kind: 'text', fg: '--text', bg: '--ink' },
  { kind: 'text', fg: '--text', bg: '--surface' },
  { kind: 'text', fg: '--text', bg: '--raised' },
  { kind: 'text', fg: '--text-muted', bg: '--ink' },
  { kind: 'text', fg: '--text-muted', bg: '--surface' },
  { kind: 'text', fg: '--text-muted', bg: '--raised' },
  { kind: 'text', fg: OFFLINE, bg: '--surface at 0.85' },
  { kind: 'text', fg: '--ink', bg: '--amber' },
  { kind: 'text', fg: '--ink', bg: '--purple' },
  { kind: 'text', fg: '--danger', bg: '--surface' },
  { kind: 'text', fg: '--danger', bg: '--raised' },
  { kind: 'text', fg: '--danger', bg: '--ink' },
  { kind: 'text', fg: '--lavender', bg: '--surface' },
  { kind: 'text', fg: '--text', bg: '--chrome' },
  { kind: 'text', fg: '--text-muted', bg: '--chrome' },
  { kind: 'text', fg: '--chrome-danger', bg: '--chrome' },
  { kind: 'ui', fg: '--control-border', bg: '--surface' },
  { kind: 'ui', fg: '--control-border', bg: '--raised' },
  { kind: 'ui', fg: '--control-border', bg: '--ink' },
  { kind: 'ui', fg: '--purple', bg: '--surface' },
  { kind: 'ui', fg: '--purple', bg: '--ink' },
  { kind: 'ui', fg: '--purple', bg: '--raised' },
  { kind: 'ui', fg: '--lavender', bg: '--surface' },
  { kind: 'ui', fg: '--lavender', bg: '--raised' },
  { kind: 'ui', fg: '--lavender', bg: '--ink' },
  { kind: 'ui', fg: '--amber', bg: '--surface' },
  { kind: 'ui', fg: '--amber', bg: '--raised' },
  { kind: 'ui', fg: '--success', bg: '--surface' },
  { kind: 'ui', fg: '--success', bg: '--raised' },
  { kind: 'ui', fg: '--control-border', bg: '--chrome' },
  { kind: 'ui', fg: '--purple', bg: '--chrome' },
  { kind: 'ui', fg: '--lavender', bg: '--chrome' },
  { kind: 'ui', fg: '--amber', bg: '--chrome' },
  { kind: 'ui', fg: '--success', bg: '--chrome' },
  { kind: 'text', fg: '--text', bg: '--diff-added' },
  { kind: 'text', fg: '--text', bg: '--diff-removed' },
  { kind: 'text', fg: '--text', bg: '--diff-changed' },
  { kind: 'text', fg: '--text', bg: '--diff-mark' },
  { kind: 'text', fg: '--text', bg: '--changed' },
  { kind: 'text', fg: '--diff-muted', bg: '--diff-added' },
  { kind: 'text', fg: '--diff-muted', bg: '--diff-removed' },
  { kind: 'text', fg: '--diff-muted', bg: '--diff-changed' },
  { kind: 'text', fg: '--lavender', bg: '--diff-added' },
  { kind: 'text', fg: '--lavender', bg: '--diff-removed' },
  { kind: 'text', fg: '--lavender', bg: '--diff-changed' },
  { kind: 'text', fg: '--success', bg: '--raised' },
  { kind: 'text', fg: '--amber', bg: '--surface' },
  { kind: 'text', fg: '--lavender', bg: '--raised' },
  { kind: 'text', fg: '--amber', bg: '--raised' },
  { kind: 'ui', fg: '--success', bg: '--diff-added' },
  { kind: 'ui', fg: '--text-muted', bg: '--diff-removed' },
  { kind: 'ui', fg: '--lavender', bg: '--diff-changed' },
  { kind: 'ui', fg: '--lavender', bg: '--diff-mark' },
];

const EXTRA: readonly Pair[] = [
  { kind: 'text', fg: '--lavender', bg: '--ink' },
  { kind: 'text', fg: '--success', bg: '--ink' },
  { kind: 'text', fg: '--text-muted', bg: '--ink' },
];

const GLYPH_ROLES = ['--amber', '--lavender', '--text-muted', '--control-border', '--danger', '--success'];
const SURFACES = ['--surface', '--raised', '--ink', '--chrome'];
const SERIES = ['--series-0', '--series-1', '--series-2', '--series-3', '--series-4', '--series-5'];

const minimum = (kind: Kind): number => (kind === 'text' ? 4.5 : 3);
const label = (pair: Pair): string => `${pair.kind}: ${pair.fg} on ${pair.bg}`;

function variablesFor(name: PresetName): Record<string, string> {
  const look = resolveLook({
    settings: { version: 1, theme: name },
    herdr: null,
    systemDark: name !== 'paper',
    isFontAvailable: () => false,
  });
  return lookVariables(look);
}

function rgb(text: string | undefined): Rgba {
  const parsed = parseColour(text ?? '');
  if (parsed === null) throw new Error(`not a colour: ${text}`);
  return parsed;
}

/** The colour a token shows at `alpha` opacity over the mapped --ink, unrounded, as contrast.test does. */
function composite(color: Rgba, alpha: number, ink: Rgba): Rgba {
  return {
    r: alpha * color.r + (1 - alpha) * ink.r,
    g: alpha * color.g + (1 - alpha) * ink.g,
    b: alpha * color.b + (1 - alpha) * ink.b,
    a: 255,
  };
}

describe.each(PRESET_NAMES)('%s', (name) => {
  const variables = variablesFor(name);
  const ink = rgb(variables['--ink']);

  const resolve = (reference: string): Rgba => {
    const [token = '', at] = reference.split(' at ');
    const colour = rgb(variables[token]);
    return at === undefined ? colour : composite(colour, Number(at), ink);
  };
  const ratio = (fg: string, bg: string): string => contrastRatio(resolve(fg), resolve(bg)).toFixed(2);

  it.each(IN_USE.map((pair) => [label(pair), pair] as const))('meets its minimum: %s', (_label, pair) => {
    const computed = ratio(pair.fg, pair.bg);
    if (name === 'paper' && pair.fg === OFFLINE) {
      expect(computed).toBe(PAPER_OFFLINE_RATIO);
      return;
    }
    expect(Number(computed)).toBeGreaterThanOrEqual(minimum(pair.kind));
  });

  it.each(EXTRA.map((pair) => [label(pair), pair] as const))('meets its minimum, extra pair: %s', (_label, pair) => {
    expect(Number(ratio(pair.fg, pair.bg))).toBeGreaterThanOrEqual(minimum(pair.kind));
  });

  it('keeps the glyph roles at 3:1 on the surface, raised, ink and rail', () => {
    for (const role of GLYPH_ROLES) {
      for (const surface of SURFACES) {
        expect(Number(ratio(role, surface)), `${role} on ${surface}`).toBeGreaterThanOrEqual(3);
      }
    }
  });

  it('draws rail danger text at 4.5:1 on --chrome without changing the preset', () => {
    expect(variables['--danger']).toBe(PRESETS[name].colors.blocked);
    expect(Number(ratio('--chrome-danger', '--chrome'))).toBeGreaterThanOrEqual(4.5);
    if (name === 'paper') {
      expect(ratio('--danger', '--chrome')).toBe('4.45');
      expect(ratio('--chrome-danger', '--chrome')).toBe('4.78');
    } else {
      expect(variables['--chrome-danger']).toBe(variables['--danger']);
    }
  });

  it('draws a find match at 4.5:1, over the document and over its code', () => {
    // The mark's colours are checked in styles.test.ts.
    for (const surface of ['--surface', '--ink']) {
      const mark = opaqueOver(rgb(variables['--selection']), rgb(variables[surface]));
      expect(contrastRatio(rgb(variables['--text']), mark), surface).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps a link's resting underline at 3:1 where links are drawn", () => {
    // The share is pinned to the stylesheet's in styles.test.ts.
    for (const surface of ['--surface', '--raised', '--ink']) {
      const line = opaqueOver({ ...rgb(variables['--lavender']), a: 255 * LINK_LINE }, rgb(variables[surface]));
      expect(contrastRatio(line, rgb(variables[surface])), surface).toBeGreaterThanOrEqual(3);
    }
    // A chosen row is tinted, and its links have the whole colour (styles.test.ts).
    for (const surface of ['--surface', '--raised']) {
      const row = opaqueOver(rgb(variables['--selection']), rgb(variables[surface]));
      expect(contrastRatio(rgb(variables['--lavender']), row), `--selection on ${surface}`).toBeGreaterThanOrEqual(3);
    }
  });

  it('draws a value that changed so that it is read, and seen beside every ground of a row', () => {
    const ground = rgb(variables['--changed']);
    for (const tone of ['--lavender', '--success', '--amber', '--danger']) {
      // The share is pinned to the stylesheet's in styles.test.ts.
      const words = mix(rgb(variables['--text']), rgb(variables[tone]), CHANGED_TONE);
      expect(contrastRatio(words, ground), tone).toBeGreaterThanOrEqual(4.5);
    }
    const surface = rgb(variables['--surface']);
    const chosen = opaqueOver(rgb(variables['--selection']), surface);
    for (const [other, colour] of Object.entries({ surface, chosen, hovered: rgb(variables['--raised']) })) {
      expect(Math.hypot(ground.r - colour.r, ground.g - colour.g, ground.b - colour.b), other).toBeGreaterThan(30);
    }
  });

  it('keeps the six series distinct and at 3:1 on the surface', () => {
    const colours = SERIES.map((series) => variables[series]);
    expect(new Set(colours).size).toBe(SERIES.length);
    for (const series of SERIES) {
      expect(Number(ratio(series, '--surface')), series).toBeGreaterThanOrEqual(3);
    }
  });
});

/** The default look with some theme colours replaced, as a custom theme's `colors` can, light or dark. */
function lookWith(colors: Partial<ThemeColors>, light = false): Look {
  return {
    ...DEFAULT_LOOK,
    theme: { ...DEFAULT_LOOK.theme, light, colors: { ...DEFAULT_LOOK.theme.colors, ...colors } },
  };
}

/**
 * The rail danger text against the rail, both as the page paints them: the body is --ink, which must be
 * opaque, the rail is --chrome over it, and the text is over the rail.
 */
function paintedRailDanger(look: Look): number {
  const variables = lookVariables(look);
  const page = rgb(variables['--ink']);
  expect(page.a, '--ink is opaque').toBe(255);
  const rail = opaqueOver(rgb(variables['--chrome']), page);
  return contrastRatio(opaqueOver(rgb(variables['--chrome-danger']), rail), rail);
}

describe('rail danger text with custom colours, as painted', () => {
  it.each([
    ['transparent blocked on a white rail', { chrome: '#ffffff', canvas: '#ffffff', foreground: '#000000', blocked: '#00000000' }],
    ['black blocked on a transparent white rail over a dark canvas', { chrome: '#ffffff00', canvas: '#131313', blocked: '#000000' }],
    [
      'black blocked and text on a transparent white rail over a dark canvas',
      { chrome: '#ffffff00', canvas: '#131313', foreground: '#000000', blocked: '#000000' },
    ],
    ['light blocked and text on a white rail: no mix reaches 4.5:1', { chrome: '#ffffff', blocked: '#dddddd', foreground: '#eeeeee' }],
    ['a translucent rail over a light canvas', { chrome: '#00000040', canvas: '#f0f0f0', blocked: '#ff000080', foreground: '#ffffff' }],
    ['a translucent canvas on a dark theme', { canvas: '#ffffff80', chrome: '#ffffff20', blocked: '#ff000080' }],
  ] as const)('%s reaches 4.5:1', (_name, colors) => {
    expect(paintedRailDanger(lookWith(colors))).toBeGreaterThanOrEqual(4.5);
  });

  it.each([
    ['a transparent canvas and rail with white danger text', { canvas: '#00000000', chrome: '#00000000', blocked: '#ffffff' }],
    ['a translucent canvas, rail and text', { canvas: '#00000080', chrome: '#ffffff40', blocked: '#ffffffc0', foreground: '#ffffff' }],
  ] as const)('on a light theme, %s reaches 4.5:1', (_name, colors) => {
    expect(paintedRailDanger(lookWith(colors, true))).toBeGreaterThanOrEqual(4.5);
  });

  it('paints a transparent canvas over white on a light theme and black on a dark one', () => {
    expect(lookVariables(lookWith({ canvas: '#00000000' }, true))['--ink']).toBe('#ffffff');
    expect(lookVariables(lookWith({ canvas: '#ffffff00' }, false))['--ink']).toBe('#000000');
    expect(lookVariables(lookWith({ canvas: '#ffffff80' }, false))['--ink']).toBe('#808080');
  });

  it('falls back to black or white, whichever contrasts more with the painted rail', () => {
    const light = lookVariables(lookWith({ chrome: '#ffffff', blocked: '#dddddd', foreground: '#eeeeee' }));
    expect(light['--chrome-danger']).toBe('#000000');
    const dark = lookVariables(lookWith({ chrome: '#ffffff00', canvas: '#131313', foreground: '#000000', blocked: '#000000' }));
    expect(dark['--chrome-danger']).toBe('#ffffff');
  });

  it('keeps a danger colour that already reaches 4.5:1 as painted, alpha and all', () => {
    const variables = lookVariables(lookWith({ chrome: '#ffffff', canvas: '#ffffff', blocked: '#000000c0' }));
    expect(variables['--chrome-danger']).toBe('#000000c0');
    expect(variables['--danger']).toBe('#000000c0');
  });
});
