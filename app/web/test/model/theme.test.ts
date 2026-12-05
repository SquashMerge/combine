import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { parseColour } from '../../src/model/colour';
import { ModelError } from '../../src/model/ids';
import {
  NAMED_COLOURS,
  PRESET_NAMES,
  PRESETS,
  applyColourOverrides,
  deriveThemeColors,
  parseThemeFile,
  presetFile,
  resolveTheme,
  themeLightness,
  type ThemeColors,
} from '../../src/model/theme';

const fixture = (name: string): unknown =>
  JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'herdr', name), 'utf8'));

describe('theme data', () => {
  it('has four presets of 42 named colours', () => {
    expect(PRESET_NAMES).toEqual(['graphite', 'ink', 'moss', 'paper']);
    expect(NAMED_COLOURS).toHaveLength(42);
    expect(new Set(NAMED_COLOURS).size).toBe(42);
    for (const name of PRESET_NAMES) expect(Object.keys(PRESETS[name].colors).sort()).toEqual([...NAMED_COLOURS].sort());
  });

  it("presets equal herdr's resolved colours", () => {
    const herdr = fixture('presets.json') as { name: string; light: boolean; colors: ThemeColors }[];
    expect(herdr.map((preset) => preset.name)).toEqual([...PRESET_NAMES]);
    for (const preset of herdr) {
      expect(PRESETS[preset.name as keyof typeof PRESETS]).toEqual({ light: preset.light, colors: preset.colors });
    }
  });
});

describe('deriveThemeColors', () => {
  const channels = (colour: string): number[] => {
    const parsed = parseColour(colour);
    if (parsed === null) throw new Error(colour);
    return [parsed.r, parsed.g, parsed.b, parsed.a];
  };

  it.each(PRESET_NAMES)('derivation is within 2 per channel of every preset: %s', (name) => {
    const { light, colors } = PRESETS[name];
    const file = presetFile(name);
    expect(themeLightness(file)).toBe(light);
    const derived = deriveThemeColors(file, light);
    for (const key of NAMED_COLOURS) {
      const want = channels(colors[key]);
      const got = channels(derived[key]);
      expect(got[3], `${name} ${key} alpha`).toBe(want[3]);
      for (const index of [0, 1, 2]) {
        expect(Math.abs((got[index] ?? 0) - (want[index] ?? 0)), `${name} ${key} channel ${index}`).toBeLessThanOrEqual(2);
      }
    }
  });
});

describe('parseThemeFile', () => {
  it('a herdr custom theme JSON parses without conversion', () => {
    const raw = fixture('theme-custom.json') as Record<string, unknown>;
    expect(raw['future_key']).toBeDefined();
    const file = parseThemeFile(raw, 'tolerant');
    expect(file).toMatchObject({
      background: raw['background'],
      foreground: raw['foreground'],
      selection: raw['selection'],
      cursor: raw['cursor'],
      ansi: raw['ansi'],
      colors: raw['colors'],
    });
    expect(Object.keys(file ?? {})).not.toContain('future_key');
    expect(file?.colors?.['accent']).toBe('ansi12');
  });

  it('is strict about unknown keys, and tolerant about them', () => {
    const raw = fixture('theme-custom.json');
    expect(() => parseThemeFile(raw, 'strict')).toThrow(ModelError);
    expect(parseThemeFile(raw, 'tolerant')).not.toBeNull();
  });

  it('tolerant drops bad optional parts and gives null for an unusable theme', () => {
    const raw = { ...(fixture('theme-custom.json') as object), cursor: 'red', colors: { accent: 'nope', bogus: '#ffffff', muted: '#808080' } };
    const file = parseThemeFile(raw, 'tolerant');
    expect(file?.cursor).toBeUndefined();
    expect(file?.colors).toEqual({ muted: '#808080' });
    expect(parseThemeFile({ ...raw, ansi: [] }, 'tolerant')).toBeNull();
    expect(parseThemeFile(null, 'tolerant')).toBeNull();
  });

  it('strict lowercases colours', () => {
    const file = parseThemeFile(
      { background: '#ABCDEF', foreground: '#000000', selection: '#111111', ansi: Array(16).fill('#FFFFFF') },
      'strict',
    );
    expect(file.background).toBe('#abcdef');
    expect(file.ansi[0]).toBe('#ffffff');
  });
});

describe('applyColourOverrides', () => {
  const base = PRESETS.graphite.colors;

  it('sets colours and resolves names against the colours before any override', () => {
    const out = applyColourOverrides(base, { accent: 'ansi1', muted: '#ABCDEF', ansi1: '#000000', unknown: '#ffffff', dim: 'nope' });
    expect(out.accent).toBe(base.ansi1);
    expect(out.muted).toBe('#abcdef');
    expect(out.ansi1).toBe('#000000');
    expect(out.dim).toBe(base.dim);
    expect(Object.keys(out)).toHaveLength(42);
  });

  it('leaves the input alone', () => {
    applyColourOverrides(base, { accent: '#000000' });
    expect(base.accent).toBe(PRESETS.graphite.colors.accent);
  });
});

describe('resolveTheme', () => {
  const custom = parseThemeFile(
    { background: '#102030', foreground: '#e0e0e0', selection: '#304050', ansi: Array(16).fill('#aaaaaa'), colors: { accent: '#445566' } },
    'strict',
  );

  it('uses a preset by name', () => {
    expect(resolveTheme('moss', {}, false)).toEqual({ name: 'moss', light: false, colors: PRESETS.moss.colors });
  });

  it('derives a custom theme and applies its own colors', () => {
    const theme = resolveTheme('mine', { mine: custom }, false);
    expect(theme.name).toBe('mine');
    expect(theme.light).toBe(false);
    expect(theme.colors.background).toBe('#102030');
    expect(theme.colors.accent).toBe('#445566');
  });

  it('follows the appearance for a pair', () => {
    const pair = { light: 'paper', dark: 'ink' };
    expect(resolveTheme(pair, {}, true).name).toBe('paper');
    expect(resolveTheme(pair, {}, false).name).toBe('ink');
  });

  it('falls back to graphite, or paper when light, for an unknown name', () => {
    expect(resolveTheme('nope', {}, false).name).toBe('graphite');
    expect(resolveTheme('nope', {}, true).name).toBe('paper');
    expect(resolveTheme('constructor', {}, false).name).toBe('graphite');
  });

  it('applies the overrides last, over a preset', () => {
    const theme = resolveTheme('graphite', {}, false, { accent: '#123456' });
    expect(theme.colors.accent).toBe('#123456');
    expect(theme.colors.ansi4).toBe(PRESETS.graphite.colors.ansi4);
  });
});
