import { describe, expect, it } from 'vitest';
import { contrastRatio, parseColour, relativeLuminance, type Rgba } from '../../src/model/colour';
import { DEFAULT_LOOK, lookVariables } from '../../src/model/look';
import { PRESETS } from '../../src/model/theme';
import { COLOR } from '../../src/model/tokens';

const colour = (text: string): Rgba => {
  const parsed = parseColour(text);
  if (parsed === null) throw new Error(`not a colour: ${text}`);
  return parsed;
};

const terminal = DEFAULT_LOOK.terminal;
const variables = lookVariables(DEFAULT_LOOK);
const ratio = (a: string, b: string): number => contrastRatio(colour(a), colour(b));

describe('the default look is at least as readable as herdr default', () => {
  it('is graphite', () => {
    expect(DEFAULT_LOOK.theme.name).toBe('graphite');
  });

  it('keeps terminal text at 7:1 or more on the background', () => {
    expect(ratio(terminal.theme.foreground, terminal.theme.background)).toBeGreaterThanOrEqual(7);
    expect(ratio(terminal.theme.foreground, terminal.theme.background)).toBeCloseTo(11.87, 2);
  });

  it('keeps every ANSI colour 1 to 15 at 4.5:1 or more on the background', () => {
    const t = terminal.theme;
    const ansi = [
      t.red, t.green, t.yellow, t.blue, t.magenta, t.cyan, t.white,
      t.brightBlack, t.brightRed, t.brightGreen, t.brightYellow, t.brightBlue, t.brightMagenta, t.brightCyan, t.brightWhite,
    ];
    expect(ansi).toHaveLength(15);
    const ratios = ansi.map((value) => ratio(value, t.background));
    for (const value of ratios) expect(value).toBeGreaterThanOrEqual(4.5);
    expect(Math.min(...ratios)).toBeCloseTo(4.88, 2);
    expect(ratio(t.brightBlack, t.background)).toBe(Math.min(...ratios));
  });

  it('keeps UI text at 7:1 and muted text at 4.5:1 on the surface', () => {
    expect(ratio(variables['--text'] ?? '', variables['--surface'] ?? '')).toBeGreaterThanOrEqual(7);
    expect(ratio(variables['--text'] ?? '', variables['--surface'] ?? '')).toBeCloseTo(15.18, 2);
    expect(ratio(variables['--text-muted'] ?? '', variables['--surface'] ?? '')).toBeGreaterThanOrEqual(4.5);
    expect(ratio(variables['--text-muted'] ?? '', variables['--surface'] ?? '')).toBeCloseTo(6.17, 2);
  });

  it('has a lighter background than the brand ink and herdr ink', () => {
    const background = relativeLuminance(colour(terminal.theme.background));
    expect(background).toBeGreaterThan(relativeLuminance(colour(COLOR.ink)));
    expect(background).toBeGreaterThan(relativeLuminance(colour(PRESETS.ink.colors.background)));
  });

  it('sets the terminal larger than the old 13 px', () => {
    expect(terminal.fontSize).toBe(15);
    expect(terminal.fontSize).toBeGreaterThan(13);
  });
});
