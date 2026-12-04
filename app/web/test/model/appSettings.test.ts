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

  it('covers every case the acceptance criteria name', () => {
    const fields = new Map(cases.map((c) => [c.name, c.field]));
    for (const name of [
      'colour name blue',
      'five digit colour',
      'non-hex colour',
      'ansi of 15',
      'ansi of 17',
      'bad ansi 3',
      'font size 7.5',
      'font size 33',
      'weight 50',
      'weight 950',
      'weight 450.5',
      'line height 0.79',
      'line height 2.01',
      'cell width 0.7',
      'minimum contrast 0.9',
      'minimum contrast 21.5',
      'version 2',
      'unknown key',
      'unknown theme name',
      'pair missing dark',
      'custom theme named graphite',
      'font with a quote',
      'bad colors name',
      'bad colors value',
      'follow_herdr as text',
    ]) {
      expect(fields.get(name), name).toEqual(expect.any(String));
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
    const parsed = parseAppSettingsLoad({ settings, error: null }).settings;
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

  it('leaves absent keys absent', () => {
    const { settings } = parseAppSettingsLoad({ settings: { version: 1 }, error: 'bad file' });
    expect(Object.keys(settings)).toEqual(['version']);
  });

  it('keeps the load error', () => {
    expect(parseAppSettingsLoad({ settings: { version: 1 }, error: 'bad file' }).error).toBe('bad file');
  });

  it.each([
    ['a missing settings object', { error: null }],
    ['an invalid settings object', { settings: { version: 2 }, error: null }],
    ['a numeric error', { settings: { version: 1 }, error: 3 }],
    ['not an object', 4],
  ])('throws a ModelError for %s', (_name, value) => {
    expect(() => parseAppSettingsLoad(value)).toThrow(ModelError);
  });
});
