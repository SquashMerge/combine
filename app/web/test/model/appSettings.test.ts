import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  RANGES,
  SETTINGS_DEFAULTS,
  checkAppSettings,
  isValidFontName,
  parseAppSettingsLoad,
} from '../../src/model/appSettings';
import { ModelError } from '../../src/model/ids';

const fixture = (name: string): unknown =>
  JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', name), 'utf8'));

interface Case {
  name: string;
  settings: unknown;
  field: string | null;
}

const cases = fixture('app-settings-cases.json') as Case[];

describe('checkAppSettings', () => {
  it('accepts and rejects the shared cases with the same field', () => {
    expect(cases.length).toBeGreaterThan(40);
    for (const { name, settings, field } of cases) {
      expect(checkAppSettings(settings)?.field ?? null, name).toBe(field);
    }
  });

  it('line height and cell width accept 0.8 to 2', () => {
    for (const value of [0.8, 1, 1.5, 2]) {
      expect(checkAppSettings({ version: 1, terminal_line_height: value, terminal_cell_width: value })).toBeNull();
    }
    expect(checkAppSettings({ version: 1, terminal_line_height: 0.79 })?.field).toBe('terminal_line_height');
    expect(checkAppSettings({ version: 1, terminal_cell_width: 2.01 })?.field).toBe('terminal_cell_width');
    expect(RANGES.terminal_line_height).toEqual([0.8, 2]);
    expect(RANGES.terminal_cell_width).toEqual([0.8, 2]);
  });

  it('a custom theme sets fg, bg, cursor, selection, 16 ANSI', () => {
    const ansi = Array.from({ length: 16 }, (_, index) => `#${index.toString(16).repeat(6)}`);
    const settings = {
      version: 1,
      themes: { mine: { background: '#101010', foreground: '#eeeeee', cursor: '#ffcc00', selection: '#334455', ansi } },
      theme: 'mine',
    };
    expect(checkAppSettings(settings)).toBeNull();
    const parsed = parseAppSettingsLoad({ settings, error: null, base: 1 }).settings;
    expect(parsed.themes?.['mine']).toEqual(settings.themes.mine);
  });

  it('checks the order the shared fixture documents', () => {
    expect(checkAppSettings({ version: 2, bogus: 1 })?.field).toBe('bogus');
    expect(checkAppSettings({ version: 1, theme: 'nope', font: "a'b" })?.field).toBe('theme');
    expect(checkAppSettings({ version: 1, font_size: 99, ui_font: "a'b" })?.field).toBe('font_size');
    expect(checkAppSettings({ version: 1, ui_font: "a'b", terminal_line_height: 9 })?.field).toBe('ui_font');
  });

  it('refuses numbers that are not finite', () => {
    expect(checkAppSettings({ version: 1, font_size: Number.NaN })?.field).toBe('font_size');
    expect(checkAppSettings({ version: 1, minimum_contrast: Number.POSITIVE_INFINITY })?.field).toBe('minimum_contrast');
  });
});

describe('isValidFontName', () => {
  it.each(['JetBrains Mono', 'SF Mono', 'A', 'x'.repeat(128), 'Source Code Pro-2'])('accepts %j', (name) => {
    expect(isValidFontName(name)).toBe(true);
  });

  it.each(['', ' A', 'A ', 'x'.repeat(129), "a'b", 'a"b', 'a\\b', 'a,b', 'a;b', 'a{b', 'a}b', 'a\nb', 'a\u0000b'])(
    'rejects %j',
    (name) => {
      expect(isValidFontName(name)).toBe(false);
    },
  );
});

describe('SETTINGS_DEFAULTS', () => {
  it('holds the documented defaults', () => {
    expect(SETTINGS_DEFAULTS).toEqual({
      follow_herdr: true,
      theme: 'graphite',
      font: 'JetBrains Mono',
      font_size: 15,
      font_weight: 500,
      font_weight_bold: 700,
      ui_font: 'Inter',
      terminal_line_height: 1,
      terminal_cell_width: 1,
      minimum_contrast: 1,
    });
  });
});

describe('parseAppSettingsLoad', () => {
  it('parses the shared load fixture without adding keys', () => {
    const load = fixture('app-settings-load.json');
    expect(parseAppSettingsLoad(load)).toEqual(load);
  });

  it('parses the sparse load fixture, leaving absent keys absent', () => {
    const load = fixture('app-settings-load-sparse.json');
    const { settings } = parseAppSettingsLoad(load);
    expect(parseAppSettingsLoad(load)).toEqual(load);
    expect(Object.keys(settings).sort()).toEqual(['font_size', 'theme', 'version']);
  });

  it('leaves absent keys absent', () => {
    const { settings } = parseAppSettingsLoad({ settings: { version: 1 }, error: 'bad file', base: 1 });
    expect(Object.keys(settings)).toEqual(['version']);
  });

  it('keeps the load error', () => {
    expect(parseAppSettingsLoad({ settings: { version: 1 }, error: 'bad file', base: 1 }).error).toBe('bad file');
  });

  it.each([
    ['a missing settings object', { error: null, base: 1 }],
    ['an invalid settings object', { settings: { version: 2 }, error: null, base: 1 }],
    ['a numeric error', { settings: { version: 1 }, error: 3, base: 1 }],
    ['a missing base', { settings: { version: 1 }, error: null }],
    ['a zero base', { settings: { version: 1 }, error: null, base: 0 }],
    ['a fractional base', { settings: { version: 1 }, error: null, base: 1.5 }],
    ['not an object', 4],
  ])('throws a ModelError for %s', (_name, value) => {
    expect(() => parseAppSettingsLoad(value)).toThrow(ModelError);
  });
});
