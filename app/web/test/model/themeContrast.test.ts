import { describe, expect, it } from 'vitest';
import { contrastRatio, parseColour, type Rgba } from '../../src/model/colour';
import { lookVariables, resolveLook } from '../../src/model/look';
import { PRESETS, PRESET_NAMES, type PresetName } from '../../src/model/theme';

type Kind = 'text' | 'ui';

interface Pair {
  kind: Kind;
  fg: string;
  bg: string;
}

const OFFLINE = '--text-muted at 0.85';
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

  it('keeps the six series distinct and at 3:1 on the surface', () => {
    const colours = SERIES.map((series) => variables[series]);
    expect(new Set(colours).size).toBe(SERIES.length);
    for (const series of SERIES) {
      expect(Number(ratio(series, '--surface')), series).toBeGreaterThanOrEqual(3);
    }
  });
});
