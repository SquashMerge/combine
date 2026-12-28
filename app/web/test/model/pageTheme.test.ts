import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, it } from 'vitest';
import { pageTheme } from '../../src/model/pageTheme';
import { PRESET_NAMES, resolveTheme } from '../../src/model/theme';
import type { PageTheme } from '../../src/model/webPage';

const contract = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
) as { pageThemeInvoke: { args: { theme: PageTheme } } };

it('gives a page the names the app knows, each a hex colour the app takes', () => {
  for (const preset of PRESET_NAMES) {
    const theme = resolveTheme(preset, {}, true);
    const otherTheme = resolveTheme(theme.light ? 'moss' : 'paper', {}, !theme.light);
    const told = pageTheme({ theme, otherTheme });
    expect(told.light).toBe(theme.light);
    expect(Object.keys(told.colors)).toEqual(Object.keys(contract.pageThemeInvoke.args.theme.colors));
    for (const value of Object.values(told.colors)) expect(value).toMatch(/^#([0-9a-f]{6}|[0-9a-f]{8})$/);
    expect(told.colors['text']).toBe(theme.colors.foreground);
    expect(Object.keys(told.other)).toEqual(Object.keys(told.colors));
    expect(told.other['text']).toBe(otherTheme.colors.foreground);
  }
});
