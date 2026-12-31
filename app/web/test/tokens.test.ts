import { describe, expect, it } from 'vitest';
import { BUNDLED_FONT, COLOR, FONT_FAMILY } from '../src/model/tokens';
import { DEFAULT_LOOK } from '../src/model/look';
import { parseRules, read, srcRoot } from './support/css';

const tokensCss = read(`${srcRoot}/shell/tokens.css`);
const root = parseRules(tokensCss);
const kebab = (key: string): string => key.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`);

describe('tokens', () => {
  it('holds the brand colours', () => {
    expect(COLOR).toEqual({
      ink: '#0b0c10',
      surface: '#14151d',
      raised: '#1d1e2a',
      purple: '#7770dc',
      lavender: '#aba5ff',
      amber: '#ffaa10',
      text: '#f7f7fb',
      textMuted: '#b8bac8',
      controlBorder: '#777a8e',
      success: '#5fd6a0',
      danger: '#ff8a80',
      selection: '#aba5ff4d',
      scrim: '#0b0c1099',
      diffAdded: '#233c37',
      diffRemoved: '#35363f',
      diffChanged: '#32324a',
      diffMark: '#504f77',
      changed: '#46437d',
    });
    for (const value of Object.values(COLOR)) expect(value).toBe(value.toLowerCase());
  });

  it('derives selection and scrim from lavender and ink', () => {
    expect(COLOR.selection).toBe(`${COLOR.lavender}4d`);
    expect(COLOR.scrim).toBe(`${COLOR.ink}99`);
  });

  it('names the bundled fonts and their families', () => {
    expect(BUNDLED_FONT).toEqual({ display: 'Manrope', ui: 'Inter', mono: 'JetBrains Mono' });
    expect(FONT_FAMILY).toEqual({
      display: "'Manrope', system-ui, sans-serif",
      ui: "'Inter', system-ui, sans-serif",
      mono: "'JetBrains Mono', Menlo, monospace",
    });
  });

  it('is one :root block that repeats every token byte for byte', () => {
    expect(root).toHaveLength(1);
    expect(root[0]?.selector).toBe(':root');
    const declarations = root[0]?.declarations ?? {};
    const expected: Record<string, string> = {
      '--disabled-opacity': '0.45',
      '--chrome': 'var(--surface)',
      '--chrome-danger': 'var(--danger)',
      '--terminal-background': 'var(--ink)',
      '--series-0': 'var(--purple)',
      '--series-1': 'var(--amber)',
      '--series-2': 'var(--success)',
      '--series-3': 'var(--danger)',
      '--series-4': 'var(--lavender)',
      '--series-5': 'var(--text-muted)',
      '--diff-muted': 'var(--text-muted)',
    };
    for (const [key, value] of Object.entries(COLOR)) expected[`--${kebab(key)}`] = value;
    for (const [key, value] of Object.entries(FONT_FAMILY)) expected[`--font-${key}`] = value;
    expect(declarations).toEqual(expected);
    expect(tokensCss).not.toContain('color-mix');
  });

  it('holds no colour literal that is not a COLOR value', () => {
    const literals = tokensCss.match(/#[0-9a-fA-F]{3,8}\b/g) ?? [];
    const known = new Set<string>(Object.values(COLOR));
    expect(literals.filter((literal) => !known.has(literal))).toEqual([]);
  });

  it('the default look is graphite at 15 px, JetBrains Mono 500/700', () => {
    const terminal = DEFAULT_LOOK.terminal;
    expect(DEFAULT_LOOK.theme.name).toBe('graphite');
    expect(terminal.theme).toMatchObject({
      foreground: '#d2d4d9',
      cursor: '#d2d4d9',
      background: '#17191d',
      cursorAccent: '#17191d',
      selectionBackground: '#394454',
    });
    expect(terminal.fontFamily).toBe(FONT_FAMILY.mono);
    expect([terminal.fontSize, terminal.fontWeight, terminal.fontWeightBold]).toEqual([15, 500, 700]);
  });
});
