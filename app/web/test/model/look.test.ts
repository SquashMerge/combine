import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { AppSettings } from '../../src/model/appSettings';
import { parseHerdrLookReport, type HerdrLookReport } from '../../src/model/herdrLook';
import {
  DEFAULT_LOOK,
  LOOK_VARIABLE_NAMES,
  displayColours,
  fontLoadSpecs,
  lookVariables,
  resolveLook,
  sameTerminalLook,
} from '../../src/model/look';
import { PRESETS } from '../../src/model/theme';
import { FONT_FAMILY } from '../../src/model/tokens';

const herdrFixture: unknown = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'herdr-look.json'), 'utf8'),
);

const installed = (...names: string[]) => (name: string) => names.includes(name);

function look(settings: Partial<AppSettings> = {}, herdr: HerdrLookReport | null = null, systemDark = true, available: string[] = []) {
  return resolveLook({ settings: { version: 1, ...settings }, herdr, systemDark, isFontAvailable: installed(...available) });
}

function report(patch: Record<string, unknown> = {}, status = 'present'): HerdrLookReport {
  const json = JSON.parse(JSON.stringify(herdrFixture));
  Object.assign(json.look, patch);
  json.status = status;
  return parseHerdrLookReport(json);
}

describe('resolveLook own look', () => {
  it('is graphite at 15 px, JetBrains Mono 500 and 700, by default', () => {
    expect(DEFAULT_LOOK.source).toBe('own');
    expect(DEFAULT_LOOK.theme.name).toBe('graphite');
    expect(DEFAULT_LOOK.terminal).toMatchObject({
      fontFamily: FONT_FAMILY.mono,
      fontSize: 15,
      fontWeight: 500,
      fontWeightBold: 700,
      lineHeight: 1,
      letterSpacing: 0,
      minimumContrastRatio: 1,
    });
    expect(DEFAULT_LOOK.terminal.faces).toEqual(["500 15px 'JetBrains Mono'", "700 15px 'JetBrains Mono'"]);
    expect(DEFAULT_LOOK.uiFontFamily).toBe(FONT_FAMILY.ui);
  });

  it('an unknown terminal font falls back to bundled JetBrains Mono', () => {
    const result = look({ font: 'No Such Font' });
    expect(result.terminal.fontFamily).toBe(FONT_FAMILY.mono);
    expect(result.terminalFont).toEqual({ requested: 'No Such Font', used: 'JetBrains Mono', available: false });
    expect(result.terminal.faces[0]).toBe("500 15px 'JetBrains Mono'");
  });

  it('UI and mono font chains come from settings', () => {
    const result = look({ font: 'Example Mono', ui_font: 'Example Sans' }, null, true, ['Example Mono', 'Example Sans']);
    expect(result.terminal.fontFamily).toBe("'Example Mono', 'JetBrains Mono', Menlo, monospace");
    expect(result.uiFontFamily).toBe("'Example Sans', 'Inter', system-ui, sans-serif");
    expect(result.terminalFont).toEqual({ requested: 'Example Mono', used: 'Example Mono', available: true });
    expect(result.uiFont.used).toBe('Example Sans');
    expect(result.terminal.faces).toEqual(["500 15px 'Example Mono'", "700 15px 'Example Mono'"]);
    const variables = lookVariables(result);
    expect(variables['--font-mono']).toBe(result.terminal.fontFamily);
    expect(variables['--font-ui']).toBe(result.uiFontFamily);
  });

  it('counts bundled names as available, in any case', () => {
    const result = look({ font: 'jetbrains mono', ui_font: 'MANROPE' });
    expect(result.terminalFont).toEqual({ requested: 'jetbrains mono', used: 'JetBrains Mono', available: true });
    expect(result.terminal.fontFamily).toBe(FONT_FAMILY.mono);
    expect(result.uiFont).toEqual({ requested: 'MANROPE', used: 'Manrope', available: true });
    expect(result.uiFontFamily).toBe(`'Manrope', ${FONT_FAMILY.ui}`);
  });

  it('custom colours reach the terminal theme', () => {
    const ansi = Array.from({ length: 16 }, (_, index) => `#${(index + 16).toString(16).repeat(3)}`);
    const result = look({
      theme: 'mine',
      themes: { mine: { background: '#102030', foreground: '#e0e0e0', cursor: '#ff8800', selection: '#405060', ansi } },
    });
    expect(result.theme.name).toBe('mine');
    expect(result.terminal.theme).toMatchObject({
      foreground: '#e0e0e0',
      background: '#102030',
      cursor: '#ff8800',
      cursorAccent: '#102030',
      selectionBackground: '#405060',
      black: ansi[0],
      red: ansi[1],
      brightBlack: ansi[8],
      brightWhite: ansi[15],
    });
  });

  it('follows the system appearance for a light and dark pair', () => {
    const settings = { theme: { light: 'paper', dark: 'ink' } };
    expect(look(settings, null, true).theme.name).toBe('ink');
    expect(look(settings, null, false).theme.name).toBe('paper');
    expect(look(settings, null, false).theme.light).toBe(true);
  });

  it('knows its look in the other appearance, and has a preset for one theme that is both', () => {
    const pair = { theme: { light: 'paper', dark: 'ink' } };
    expect(look(pair, null, false).otherTheme.name).toBe('ink');
    expect(look(pair, null, true).otherTheme.name).toBe('paper');
    for (const [theme, other] of [['ink', 'paper'], ['paper', 'graphite']] as const) {
      const one = look({ theme });
      expect([one.theme.name, one.otherTheme.name]).toEqual([theme, other]);
      expect(one.otherTheme.light).toBe(!one.theme.light);
    }
  });

  it('maps the terminal options: line height at least 1, letter spacing from the cell width', () => {
    const result = look({ terminal_line_height: 0.9, terminal_cell_width: 1.1, font_size: 20, minimum_contrast: 4.5 });
    expect(result.terminal.lineHeight).toBe(1);
    expect(result.terminal.letterSpacing).toBe(1);
    expect(result.terminal.minimumContrastRatio).toBe(4.5);
    expect(look({ terminal_line_height: 1.4 }).terminal.lineHeight).toBe(1.4);
    expect(look({ terminal_cell_width: 1.5, font_size: 20 }).terminal.letterSpacing).toBe(6);
    expect(look({ terminal_cell_width: 0.8, font_size: 20 }).terminal.letterSpacing).toBe(-2);
  });

  it('makes every terminal colour opaque, compositing over the background', () => {
    const result = look({
      theme: 'mine',
      themes: {
        mine: {
          background: '#000000',
          foreground: '#ffffff',
          selection: '#ffffff80',
          ansi: Array(16).fill('#ffffff') as string[],
        },
      },
    });
    expect(result.terminal.theme.selectionBackground).toBe('#808080');
    for (const value of Object.values(result.terminal.theme)) expect(value).toMatch(/^#[0-9a-f]{6}$/);
  });
});

describe('resolveLook following herdr', () => {
  it('absent or unreadable herdr look uses the own theme', () => {
    const own = look({ theme: 'moss' });
    for (const status of ['absent', 'unreadable']) {
      const missing = { revision: 1, status, home: '~/x', detail: null, look: null } as HerdrLookReport;
      expect(look({ theme: 'moss' }, missing)).toEqual(own);
    }
    expect(look({ theme: 'moss' }, null).theme.name).toBe('moss');
  });

  it('a present herdr report with a null look falls back to the own look', () => {
    const empty = { revision: 1, status: 'present', home: '~/x', detail: null, look: null } as HerdrLookReport;
    const result = look({ theme: 'moss' }, empty);
    expect(result.source).toBe('own');
    expect(result).toEqual(look({ theme: 'moss' }));
  });

  it('own settings apply when follow_herdr is off', () => {
    const result = look({ follow_herdr: false, theme: 'moss' }, report());
    expect(result.source).toBe('own');
    expect(result.theme.name).toBe('moss');
  });

  it('a herdr preset name maps to the bundled preset; a pair follows appearance; zoom scales the terminal size', () => {
    const named = look({}, report({ theme: 'moss', colors: {}, appearance: null, zoom: null, font_size: null }));
    expect(named.source).toBe('herdr');
    expect(named.theme.colors).toEqual(PRESETS.moss.colors);
    expect(named.terminal.fontSize).toBe(14);

    const pair = report({ theme: { light: 'paper', dark: 'ink' }, appearance: null, zoom: 1.25 });
    expect(look({}, pair, true).theme.name).toBe('ink');
    expect(look({}, pair, false).theme.name).toBe('paper');
    expect(look({}, pair, true).terminal.fontSize).toBe(17.5);
    expect(look({}, report({ ...pair.look, appearance: 'light' }), true).theme.name).toBe('paper');
  });

  it('fills herdr gaps with herdr defaults, never Combine values', () => {
    const empty = report({
      theme: null,
      themes: {},
      colors: {},
      font: null,
      font_size: null,
      font_weight: null,
      font_weight_bold: null,
      ui_font: null,
      terminal_line_height: null,
      terminal_cell_width: null,
      minimum_contrast: null,
      appearance: null,
      zoom: null,
    });
    const result = look({ font_size: 30, font_weight: 300, theme: 'ink', ui_font: 'Own Sans' }, empty, false);
    expect(result.theme.name).toBe('paper');
    expect(look({}, empty, true).theme.name).toBe('graphite');
    expect(result.terminal).toMatchObject({ fontSize: 14, fontWeight: 500, fontWeightBold: 700, lineHeight: 1, letterSpacing: 0 });
    expect(result.uiFontFamily).toBe(FONT_FAMILY.ui);
  });

  it('gives a null pair half its default', () => {
    const pair = report({ theme: { light: null, dark: 'moss' }, appearance: null });
    expect(look({}, pair, false).theme.name).toBe('paper');
    expect(look({}, pair, true).theme.name).toBe('moss');
  });

  it('derives a herdr custom theme and applies herdr colors over it', () => {
    const result = look({}, report({ theme: 'midnight' }), true);
    expect(result.theme.name).toBe('midnight');
    expect(result.theme.colors.accent).toBe('#44aaff');
    expect(result.theme.colors.muted).toBe(result.theme.colors.ansi8);
    expect(result.terminal.theme.cursor).toBe('#ffcc00');
  });

  it('clamps the numbers and drops an invalid font name', () => {
    const result = look({}, report({ font_size: 100, zoom: 9, font_weight: 1000, terminal_line_height: 3, terminal_cell_width: 0.1, minimum_contrast: 99, font: "bad'name", ui_font: 'bad;name' }));
    expect(result.terminal).toMatchObject({ fontSize: 216, fontWeight: 900, lineHeight: 2, minimumContrastRatio: 21 });
    expect(result.terminalFont.requested).toBe('JetBrains Mono');
    expect(result.uiFont.requested).toBe('Inter');
  });

  it('applies herdr colors over a preset', () => {
    const result = look({}, report({ theme: 'ink', colors: { accent: 'ansi1' } }));
    expect(result.theme.colors.accent).toBe(PRESETS.ink.colors.ansi1);
  });

  it('drops a herdr theme that cannot be used and falls back', () => {
    const result = look({}, report({ theme: 'midnight', themes: { midnight: { background: 3 } } }), true);
    expect(result.theme.name).toBe('graphite');
  });
});

describe('look helpers', () => {
  it('maps every look variable, in order', () => {
    expect(Object.keys(lookVariables(DEFAULT_LOOK))).toEqual([...LOOK_VARIABLE_NAMES]);
    expect(LOOK_VARIABLE_NAMES).toHaveLength(29);
  });

  it('maps theme colours to the variables', () => {
    const variables = lookVariables(look({ theme: 'ink' }));
    const colors = PRESETS.ink.colors;
    expect(variables).toMatchObject({
      '--ink': colors.canvas,
      '--surface': colors.surface,
      '--raised': colors.raised,
      '--chrome': colors.chrome,
      '--terminal-background': colors.background,
      '--text': colors.foreground,
      '--text-muted': colors.muted,
      '--control-border': colors.muted,
      '--purple': colors.accent,
      '--lavender': colors.accent,
      '--amber': colors.working,
      '--success': colors.ansi2,
      '--danger': colors.blocked,
      '--selection': colors.selection,
      '--scrim': `${colors.canvas}99`,
      '--series-0': colors.ansi4,
      '--series-1': colors.ansi3,
      '--series-2': colors.ansi2,
      '--series-3': colors.ansi1,
      '--series-4': colors.ansi5,
      '--series-5': colors.ansi6,
    });
  });

  it('lists the font faces to load', () => {
    expect(fontLoadSpecs(DEFAULT_LOOK)).toEqual([
      "500 15px 'JetBrains Mono'",
      "700 15px 'JetBrains Mono'",
      "400 14px 'Inter'",
      "600 14px 'Inter'",
      "700 18px 'Manrope'",
    ]);
  });

  it('takes display colours from the terminal theme', () => {
    expect(displayColours(DEFAULT_LOOK.terminal)).toEqual({
      foreground: '#d2d4d9',
      background: '#17191d',
      cursor: '#d2d4d9',
    });
  });

  it('compares terminal looks by value', () => {
    expect(sameTerminalLook(look().terminal, look().terminal)).toBe(true);
    expect(sameTerminalLook(look().terminal, look({ theme: 'ink' }).terminal)).toBe(false);
    expect(sameTerminalLook(look().terminal, look({ font_size: 16 }).terminal)).toBe(false);
    expect(sameTerminalLook(look().terminal, look({ font_weight: 400 }).terminal)).toBe(false);
  });
});
